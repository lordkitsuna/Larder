//! Whether folders show as a table or a grid (D-030). The choice is kept in
//! the `larder_view` cookie, which the server reads to render the same view
//! the browser then hydrates.

const COOKIE: &str = "larder_view";

/// Whether the grid was chosen: on the server from the request's cookies,
/// in the browser from `document.cookie`.
pub fn grid_chosen() -> bool {
    cookies().is_some_and(|cookies| {
        cookies
            .split(';')
            .filter_map(|pair| pair.trim().split_once('='))
            .any(|(name, value)| name == COOKIE && value == "grid")
    })
}

#[cfg(feature = "ssr")]
fn cookies() -> Option<String> {
    let parts = leptos::prelude::use_context::<http::request::Parts>()?;
    let values: Vec<&str> = parts
        .headers
        .get_all(http::header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect();
    Some(values.join("; "))
}

#[cfg(not(feature = "ssr"))]
fn cookies() -> Option<String> {
    use wasm_bindgen::JsCast;
    web_sys::window()?
        .document()?
        .dyn_into::<web_sys::HtmlDocument>()
        .ok()?
        .cookie()
        .ok()
}

/// Remembers the choice for a year (browser only).
pub fn remember(grid: bool) {
    #[cfg(not(feature = "ssr"))]
    {
        use wasm_bindgen::JsCast;
        let value = if grid { "grid" } else { "list" };
        if let Some(document) = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.dyn_into::<web_sys::HtmlDocument>().ok())
        {
            let _ = document.set_cookie(&format!(
                "{COOKIE}={value}; path=/; max-age=31536000; samesite=lax"
            ));
        }
    }
    #[cfg(feature = "ssr")]
    let _ = grid;
}
