//! The `hydrate` export called by the script that `HydrationScripts` puts in the
//! page head.

use larder_app::App;
use wasm_bindgen::prelude::wasm_bindgen;

/// Attaches the Leptos runtime to the server-rendered `<body>`.
#[wasm_bindgen]
pub fn hydrate() {
    console_error_panic_hook::set_once();
    leptos::mount::hydrate_body(App);
}
