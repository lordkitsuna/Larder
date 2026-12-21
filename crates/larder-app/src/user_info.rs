//! The signed-in user as the browser sees it.

use leptos::prelude::*;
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

/// How full the user's space is (D-059).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceLevel {
    /// No quota, or under 90 % of it.
    Fine,
    /// 90 % or more used.
    Nearly,
    /// All of it used.
    Full,
}

impl SpaceLevel {
    /// The level of `usage` bytes of `quota`.
    pub fn of(usage: i64, quota: i64) -> Self {
        if usage >= quota {
            Self::Full
        } else if usage.saturating_mul(10) >= quota.saturating_mul(9) {
            Self::Nearly
        } else {
            Self::Fine
        }
    }
}

/// The signed-in user's `(usage, quota)`, provided by the frame.
#[derive(Debug, Clone, Copy)]
pub struct Space(pub Memo<Option<(i64, i64)>>);

/// How full the signed-in user's space is; fine outside the frame.
pub fn space_level() -> Signal<SpaceLevel> {
    let space = use_context::<Space>();
    Signal::derive(move || {
        space
            .and_then(|Space(space)| space.get())
            .map_or(SpaceLevel::Fine, |(usage, quota)| {
                SpaceLevel::of(usage, quota)
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_start_at_ninety_percent() {
        assert_eq!(SpaceLevel::of(0, 1000), SpaceLevel::Fine);
        assert_eq!(SpaceLevel::of(899, 1000), SpaceLevel::Fine);
        assert_eq!(SpaceLevel::of(900, 1000), SpaceLevel::Nearly);
        assert_eq!(SpaceLevel::of(1000, 1000), SpaceLevel::Full);
        assert_eq!(SpaceLevel::of(1200, 1000), SpaceLevel::Full);
        assert_eq!(SpaceLevel::of(0, 0), SpaceLevel::Full);
    }
}
