//! The signed-in user as the browser sees it.

use serde::Deserialize;
use serde::Serialize;

/// What the interface shows about the signed-in user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserInfo {
    pub username: String,
    pub display_name: String,
    pub is_admin: bool,
    /// `(usage, quota)` in bytes, for users with a quota (D-048).
    pub space: Option<(i64, i64)>,
}

impl UserInfo {
    /// The display name, or the username when there is none.
    pub fn shown_name(&self) -> &str {
        if self.display_name.is_empty() {
            &self.username
        } else {
            &self.display_name
        }
    }
}
