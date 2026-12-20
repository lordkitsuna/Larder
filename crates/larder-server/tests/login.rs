//! Logging in and out over HTTP, against a real database. Run with
//! `--features db-tests` and `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use axum::Router;
use axum::body::Body;
use axum::body::to_bytes;
use axum::http::HeaderMap;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use larder_core::Role;
use larder_db::Database;
use larder_server::Config;
use larder_service::CookieScheme;
use larder_service::Services;
use sqlx::PgPool;
use tower::ServiceExt;

async fn app(pool: PgPool) -> Router {
    let database = Database::from_pool(pool);
    let username: larder_core::Username = "alice".parse().expect("test username is valid");
    larder_service::create_user(&database, &username, "Alice", "correct horse", Role::Member)
        .await
        .expect("creating the test user works");
    let services = Services {
        database,
        cookie_scheme: CookieScheme::Http,
    };
    larder_server::router(&Config::default(), services)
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
    let app = app(pool).await;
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
async fn wrong_password_sets_no_cookie(pool: PgPool) {
    let app = app(pool).await;
    let (status, headers) = post_login(&app, "wrong").await;
    assert!(
        headers.get(header::SET_COOKIE).is_none(),
        "no cookie for a failed login ({status})"
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn forged_cookie_is_treated_as_signed_out(pool: PgPool) {
    let app = app(pool).await;
    let forged = format!("larder_session={}", "ab".repeat(32));
    let (status, _) = get_with_cookie(&app, "/", &forged).await;
    assert_eq!(
        status,
        StatusCode::SEE_OTHER,
        "an unknown token must not open pages"
    );
}
