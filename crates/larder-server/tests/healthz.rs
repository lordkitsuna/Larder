//! `/healthz` against a real database. Run with `--features db-tests` and
//! `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use axum::body::Body;
use axum::body::to_bytes;
use axum::http::Request;
use axum::http::StatusCode;
use larder_db::Database;
use larder_server::Config;
use sqlx::PgPool;
use tower::ServiceExt;

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn healthz_is_ok_with_a_database(pool: PgPool) {
    let response = larder_server::router(&Config::default(), Database::from_pool(pool))
        .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "database is reachable");
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(&body[..], b"ok", "unexpected body");
}
