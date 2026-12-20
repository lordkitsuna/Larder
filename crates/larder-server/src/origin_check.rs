//! Cross-site request forgery protection: state-changing requests must come
//! from Larder's own pages (D-014).

use axum::extract::Request;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header;
use axum::middleware::Next;
use axum::response::IntoResponse;
use axum::response::Response;

use crate::app_state::AppState;

/// Rejects non-safe requests whose `Origin` is neither the request's own host
/// nor `public_url`. Without `Origin`, a `Sec-Fetch-Site: cross-site` is
/// rejected too; clients that send neither (scripts, old browsers) pass, and the
/// SameSite=Lax session cookie still keeps browsers from sending it cross-site.
pub async fn check_origin(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    ) || is_same_origin(request.headers(), state.public_origin.as_deref())
    {
        next.run(request).await
    } else {
        tracing::warn!(
            "rejected cross-origin {} {} from {:?}",
            request.method(),
            request.uri().path(),
            request.headers().get(header::ORIGIN)
        );
        (StatusCode::FORBIDDEN, "cross-origin request rejected").into_response()
    }
}

fn is_same_origin(headers: &HeaderMap, public_origin: Option<&str>) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return headers
            .get("sec-fetch-site")
            .is_none_or(|site| site.as_bytes() != b"cross-site");
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    if public_origin == Some(origin) {
        return true;
    }
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok());
    let origin_host = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"));
    host.is_some() && origin_host == host
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, HeaderValue::from_static(value));
        }
        map
    }

    #[test]
    fn same_host_and_public_url_are_accepted() {
        let same = headers(&[
            ("host", "localhost:3000"),
            ("origin", "http://localhost:3000"),
        ]);
        assert!(is_same_origin(&same, None), "own host");
        let proxied = headers(&[
            ("host", "10.0.0.5:3000"),
            ("origin", "https://files.example.com"),
        ]);
        assert!(
            is_same_origin(&proxied, Some("https://files.example.com")),
            "public_url"
        );
    }

    #[test]
    fn foreign_origins_are_rejected() {
        let foreign = headers(&[
            ("host", "localhost:3000"),
            ("origin", "https://evil.example"),
        ]);
        assert!(!is_same_origin(&foreign, None), "other site");
        let null = headers(&[("host", "localhost:3000"), ("origin", "null")]);
        assert!(!is_same_origin(&null, None), "opaque origin");
        let cross = headers(&[("host", "localhost:3000"), ("sec-fetch-site", "cross-site")]);
        assert!(!is_same_origin(&cross, None), "cross-site fetch metadata");
    }

    #[test]
    fn requests_without_origin_information_pass() {
        assert!(
            is_same_origin(&headers(&[("host", "localhost:3000")]), None),
            "curl-like client"
        );
        let same_site = headers(&[("sec-fetch-site", "same-origin")]);
        assert!(
            is_same_origin(&same_site, None),
            "same-origin fetch metadata"
        );
    }
}
