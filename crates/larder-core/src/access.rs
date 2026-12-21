//! What a user may do with a library (D-031). Every library operation needs
//! one of these levels; the service checks it before anything else.

/// A user's access to a library, from least to most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Access {
    /// Browse, download, preview, and see history, snapshots and the trash.
    Read,
    /// Also upload, create, rename, move, copy, delete and restore entries
    /// and file versions.
    ReadWrite,
    /// Also rename or delete the library, change its history settings,
    /// restore the whole library and share it.
    Owner,
}

impl Access {
    /// Whether this allows what `needed` allows.
    pub fn allows(self, needed: Self) -> bool {
        self >= needed
    }

    /// `"r"`, `"rw"` or `"owner"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "r",
            Self::ReadWrite => "rw",
            Self::Owner => "owner",
        }
    }

    /// The access [`Access::as_str`] names.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "r" => Some(Self::Read),
            "rw" => Some(Self::ReadWrite),
            "owner" => Some(Self::Owner),
            _ => None,
        }
    }
}

/// What a share grants: read-only or read-write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Permission {
    Read,
    ReadWrite,
}

impl Permission {
    /// `"r"` or `"rw"`, as stored.
    pub fn as_str(self) -> &'static str {
        self.access().as_str()
    }

    /// The permission [`Permission::as_str`] names.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "r" => Some(Self::Read),
            "rw" => Some(Self::ReadWrite),
            _ => None,
        }
    }

    /// The access it grants.
    pub fn access(self) -> Access {
        match self {
            Self::Read => Access::Read,
            Self::ReadWrite => Access::ReadWrite,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Access;
    use super::Permission;

    #[test]
    fn levels_include_the_ones_below() {
        assert!(Access::Owner.allows(Access::ReadWrite));
        assert!(Access::ReadWrite.allows(Access::Read));
        assert!(!Access::Read.allows(Access::ReadWrite));
        assert!(!Access::ReadWrite.allows(Access::Owner));
    }

    #[test]
    fn names_round_trip() {
        for access in [Access::Read, Access::ReadWrite, Access::Owner] {
            assert_eq!(Access::parse(access.as_str()), Some(access));
        }
        for permission in [Permission::Read, Permission::ReadWrite] {
            assert_eq!(Permission::parse(permission.as_str()), Some(permission));
        }
        assert_eq!(Permission::parse("owner"), None, "ownership is not shared");
    }
}
