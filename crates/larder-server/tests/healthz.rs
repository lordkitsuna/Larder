//! `/healthz` against a real database. Run with `--features db-tests` and
//! `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use axum::body::Body;
use axum::body::to_bytes;
use axum::http::Request;
use axum::http::StatusCode;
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

/// A chunk writer over a fresh temp folder; the folder is deleted when the
/// returned `TempDir` is dropped, so keep it alive while the writer is used.
fn temp_chunks() -> (ChunkWriter, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("a temp dir can be created");
    let store = ChunkStore::open(dir.path(), StoreOptions::default()).expect("the store opens");
    (ChunkWriter::start(store), dir)
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn healthz_is_ok_with_a_database(pool: PgPool) {
    let (chunks, store) = temp_chunks();
    let services = Services {
        database: Database::from_pool(pool),
        cookie_scheme: CookieScheme::Http,
        chunks,
        thumbnails: Thumbnails::open(store.path()).expect("the thumbnail cache opens"),
        attempts: larder_service::Attempts::default(),
    };
    let response = larder_server::router(&Config::default(), services)
        .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "database is reachable");
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(&body[..], b"ok", "unexpected body");
}
