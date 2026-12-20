//! The random secret in a session cookie.

use std::fmt;

/// 32 random bytes, sent to the browser as 64 hex digits. Only its BLAKE3 hash
/// is stored, so a database leak doesn't hand out live sessions.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionToken([u8; 32]);

impl SessionToken {
    /// A fresh token from the operating system's random source.
    ///
    /// # Panics
    /// If the OS random source fails, which leaves no safe way to continue.
    pub fn generate() -> Self {
        let mut bytes = [0_u8; 32];
        getrandom::fill(&mut bytes).expect("the OS random number generator must work");
        Self(bytes)
    }

    /// Parses the cookie value; `None` unless it is exactly 64 lowercase hex digits.
    pub fn from_cookie_value(value: &str) -> Option<Self> {
        if value.len() != 64 {
            return None;
        }
        let mut bytes = [0_u8; 32];
        let (pairs, _) = value.as_bytes().as_chunks::<2>();
        for (byte, [high, low]) in bytes.iter_mut().zip(pairs) {
            *byte = hex_value(*high)? << 4 | hex_value(*low)?;
        }
        Some(Self(bytes))
    }

    /// The cookie value: 64 lowercase hex digits.
    pub fn to_cookie_value(&self) -> String {
        use std::fmt::Write;

        let mut value = String::with_capacity(64);
        for byte in self.0 {
            write!(value, "{byte:02x}").expect("writing to a String cannot fail");
        }
        value
    }

    /// What the database stores and looks sessions up by.
    pub fn hash(&self) -> [u8; 32] {
        *blake3::hash(&self.0).as_bytes()
    }
}

/// Never prints the secret.
impl fmt::Debug for SessionToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SessionToken(***)")
    }
}

fn hex_value(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_value_round_trips() {
        let token = SessionToken::generate();
        let value = token.to_cookie_value();
        assert_eq!(value.len(), 64, "64 hex digits");
        assert_eq!(SessionToken::from_cookie_value(&value), Some(token));
    }

    #[test]
    fn bad_cookie_values_are_rejected() {
        let good = SessionToken::generate().to_cookie_value();
        for bad in [
            String::new(),
            good[..63].to_owned(),
            good.to_uppercase(),
            format!("{}z", &good[..63]),
        ] {
            assert_eq!(
                SessionToken::from_cookie_value(&bad),
                None,
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn tokens_are_random_and_debug_hides_them() {
        let token = SessionToken::generate();
        assert_ne!(token, SessionToken::generate(), "two tokens must differ");
        assert_eq!(format!("{token:?}"), "SessionToken(***)");
    }
}
