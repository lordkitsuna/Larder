//! The HTTP router: Leptos pages first, embedded assets as the fallback.

use axum::Router;
use larder_app::App;
use larder_app::shell;
use leptos::config::LeptosOptions;
use leptos_axum::generate_route_list;

use crate::assets;
use crate::assets::OUTPUT_NAME;
use crate::config::Config;

/// Builds the application router for `config`.
pub fn router(config: &Config) -> Router {
    use leptos_axum::LeptosRoutes;

    let options = LeptosOptions::builder()
        .output_name(OUTPUT_NAME)
        .site_addr(config.listen)
        .build();
    let routes = generate_route_list(App);

    Router::new()
        .leptos_routes(&options, routes, {
            let options = options.clone();
            move || shell(options.clone())
        })
        .fallback(assets::serve_asset)
        .with_state(options)
}
