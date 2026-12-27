//! Resolves the session cookie on every request and keeps signed-out visitors
//! on the login page.

use axum::extract::Request;
use axum::extract::State;
use axum::http::Method;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::IntoResponse;
use axum::response::Redirect;
use axum::response::Response;
use std::net::SocketAddr;

use axum::extract::ConnectInfo;
use axum::http::HeaderValue;
use axum::http::header;
use larder_service::ClientAddress;
use larder_service::CookieScheme;
use larder_service::CurrentUser;
use larder_service::SESSION_COOKIE;
use larder_service::SESSION_LIFETIME;
use larder_service::SessionToken;

use crate::app_state::AppState;

/// Where signed-out visitors are sent.
pub const LOGIN_PATH: &str = "/login";

/// Pages and files anyone may fetch. Server functions (`/api/...`) check the
/// user themselves; everything else needs a session.
fn is_public(path: &str) -> bool {
    matches!(
        path,
        LOGIN_PATH | "/healthz" | "/favicon.svg" | "/upload-worker.js"
    ) || path.starts_with("/pkg/")
        || path.starts_with("/api/")
        // Share links: their pages check the link (D-035, D-037).
        || path.starts_with("/d/")
        || path.starts_with("/u/")
}

/// Puts a [`CurrentUser`] into the request's extensions. Signed-out `GET`s of
/// private pages are redirected to the login page, and signed-in visits to the
/// login page go home.
pub async fn resolve_session(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let token = larder_service::session_token_from_headers(request.headers());
    let user = match &token {
        Some(token) => match larder_service::session_user(&state.services.database, token).await {
            Ok(user) => user,
            Err(error) => {
                tracing::error!("session lookup failed: {error}");
                return (StatusCode::SERVICE_UNAVAILABLE, "database unavailable").into_response();
            }
        },
        None => None,
    };
    let is_page_view = matches!(*request.method(), Method::GET | Method::HEAD);
    let path = request.uri().path();
    if is_page_view && user.is_none() && !is_public(path) {
        return Redirect::to(LOGIN_PATH).into_response();
    }
    if is_page_view && user.is_some() && path == LOGIN_PATH {
        return Redirect::to("/").into_response();
    }
    if let Some(address) = client_address(&request, state.trust_proxy) {
        request.extensions_mut().insert(address);
    }
    let refresh = token.filter(|_| is_page_view && user.is_some());
    request.extensions_mut().insert(CurrentUser(user));
    let mut response = next.run(request).await;
    if let Some(token) = refresh {
        refresh_session_cookie(&mut response, &token, state.services.cookie_scheme);
    }
    response
}

/// Sends the session cookie again with a full lifetime on a page, so the
/// browser keeps it as long as the server keeps the session: the server's
/// expiry slides with use (D-014), the cookie's `Max-Age` would not. A
/// response that sets the session cookie itself is left alone. A page that
/// says nothing about caching is marked `private`, so no shared cache keeps
/// it, or the cookie, for another visitor.
fn refresh_session_cookie(response: &mut Response, token: &SessionToken, scheme: CookieScheme) {
    let is_page = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/html"));
    let sets_session = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| value.starts_with(&format!("{SESSION_COOKIE}=")));
    if is_page && !sets_session {
        response.headers_mut().append(
            header::SET_COOKIE,
            larder_service::session_cookie(token, SESSION_LIFETIME, scheme),
        );
        if !response.headers().contains_key(header::CACHE_CONTROL) {
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-cache"),
            );
        }
    }
}

/// Where the request came from (D-038): the last `X-Forwarded-For` entry
/// (the one our proxy added) when told to trust the proxy, else the peer.
fn client_address(request: &Request, trust_proxy: bool) -> Option<ClientAddress> {
    if trust_proxy {
        return request
            .headers()
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .last()
            .and_then(|last| last.trim().parse().ok())
            .map(ClientAddress);
    }
    request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(peer)| ClientAddress(peer.ip()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_client_address_comes_from_the_peer_or_a_trusted_proxy() {
        let request = || {
            let mut request = Request::builder()
                .header("x-forwarded-for", "203.0.113.7, 198.51.100.2")
                .body(axum::body::Body::empty())
                .expect("a valid request");
            request
                .extensions_mut()
                .insert(ConnectInfo(SocketAddr::from(([192, 0, 2, 1], 4000))));
            request
        };
        let address = |text: &str| Some(ClientAddress(text.parse().expect("valid")));
        assert_eq!(client_address(&request(), false), address("192.0.2.1"));
        // The proxy appends the address it saw; earlier ones are the
        // client's own claims.
        assert_eq!(client_address(&request(), true), address("198.51.100.2"));
    }

    #[test]
    fn public_paths() {
        for path in [
            "/login",
            "/healthz",
            "/favicon.svg",
            "/pkg/larder.wasm",
            "/api/login",
            "/d/0123456789abcdef0123456789abcdef",
            "/u/0123456789abcdef0123456789abcdef",
        ] {
            assert!(is_public(path), "{path} must be public");
        }
        for path in ["/", "/libraries", "/login/x", "/healthz/x", "/pkgs", "/d"] {
            assert!(!is_public(path), "{path} must need a session");
        }
    }
}
