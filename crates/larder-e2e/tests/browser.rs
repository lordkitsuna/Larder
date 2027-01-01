//! The release binary, run alone in an empty directory, in a real browser:
//! an account made with `larder admin create-user` can log in and out, change
//! its password, and manage libraries and folders; the pages hydrate and the
//! browser logs no errors.
//!
//! Needs `cargo leptos build --release --precompress` first, Chromium
//! (`chromium` on PATH, or `LARDER_CHROME`) and `DATABASE_URL` pointing at a
//! server where the user may create databases; the test uses a throwaway one.
//! `LARDER_BIN` overrides the binary path. With `LARDER_E2E_SCREENSHOTS=<dir>`
//! the test saves screenshots of each page there, for checking the look.
#![cfg(feature = "e2e")]

mod support;

use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;

use chromiumoxide::Browser;
use chromiumoxide::BrowserConfig;
use chromiumoxide::Page;
use chromiumoxide::cdp::browser_protocol::log::EnableParams;
use chromiumoxide::cdp::browser_protocol::log::EventEntryAdded;
use chromiumoxide::cdp::browser_protocol::log::LogEntryLevel;
use chromiumoxide::cdp::js_protocol::runtime::ConsoleApiCalledType;
use chromiumoxide::cdp::js_protocol::runtime::EventConsoleApiCalled;
use chromiumoxide::cdp::js_protocol::runtime::EventExceptionThrown;
use futures::StreamExt;
use sqlx::AssertSqlSafe;
use sqlx::Connection;
use sqlx::PgConnection;
use tokio::process::Child;
use tokio::sync::mpsc;

use support::ThrowawayDatabase;
use support::create_user;
use support::create_user_with;
use support::start_server;

/// How long to wait for the server to listen and for the page to hydrate.
const TIMEOUT: Duration = Duration::from_secs(15);

/// One test's world: a throwaway database with the user `alice` (password
/// "correct horse"), the release binary serving it, and a browser page.
struct Harness {
    work_dir: PathBuf,
    database: ThrowawayDatabase,
    _server: Child,
    url: String,
    browser: Browser,
    handler_task: tokio::task::JoinHandle<()>,
    page: Page,
    problems: mpsc::UnboundedReceiver<String>,
    /// Last, so it runs after the browser and server are dropped (killed).
    cleanup: Cleanup,
}

/// Removes a failed test's work directory and database: a panic skips
/// [`Harness::finish`]. Disarmed when `finish` has cleaned up itself.
struct Cleanup {
    armed: bool,
    work_dir: PathBuf,
    admin_url: String,
    database: String,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // Chromium was just killed; its helper processes may still write a
        // last file or two, so remove again until the folder stays gone.
        for _ in 0..15 {
            let _ = std::fs::remove_dir_all(&self.work_dir);
            std::thread::sleep(Duration::from_millis(200));
            if !self.work_dir.exists() {
                break;
            }
        }
        // A thread of its own: this may run inside the test's runtime.
        let (admin_url, name) = (self.admin_url.clone(), self.database.clone());
        let dropped = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime for the cleanup");
            runtime.block_on(async {
                let mut connection = PgConnection::connect(&admin_url).await.ok()?;
                sqlx::raw_sql(AssertSqlSafe(format!(
                    "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
                )))
                .execute(&mut connection)
                .await
                .ok()
            })
        })
        .join();
        if !matches!(dropped, Ok(Some(_))) {
            eprintln!("could not drop the test database {}", self.database);
        }
    }
}

impl Harness {
    /// Sets everything up; `tag` keeps parallel tests' directories and
    /// databases apart.
    async fn start(tag: &str) -> Self {
        let work_dir =
            std::env::temp_dir().join(format!("larder-e2e-{}-{tag}", std::process::id()));
        let database = ThrowawayDatabase::create(tag).await;
        // Armed before anything else can fail, so a failed start (no server
        // build, say) leaves neither the folder nor the database behind.
        let cleanup = Cleanup {
            armed: true,
            work_dir: work_dir.clone(),
            admin_url: database.admin_url.clone(),
            database: database.name.clone(),
        };
        std::fs::create_dir_all(&work_dir).expect("the work directory can be created");
        create_user(&work_dir, &database.url, "alice", "Alice", "correct horse").await;
        // Tests run side by side: each server keeps a small pool, so they
        // all fit in the database's connection limit.
        let (server, url) = start_server(&work_dir, &database.url, 3).await;
        let (browser, mut handler) = Browser::launch(
            BrowserConfig::builder()
                .chrome_executable(chrome_executable())
                .user_data_dir(work_dir.join("chromium-profile"))
                // A desktop window; phone tests set their own size.
                .window_size(1280, 800)
                .viewport(chromiumoxide::handler::viewport::Viewport {
                    width: 1280,
                    height: 800,
                    ..Default::default()
                })
                .build()
                .expect("the browser configuration is valid"),
        )
        .await
        .expect("Chromium starts");
        let handler_task = tokio::spawn(async move { while handler.next().await.is_some() {} });
        let page = browser.new_page("about:blank").await.expect("a page opens");
        let problems = collect_problems(&page).await;
        Self {
            work_dir,
            database,
            _server: server,
            url,
            browser,
            handler_task,
            page,
            problems,
            cleanup,
        }
    }

    /// Opens the site and logs in as alice.
    async fn log_in(&self) {
        self.page
            .goto(self.url.as_str())
            .await
            .expect("the site opens");
        wait_until(&self.page, "location.pathname === '/login'").await;
        wait_until(&self.page, "document.body.hasAttribute('data-hydrated')").await;
        fill_login(&self.page, "alice", "correct horse").await;
        wait_until(&self.page, "location.pathname === '/'").await;
        wait_until(&self.page, "document.body.hasAttribute('data-hydrated')").await;
    }

    /// Lets the page download into a fresh folder in the work directory.
    async fn allow_downloads(&self) -> PathBuf {
        use chromiumoxide::cdp::browser_protocol::browser::SetDownloadBehaviorBehavior;
        use chromiumoxide::cdp::browser_protocol::browser::SetDownloadBehaviorParams;
        let folder = self.work_dir.join("downloads");
        std::fs::create_dir_all(&folder).expect("the download folder can be created");
        self.page
            .execute(
                SetDownloadBehaviorParams::builder()
                    .behavior(SetDownloadBehaviorBehavior::Allow)
                    .download_path(folder.to_string_lossy())
                    .build()
                    .expect("the parameters are complete"),
            )
            .await
            .expect("Chromium accepts the download folder");
        folder
    }

    /// The chunk ids (hex) of the file named `name`, in order.
    async fn chunks_of(&self, name: &str) -> Vec<String> {
        let mut connection = PgConnection::connect(&self.database.url)
            .await
            .expect("the test database accepts connections");
        sqlx::query_scalar(
            "SELECT encode(c.chunk_id, 'hex') FROM entries e
             JOIN file_version_chunks c ON c.file_version_id = e.file_version_id
             WHERE e.name = $1 ORDER BY c.chunk_offset",
        )
        .bind(name)
        .fetch_all(&mut connection)
        .await
        .expect("the chunk list can be read")
    }

    /// Checks that the browser reported no problems, then cleans up.
    async fn finish(mut self) {
        // Late console messages (e.g. a failed request) arrive asynchronously.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let seen = drain(&mut self.problems);
        assert!(seen.is_empty(), "browser reported problems: {seen:#?}");
        self.browser.close().await.expect("Chromium closes");
        // Chromium writes to its profile until it exits; wait before removing it.
        self.browser.wait().await.expect("Chromium exits");
        self.handler_task.abort();
        std::fs::remove_dir_all(&self.work_dir).expect("the test's work directory can be removed");
        self.database.drop().await;
        self.cleanup.armed = false;
    }
}

#[tokio::test]
async fn log_in_change_password_and_log_out() {
    let mut harness = Harness::start("login").await;
    let page = &harness.page;
    let url = harness.url.clone();
    // Signed out: the home page sends us to the login page.
    page.goto(url.as_str()).await.unwrap();
    wait_until(page, "location.pathname === '/login'").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    screenshot(page, "login").await;

    // A wrong password shows an error and stays on the page. The failed server
    // function answers 500, which the browser logs; that one is expected.
    fill_login(page, "alice", "wrong horse").await;
    wait_until(page, "document.querySelector('.form-error') !== null").await;
    let error = page.find_element(".form-error").await.unwrap();
    assert_eq!(
        error.inner_text().await.unwrap().as_deref(),
        Some("Wrong username or password.")
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    let unexpected: Vec<String> = drain(&mut harness.problems)
        .into_iter()
        .filter(|problem| !(problem.contains("500") && problem.contains("/api/login")))
        .collect();
    assert!(
        unexpected.is_empty(),
        "browser reported problems: {unexpected:#?}"
    );

    // The right password lands on the home page with the user's name shown.
    fill_login(page, "alice", "correct horse").await;
    wait_until(page, "location.pathname === '/'").await;
    wait_until(
        page,
        "document.querySelector('.user-name')?.innerText === 'Alice'",
    )
    .await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;

    // Settings, through the user menu: change the password.
    open_user_menu(page).await;
    screenshot(page, "home-menu").await;
    click(page, ".user-menu a[href='/settings']").await;
    wait_until(page, "location.pathname === '/settings'").await;
    wait_until(page, "!document.querySelector('.user-menu').open").await;
    for (name, text) in [
        ("current_password", "correct horse"),
        ("new_password", "battery staple"),
        ("repeat_password", "battery staple"),
    ] {
        type_into(page, &format!("input[name={name}]"), text).await;
    }
    click(page, ".narrow-form button[type=submit]").await;
    wait_until(page, "document.querySelector('.form-success') !== null").await;
    screenshot(page, "settings").await;

    // Logging out ends the session: the home page is closed again.
    log_out(page).await;
    page.goto(url.as_str()).await.unwrap();
    wait_until(page, "location.pathname === '/login'").await;

    // Only the new password works now.
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "alice", "battery staple").await;
    wait_until(page, "location.pathname === '/'").await;
    log_out(page).await;

    harness.finish().await;
}

#[tokio::test]
async fn two_factor_sign_in() {
    use larder_service::TotpSecret;

    let mut harness = Harness::start("two_factor").await;
    create_user_with(
        &harness.work_dir,
        &harness.database.url,
        "root",
        "Root",
        "root password",
        true,
    )
    .await;
    harness.log_in().await;
    let page = &harness.page;
    let url = harness.url.clone();
    let now = || larder_service::step_at(std::time::SystemTime::now());

    // Settings: the password starts the setup, which shows a QR code and the key.
    page.goto(format!("{url}settings").as_str()).await.unwrap();
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    wait_until(
        page,
        "document.querySelector('.two-factor input[name=password]') !== null",
    )
    .await;
    type_into(page, ".two-factor input[name=password]", "correct horse").await;
    click(page, ".two-factor button[type=submit]").await;
    wait_until(page, "document.querySelector('.totp-qr svg') !== null").await;
    screenshot(page, "two-factor-setup").await;
    let key = texts(page, ".totp-key code").await.join("");
    let secret = TotpSecret::from_base32(&key).expect("the page shows a key");
    // A code turns it on and shows ten recovery codes once.
    let step = now();
    type_into(page, ".two-factor input[name=code]", &secret.code_at(step)).await;
    click(page, ".two-factor button[type=submit]").await;
    wait_until(
        page,
        "document.querySelectorAll('.recovery-codes li').length === 10",
    )
    .await;
    wait_until(page, "document.querySelector('.two-factor-on') !== null").await;
    let recovery = texts(page, ".recovery-codes li").await;
    assert!(
        texts(page, ".two-factor-on").await[0].contains("10 recovery codes left"),
        "the count is shown"
    );
    screenshot(page, "two-factor-on").await;

    // Signing in now asks for a code after the password.
    log_out(page).await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "alice", "correct horse").await;
    wait_until(page, "location.search === '?step=code'").await;
    wait_until(
        page,
        "document.querySelector('.login-card input[name=code]') !== null",
    )
    .await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    screenshot(page, "login-code").await;
    // A wrong code is refused (its 500 is expected), the used one too.
    for (sent, wrong) in [(1, "000000".to_owned()), (2, secret.code_at(step))] {
        page.evaluate("document.querySelector('.login-card input[name=code]').value = ''")
            .await
            .expect("the field clears");
        type_into(page, ".login-card input[name=code]", &wrong).await;
        click(page, ".login-card button[type=submit]").await;
        wait_until(
            page,
            &format!(
                "performance.getEntriesByType('resource') \
                   .filter(e => e.name.includes('/api/login_code')).length === {sent} \
                 && document.querySelector('.login-card .form-error') !== null"
            ),
        )
        .await;
        assert_eq!(
            texts(page, ".login-card .form-error").await,
            ["Wrong code. Use the newest code from your app, or an unused recovery code."],
            "attempt {sent}"
        );
    }
    page.evaluate("document.querySelector('.login-card input[name=code]').value = ''")
        .await
        .expect("the field clears");
    type_into(
        page,
        ".login-card input[name=code]",
        &secret.code_at(step + 1),
    )
    .await;
    click(page, ".login-card button[type=submit]").await;
    wait_until(page, "location.pathname === '/'").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;

    // A recovery code works instead; "Start again" goes back to the password.
    log_out(page).await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "alice", "correct horse").await;
    wait_until(page, "location.search === '?step=code'").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click(page, ".restart-form button").await;
    wait_until(
        page,
        "location.search === '' && document.querySelector('input[name=username]') !== null",
    )
    .await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "alice", "correct horse").await;
    wait_until(page, "location.search === '?step=code'").await;
    wait_until(
        page,
        "document.querySelector('.login-card input[name=code]') !== null",
    )
    .await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    type_into(page, ".login-card input[name=code]", &recovery[0]).await;
    click(page, ".login-card button[type=submit]").await;
    wait_until(page, "location.pathname === '/'").await;
    let seen = drain(&mut harness.problems);
    let unexpected: Vec<&String> = seen
        .iter()
        .filter(|problem| !(problem.contains("500") && problem.contains("/api/login_code")))
        .collect();
    assert!(
        unexpected.is_empty(),
        "browser reported problems: {unexpected:#?}"
    );

    // An administrator sees it and can turn it off for someone locked out.
    log_out(page).await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "root", "root password").await;
    wait_until(page, "location.pathname === '/'").await;
    page.goto(format!("{url}admin/users").as_str())
        .await
        .unwrap();
    wait_for_text(page, ".admin-users .item-name", "Alice (alice)").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    wait_until(
        page,
        "document.querySelectorAll('.admin-users .two-factor-badge').length === 1",
    )
    .await;
    row_menu(page, "Alice (alice)", "Turn off two-factor").await;
    click(page, ".modal button[type=submit]").await;
    wait_until(
        page,
        "document.querySelector('.modal') === null && document.querySelectorAll('.admin-users .two-factor-badge').length === 0",
    )
    .await;
    log_out(page).await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "alice", "correct horse").await;
    wait_until(page, "location.pathname === '/'").await;

    harness.finish().await;
}

#[tokio::test]
async fn security_key_sign_in() {
    use chromiumoxide::cdp::browser_protocol::web_authn::AddVirtualAuthenticatorParams;
    use chromiumoxide::cdp::browser_protocol::web_authn::AuthenticatorProtocol;
    use chromiumoxide::cdp::browser_protocol::web_authn::AuthenticatorTransport;
    use chromiumoxide::cdp::browser_protocol::web_authn::EnableParams;
    use chromiumoxide::cdp::browser_protocol::web_authn::VirtualAuthenticatorOptions;
    use larder_service::TotpSecret;

    let harness = Harness::start("security_key").await;
    let page = &harness.page;
    // Keys are bound to a host name, never an IP address (D-071).
    let url = harness.url.replace("127.0.0.1", "localhost");
    page.execute(EnableParams::builder().enable_ui(false).build())
        .await
        .expect("WebAuthn can be emulated");
    page.execute(AddVirtualAuthenticatorParams::new(
        VirtualAuthenticatorOptions::builder()
            .protocol(AuthenticatorProtocol::Ctap2)
            .transport(AuthenticatorTransport::Usb)
            .has_resident_key(false)
            .has_user_verification(false)
            .automatic_presence_simulation(true)
            .build()
            .expect("the options are complete"),
    ))
    .await
    .expect("a virtual key is plugged in");
    page.goto(format!("{url}login").as_str()).await.unwrap();
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "alice", "correct horse").await;
    wait_until(page, "location.pathname === '/'").await;

    // Keys come beside the app: turn that on first.
    page.goto(format!("{url}settings").as_str()).await.unwrap();
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    wait_until(
        page,
        "document.querySelector('.two-factor input[name=password]') !== null",
    )
    .await;
    type_into(page, ".two-factor input[name=password]", "correct horse").await;
    click(page, ".two-factor button[type=submit]").await;
    wait_until(page, "document.querySelector('.totp-qr svg') !== null").await;
    let key = texts(page, ".totp-key code").await.join("");
    let secret = TotpSecret::from_base32(&key).expect("the page shows a key");
    let step = larder_service::step_at(std::time::SystemTime::now());
    type_into(page, ".two-factor input[name=code]", &secret.code_at(step)).await;
    click(page, ".two-factor button[type=submit]").await;
    wait_until(page, "document.querySelector('.add-key') !== null").await;
    wait_for_text(page, ".security-keys p.muted", "No keys yet.").await;

    // Adding a key: its name and the password, then the key's touch.
    type_into(page, ".add-key input[name=name]", "Blue key").await;
    type_into(page, ".add-key input[name=password]", "correct horse").await;
    click(page, ".add-key button[type=submit]").await;
    wait_for_text(page, ".key-list .key-name", "Blue key").await;
    assert!(
        texts(page, ".key-list li .muted").await[0].ends_with("never used"),
        "not used yet"
    );
    screenshot(page, "security-keys").await;

    // Signing in: the password, then the key instead of a code.
    log_out(page).await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "alice", "correct horse").await;
    wait_until(page, "location.search === '?step=code'").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    wait_for_text(page, ".key-sign-in button", "Use a security key").await;
    screenshot(page, "login-security-key").await;
    mark_page(page).await;
    click(page, ".key-sign-in button").await;
    wait_until(page, "location.pathname === '/'").await;
    assert_not_reloaded(page, "Signing in with a key").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;

    // Settings shows it used; removing it leaves the app.
    page.goto(format!("{url}settings").as_str()).await.unwrap();
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    wait_for_text(page, ".key-list .key-name", "Blue key").await;
    assert!(
        texts(page, ".key-list li .muted").await[0].contains("last used"),
        "used once"
    );
    click_text(page, ".key-list button", "Remove").await;
    wait_for_text(page, ".security-keys p.muted", "No keys yet.").await;
    log_out(page).await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "alice", "correct horse").await;
    wait_until(page, "location.search === '?step=code'").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    let offered: bool = page
        .evaluate("document.querySelector('.key-sign-in') !== null")
        .await
        .expect("checked")
        .into_value()
        .expect("a boolean");
    assert!(!offered, "no key, no button");
    harness.finish().await;
}

#[tokio::test]
async fn manage_libraries_and_folders() {
    let harness = Harness::start("files").await;
    harness.log_in().await;
    let page = &harness.page;

    // No libraries yet: the empty state; then create two.
    wait_until(page, "document.querySelector('.empty-state') !== null").await;
    for name in ["Photos", "Archive"] {
        click(page, ".pane-title .toolbar button").await;
        type_into(page, ".modal input[name=name]", name).await;
        click(page, ".modal button[type=submit]").await;
        wait_for_text(page, "a.item-name", name).await;
        wait_until(page, "document.querySelector('.modal') === null").await;
    }
    assert_eq!(
        texts(page, "a.item-name").await,
        ["Archive", "Photos"],
        "sorted by name"
    );
    screenshot(page, "libraries").await;

    // A folder whose name needs escaping in links.
    let folder = "Trip #1? 100% & more";
    click_text(page, "a.item-name", "Photos").await;
    wait_until(page, "location.pathname.startsWith('/library/')").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", folder).await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", folder).await;

    // Opening it shows it in the breadcrumbs, also after a full reload (the
    // server resolves the same escaped path).
    click_text(page, "a.item-name", folder).await;
    wait_for_text(page, ".crumb.current", folder).await;
    let location: String = page
        .evaluate("location.href")
        .await
        .expect("the location can be read")
        .into_value()
        .expect("location.href is a string");
    page.goto(location.as_str())
        .await
        .expect("the folder reloads");
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    wait_for_text(page, ".crumb.current", folder).await;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "inner").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "inner").await;

    // Back to the library root through the breadcrumbs; select the folder to
    // see its details, then delete it with everything in it.
    click(page, "a.crumb").await;
    wait_for_text(page, ".crumb.current", "Photos").await;
    wait_for_text(page, "a.item-name", folder).await;
    click(page, ".item-table tbody tr .time-cell").await;
    wait_for_text(page, ".details-panel h2", folder).await;
    screenshot(page, "folder-details").await;
    click_text(page, ".details-actions button", "Delete").await;
    wait_until(page, "document.querySelector('.modal') !== null").await;
    screenshot(page, "delete-dialog").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;

    // Back on My Libraries: rename one library and delete the other.
    click(page, ".side-nav a").await;
    wait_until(page, "location.pathname === '/'").await;
    wait_for_text(page, "a.item-name", "Archive").await;
    click(
        page,
        ".item-table tbody tr:first-child .row-action[title=Rename]",
    )
    .await;
    // Clear the prefilled name (clicking into the field would undo a selection).
    page.evaluate("document.querySelector('.modal input[name=name]').value = ''")
        .await
        .expect("the name field can be cleared");
    type_into(page, ".modal input[name=name]", "Old stuff").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "Old stuff").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    click(
        page,
        ".item-table tbody tr:first-child .row-action[title=Delete]",
    )
    .await;
    click(page, ".modal button[type=submit]").await;
    wait_until(
        page,
        "document.querySelectorAll('a.item-name').length === 1",
    )
    .await;
    assert_eq!(
        texts(page, "a.item-name").await,
        ["Photos"],
        "Old stuff is gone"
    );

    harness.finish().await;
}

/// JavaScript string literal for `text`.
#[tokio::test]
async fn upload_files_and_folders() {
    let harness = Harness::start("uploads").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Files").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Files").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");

    // Two files through "Upload Files": a tiny one and one of several chunks.
    page.evaluate(format!(
        "pick('.upload-menu input[multiple]', [
            new File(['hello larder\\n'], 'notes.txt'),
            new File([pattern(1, {BIG})], 'big.bin'),
        ])"
    ))
    .await
    .expect("the files are picked");
    wait_for_text(page, ".upload-header h2", "2 uploaded").await;
    wait_for_text(page, ".item-name", "big.bin").await;
    let sizes = texts(page, "td.size-cell").await;
    assert_eq!(
        sizes,
        ["40.0 MiB", "13 B"],
        "sizes of big.bin and notes.txt"
    );
    screenshot(page, "uploaded").await;

    // The browser cut and hashed exactly like the server would.
    let mut expected = Vec::new();
    let mut chunker = larder_chunk::Chunker::new(larder_chunk::ChunkParams::default());
    let collect = |chunk: larder_chunk::ChunkRef<'_>| {
        expected.push(chunk.id.to_string());
        Ok::<(), std::convert::Infallible>(())
    };
    let Ok(()) = chunker.push(&pattern(1, BIG), collect);
    let Ok(()) = chunker.finish(|chunk| {
        expected.push(chunk.id.to_string());
        Ok::<(), std::convert::Infallible>(())
    });
    assert!(expected.len() > 2, "the test file spans several chunks");
    assert_eq!(harness.chunks_of("big.bin").await, expected);

    // A file's Download action downloads it; the page stays where it is.
    let downloads = harness.allow_downloads().await;
    let folder_url: String = page
        .evaluate("location.href")
        .await
        .expect("the location can be read")
        .into_value()
        .expect("a string");
    page.evaluate(format!("{}.click()", download_link("notes.txt")))
        .await
        .expect("the download link can be clicked");
    let saved = wait_for_file(&downloads.join("notes.txt")).await;
    assert_eq!(saved, b"hello larder\n");
    let still_here: String = page
        .evaluate("location.href")
        .await
        .expect("the location can be read")
        .into_value()
        .expect("a string");
    assert_eq!(still_here, folder_url, "downloading does not navigate");
    // The big file's download gives back exactly what was uploaded.
    let check: String = page
        .evaluate(format!(
            "(async () => {{
                const link = {};
                const got = new Uint8Array(await (await fetch(link.href)).arrayBuffer());
                const want = pattern(1, {BIG});
                if (got.length !== want.length) return 'length ' + got.length;
                for (let i = 0; i < got.length; i++) if (got[i] !== want[i]) return 'byte ' + i;
                return 'same';
            }})()",
            download_link("big.bin")
        ))
        .await
        .expect("the download runs")
        .into_value()
        .expect("a string");
    assert_eq!(check, "same");

    // The same bytes again, dropped on the folder: nothing needs sending.
    page.evaluate(format!("drop([new File([pattern(1, {BIG})], 'copy.bin')])"))
        .await
        .expect("the file is dropped");
    wait_for_text(page, ".upload-header h2", "3 uploaded").await;
    let sent: String = page
        .evaluate("[...document.querySelectorAll('.upload-row')].find(row => row.textContent.includes('copy.bin')).querySelector('.upload-done').title")
        .await
        .expect("the row can be read")
        .into_value()
        .expect("the title is a string");
    assert_eq!(sent, "0 B sent", "a copy of stored content sends no chunks");

    // "Upload Folder": the folder's structure is recreated.
    page.evaluate(
        "pick('.upload-menu input:not([multiple])', [
            inFolder(new File(['a'], 'a.txt'), 'Trip/day 1/a.txt'),
            inFolder(new File(['bb'], 'b.txt'), 'Trip/b.txt'),
        ])",
    )
    .await
    .expect("the folder is picked");
    wait_for_text(page, ".upload-header h2", "5 uploaded").await;
    wait_for_text(page, "a.item-name", "Trip").await;
    click_text(page, "a.item-name", "Trip").await;
    wait_for_text(page, ".crumb.current", "Trip").await;
    wait_for_text(page, "a.item-name", "day 1").await;
    wait_for_text(page, ".item-name", "b.txt").await;
    screenshot(page, "folder-uploaded").await;

    // A folder's Download action gives a zip of it.
    click_text(page, ".crumb", "Files").await;
    wait_for_text(page, "a.item-name", "Trip").await;
    let zip: String = page
        .evaluate(
            "(async () => {
                const row = [...document.querySelectorAll('tr')]
                    .find(row => row.querySelector('a.item-name')?.textContent.trim() === 'Trip');
                const response = await fetch(row.querySelector('a.row-action').href);
                const bytes = new Uint8Array(await response.arrayBuffer());
                return response.headers.get('content-type') + ' ' + bytes[0] + ' ' + bytes[1]
                    + ' ' + response.headers.get('content-disposition');
            })()",
        )
        .await
        .expect("the zip downloads")
        .into_value()
        .expect("a string");
    assert_eq!(
        zip, "application/zip 80 75 attachment; filename=\"Trip.zip\"; filename*=UTF-8''Trip.zip",
        "a zip (PK) named after the folder"
    );

    // Closing the finished panel.
    click(page, ".upload-header button[aria-label=Close]").await;
    wait_until(page, "document.querySelector('.upload-panel') === null").await;

    // Speed of chunking and hashing in the page's WASM, for the record.
    let seconds: f64 = page
        .evaluate(
            "(async () => {
                const wasm = await import('/pkg/larder.js');
                const data = pattern(7, 256 << 20);
                const chunker = new wasm.UploadChunker();
                const start = performance.now();
                for (let at = 0; at < data.length; at += 8 << 20) {
                    chunker.push(data.subarray(at, at + (8 << 20)));
                }
                chunker.finish();
                chunker.free();
                return (performance.now() - start) / 1000;
            })()",
        )
        .await
        .expect("the measurement runs")
        .into_value()
        .expect("a number of seconds");
    eprintln!("WASM chunk+hash: {:.0} MiB/s", 256.0 / seconds);

    harness.finish().await;
}

/// The contents of `path` once a download has finished writing it.
async fn wait_for_file(path: &Path) -> Vec<u8> {
    let start = Instant::now();
    loop {
        // Chromium writes to a `.crdownload` file and renames it when done.
        if let Ok(content) = std::fs::read(path) {
            return content;
        }
        assert!(
            start.elapsed() < TIMEOUT,
            "{} did not appear within {TIMEOUT:?}",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn rename_move_and_copy() {
    let harness = Harness::start("organize").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Files").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Files").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    for folder in ["A", "B"] {
        click_text(page, ".pane-title .toolbar button", "+ New Folder").await;
        type_into(page, ".modal input[name=name]", folder).await;
        click(page, ".modal button[type=submit]").await;
        wait_for_text(page, "a.item-name", folder).await;
        wait_until(page, "document.querySelector('.modal') === null").await;
    }
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate("pick('.upload-menu input[multiple]', [new File(['note'], 'note.txt')])")
        .await
        .expect("the file is picked");
    wait_for_text(page, ".item-name", "note.txt").await;

    // Rename through the row's More menu.
    row_menu(page, "note.txt", "Rename").await;
    page.evaluate("document.querySelector('.modal input[name=name]').value = 'memo.txt'")
        .await
        .expect("the name field can be set");
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".item-name", "memo.txt").await;
    wait_until(page, "document.querySelector('.modal') === null").await;

    // Move it into A with the folder tree.
    row_menu(page, "memo.txt", "Move").await;
    click_text(page, ".modal .tree-name", "A").await;
    screenshot(page, "move-dialog").await;
    click(page, ".modal button[type=submit]").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    wait_until(
        page,
        "![...document.querySelectorAll('.item-name')].some(e => e.textContent.trim() === 'memo.txt')",
    )
    .await;

    // Copy A into B from the details panel.
    click_text(page, ".item-table tbody td", "A").await;
    wait_for_text(page, ".details-panel h2", "A").await;
    click_text(page, ".details-actions button", "Copy").await;
    click_text(page, ".modal .tree-name", "B").await;
    click(page, ".modal button[type=submit]").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    // And A into the folder it is in: the copy is numbered.
    click_text(page, ".details-actions button", "Copy").await;
    wait_for_text(page, ".modal .tree-name", "A").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "A (1)").await;

    click_text(page, "a.item-name", "B").await;
    // The root lists an "A" too: wait for B's own listing.
    wait_for_text(page, ".crumb.current", "B").await;
    wait_for_text(page, "a.item-name", "A").await;
    click_text(page, "a.item-name", "A").await;
    wait_for_text(page, ".crumb.current", "A").await;
    wait_for_text(page, ".item-name", "memo.txt").await;
    assert_eq!(texts(page, ".crumb").await, ["Files", "B", "A"]);
    harness.finish().await;
}

#[tokio::test]
async fn act_on_several_entries() {
    let harness = Harness::start("select").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Files").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Files").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click_text(page, ".pane-title .toolbar button", "+ New File").await;
    type_into(page, ".modal input[name=name]", "a.txt").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".item-name", "a.txt").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    click_text(page, ".pane-title .toolbar button", "+ New Folder").await;
    type_into(page, ".modal input[name=name]", "F").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "F").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate("pick('.upload-menu input[multiple]', [new File(['bb'], 'b.txt')])")
        .await
        .expect("the file is picked");
    wait_for_text(page, ".item-name", "b.txt").await;

    // Check the two files: the toolbar turns into the selection's actions.
    for name in ["a.txt", "b.txt"] {
        check_row(page, name).await;
    }
    wait_for_text(page, ".selection-count", "2 selected · 2 B").await;
    screenshot(page, "selection").await;
    let zip: String = page
        .evaluate(
            "(async () => {
                const response = await fetch(document.querySelector('.selection-toolbar a').href);
                const text = new TextDecoder('latin1').decode(await response.arrayBuffer());
                return response.headers.get('content-type') + ' '
                    + text.includes('a.txt') + ' ' + text.includes('b.txt') + ' ' + text.includes('F/');
            })()",
        )
        .await
        .expect("the selection downloads")
        .into_value()
        .expect("a string");
    assert_eq!(
        zip, "application/zip true true false",
        "a zip of just the checked files"
    );

    // Move both into F at once.
    click_text(page, ".selection-toolbar button", "Move").await;
    wait_for_text(page, ".modal h2", "Move 2 items").await;
    click_text(page, ".modal .tree-name", "F").await;
    click(page, ".modal button[type=submit]").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 1",
    )
    .await;
    wait_until(
        page,
        "document.querySelector('.selection-toolbar') === null",
    )
    .await;

    // In F: select all, delete.
    click_text(page, "a.item-name", "F").await;
    wait_for_text(page, ".item-name", "b.txt").await;
    click(page, ".item-table thead .check-cell input").await;
    wait_for_text(page, ".selection-count", "2 selected · 2 B").await;
    click_text(page, ".selection-toolbar button", "Delete").await;
    wait_for_text(page, ".modal p", "Delete 2 items and everything in them?").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    harness.finish().await;
}

#[tokio::test]
async fn restore_from_the_trash() {
    let harness = Harness::start("trash").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Files").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Files").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click_text(page, ".pane-title .toolbar button", "+ New Folder").await;
    type_into(page, ".modal input[name=name]", "Old").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "Old").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    click_text(page, "a.item-name", "Old").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    click_text(page, ".pane-title .toolbar button", "+ New File").await;
    type_into(page, ".modal input[name=name]", "notes.txt").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".item-name", "notes.txt").await;
    wait_until(page, "document.querySelector('.modal') === null").await;

    // Delete the file, then its folder.
    click(page, ".item-table tbody tr .time-cell").await;
    click_text(page, ".details-actions button", "Delete").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    click_text(page, "a.crumb", "Files").await;
    wait_for_text(page, "a.item-name", "Old").await;
    click(page, ".item-table tbody tr .time-cell").await;
    click_text(page, ".details-actions button", "Delete").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;

    click_text(page, ".pane-title .toolbar a", "Trash").await;
    wait_for_text(page, ".crumb.current", "Trash").await;
    wait_until(
        page,
        "document.querySelectorAll('.trash-table tbody tr').length === 2",
    )
    .await;
    wait_for_text(page, ".trash-folder", "/Old").await;
    screenshot(page, "trash").await;

    // Restoring the file first: its folder is gone, so it goes to the root.
    page.evaluate(
        "[...document.querySelectorAll('.trash-table tbody tr')]
            .find(row => row.querySelector('.item-name').textContent === 'notes.txt')
            .querySelector('button').click()",
    )
    .await
    .expect("the restore button can be clicked");
    wait_for_text(page, ".notice a", "/notes.txt").await;
    wait_until(
        page,
        "document.querySelectorAll('.trash-table tbody tr').length === 1",
    )
    .await;
    click_text(page, ".trash-table button", "Restore").await;
    wait_for_text(page, ".notice a", "/Old").await;
    wait_for_text(page, ".empty-state p", "The trash is empty.").await;
    click_text(page, ".notice a", "/Old").await;
    wait_for_text(page, "a.item-name", "Old").await;
    wait_for_text(page, ".item-name", "notes.txt").await;
    harness.finish().await;
}

#[tokio::test]
async fn file_history() {
    let harness = Harness::start("history").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Files").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Files").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate("pick('.upload-menu input[multiple]', [new File(['one'], 'a.txt')])")
        .await
        .expect("the file is picked");
    wait_for_text(page, ".size-cell", "3 B").await;
    page.evaluate("pick('.upload-menu input[multiple]', [new File(['second'], 'a.txt')])")
        .await
        .expect("the file is picked again");
    wait_for_text(page, ".size-cell", "6 B").await;

    click(page, ".item-table tbody tr .time-cell").await;
    click_text(page, ".details-actions a", "History").await;
    wait_for_text(page, ".crumb.current", "History").await;
    wait_until(
        page,
        "document.querySelectorAll('.history-table tbody tr').length === 2",
    )
    .await;
    wait_for_text(page, ".current-version", "Current version").await;
    screenshot(page, "history").await;
    let old: String = page
        .evaluate(
            "(async () => {
                const link = document.querySelectorAll('.history-table tbody tr')[1].querySelector('a');
                return await (await fetch(link.href)).text();
            })()",
        )
        .await
        .expect("the old version downloads")
        .into_value()
        .expect("a string");
    assert_eq!(old, "one");

    click_text(page, ".history-table button", "Restore").await;
    wait_for_text(page, ".notice", "The version was restored.").await;
    wait_until(
        page,
        "document.querySelectorAll('.history-table tbody tr').length === 3",
    )
    .await;
    let current: String = page
        .evaluate(
            "(async () => {
                const link = document.querySelector('.history-table tbody tr.current a');
                return await (await fetch(link.href)).text();
            })()",
        )
        .await
        .expect("the current version downloads")
        .into_value()
        .expect("a string");
    assert_eq!(current, "one", "the restored version is current");
    harness.finish().await;
}

#[tokio::test]
async fn library_snapshots() {
    let harness = Harness::start("snapshots").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Files").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Files").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    for (content, size) in [("one", "3 B"), ("second", "6 B")] {
        page.evaluate(format!(
            "pick('.upload-menu input[multiple]', [new File([{}], 'a.txt')])",
            js_string(content)
        ))
        .await
        .expect("the file is picked");
        wait_for_text(page, ".size-cell", size).await;
    }
    page.evaluate("pick('.upload-menu input[multiple]', [new File(['bee'], 'b.txt')])")
        .await
        .expect("the file is picked");
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 2",
    )
    .await;

    // The list of changes, newest first; the snapshot after the first upload.
    click_text(page, ".pane-title .toolbar a", "History").await;
    wait_for_text(page, ".crumb.current", "History").await;
    wait_until(
        page,
        "document.querySelectorAll('.changes-table tbody tr:not(.day-row)').length >= 3",
    )
    .await;
    // Under the day's heading; each change lists its files (D-061).
    wait_until(
        page,
        "/^(Mon|Tues|Wednes|Thurs|Fri|Satur|Sun)day, \\d{1,2} (January|February|March|April|May|June|July|August|September|October|November|December) \\d{4}$/ \
           .test(document.querySelector('.changes-table .day-row th').innerText)",
    )
    .await;
    page.evaluate(
        "document.querySelectorAll('.changes-table tbody tr:not(.day-row)')[0] \
           .querySelector('.change-files-toggle').click()",
    )
    .await
    .expect("the files open");
    wait_for_text(page, ".change-files .change-name", "b.txt").await;
    wait_for_text(page, ".change-files .change-kind", "Added").await;
    screenshot(page, "changes").await;
    set_viewport(page, 390, 844, true).await;
    wait_until(
        page,
        "getComputedStyle(document.querySelector('.changes-table .day-row th')).display !== 'none'",
    )
    .await;
    assert!(!overflows(page).await, "the history fits a phone");
    wait_until(
        page,
        "document.querySelector('.side-nav').getBoundingClientRect().right <= 0",
    )
    .await;
    screenshot(page, "phone-changes").await;
    set_viewport(page, 1280, 800, false).await;

    // A name keeps the changes that touched it; a day before any, none.
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    type_into(page, ".changes-filter input[name=q]", "b.txt").await;
    page.evaluate("document.querySelector('.changes-filter').requestSubmit()")
        .await
        .expect("the filter is submitted");
    wait_until(page, "location.search === '?date=&q=b.txt'").await;
    wait_until(
        page,
        "document.querySelectorAll('.changes-table tbody tr:not(.day-row)').length === 1",
    )
    .await;
    page.evaluate(
        "document.querySelector('.changes-filter input[name=date]').value = '2000-01-01'; \
         document.querySelector('.changes-filter').requestSubmit()",
    )
    .await
    .expect("the filter is submitted");
    wait_for_text(page, ".empty-state p", "No changes match.").await;
    click_text(page, ".changes-filter a", "All changes").await;
    wait_until(
        page,
        "location.search === '' \
           && document.querySelectorAll('.changes-table tbody tr:not(.day-row)').length >= 3",
    )
    .await;
    page.evaluate(
        "document.querySelectorAll('.changes-table tbody tr:not(.day-row)')[2].querySelector('a').click()",
    )
    .await
    .expect("the snapshot link can be clicked");
    wait_for_text(page, ".crumb.current", "Snapshot").await;
    wait_for_text(page, ".snapshot-table .size-cell", "3 B").await;
    assert_eq!(texts(page, ".snapshot-table .item-name").await, ["a.txt"]);
    screenshot(page, "snapshot").await;
    let old: String = page
        .evaluate(
            "(async () => {
                const link = document.querySelector('.snapshot-table a.item-name');
                return await (await fetch(link.href)).text();
            })()",
        )
        .await
        .expect("the snapshot's file downloads")
        .into_value()
        .expect("a string");
    assert_eq!(old, "one");

    click_text(page, ".snapshot-table button", "Restore").await;
    wait_for_text(page, ".notice", "Restored to /a.txt").await;
    click_text(page, ".pane-title .toolbar button", "Restore library").await;
    wait_until(page, "document.querySelector('.modal') !== null").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".notice a", "Open it").await;
    click_text(page, ".notice a", "Open it").await;
    wait_for_text(page, ".size-cell", "3 B").await;
    assert_eq!(texts(page, ".item-table .item-name").await, ["a.txt"]);
    let current: String = page
        .evaluate(
            "(async () => {
                const link = document.querySelector('.item-table a.row-action[title=Download]');
                return await (await fetch(link.href)).text();
            })()",
        )
        .await
        .expect("the file downloads")
        .into_value()
        .expect("a string");
    assert_eq!(current, "one", "the library is as it was");
    harness.finish().await;
}

#[tokio::test]
async fn library_history_settings() {
    let harness = Harness::start("settings").await;
    harness.log_in().await;
    let page = &harness.page;
    wait_until(page, "document.querySelector('.empty-state') !== null").await;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Files").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "Files").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;

    // One year by default; switch to keeping everything.
    click(page, ".item-table tbody tr .time-cell").await;
    click_text(page, ".details-actions button", "History settings").await;
    wait_until(page, "document.querySelector('.space-used') !== null && document.querySelector('.space-used').innerText.startsWith('Space used')").await;
    wait_until(
        page,
        "document.querySelector('.modal input[value=year]').checked",
    )
    .await;
    screenshot(page, "history-settings").await;
    click(page, ".modal input[value=all]").await;
    click(page, ".modal button[type=submit]").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    click(page, ".item-table tbody tr .time-cell").await;
    click_text(page, ".details-actions button", "History settings").await;
    wait_until(
        page,
        "document.querySelector('.modal input[value=all]').checked",
    )
    .await;
    click(page, ".modal-close").await;
    wait_until(page, "document.querySelector('.modal') === null").await;

    // The trash says so.
    click_text(page, "a.item-name", "Files").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    click_text(page, ".pane-title .toolbar a", "Trash").await;
    wait_for_text(
        page,
        ".trash-note",
        "This library keeps deleted items until it is deleted.",
    )
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn act_on_a_file_page() {
    let harness = Harness::start("file_page").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Files").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Files").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate(
        r#"pick('.upload-menu input[multiple]', [
            new File(['name,qty\nApple,"3, fresh"\nPear,1\n'], 'data.csv'),
            new File([Uint8Array.from(atob('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=='), c => c.charCodeAt(0))], 'pic.png'),
        ])"#,
    )
    .await
    .expect("the files are picked");
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 2",
    )
    .await;

    // A CSV file is a table, or its text (D-062).
    click_text(page, "a.item-name", "data.csv").await;
    wait_for_text(page, ".crumb.current", "data.csv").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    assert_eq!(texts(page, ".csv-table thead th").await, ["name", "qty"]);
    assert_eq!(
        texts(page, ".csv-table tbody td").await,
        ["Apple", "3, fresh", "Pear", "1"]
    );
    screenshot(page, "file-csv").await;
    click_text(page, ".csv-tools button", "Show as text").await;
    wait_until(
        page,
        "getComputedStyle(document.querySelector('pre.preview-text')).display !== 'none' \
           && getComputedStyle(document.querySelector('.csv-wrap')).display === 'none'",
    )
    .await;

    // Starred from its page, and still after a reload.
    click(page, ".file-title .star").await;
    wait_until(
        page,
        "document.querySelector('.file-title .star.starred') !== null",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    page.reload().await.expect("the page reloads");
    wait_until(
        page,
        "document.querySelector('.file-title .star.starred') !== null",
    )
    .await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;

    // Shared by link from its page.
    click_text(page, ".pane-title .toolbar button", "Share").await;
    wait_until(
        page,
        "document.querySelector('.link-download button[type=submit]') !== null",
    )
    .await;
    click(page, ".link-download button[type=submit]").await;
    wait_until(
        page,
        "document.querySelector('.link-download .link-url-field')?.value.includes('/d/') === true",
    )
    .await;
    click(page, ".modal .modal-close").await;

    // Renamed: the page follows it.
    click_text(page, ".pane-title .toolbar button", "Rename").await;
    page.evaluate(
        "{ const input = document.querySelector('.modal input[name=name]'); input.value = 'table.csv'; \
           input.dispatchEvent(new Event('input', { bubbles: true })) }",
    )
    .await
    .expect("the name is typed");
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".crumb.current", "table.csv").await;
    wait_until(page, "location.search.includes('table.csv')").await;

    // The image: actual size and back, full screen.
    click_text(page, ".pane-title .toolbar a", "‹").await;
    wait_for_text(page, ".crumb.current", "pic.png").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click(page, ".zoom-button").await;
    wait_until(
        page,
        "document.querySelector('.preview-image-frame.zoomed') !== null",
    )
    .await;
    click(page, ".zoom-button").await;
    wait_until(
        page,
        "document.querySelector('.preview-image-frame.zoomed') === null",
    )
    .await;
    click_text(page, ".preview-image-tools button", "Full screen").await;
    wait_until(
        page,
        "document.fullscreenElement?.classList.contains('preview-image-frame') === true",
    )
    .await;
    page.evaluate("document.exitFullscreen()")
        .await
        .expect("full screen ends");

    // Deleted: back to its folder, without it.
    click_text(page, ".pane-title .toolbar button", "Delete").await;
    wait_for_text(page, ".modal strong", "pic.png").await;
    click(page, ".modal button[type=submit]").await;
    wait_until(page, "location.pathname.endsWith('/file') === false").await;
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 1",
    )
    .await;
    assert_eq!(texts(page, "a.item-name").await, ["table.csv"]);
    harness.finish().await;
}

#[tokio::test]
async fn documents_show_as_a_page() {
    let harness = Harness::start("document").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Docs").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Docs").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    // The text document LibreOffice made for larder-odf's tests.
    let bytes = include_bytes!("../../larder-odf/tests/fixtures/libreoffice-text.odt");
    let list: Vec<String> = bytes.iter().map(u8::to_string).collect();
    page.evaluate(format!(
        "pick('.upload-menu input[multiple]', [new File([new Uint8Array([{}])], 'plan.odt')])",
        list.join(",")
    ))
    .await
    .expect("the file is picked");
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 1",
    )
    .await;

    click_text(page, "a.item-name", "plan.odt").await;
    wait_for_text(page, ".odt-document .odt-p", "Quarterly plan").await;
    let shown: bool = page
        .evaluate(
            "(() => {
                const doc = document.querySelector('.odt-document');
                const bold = [...doc.querySelectorAll('span')].find(s => s.textContent === 'bold');
                const title = doc.querySelector('.odt-p');
                return getComputedStyle(bold).fontWeight === '700'
                    && getComputedStyle(title).fontSize === '32px'
                    && doc.querySelectorAll('ol.odt-list li, ul.odt-list li').length >= 5
                    && doc.querySelectorAll('table.odt-table td').length === 6
                    && doc.textContent.includes('日本語')
                    && doc.querySelector('script') === null;
            })()",
        )
        .await
        .expect("the page can be checked")
        .into_value()
        .expect("a bool");
    assert!(
        shown,
        "the document shows with its formatting, lists and table"
    );
    screenshot(page, "document").await;
    harness.finish().await;
}

#[tokio::test]
async fn documents_are_edited_and_saved() {
    let mut harness = Harness::start("editor").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Docs").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Docs").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    let bytes = include_bytes!("../../larder-odf/tests/fixtures/libreoffice-text.odt");
    let list: Vec<String> = bytes.iter().map(u8::to_string).collect();
    page.evaluate(format!(
        "pick('.upload-menu input[multiple]', [new File([new Uint8Array([{}])], 'plan.odt')])",
        list.join(",")
    ))
    .await
    .expect("the file is picked");
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 1",
    )
    .await;
    click_text(page, "a.item-name", "plan.odt").await;
    let editable = "document.querySelector('article.odt-editable')?.isContentEditable === true";
    wait_until(page, editable).await;
    wait_for_text(page, ".editor-status", "All changes saved").await;

    // Typing at the end of the title, Enter, and a new line.
    let caret_at_end = |paragraph: usize| {
        format!(
            "(() => {{
                const article = document.querySelector('article.odt-editable');
                article.focus();
                const p = article.querySelector('[data-p=\"{paragraph}\"]');
                const range = document.createRange();
                range.selectNodeContents(p);
                range.collapse(false);
                const selection = getSelection();
                selection.removeAllRanges();
                selection.addRange(range);
            }})()"
        )
    };
    page.evaluate(caret_at_end(0))
        .await
        .expect("the caret is placed");
    let article = page
        .find_element("article.odt-editable")
        .await
        .expect("the page is there");
    article.type_str(" now").await.expect("typing works");
    article.press_key("Enter").await.expect("Enter works");
    article.type_str("Added line").await.expect("typing works");
    wait_for_text(page, "[data-p=\"0\"]", "Quarterly plan now").await;
    wait_for_text(page, "[data-p=\"1\"]", "Added line").await;
    // Ctrl+S saves at once (and must not trip over the edit in hand).
    page.evaluate(
        "document.querySelector('article.odt-editable').dispatchEvent(new KeyboardEvent('keydown', \
         { key: 's', ctrlKey: true, bubbles: true, cancelable: true }))",
    )
    .await
    .expect("the shortcut is sent");
    wait_for_text(page, ".editor-status", "All changes saved").await;

    // Italic from the toolbar, over a selection. (The line continues the
    // title's style, which is bold already.)
    page.evaluate(
        "(() => {
            const text = document.querySelector('[data-p=\"1\"]').firstChild;
            getSelection().setBaseAndExtent(text, 0, text, 5);
        })()",
    )
    .await
    .expect("the word is selected");
    click(page, ".editor-bar button[aria-label^=\"Italic\"]").await;
    wait_until(
        page,
        "[...document.querySelectorAll('[data-p=\"1\"] span')]
            .some(span => span.textContent === 'Added' && getComputedStyle(span).fontStyle === 'italic')",
    )
    .await;

    // Undo takes back the italic; redo puts it back.
    click(page, ".editor-bar button[aria-label=\"Undo\"]").await;
    wait_until(
        page,
        "document.querySelector('[data-p=\"1\"] span') === null",
    )
    .await;
    click(page, ".editor-bar button[aria-label=\"Redo\"]").await;
    wait_until(
        page,
        "document.querySelector('[data-p=\"1\"] span')?.textContent === 'Added'",
    )
    .await;

    // Saved a moment later; the reloaded page shows the edits.
    wait_for_text(page, ".editor-status", "All changes saved").await;
    page.reload().await.expect("the page reloads");
    wait_until(page, editable).await;
    wait_for_text(page, "[data-p=\"0\"]", "Quarterly plan now").await;
    let kept: bool = page
        .evaluate(
            "[...document.querySelectorAll('[data-p=\"1\"] span')]
                .some(span => span.textContent === 'Added' && getComputedStyle(span).fontStyle === 'italic')",
        )
        .await
        .expect("the page can be checked")
        .into_value()
        .expect("a bool");
    assert!(kept, "the italic word was saved");
    screenshot(page, "editor").await;

    // Someone else saves meanwhile: the next save stops, and the edits can
    // go to a copy.
    page.evaluate(
        "(async () => {
            const library = location.pathname.split('/')[2];
            const href = `/api/v1/libraries/${library}/upload?path=${encodeURIComponent('/plan.odt')}`;
            const bytes = await (await fetch(href.replace('upload', 'download'))).arrayBuffer();
            await fetch(href, { method: 'PUT', body: bytes });
        })()",
    )
    .await
    .expect("the other save goes");
    page.evaluate(caret_at_end(1))
        .await
        .expect("the caret is placed");
    article.type_str("!").await.expect("typing works");
    wait_until(
        page,
        "document.querySelector('.editor-conflict p')?.textContent.includes('Someone else saved') === true",
    )
    .await;
    wait_until(
        page,
        "document.querySelector('.editor-status')?.textContent.startsWith('Not saved') === true",
    )
    .await;
    mark_page(page).await;
    click_text(page, ".editor-conflict button", "Save my copy").await;
    wait_until(
        page,
        "decodeURIComponent(location.search).includes('plan (my copy')",
    )
    .await;
    // The copy's own page, not the one left behind.
    wait_until(
        page,
        "document.querySelector('.crumb.current')?.textContent.includes('(my copy') === true",
    )
    .await;
    wait_until(page, editable).await;
    wait_for_text(page, "[data-p=\"1\"]", "Added line!").await;
    assert_not_reloaded(page, "\"Save my copy\" of a document").await;
    // The refused save is the conflict itself.
    let unexpected: Vec<String> = drain(&mut harness.problems)
        .into_iter()
        .filter(|problem| !(problem.contains("412") && problem.contains("/upload?path=/plan.odt")))
        .collect();
    assert!(
        unexpected.is_empty(),
        "browser reported problems: {unexpected:#?}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn documents_are_edited_together() {
    let harness = Harness::start("doclive").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Together").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Together").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    let bytes = include_bytes!("../../larder-odf/tests/fixtures/libreoffice-text.odt");
    let list: Vec<String> = bytes.iter().map(u8::to_string).collect();
    page.evaluate(format!(
        "pick('.upload-menu input[multiple]', [new File([new Uint8Array([{}])], 'plan.odt')])",
        list.join(",")
    ))
    .await
    .expect("the file is picked");
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 1",
    )
    .await;
    click_text(page, "a.item-name", "plan.odt").await;
    let editable = "document.querySelector('article.odt-editable')?.isContentEditable === true";
    wait_until(page, editable).await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    // The caret at the end of paragraph `paragraph`, where typing goes.
    let caret_at_end = |paragraph: usize| {
        format!(
            "(() => {{
                const article = document.querySelector('article.odt-editable');
                article.focus();
                const p = article.querySelector('[data-p=\"{paragraph}\"]');
                const range = document.createRange();
                range.selectNodeContents(p);
                range.collapse(false);
                const selection = getSelection();
                selection.removeAllRanges();
                selection.addRange(range);
            }})()"
        )
    };

    // The same document in a second tab: each sees the other.
    let address = page.url().await.expect("an address").expect("a page");
    let other = harness
        .browser
        .new_page(address.as_str())
        .await
        .expect("a second page opens");
    let mut other_problems = collect_problems(&other).await;
    wait_until(&other, "document.body.hasAttribute('data-hydrated')").await;
    wait_until(&other, editable).await;
    wait_for_text(&other, ".editor-status", "All changes saved").await;
    wait_until(
        page,
        "document.querySelector('.editor-people')?.innerText.includes('Alice') === true",
    )
    .await;
    wait_until(
        &other,
        "document.querySelector('.editor-people')?.innerText.includes('Alice') === true",
    )
    .await;

    // A change on one shows on the other.
    page.evaluate(caret_at_end(0))
        .await
        .expect("the caret is placed");
    let article = page
        .find_element("article.odt-editable")
        .await
        .expect("the page is there");
    article.type_str(" together").await.expect("typing works");
    wait_for_text(&other, "[data-p=\"0\"]", "Quarterly plan together").await;

    // Where the other one's selection is shows here, in their colour.
    other
        .evaluate(caret_at_end(1))
        .await
        .expect("the caret is placed");
    wait_until(
        page,
        "document.querySelector('[data-p=\"1\"]')?.classList.contains('peer') === true",
    )
    .await;
    wait_until(
        page,
        "document.querySelector('[data-p=\"1\"]')?.dataset.peer === 'Alice'",
    )
    .await;

    // Undo takes back the other tab's change, and its own alone.
    let other_article = other
        .find_element("article.odt-editable")
        .await
        .expect("the page is there");
    other_article.type_str("!").await.expect("typing works");
    wait_until(
        page,
        "document.querySelector('[data-p=\"1\"]')?.innerText.endsWith('!') === true",
    )
    .await;
    click(&other, ".editor-bar button[aria-label=\"Undo\"]").await;
    wait_until(
        page,
        "document.querySelector('[data-p=\"1\"]')?.innerText.endsWith('!') === false",
    )
    .await;
    wait_for_text(page, "[data-p=\"0\"]", "Quarterly plan together").await;
    wait_until(
        &other,
        "document.querySelector('.editor-bar button[aria-label=\"Undo\"]').disabled",
    )
    .await;
    screenshot(page, "document-together").await;

    // The second tab goes; the first is alone again, and the session
    // saves. Its changes are saved before it goes: a page with changes
    // of its own asks before it leaves, and the asking blocks a headless
    // close, leaving its connection open.
    wait_for_text(&other, ".editor-status", "All changes saved").await;
    other.close().await.expect("the second page closes");
    wait_until(page, "document.querySelector('.editor-people') === null").await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    page.reload().await.expect("the page reloads");
    wait_until(page, editable).await;
    wait_for_text(page, "[data-p=\"0\"]", "Quarterly plan together").await;
    let seen = drain(&mut other_problems);
    assert!(
        seen.is_empty(),
        "the second page reported problems: {seen:#?}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn word_files_show_and_open_in_the_editor() {
    let harness = Harness::start("wordfile").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Docs").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Docs").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    let file = |bytes: &[u8], name: &str| {
        let list: Vec<String> = bytes.iter().map(u8::to_string).collect();
        format!("new File([new Uint8Array([{}])], '{name}')", list.join(","))
    };
    page.evaluate(format!(
        "pick('.upload-menu input[multiple]', [{}, {}])",
        file(
            include_bytes!("../../larder-odf/tests/fixtures/libreoffice-text.docx"),
            "plan.docx"
        ),
        file(
            include_bytes!("../../larder-odf/tests/fixtures/libreoffice-picture.docx"),
            "picture.docx"
        ),
    ))
    .await
    .expect("the files are picked");
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 2",
    )
    .await;

    // Shown as a document, its picture read from the Word file; not
    // editable as it is, and not converted to other formats.
    click_text(page, "a.item-name", "picture.docx").await;
    wait_until(
        page,
        "(() => {
            const img = document.querySelector('article .odt-picture');
            return img !== null && img.complete && img.naturalWidth === 40;
        })()",
    )
    .await;
    screenshot(page, "word-file").await;
    let offered: bool = page
        .evaluate(
            "document.querySelector('article.odt-editable') === null
             && document.querySelector('a[title=\"Download as Markdown\"]') === null",
        )
        .await
        .expect("checked")
        .into_value()
        .expect("a boolean");
    assert!(offered, "neither edited in place nor converted");

    // "Open in editor" makes an editable copy beside it.
    click_text(page, ".breadcrumbs a.crumb", "Docs").await;
    click_text(page, "a.item-name", "plan.docx").await;
    wait_for_text(page, "article h1", "Quarterly plan").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click_text(page, ".pane-title .toolbar button", "Open in editor").await;
    wait_for_text(page, ".crumb.current", "plan.odt").await;
    wait_until(
        page,
        "document.querySelector('article.odt-editable')?.isContentEditable === true",
    )
    .await;
    wait_for_text(page, "article h1", "Quarterly plan").await;
    assert_eq!(
        texts(page, "article li").await,
        [
            "First point",
            "Second point\n\nNested point",
            "Nested point",
            "Step one",
            "Step two"
        ]
    );
    click_text(page, ".breadcrumbs a.crumb", "Docs").await;
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 3",
    )
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn spreadsheets_show_as_tables() {
    let harness = Harness::start("sheets").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Sums").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Sums").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    let file = |bytes: &[u8], name: &str| {
        let list: Vec<String> = bytes.iter().map(u8::to_string).collect();
        format!("new File([new Uint8Array([{}])], '{name}')", list.join(","))
    };
    page.evaluate(format!(
        "pick('.upload-menu input[multiple]', [{}, {}])",
        file(
            include_bytes!("../../larder-odf/tests/fixtures/libreoffice-budget.ods"),
            "budget.ods"
        ),
        file(
            include_bytes!("../../larder-odf/tests/fixtures/libreoffice-budget.xlsx"),
            "budget.xlsx"
        ),
    ))
    .await
    .expect("the files are picked");
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 2",
    )
    .await;

    // An OpenDocument spreadsheet opens in the editor for those who may
    // change it (D-099): `spreadsheets_are_edited_and_saved`.
    for name in ["budget.xlsx"] {
        click_text(page, "a.item-name", name).await;
        wait_for_text(page, ".sheet-tabs a", "Budget").await;
        assert_eq!(
            texts(page, "#sheet-1 tbody tr:nth-child(4) td").await,
            ["Total", "1,247.00", ""],
            "{name}: the merged cell and the formula's value"
        );
        assert_eq!(
            texts(page, "#sheet-1 tbody tr:nth-child(2) td").await,
            ["Paper", "12.50", "2024-03-01", "25%"],
            "{name}: formatted values"
        );
        // Not edited here, nor offered in other formats: copied as a
        // spreadsheet to edit (D-106).
        let offered: Vec<String> = page
            .evaluate(
                "[...document.querySelectorAll('.pane-title .toolbar button, .pane-title .toolbar a')]
                    .map(each => each.textContent)
                    .filter(text => /Edit|Open in editor|Excel|CSV/.test(text))",
            )
            .await
            .expect("checked")
            .into_value()
            .expect("strings");
        assert_eq!(offered, ["Open in editor"], "{name}: a copy to edit");
        // A sheet's link goes to it, on the same page.
        click_text(page, ".sheet-tabs a", "Notes").await;
        wait_until(page, "location.hash === '#sheet-2'").await;
        assert_eq!(
            texts(page, "#sheet-2 tbody td").await,
            ["café 日本語", "line one\nline two"]
        );
        if name == "budget.xlsx" {
            page.evaluate("window.scrollTo(0, 0)")
                .await
                .expect("it scrolls");
            screenshot(page, "spreadsheet").await;
        }
        click_text(page, ".breadcrumbs a.crumb", "Sums").await;
        wait_until(
            page,
            "document.querySelectorAll('.item-table tbody tr').length === 2",
        )
        .await;
    }

    // "Open in editor" makes a spreadsheet beside the workbook, opened
    // for editing without loading the page again.
    click_text(page, "a.item-name", "budget.xlsx").await;
    wait_for_text(page, ".sheet-tabs a", "Budget").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    mark_page(page).await;
    click_text(page, ".pane-title .toolbar button", "Open in editor").await;
    wait_for_text(page, ".crumb.current", "budget (1).ods").await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    assert_not_reloaded(page, "Open in editor").await;
    wait_for_text(
        page,
        ".sheet-edit tr[data-r=\"3\"] td[data-c=\"2\"]",
        "1,247.00",
    )
    .await;
    assert_eq!(
        texts(page, ".sheet-tabs button.sheet-tab:not(.add-sheet)").await,
        ["Budget", "Notes"]
    );
    harness.finish().await;
}

#[tokio::test]
async fn spreadsheets_are_edited_and_saved() {
    let mut harness = Harness::start("sheeteditor").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Sums").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Sums").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    let bytes = include_bytes!("../../larder-odf/tests/fixtures/libreoffice-budget.ods");
    let list: Vec<String> = bytes.iter().map(u8::to_string).collect();
    page.evaluate(format!(
        "pick('.upload-menu input[multiple]', [new File([new Uint8Array([{}])], 'budget.ods')])",
        list.join(",")
    ))
    .await
    .expect("the file is picked");
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 1",
    )
    .await;
    click_text(page, "a.item-name", "budget.ods").await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    wait_until(
        page,
        "document.querySelector('.sheet-edit table.sheet-grid[data-sheet=\"0\"]') !== null",
    )
    .await;
    assert_eq!(
        texts(page, ".sheet-tabs button.sheet-tab:not(.add-sheet)").await,
        ["Budget", "Notes"]
    );
    let cell =
        |row: u32, column: u32| format!(".sheet-edit tr[data-r=\"{row}\"] td[data-c=\"{column}\"]");
    let input_value = "document.querySelector('.formula-input').value";

    // A cell shows what it holds in the formula bar.
    click(page, &cell(1, 1)).await;
    wait_for_text(page, ".cell-name", "B2").await;
    wait_until(page, &format!("{input_value} === '12.5'")).await;
    // Typing over it, then Enter, changes it and what uses it.
    let grid = page
        .find_element(".sheet-edit")
        .await
        .expect("the grid is there");
    grid.type_str("20").await.expect("typing works");
    let input = page
        .find_element(".formula-input")
        .await
        .expect("the formula bar is there");
    input.press_key("Enter").await.expect("Enter works");
    wait_for_text(page, ".cell-name", "B3").await;
    wait_for_text(page, &cell(3, 2), "1,254.50").await;

    // A formula typed as LibreOffice shows them.
    click(page, &cell(5, 0)).await;
    grid.type_str("=sum(B2:B3)*2").await.expect("typing works");
    input.press_key("Enter").await.expect("Enter works");
    wait_for_text(page, &cell(5, 0), "2509").await;
    // One Larder can't read is refused, and stays to be put right.
    click(page, &cell(6, 0)).await;
    grid.type_str("=SUM(").await.expect("typing works");
    input.press_key("Enter").await.expect("Enter works");
    wait_until(page, "document.querySelector('.cell-problem') !== null").await;
    wait_for_text(page, ".cell-name", "A7").await;
    input.press_key("Escape").await.expect("Escape works");
    wait_until(page, "document.querySelector('.cell-problem') === null").await;

    // Saved a moment later; the reloaded page has the changes.
    wait_for_text(page, ".editor-status", "All changes saved").await;
    page.reload().await.expect("the page reloads");
    wait_for_text(page, ".editor-status", "All changes saved").await;
    wait_for_text(page, &cell(3, 2), "1,254.50").await;
    click(page, &cell(5, 0)).await;
    wait_until(page, &format!("{input_value} === '=SUM(B2:B3)*2'")).await;
    screenshot(page, "spreadsheet-editor").await;

    // The other sheet.
    click_text(page, ".sheet-tabs .sheet-tab", "Notes").await;
    wait_until(
        page,
        "document.querySelector('.sheet-edit table.sheet-grid[data-sheet=\"1\"]') !== null",
    )
    .await;
    wait_for_text(page, &cell(0, 0), "café 日本語").await;
    // A cell's line breaks show in the formula bar, and passing through
    // it changes nothing.
    click(page, &cell(1, 0)).await;
    wait_until(page, &format!("{input_value} === 'line one\\nline two'")).await;
    click(page, &cell(0, 0)).await;
    wait_for_text(page, ".cell-name", "A1").await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    assert_eq!(texts(page, &cell(1, 0)).await, ["line one\nline two"]);
    // Scrolling to the end draws the rows after the window.
    page.evaluate(
        "(() => {
            const grid = document.querySelector('.sheet-edit');
            grid.scrollTop = grid.scrollHeight;
            grid.dispatchEvent(new Event('scroll'));
        })()",
    )
    .await
    .expect("it scrolls");
    wait_until(
        page,
        "Number(document.querySelector('.sheet-edit table').dataset.top) > 0",
    )
    .await;

    // Someone else saves meanwhile: the next save stops, and the changes
    // can go to a copy.
    page.evaluate(
        "(async () => {
            const library = location.pathname.split('/')[2];
            const href = `/api/v1/libraries/${library}/upload?path=${encodeURIComponent('/budget.ods')}`;
            const bytes = await (await fetch(href.replace('upload', 'download'))).arrayBuffer();
            await fetch(href, { method: 'PUT', body: bytes });
        })()",
    )
    .await
    .expect("the other save goes");
    click_text(page, ".sheet-tabs .sheet-tab", "Budget").await;
    wait_until(
        page,
        "document.querySelector('.sheet-edit table.sheet-grid[data-sheet=\"0\"]') !== null",
    )
    .await;
    click(page, &cell(0, 3)).await;
    wait_for_text(page, ".cell-name", "D1").await;
    grid.type_str("Mine").await.expect("typing works");
    input.press_key("Enter").await.expect("Enter works");
    wait_until(
        page,
        "document.querySelector('.editor-conflict p')?.textContent.includes('Someone else saved') === true",
    )
    .await;
    mark_page(page).await;
    click_text(page, ".editor-conflict button", "Save my copy").await;
    wait_until(
        page,
        "decodeURIComponent(location.search).includes('budget (my copy')",
    )
    .await;
    // The copy's own page, not the one left behind.
    wait_until(
        page,
        "document.querySelector('.crumb.current')?.textContent.includes('(my copy') === true",
    )
    .await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    wait_for_text(page, &cell(0, 3), "Mine").await;
    assert_not_reloaded(page, "\"Save my copy\" of a spreadsheet").await;
    // The refused save is the conflict itself.
    let unexpected: Vec<String> = drain(&mut harness.problems)
        .into_iter()
        .filter(|problem| {
            !(problem.contains("412") && problem.contains("/upload?path=/budget.ods"))
        })
        .collect();
    assert!(
        unexpected.is_empty(),
        "browser reported problems: {unexpected:#?}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn spreadsheets_are_edited_together() {
    let harness = Harness::start("sheetlive").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Together").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Together").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    let bytes = include_bytes!("../../larder-odf/tests/fixtures/libreoffice-budget.ods");
    let list: Vec<String> = bytes.iter().map(u8::to_string).collect();
    page.evaluate(format!(
        "pick('.upload-menu input[multiple]', [new File([new Uint8Array([{}])], 'budget.ods')])",
        list.join(",")
    ))
    .await
    .expect("the file is picked");
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 1",
    )
    .await;
    click_text(page, "a.item-name", "budget.ods").await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    let cell =
        |row: u32, column: u32| format!(".sheet-edit tr[data-r=\"{row}\"] td[data-c=\"{column}\"]");
    let input_value = "document.querySelector('.formula-input').value";

    // The same spreadsheet in a second tab: each sees the other.
    let address = page.url().await.expect("an address").expect("a page");
    let other = harness
        .browser
        .new_page(address.as_str())
        .await
        .expect("a second page opens");
    let mut other_problems = collect_problems(&other).await;
    wait_until(&other, "document.body.hasAttribute('data-hydrated')").await;
    wait_for_text(&other, ".editor-status", "All changes saved").await;
    wait_until(
        page,
        "document.querySelector('.editor-people')?.innerText.includes('Alice') === true",
    )
    .await;
    wait_until(
        &other,
        "document.querySelector('.editor-people')?.innerText.includes('Alice') === true",
    )
    .await;

    // A change on one shows on the other, and what uses it with it.
    click(page, &cell(1, 1)).await;
    wait_for_text(page, ".cell-name", "B2").await;
    let grid = page.find_element(".sheet-edit").await.expect("the grid");
    let input = page
        .find_element(".formula-input")
        .await
        .expect("the formula bar");
    grid.type_str("20").await.expect("typing works");
    input.press_key("Enter").await.expect("Enter works");
    wait_for_text(&other, &cell(3, 2), "1,254.50").await;

    // Where each one's selection is shows on the other.
    click(&other, &cell(4, 0)).await;
    wait_for_text(&other, ".cell-name", "A5").await;
    wait_until(
        page,
        &format!(
            "document.querySelector({})?.classList.contains('peer') === true",
            js_string(&cell(4, 0))
        ),
    )
    .await;
    wait_until(
        page,
        &format!(
            "document.querySelector({})?.dataset.peer === 'Alice'",
            js_string(&cell(4, 0))
        ),
    )
    .await;

    // Undo takes back one's own change only.
    let other_grid = other.find_element(".sheet-edit").await.expect("the grid");
    let other_input = other
        .find_element(".formula-input")
        .await
        .expect("the formula bar");
    other_grid.type_str("=1+1").await.expect("typing works");
    other_input.press_key("Enter").await.expect("Enter works");
    wait_for_text(page, &cell(4, 0), "2").await;
    click(&other, ".sheet-tools button[aria-label=Undo]").await;
    wait_until(
        page,
        &format!(
            "document.querySelector({}).innerText.trim() === ''",
            js_string(&cell(4, 0))
        ),
    )
    .await;
    wait_for_text(page, &cell(3, 2), "1,254.50").await;
    wait_until(
        &other,
        "document.querySelector('.sheet-tools button[aria-label=Undo]').disabled",
    )
    .await;
    screenshot(page, "spreadsheet-together").await;

    // The second tab goes; the first is alone again, and the session
    // saves. Its changes are saved before it goes: a page with changes
    // of its own asks before it leaves, and the asking blocks a headless
    // close, leaving its connection open.
    wait_for_text(&other, ".editor-status", "All changes saved").await;
    other.close().await.expect("the second page closes");
    wait_until(page, "document.querySelector('.editor-people') === null").await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    page.reload().await.expect("the page reloads");
    wait_for_text(page, ".editor-status", "All changes saved").await;
    click(page, &cell(1, 1)).await;
    wait_until(page, &format!("{input_value} === '20'")).await;
    let seen = drain(&mut other_problems);
    assert!(
        seen.is_empty(),
        "the second page reported problems: {seen:#?}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn spreadsheet_cells_are_formatted() {
    let harness = Harness::start("sheetformat").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Looks").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Looks").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    let bytes = include_bytes!("../../larder-odf/tests/fixtures/libreoffice-budget.ods");
    let list: Vec<String> = bytes.iter().map(u8::to_string).collect();
    page.evaluate(format!(
        "pick('.upload-menu input[multiple]', [new File([new Uint8Array([{}])], 'budget.ods')])",
        list.join(",")
    ))
    .await
    .expect("the file is picked");
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 1",
    )
    .await;
    click_text(page, "a.item-name", "budget.ods").await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    mark_page(page).await;
    let cell =
        |row: u32, column: u32| format!(".sheet-edit tr[data-r=\"{row}\"] td[data-c=\"{column}\"]");
    let style_has = |row: u32, column: u32, text: &str| {
        format!(
            "(document.querySelector('{}')?.getAttribute('style') ?? '').includes('{text}')",
            cell(row, column).replace('\'', "\\'")
        )
    };
    let choose = |label: &str, value: &str| {
        format!(
            "(() => {{
                const field = document.querySelector('.sheet-format [aria-label=\"{label}\"]');
                field.value = '{value}';
                field.dispatchEvent(new Event('change', {{ bubbles: true }}));
            }})()"
        )
    };
    let shift_click = |row: u32, column: u32| {
        format!(
            "(() => {{
                const cell = document.querySelector('.sheet-edit tr[data-r=\"{row}\"] td[data-c=\"{column}\"]');
                const box = cell.getBoundingClientRect();
                cell.dispatchEvent(new MouseEvent('mousedown', {{ bubbles: true, shiftKey: true,
                    clientX: box.x + 2, clientY: box.y + 2 }}));
                window.dispatchEvent(new MouseEvent('mouseup'));
            }})()"
        )
    };

    // Bold from the toolbar, shown pressed; off again with Ctrl+B.
    click(page, &cell(1, 0)).await;
    click(page, ".sheet-format button[aria-label=\"Bold\"]").await;
    wait_until(page, &style_has(1, 0, "font-weight:bold")).await;
    wait_until(
        page,
        "document.querySelector('.sheet-format button[aria-label=\"Bold\"]').getAttribute('aria-pressed') === 'true'",
    )
    .await;
    page.evaluate(
        "document.querySelector('.sheet-edit').dispatchEvent(new KeyboardEvent('keydown', \
         { key: 'b', ctrlKey: true, bubbles: true, cancelable: true }))",
    )
    .await
    .expect("pressed");
    wait_until(
        page,
        "document.querySelector('.sheet-format button[aria-label=\"Bold\"]').getAttribute('aria-pressed') === 'false'",
    )
    .await;
    // Italic stays, for the reload.
    click(page, ".sheet-format button[aria-label=\"Italic\"]").await;
    wait_until(page, &style_has(1, 0, "font-style:italic")).await;

    // The costs as percentages: shown again at once.
    click(page, &cell(1, 1)).await;
    page.evaluate(shift_click(2, 1))
        .await
        .expect("shift-clicked");
    wait_for_text(page, ".cell-name", "B2:B3").await;
    page.evaluate(choose("Number format", "percent"))
        .await
        .expect("chosen");
    wait_for_text(page, &cell(1, 1), "1250.00%").await;
    wait_for_text(page, &cell(2, 1), "123450.00%").await;

    // Borders round every cell, and a background.
    click(page, &cell(0, 0)).await;
    page.evaluate(choose("Borders", "all"))
        .await
        .expect("chosen");
    wait_until(page, &style_has(0, 0, "border-top:0.75pt solid #000000")).await;
    page.evaluate(
        "(() => {
            const field = document.querySelector('.sheet-format input[aria-label=\"Background colour\"]');
            field.value = '#ffff00';
            field.dispatchEvent(new Event('change', { bubbles: true }));
        })()",
    )
    .await
    .expect("chosen");
    wait_until(page, &style_has(0, 0, "background-color:#ffff00")).await;

    // Four empty cells merged, and split again.
    click(page, &cell(6, 3)).await;
    page.evaluate(shift_click(7, 4))
        .await
        .expect("shift-clicked");
    click(page, ".sheet-format button[aria-label=\"Merge cells\"]").await;
    wait_until(
        page,
        &format!(
            "document.querySelector('{}')?.getAttribute('colspan') === '2'",
            cell(6, 3).replace('\'', "\\'")
        ),
    )
    .await;
    // Pressed while a cell it covers is selected; pressing splits it.
    wait_until(
        page,
        "document.querySelector('.sheet-format button[aria-label=\"Merge cells\"]').getAttribute('aria-pressed') === 'true'",
    )
    .await;
    screenshot(page, "spreadsheet-format").await;
    click(page, ".sheet-format button[aria-label=\"Merge cells\"]").await;
    wait_until(
        page,
        &format!(
            "document.querySelector('{}')?.getAttribute('colspan') === null",
            cell(6, 3).replace('\'', "\\'")
        ),
    )
    .await;
    assert_not_reloaded(page, "Formatting cells").await;

    // Saved; the reloaded page has it.
    wait_for_text(page, ".editor-status", "All changes saved").await;
    page.reload().await.expect("the page reloads");
    wait_for_text(page, ".editor-status", "All changes saved").await;
    wait_for_text(page, &cell(1, 1), "1250.00%").await;
    wait_until(page, &style_has(0, 0, "border-top:0.75pt solid #000000")).await;
    wait_until(page, &style_has(0, 0, "background-color:#ffff00")).await;
    wait_until(page, &style_has(1, 0, "font-style:italic")).await;
    assert!(
        !page
            .evaluate(style_has(1, 0, "font-weight:bold"))
            .await
            .expect("read")
            .into_value::<bool>()
            .expect("a bool"),
        "bold was turned off"
    );
}

#[tokio::test]
async fn spreadsheet_rows_columns_and_sheets_change() {
    let harness = Harness::start("sheetlayout").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Books").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Books").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    let bytes = include_bytes!("../../larder-odf/tests/fixtures/libreoffice-budget.ods");
    let list: Vec<String> = bytes.iter().map(u8::to_string).collect();
    page.evaluate(format!(
        "pick('.upload-menu input[multiple]', [new File([new Uint8Array([{}])], 'budget.ods')])",
        list.join(",")
    ))
    .await
    .expect("the file is picked");
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 1",
    )
    .await;
    click_text(page, "a.item-name", "budget.ods").await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    mark_page(page).await;
    let cell =
        |row: u32, column: u32| format!(".sheet-edit tr[data-r=\"{row}\"] td[data-c=\"{column}\"]");
    let tool = |label: &str| format!(".sheet-tools button[title^=\"{label}\"]");
    // The total's digits, separators left out.
    let total_is = |row: u32, digits: &str| {
        format!(
            "document.querySelector('{}')?.textContent.replace(/[^0-9]/g, '').startsWith('{digits}') === true",
            cell(row, 2).replace('\'', "\\'")
        )
    };
    wait_until(page, &total_is(3, "1247")).await;

    // A row inserted above "Ink": the total moves down, its formula
    // pointing at Ink's new place, not at the new row.
    click(page, &cell(2, 0)).await;
    click(page, &tool("Insert rows")).await;
    wait_for_text(page, &cell(3, 0), "Ink").await;
    wait_until(page, &total_is(4, "1247")).await;
    click(page, &cell(2, 1)).await;
    let grid = page
        .find_element(".sheet-edit")
        .await
        .expect("the grid is there");
    grid.type_str("100").await.expect("typing works");
    let input = page
        .find_element(".formula-input")
        .await
        .expect("the formula bar is there");
    input.press_key("Enter").await.expect("Enter works");
    click(page, &cell(4, 2)).await;
    wait_until(
        page,
        "document.querySelector('.formula-input').value === '=B2+B4'",
    )
    .await;
    wait_until(page, &total_is(4, "1247")).await;

    // Deleting it takes the row away again.
    click(page, &cell(2, 0)).await;
    click(page, &tool("Delete the selected rows")).await;
    wait_for_text(page, &cell(2, 0), "Ink").await;
    wait_until(page, &total_is(3, "1247")).await;
    click(page, &cell(3, 2)).await;
    wait_until(
        page,
        "document.querySelector('.formula-input').value === '=B2+B3'",
    )
    .await;

    // A column inserted at A, then deleted.
    click(page, &cell(0, 0)).await;
    click(page, &tool("Insert columns")).await;
    wait_for_text(page, &cell(0, 1), "Item").await;
    click(page, &tool("Delete the selected columns")).await;
    wait_for_text(page, &cell(0, 0), "Item").await;

    // Sorting the two items by name, both ways: rows move whole.
    click(page, &cell(2, 3)).await;
    page.evaluate(
        "(() => {
            const cell = document.querySelector('.sheet-edit tr[data-r=\"1\"] td[data-c=\"0\"]');
            const box = cell.getBoundingClientRect();
            cell.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, shiftKey: true,
                clientX: box.x + 2, clientY: box.y + 2 }));
            window.dispatchEvent(new MouseEvent('mouseup'));
        })()",
    )
    .await
    .expect("shift-clicked");
    wait_for_text(page, ".cell-name", "A2:D3").await;
    click(page, &tool("Sort by the selected column, smallest")).await;
    wait_for_text(page, &cell(1, 0), "Ink").await;
    wait_for_text(page, &cell(1, 1), "1,234.50").await;
    wait_for_text(page, &cell(2, 0), "Paper").await;
    click(page, &tool("Sort by the selected column, largest")).await;
    wait_for_text(page, &cell(1, 0), "Paper").await;
    wait_until(page, &total_is(3, "1247")).await;

    // A sheet added, renamed by double-click, moved first; deleted, and
    // back with undo.
    let tabs = || "[...document.querySelectorAll('.sheet-tabs button.sheet-tab:not(.add-sheet)')].map(tab => tab.textContent).join('|')";
    let before: String = page
        .evaluate(tabs())
        .await
        .expect("read")
        .into_value()
        .expect("text");
    click(page, ".sheet-tabs .add-sheet").await;
    wait_until(
        page,
        &format!(
            "{}.split('|').length === {}",
            tabs(),
            before.split('|').count() + 1
        ),
    )
    .await;
    page.evaluate(
        "document.querySelector('.sheet-tab.shown').dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))",
    )
    .await
    .expect("double-clicked");
    let field = page
        .find_element("input.sheet-tab.renaming")
        .await
        .expect("the name can be typed");
    page.evaluate("document.querySelector('input.sheet-tab.renaming').value = ''")
        .await
        .expect("emptied");
    field.type_str("Plans").await.expect("typing works");
    field.press_key("Enter").await.expect("Enter works");
    wait_for_text(page, ".sheet-tab.shown", "Plans").await;
    click(page, ".sheet-menu summary").await;
    screenshot(page, "spreadsheet-sheets").await;
    // Left until it is first.
    for _ in 0..before.split('|').count() {
        click_text(page, ".sheet-menu-items button", "Move left").await;
        click(page, ".sheet-menu summary").await;
    }
    wait_until(page, &format!("{}.startsWith('Plans|')", tabs())).await;
    click_text(page, ".sheet-menu-items button", "Delete").await;
    wait_until(page, &format!("{} === {before:?}", tabs())).await;
    click(page, ".sheet-tools button[aria-label=\"Undo\"]").await;
    wait_until(page, &format!("{}.startsWith('Plans|')", tabs())).await;
    assert_not_reloaded(page, "Changing rows, columns and sheets").await;

    // Saved; the reloaded page has it.
    wait_for_text(page, ".editor-status", "All changes saved").await;
    page.reload().await.expect("the page reloads");
    wait_for_text(page, ".editor-status", "All changes saved").await;
    wait_until(page, &format!("{}.startsWith('Plans|')", tabs())).await;
    click_text(page, ".sheet-tabs button.sheet-tab", "Budget").await;
    wait_for_text(page, &cell(1, 0), "Paper").await;
    wait_until(page, &total_is(3, "1247")).await;
}

#[tokio::test]
async fn spreadsheet_ranges_are_copied_filled_and_undone() {
    let harness = Harness::start("sheetranges").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Sums").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Sums").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    let bytes = include_bytes!("../../larder-odf/tests/fixtures/libreoffice-budget.ods");
    let list: Vec<String> = bytes.iter().map(u8::to_string).collect();
    page.evaluate(format!(
        "pick('.upload-menu input[multiple]', [new File([new Uint8Array([{}])], 'budget.ods')])",
        list.join(",")
    ))
    .await
    .expect("the file is picked");
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 1",
    )
    .await;
    click_text(page, "a.item-name", "budget.ods").await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    let cell =
        |row: u32, column: u32| format!(".sheet-edit tr[data-r=\"{row}\"] td[data-c=\"{column}\"]");
    let grid = page
        .find_element(".sheet-edit")
        .await
        .expect("the grid is there");
    // A clipboard event on the grid, its data kept to look at.
    let clipboard = |kind: &str, setup: &str| {
        format!(
            "(() => {{
                const data = new DataTransfer();
                {setup}
                document.querySelector('.sheet-edit').focus();
                document.querySelector('.sheet-edit').dispatchEvent(
                    new ClipboardEvent('{kind}', {{ clipboardData: data, bubbles: true, cancelable: true }}));
                return data.getData('text/plain');
            }})()"
        )
    };

    // A range by Shift+click, copied as text other programs read.
    click(page, &cell(1, 0)).await;
    page.evaluate(
        "(() => {
            const cell = document.querySelector('.sheet-edit tr[data-r=\"2\"] td[data-c=\"1\"]');
            const box = cell.getBoundingClientRect();
            cell.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, shiftKey: true,
                clientX: box.x + 2, clientY: box.y + 2 }));
            window.dispatchEvent(new MouseEvent('mouseup'));
        })()",
    )
    .await
    .expect("shift-clicked");
    wait_for_text(page, ".cell-name", "A2:B3").await;
    assert_eq!(
        page.evaluate("document.querySelectorAll('.sheet-edit td.in-range').length")
            .await
            .expect("counted")
            .into_value::<u32>()
            .expect("a number"),
        4
    );
    let copied: String = page
        .evaluate(clipboard("copy", ""))
        .await
        .expect("copied")
        .into_value()
        .expect("text");
    assert_eq!(copied, "Paper\t12.50\nInk\t1,234.50\n");

    // Pasted here, whole: at D6.
    click(page, &cell(5, 3)).await;
    page.evaluate(clipboard(
        "paste",
        &format!("data.setData('text/plain', {copied:?});"),
    ))
    .await
    .expect("pasted");
    wait_for_text(page, &cell(6, 4), "1,234.50").await;
    wait_for_text(page, ".cell-name", "D6:E7").await;
    screenshot(page, "spreadsheet-range").await;

    // A table from another program, each cell read as typed.
    click(page, &cell(9, 0)).await;
    page.evaluate(clipboard(
        "paste",
        "data.setData('text/html', '<meta charset=\"utf-8\"><table><tr><td>7</td><td>=A10*2</td><td><img src=x onerror=\"alert(1)\">x<br>y\\n  z</td></tr></table>');
         data.setData('text/plain', '7\\t=A10*2\\tx');",
    ))
    .await
    .expect("pasted");
    // Column B shows two decimals.
    wait_for_text(page, &cell(9, 1), "14.00").await;
    // A line break kept, the HTML's own spacing one space.
    wait_until(
        page,
        &format!(
            "document.querySelector('{}').innerText === 'x\\ny z'",
            cell(9, 2).replace('\'', "\\'")
        ),
    )
    .await;

    // Fill down with Ctrl+D over a range chosen by Shift+arrows.
    click(page, &cell(11, 0)).await;
    grid.type_str("5").await.expect("typing works");
    let input = page
        .find_element(".formula-input")
        .await
        .expect("the formula bar is there");
    input.press_key("Enter").await.expect("Enter works");
    click(page, &cell(11, 0)).await;
    let key = |key: &str, extra: &str| {
        format!(
            "document.querySelector('.sheet-edit').dispatchEvent(new KeyboardEvent('keydown', \
             {{ key: '{key}', {extra} bubbles: true, cancelable: true }}))"
        )
    };
    for _ in 0..2 {
        page.evaluate(key("ArrowDown", "shiftKey: true,"))
            .await
            .expect("extended");
    }
    wait_for_text(page, ".cell-name", "A12:A14").await;
    page.evaluate(key("d", "ctrlKey: true,"))
        .await
        .expect("filled");
    wait_for_text(page, &cell(13, 0), "5").await;

    // Undo takes the fill back; redo puts it back; Ctrl+Z again.
    click(page, ".sheet-tools button[aria-label=\"Undo\"]").await;
    wait_until(
        page,
        &format!(
            "document.querySelector('{}').textContent === ''",
            cell(13, 0).replace('\'', "\\'")
        ),
    )
    .await;
    click(page, ".sheet-tools button[aria-label=\"Redo\"]").await;
    wait_for_text(page, &cell(13, 0), "5").await;
    page.evaluate(key("z", "ctrlKey: true,"))
        .await
        .expect("undone");
    wait_until(
        page,
        &format!(
            "document.querySelector('{}').textContent === ''",
            cell(13, 0).replace('\'', "\\'")
        ),
    )
    .await;

    // Delete empties a range; cut copies and empties.
    click(page, &cell(5, 3)).await;
    page.evaluate(key("ArrowRight", "shiftKey: true,"))
        .await
        .expect("extended");
    page.evaluate(key("Delete", "")).await.expect("deleted");
    wait_until(
        page,
        &format!(
            "document.querySelector('{}').textContent === ''",
            cell(5, 4).replace('\'', "\\'")
        ),
    )
    .await;
    click(page, &cell(9, 1)).await;
    let cut: String = page
        .evaluate(clipboard("cut", ""))
        .await
        .expect("cut")
        .into_value()
        .expect("text");
    assert_eq!(cut, "14.00\n");
    wait_until(
        page,
        &format!(
            "document.querySelector('{}').textContent === ''",
            cell(9, 1).replace('\'', "\\'")
        ),
    )
    .await;

    // An empty clipboard (a picture, say) pastes nothing.
    click(page, &cell(9, 0)).await;
    page.evaluate(clipboard("paste", "")).await.expect("pasted");
    // Saved; the reloaded page has it all.
    wait_for_text(page, ".editor-status", "All changes saved").await;
    page.reload().await.expect("the page reloads");
    wait_for_text(page, ".editor-status", "All changes saved").await;
    wait_for_text(page, &cell(6, 4), "1,234.50").await;
    wait_for_text(page, &cell(11, 0), "5").await;
    assert_eq!(texts(page, &cell(12, 0)).await, [""]);
    assert_eq!(texts(page, &cell(5, 4)).await, [""]);
    assert_eq!(texts(page, &cell(9, 0)).await, ["7"]);
    assert_eq!(texts(page, &cell(9, 1)).await, [""]);
    harness.finish().await;
}

#[tokio::test]
async fn presentations_show_their_slides() {
    let harness = Harness::start("slides").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Talks").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Talks").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    let file = |bytes: &[u8], name: &str| {
        let list: Vec<String> = bytes.iter().map(u8::to_string).collect();
        format!("new File([new Uint8Array([{}])], '{name}')", list.join(","))
    };
    page.evaluate(format!(
        "pick('.upload-menu input[multiple]', [{}, {}])",
        file(
            include_bytes!("../../larder-odf/tests/fixtures/libreoffice-deck.odp"),
            "deck.odp"
        ),
        file(
            include_bytes!("../../larder-odf/tests/fixtures/libreoffice-deck.pptx"),
            "deck.pptx"
        ),
    ))
    .await
    .expect("the files are picked");
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 2",
    )
    .await;

    for name in ["deck.odp", "deck.pptx"] {
        click_text(page, "a.item-name", name).await;
        wait_for_text(page, "#slide-1 .slide-text p", "Quarterly review").await;
        assert_eq!(
            texts(page, "#slide-2 .slide-text p").await,
            [
                "Goals",
                "•Ship the editor",
                "•With tables",
                "•Café and 日本語"
            ],
            "{name}: the bullets and their levels"
        );
        assert_eq!(
            texts(page, ".slide-number").await,
            ["1 / 3", "2 / 3", "3 / 3"],
            "{name}"
        );
        // The picture loads from the file (40 pixels wide), drawn at its
        // place: 8 cm of a 28 cm slide.
        let loaded = "(() => {
            const img = document.querySelector('#slide-3 .slide-picture');
            const slide = document.querySelector('#slide-3 .slide-page');
            return img !== null && img.complete && img.naturalWidth === 40
                && Math.abs(img.getBoundingClientRect().width / slide.getBoundingClientRect().width - 8 / 28) < 0.01;
        })()";
        wait_until(page, loaded).await;
        if name == "deck.pptx" {
            screenshot(page, "slides").await;
        }
        click_text(page, ".breadcrumbs a.crumb", "Talks").await;
        wait_until(
            page,
            "document.querySelectorAll('.item-table tbody tr').length === 2",
        )
        .await;
    }
    harness.finish().await;
}

#[tokio::test]
async fn pictures_show_in_documents() {
    let harness = Harness::start("picture").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Docs").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Docs").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    let bytes = include_bytes!("../../larder-odf/tests/fixtures/libreoffice-picture.odt");
    let list: Vec<String> = bytes.iter().map(u8::to_string).collect();
    page.evaluate(format!(
        "pick('.upload-menu input[multiple]', [new File([new Uint8Array([{}])], 'picture.odt')])",
        list.join(",")
    ))
    .await
    .expect("the file is picked");
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 1",
    )
    .await;
    click_text(page, "a.item-name", "picture.odt").await;
    // The picture itself, loaded (40 pixels wide), drawn at its width in
    // the document (1.6665in, 160 CSS pixels).
    let loaded = "(() => {
        const img = document.querySelector('article .odt-picture');
        return img !== null && img.complete && img.naturalWidth === 40
            && Math.round(img.getBoundingClientRect().width) === 160;
    })()";
    wait_until(page, loaded).await;
    let editable = "document.querySelector('article.odt-editable')?.isContentEditable === true";
    wait_until(page, editable).await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    wait_until(page, loaded).await;

    // It downloads as Markdown, as a web page with its picture in it,
    // and as a Word file (a zip).
    page.evaluate(
        "Promise.all(['Download as Markdown', 'Download as a web page', 'Download as a Word file']
            .map(title => fetch(document.querySelector(`a[title=\"${title}\"]`).href)
                .then(r => r.text())))
            .then(([markdown, html, word]) => { window.exported = { markdown, html, word }; })",
    )
    .await
    .expect("the exports download");
    wait_until(
        page,
        "window.exported?.markdown.startsWith('Before the picture.') === true
            && window.exported.html.includes('data:image/png;base64,')
            && window.exported.word.startsWith('PK')",
    )
    .await;

    // Typing beside it redraws its paragraph; the picture stays.
    page.evaluate(
        "(() => {
            const article = document.querySelector('article.odt-editable');
            article.focus();
            const p = article.querySelector('[data-p=\"1\"]');
            const range = document.createRange();
            range.selectNodeContents(p);
            range.collapse(false);
            getSelection().removeAllRanges();
            getSelection().addRange(range);
        })()",
    )
    .await
    .expect("the caret is placed");
    let article = page
        .find_element("article.odt-editable")
        .await
        .expect("the page is there");
    article.type_str(" Caption").await.expect("typing works");
    wait_for_text(page, "[data-p=\"1\"]", "Caption").await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    page.reload().await.expect("the page reloads");
    wait_until(page, loaded).await;
    wait_for_text(page, "[data-p=\"1\"]", "Caption").await;
    wait_until(page, editable).await;

    // A picture chosen from the computer goes in at the caret. The test
    // stands in for the file chooser, handing over the same picture.
    let picture: Vec<String> = fixture_picture(bytes).iter().map(u8::to_string).collect();
    page.evaluate(format!(
        "(() => {{
            const article = document.querySelector('article.odt-editable');
            article.focus();
            const p = article.querySelector('[data-p=\"0\"]');
            const range = document.createRange();
            range.selectNodeContents(p);
            range.collapse(false);
            getSelection().removeAllRanges();
            getSelection().addRange(range);
            HTMLInputElement.prototype.click = function () {{
                const files = new DataTransfer();
                files.items.add(new File([new Uint8Array([{}])], 'Blue box.png', {{ type: 'image/png' }}));
                this.files = files.files;
                this.dispatchEvent(new Event('change'));
            }};
        }})()",
        picture.join(",")
    ))
    .await
    .expect("the chooser is stood in for");
    click(page, ".editor-bar button[aria-label=\"Insert picture\"]").await;
    wait_until(
        page,
        "document.querySelector('[data-p=\"0\"] .odt-picture')?.src.startsWith('blob:') === true
         && document.querySelector('[data-p=\"0\"] .odt-picture').alt === 'Blue box'",
    )
    .await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    page.reload().await.expect("the page reloads");
    // Both now come from the saved document.
    wait_until(
        page,
        "[...document.querySelectorAll('article .odt-picture')]
            .filter(img => img.complete && img.naturalWidth === 40 && img.src.includes('/picture?')).length === 2",
    )
    .await;
    screenshot(page, "editor-picture").await;

    // A picture alone on the clipboard (a screenshot) pastes as a
    // picture.
    wait_until(page, editable).await;
    page.evaluate(format!(
        "(() => {{
            const article = document.querySelector('article.odt-editable');
            article.focus();
            const p = article.querySelector('[data-p=\"2\"]');
            const range = document.createRange();
            range.selectNodeContents(p);
            range.collapse(false);
            getSelection().removeAllRanges();
            getSelection().addRange(range);
            const data = new DataTransfer();
            data.items.add(new File([new Uint8Array([{}])], 'image.png', {{ type: 'image/png' }}));
            article.dispatchEvent(new ClipboardEvent('paste', {{
                clipboardData: data, bubbles: true, cancelable: true }}));
        }})()",
        picture.join(",")
    ))
    .await
    .expect("the paste is sent");
    wait_until(
        page,
        "document.querySelector('[data-p=\"2\"] .odt-picture')?.src.startsWith('blob:') === true",
    )
    .await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    harness.finish().await;
}

#[tokio::test]
async fn new_spreadsheets_open_for_editing() {
    let harness = Harness::start("newsheet").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Sums").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Sums").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    mark_page(page).await;
    click_text(page, ".toolbar button", "+ New Spreadsheet").await;
    type_into(page, ".modal input[name=name]", "Budget").await;
    click(page, ".modal button[type=submit]").await;
    wait_until(
        page,
        "decodeURIComponent(location.search).includes('?p=/Budget.ods')",
    )
    .await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    assert_not_reloaded(page, "A new spreadsheet").await;
    assert_eq!(
        texts(page, ".sheet-tabs button.sheet-tab:not(.add-sheet)").await,
        ["Sheet1"]
    );
    let cell = ".sheet-edit tr[data-r=\"0\"] td[data-c=\"0\"]";
    click(page, cell).await;
    page.find_element(".sheet-edit")
        .await
        .expect("the grid is there")
        .type_str("42")
        .await
        .expect("typing works");
    page.find_element(".formula-input")
        .await
        .expect("the formula bar is there")
        .press_key("Enter")
        .await
        .expect("Enter works");
    wait_for_text(page, cell, "42").await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    page.reload().await.expect("the page reloads");
    wait_for_text(page, ".editor-status", "All changes saved").await;
    wait_for_text(page, cell, "42").await;
    // It downloads as an Excel workbook and as CSV, from the file's
    // buttons and its sheet's menu (D-105).
    let fetched: Vec<String> = page
        .evaluate(
            "(async () => {
                const link = text => [...document.querySelectorAll('a.button')]
                    .find(a => a.textContent === text);
                const excel = await fetch(link('Excel').href);
                const bytes = new Uint8Array(await excel.arrayBuffer());
                const csv = await fetch(link('CSV').href);
                const menu = document.querySelector('.sheet-menu-items a');
                const sheet = await fetch(menu.href);
                return [
                    excel.headers.get('content-type'),
                    String.fromCharCode(bytes[0], bytes[1]),
                    await csv.text(),
                    menu.textContent,
                    await sheet.text(),
                ];
            })()",
        )
        .await
        .expect("the downloads load")
        .into_value()
        .expect("strings");
    assert_eq!(
        fetched,
        [
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "PK",
            "42\r\n",
            "Download as CSV",
            "42\r\n",
        ]
    );

    // A second, unnamed: the default name.
    click_text(page, ".breadcrumbs a.crumb", "Sums").await;
    wait_for_text(page, "a.item-name", "Budget.ods").await;
    click_text(page, ".toolbar button", "+ New Spreadsheet").await;
    click(page, ".modal button[type=submit]").await;
    wait_until(
        page,
        "decodeURIComponent(location.search).includes('?p=/Untitled spreadsheet.ods')",
    )
    .await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    harness.finish().await;
}

#[tokio::test]
async fn new_documents_open_for_editing() {
    let harness = Harness::start("newdocument").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Docs").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Docs").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    click_text(page, ".toolbar button", "+ New Document").await;
    type_into(page, ".modal input[name=name]", "Minutes").await;
    click(page, ".modal button[type=submit]").await;
    wait_until(
        page,
        "decodeURIComponent(location.search).includes('?p=/Minutes.odt') \
         && document.querySelector('article.odt-editable')?.isContentEditable === true",
    )
    .await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    let article = page
        .find_element("article.odt-editable")
        .await
        .expect("the page is there");
    article.click().await.expect("the page takes the caret");
    article.type_str("First line").await.expect("typing works");
    wait_for_text(page, "[data-p=\"0\"]", "First line").await;
    // A table from the menu, typed into, a row added.
    click(page, ".editor-bar button[aria-label=\"Table\"]").await;
    let row_actions_off: bool = page
        .evaluate(
            "[...document.querySelectorAll('.tool-menu-item')]
                .find(item => item.textContent === 'Delete row').disabled",
        )
        .await
        .expect("the menu can be read")
        .into_value()
        .expect("a bool");
    assert!(row_actions_off, "row actions wait for a table");
    click_text(page, ".tool-menu-item", "Insert 2 × 2").await;
    wait_until(
        page,
        "document.querySelectorAll('article.odt-editable table tr').length === 2",
    )
    .await;
    article.type_str("Cell").await.expect("typing works");
    wait_for_text(page, "article.odt-editable td", "Cell").await;
    click(page, ".editor-bar button[aria-label=\"Table\"]").await;
    click_text(page, ".tool-menu-item", "Insert row below").await;
    wait_until(
        page,
        "document.querySelectorAll('article.odt-editable table tr').length === 3",
    )
    .await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    page.reload().await.expect("the page reloads");
    wait_for_text(page, "[data-p=\"0\"]", "First line").await;
    wait_until(
        page,
        "document.querySelectorAll('article.odt-editable table tr').length === 3 \
         && document.querySelector('article.odt-editable td').textContent === 'Cell'",
    )
    .await;
    screenshot(page, "editor-table").await;

    // Formatted paste: another program's HTML, its formatting kept and
    // its script left out. (After the reload, once editing is back.)
    wait_until(
        page,
        "document.querySelector('article.odt-editable')?.isContentEditable === true",
    )
    .await;
    page.evaluate(
        r#"(() => {
            const article = document.querySelector('article.odt-editable');
            article.focus();
            const last = [...article.querySelectorAll('[data-p]')].pop();
            const range = document.createRange();
            range.selectNodeContents(last);
            range.collapse(false);
            getSelection().removeAllRanges();
            getSelection().addRange(range);
            const data = new DataTransfer();
            data.setData('text/plain', 'Pasted heading\nBold and link');
            data.setData('text/html', '<meta charset="utf-8"><h2>Pasted heading</h2>'
                + '<p><b>Bold</b> and <a href="https://example.com/">link</a>'
                + '<img src="x" onerror="window.pwned = true"><script>window.pwned = true</script></p>');
            article.dispatchEvent(new ClipboardEvent('paste', {
                clipboardData: data, bubbles: true, cancelable: true }));
        })()"#,
    )
    .await
    .expect("the paste is sent");
    let pasted = "(() => {
        const article = document.querySelector('article.odt-editable');
        const bold = [...article.querySelectorAll('span')]
            .find(span => span.textContent === 'Bold');
        const link = [...article.querySelectorAll('a')]
            .find(a => a.textContent === 'link');
        return bold !== undefined && Number(getComputedStyle(bold).fontWeight) >= 600
            && link?.getAttribute('href') === 'https://example.com/'
            && [...article.querySelectorAll('[data-p]')]
                .some(p => p.textContent === 'Pasted heading')
            && window.pwned === undefined;
    })()";
    wait_until(page, pasted).await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    page.reload().await.expect("the page reloads");
    wait_until(page, pasted).await;
    wait_until(
        page,
        "document.querySelector('article.odt-editable')?.isContentEditable === true",
    )
    .await;
    // With no name, a default one.
    page.evaluate("history.back()")
        .await
        .expect("the folder shows again");
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click_text(page, ".toolbar button", "+ New Document").await;
    click(page, ".modal button[type=submit]").await;
    wait_until(
        page,
        "decodeURIComponent(location.search).includes('?p=/Untitled document.odt')",
    )
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn preview_files() {
    let harness = Harness::start("preview").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Files").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Files").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate(
        r#"pick('.upload-menu input[multiple]', [
            new File(['plain text\n'], 'a.txt'),
            new File(['# Notes\n\n<script>window.pwned = 1</script>\n\n[bad](javascript:window.pwned=2)\n\n- one\n- two\n'], 'notes.md'),
            new File([Uint8Array.from(atob('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=='), c => c.charCodeAt(0))], 'pic.png'),
            new File(['%PDF-1.4\n%EOF\n'], 'z.pdf'),
        ])"#,
    )
    .await
    .expect("the files are picked");
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 4",
    )
    .await;

    // Markdown is rendered with nothing active in it.
    click_text(page, "a.item-name", "notes.md").await;
    wait_for_text(page, ".preview-markdown h1", "Notes").await;
    assert_eq!(texts(page, ".preview-markdown li").await, ["one", "two"]);
    let safe: bool = page
        .evaluate(
            "document.querySelector('.preview-markdown script') === null
             && window.pwned === undefined
             && document.querySelector('.preview-markdown').textContent.includes('<script>')
             && [...document.querySelectorAll('.preview-markdown a')]
                 .every(link => link.getAttribute('href') === '#')",
        )
        .await
        .expect("the page can be checked")
        .into_value()
        .expect("a bool");
    assert!(safe, "the script is text and the link goes nowhere");
    screenshot(page, "preview-markdown").await;

    // Next is the image, served inline by the view endpoint.
    click_text(page, ".pane-title .toolbar a", "›").await;
    wait_for_text(page, ".crumb.current", "pic.png").await;
    wait_until(
        page,
        "document.querySelector('.preview-image')?.complete
         && document.querySelector('.preview-image').naturalWidth === 1",
    )
    .await;
    // Then the PDF, in a frame on the view endpoint, as a PDF the browser
    // shows itself (no CSP, D-029).
    click_text(page, ".pane-title .toolbar a", "›").await;
    wait_for_text(page, ".crumb.current", "z.pdf").await;
    let pdf: String = page
        .evaluate(
            "(async () => {
                const frame = document.querySelector('iframe.preview-pdf');
                if (!frame || !frame.src.includes('/view?path=')) return 'no frame';
                const response = await fetch(frame.src);
                return response.headers.get('content-type') + ' '
                    + response.headers.has('content-security-policy');
            })()",
        )
        .await
        .expect("the frame can be checked")
        .into_value()
        .expect("a string");
    assert_eq!(pdf, "application/pdf false");
    // Back three times: the text file.
    click_text(page, ".pane-title .toolbar a", "‹").await;
    wait_for_text(page, ".crumb.current", "pic.png").await;
    click_text(page, ".pane-title .toolbar a", "‹").await;
    wait_for_text(page, ".crumb.current", "notes.md").await;
    click_text(page, ".pane-title .toolbar a", "‹").await;
    wait_for_text(page, ".preview-text", "plain text").await;
    screenshot(page, "preview-text").await;
    harness.finish().await;
}

#[tokio::test]
async fn text_files_are_edited() {
    let mut harness = Harness::start("textedit").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Texts").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Texts").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate(
        r#"pick('.upload-menu input[multiple]', [new File(['# Notes\r\n\r\nfirst\r\n'], 'notes.md')])"#,
    )
    .await
    .expect("the file is picked");
    wait_for_text(page, "a.item-name", "notes.md").await;
    click_text(page, "a.item-name", "notes.md").await;
    wait_for_text(page, ".preview-markdown h1", "Notes").await;

    // "Edit" opens the text beside its page; edits are saved, with the
    // file's own line ends.
    click_text(page, ".pane-title .toolbar a", "Edit").await;
    let ready = "(() => {
        const area = document.querySelector('textarea.text-area');
        return area !== null && !area.readOnly && area.value === '# Notes\\n\\nfirst\\n';
    })()";
    wait_until(page, ready).await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    let edit = "(() => {
        const area = document.querySelector('textarea.text-area');
        area.focus();
        area.value += '\\n- added\\n';
        area.dispatchEvent(new Event('input', { bubbles: true }));
    })()";
    page.evaluate(edit).await.expect("the text is edited");
    wait_for_text(page, ".text-preview li", "added").await;
    wait_for_text(page, ".editor-status", "All changes saved").await;
    screenshot(page, "text-editor").await;
    let saved: String = page
        .evaluate(
            "fetch(document.querySelector('.pane-title a[download]').href).then(r => r.text())",
        )
        .await
        .expect("the file is read")
        .into_value()
        .expect("a string");
    assert_eq!(
        saved, "# Notes\r\n\r\nfirst\r\n\r\n- added\r\n",
        "line ends kept"
    );

    // "Done" at once after an edit saves it first, then shows the file
    // as saved; "Edit" again.
    page.evaluate(
        "(() => {
            const area = document.querySelector('textarea.text-area');
            area.value += '- quick\\n';
            area.dispatchEvent(new Event('input', { bubbles: true }));
        })()",
    )
    .await
    .expect("the text is edited");
    mark_page(page).await;
    click_text(page, ".pane-title .toolbar button", "Done").await;
    wait_until(
        page,
        "document.querySelector('textarea.text-area') === null",
    )
    .await;
    wait_until(
        page,
        "[...document.querySelectorAll('.preview-markdown li')].map(li => li.textContent).join() === 'added,quick'",
    )
    .await;
    assert_not_reloaded(page, "\"Done\"").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click_text(page, ".pane-title .toolbar a", "Edit").await;
    wait_until(
        page,
        "(() => {
            const area = document.querySelector('textarea.text-area');
            return area !== null && !area.readOnly && area.value.endsWith('- quick\\n');
        })()",
    )
    .await;

    // Someone else saves meanwhile: the next save stops, and the edits go
    // to a copy.
    let other: u16 = page
        .evaluate(
            "fetch(`/api/v1/libraries/${location.pathname.split('/')[2]}/upload?path=/notes.md`,
                { method: 'PUT', body: 'theirs' }).then(r => r.status)",
        )
        .await
        .expect("saved elsewhere")
        .into_value()
        .expect("a status");
    assert_eq!(other, 200, "the other save goes through");
    page.evaluate(edit).await.expect("the text is edited again");
    wait_until(
        page,
        "document.querySelector('.editor-conflict button') !== null",
    )
    .await;
    mark_page(page).await;
    click_text(page, ".editor-conflict button", "Save my copy").await;
    wait_until(
        page,
        "document.querySelector('.crumb.current')?.textContent.includes('(my copy') === true",
    )
    .await;
    wait_for_text(page, ".preview-markdown li", "added").await;
    assert_not_reloaded(page, "\"Save my copy\" of a text file").await;

    // The file itself holds the other save.
    click_text(page, ".breadcrumbs a.crumb", "Texts").await;
    click_text(page, "a.item-name", "notes.md").await;
    wait_for_text(page, ".preview-markdown p", "theirs").await;

    // Mixed line ends would change in a text area: no "Edit", and why.
    click_text(page, ".breadcrumbs a.crumb", "Texts").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate(r#"pick('.upload-menu input[multiple]', [new File(['a\r\nb\n'], 'mixed.txt')])"#)
        .await
        .expect("the file is picked");
    click_text(page, "a.item-name", "mixed.txt").await;
    wait_for_text(
        page,
        ".file-facts",
        "Larder edits text files of up to 1 MiB, in UTF-8, whose lines all end the same way.",
    )
    .await;
    assert!(
        !texts(page, ".pane-title .toolbar a")
            .await
            .contains(&"Edit".to_owned()),
        "no Edit for mixed line ends"
    );
    // The refused save is the conflict itself.
    let unexpected: Vec<String> = drain(&mut harness.problems)
        .into_iter()
        .filter(|problem| !(problem.contains("412") && problem.contains("/upload?path=/notes.md")))
        .collect();
    assert!(
        unexpected.is_empty(),
        "browser reported problems: {unexpected:#?}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn image_thumbnails() {
    let harness = Harness::start("thumbs").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Photos").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Photos").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate(
        r#"(async () => {
            const canvas = document.createElement('canvas');
            canvas.width = 480;
            canvas.height = 320;
            const context = canvas.getContext('2d');
            const gradient = context.createLinearGradient(0, 0, 480, 320);
            gradient.addColorStop(0, '#f0932b');
            gradient.addColorStop(1, '#2d6cdf');
            context.fillStyle = gradient;
            context.fillRect(0, 0, 480, 320);
            const blob = await new Promise(done => canvas.toBlob(done, 'image/jpeg', 0.9));
            pick('.upload-menu input[multiple]', [
                new File([blob], 'sunset.jpg'),
                new File(['not really a png'], 'broken.png'),
                new File(['words'], 'notes.txt'),
            ]);
        })()"#,
    )
    .await
    .expect("the files are picked");
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 3",
    )
    .await;
    // The photo's thumbnail loads; the broken image's is the grey blank, and
    // the text file has no thumbnail at all.
    let row = |name: &str| {
        format!(
            "[...document.querySelectorAll('.item-table tbody tr')]
                .find(row => row.querySelector('.item-name').textContent.trim() === {})",
            js_string(name)
        )
    };
    wait_until(
        page,
        &format!(
            "(() => {{ const img = {}.querySelector('img.thumb');
                return img !== null && img.complete && img.naturalWidth === 64 && img.naturalHeight === 43; }})()",
            row("sunset.jpg")
        ),
    )
    .await;
    wait_until(
        page,
        &format!(
            "(() => {{ const img = {}.querySelector('img.thumb');
                return img !== null && img.complete && img.naturalWidth === 64; }})()",
            row("broken.png")
        ),
    )
    .await;
    let plain: bool = page
        .evaluate(format!(
            "{}.querySelector('img') === null",
            row("notes.txt")
        ))
        .await
        .expect("the row can be checked")
        .into_value()
        .expect("a bool");
    assert!(plain, "no thumbnail for text");
    // The details panel shows the large one.
    page.evaluate(format!(
        "{}.querySelector('.time-cell').click()",
        row("sunset.jpg")
    ))
    .await
    .expect("the row can be clicked");
    wait_until(
        page,
        "(() => { const img = document.querySelector('.details-panel img.details-thumb');
            return img !== null && img.complete && img.naturalWidth === 256; })()",
    )
    .await;
    screenshot(page, "thumbnails").await;

    // The grid view, remembered across a reload: the server renders it too.
    // (At this width the details panel covers the toolbar; close it first.)
    click(page, ".details-panel .modal-close").await;
    wait_until(page, "document.querySelector('.details-panel') === null").await;
    click(page, ".view-toggle button[aria-label='Grid view']").await;
    wait_until(
        page,
        "document.querySelectorAll('.item-grid .tile').length === 3
         && document.querySelector('.item-table') === null",
    )
    .await;
    wait_until(
        page,
        "(() => { const img = document.querySelector('.tile img.tile-thumb');
            return img !== null && img.complete && img.naturalWidth === 256; })()",
    )
    .await;
    // The mark goes with the old document, so the wait below can't pass on
    // it before the reload replaces it.
    page.evaluate("window.beforeReload = true; location.reload()")
        .await
        .expect("the page reloads");
    wait_until(
        page,
        "window.beforeReload === undefined
         && document.body.hasAttribute('data-hydrated')
         && document.querySelectorAll('.item-grid .tile').length === 3",
    )
    .await;
    let pressed: String = page
        .evaluate(
            "document.querySelector(\".view-toggle button[aria-label='Grid view']\")
                .getAttribute('aria-pressed')",
        )
        .await
        .expect("the toggle can be read")
        .into_value()
        .expect("a string");
    assert_eq!(pressed, "true");
    screenshot(page, "grid").await;
    // A tile's checkbox checks it; its name opens it.
    page.evaluate(
        "[...document.querySelectorAll('.tile')]
            .find(tile => tile.textContent.includes('notes.txt'))
            .querySelector('.tile-check').click()",
    )
    .await
    .expect("the checkbox can be clicked");
    wait_for_text(page, ".selection-count", "1 selected · 5 B").await;
    click_text(page, ".tile-name", "sunset.jpg").await;
    wait_until(
        page,
        "(() => { const img = document.querySelector('img.preview-image');
            return img !== null && img.complete && img.naturalWidth === 480; })()",
    )
    .await;
    // Back to the table.
    page.evaluate("history.back()")
        .await
        .expect("the page goes back");
    wait_for_text(page, ".tile-name", "sunset.jpg").await;
    click(page, ".view-toggle button[aria-label='List view']").await;
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 3",
    )
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn share_a_library_read_only() {
    let harness = Harness::start("share").await;
    create_user(
        &harness.work_dir,
        &harness.database.url,
        "bob",
        "Bob",
        "bob's password",
    )
    .await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Team").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Team").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate("pick('.upload-menu input[multiple]', [new File(['team notes'], 'notes.txt')])")
        .await
        .expect("the file is picked");
    wait_for_text(page, "a.item-name", "notes.txt").await;

    // Alice shares the library with Bob, read-only, choosing him by name.
    click(page, ".side-nav a[href='/']").await;
    wait_for_text(page, "a.item-name", "Team").await;
    click(page, ".item-table .row-action[title=Share]").await;
    wait_for_text(page, ".share-none", "Only you can see this library.").await;
    type_into(page, ".modal input[name=username]", "Bo").await;
    wait_until(
        page,
        "document.querySelector('#share-users option[value=bob]')?.textContent === 'Bob (bob)'",
    )
    .await;
    type_into(page, ".modal input[name=username]", "b").await;
    click(page, ".modal .share-form button[type=submit]").await;
    wait_for_text(page, ".share-row .share-user", "Bob (bob)").await;
    let field: String = page
        .evaluate("document.querySelector('.modal input[name=username]').value")
        .await
        .expect("the field can be read")
        .into_value()
        .expect("a string");
    assert_eq!(field, "", "the name field is emptied after sharing");
    screenshot(page, "share-dialog").await;
    click_text(page, ".modal .dialog-buttons button", "Done").await;
    log_out(page).await;

    // Bob finds it under "Shared with me" and can read but not change it.
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "bob", "bob's password").await;
    wait_until(page, "location.pathname === '/'").await;
    wait_for_text(page, ".empty-state p", "You have no libraries yet.").await;
    click(page, ".side-nav a[href='/shared']").await;
    wait_for_text(page, "a.item-name", "Team").await;
    let row: Vec<String> = texts(page, ".item-table tbody td").await;
    assert_eq!(row[2..4], ["Alice".to_owned(), "Read-only".to_owned()]);
    screenshot(page, "shared-with-me").await;
    click_text(page, "a.item-name", "Team").await;
    wait_for_text(page, "a.item-name", "notes.txt").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    let read_only: bool = page
        .evaluate(
            "document.querySelector('.upload-menu') === null
             && ![...document.querySelectorAll('.toolbar button')]
                 .some(button => button.textContent.includes('New Folder'))
             && document.querySelector('.row-action[title=Delete]') === null
             && ![...document.querySelectorAll('.menu-item')]
                 .some(item => item.textContent === 'Rename')
             && document.querySelector('.row-action[title=Download]') !== null",
        )
        .await
        .expect("the page can be checked")
        .into_value()
        .expect("a bool");
    assert!(read_only, "only reading actions are offered");
    let content: String = page
        .evaluate(format!(
            "(async () => await (await fetch({}.href)).text())()",
            download_link("notes.txt")
        ))
        .await
        .expect("the download works")
        .into_value()
        .expect("a string");
    assert_eq!(content, "team notes");
    harness.finish().await;
}

#[tokio::test]
async fn groups_share_libraries() {
    let harness = Harness::start("groups").await;
    create_user(
        &harness.work_dir,
        &harness.database.url,
        "bob",
        "Bob",
        "bob's password",
    )
    .await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Plans").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "Plans").await;

    // Alice makes a group and adds Bob.
    click(page, ".side-nav a[href='/groups']").await;
    wait_for_text(page, ".empty-state p", "You are not in any group yet.").await;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Team").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Team").await;
    wait_for_text(page, ".crumb.current", "Team").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    type_into(page, ".member-form input[name=username]", "bob").await;
    click(page, ".member-form button[type=submit]").await;
    wait_until(
        page,
        "document.querySelectorAll('.member-table tbody tr').length === 2",
    )
    .await;
    assert_eq!(
        texts(page, ".member-table tbody td:nth-child(2)").await,
        ["Owner", "Member"]
    );
    click_text(page, ".member-table .row-action", "Make admin").await;
    wait_until(
        page,
        "[...document.querySelectorAll('.member-table tbody td:nth-child(2)')]
            .map(cell => cell.innerText.trim()).join() === 'Owner,Admin'",
    )
    .await;
    screenshot(page, "group").await;

    // ...and shares the library with the group, read-write.
    click(page, ".side-nav a[href='/']").await;
    wait_for_text(page, "a.item-name", "Plans").await;
    click(page, ".item-table .row-action[title=Share]").await;
    wait_until(
        page,
        "document.querySelector('.share-group-form select[name=group_id]') !== null",
    )
    .await;
    page.evaluate(
        "document.querySelector('.share-group-form select[name=permission]').value = 'rw'",
    )
    .await
    .expect("the permission can be chosen");
    click(page, ".share-group-form button[type=submit]").await;
    wait_for_text(page, ".share-row .share-user", "Group Team").await;
    click_text(page, ".modal .dialog-buttons button", "Done").await;
    log_out(page).await;

    // Bob finds the library on the group's page and can write to it.
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "bob", "bob's password").await;
    wait_until(page, "location.pathname === '/'").await;
    click(page, ".side-nav a[href='/groups']").await;
    click_text(page, "a.item-name", "Team").await;
    wait_for_text(page, "a.item-name", "Plans").await;
    let toolbar = texts(page, ".pane-title .toolbar button").await;
    assert_eq!(
        toolbar,
        ["Leave"],
        "an admin can't rename or delete the group"
    );
    click_text(page, "a.item-name", "Plans").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.querySelector('.upload-menu') !== null").await;

    // Leaving takes the library away.
    page.evaluate("history.back()")
        .await
        .expect("the page goes back");
    wait_for_text(page, ".crumb.current", "Team").await;
    click_text(page, ".pane-title .toolbar button", "Leave").await;
    click(page, ".modal button[type=submit]").await;
    wait_until(page, "location.pathname === '/groups'").await;
    wait_for_text(page, ".empty-state p", "You are not in any group yet.").await;
    harness.finish().await;
}

#[tokio::test]
async fn share_a_folder() {
    let harness = Harness::start("folder_share").await;
    create_user(
        &harness.work_dir,
        &harness.database.url,
        "bob",
        "Bob",
        "bob's password",
    )
    .await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Work").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Work").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    for folder in ["Docs", "Secret"] {
        click_text(page, ".pane-title .toolbar button", "+ New Folder").await;
        type_into(page, ".modal input[name=name]", folder).await;
        click(page, ".modal button[type=submit]").await;
        wait_for_text(page, "a.item-name", folder).await;
    }

    // Alice shares Docs with Bob, read-write, from the folder's menu.
    page.evaluate(
        "[...document.querySelectorAll('.item-table tbody tr')]
            .find(row => row.querySelector('a.item-name')?.textContent === 'Docs')
            .querySelector('.row-menu').open = true",
    )
    .await
    .expect("the menu opens");
    click_text(page, ".row-menu[open] .menu-item", "Share").await;
    wait_for_text(page, ".modal h2", "Share Docs").await;
    wait_for_text(page, ".share-none", "Only you can see this folder.").await;
    type_into(page, ".modal input[name=username]", "bob").await;
    page.evaluate(
        "document.querySelector('.modal .share-form select[name=permission]').value = 'rw'",
    )
    .await
    .expect("the permission can be chosen");
    click(page, ".modal .share-form button[type=submit]").await;
    wait_for_text(page, ".share-row .share-user", "Bob (bob)").await;
    screenshot(page, "folder-share-dialog").await;
    click_text(page, ".modal .dialog-buttons button", "Done").await;
    log_out(page).await;

    // Bob sees only the folder, as its own root, and can add to it.
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "bob", "bob's password").await;
    wait_until(page, "location.pathname === '/'").await;
    click(page, ".side-nav a[href='/shared']").await;
    wait_for_text(page, "a.item-name", "Docs").await;
    let row: Vec<String> = texts(page, ".item-table tbody td").await;
    assert_eq!(row[2..4], ["Alice".to_owned(), "Read-write".to_owned()]);
    click_text(page, "a.item-name", "Docs").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_for_text(page, ".crumb.current", "Docs").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    let toolbar = texts(page, ".pane-title .toolbar a.button").await;
    assert!(
        !toolbar
            .iter()
            .any(|label| label == "Trash" || label == "History"),
        "trash and history are the library's: {toolbar:?}"
    );
    click_text(page, ".pane-title .toolbar button", "+ New Folder").await;
    type_into(page, ".modal input[name=name]", "From Bob").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "From Bob").await;
    screenshot(page, "shared-folder").await;
    log_out(page).await;

    // Alice finds Bob's folder inside Docs.
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "alice", "correct horse").await;
    wait_until(page, "location.pathname === '/'").await;
    click_text(page, "a.item-name", "Work").await;
    click_text(page, "a.item-name", "Docs").await;
    wait_for_text(page, "a.item-name", "From Bob").await;
    harness.finish().await;
}

#[tokio::test]
async fn share_with_all_and_share_admin() {
    let harness = Harness::start("share_all").await;
    create_user(
        &harness.work_dir,
        &harness.database.url,
        "bob",
        "Bob",
        "bob's password",
    )
    .await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Handbook").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "Handbook").await;

    // Alice shares the library with everyone, read-only.
    click(page, ".item-table .row-action[title=Share]").await;
    wait_until(
        page,
        "document.querySelector('.share-everyone select') !== null",
    )
    .await;
    page.evaluate(
        "{ const select = document.querySelector('.share-everyone select');
         select.value = 'r';
         select.dispatchEvent(new Event('change', { bubbles: true })) }",
    )
    .await
    .expect("the permission can be chosen");
    wait_until(
        page,
        "document.querySelector('.share-none') === null
         && document.querySelector('.share-everyone select')?.value === 'r'",
    )
    .await;
    click_text(page, ".modal .dialog-buttons button", "Done").await;

    // Share Admin lists it, and the permission changes in place.
    click(page, ".side-nav a[href='/share-admin']").await;
    wait_for_text(page, ".share-admin-table td:nth-child(3)", "Everyone").await;
    page.evaluate(
        "{ window.requestsBefore = performance.getEntriesByType('resource').length;
         const select = document.querySelector('.share-admin-table select');
         select.value = 'rw';
         select.dispatchEvent(new Event('change', { bubbles: true })) }",
    )
    .await
    .expect("the permission can be changed");
    // The save has answered (a reload could cancel it otherwise).
    wait_until(
        page,
        "performance.getEntriesByType('resource').slice(window.requestsBefore)
            .some(entry => entry.name.includes('/api/share_with_all'))",
    )
    .await;
    // Saved: the page shows it after a reload. (Waiting here also lets the
    // list's refetch finish before logging out, which would fail it.)
    let saved = "document.querySelector('.share-admin-table select')?.value === 'rw'";
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        page.reload().await.expect("the page reloads");
        wait_for_text(page, ".share-admin-table td:nth-child(3)", "Everyone").await;
        wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
        let done = page
            .evaluate(saved)
            .await
            .ok()
            .and_then(|value| value.into_value::<bool>().ok())
            .unwrap_or(false);
        if done {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the new permission was not saved"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    screenshot(page, "share-admin").await;
    log_out(page).await;

    // Bob finds it under "Shared with all" and can write to it.
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "bob", "bob's password").await;
    wait_until(page, "location.pathname === '/'").await;
    click(page, ".side-nav a[href='/shared-with-all']").await;
    wait_for_text(page, "a.item-name", "Handbook").await;
    let row: Vec<String> = texts(page, ".item-table tbody td").await;
    assert_eq!(row[2..4], ["Alice".to_owned(), "Read-write".to_owned()]);
    screenshot(page, "shared-with-all").await;
    click_text(page, "a.item-name", "Handbook").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.querySelector('.upload-menu') !== null").await;
    log_out(page).await;

    // Alice removes the share; Share Admin is empty again.
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "alice", "correct horse").await;
    wait_until(page, "location.pathname === '/'").await;
    click(page, ".side-nav a[href='/share-admin']").await;
    wait_for_text(page, ".share-admin-table td:nth-child(3)", "Everyone").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click_text(page, ".share-admin-table .row-action", "Remove").await;
    wait_for_text(page, ".empty-state p", "You haven't shared anything yet.").await;
    harness.finish().await;
}

#[tokio::test]
async fn share_a_file_by_link() {
    let mut harness = Harness::start("file_link").await;
    harness.log_in().await;
    let page = &harness.page;
    let url = harness.url.clone();
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Notes").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Notes").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate(
        "pick('.upload-menu input[multiple]', [new File(['# Plan\\n\\nShip it.'], 'plan.md')])",
    )
    .await
    .expect("the file is picked");
    wait_for_text(page, "a.item-name", "plan.md").await;

    // Alice makes a link with a password from the file's menu.
    page.evaluate("document.querySelector('.item-table .row-menu').open = true")
        .await
        .expect("the menu opens");
    click_text(page, ".row-menu[open] .menu-item", "Share link").await;
    wait_for_text(page, ".modal h2", "Share links for plan.md").await;
    wait_until(
        page,
        "document.querySelector('.modal input[name=password]') !== null",
    )
    .await;
    type_into(page, ".modal input[name=password]", "link password").await;
    type_into(page, ".modal input[name=expire_days]", "7").await;
    click(page, ".modal button[type=submit]").await;
    wait_until(
        page,
        "document.querySelector('.link-url-field')?.value.includes('/d/') === true",
    )
    .await;
    let link: String = page
        .evaluate("document.querySelector('.link-url-field').value")
        .await
        .expect("the link can be read")
        .into_value()
        .expect("a string");
    let facts = texts(page, ".link-facts").await.join(" ");
    assert!(
        facts.contains("password protected") && facts.contains("Expires"),
        "{facts}"
    );
    screenshot(page, "link-dialog").await;
    click(page, ".modal .modal-close").await;
    log_out(page).await;

    // Signed out, the link asks for its password, then shows the file.
    page.goto(link.as_str()).await.expect("the link opens");
    wait_for_text(page, ".link-card h1", "This link needs a password").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    type_into(page, ".link-card input[name=password]", "wrong password").await;
    click(page, ".link-card button[type=submit]").await;
    wait_for_text(page, ".link-card .form-error", "Wrong password.").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let page = &harness.page;
    page.evaluate("document.querySelector('.link-card input[name=password]').value = ''")
        .await
        .expect("the field can be cleared");
    type_into(page, ".link-card input[name=password]", "link password").await;
    click(page, ".link-card button[type=submit]").await;
    wait_for_text(page, ".link-title h1", "plan.md").await;
    wait_for_text(page, ".preview-markdown h1", "Plan").await;
    let status: f64 = page
        .evaluate(
            "fetch(document.querySelector('.link-page a[download]').href).then(response => response.status)",
        )
        .await
        .expect("the download can be fetched")
        .into_value()
        .expect("a number");
    assert_eq!(status, 200.0);
    screenshot(page, "link-page").await;

    // An unknown link says so.
    page.goto(format!("{url}d/0123456789abcdef0123456789abcdef").as_str())
        .await
        .expect("the page opens");
    wait_for_text(
        page,
        ".empty-state p",
        "This link doesn't exist or was removed.",
    )
    .await;
    let unexpected: Vec<String> = drain(&mut harness.problems)
        .into_iter()
        .filter(|problem| !(problem.contains("500") && problem.contains("/api/unlock_link")))
        .collect();
    assert!(
        unexpected.is_empty(),
        "browser reported problems: {unexpected:#?}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn share_a_folder_by_link() {
    let harness = Harness::start("folder_link").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Trip").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Trip").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    for folder in ["Photos", "Other"] {
        click_text(page, ".pane-title .toolbar button", "+ New Folder").await;
        type_into(page, ".modal input[name=name]", folder).await;
        click(page, ".modal button[type=submit]").await;
        wait_for_text(page, "a.item-name", folder).await;
    }
    click_text(page, "a.item-name", "Photos").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    click_text(page, ".pane-title .toolbar button", "+ New Folder").await;
    type_into(page, ".modal input[name=name]", "Days").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "Days").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate("pick('.upload-menu input[multiple]', [new File(['packing list'], 'list.txt')])")
        .await
        .expect("the file is picked");
    wait_for_text(page, "a.item-name", "list.txt").await;
    click_text(page, "a.item-name", "Days").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate(
        "pick('.upload-menu input[multiple]', [new File(['# Day one\\n\\nBeach.'], 'one.md')])",
    )
    .await
    .expect("the file is picked");
    wait_for_text(page, "a.item-name", "one.md").await;

    // Alice links the Photos folder, without a password.
    click_text(page, ".crumb", "Trip").await;
    wait_for_text(page, "a.item-name", "Photos").await;
    page.evaluate(
        "[...document.querySelectorAll('.item-table tbody tr')]
            .find(row => row.querySelector('a.item-name')?.textContent === 'Photos')
            .querySelector('.row-menu').open = true",
    )
    .await
    .expect("the menu opens");
    click_text(page, ".row-menu[open] .menu-item", "Share link").await;
    // Folders have a download and an upload section; use the download one.
    wait_until(
        page,
        "document.querySelector('.link-download button[type=submit]') !== null",
    )
    .await;
    click(page, ".link-download button[type=submit]").await;
    wait_until(
        page,
        "document.querySelector('.link-download .link-url-field')?.value.includes('/d/') === true",
    )
    .await;
    let link: String = page
        .evaluate("document.querySelector('.link-download .link-url-field').value")
        .await
        .expect("the link can be read")
        .into_value()
        .expect("a string");
    click(page, ".modal .modal-close").await;
    log_out(page).await;

    // Signed out: browse the folder, open a file inside, go back up.
    page.goto(link.as_str()).await.expect("the link opens");
    wait_for_text(page, ".link-title .crumb.current", "Photos").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    assert_eq!(texts(page, "a.item-name").await, ["Days", "list.txt"]);
    screenshot(page, "folder-link").await;
    let zip: f64 = page
        .evaluate(
            "fetch([...document.querySelectorAll('.toolbar a')].find(a => a.textContent === 'Download all').href)
                .then(response => response.status)",
        )
        .await
        .expect("the zip can be fetched")
        .into_value()
        .expect("a number");
    assert_eq!(zip, 200.0);
    click_text(page, "a.item-name", "Days").await;
    wait_for_text(page, ".link-title .crumb.current", "Days").await;
    click_text(page, "a.item-name", "one.md").await;
    wait_for_text(page, ".link-title h1", "one.md").await;
    wait_for_text(page, ".preview-markdown h1", "Day one").await;
    click_text(page, ".link-trail .crumb", "Photos").await;
    wait_for_text(page, ".link-title .crumb.current", "Photos").await;
    let other = format!("{link}?p=/../Other");
    page.goto(other.as_str()).await.expect("the page opens");
    wait_until(
        page,
        "document.querySelector('.form-error, .empty-state') !== null",
    )
    .await;
    assert!(
        texts(page, "a.item-name").await.is_empty(),
        "nothing outside the folder is listed"
    );
    harness.finish().await;
}

#[tokio::test]
async fn change_a_link_and_upload_through_it() {
    let harness = Harness::start("link_edit").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Box").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Box").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click_text(page, ".pane-title .toolbar button", "+ New Folder").await;
    type_into(page, ".modal input[name=name]", "Inbox").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Inbox").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    click_text(page, ".pane-title .toolbar button", "+ New Folder").await;
    type_into(page, ".modal input[name=name]", "Sub").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "Sub").await;

    // A download link to Inbox that takes uploads, with a password; the
    // link and password are copied together (D-060).
    click_text(page, ".crumb", "Box").await;
    wait_for_text(page, "a.item-name", "Inbox").await;
    page.evaluate(
        "[...document.querySelectorAll('.item-table tbody tr')]
            .find(row => row.querySelector('a.item-name')?.textContent === 'Inbox')
            .querySelector('.row-menu').open = true",
    )
    .await
    .expect("the menu opens");
    click_text(page, ".row-menu[open] .menu-item", "Share link").await;
    wait_until(
        page,
        "document.querySelector('.link-download button[type=submit]') !== null",
    )
    .await;
    type_into(page, ".link-download input[name=password]", "visitor pass").await;
    click(page, ".link-download input[name=allow_upload]").await;
    click(page, ".link-download button[type=submit]").await;
    wait_until(
        page,
        "document.querySelector('.link-download .link-url-field')?.value.includes('/d/') === true",
    )
    .await;
    let link: String = page
        .evaluate("document.querySelector('.link-download .link-url-field').value")
        .await
        .expect("the link can be read")
        .into_value()
        .expect("a string");
    wait_until(
        page,
        "document.querySelector('.link-download .link-facts').innerText.includes('password protected') \
           && document.querySelector('.link-download .link-facts').innerText.includes('uploads allowed')",
    )
    .await;
    page.evaluate(
        "navigator.clipboard.writeText = text => { window.copiedText = text; return Promise.resolve(); }",
    )
    .await
    .expect("the clipboard is replaced");
    click(page, ".link-download .link-password-copy button").await;
    let copied: String = page
        .evaluate("window.copiedText")
        .await
        .expect("the copy can be read")
        .into_value()
        .expect("a string");
    assert_eq!(copied, format!("{link}\nPassword: visitor pass"));
    screenshot(page, "link-made").await;

    // Changed: no password, an expiry.
    click_text(page, ".link-download .link-url button", "Edit").await;
    wait_until(page, "document.querySelector('.link-edit') !== null").await;
    type_into(page, ".link-edit input[name=expire_days]", "5").await;
    click(page, ".link-edit input[name=remove_password]").await;
    screenshot(page, "link-edit").await;
    click(page, ".link-edit button[type=submit]").await;
    wait_until(
        page,
        "document.querySelector('.link-download .link-facts').innerText.startsWith('Expires') \
           && document.querySelector('.link-download .link-facts').innerText.includes('no password')",
    )
    .await;
    wait_until(
        page,
        "document.querySelector('.link-password-copy') === null",
    )
    .await;

    // Deleted and made again without a password: no password to copy,
    // not even the one typed for the first link.
    click_text(page, ".link-download .link-url button", "Delete").await;
    wait_until(
        page,
        "document.querySelector('.link-download button[type=submit]') !== null",
    )
    .await;
    click(page, ".link-download input[name=allow_upload]").await;
    click(page, ".link-download button[type=submit]").await;
    wait_until(
        page,
        "document.querySelector('.link-download .link-facts')?.innerText.includes('no password') === true \
           && document.querySelector('.link-download .link-facts').innerText.includes('uploads allowed')",
    )
    .await;
    let offered: bool = page
        .evaluate("document.querySelector('.link-password-copy') !== null")
        .await
        .expect("checked")
        .into_value()
        .expect("a boolean");
    assert!(!offered, "a link without a password offers none to copy");
    let link: String = page
        .evaluate("document.querySelector('.link-download .link-url-field').value")
        .await
        .expect("the new link can be read")
        .into_value()
        .expect("a string");
    assert!(link.contains("/d/"), "a download link: {link}");
    click(page, ".modal .modal-close").await;
    log_out(page).await;

    // A visitor adds a file to Sub and sees it there.
    page.goto(format!("{link}?p=/Sub").as_str())
        .await
        .expect("the link opens");
    wait_for_text(page, ".link-title .crumb.current", "Sub").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate("pick('.link-upload-button input', [new File(['hello'], 'visitor.txt')])")
        .await
        .expect("the file is picked");
    wait_for_text(page, ".link-sent .upload-done", "Uploaded").await;
    wait_for_text(page, "a.item-name", "visitor.txt").await;
    screenshot(page, "link-upload-folder").await;
    harness.finish().await;
}

#[tokio::test]
async fn upload_through_a_link() {
    let harness = Harness::start("upload_link").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Shared").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Shared").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click_text(page, ".pane-title .toolbar button", "+ New Folder").await;
    type_into(page, ".modal input[name=name]", "Inbox").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "Inbox").await;

    // Alice makes an upload link to Inbox: folders offer both kinds.
    page.evaluate("document.querySelector('.item-table .row-menu').open = true")
        .await
        .expect("the menu opens");
    click_text(page, ".row-menu[open] .menu-item", "Share link").await;
    wait_until(
        page,
        "document.querySelector('.link-upload button[type=submit]') !== null",
    )
    .await;
    click(page, ".link-upload button[type=submit]").await;
    wait_until(
        page,
        "document.querySelector('.link-upload .link-url-field')?.value.includes('/u/') === true",
    )
    .await;
    let link: String = page
        .evaluate("document.querySelector('.link-upload .link-url-field').value")
        .await
        .expect("the link can be read")
        .into_value()
        .expect("a string");
    assert!(
        page.evaluate("document.querySelector('.link-download button[type=submit]') !== null")
            .await
            .expect("checked")
            .into_value::<bool>()
            .expect("a boolean"),
        "the download link is separate and not made yet"
    );
    screenshot(page, "upload-link-dialog").await;
    click_text(page, ".modal .dialog-buttons button", "Done").await;
    log_out(page).await;

    // Signed out, two files go in, the second twice.
    page.goto(link.as_str()).await.expect("the link opens");
    wait_for_text(page, ".link-title h1", "Upload to Inbox").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate(
        "pick('.link-drop-input', [new File(['one'], 'one.txt'), new File(['two'], 'two.txt')])",
    )
    .await
    .expect("the files are picked");
    wait_until(
        page,
        "[...document.querySelectorAll('.link-sent-item .upload-done')].length === 2",
    )
    .await;
    page.evaluate("pick('.link-drop-input', [new File(['again'], 'two.txt')])")
        .await
        .expect("the file is picked");
    wait_for_text(
        page,
        ".link-sent-item .upload-done",
        "Uploaded as two (1).txt",
    )
    .await;
    screenshot(page, "upload-link-page").await;

    // Alice finds them, nothing replaced.
    log_in_again(page).await;
    click_text(page, "a.item-name", "Shared").await;
    click_text(page, "a.item-name", "Inbox").await;
    wait_for_text(page, "a.item-name", "two (1).txt").await;
    assert_eq!(
        texts(page, "a.item-name").await,
        ["one.txt", "two (1).txt", "two.txt"]
    );

    // Share Admin lists the link; Alice deletes it there and it stops.
    click(page, ".side-nav a[href='/share-admin']").await;
    wait_for_text(page, ".links-table a.item-name", "Shared/Inbox").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    let row = texts(page, ".links-table tbody td").await;
    assert_eq!(row[2], "Upload", "{row:?}");
    assert!(
        row[4].ends_with(" visit") || row[4].ends_with(" visits"),
        "{row:?}"
    );
    screenshot(page, "share-admin-links").await;
    click_text(page, ".links-table .row-action", "Delete").await;
    wait_until(
        page,
        "document.querySelector('.links-empty')?.innerText.startsWith('You haven\\'t made any links yet.') === true",
    )
    .await;
    page.goto(link.as_str()).await.expect("the link opens");
    wait_for_text(
        page,
        ".empty-state p",
        "This link doesn't exist or was removed.",
    )
    .await;
    harness.finish().await;
}

#[tokio::test]
async fn encrypted_documents_edit_in_the_browser() {
    let harness = Harness::start("sealeddoc").await;
    harness.log_in().await;
    let page = &harness.page;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click(page, ".pane-title .toolbar button").await;
    wait_until(
        page,
        "document.querySelector('.modal input[name=name]') !== null",
    )
    .await;
    type_into(page, ".modal input[name=name]", "Vault").await;
    click(page, ".modal .check input").await;
    wait_until(
        page,
        "document.querySelectorAll('.modal input[type=password]').length === 2",
    )
    .await;
    set_passwords(page, &["vault password", "vault password"]).await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "Vault").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    click_text(page, "a.item-name", "Vault").await;
    wait_until(page, "document.querySelector('.encrypted-bar') !== null").await;

    // A document goes in sealed, and opens in the editor: decrypted, its
    // picture shown from here.
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    let bytes = include_bytes!("../../larder-odf/tests/fixtures/libreoffice-picture.odt");
    let list: Vec<String> = bytes.iter().map(u8::to_string).collect();
    page.evaluate(format!(
        "pick('.upload-menu input[multiple]', [new File([new Uint8Array([{}])], 'Notes.odt')])",
        list.join(",")
    ))
    .await
    .expect("the file is picked");
    wait_for_text(page, ".sealed-table .item-name", "Notes.odt").await;
    click_text(page, ".sealed-table .item-name", "Notes.odt").await;
    let editable = "document.querySelector('.sealed-document article.odt-editable')?.isContentEditable === true";
    wait_until(page, editable).await;
    let picture = "(() => {
        const img = document.querySelector('.sealed-document .odt-picture');
        return img !== null && img.src.startsWith('blob:') && img.complete && img.naturalWidth === 40;
    })()";
    wait_until(page, picture).await;

    // Typed, saved sealed, and there again when opened again.
    page.evaluate(
        "(() => {
            const article = document.querySelector('article.odt-editable');
            article.focus();
            const p = article.querySelector('[data-p=\"0\"]');
            const range = document.createRange();
            range.selectNodeContents(p);
            range.collapse(false);
            getSelection().removeAllRanges();
            getSelection().addRange(range);
        })()",
    )
    .await
    .expect("the caret is placed");
    let article = page
        .find_element("article.odt-editable")
        .await
        .expect("the page is there");
    article
        .type_str(" Sealed words")
        .await
        .expect("typing works");
    wait_for_text(page, ".editor-status", "All changes saved").await;
    screenshot(page, "encrypted-document").await;
    click_text(page, ".sealed-document .toolbar button", "Close").await;
    wait_until(page, "document.querySelector('.sealed-document') === null").await;
    click_text(page, ".sealed-table .item-name", "Notes.odt").await;
    wait_until(page, editable).await;
    wait_for_text(
        page,
        ".sealed-document [data-p=\"0\"]",
        "Before the picture. Sealed words",
    )
    .await;

    // Downloads are converted here: the server can't read the document.
    page.evaluate(
        "window.saved = null; { const click = HTMLAnchorElement.prototype.click; \
         HTMLAnchorElement.prototype.click = function () { \
           HTMLAnchorElement.prototype.click = click; \
           const name = this.download; \
           fetch(this.href).then(r => r.text()).then(text => { window.saved = name + ':' + text; }); }; }",
    )
    .await
    .expect("downloads are caught");
    click(
        page,
        ".sealed-document button[title=\"Download as Markdown\"]",
    )
    .await;
    wait_until(
        page,
        "window.saved?.startsWith('Notes.md:Before the picture. Sealed words') === true",
    )
    .await;
    page.evaluate(
        "window.saved = null; { const click = HTMLAnchorElement.prototype.click; \
         HTMLAnchorElement.prototype.click = function () { \
           HTMLAnchorElement.prototype.click = click; \
           const name = this.download; \
           fetch(this.href).then(r => r.text()).then(text => { window.saved = name + ':' + text; }); }; }",
    )
    .await
    .expect("downloads are caught");
    click(
        page,
        ".sealed-document button[title=\"Download as a Word file\"]",
    )
    .await;
    wait_until(page, "window.saved?.startsWith('Notes.docx:PK') === true").await;
    harness.finish().await;
}

#[tokio::test]
async fn encrypted_spreadsheets_edit_in_the_browser() {
    let harness = Harness::start("sealedsheet").await;
    harness.log_in().await;
    let page = &harness.page;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click(page, ".pane-title .toolbar button").await;
    wait_until(
        page,
        "document.querySelector('.modal input[name=name]') !== null",
    )
    .await;
    type_into(page, ".modal input[name=name]", "Vault").await;
    click(page, ".modal .check input").await;
    wait_until(
        page,
        "document.querySelectorAll('.modal input[type=password]').length === 2",
    )
    .await;
    set_passwords(page, &["vault password", "vault password"]).await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "Vault").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    click_text(page, "a.item-name", "Vault").await;
    wait_until(page, "document.querySelector('.encrypted-bar') !== null").await;

    // A spreadsheet goes in sealed, and opens in the editor, decrypted.
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    let bytes = include_bytes!("../../larder-odf/tests/fixtures/libreoffice-budget.ods");
    let list: Vec<String> = bytes.iter().map(u8::to_string).collect();
    page.evaluate(format!(
        "pick('.upload-menu input[multiple]', [new File([new Uint8Array([{}])], 'Budget.ods')])",
        list.join(",")
    ))
    .await
    .expect("the file is picked");
    wait_for_text(page, ".sealed-table .item-name", "Budget.ods").await;
    click_text(page, ".sealed-table .item-name", "Budget.ods").await;
    wait_for_text(page, ".sealed-document .editor-status", "All changes saved").await;
    let cell = |row: u32, column: u32| {
        format!(".sealed-document .sheet-edit tr[data-r=\"{row}\"] td[data-c=\"{column}\"]")
    };
    wait_for_text(page, &cell(3, 2), "1,247.00").await;

    // Typed, saved sealed, and there again when opened again.
    click(page, &cell(1, 1)).await;
    wait_for_text(page, ".cell-name", "B2").await;
    let grid = page
        .find_element(".sheet-edit")
        .await
        .expect("the grid is there");
    grid.type_str("20").await.expect("typing works");
    let input = page
        .find_element(".formula-input")
        .await
        .expect("the formula bar is there");
    input.press_key("Enter").await.expect("Enter works");
    wait_for_text(page, &cell(3, 2), "1,254.50").await;
    wait_for_text(page, ".sealed-document .editor-status", "All changes saved").await;
    screenshot(page, "encrypted-spreadsheet").await;
    click_text(page, ".sealed-document .toolbar button", "Close").await;
    wait_until(page, "document.querySelector('.sealed-document') === null").await;
    click_text(page, ".sealed-table .item-name", "Budget.ods").await;
    wait_for_text(page, ".sealed-document .editor-status", "All changes saved").await;
    wait_for_text(page, &cell(3, 2), "1,254.50").await;

    // Downloads are converted here: the server can't read the file.
    let catch = "window.saved = null; { const click = HTMLAnchorElement.prototype.click; \
         HTMLAnchorElement.prototype.click = function () { \
           HTMLAnchorElement.prototype.click = click; \
           const name = this.download; \
           fetch(this.href).then(r => r.text()).then(text => { window.saved = name + ':' + text; }); }; }";
    page.evaluate(catch).await.expect("downloads are caught");
    click(page, ".sheet-menu summary").await;
    click_text(page, ".sheet-menu-items button", "Download as CSV").await;
    wait_until(
        page,
        "window.saved?.startsWith('Budget - Budget.csv:Item,') === true \
         && window.saved.includes('Paper,20.00,')",
    )
    .await;
    page.evaluate(catch).await.expect("downloads are caught");
    click(
        page,
        ".sealed-document button[title=\"Download as an Excel workbook\"]",
    )
    .await;
    wait_until(page, "window.saved?.startsWith('Budget.xlsx:PK') === true").await;
    harness.finish().await;
}

#[tokio::test]
async fn encrypted_libraries_unlock_in_the_browser() {
    let harness = Harness::start("encrypted").await;
    harness.log_in().await;
    let page = &harness.page;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;

    // Alice makes an encrypted library; it opens unlocked in this tab.
    click(page, ".pane-title .toolbar button").await;
    wait_until(
        page,
        "document.querySelector('.modal input[name=name]') !== null",
    )
    .await;
    type_into(page, ".modal input[name=name]", "Vault").await;
    click(page, ".modal .check input").await;
    wait_until(
        page,
        "document.querySelectorAll('.modal input[type=password]').length === 2",
    )
    .await;
    set_passwords(page, &["short", "short"]).await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(
        page,
        ".modal .form-error",
        "The password needs at least 8 characters.",
    )
    .await;
    set_passwords(page, &["vault password", "vault password"]).await;
    screenshot(page, "new-encrypted-library").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "Vault").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    assert!(
        page.evaluate(
            "document.querySelector('.item-table td.icon-cell span[title=Encrypted]') !== null"
        )
        .await
        .expect("checked")
        .into_value::<bool>()
        .expect("a boolean"),
        "a lock marks it"
    );
    click_text(page, "a.item-name", "Vault").await;
    wait_until(page, "document.querySelector('.encrypted-bar') !== null").await;

    // Folders with encrypted names: made, renamed, opened, deleted.
    click_text(page, ".encrypted-bar button", "+ New Folder").await;
    wait_until(
        page,
        "document.querySelector('.modal input[name=name]') !== null",
    )
    .await;
    type_into(page, ".modal input[name=name]", "Plans").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".sealed-table a.item-name", "Plans").await;
    row_menu(page, "Plans", "Rename").await;
    wait_until(
        page,
        "document.querySelector('.modal input[name=name]') !== null",
    )
    .await;
    page.evaluate("document.querySelector('.modal input[name=name]').value = ''")
        .await
        .expect("cleared");
    wait_until(
        page,
        "document.querySelector('.modal input[name=name]') !== null",
    )
    .await;
    type_into(page, ".modal input[name=name]", "Plans 2026").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".sealed-table a.item-name", "Plans 2026").await;
    click_text(page, ".sealed-table a.item-name", "Plans 2026").await;
    wait_for_text(page, ".breadcrumbs .crumb.current", "Plans 2026").await;
    let search: String = page
        .evaluate("decodeURIComponent(location.search)")
        .await
        .expect("read")
        .into_value()
        .expect("a string");
    assert!(
        !search.contains("Plans") && search.len() > 64,
        "only the name hash travels: {search}"
    );
    click_text(page, ".encrypted-bar button", "+ New Folder").await;
    wait_until(
        page,
        "document.querySelector('.modal input[name=name]') !== null",
    )
    .await;
    type_into(page, ".modal input[name=name]", "Drafts").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".sealed-table a.item-name", "Drafts").await;
    screenshot(page, "encrypted-folder").await;
    click_text(page, ".breadcrumbs a.crumb", "Vault").await;
    wait_for_text(page, ".sealed-table a.item-name", "Plans 2026").await;

    // Moved and copied with a folder tree of opened names.
    click_text(page, ".encrypted-bar button", "+ New Folder").await;
    wait_until(
        page,
        "document.querySelector('.modal input[name=name]') !== null",
    )
    .await;
    type_into(page, ".modal input[name=name]", "Archive").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".sealed-table a.item-name", "Archive").await;
    row_menu(page, "Plans 2026", "Move").await;
    wait_for_text(page, ".modal h2", "Move \"Plans 2026\"").await;
    click_text(page, ".modal .tree-name", "Archive").await;
    screenshot(page, "encrypted-move").await;
    click(page, ".modal button[type=submit]").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    wait_until(
        page,
        "![...document.querySelectorAll('.item-name')].some(e => e.textContent.trim() === 'Plans 2026')",
    )
    .await;
    click_text(page, ".sealed-table a.item-name", "Archive").await;
    wait_for_text(page, ".breadcrumbs .crumb.current", "Archive").await;
    row_menu(page, "Plans 2026", "Copy").await;
    click_text(page, ".modal .tree-name", "Library root").await;
    click(page, ".modal button[type=submit]").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    click_text(page, ".breadcrumbs a.crumb", "Vault").await;
    wait_for_text(page, ".sealed-table a.item-name", "Plans 2026").await;
    click_text(page, ".sealed-table a.item-name", "Plans 2026").await;
    wait_for_text(page, ".sealed-table a.item-name", "Drafts").await;
    click_text(page, ".breadcrumbs a.crumb", "Vault").await;
    for folder in ["Archive", "Plans 2026"] {
        wait_for_text(page, ".sealed-table a.item-name", folder).await;
        row_menu(page, folder, "Delete").await;
        click(page, ".modal button[type=submit]").await;
        wait_until(page, "document.querySelector('.modal') === null").await;
    }
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;

    // A file goes in sealed: chunks and name encrypted in the browser.
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate(
        "pick('.upload-menu input[multiple]', [new File(['top secret plans'], 'secret.txt')])",
    )
    .await
    .expect("the file is picked");
    wait_for_text(page, ".sealed-table .item-name", "secret.txt").await;
    screenshot(page, "encrypted-upload").await;
    wait_for_text(page, ".sealed-table .size-cell", "16 B").await;
    // Dropped on the page, a file is sealed too: a plain upload would be
    // refused for its plaintext name, after sending its plaintext chunks.
    page.evaluate("drop([new File(['dropped plans'], 'dropped.txt')])")
        .await
        .expect("the file is dropped");
    wait_for_text(page, ".sealed-table .item-name", "dropped.txt").await;

    // Opened in the browser: a preview, and a download of the plaintext.
    click_text(page, ".sealed-table .item-name", "secret.txt").await;
    wait_for_text(page, ".sealed-preview .preview-text", "top secret plans").await;
    screenshot(page, "encrypted-preview").await;
    page.evaluate(
        "window.saved = null; { const click = HTMLAnchorElement.prototype.click; \
         HTMLAnchorElement.prototype.click = function () { \
           HTMLAnchorElement.prototype.click = click; \
           const name = this.download; \
           fetch(this.href).then(r => r.text()).then(text => { window.saved = name + ':' + text; }); }; }",
    )
    .await
    .expect("downloads are caught");
    click_text(page, ".dialog-buttons button", "Download").await;
    wait_until(page, "window.saved === 'secret.txt:top secret plans'").await;
    click_text(page, ".dialog-buttons button", "Close").await;
    wait_until(page, "document.querySelector('.sealed-preview') === null").await;

    // A folder goes in sealed, and comes back as a zip built in the browser.
    page.evaluate(
        "pick('.upload-menu input:not([multiple])', [
            inFolder(new File(['a'], 'a.txt'), 'Trip/day 1/a.txt'),
            inFolder(new File(['bb'], 'b.txt'), 'Trip/b.txt'),
        ])",
    )
    .await
    .expect("the folder is picked");
    wait_for_text(page, ".sealed-table a.item-name", "Trip").await;
    page.evaluate(
        "window.saved = null; { const click = HTMLAnchorElement.prototype.click; \
         HTMLAnchorElement.prototype.click = function () { \
           HTMLAnchorElement.prototype.click = click; \
           const name = this.download; \
           fetch(this.href).then(r => r.arrayBuffer()).then(buffer => { \
             window.saved = { name, bytes: Array.from(new Uint8Array(buffer)) }; }); }; \
         [...document.querySelectorAll('.sealed-table tr')] \
           .find(row => row.querySelector('.item-name')?.innerText === 'Trip') \
           .querySelector('.row-action').click(); }",
    )
    .await
    .expect("the zip is asked for");
    wait_until(page, "window.saved !== null").await;
    let name: String = page
        .evaluate("window.saved.name")
        .await
        .expect("the name reads")
        .into_value()
        .expect("a string");
    assert_eq!(name, "Trip.zip");
    let bytes: Vec<u8> = page
        .evaluate("window.saved.bytes")
        .await
        .expect("the bytes read")
        .into_value()
        .expect("bytes");
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("the zip reads back");
    let mut names: Vec<String> = archive
        .file_names()
        .map(|name| name.expect("the names read").into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["Trip/", "Trip/b.txt", "Trip/day 1/", "Trip/day 1/a.txt"]
    );
    let mut text = String::new();
    std::io::Read::read_to_string(
        &mut archive
            .by_name("Trip/day 1/a.txt")
            .expect("the file is there"),
        &mut text,
    )
    .expect("it reads, CRC and all");
    assert_eq!(text, "a");

    // The library's history, a file's history and the trash, names opened.
    click_text(page, ".encrypted-bar a.button", "History").await;
    wait_for_text(page, ".change-description", "Created folder \"Trip\"").await;
    screenshot(page, "encrypted-history").await;
    click_text(page, ".breadcrumbs a.crumb", "Vault").await;
    wait_for_text(page, ".sealed-table .item-name", "secret.txt").await;
    page.evaluate(
        "[...document.querySelectorAll('.sealed-table tr')] \
           .find(row => row.querySelector('.item-name')?.innerText === 'secret.txt') \
           .querySelector('details.row-menu').open = true",
    )
    .await
    .expect("the row's menu opens");
    click_text(page, ".row-menu[open] .menu-item", "History").await;
    wait_for_text(page, ".history-table .item-name", "secret.txt").await;
    wait_for_text(page, ".breadcrumbs .crumb", "secret.txt").await;
    wait_for_text(page, ".history-table .size-cell", "16 B").await;
    page.evaluate(
        "window.saved = null; { const click = HTMLAnchorElement.prototype.click; \
         HTMLAnchorElement.prototype.click = function () { \
           HTMLAnchorElement.prototype.click = click; \
           const name = this.download; \
           fetch(this.href).then(r => r.text()).then(text => { window.saved = name + ':' + text; }); }; }",
    )
    .await
    .expect("downloads are caught");
    click_text(page, ".history-table button", "Download").await;
    wait_until(page, "window.saved === 'secret.txt:top secret plans'").await;
    click_text(page, ".breadcrumbs a.crumb", "Vault").await;
    wait_for_text(page, ".sealed-table a.item-name", "Trip").await;
    row_menu(page, "Trip", "Delete").await;
    click(page, ".modal button[type=submit]").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    click_text(page, ".encrypted-bar a.button", "Trash").await;
    wait_for_text(page, ".item-name", "Trip").await;
    screenshot(page, "encrypted-trash").await;
    click_text(page, "button", "Restore").await;
    wait_for_text(page, ".notice a", "/Trip").await;
    click(page, ".notice a").await;
    wait_for_text(page, ".sealed-table a.item-name", "Trip").await;

    // A snapshot's files and folders are decrypted here too (D-069).
    click_text(page, ".encrypted-bar a.button", "History").await;
    wait_for_text(page, ".change-description", "Created folder \"Trip\"").await;
    page.evaluate("document.querySelector('.changes-table tbody tr:not(.day-row) a').click()")
        .await
        .expect("the snapshot link can be clicked");
    wait_for_text(page, ".crumb.current", "Snapshot").await;
    wait_for_text(page, ".snapshot-table .item-name", "secret.txt").await;
    screenshot(page, "encrypted-snapshot").await;
    page.evaluate(
        "window.saved = null; { const click = HTMLAnchorElement.prototype.click; \
         HTMLAnchorElement.prototype.click = function () { \
           HTMLAnchorElement.prototype.click = click; \
           const name = this.download; \
           fetch(this.href).then(r => r.text()).then(text => { window.saved = name + ':' + text; }); }; }",
    )
    .await
    .expect("downloads are caught");
    click_text(page, ".snapshot-table button.item-name", "secret.txt").await;
    wait_until(page, "window.saved === 'secret.txt:top secret plans'").await;
    page.evaluate(
        "window.saved = null; { const click = HTMLAnchorElement.prototype.click; \
         HTMLAnchorElement.prototype.click = function () { \
           HTMLAnchorElement.prototype.click = click; \
           const name = this.download; \
           fetch(this.href).then(r => r.arrayBuffer()).then(buffer => { \
             window.saved = { name, bytes: Array.from(new Uint8Array(buffer)) }; }); }; }",
    )
    .await
    .expect("downloads are caught");
    click_text(page, ".pane-title .toolbar button", "Download all").await;
    wait_until(page, "window.saved !== null").await;
    let name: String = page
        .evaluate("window.saved.name")
        .await
        .expect("the name reads")
        .into_value()
        .expect("a string");
    assert_eq!(name, "Vault.zip");
    let bytes: Vec<u8> = page
        .evaluate("window.saved.bytes")
        .await
        .expect("the bytes read")
        .into_value()
        .expect("bytes");
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("the zip reads back");
    let mut names: Vec<String> = archive
        .file_names()
        .map(|name| name.expect("the names read").into_owned())
        .collect();
    names.sort();
    assert!(
        ["secret.txt", "Trip/", "Trip/day 1/a.txt"]
            .iter()
            .all(|wanted| names.iter().any(|name| name == wanted)),
        "{names:?}"
    );
    let mut text = String::new();
    std::io::Read::read_to_string(
        &mut archive.by_name("secret.txt").expect("the file is there"),
        &mut text,
    )
    .expect("it reads, CRC and all");
    assert_eq!(text, "top secret plans");
    click_text(page, ".breadcrumbs a.crumb", "Vault").await;
    wait_for_text(page, ".sealed-table a.item-name", "Trip").await;

    // Locked again: a wrong password, then the right one, remembered.
    click_text(page, ".encrypted-bar .toolbar button", "Lock").await;
    wait_until(
        page,
        "document.querySelector('.unlock-form input[type=password]') !== null",
    )
    .await;
    screenshot(page, "unlock-library").await;
    type_into(page, ".unlock-form input[type=password]", "wrong password").await;
    click(page, ".unlock-form button[type=submit]").await;
    wait_for_text(page, ".unlock-form .form-error", "Wrong password.").await;
    page.evaluate("document.querySelector('.unlock-form input[type=password]').value = ''")
        .await
        .expect("cleared");
    type_into(page, ".unlock-form input[type=password]", "vault password").await;
    click(page, ".unlock-form .check input").await;
    click(page, ".unlock-form button[type=submit]").await;
    wait_until(page, "document.querySelector('.encrypted-bar') !== null").await;
    let remembered: bool = page
        .evaluate("Object.keys(localStorage).some(name => name.startsWith('larder-library-key-'))")
        .await
        .expect("checked")
        .into_value()
        .expect("a boolean");
    assert!(remembered, "kept until logout");

    // A new password: the current one must be right.
    click(page, ".side-nav a[href='/']").await;
    wait_for_text(page, "a.item-name", "Vault").await;
    click(page, ".item-table tbody td.time-cell").await;
    click_text(page, ".details-actions button", "Change password").await;
    wait_until(
        page,
        "document.querySelectorAll('.modal input[type=password]').length === 3",
    )
    .await;
    set_passwords(
        page,
        &["wrong password", "new vault password", "new vault password"],
    )
    .await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".modal .form-error", "The current password is wrong.").await;
    set_passwords(
        page,
        &["vault password", "new vault password", "new vault password"],
    )
    .await;
    click(page, ".modal button[type=submit]").await;
    wait_until(page, "document.querySelector('.modal') === null").await;

    // Logging out forgets the key; the new password opens the library.
    click(page, ".details-header .modal-close").await;
    log_out(page).await;
    let left: bool = page
        .evaluate("Object.keys(localStorage).some(name => name.startsWith('larder-library-key-'))")
        .await
        .expect("checked")
        .into_value()
        .expect("a boolean");
    assert!(!left, "logging out forgets remembered keys");
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "alice", "correct horse").await;
    wait_until(page, "location.pathname === '/'").await;
    click_text(page, "a.item-name", "Vault").await;
    wait_until(
        page,
        "document.querySelector('.unlock-form input[type=password]') !== null",
    )
    .await;
    type_into(
        page,
        ".unlock-form input[type=password]",
        "new vault password",
    )
    .await;
    click(page, ".unlock-form button[type=submit]").await;
    wait_until(page, "document.querySelector('.encrypted-bar') !== null").await;
    harness.finish().await;
}

#[tokio::test]
async fn share_an_encrypted_folder() {
    let harness = Harness::start("encrypted_share").await;
    create_user(
        &harness.work_dir,
        &harness.database.url,
        "bob",
        "Bob",
        "bob's password",
    )
    .await;
    harness.log_in().await;
    let page = &harness.page;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click(page, ".pane-title .toolbar button").await;
    wait_until(
        page,
        "document.querySelector('.modal input[name=name]') !== null",
    )
    .await;
    type_into(page, ".modal input[name=name]", "Vault").await;
    click(page, ".modal .check input").await;
    wait_until(
        page,
        "document.querySelectorAll('.modal input[type=password]').length === 2",
    )
    .await;
    set_passwords(page, &["vault password", "vault password"]).await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "Vault").await;
    click_text(page, "a.item-name", "Vault").await;
    wait_until(page, "document.querySelector('.encrypted-bar') !== null").await;
    click_text(page, ".encrypted-bar button", "+ New Folder").await;
    wait_until(
        page,
        "document.querySelector('.modal input[name=name]') !== null",
    )
    .await;
    type_into(page, ".modal input[name=name]", "Plans").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".sealed-table a.item-name", "Plans").await;

    // Alice shares the folder with Bob, read-write.
    row_menu(page, "Plans", "Share").await;
    wait_for_text(page, ".modal h2", "Share Plans").await;
    type_into(page, ".modal input[name=username]", "bob").await;
    page.evaluate(
        "document.querySelector('.modal .share-form select[name=permission]').value = 'rw'",
    )
    .await
    .expect("the permission can be chosen");
    click(page, ".modal .share-form button[type=submit]").await;
    wait_for_text(page, ".share-row .share-user", "Bob (bob)").await;
    click_text(page, ".modal .dialog-buttons button", "Done").await;

    // Share Admin shows the folder's name, opened with the key here.
    click(page, ".side-nav a[href='/share-admin']").await;
    wait_for_text(page, ".item-name", "Vault/Plans").await;
    screenshot(page, "encrypted-share-admin").await;
    log_out(page).await;

    // Bob sees an encrypted folder until he unlocks it with the password.
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "bob", "bob's password").await;
    wait_until(page, "location.pathname === '/'").await;
    click(page, ".side-nav a[href='/shared']").await;
    wait_for_text(page, "a.item-name", "Encrypted folder").await;
    click_text(page, "a.item-name", "Encrypted folder").await;
    wait_until(
        page,
        "document.querySelector('.unlock-form input[type=password]') !== null",
    )
    .await;
    type_into(page, ".unlock-form input[type=password]", "vault password").await;
    click(page, ".unlock-form button[type=submit]").await;
    wait_until(page, "document.querySelector('.encrypted-bar') !== null").await;
    // Unlocked, the shared folder's name opens in the breadcrumbs, which
    // head the page (D-057).
    wait_for_text(page, ".breadcrumbs .crumb.current", "Plans").await;
    click_text(page, ".encrypted-bar button", "+ New Folder").await;
    wait_until(
        page,
        "document.querySelector('.modal input[name=name]') !== null",
    )
    .await;
    type_into(page, ".modal input[name=name]", "From Bob").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".sealed-table a.item-name", "From Bob").await;
    screenshot(page, "encrypted-shared-folder").await;
    click(page, ".side-nav a[href='/shared']").await;
    wait_for_text(page, "a.item-name", "Plans").await;
    log_out(page).await;

    // Alice finds Bob's folder inside Plans.
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "alice", "correct horse").await;
    wait_until(page, "location.pathname === '/'").await;
    click_text(page, "a.item-name", "Vault").await;
    wait_until(
        page,
        "document.querySelector('.unlock-form input[type=password]') !== null",
    )
    .await;
    type_into(page, ".unlock-form input[type=password]", "vault password").await;
    click(page, ".unlock-form button[type=submit]").await;
    click_text(page, ".sealed-table a.item-name", "Plans").await;
    wait_for_text(page, ".sealed-table a.item-name", "From Bob").await;
    harness.finish().await;
}

#[tokio::test]
async fn administer_users() {
    let mut harness = Harness::start("admin_users").await;
    create_user_with(
        &harness.work_dir,
        &harness.database.url,
        "root",
        "Root",
        "root password",
        true,
    )
    .await;
    create_user(
        &harness.work_dir,
        &harness.database.url,
        "bob",
        "Bob",
        "bob's password",
    )
    .await;
    harness.log_in().await;
    let page = &harness.page;

    // Members have no admin area.
    open_user_menu(page).await;
    let items = texts(page, ".user-menu .menu-item").await;
    assert!(!items.iter().any(|item| item == "Admin"), "{items:?}");
    click(page, ".user-menu summary").await;
    wait_until(page, "!document.querySelector('.user-menu').open").await;
    log_out(page).await;

    // An administrator manages users from the user menu.
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "root", "root password").await;
    wait_until(page, "location.pathname === '/'").await;
    open_user_menu(page).await;
    click_text(page, ".user-menu .menu-item", "Admin").await;
    wait_until(page, "location.pathname === '/admin/users'").await;
    wait_for_text(page, ".admin-users .item-name", "Bob (bob)").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;

    click_text(page, ".pane-title .toolbar button", "+ Add User").await;
    wait_until(
        page,
        "document.querySelector('.modal input[name=username]') !== null",
    )
    .await;
    type_into(page, ".modal input[name=username]", "carol").await;
    type_into(page, ".modal input[name=display_name]", "Carol").await;
    type_into(page, ".modal input[name=password]", "carol's password").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".admin-users .item-name", "Carol (carol)").await;

    row_menu(page, "Bob (bob)", "Set quota").await;
    type_into(page, ".modal input[name=quota]", "ten").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(
        page,
        ".modal .form-error",
        "Enter a size such as 10 GiB, or nothing for no quota.",
    )
    .await;
    // The refused quota answered 500, which the browser logs: expected.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let unexpected: Vec<String> = drain(&mut harness.problems)
        .into_iter()
        .filter(|problem| !(problem.contains("500") && problem.contains("/api/admin_set_quota")))
        .collect();
    assert!(
        unexpected.is_empty(),
        "browser reported problems: {unexpected:#?}"
    );
    page.evaluate("document.querySelector('.modal input[name=quota]').value = '1 GiB'")
        .await
        .expect("the quota is typed");
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".admin-users td", "0 B of 1.0 GiB").await;

    page.evaluate(
        "[...document.querySelectorAll('.admin-users tbody tr')] \
           .find(row => row.querySelector('.item-name').textContent === 'Carol (carol)') \
           .querySelector('details.row-menu').open = true",
    )
    .await
    .expect("the menu opens");
    click_text(page, ".row-menu[open] .menu-item", "Make admin").await;
    wait_until(
        page,
        "[...document.querySelectorAll('.admin-users tbody tr')] \
           .some(row => row.innerText.includes('Carol (carol)') && row.children[1].innerText === 'Admin')",
    )
    .await;

    row_menu(page, "Bob (bob)", "Reset password").await;
    type_into(page, ".modal input[name=password]", "bob's new password").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(
        page,
        ".notice",
        "The password was changed; their sessions ended.",
    )
    .await;
    screenshot(page, "admin-users").await;

    // Carol goes with her libraries; Bob's go to Alice.
    row_menu(page, "Carol (carol)", "Delete").await;
    page.evaluate("document.querySelectorAll('.modal input[type=radio]')[1].click()")
        .await
        .expect("deleting the libraries is chosen");
    click(page, ".modal button[type=submit]").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    // Bob owns a group: the dialog asks who owns it next (D-068), and
    // Alice, the first choice, does afterwards.
    let mut connection = PgConnection::connect(&harness.database.url)
        .await
        .expect("the test database accepts connections");
    sqlx::query(
        "WITH g AS (INSERT INTO groups (name) VALUES ('Bob''s team') RETURNING id)
         INSERT INTO group_members (group_id, user_id, role)
         SELECT g.id, u.id, 'owner' FROM g, users u WHERE u.username = 'bob'",
    )
    .execute(&mut connection)
    .await
    .expect("bob's group is made");
    page.reload().await.expect("the page reloads");
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    wait_for_text(page, ".admin-users .item-name", "Bob (bob)").await;
    row_menu(page, "Bob (bob)", "Delete").await;
    wait_for_text(
        page,
        ".modal .group-heir p",
        "They own 1 group. What happens to it?",
    )
    .await;
    click(page, ".modal button[type=submit]").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    let owner: String = sqlx::query_scalar(
        "SELECT u.username FROM group_members m JOIN users u ON u.id = m.user_id
         JOIN groups g ON g.id = m.group_id
         WHERE g.name = 'Bob''s team' AND m.role = 'owner'",
    )
    .fetch_one(&mut connection)
    .await
    .expect("the group has an owner");
    assert_eq!(owner, "alice");
    // The dialog closes before the list is fetched again.
    wait_until(
        page,
        "document.querySelectorAll('.admin-users .item-name').length === 2",
    )
    .await;
    let names = texts(page, ".admin-users .item-name").await;
    assert_eq!(names, ["Alice (alice)", "Root (root)"]);

    // A quota for Alice: shown in her menu, and enforced on upload.
    row_menu(page, "Alice (alice)", "Set quota").await;
    type_into(page, ".modal input[name=quota]", "1 KiB").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".admin-users td", "0 B of 1.0 KiB").await;
    log_out(page).await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "alice", "correct horse").await;
    wait_until(page, "location.pathname === '/'").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    open_user_menu(page).await;
    wait_for_text(page, ".user-menu .space-used", "0 B of 1.0 KiB used").await;
    assert!(
        page.find_elements(".user-menu .space-alert")
            .await
            .expect("searched")
            .is_empty(),
        "no warning with space to spare"
    );
    click(page, ".user-menu summary").await;
    wait_until(page, "!document.querySelector('.user-menu').open").await;
    click(page, ".pane-title .toolbar button").await;
    wait_until(
        page,
        "document.querySelector('.modal input[name=name]') !== null",
    )
    .await;
    type_into(page, ".modal input[name=name]", "Files").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Files").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    // Nearly full: the menu and the upload panel warn (D-059).
    page.evaluate(
        "pick('.upload-menu input[multiple]', [new File([pattern(1, 950)], 'most.bin')])",
    )
    .await
    .expect("the file is picked");
    wait_for_text(page, "a.item-name", "most.bin").await;
    wait_until(
        page,
        "document.querySelector('.user-menu .space-alert') !== null",
    )
    .await;
    wait_for_text(
        page,
        ".upload-note.space-nearly",
        "Your storage is nearly full.",
    )
    .await;
    open_user_menu(page).await;
    wait_for_text(
        page,
        ".user-menu .space-warning",
        "Your storage is nearly full.",
    )
    .await;
    click(page, ".user-menu summary").await;
    wait_until(page, "!document.querySelector('.user-menu').open").await;

    page.evaluate(
        "pick('.upload-menu input[multiple]', [new File([pattern(1, 2000)], 'big.bin')])",
    )
    .await
    .expect("the file is picked");
    wait_for_text(
        page,
        ".upload-list .form-error",
        "Not enough space: the library owner's quota is used up.",
    )
    .await;
    wait_until(
        page,
        "document.querySelector('.upload-note.space-full') !== null \
           && document.querySelector('.upload-note.space-full').innerText.startsWith('Out of storage space.')",
    )
    .await;
    screenshot(page, "quota-exceeded").await;
    // The library's size is in the list.
    page.evaluate("document.querySelector('a.side-nav-item[href=\"/\"]').click()")
        .await
        .expect("My Libraries opens");
    wait_until(page, "location.pathname === '/'").await;
    wait_for_text(page, ".item-table td.size-cell", "950 B").await;
    // The refused commit answered 507, which the browser logs: expected.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let unexpected: Vec<String> = drain(&mut harness.problems)
        .into_iter()
        .filter(|problem| !(problem.contains("507") && problem.contains("/files")))
        .collect();
    assert!(
        unexpected.is_empty(),
        "browser reported problems: {unexpected:#?}"
    );
    harness.finish().await;
}

#[tokio::test]
async fn administer_libraries_and_storage() {
    let harness = Harness::start("admin_libraries").await;
    create_user_with(
        &harness.work_dir,
        &harness.database.url,
        "root",
        "Root",
        "root password",
        true,
    )
    .await;
    create_user(
        &harness.work_dir,
        &harness.database.url,
        "bob",
        "Bob",
        "bob's password",
    )
    .await;
    harness.log_in().await;
    let page = &harness.page;

    // Alice has a library with two equal files; members see no admin nav.
    assert!(
        !texts(page, ".side-nav-heading")
            .await
            .iter()
            .any(|heading| heading == "Admin"),
        "members have no admin area"
    );
    click(page, ".pane-title .toolbar button").await;
    wait_until(
        page,
        "document.querySelector('.modal input[name=name]') !== null",
    )
    .await;
    type_into(page, ".modal input[name=name]", "Photos").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Photos").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate(
        "pick('.upload-menu input[multiple]', \
           [new File([pattern(7, 3000)], 'one.bin'), new File([pattern(7, 3000)], 'two.bin')])",
    )
    .await
    .expect("the files are picked");
    wait_until(
        page,
        "document.querySelectorAll('.upload-list .upload-done').length === 2",
    )
    .await;
    log_out(page).await;

    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "root", "root password").await;
    wait_until(page, "location.pathname === '/'").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click_text(page, ".side-nav-item", "Storage").await;
    wait_until(page, "location.pathname === '/admin/storage'").await;
    wait_for_text(page, ".storage-figure dt", "Saved by deduplication").await;
    let figures = page
        .evaluate(
            "[...document.querySelectorAll('.storage-figure')] \
               .map(figure => figure.innerText.replace(/\\s+/g, ' ').trim())",
        )
        .await
        .expect("the figures are read")
        .into_value::<Vec<String>>()
        .expect("texts");
    assert!(
        figures.contains(&"Current files 5.9 KiB 2 files in 1 library of 3 users".to_owned()),
        "{figures:?}"
    );
    assert!(
        figures.contains(
            &"Saved by deduplication 2.9 KiB Equal pieces of files stored once".to_owned()
        ),
        "{figures:?}"
    );
    screenshot(page, "admin-storage").await;

    click_text(page, ".side-nav-item", "Libraries").await;
    wait_until(page, "location.pathname === '/admin/libraries'").await;
    wait_for_text(page, ".admin-libraries .item-name", "Photos").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    let row = texts(page, ".admin-libraries tbody td").await;
    assert_eq!(row[..4], ["Photos", "Alice (alice)", "2", "5.9 KiB"]);
    screenshot(page, "admin-libraries").await;

    row_menu(page, "Photos", "Transfer").await;
    page.evaluate(
        "{ const select = document.querySelector('.modal select[name=to]'); \
           select.value = [...select.options].find(option => option.text === 'Bob (bob)').value; }",
    )
    .await
    .expect("Bob is chosen");
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".admin-libraries td", "Bob (bob)").await;

    row_menu(page, "Photos", "Delete").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".empty", "There are no libraries yet.").await;
    harness.finish().await;
}

#[tokio::test]
async fn star_favorites() {
    let harness = Harness::start("favorites").await;
    harness.log_in().await;
    let page = &harness.page;

    click(page, ".pane-title .toolbar button").await;
    wait_until(
        page,
        "document.querySelector('.modal input[name=name]') !== null",
    )
    .await;
    type_into(page, ".modal input[name=name]", "Work").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "Work").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    star(page, "Work").await;

    click_text(page, "a.item-name", "Work").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click_text(page, ".pane-title .toolbar button", "+ New Folder").await;
    type_into(page, ".modal input[name=name]", "Docs").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "Docs").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    star(page, "Docs").await;

    // The stars stay after a reload, and the Favorites page lists both.
    page.reload().await.expect("the page reloads");
    wait_for_text(page, "a.item-name", "Docs").await;
    wait_until(page, "document.querySelector('.star.starred') !== null").await;
    click_text(page, ".side-nav-item", "Favorites").await;
    wait_until(page, "location.pathname === '/favorites'").await;
    wait_for_text(page, ".favorites a.item-name", "Docs").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    let rows = page
        .evaluate(
            "[...document.querySelectorAll('.favorites tbody tr')] \
               .map(row => [row.children[1].innerText.trim(), row.children[2].innerText.trim()])",
        )
        .await
        .expect("the rows are read")
        .into_value::<Vec<(String, String)>>()
        .expect("pairs");
    let mut rows = rows;
    rows.sort();
    assert_eq!(
        rows,
        [
            ("Docs★".to_owned(), "Work".to_owned()),
            ("Work★".to_owned(), String::new())
        ]
    );
    screenshot(page, "favorites").await;

    // Unstarring on the page keeps the row until the next visit.
    star(page, "Work").await;
    click_text(page, "a.item-name", "Docs").await;
    wait_until(page, "location.pathname.startsWith('/library/')").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    click_text(page, ".side-nav-item", "Favorites").await;
    wait_for_text(page, ".favorites a.item-name", "Docs").await;
    assert_eq!(texts(page, ".favorites a.item-name").await, ["Docs"]);
    harness.finish().await;
}

/// Clicks the star in the row named `name` and waits until it is saved.
async fn star(page: &Page, name: &str) {
    let row = format!(
        "[...document.querySelectorAll('.item-table tbody tr')] \
           .find(row => row.querySelector('.item-name').textContent.trim() === {})",
        js_string(name)
    );
    let before = page
        .evaluate(format!(
            "{row}.querySelector('.star').classList.contains('starred')"
        ))
        .await
        .expect("the star is read")
        .into_value::<bool>()
        .expect("a boolean");
    page.evaluate(format!("{row}.querySelector('.star').click()"))
        .await
        .expect("the star is clicked");
    // Saved once the request has finished.
    wait_until(
        page,
        &format!(
            "{{ const star = {row}.querySelector('.star'); \
               star.getAttribute('aria-busy') === 'false' && star.classList.contains('starred') === {} }}",
            !before
        ),
    )
    .await;
}

/// Sets the dialog's password fields in order (the dialogs read them on
/// submit).
async fn set_passwords(page: &Page, values: &[&str]) {
    for (index, value) in values.iter().enumerate() {
        page.evaluate(format!(
            "document.querySelectorAll('.modal input[type=password]')[{index}].value = {}",
            js_string(value)
        ))
        .await
        .expect("the field is set");
    }
}

/// Signs Alice in again from wherever the page is.
async fn log_in_again(page: &Page) {
    page.evaluate("location.href = '/login'")
        .await
        .expect("the login page opens");
    wait_until(page, "location.pathname === '/login'").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "alice", "correct horse").await;
    wait_until(page, "location.pathname === '/'").await;
}

/// JavaScript for the Download link in the row of the file named `name`.
fn download_link(name: &str) -> String {
    format!(
        "[...document.querySelectorAll('.item-table tbody tr')]
            .find(row => row.querySelector('.item-name').textContent.trim() === {})
            .querySelector('a.row-action[title=Download]')",
        js_string(name)
    )
}

/// Ticks the checkbox of the row named `name`.
async fn check_row(page: &Page, name: &str) {
    page.evaluate(format!(
        "[...document.querySelectorAll('.item-table tbody tr')]
            .find(row => row.querySelector('.item-name').textContent.trim() === {})
            .querySelector('.check-cell input').click()",
        js_string(name)
    ))
    .await
    .expect("the checkbox can be clicked");
}

/// Opens the More menu of the row named `name` and picks `item`.
async fn row_menu(page: &Page, name: &str, item: &str) {
    // The listing can render again (a late upload, names being opened)
    // between opening the menu and clicking: do both in one step, until the
    // item is clicked.
    wait_until(
        page,
        &format!(
            "(() => {{ const row = [...document.querySelectorAll('.item-table tbody tr')] \
                 .find(row => row.querySelector('.item-name')?.textContent.trim() === {}); \
               if (!row) return false; \
               const menu = row.querySelector('details.row-menu'); \
               if (!menu) return false; \
               menu.open = true; \
               const button = [...menu.querySelectorAll('.menu-item')] \
                 .find(element => element.innerText.trim() === {}); \
               if (!button) return false; \
               button.click(); \
               return true; }})()",
            js_string(name),
            js_string(item)
        ),
    )
    .await;
    wait_until(page, "document.querySelector('.modal') !== null").await;
}

/// Size of the multi-chunk test file: 40 MiB.
const BIG: usize = 40 << 20;

/// Page helpers for the upload test: deterministic bytes (the same as
/// [`pattern`]), picking files in an input and dropping them on the folder.
const UPLOAD_HELPERS: &str = r"
window.pattern = (seed, length) => {
    const bytes = new Uint8Array(length);
    let x = seed;
    for (let i = 0; i < length; i += 4) {
        x ^= x << 13; x ^= x >>> 17; x ^= x << 5; x >>>= 0;
        bytes[i] = x & 255; bytes[i + 1] = (x >>> 8) & 255;
        bytes[i + 2] = (x >>> 16) & 255; bytes[i + 3] = x >>> 24;
    }
    return bytes;
};
window.inFolder = (file, path) =>
    Object.defineProperty(file, 'webkitRelativePath', { value: path });
window.pick = (selector, files) => {
    const input = document.querySelector(selector);
    Object.defineProperty(input, 'files', { value: files, configurable: true });
    input.dispatchEvent(new Event('change', { bubbles: true }));
};
window.drop = (files) => {
    const transfer = new DataTransfer();
    for (const file of files) transfer.items.add(file);
    document.querySelector('.drop-zone').dispatchEvent(
        new DragEvent('drop', { dataTransfer: transfer, bubbles: true, cancelable: true }));
};
true
";

/// Xorshift32 bytes, little-endian; `UPLOAD_HELPERS`' `pattern` in Rust.
fn pattern(seed: u32, length: usize) -> Vec<u8> {
    let mut x = seed;
    let mut bytes = Vec::with_capacity(length + 4);
    while bytes.len() < length {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        bytes.extend_from_slice(&x.to_le_bytes());
    }
    bytes.truncate(length);
    bytes
}

fn js_string(text: &str) -> String {
    let mut literal = String::from("\"");
    for character in text.chars() {
        match character {
            '"' | '\\' => {
                literal.push('\\');
                literal.push(character);
            }
            _ => literal.push(character),
        }
    }
    literal.push('"');
    literal
}

/// Waits until an element matching `selector` has exactly `text` as its text.
async fn wait_for_text(page: &Page, selector: &str, text: &str) {
    wait_until(
        page,
        &format!(
            "[...document.querySelectorAll({})].some(e => e.innerText.trim() === {})",
            js_string(selector),
            js_string(text)
        ),
    )
    .await;
}

/// Clicks the element matching `selector` whose text is `text`.
async fn click_text(page: &Page, selector: &str, text: &str) {
    wait_for_text(page, selector, text).await;
    page.evaluate(format!(
        "[...document.querySelectorAll({})].find(e => e.innerText.trim() === {}).click()",
        js_string(selector),
        js_string(text)
    ))
    .await
    .unwrap_or_else(|error| panic!("cannot click {selector} {text:?}: {error}"));
}

/// The texts of all elements matching `selector`, in document order.
async fn texts(page: &Page, selector: &str) -> Vec<String> {
    page.evaluate(format!(
        "[...document.querySelectorAll({})].map(e => e.innerText.trim())",
        js_string(selector)
    ))
    .await
    .unwrap_or_else(|error| panic!("cannot read {selector}: {error}"))
    .into_value()
    .expect("the texts are strings")
}

/// Saves a PNG of `page` as `<name>.png` in `LARDER_E2E_SCREENSHOTS`, if set.
async fn screenshot(page: &Page, name: &str) {
    use chromiumoxide::page::ScreenshotParams;

    if let Some(dir) = std::env::var_os("LARDER_E2E_SCREENSHOTS") {
        let path = PathBuf::from(dir).join(format!("{name}.png"));
        page.save_screenshot(ScreenshotParams::builder().build(), &path)
            .await
            .unwrap_or_else(|error| panic!("cannot save {}: {error}", path.display()));
    }
}

/// Opens the top bar's user menu.
async fn open_user_menu(page: &Page) {
    // The header remounts when the signed-in user is fetched again, which
    // can replace the summary between finding and clicking it: find and
    // click in one step, until the menu is open.
    wait_until(
        page,
        "(() => { const menu = document.querySelector('.user-menu'); \
           if (menu && !menu.open) menu.querySelector('summary').click(); \
           return menu !== null && menu.open; })()",
    )
    .await;
}

/// Logs out through the user menu and waits for the login page.
async fn log_out(page: &Page) {
    wait_until(page, "document.querySelector('.user-menu') !== null").await;
    open_user_menu(page).await;
    click(page, ".user-menu button[type=submit]").await;
    wait_until(page, "location.pathname === '/login'").await;
}

/// Clicks the element `selector` finds.
async fn click(page: &Page, selector: &str) {
    // A background tab produces no frames in headless Chromium, and
    // `Element::click` waits for an IntersectionObserver before it
    // clicks, which never fires there: the click would hang for good.
    // The page being clicked is the one a person would be looking at,
    // so bring it to front first.
    page.bring_to_front()
        .await
        .unwrap_or_else(|error| panic!("the page cannot come to front: {error}"));
    page.find_element(selector)
        .await
        .unwrap_or_else(|error| panic!("{selector} not found: {error}"))
        .click()
        .await
        .unwrap_or_else(|error| panic!("{selector} cannot be clicked: {error}"));
}

/// Focuses the field `selector` finds and types `text`.
async fn type_into(page: &Page, selector: &str, text: &str) {
    // As in `click`: the page must be in front for `Element::click` to
    // finish on a background tab.
    page.bring_to_front()
        .await
        .unwrap_or_else(|error| panic!("the page cannot come to front: {error}"));
    page.find_element(selector)
        .await
        .unwrap_or_else(|error| panic!("{selector} not found: {error}"))
        .click()
        .await
        .unwrap_or_else(|error| panic!("{selector} cannot be focused: {error}"))
        .type_str(text)
        .await
        .unwrap_or_else(|error| panic!("cannot type into {selector}: {error}"));
}

/// Types into the login form and submits it.
async fn fill_login(page: &Page, username: &str, password: &str) {
    // Clear what an earlier attempt left in the fields.
    page.evaluate("document.querySelectorAll('.login-card input').forEach(i => i.value = '')")
        .await
        .expect("clearing the fields works");
    type_into(page, "input[name=username]", username).await;
    type_into(page, "input[name=password]", password).await;
    click(page, ".login-card button[type=submit]").await;
}

/// Everything collected so far.
fn drain(problems: &mut mpsc::UnboundedReceiver<String>) -> Vec<String> {
    let mut seen = Vec::new();
    while let Ok(problem) = problems.try_recv() {
        seen.push(problem);
    }
    seen
}

/// `LARDER_CHROME`, or `chromium` found on `PATH` (chromiumoxide does no PATH
/// lookup of its own).
fn chrome_executable() -> PathBuf {
    if let Some(path) = std::env::var_os("LARDER_CHROME") {
        return PathBuf::from(path);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| dir.join("chromium"))
        .find(|candidate| candidate.is_file())
        .expect("Chromium not found: install it or set LARDER_CHROME")
}

/// Forwards console errors, uncaught exceptions and browser log errors (such as
/// failed requests) from `page` into a channel.
async fn collect_problems(page: &Page) -> mpsc::UnboundedReceiver<String> {
    let (sender, receiver) = mpsc::unbounded_channel();

    let mut console = page
        .event_listener::<EventConsoleApiCalled>()
        .await
        .expect("console events must be available");
    let console_sender = sender.clone();
    tokio::spawn(async move {
        while let Some(event) = console.next().await {
            if matches!(event.r#type, ConsoleApiCalledType::Error) {
                let text: Vec<String> = event
                    .args
                    .iter()
                    .map(|arg| {
                        arg.value.as_ref().map_or_else(
                            || arg.description.clone().unwrap_or_default(),
                            ToString::to_string,
                        )
                    })
                    .collect();
                console_sender
                    .send(format!("console.error: {}", text.join(" ")))
                    .ok();
            }
        }
    });

    let mut exceptions = page
        .event_listener::<EventExceptionThrown>()
        .await
        .expect("exception events must be available");
    let exception_sender = sender.clone();
    tokio::spawn(async move {
        while let Some(event) = exceptions.next().await {
            let details = &event.exception_details;
            let description = details
                .exception
                .as_ref()
                .and_then(|exception| exception.description.clone())
                .unwrap_or_else(|| details.text.clone());
            exception_sender
                .send(format!("exception: {description}"))
                .ok();
        }
    });

    page.execute(EnableParams::default())
        .await
        .expect("the Log domain must be available");
    let mut log = page
        .event_listener::<EventEntryAdded>()
        .await
        .expect("log events must be available");
    tokio::spawn(async move {
        while let Some(event) = log.next().await {
            if matches!(event.entry.level, LogEntryLevel::Error) {
                let url = event.entry.url.clone().unwrap_or_default();
                sender.send(format!("log: {} {url}", event.entry.text)).ok();
            }
        }
    });

    receiver
}

/// Polls a JavaScript expression in `page` until it is `true`.
async fn wait_until(page: &Page, expression: &str) {
    let start = Instant::now();
    loop {
        // A page load replaces the context the expression ran in; that is
        // a reason to try again, not a failure.
        let value = match page.evaluate(expression).await {
            Ok(result) => result
                .into_value::<bool>()
                .expect("the expression must return a boolean"),
            Err(error) if error.to_string().contains("Cannot find context") => false,
            Err(error) => panic!("the expression must evaluate: {error}"),
        };
        if value {
            return;
        }
        assert!(
            start.elapsed() < TIMEOUT,
            "`{expression}` was not true within {TIMEOUT:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Sets the page's viewport, as a phone (`mobile`) or a desktop window.
async fn set_viewport(page: &Page, width: i64, height: i64, mobile: bool) {
    use chromiumoxide::cdp::browser_protocol::emulation::SetDeviceMetricsOverrideParams;
    page.execute(
        SetDeviceMetricsOverrideParams::builder()
            .width(width)
            .height(height)
            .device_scale_factor(1.0)
            .mobile(mobile)
            .build()
            .expect("valid metrics"),
    )
    .await
    .expect("the viewport is set");
}

/// Whether the page or its main pane is wider than the window (something
/// sticks out).
async fn overflows(page: &Page) -> bool {
    page.evaluate(
        "document.documentElement.scrollWidth > window.innerWidth \
           || [...document.querySelectorAll('.main-pane')].some(pane => pane.scrollWidth > pane.clientWidth)",
    )
        .await
        .expect("measured")
        .into_value::<bool>()
        .expect("a boolean")
}

#[tokio::test]
async fn phone_layout() {
    let harness = Harness::start("phone").await;
    set_viewport(&harness.page, 390, 844, true).await;
    harness.log_in().await;
    let page = &harness.page;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;

    // The side nav is a drawer: hidden, opened by the menu button, closed
    // by going to a page.
    let nav_shown = "document.querySelector('.side-nav').getBoundingClientRect().right > 10";
    wait_until(page, &format!("!({nav_shown})")).await;
    click(page, ".nav-toggle").await;
    wait_until(page, &format!("{nav_shown} && document.querySelector('.nav-toggle').getAttribute('aria-expanded') === 'true'")).await;
    screenshot(page, "phone-nav").await;
    click_text(page, ".side-nav-item", "Favorites").await;
    wait_until(page, "location.pathname === '/favorites'").await;
    wait_until(page, &format!("!({nav_shown})")).await;
    click(page, ".nav-toggle").await;
    wait_until(page, nav_shown).await;
    // Tapping the page beside the drawer closes it.
    page.click(chromiumoxide::layout::Point::new(375.0, 600.0))
        .await
        .expect("the backdrop can be tapped");
    wait_until(page, &format!("!({nav_shown})")).await;
    click(page, ".nav-toggle").await;
    wait_until(page, nav_shown).await;
    click_text(page, ".side-nav-item", "My Libraries").await;
    wait_until(page, "location.pathname === '/'").await;
    wait_until(page, &format!("!({nav_shown})")).await;

    // A library with a long name and a file: nothing sticks out, and the
    // row actions show without hovering.
    click(page, ".pane-title .toolbar button").await;
    wait_until(
        page,
        "document.querySelector('.modal input[name=name]') !== null",
    )
    .await;
    type_into(
        page,
        ".modal input[name=name]",
        "Quarterly reports and other documents",
    )
    .await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "Quarterly reports and other documents").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    assert!(!overflows(page).await, "the libraries page fits");
    // The top bar keeps to one line: menu, logo, search and the user,
    // whose name doesn't wrap.
    wait_until(
        page,
        "document.querySelector('.user-name').getBoundingClientRect().height < 36 \
           && document.querySelector('.top-search').getBoundingClientRect().width > 120",
    )
    .await;
    let action_shown = "[...document.querySelectorAll('.item-table .row-action')] \
        .some(action => action.innerText.trim() === '{}' && getComputedStyle(action).visibility === 'visible' \
          && action.getBoundingClientRect().right <= window.innerWidth)";
    wait_until(page, &action_shown.replace("{}", "Rename")).await;
    screenshot(page, "phone-libraries").await;

    click_text(page, "a.item-name", "Quarterly reports and other documents").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate(
        "pick('.upload-menu input[multiple]', [new File(['some text'], \
           'a-file-with-a-rather-long-name-for-a-phone-screen.txt')])",
    )
    .await
    .expect("the file is picked");
    wait_for_text(
        page,
        "a.item-name",
        "a-file-with-a-rather-long-name-for-a-phone-screen.txt",
    )
    .await;
    page.evaluate("document.querySelector('.upload-header-button[aria-label=Close]')?.click()")
        .await
        .expect("the upload panel closes");
    wait_until(page, &action_shown.replace("{}", "Download")).await;
    wait_until(page, "document.querySelector('.row-menu summary').getBoundingClientRect().right <= window.innerWidth").await;
    // The title and the toolbar share the width instead of squeezing the
    // title into a word per line.
    wait_until(page, "document.querySelector('.pane-title').firstElementChild.getBoundingClientRect().width > 150").await;
    assert!(!overflows(page).await, "the folder page fits");
    screenshot(page, "phone-folder").await;

    // A tablet held upright gets the same layout, and it fits too.
    set_viewport(page, 820, 1180, true).await;
    wait_until(
        page,
        "getComputedStyle(document.querySelector('.nav-toggle')).display !== 'none'",
    )
    .await;
    assert!(!overflows(page).await, "the folder page fits a tablet");

    // Back at desktop size the nav is beside the page again.
    set_viewport(page, 1280, 800, false).await;
    wait_until(
        page,
        "getComputedStyle(document.querySelector('.nav-toggle')).display === 'none'",
    )
    .await;
    wait_until(page, nav_shown).await;
    assert!(!overflows(page).await, "the folder page fits a desktop");
    screenshot(page, "desktop-folder").await;
    harness.finish().await;
}

#[tokio::test]
async fn polished_details() {
    let mut harness = Harness::start("polish").await;
    harness.log_in().await;
    let page = &harness.page;
    let base = harness.url.trim_end_matches('/').to_owned();

    // An address no page has: Larder's own page, with status 404; a missing
    // asset stays a bare 404.
    page.goto(format!("{base}/no-such-page"))
        .await
        .expect("the address opens");
    wait_for_text(page, ".not-found h1", "Page not found").await;
    screenshot(page, "not-found").await;
    let statuses = page
        .evaluate(
            "(async () => {
                const page = await fetch('/no-such-page', { headers: { Accept: 'text/html' } });
                const asset = await fetch('/pkg/no-such-file.js');
                return [page.status, (await page.text()).includes('Page not found'),
                        asset.status, (await asset.text()).length];
            })()",
        )
        .await
        .expect("fetched")
        .into_value::<(u16, bool, u16, usize)>()
        .expect("statuses");
    assert_eq!(statuses, (404, true, 404, 0));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let unexpected: Vec<String> = drain(&mut harness.problems)
        .into_iter()
        .filter(|problem| !problem.contains("404"))
        .collect();
    assert!(
        unexpected.is_empty(),
        "browser reported problems: {unexpected:#?}"
    );
    click_text(page, ".not-found a.button", "Go to My Libraries").await;
    wait_until(page, "location.pathname === '/'").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;

    // An empty folder says where files can go.
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Papers").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Papers").await;
    wait_for_text(
        page,
        ".empty-state .drop-hint",
        "Drop files or folders here, or use Upload.",
    )
    .await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;

    // Files show their kind.
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate(
        "pick('.upload-menu input[multiple]', [new File(['a,b'], 'budget.csv'), \
           new File(['x'], 'notes.txt'), new File(['y'], 'old.txt'), new File(['z'], 'data.bin')])",
    )
    .await
    .expect("the files are picked");
    wait_for_text(page, "a.item-name", "data.bin").await;
    click_text(page, ".pane-title .toolbar button", "+ New Folder").await;
    type_into(page, ".modal input[name=name]", "Drafts").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, "a.item-name", "Drafts").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    let kinds = page
        .evaluate(
            "Object.fromEntries([...document.querySelectorAll('.item-table tbody tr')] \
               .filter(row => row.querySelector('svg[data-kind]')) \
               .map(row => [row.querySelector('a.item-name').innerText.trim(), \
                            row.querySelector('svg[data-kind]').dataset.kind]))",
        )
        .await
        .expect("the kinds are read")
        .into_value::<std::collections::BTreeMap<String, String>>()
        .expect("a map");
    assert_eq!(
        kinds.into_iter().collect::<Vec<_>>(),
        [
            ("budget.csv".to_owned(), "spreadsheet".to_owned()),
            ("data.bin".to_owned(), "other".to_owned()),
            ("notes.txt".to_owned(), "text".to_owned()),
            ("old.txt".to_owned(), "text".to_owned()),
        ]
    );

    // The move tree starts at the library's name.
    row_menu(page, "notes.txt", "Move").await;
    wait_for_text(page, ".modal .tree-name", "Papers").await;
    click(page, ".modal .modal-close").await;
    wait_until(page, "document.querySelector('.modal') === null").await;

    // Deleting says where things go, with a red button; two go to the trash.
    for name in ["notes.txt", "old.txt"] {
        page.evaluate(format!(
            "[...document.querySelectorAll('.item-table tbody tr')] \
               .find(row => row.querySelector('a.item-name')?.innerText.trim() === {}) \
               .querySelector('.row-action[title=Delete]').click()",
            js_string(name)
        ))
        .await
        .expect("delete is clicked");
        wait_for_text(
            page,
            ".modal p.muted",
            "It stays in the library's trash for 30 days.",
        )
        .await;
        wait_until(
            page,
            "document.querySelector('.modal button[type=submit]').classList.contains('danger')",
        )
        .await;
        click(page, ".modal button[type=submit]").await;
        wait_until(page, "document.querySelector('.modal') === null").await;
        wait_until(
            page,
            &format!(
                "![...document.querySelectorAll('a.item-name')].some(e => e.innerText.trim() === {})",
                js_string(name)
            ),
        )
        .await;
    }

    // Both come back at once; then the trash is emptied for good.
    click_text(page, ".pane-title .toolbar a", "Trash").await;
    wait_for_text(page, ".crumb.current", "Trash").await;
    wait_until(
        page,
        "document.querySelectorAll('.trash-table tbody tr').length === 2",
    )
    .await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    assert_eq!(
        texts(page, ".trash-table .trash-folder").await,
        ["Papers", "Papers"],
        "the top folder shows as the library"
    );
    click(page, ".trash-table thead .check-cell input").await;
    click_text(page, ".pane-title .toolbar button", "Restore 2").await;
    wait_for_text(page, ".notice", "2 items restored.").await;
    wait_for_text(page, ".empty-state p", "The trash is empty.").await;
    click_text(page, ".crumb", "Papers").await;
    wait_for_text(page, "a.item-name", "old.txt").await;
    wait_for_text(page, "a.item-name", "notes.txt").await;
    page.evaluate(
        "[...document.querySelectorAll('.item-table tbody tr')] \
           .find(row => row.querySelector('a.item-name')?.innerText.trim() === 'old.txt') \
           .querySelector('.row-action[title=Delete]').click()",
    )
    .await
    .expect("delete is clicked");
    click(page, ".modal button[type=submit]").await;
    wait_until(page, "document.querySelector('.modal') === null").await;
    click_text(page, ".pane-title .toolbar a", "Trash").await;
    wait_until(
        page,
        "document.querySelectorAll('.trash-table tbody tr').length === 1",
    )
    .await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click_text(page, ".pane-title .toolbar button", "Empty trash").await;
    wait_for_text(
        page,
        ".modal p.muted",
        "They also leave the library's history, and can't be restored.",
    )
    .await;
    screenshot(page, "empty-trash").await;
    click(page, ".modal button[type=submit]").await;
    wait_for_text(page, ".notice", "The trash was emptied.").await;
    wait_for_text(page, ".empty-state p", "The trash is empty.").await;

    // A snapshot's breadcrumbs lead to the library and its history, and
    // folders come first.
    click_text(page, ".crumb", "Papers").await;
    wait_for_text(page, "a.item-name", "Drafts").await;
    click_text(page, ".pane-title .toolbar a", "History").await;
    wait_for_text(page, ".crumb.current", "History").await;
    click_text(page, "a.button", "View snapshot").await;
    wait_for_text(page, ".crumb.current", "Snapshot").await;
    assert_eq!(
        texts(page, ".breadcrumbs .crumb").await,
        ["Papers", "History", "Snapshot"]
    );
    assert_eq!(
        texts(page, ".item-table tbody .item-name")
            .await
            .first()
            .map(String::as_str),
        Some("Drafts")
    );
    harness.finish().await;
}

#[tokio::test]
async fn search_and_filter_names() {
    let harness = Harness::start("search").await;
    harness.log_in().await;
    let page = &harness.page;

    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Work").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Work").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate(
        "pick('.upload-menu input[multiple]', [ \
           inFolder(new File(['q1'], 'Q1 report.txt'), 'Reports/Q1 report.txt'), \
           new File(['plan'], 'plan.md'), new File(['b'], 'budget.csv'), new File(['r'], 'report.txt')])",
    )
    .await
    .expect("the files are picked");
    wait_for_text(page, "a.item-name", "Reports").await;
    wait_for_text(page, "a.item-name", "report.txt").await;

    // The folder's filter narrows the list, and says when nothing matches.
    // Typed as soon as two names show, while the others may still land.
    type_into(page, ".filter-input", "rep").await;
    wait_until(
        page,
        "document.querySelectorAll('.upload-list .upload-done').length === 4",
    )
    .await;
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 2",
    )
    .await;
    assert_eq!(
        texts(page, ".item-table tbody a.item-name").await,
        ["Reports", "report.txt"]
    );
    page.evaluate(
        "{ const input = document.querySelector('.filter-input'); input.value = 'zzz'; \
           input.dispatchEvent(new Event('input', { bubbles: true })) }",
    )
    .await
    .expect("the filter changes");
    wait_for_text(
        page,
        ".filter-empty",
        "No names in this folder contain “zzz”.",
    )
    .await;

    // An upload landing while the filter is in use keeps the same field,
    // focused, and shows a match.
    page.evaluate(
        "{ const input = document.querySelector('.filter-input'); input.focus(); \
           input.dataset.kept = 'yes'; \
           pick('.upload-menu input[multiple]', [new File(['z'], 'zzz.txt')]) }",
    )
    .await
    .expect("a file is picked");
    wait_until(
        page,
        "document.querySelectorAll('.upload-list .upload-done').length === 5",
    )
    .await;
    wait_for_text(page, ".item-table tbody a.item-name", "zzz.txt").await;
    let kept = page
        .evaluate(
            "document.activeElement.classList.contains('filter-input') \
             && document.activeElement.dataset.kept === 'yes' \
             && document.activeElement.value === 'zzz'",
        )
        .await
        .expect("focus is read")
        .into_value::<bool>()
        .expect("a boolean");
    assert!(kept, "the filter field is kept, focused, with its text");

    // A folder's details count what it holds (D-059).
    page.evaluate(
        "{ const input = document.querySelector('.filter-input'); input.value = 'Reports'; \
           input.dispatchEvent(new Event('input', { bubbles: true })) }",
    )
    .await
    .expect("the filter changes");
    wait_until(
        page,
        "document.querySelectorAll('.item-table tbody tr').length === 1",
    )
    .await;
    click(page, ".item-table tbody tr .time-cell").await;
    wait_for_text(page, ".details-panel .folder-contents", "1 file").await;
    wait_for_text(page, ".details-panel .folder-size", "2 B").await;

    // The top bar finds names in every library, with where they are.
    type_into(page, ".top-search input", "report").await;
    page.evaluate("document.querySelector('.top-search').requestSubmit()")
        .await
        .expect("the search is submitted");
    wait_until(
        page,
        "location.pathname === '/search' && location.search === '?q=report'",
    )
    .await;
    wait_for_text(page, ".search-note", "3 names contain “report”.").await;
    assert_eq!(
        texts(page, ".search-table tbody a.item-name").await,
        ["Reports", "report.txt", "Q1 report.txt"]
    );
    assert_eq!(
        texts(page, ".search-table .search-place").await,
        ["Work", "Work", "Work/Reports"]
    );
    wait_until(
        page,
        "document.querySelector('.top-search input').value === 'report'",
    )
    .await;
    screenshot(page, "search").await;
    click_text(page, ".search-table a.item-name", "Q1 report.txt").await;
    wait_until(page, "location.pathname.endsWith('/file')").await;
    wait_for_text(page, ".crumb.current", "Q1 report.txt").await;

    // Nothing found says so.
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate("document.querySelector('.top-search input').value = ''")
        .await
        .expect("the field is cleared");
    type_into(page, ".top-search input", "nothing like this").await;
    page.evaluate("document.querySelector('.top-search').requestSubmit()")
        .await
        .expect("the search is submitted");
    wait_for_text(
        page,
        ".empty-state p",
        "Nothing found for “nothing like this”.",
    )
    .await;
    harness.finish().await;
}

/// A one-page PDF file showing `text`, ASCII only.
fn pdf_with_text(text: &str) -> String {
    let content = format!("BT /F1 12 Tf 72 700 Td ({text}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 \
         /BaseFont /Helvetica >> >> >> >>"
            .to_owned(),
        format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ),
    ];
    let mut file = "%PDF-1.7\n".to_owned();
    let mut offsets = Vec::new();
    for (at, object) in objects.iter().enumerate() {
        offsets.push(file.len());
        file.push_str(&format!("{} 0 obj\n{object}\nendobj\n", at + 1));
    }
    let xref = file.len();
    file.push_str("xref\n0 5\n0000000000 65535 f \n");
    for offset in offsets {
        file.push_str(&format!("{offset:010} 00000 n \n"));
    }
    file.push_str(&format!(
        "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    ));
    file
}

#[tokio::test]
async fn search_file_contents() {
    let harness = Harness::start("contents").await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Minutes").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Minutes").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    // The PDF is read by the server's PDF reader, a child process of
    // the release binary (D-094).
    let pdf = pdf_with_text("Zeppelin hangar plans");
    page.evaluate(format!(
        "pick('.upload-menu input[multiple]', [ \
           new File(['The committee approved the zeppelin budget.'], 'june.txt'), \
           new File(['<p>No <b>zeppelin</b> this time.</p>'], 'july.html'), \
           new File(['zeppelin'], 'zeppelin.jpg'), \
           new File([{pdf:?}], 'hangar.pdf')])",
    ))
    .await
    .expect("the files are picked");
    wait_until(
        page,
        "document.querySelectorAll('.upload-list .upload-done').length === 4",
    )
    .await;

    // The indexer runs in the background: the page is loaded again until
    // its matches show.
    type_into(page, ".top-search input", "zeppelin budget").await;
    page.evaluate("document.querySelector('.top-search').requestSubmit()")
        .await
        .expect("the search is submitted");
    wait_until(
        page,
        "(() => { \
           if (document.querySelector('.content-result')) return true; \
           if (Date.now() - Number(sessionStorage.lastLoad || 0) > 1000) { \
             sessionStorage.lastLoad = Date.now(); location.reload(); } \
           return false; })()",
    )
    .await;
    // Both words, in the text file only; the picture is found by its name.
    assert_eq!(
        texts(page, ".content-result a.item-name").await,
        ["june.txt"]
    );
    assert_eq!(
        texts(page, ".content-snippet mark").await,
        ["zeppelin", "budget"]
    );
    assert_eq!(
        texts(page, ".content-snippet").await,
        ["committee approved the zeppelin budget"]
    );
    assert_eq!(
        texts(page, ".search-table a.item-name").await,
        Vec::<String>::new()
    );
    screenshot(page, "content-search").await;

    // One word finds the web page and the PDF too, the page's tags left
    // out.
    page.evaluate("document.querySelector('.top-search input').value = ''")
        .await
        .expect("the field is cleared");
    type_into(page, ".top-search input", "zeppelin").await;
    page.evaluate("document.querySelector('.top-search').requestSubmit()")
        .await
        .expect("the search is submitted");
    wait_until(
        page,
        "(() => { \
           if (document.querySelectorAll('.content-result').length === 3) return true; \
           if (Date.now() - Number(sessionStorage.lastLoad || 0) > 1000) { \
             sessionStorage.lastLoad = Date.now(); location.reload(); } \
           return false; })()",
    )
    .await;
    assert_eq!(
        texts(page, ".search-table a.item-name").await,
        ["zeppelin.jpg"]
    );
    let mut found = texts(page, ".content-result a.item-name").await;
    found.sort();
    assert_eq!(found, ["hangar.pdf", "july.html", "june.txt"]);
    click_text(page, ".content-result a.item-name", "july.html").await;
    wait_for_text(page, ".crumb.current", "july.html").await;
    harness.finish().await;
}

#[tokio::test]
async fn administer_content_search() {
    let harness = Harness::start("search_admin").await;
    create_user_with(
        &harness.work_dir,
        &harness.database.url,
        "root",
        "Root",
        "root password",
        true,
    )
    .await;
    harness.log_in().await;
    let page = &harness.page;
    click(page, ".pane-title .toolbar button").await;
    type_into(page, ".modal input[name=name]", "Garden").await;
    click(page, ".modal button[type=submit]").await;
    click_text(page, "a.item-name", "Garden").await;
    wait_for_text(page, ".empty-state p", "This folder is empty.").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    page.evaluate(UPLOAD_HELPERS)
        .await
        .expect("the helpers load");
    page.evaluate(
        "pick('.upload-menu input[multiple]', [ \
           new File(['Our plans for the gardens'], 'plans.txt'), \
           new File(['not a zip'], 'broken.docx')])",
    )
    .await
    .expect("the files are picked");
    wait_until(
        page,
        "document.querySelectorAll('.upload-list .upload-done').length === 2",
    )
    .await;
    log_out(page).await;

    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(page, "root", "root password").await;
    wait_until(page, "location.pathname === '/'").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click_text(page, ".side-nav-item", "Storage").await;
    wait_until(page, "location.pathname === '/admin/storage'").await;
    // The indexer runs in the background: the page is loaded again until
    // both files were read.
    wait_until(
        page,
        "(() => { \
           const rows = document.querySelectorAll('.search-failures tbody tr').length; \
           const figures = [...document.querySelectorAll('.search-admin .storage-figure')] \
             .map(figure => figure.innerText); \
           if (rows === 1 && figures.some(text => text.includes('1 content indexed'))) return true; \
           if (Date.now() - Number(sessionStorage.lastLoad || 0) > 1000) { \
             sessionStorage.lastLoad = Date.now(); location.reload(); } \
           return false; })()",
    )
    .await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    // Where, not which file: administrators see no file names.
    assert_eq!(
        texts(page, ".search-failures tbody td:first-child").await,
        ["Garden"]
    );
    let table = page
        .evaluate("document.querySelector('.search-failures').innerText")
        .await
        .expect("the table is read")
        .into_value::<String>()
        .expect("text");
    assert!(!table.contains("broken.docx"), "{table:?}");
    screenshot(page, "search-admin").await;

    // Off, in English: saved, and the search page says names only.
    page.evaluate(
        "document.querySelector('.search-settings input[name=enabled]').checked = false; \
         document.querySelector('.search-settings select').value = 'english';",
    )
    .await
    .expect("the settings are changed");
    click(page, ".search-settings button[type=submit]").await;
    wait_until(
        page,
        "[...document.querySelectorAll('.search-admin .storage-figure')] \
           .some(figure => figure.innerText.includes('once search is on'))",
    )
    .await;
    page.reload().await.expect("the page loads again");
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    let settings = page
        .evaluate(
            "[document.querySelector('.search-settings input[name=enabled]').checked, \
              document.querySelector('.search-settings select').value]",
        )
        .await
        .expect("the settings are read")
        .into_value::<(bool, String)>()
        .expect("values");
    assert_eq!(settings, (false, "english".to_owned()));
    type_into(page, ".top-search input", "gardens").await;
    page.evaluate("document.querySelector('.top-search').requestSubmit()")
        .await
        .expect("the search is submitted");
    wait_for_text(
        page,
        ".empty-state p.muted",
        "Only names are searched here: an administrator turned content search off.",
    )
    .await;

    // Rebuilding queues every file again.
    click_text(page, ".side-nav-item", "Storage").await;
    wait_until(page, "location.pathname === '/admin/storage'").await;
    wait_until(page, "document.body.hasAttribute('data-hydrated')").await;
    click(page, ".search-rebuild button[type=submit]").await;
    wait_for_text(
        page,
        ".search-rebuild .notice",
        "Every file is queued to be read again.",
    )
    .await;
    harness.finish().await;
}

/// The picture inside the picture test document: a 40 × 20 PNG.
/// Marks the page in the browser, to tell later whether it was loaded
/// again (D-101).
async fn mark_page(page: &Page) {
    page.evaluate("window.larderStayed = true")
        .await
        .expect("the page is marked");
}

/// Fails if the page marked by [`mark_page`] has been loaded again since:
/// `what` should have changed it in place.
async fn assert_not_reloaded(page: &Page, what: &str) {
    let stayed: bool = page
        .evaluate("window.larderStayed === true")
        .await
        .expect("the page can be checked")
        .into_value()
        .expect("a bool");
    assert!(stayed, "{what} loaded the whole page again");
}

fn fixture_picture(document: &[u8]) -> Vec<u8> {
    use std::io::Read;

    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(document)).expect("the document is a zip");
    let mut entry = archive
        .by_name("Pictures/100000000000002800000014E8C38C47.png")
        .expect("the picture is there");
    let mut picture = Vec::new();
    entry.read_to_end(&mut picture).expect("it unpacks");
    picture
}
