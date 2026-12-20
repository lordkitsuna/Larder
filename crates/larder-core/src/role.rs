//! What a user may do across the whole instance.

/// Instance-wide role of an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Role {
    /// An ordinary user.
    #[default]
    Member,
    /// May manage users and instance settings.
    Admin,
}

impl Role {
    /// Whether this is [`Role::Admin`].
    pub fn is_admin(self) -> bool {
        self == Self::Admin
    }

    /// The role stored as `users.is_admin`.
    pub fn from_is_admin(is_admin: bool) -> Self {
        if is_admin { Self::Admin } else { Self::Member }
    }
}
