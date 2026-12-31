//! The HTTP router: Leptos pages, server functions and API routes, embedded
//! assets as the fallback, behind the session and Origin checks.

use std::sync::Arc;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::extract::Request;
use axum::extract::State;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header;
use axum::middleware;
use axum::response::Response;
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

/// Largest request body a server function (or any route without its own
/// limit) reads: 2 MiB, well above the largest form the pages send.
pub const SERVER_FN_BODY_LIMIT: usize = 2 << 20;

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
        live: Arc::default(),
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
        .fallback(asset_or_not_found)
        // The upload routes in `api` set their own limits.
        .layer(DefaultBodyLimit::max(SERVER_FN_BODY_LIMIT))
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

/// Everything no route takes: an embedded asset, or, for a page a browser
/// asks for, the app's "Page not found" page with status 404 (D-057).
async fn asset_or_not_found(State(state): State<AppState>, request: Request) -> Response {
    let response = assets::serve_asset(request.uri().clone(), request.headers().clone()).await;
    let wants_page = request.method() == Method::GET
        && request
            .headers()
            .get(header::ACCEPT)
            .and_then(|accept| accept.to_str().ok())
            .is_some_and(|accept| accept.contains("text/html"));
    if response.status() != StatusCode::NOT_FOUND || !wants_page {
        return response;
    }
    let services = state.services.clone();
    let options = state.leptos_options.clone();
    let render = leptos_axum::render_app_to_stream_with_context(
        move || provide_context(services.clone()),
        move || shell(options.clone()),
    );
    let mut response = render(request).await;
    *response.status_mut() = StatusCode::NOT_FOUND;
    response
}
