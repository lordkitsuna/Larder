//! Headers every response gets unless its handler chose otherwise (D-053):
//! no framing by other sites, no MIME sniffing, no full URLs (which can hold
//! link tokens) sent to other sites, and a policy for the pages themselves.

use axum::extract::Request;
use axum::http::HeaderValue;
use axum::http::header;
use axum::middleware::Next;
use axum::response::Response;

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
    // Pages from the app set their own, with their nonce; any other page
    // gets it without one, so no inline script runs.
    if is_page && let header::Entry::Vacant(entry) = headers.entry(header::CONTENT_SECURITY_POLICY)
    {
        entry.insert(
            HeaderValue::try_from(larder_app::page_policy(None))
                .expect("the page policy is plain ASCII"),
        );
    }
    response
}
