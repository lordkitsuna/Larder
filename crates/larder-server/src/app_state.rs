//! State shared by every request handler.

use std::sync::Arc;

use axum::extract::FromRef;
use larder_service::Services;
use leptos::config::LeptosOptions;

/// What handlers can reach through axum's `State` extractor.
#[derive(Debug, Clone)]
pub struct AppState {
    pub leptos_options: LeptosOptions,
    pub services: Services,
    /// `public_url`'s origin, accepted by the Origin check besides the request's
    /// own host.
    pub public_origin: Option<Arc<str>>,
    /// Whether to take the client's address from `X-Forwarded-For` (D-038).
    pub trust_proxy: bool,
    /// The live editing sessions (D-110).
    pub live: Arc<crate::live::LiveHub>,
}

impl FromRef<AppState> for LeptosOptions {
    fn from_ref(state: &AppState) -> Self {
        state.leptos_options.clone()
    }
}
