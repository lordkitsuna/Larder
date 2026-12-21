//! The HTTP router: Leptos pages, server functions and API routes, embedded
//! assets as the fallback, behind the session and Origin checks.

use std::sync::Arc;

use axum::Router;
use axum::middleware;
use axum::routing::get;
use larder_app::App;
use larder_app::shell;
use larder_service::Services;
use leptos::config::LeptosOptions;
use leptos::context::provide_context;
use leptos_axum::generate_route_list;

use crate::api;
use crate::app_state::AppState;
use crate::assets;
use crate::assets::OUTPUT_NAME;
use crate::config::Config;
use crate::health;
use crate::origin_check;
use crate::security_headers;
use crate::session;

/// Builds the application router for `config`, using `services`.
pub fn router(config: &Config, services: Services) -> Router {
    use leptos_axum::LeptosRoutes;

    let leptos_options = LeptosOptions::builder()
        .output_name(OUTPUT_NAME)
        .site_addr(config.listen)
        .build();
    let routes = generate_route_list(App);
    let state = AppState {
        leptos_options,
        services,
        public_origin: config.public_origin().map(Arc::from),
        trust_proxy: config.trust_proxy,
    };
    let context_services = state.services.clone();

    Router::new()
        .route("/healthz", get(health::healthz))
        .nest("/api/v1", api::routes())
        .leptos_routes_with_context(
            &state,
            routes,
            move || provide_context(context_services.clone()),
            {
                let options = state.leptos_options.clone();
                move || shell(options.clone())
            },
        )
        .fallback(assets::serve_asset)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            session::resolve_session,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            origin_check::check_origin,
        ))
        .layer(middleware::from_fn(security_headers::add_security_headers))
        .with_state(state)
}
