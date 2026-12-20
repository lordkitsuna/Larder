//! Login names.

use std::fmt;
use std::str::FromStr;

/// Longest allowed username, in bytes (all characters are ASCII).
const MAX_LENGTH: usize = 64;

/// A login name: 1-64 characters from `a-z 0-9 . _ -`, starting with a letter or
/// digit. Parsing lowercases ASCII letters, so names are case-insensitive and
/// stored in one spelling. The same rule is a `CHECK` on `users.username`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Username(String);

/// Text that is not a valid username after lowercasing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "a username is 1-64 characters from a-z, 0-9, '.', '_' and '-', starting with a \
     letter or digit"
)]
pub struct InvalidUsername;

impl Username {
    /// The normalised (lowercase) name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Username {
    type Err = InvalidUsername;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let name = text.to_ascii_lowercase();
        let mut bytes = name.bytes();
        let starts_well = bytes
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit());
        let rest_ok = bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        });
        if starts_well && rest_ok && name.len() <= MAX_LENGTH {
            Ok(Self(name))
        } else {
            Err(InvalidUsername)
        }
    }
}

impl fmt::Display for Username {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_names_are_lowercased() {
        let name: Username = "Alice.Smith_2-x".parse().unwrap();
        assert_eq!(name.as_str(), "alice.smith_2-x");
    }

    #[test]
    fn invalid_names_are_rejected() {
        let too_long = "a".repeat(65);
        for bad in [
            "",
            ".hidden",
            "-x",
            "has space",
            "ünïcode",
            "a/b",
            "a@b",
            too_long.as_str(),
        ] {
            assert!(bad.parse::<Username>().is_err(), "{bad:?} must be rejected");
        }
        assert!(
            "a".repeat(64).parse::<Username>().is_ok(),
            "64 characters is allowed"
        );
    }
}
