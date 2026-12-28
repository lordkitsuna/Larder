//! Database identity of a security key (D-071).

/// A security key's id (the `security_keys.id` column).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SecurityKeyId(i64);

impl SecurityKeyId {
    /// Wraps a `security_keys.id` value.
    pub fn new(id: i64) -> Self {
        Self(id)
    }

    /// The raw column value.
    pub fn get(self) -> i64 {
        self.0
    }
}
