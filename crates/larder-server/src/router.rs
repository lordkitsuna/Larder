//! The HTTP router: Leptos pages and API routes first, embedded assets as the
//! fallback.

use axum::Router;
use axum::routing::get;
use larder_app::App;
use larder_app::shell;
use larder_db::Database;
use leptos::config::LeptosOptions;
use leptos_axum::generate_route_list;

use crate::app_state::AppState;
use crate::assets;
use crate::assets::OUTPUT_NAME;
use crate::config::Config;
use crate::health;

/// Builds the application router for `config`, using `database`.
pub fn router(config: &Config, database: Database) -> Router {
    use leptos_axum::LeptosRoutes;

    let leptos_options = LeptosOptions::builder()
        .output_name(OUTPUT_NAME)
        .site_addr(config.listen)
        .build();
    let routes = generate_route_list(App);
    let state = AppState {
        leptos_options,
        database,
    };

    Router::new()
        .route("/healthz", get(health::healthz))
        .leptos_routes(&state, routes, {
            let options = state.leptos_options.clone();
            move || shell(options.clone())
        })
        .fallback(assets::serve_asset)
        .with_state(state)
}
