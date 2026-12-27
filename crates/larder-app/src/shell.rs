//! The HTML document around the app, rendered on the server only.

#[cfg(feature = "ssr")]
use http::HeaderValue;
#[cfg(feature = "ssr")]
use http::header::CONTENT_SECURITY_POLICY;
use leptos::prelude::*;
#[cfg(feature = "ssr")]
use leptos_axum::ResponseOptions;
use leptos_meta::MetaTags;

use crate::app::App;

/// The pages' Content-Security-Policy (D-053, D-070): framed only by
/// Larder itself (its PDF preview), no plugins, no `<base>`, forms only to
/// Larder; scripts only from Larder (its bundle and the upload worker; user
/// files are never served as scripts) or inline with this response's
/// `nonce`, and WebAssembly compiled. Without a nonce no inline script
/// runs.
#[cfg(feature = "ssr")]
pub fn page_policy(nonce: Option<&str>) -> String {
    let inline = nonce
        .map(|nonce| format!(" 'nonce-{nonce}'"))
        .unwrap_or_default();
    format!(
        "script-src 'self'{inline} 'wasm-unsafe-eval'; frame-ancestors 'self'; \
         object-src 'none'; base-uri 'self'; form-action 'self'"
    )
}

/// Full HTML page: head with hydration scripts and collected meta tags, body
/// with the app. On the server it also sets the page's policy, with the
/// nonce Leptos puts on its inline scripts.
pub fn shell(options: LeptosOptions) -> impl IntoView {
    #[cfg(feature = "ssr")]
    if let Some(response) = use_context::<ResponseOptions>() {
        let nonce = leptos::nonce::use_nonce();
        match HeaderValue::try_from(page_policy(nonce.as_deref())) {
            Ok(policy) => response.insert_header(CONTENT_SECURITY_POLICY, policy),
            // The middleware then adds the policy without a nonce: no
            // inline script runs, so the page fails closed.
            Err(error) => leptos::logging::error!("the page policy is not a header: {error}"),
        }
    }
    view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8"/>
                <meta name="viewport" content="width=device-width, initial-scale=1"/>
                <link rel="icon" type="image/svg+xml" href="/favicon.svg"/>
                <AutoReload options=options.clone()/>
                <HydrationScripts options/>
                <MetaTags/>
            </head>
            <body>
                <App/>
            </body>
        </html>
    }
}
