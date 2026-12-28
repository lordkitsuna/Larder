//! Router behaviour without a browser: server-side rendering and asset lookup.

use axum::body::Body;
use axum::body::to_bytes;
use axum::http::HeaderMap;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use larder_db::Database;
use larder_db::DatabaseUrl;
use larder_server::Config;
use larder_service::ChunkWriter;
use larder_service::CookieScheme;
use larder_service::Services;
use larder_service::Thumbnails;
use larder_store::ChunkStore;
use larder_store::StoreOptions;

/// Services whose database never connects: nothing listens on port 1, so any
/// query fails quickly. Requests without a session cookie never query it.
fn unreachable_services() -> (Services, tempfile::TempDir) {
    let database = Database::connect_lazy(&DatabaseUrl::new(
        "postgres://larder@127.0.0.1:1/larder".to_owned(),
    ))
    .expect("a syntactically valid URL makes a lazy pool");
    let (chunks, store) = temp_chunks();
    let services = Services {
        database,
        cookie_scheme: CookieScheme::Http,
        chunks,
        thumbnails: Thumbnails::open(store.path()).expect("the thumbnail cache opens"),
        attempts: larder_service::Attempts::default(),
    };
    (services, store)
}

/// A chunk writer over a fresh temp folder; the folder is deleted when the
/// returned `TempDir` is dropped, so keep it alive while the writer is used.
fn temp_chunks() -> (ChunkWriter, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("a temp dir can be created");
    let store = ChunkStore::open(dir.path(), StoreOptions::default()).expect("the store opens");
    (ChunkWriter::start(store), dir)
}

async fn send(request: Request<Body>) -> (StatusCode, HeaderMap, String) {
    use tower::ServiceExt;

    let (services, _store) = unreachable_services();
    let response = larder_server::router(&Config::default(), services)
        .oneshot(request)
        .await
        .expect("the router is infallible");
    let status = response.status();
    let headers = response.headers().clone();
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("an in-memory body can be read");
    (status, headers, String::from_utf8_lossy(&body).into_owned())
}

async fn get(path: &str) -> (StatusCode, String) {
    let request = Request::get(path)
        .body(Body::empty())
        .expect("a GET request with an empty body is valid");
    let (status, _, body) = send(request).await;
    (status, body)
}

#[tokio::test]
async fn login_page_is_server_rendered_with_hydration_scripts() {
    let (status, html) = get("/login").await;
    assert_eq!(status, StatusCode::OK, "body: {html}");
    assert!(
        html.contains("<title>Log in · Larder</title>"),
        "title missing: {html}"
    );
    assert!(
        html.contains(r#"name="username""#),
        "username field missing: {html}"
    );
    assert!(
        html.contains(r#"name="password""#),
        "password field missing: {html}"
    );
    assert!(
        html.contains("/pkg/larder.js"),
        "JS glue not referenced: {html}"
    );
    assert!(
        html.contains("/pkg/larder.wasm"),
        "WASM not referenced: {html}"
    );
    assert!(
        html.contains("/pkg/larder.css"),
        "stylesheet not referenced: {html}"
    );
}

#[tokio::test]
async fn signed_out_visitors_are_sent_to_login() {
    let request = Request::get("/").body(Body::empty()).unwrap();
    let (status, headers, _) = send(request).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "pages need a session");
    assert_eq!(headers.get(header::LOCATION).unwrap(), "/login");
}

#[tokio::test]
async fn cross_origin_post_is_rejected() {
    let request = Request::post("/api/login")
        .header(header::HOST, "localhost:3000")
        .header(header::ORIGIN, "https://evil.example")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("username=a&password=b"))
        .unwrap();
    let (status, _, body) = send(request).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {body}");
}

#[tokio::test]
async fn server_function_bodies_are_limited() {
    let request = |body: Vec<u8>| {
        Request::post("/api/login")
            .header(header::HOST, "localhost:3000")
            .header(header::ORIGIN, "http://localhost:3000")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap()
    };
    let mut small = b"username=a&password=".to_vec();
    small.resize(1 << 20, b'b');
    let mut large = small.clone();
    large.resize(larder_server::SERVER_FN_BODY_LIMIT + 1, b'b');
    let (_, _, body) = send(request(small)).await;
    assert!(!body.contains("length limit"), "body: {body}");
    let (status, _, body) = send(request(large)).await;
    assert!(!status.is_success(), "status: {status}");
    assert!(body.contains("length limit"), "body: {body}");
}

#[tokio::test]
async fn unknown_asset_is_not_found() {
    let (status, _) = get("/pkg/does-not-exist.js").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "missing assets must 404");
}

#[tokio::test]
async fn path_traversal_is_not_found() {
    let (status, _) = get("/pkg/../../Cargo.toml").await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "'..' must never reach the disk"
    );
}

#[tokio::test]
async fn healthz_reports_unreachable_database() {
    let (status, body) = get("/healthz").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "body: {body}");
    assert_eq!(body, "database unavailable", "unexpected body");
}

#[tokio::test]
async fn api_calls_need_a_session() {
    let request =
        Request::put("/api/v1/libraries/00000000-0000-0000-0000-000000000000/upload?path=/x")
            .header(header::HOST, "localhost:3000")
            .header(header::ORIGIN, "http://localhost:3000")
            .body(Body::from("data"))
            .expect("the request is valid");
    let (status, _, body) = send(request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    assert_eq!(body, r#"{"error":"not logged in"}"#);
}

/// The nonce a page policy allows inline scripts with.
fn nonce_in(policy: &str) -> String {
    policy
        .split_once("'nonce-")
        .and_then(|(_, rest)| rest.split_once('\''))
        .map(|(nonce, _)| nonce.to_owned())
        .unwrap_or_else(|| panic!("no nonce in the page policy: {policy}"))
}

#[tokio::test]
async fn responses_carry_security_headers() {
    let page = Request::get("/login")
        .body(Body::empty())
        .expect("the request is valid");
    let (status, headers, body) = send(page).await;
    assert_eq!(status, StatusCode::OK, "the login page opens");
    for (name, value) in [
        ("x-frame-options", "SAMEORIGIN"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "same-origin"),
    ] {
        assert_eq!(
            headers.get(name).map(|value| value.to_str().ok()),
            Some(Some(value)),
            "{name}"
        );
    }
    let policy = headers
        .get(header::CONTENT_SECURITY_POLICY)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    assert!(
        policy.contains("frame-ancestors 'self'"),
        "page policy: {policy}"
    );

    // Scripts: Larder's own, and inline ones only with this response's
    // nonce, which every inline script of the page carries (D-070).
    let nonce = nonce_in(policy);
    assert!(nonce.len() >= 16, "a nonce of 16 bytes or more: {nonce}");
    assert!(
        policy.contains(&format!(
            "script-src 'self' 'nonce-{nonce}' 'wasm-unsafe-eval'"
        )),
        "page policy: {policy}"
    );
    let scripts: Vec<&str> = body.split("<script").skip(1).collect();
    assert!(!scripts.is_empty(), "the page hydrates");
    for script in scripts {
        let tag = script.split_once('>').map_or(script, |(tag, _)| tag);
        assert!(tag.contains(&format!("nonce=\"{nonce}\"")), "<script{tag}>");
    }
    let (_, again, _) = send(
        Request::get("/login")
            .body(Body::empty())
            .expect("the request is valid"),
    )
    .await;
    assert_ne!(
        again.get(header::CONTENT_SECURITY_POLICY),
        headers.get(header::CONTENT_SECURITY_POLICY),
        "a new nonce for each page"
    );

    // Not a page: the same headers, but no page policy (a PDF shown inline
    // must not get one, D-029).
    let api = Request::put("/api/v1/libraries/00000000-0000-0000-0000-000000000000/upload?path=/x")
        .header(header::HOST, "localhost:3000")
        .header(header::ORIGIN, "http://localhost:3000")
        .body(Body::from("data"))
        .expect("the request is valid");
    let (_, headers, _) = send(api).await;
    assert!(
        headers.contains_key("x-frame-options"),
        "API answers can't be framed elsewhere"
    );
    assert!(
        !headers.contains_key(header::CONTENT_SECURITY_POLICY),
        "no page policy on API answers"
    );
}
