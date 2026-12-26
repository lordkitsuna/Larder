//! The session cookie's name and attributes.

use std::time::Duration;

use http::HeaderMap;
use http::HeaderValue;
use http::header;

use crate::session_token::SessionToken;

/// How the site is reached, which decides the cookie's `Secure` attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CookieScheme {
    /// Plain HTTP (development, or TLS ended in front without a public URL).
    #[default]
    Http,
    /// HTTPS: cookies are only sent over encrypted connections.
    Https,
}

impl CookieScheme {
    pub(crate) fn attribute(self) -> &'static str {
        match self {
            Self::Http => "",
            Self::Https => "; Secure",
        }
    }
}

/// Name of the session cookie.
pub const SESSION_COOKIE: &str = "larder_session";

/// `Set-Cookie` value that stores `token` for `max_age`. HttpOnly (scripts
/// can't read it), SameSite=Lax (not sent on cross-site POSTs), Secure over
/// HTTPS.
///
/// # Panics
/// Never: the value is hex digits and fixed attributes.
pub fn session_cookie(
    token: &SessionToken,
    max_age: Duration,
    scheme: CookieScheme,
) -> HeaderValue {
    let secure = scheme.attribute();
    let value = format!(
        "{SESSION_COOKIE}={}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax{secure}",
        token.to_cookie_value(),
        max_age.as_secs()
    );
    HeaderValue::from_str(&value).expect("hex digits and fixed attributes form a valid header")
}

/// `Set-Cookie` value that deletes the session cookie.
///
/// # Panics
/// Never: the value is fixed text.
pub fn clear_session_cookie(scheme: CookieScheme) -> HeaderValue {
    let secure = scheme.attribute();
    HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax{secure}"
    ))
    .expect("fixed attributes form a valid header")
}

/// The session token from the request's `Cookie` headers, if one is present
/// and well-formed.
pub fn session_token_from_headers(headers: &HeaderMap) -> Option<SessionToken> {
    token_from_headers(headers, SESSION_COOKIE)
}

/// Name of the cookie holding a sign-in that waits for its second step
/// (D-063).
pub const LOGIN_CHALLENGE_COOKIE: &str = "larder_login";

/// `Set-Cookie` value for a sign-in challenge: like the session cookie, but
/// `SameSite=Strict` and short-lived.
///
/// # Panics
/// Never: the value is hex digits and fixed attributes.
pub fn login_challenge_cookie(
    token: &SessionToken,
    max_age: Duration,
    scheme: CookieScheme,
) -> HeaderValue {
    let secure = scheme.attribute();
    let value = format!(
        "{LOGIN_CHALLENGE_COOKIE}={}; Path=/; Max-Age={}; HttpOnly; SameSite=Strict{secure}",
        token.to_cookie_value(),
        max_age.as_secs()
    );
    HeaderValue::from_str(&value).expect("hex digits and fixed attributes form a valid header")
}

/// `Set-Cookie` value that deletes the sign-in challenge cookie.
///
/// # Panics
/// Never: the value is fixed text.
pub fn clear_login_challenge_cookie(scheme: CookieScheme) -> HeaderValue {
    let secure = scheme.attribute();
    HeaderValue::from_str(&format!(
        "{LOGIN_CHALLENGE_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict{secure}"
    ))
    .expect("fixed attributes form a valid header")
}

/// The sign-in challenge token from the request's cookies, if present and
/// well-formed.
pub fn login_challenge_from_headers(headers: &HeaderMap) -> Option<SessionToken> {
    token_from_headers(headers, LOGIN_CHALLENGE_COOKIE)
}

/// The token in cookie `cookie`, if present and well-formed.
fn token_from_headers(headers: &HeaderMap, cookie: &str) -> Option<SessionToken> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == cookie)
        .and_then(|(_, value)| SessionToken::from_cookie_value(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_attributes() {
        let token = SessionToken::generate();
        let cookie = session_cookie(&token, Duration::from_secs(60), CookieScheme::Https);
        let cookie = cookie.to_str().unwrap();
        assert!(cookie.starts_with("larder_session="), "{cookie}");
        for attribute in ["Path=/", "Max-Age=60", "HttpOnly", "SameSite=Lax", "Secure"] {
            assert!(
                cookie.contains(attribute),
                "{attribute} missing in {cookie}"
            );
        }
        let plain = session_cookie(&token, Duration::from_secs(60), CookieScheme::Http);
        assert!(
            !plain.to_str().unwrap().contains("Secure"),
            "Secure only over HTTPS"
        );
    }

    #[test]
    fn token_is_found_among_other_cookies() {
        let token = SessionToken::generate();
        let mut headers = HeaderMap::new();
        headers.append(header::COOKIE, HeaderValue::from_static("theme=dark"));
        headers.append(
            header::COOKIE,
            HeaderValue::from_str(&format!(
                "a=1; larder_session={}; b=2",
                token.to_cookie_value()
            ))
            .unwrap(),
        );
        assert_eq!(session_token_from_headers(&headers), Some(token));
    }

    #[test]
    fn missing_or_bad_cookie_gives_none() {
        let mut headers = HeaderMap::new();
        assert_eq!(
            session_token_from_headers(&headers),
            None,
            "no cookie header"
        );
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("larder_session=nonsense"),
        );
        assert_eq!(
            session_token_from_headers(&headers),
            None,
            "malformed token"
        );
    }
}
