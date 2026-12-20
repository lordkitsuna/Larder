//! Router behaviour without a browser: server-side rendering and asset lookup.

use axum::body::Body;
use axum::body::to_bytes;
use axum::http::Request;
use axum::http::StatusCode;
use larder_server::Config;

async fn get(path: &str) -> (StatusCode, String) {
    use tower::ServiceExt;

    let response = larder_server::router(&Config::default())
        .oneshot(
            Request::get(path)
                .body(Body::empty())
                .expect("a GET request with an empty body is valid"),
        )
        .await
        .expect("the router is infallible");
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("an in-memory body can be read");
    (status, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn home_page_is_server_rendered_with_hydration_scripts() {
    let (status, html) = get("/").await;
    assert_eq!(status, StatusCode::OK, "body: {html}");
    assert!(
        html.contains("My Libraries"),
        "page content missing: {html}"
    );
    assert!(
        html.contains("<title>Larder</title>"),
        "title missing: {html}"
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
