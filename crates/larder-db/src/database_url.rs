//! A PostgreSQL connection URL that keeps its password out of logs.

use std::fmt;

use serde::Deserialize;

/// A `postgres://` URL. Its `Debug` output hides the password, so a config
/// struct holding one can be logged safely. It has no `Display` on purpose.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct DatabaseUrl(String);

impl DatabaseUrl {
    /// Wraps `url` without validating it; connecting reports a bad URL.
    pub fn new(url: String) -> Self {
        Self(url)
    }

    /// The full URL, password included. Only for handing to the driver.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The URL with the password replaced by `***`.
    fn redacted(&self) -> String {
        let Some(scheme_end) = self.0.find("://").map(|index| index + 3) else {
            return "***".to_owned();
        };
        let rest = &self.0[scheme_end..];
        let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
        let Some(at) = rest[..authority_end].rfind('@') else {
            return self.0.clone();
        };
        let user_info = &rest[..at];
        let Some(colon) = user_info.find(':') else {
            return self.0.clone();
        };
        format!(
            "{}{}:***{}",
            &self.0[..scheme_end],
            &user_info[..colon],
            &rest[at..]
        )
    }
}

impl fmt::Debug for DatabaseUrl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("DatabaseUrl")
            .field(&self.redacted())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn debug(url: &str) -> String {
        format!("{:?}", DatabaseUrl::new(url.to_owned()))
    }

    #[test]
    fn password_is_hidden() {
        assert_eq!(
            debug("postgres://larder:s3cret@db:5432/larder?sslmode=require"),
            "DatabaseUrl(\"postgres://larder:***@db:5432/larder?sslmode=require\")"
        );
    }

    #[test]
    fn at_sign_in_password_is_hidden() {
        let output = debug("postgres://larder:p@ss@db/larder");
        assert!(!output.contains("p@ss"), "password leaked: {output}");
    }

    #[test]
    fn url_without_password_is_unchanged() {
        assert_eq!(
            debug("postgres://larder@db/larder"),
            "DatabaseUrl(\"postgres://larder@db/larder\")"
        );
    }

    #[test]
    fn garbage_is_fully_hidden() {
        assert_eq!(debug("not a url"), "DatabaseUrl(\"***\")");
    }
}
