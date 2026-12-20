//! State shared by every request handler.

use axum::extract::FromRef;
use larder_db::Database;
use leptos::config::LeptosOptions;

/// What handlers can reach through axum's `State` extractor.
#[derive(Debug, Clone)]
pub struct AppState {
    pub leptos_options: LeptosOptions,
    pub database: Database,
}

impl FromRef<AppState> for LeptosOptions {
    fn from_ref(state: &AppState) -> Self {
        state.leptos_options.clone()
    }
}
