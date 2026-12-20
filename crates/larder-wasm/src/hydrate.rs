//! The `hydrate` export called by the script that `HydrationScripts` puts in the
//! page head.

use larder_app::App;
use leptos::prelude::document;
use wasm_bindgen::prelude::wasm_bindgen;

/// Attaches the Leptos runtime to the server-rendered `<body>`, then marks the
/// body with `data-hydrated` so end-to-end tests (`crates/larder-e2e`) know when
/// the page has become interactive.
#[wasm_bindgen]
pub fn hydrate() {
    console_error_panic_hook::set_once();
    leptos::mount::hydrate_body(App);
    if let Some(body) = document().body() {
        // Only a test marker: failing to set it must not break the page.
        let _ = body.set_attribute("data-hydrated", "");
    }
}
