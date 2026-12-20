//! The release binary, run alone in an empty directory, in a real browser:
//! an account made with `larder admin create-user` can log in, see the home
//! page and log out, the pages hydrate, and the browser logs no errors.
//!
//! Needs `cargo leptos build --release --precompress` first, Chromium
//! (`chromium` on PATH, or `LARDER_CHROME`) and `DATABASE_URL` pointing at a
//! server where the user may create databases; the test uses a throwaway one.
//! `LARDER_BIN` overrides the binary path. With `LARDER_E2E_SCREENSHOTS=<dir>`
//! the test saves screenshots of each page there, for checking the look.
#![cfg(feature = "e2e")]

use std::net::TcpListener;
use std::net::TcpStream;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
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
use tokio::process::Command;
use tokio::sync::mpsc;

/// How long to wait for the server to listen and for the page to hydrate.
const TIMEOUT: Duration = Duration::from_secs(15);

#[tokio::test]
async fn log_in_see_home_and_log_out() {
    let work_dir = std::env::temp_dir().join(format!("larder-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&work_dir).unwrap();
    let database = ThrowawayDatabase::create().await;
    create_user(&work_dir, &database.url, "alice", "Alice", "correct horse").await;
    let (_server, url) = start_server(&work_dir, &database.url).await;

    let (mut browser, mut handler) = Browser::launch(
        BrowserConfig::builder()
            .chrome_executable(chrome_executable())
            .user_data_dir(work_dir.join("chromium-profile"))
            .build()
            .unwrap(),
    )
    .await
    .unwrap();
    let handler_task = tokio::spawn(async move { while handler.next().await.is_some() {} });

    let page = browser.new_page("about:blank").await.unwrap();
    let mut problems = collect_problems(&page).await;

    // Signed out: the home page sends us to the login page.
    page.goto(url.as_str()).await.unwrap();
    wait_until(&page, "location.pathname === '/login'").await;
    wait_until(&page, "document.body.hasAttribute('data-hydrated')").await;
    screenshot(&page, "login").await;

    // A wrong password shows an error and stays on the page. The failed server
    // function answers 500, which the browser logs; that one is expected.
    fill_login(&page, "alice", "wrong horse").await;
    wait_until(&page, "document.querySelector('.form-error') !== null").await;
    let error = page.find_element(".form-error").await.unwrap();
    assert_eq!(
        error.inner_text().await.unwrap().as_deref(),
        Some("Wrong username or password.")
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    let unexpected: Vec<String> = drain(&mut problems)
        .into_iter()
        .filter(|problem| !(problem.contains("500") && problem.contains("/api/login")))
        .collect();
    assert!(
        unexpected.is_empty(),
        "browser reported problems: {unexpected:#?}"
    );

    // The right password lands on the home page with the user's name shown.
    fill_login(&page, "alice", "correct horse").await;
    wait_until(&page, "location.pathname === '/'").await;
    wait_until(
        &page,
        "document.querySelector('.user-name')?.innerText === 'Alice'",
    )
    .await;
    wait_until(&page, "document.body.hasAttribute('data-hydrated')").await;

    // Settings, through the user menu: change the password.
    open_user_menu(&page).await;
    screenshot(&page, "home-menu").await;
    click(&page, ".user-menu a[href='/settings']").await;
    wait_until(&page, "location.pathname === '/settings'").await;
    wait_until(&page, "!document.querySelector('.user-menu').open").await;
    for (name, text) in [
        ("current_password", "correct horse"),
        ("new_password", "battery staple"),
        ("repeat_password", "battery staple"),
    ] {
        type_into(&page, &format!("input[name={name}]"), text).await;
    }
    click(&page, ".narrow-form button[type=submit]").await;
    wait_until(&page, "document.querySelector('.form-success') !== null").await;
    screenshot(&page, "settings").await;

    // Logging out ends the session: the home page is closed again.
    log_out(&page).await;
    page.goto(url.as_str()).await.unwrap();
    wait_until(&page, "location.pathname === '/login'").await;

    // Only the new password works now.
    wait_until(&page, "document.body.hasAttribute('data-hydrated')").await;
    fill_login(&page, "alice", "battery staple").await;
    wait_until(&page, "location.pathname === '/'").await;
    log_out(&page).await;

    // Late console messages (e.g. a failed request) arrive asynchronously.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let seen = drain(&mut problems);
    assert!(seen.is_empty(), "browser reported problems: {seen:#?}");

    browser.close().await.unwrap();
    // Chromium writes to its profile until it exits; wait before removing it.
    browser.wait().await.unwrap();
    handler_task.abort();
    std::fs::remove_dir_all(&work_dir).expect("the test's work directory can be removed");
    database.drop().await;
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
    click(page, ".user-menu summary").await;
    wait_until(page, "document.querySelector('.user-menu').open").await;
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
    page.find_element(selector)
        .await
        .unwrap_or_else(|error| panic!("{selector} not found: {error}"))
        .click()
        .await
        .unwrap_or_else(|error| panic!("{selector} cannot be clicked: {error}"));
}

/// Focuses the field `selector` finds and types `text`.
async fn type_into(page: &Page, selector: &str, text: &str) {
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

/// Runs `larder admin create-user`, giving the password on standard input.
async fn create_user(
    work_dir: &Path,
    database_url: &str,
    username: &str,
    display_name: &str,
    password: &str,
) {
    use tokio::io::AsyncWriteExt;

    let mut child = Command::new(larder_binary())
        .args([
            "admin",
            "create-user",
            username,
            "--display-name",
            display_name,
        ])
        .env("LARDER_DATABASE_URL", database_url)
        .current_dir(work_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .expect("the larder binary must start");
    let mut stdin = child.stdin.take().expect("stdin is piped");
    stdin
        .write_all(format!("{password}\n").as_bytes())
        .await
        .expect("the password can be written");
    drop(stdin);
    let status = child.wait().await.expect("create-user must finish");
    assert!(
        status.success(),
        "larder admin create-user failed: {status}"
    );
}

/// A database created for one test run and dropped at its end.
struct ThrowawayDatabase {
    admin_url: String,
    name: String,
    url: String,
}

impl ThrowawayDatabase {
    async fn create() -> Self {
        let admin_url = std::env::var("DATABASE_URL")
            .expect("DATABASE_URL must point at PostgreSQL (scripts/dev-db.sh url)");
        let name = format!("larder_e2e_{}", std::process::id());
        let mut connection = PgConnection::connect(&admin_url)
            .await
            .expect("DATABASE_URL must be reachable");
        // The name is built from the process id above, never from input. One
        // statement per call: PostgreSQL runs a multi-statement string as one
        // transaction, and DROP/CREATE DATABASE refuse to run inside one.
        for statement in [
            format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"),
            format!("CREATE DATABASE {name}"),
        ] {
            sqlx::raw_sql(AssertSqlSafe(statement))
                .execute(&mut connection)
                .await
                .expect("the DATABASE_URL user must be allowed to create databases");
        }
        let url = with_database(&admin_url, &name);
        Self {
            admin_url,
            name,
            url,
        }
    }

    async fn drop(self) {
        let mut connection = PgConnection::connect(&self.admin_url)
            .await
            .expect("DATABASE_URL must still be reachable");
        sqlx::raw_sql(AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            self.name
        )))
        .execute(&mut connection)
        .await
        .expect("the throwaway database must be removable");
    }
}

/// `url` with its database name replaced by `name`.
fn with_database(url: &str, name: &str) -> String {
    let (base, query) = url
        .split_once('?')
        .map_or((url, None), |(base, query)| (base, Some(query)));
    let (server, _) = base
        .rsplit_once('/')
        .filter(|(server, _)| server.ends_with(|c: char| c != '/'))
        .expect("DATABASE_URL must name a database: postgres://user:pw@host:port/db");
    match query {
        Some(query) => format!("{server}/{name}?{query}"),
        None => format!("{server}/{name}"),
    }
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

/// `LARDER_BIN`, or the release build in `target/`.
fn larder_binary() -> PathBuf {
    let binary = std::env::var_os("LARDER_BIN").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/release/larder"),
        PathBuf::from,
    );
    assert!(
        binary.exists(),
        "{} is missing: run `cargo leptos build --release --precompress` first",
        binary.display()
    );
    binary
}

/// Starts the release binary against `database_url` on a free port with `work_dir` as its working
/// directory, and waits until it accepts connections. The server is killed when
/// the returned `Child` is dropped.
async fn start_server(work_dir: &Path, database_url: &str) -> (Child, String) {
    let binary = larder_binary();
    let port = TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("the OS must hand out a free port")
        .port();
    let address = format!("127.0.0.1:{port}");
    let child = Command::new(&binary)
        .arg("serve")
        .env("LARDER_LISTEN", &address)
        .env("LARDER_DATABASE_URL", database_url)
        .current_dir(work_dir)
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("the larder binary must start");

    let start = Instant::now();
    while TcpStream::connect(&address).is_err() {
        assert!(
            start.elapsed() < TIMEOUT,
            "server did not listen on {address} within {TIMEOUT:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    (child, format!("http://{address}/"))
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
        let value = page
            .evaluate(expression)
            .await
            .expect("the expression must evaluate")
            .into_value::<bool>()
            .expect("the expression must return a boolean");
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
