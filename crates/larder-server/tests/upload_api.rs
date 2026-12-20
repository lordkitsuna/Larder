//! The upload API over HTTP against a real database. Run with `--features
//! db-tests` and `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use axum::Router;
use axum::body::Body;
use axum::body::to_bytes;
use axum::http::Method;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use larder_chunk::ChunkId;
use larder_core::Role;
use larder_db::Database;
use larder_server::Config;
use larder_service::ChunkWriter;
use larder_service::CookieScheme;
use larder_service::Services;
use larder_store::ChunkStore;
use larder_store::StoreOptions;
use sqlx::PgPool;
use tower::ServiceExt;

/// The app with user alice and her library "Files"; returns the router, a
/// session cookie, the library id and the temp store (keep it alive).
async fn setup(pool: PgPool) -> (Router, String, String, tempfile::TempDir) {
    let database = Database::from_pool(pool);
    let username = "alice".parse().expect("valid username");
    larder_service::create_user(&database, &username, "", "correct horse", Role::Member)
        .await
        .expect("the user can be created");
    let (token, alice) = larder_service::log_in(&database, "alice", "correct horse")
        .await
        .expect("alice can log in");
    let library = larder_service::create_library(&database, &alice, "Files")
        .await
        .expect("the library can be created");
    let dir = tempfile::tempdir().expect("a temp dir can be created");
    let store = ChunkStore::open(dir.path(), StoreOptions::default()).expect("the store opens");
    let services = Services {
        database,
        cookie_scheme: CookieScheme::Http,
        chunks: ChunkWriter::start(store),
    };
    let cookie = format!("larder_session={}", token.to_cookie_value());
    (
        larder_server::router(&Config::default(), services),
        cookie,
        library.id.to_string(),
        dir,
    )
}

/// Sends a same-origin request; returns the status and the body as text.
async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    cookie: &str,
    content_type: &str,
    body: Vec<u8>,
) -> (StatusCode, String) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body))
        .expect("the request is valid");
    let response = app
        .clone()
        .oneshot(request)
        .await
        .expect("the router is infallible");
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the body can be read");
    (status, String::from_utf8_lossy(&body).into_owned())
}

fn bytes(seed: &str, length: usize) -> Vec<u8> {
    let mut data = vec![0; length];
    blake3::Hasher::new()
        .update(seed.as_bytes())
        .finalize_xof()
        .fill(&mut data);
    data
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn chunks_are_negotiated_uploaded_and_committed(pool: PgPool) {
    let (app, cookie, library, _store) = setup(pool).await;
    let data = bytes("file", 300_000);
    let id = ChunkId::for_data(&data).to_string();
    let json = "application/json";
    let base = format!("/api/v1/libraries/{library}");

    let (status, body) = send(
        &app,
        Method::POST,
        &format!("{base}/chunks/needed"),
        &cookie,
        json,
        format!(r#"{{"chunks":["{id}","{id}"]}}"#).into_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, format!(r#"{{"needed":["{id}"]}}"#));

    let chunk_url = format!("{base}/chunks/{id}");
    let octets = "application/octet-stream";
    let (status, body) = send(
        &app,
        Method::PUT,
        &chunk_url,
        &cookie,
        octets,
        bytes("other", 300_000),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "wrong bytes for the id: {body}"
    );
    let (status, _) = send(
        &app,
        Method::PUT,
        &chunk_url,
        &cookie,
        octets,
        vec![0; 16 * 1024 * 1024 + 1],
    )
    .await;
    assert_eq!(
        status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "larger than any chunk"
    );
    let (status, _) = send(
        &app,
        Method::PUT,
        &format!("{base}/chunks/NOT-HEX"),
        &cookie,
        octets,
        data.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "malformed id");

    let commit = format!(r#"{{"path":"/report.pdf","chunks":["{id}"]}}"#).into_bytes();
    let (status, body) = send(
        &app,
        Method::POST,
        &format!("{base}/files"),
        &cookie,
        json,
        commit.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "not uploaded yet: {body}");

    let (status, body) = send(&app, Method::PUT, &chunk_url, &cookie, octets, data.clone()).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (_, body) = send(
        &app,
        Method::POST,
        &format!("{base}/chunks/needed"),
        &cookie,
        json,
        format!(r#"{{"chunks":["{id}"]}}"#).into_bytes(),
    )
    .await;
    assert_eq!(
        body, r#"{"needed":[]}"#,
        "uploaded chunks are not needed again"
    );

    let (status, body) = send(
        &app,
        Method::POST,
        &format!("{base}/files"),
        &cookie,
        json,
        commit.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, r#"{"size":300000,"replaced":false}"#);
    let (_, body) = send(
        &app,
        Method::POST,
        &format!("{base}/files"),
        &cookie,
        json,
        commit,
    )
    .await;
    assert_eq!(
        body, r#"{"size":300000,"replaced":true}"#,
        "the same path again is a new version"
    );

    let (status, html) = send(
        &app,
        Method::GET,
        &format!("/library/{library}"),
        &cookie,
        "text/plain",
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("report.pdf"), "the file is listed: {html}");
    assert!(html.contains("293.0 KiB"), "with its size: {html}");

    let folders = format!("{base}/folders");
    for _ in 0..2 {
        let (status, body) = send(
            &app,
            Method::POST,
            &folders,
            &cookie,
            json,
            br#"{"path":"/Photos/2026/May"}"#.to_vec(),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::NO_CONTENT,
            "missing folders are created, existing ones kept: {body}"
        );
    }
    let (status, html) = send(
        &app,
        Method::GET,
        &format!("/library/{library}?p=/Photos/2026"),
        &cookie,
        "text/plain",
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(">May<"), "the nested folder exists: {html}");
    let (status, body) = send(
        &app,
        Method::POST,
        &folders,
        &cookie,
        json,
        br#"{"path":"/report.pdf/inside"}"#.to_vec(),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a file is in the way: {body}"
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn whole_files_can_be_streamed(pool: PgPool) {
    let (app, cookie, library, _store) = setup(pool).await;
    let data = bytes("stream", 9 * 1024 * 1024);
    let url = format!("/api/v1/libraries/{library}/upload?path=/big%20one.bin");
    let (status, body) = send(
        &app,
        Method::PUT,
        &url,
        &cookie,
        "application/octet-stream",
        data,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, r#"{"size":9437184,"replaced":false}"#);

    let (status, body) = send(
        &app,
        Method::PUT,
        &format!("/api/v1/libraries/{library}/upload?path=/"),
        &cookie,
        "application/octet-stream",
        vec![1, 2, 3],
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "the root is a folder: {body}");
    let (status, _) = send(
        &app,
        Method::PUT,
        "/api/v1/libraries/00000000-0000-0000-0000-000000000000/upload?path=/x",
        &cookie,
        "application/octet-stream",
        vec![1],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "unknown library");
}
