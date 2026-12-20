//! Database identity of a user.

/// A user's id (the `users.id` column).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UserId(i64);

impl UserId {
    /// Wraps a `users.id` value.
    pub fn new(id: i64) -> Self {
        Self(id)
    }

    /// The raw column value.
    pub fn get(self) -> i64 {
        self.0
    }
}
