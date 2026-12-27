//! Logging in and out over HTTP, against a real database. Run with
//! `--features db-tests` and `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use axum::Router;
use axum::body::Body;
use axum::body::to_bytes;
use axum::http::HeaderMap;
use axum::http::HeaderValue;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use larder_core::Role;
use larder_db::Database;
use larder_server::Config;
use larder_service::ChunkWriter;
use larder_service::CookieScheme;
use larder_service::Services;
use larder_service::Thumbnails;
use larder_store::ChunkStore;
use larder_store::StoreOptions;
use sqlx::PgPool;
use tower::ServiceExt;

async fn app(pool: PgPool) -> (Router, tempfile::TempDir) {
    let database = Database::from_pool(pool);
    let username: larder_core::Username = "alice".parse().expect("test username is valid");
    larder_service::create_user(&database, &username, "Alice", "correct horse", Role::Member)
        .await
        .expect("creating the test user works");
    let (chunks, store) = temp_chunks();
    let services = Services {
        database,
        cookie_scheme: CookieScheme::Http,
        chunks,
        thumbnails: Thumbnails::open(store.path()).expect("the thumbnail cache opens"),
        attempts: larder_service::Attempts::default(),
    };
    (larder_server::router(&Config::default(), services), store)
}

/// A chunk writer over a fresh temp folder; the folder is deleted when the
/// returned `TempDir` is dropped, so keep it alive while the writer is used.
fn temp_chunks() -> (ChunkWriter, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("a temp dir can be created");
    let store = ChunkStore::open(dir.path(), StoreOptions::default()).expect("the store opens");
    (ChunkWriter::start(store), dir)
}

async fn post_login(app: &Router, password: &str) -> (StatusCode, HeaderMap) {
    let response = app
        .clone()
        .oneshot(
            Request::post("/api/login")
                .header(header::HOST, "localhost")
                .header(header::ORIGIN, "http://localhost")
                // A plain HTML form (no JavaScript): answered with a real redirect.
                .header(header::ACCEPT, "text/html")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("username=alice&password={password}")))
                .expect("the login request is valid"),
        )
        .await
        .expect("the router is infallible");
    (response.status(), response.headers().clone())
}

async fn get_with_cookie(app: &Router, path: &str, cookie: &str) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(
            Request::get(path)
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .expect("the page request is valid"),
        )
        .await
        .expect("the router is infallible");
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("an in-memory body can be read");
    (status, String::from_utf8_lossy(&body).into_owned())
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn login_sets_a_cookie_that_opens_the_home_page(pool: PgPool) {
    let (app, _store) = app(pool).await;
    let (status, headers) = post_login(&app, "correct%20horse").await;
    assert!(
        status.is_redirection(),
        "a form login redirects, got {status}"
    );
    let set_cookie = headers
        .get(header::SET_COOKIE)
        .expect("login sets the session cookie");
    let set_cookie = set_cookie.to_str().unwrap();
    assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");
    let cookie = set_cookie.split(';').next().unwrap();

    let (status, html) = get_with_cookie(&app, "/", cookie).await;
    assert_eq!(status, StatusCode::OK, "body: {html}");
    assert!(html.contains("My Libraries"), "home page expected: {html}");
    assert!(
        html.contains("Alice"),
        "user's name expected in the top bar: {html}"
    );

    let (status, _) = get_with_cookie(&app, "/login", cookie).await;
    assert_eq!(
        status,
        StatusCode::SEE_OTHER,
        "signed-in users skip the login page"
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn page_views_renew_the_session_cookie(pool: PgPool) {
    let (app, _store) = app(pool).await;
    let (_, headers) = post_login(&app, "correct%20horse").await;
    let cookie = headers
        .get(header::SET_COOKIE)
        .expect("login sets the session cookie")
        .to_str()
        .expect("the cookie is text")
        .split(';')
        .next()
        .unwrap_or_default()
        .to_owned();

    let response = app
        .clone()
        .oneshot(
            Request::get("/")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .expect("the page request is valid"),
        )
        .await
        .expect("the router is infallible");
    assert_eq!(response.status(), StatusCode::OK, "the home page opens");
    // The server's expiry slides with use (D-014); without a fresh
    // `Max-Age` the browser would drop the cookie 30 days after login.
    let renewed: Vec<&str> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect();
    let max_age = format!("Max-Age={}", larder_service::SESSION_LIFETIME.as_secs());
    assert!(
        renewed
            .iter()
            .any(|value| value.starts_with(&format!("{cookie};")) && value.contains(&max_age)),
        "a page view sends the same session cookie with a full lifetime: {renewed:?}"
    );
    assert_eq!(
        response.headers().get(header::CACHE_CONTROL),
        Some(&HeaderValue::from_static("private, no-cache")),
        "no shared cache keeps a page that carries the session cookie"
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn wrong_password_sets_no_cookie(pool: PgPool) {
    let (app, _store) = app(pool).await;
    let (status, headers) = post_login(&app, "wrong").await;
    assert!(
        headers.get(header::SET_COOKIE).is_none(),
        "no cookie for a failed login ({status})"
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn guessing_a_password_is_cut_off(pool: PgPool) {
    let (app, _store) = app(pool).await;
    for _ in 0..larder_service::TARGET_FAILURES {
        let (_, headers) = post_login(&app, "guess").await;
        assert!(headers.get(header::SET_COOKIE).is_none(), "a wrong guess");
    }
    let (status, headers) = post_login(&app, "correct%20horse").await;
    assert!(
        headers.get(header::SET_COOKIE).is_none(),
        "even the right password waits after ten wrong ones ({status})"
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn forged_cookie_is_treated_as_signed_out(pool: PgPool) {
    let (app, _store) = app(pool).await;
    let forged = format!("larder_session={}", "ab".repeat(32));
    let (status, _) = get_with_cookie(&app, "/", &forged).await;
    assert_eq!(
        status,
        StatusCode::SEE_OTHER,
        "an unknown token must not open pages"
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn folder_pages_are_server_rendered_from_the_query_path(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let (app, _store) = app(pool).await;
    let alice = larder_service::log_in(&database, "alice", "correct horse")
        .await
        .expect("alice can log in")
        .into_session()
        .expect("no second step")
        .1;
    let library = larder_service::create_library(&database, &alice, "Photos")
        .await
        .expect("the library can be created");
    let folder: larder_core::EntryPath = "/a b?#%".parse().expect("the path is valid");
    larder_service::create_folder(&database, &alice, library.id, &folder)
        .await
        .expect("the folder can be created");

    let (_, headers) = post_login(&app, "correct%20horse").await;
    let set_cookie = headers
        .get(header::SET_COOKIE)
        .expect("login sets the session cookie");
    let cookie = set_cookie
        .to_str()
        .expect("the cookie is text")
        .split(';')
        .next()
        .unwrap_or_default();

    let (status, html) = get_with_cookie(&app, &format!("/library/{}", library.id), cookie).await;
    assert_eq!(status, StatusCode::OK, "body: {html}");
    assert!(html.contains("a b?#%"), "the folder is listed: {html}");
    assert!(
        html.contains("p=/a%20b%3F%23%25"),
        "its link escapes the name: {html}"
    );

    let (status, html) = get_with_cookie(
        &app,
        &format!("/library/{}?p=/a%20b%3F%23%25", library.id),
        cookie,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {html}");
    assert!(
        html.contains("This folder is empty."),
        "the folder itself is shown: {html}"
    );

    let (status, html) = get_with_cookie(&app, "/library/not-a-uuid", cookie).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "errors render inside the page: {html}"
    );
    assert!(html.contains("The library does not exist."), "{html}");
}
