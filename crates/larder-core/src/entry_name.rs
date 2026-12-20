//! Names of files, folders and libraries.

use std::fmt;
use std::str::FromStr;

/// Longest allowed name, in bytes of UTF-8 (the common filesystem limit).
pub const MAX_NAME_BYTES: usize = 255;

/// A name of a file, folder or library: not empty, not `.` or `..`, no `/` or
/// control characters, at most [`MAX_NAME_BYTES`] bytes. Stored as given
/// (case and Unicode form are kept). The same rule is a `CHECK` on
/// `entries.name` and `libraries.name`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntryName(String);

/// Why a name was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidName {
    #[error("a name cannot be empty")]
    Empty,
    #[error("\".\" and \"..\" are not allowed as names")]
    Dots,
    #[error("a name cannot contain \"/\" or control characters")]
    ForbiddenCharacter,
    #[error("a name can be at most {MAX_NAME_BYTES} bytes long")]
    TooLong,
}

impl EntryName {
    /// The name.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The `n`th name to try when this one is taken: "report (1).pdf". The
    /// number goes before the last extension of a file, at the end of a
    /// folder's name and of names that only start with a dot. The stem is
    /// shortened if the result would be too long.
    #[must_use]
    pub fn numbered(&self, n: u32, is_folder: bool) -> Self {
        let (stem, extension) = match self.0.rfind('.') {
            Some(dot) if !is_folder && dot > 0 => self.0.split_at(dot),
            _ => (self.0.as_str(), ""),
        };
        let suffix = format!(" ({n}){extension}");
        let mut stem_length = stem.len().min(MAX_NAME_BYTES.saturating_sub(suffix.len()));
        while !stem.is_char_boundary(stem_length) {
            stem_length -= 1;
        }
        Self(format!("{}{suffix}", &stem[..stem_length]))
    }
}

impl FromStr for EntryName {
    type Err = InvalidName;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        if name.is_empty() {
            Err(InvalidName::Empty)
        } else if name == "." || name == ".." {
            Err(InvalidName::Dots)
        } else if name.chars().any(|c| c == '/' || c.is_ascii_control()) {
            Err(InvalidName::ForbiddenCharacter)
        } else if name.len() > MAX_NAME_BYTES {
            Err(InvalidName::TooLong)
        } else {
            Ok(Self(name.to_owned()))
        }
    }
}

impl fmt::Display for EntryName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn numbered_names() {
        let numbered = |name: &str, n, is_folder| -> String {
            name.parse::<EntryName>()
                .expect("a valid name")
                .numbered(n, is_folder)
                .to_string()
        };
        assert_eq!(numbered("report.pdf", 1, false), "report (1).pdf");
        assert_eq!(numbered("archive.tar.gz", 2, false), "archive.tar (2).gz");
        assert_eq!(numbered("README", 1, false), "README (1)");
        assert_eq!(numbered(".bashrc", 1, false), ".bashrc (1)");
        assert_eq!(numbered("v1.2", 3, true), "v1.2 (3)", "folders keep dots");
        let long = format!("{}.txt", "é".repeat(125));
        let result = numbered(&long, 10, false);
        assert!(result.len() <= MAX_NAME_BYTES, "{} bytes", result.len());
        assert!(result.ends_with("é (10).txt"), "{result}");
        assert!(result.parse::<EntryName>().is_ok());
    }
    use super::*;

    #[test]
    fn ordinary_names_are_kept_as_given() {
        for name in [
            "Report.PDF",
            "  spaced  ",
            "日本語",
            "a\\b:c*?",
            ".hidden",
            "...",
        ] {
            assert_eq!(name.parse::<EntryName>().unwrap().as_str(), name);
        }
    }

    #[test]
    fn bad_names_are_rejected_with_the_reason() {
        let long = "é".repeat(128);
        let cases = [
            ("", InvalidName::Empty),
            (".", InvalidName::Dots),
            ("..", InvalidName::Dots),
            ("a/b", InvalidName::ForbiddenCharacter),
            ("tab\there", InvalidName::ForbiddenCharacter),
            ("del\u{7f}", InvalidName::ForbiddenCharacter),
            (long.as_str(), InvalidName::TooLong),
        ];
        for (name, reason) in cases {
            assert_eq!(name.parse::<EntryName>(), Err(reason), "{name:?}");
        }
        assert!(
            "x".repeat(255).parse::<EntryName>().is_ok(),
            "255 bytes is allowed"
        );
    }
}
