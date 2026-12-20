//! `GET /healthz`: is this instance able to serve requests?

use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;

use crate::app_state::AppState;

/// Longest a health check may take; load balancers expect a quick answer.
const TIMEOUT: Duration = Duration::from_secs(2);

/// `200 ok` when the database answers within [`TIMEOUT`], `503` otherwise.
pub async fn healthz(State(state): State<AppState>) -> (StatusCode, &'static str) {
    match tokio::time::timeout(TIMEOUT, state.services.database.ping()).await {
        Ok(Ok(())) => (StatusCode::OK, "ok"),
        Ok(Err(error)) => {
            tracing::warn!("health check failed: {error}");
            (StatusCode::SERVICE_UNAVAILABLE, "database unavailable")
        }
        Err(_) => {
            tracing::warn!("health check failed: database did not answer within {TIMEOUT:?}");
            (StatusCode::SERVICE_UNAVAILABLE, "database unavailable")
        }
    }
}
