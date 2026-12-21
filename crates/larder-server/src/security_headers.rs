//! Headers every response gets unless its handler chose otherwise (D-053):
//! no framing by other sites, no MIME sniffing, no full URLs (which can hold
//! link tokens) sent to other sites, and a policy for the pages themselves.

use axum::extract::Request;
use axum::http::HeaderValue;
use axum::http::header;
use axum::middleware::Next;
use axum::response::Response;

/// The pages' policy: framed only by Larder itself (its PDF preview), no
/// plugins, no `<base>` and forms only to Larder. Scripts aren't limited:
/// hydration runs inline scripts.
const PAGE_POLICY: &str = "frame-ancestors 'self'; object-src 'none'; base-uri 'self'; \
                           form-action 'self'";

/// Adds the headers to the response of `request`.
pub async fn add_security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let is_page = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/html"));
    let headers = response.headers_mut();
    for (name, value) in [
        (header::X_FRAME_OPTIONS, "SAMEORIGIN"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "same-origin"),
    ] {
        headers
            .entry(name)
            .or_insert(HeaderValue::from_static(value));
    }
    if is_page {
        headers
            .entry(header::CONTENT_SECURITY_POLICY)
            .or_insert(HeaderValue::from_static(PAGE_POLICY));
    }
    response
}
