//! Roles in a group and what each may do (D-032).

/// A member's role in a group, from least to most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GroupRole {
    Member,
    /// Also adds members and removes plain members.
    Admin,
    /// The one who created it: also makes and unmakes admins, removes
    /// anyone, renames and deletes the group. Can't leave it.
    Owner,
}

impl GroupRole {
    /// `"member"`, `"admin"` or `"owner"`, as stored.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Member => "member",
            Self::Admin => "admin",
            Self::Owner => "owner",
        }
    }

    /// The role [`GroupRole::as_str`] names.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "member" => Some(Self::Member),
            "admin" => Some(Self::Admin),
            "owner" => Some(Self::Owner),
            _ => None,
        }
    }

    /// Whether this role may add members.
    pub fn can_add_members(self) -> bool {
        self >= Self::Admin
    }

    /// Whether this role may remove a member whose role is `other`.
    pub fn can_remove(self, other: Self) -> bool {
        match self {
            Self::Owner => other != Self::Owner,
            Self::Admin => other == Self::Member,
            Self::Member => false,
        }
    }

    /// Whether this role may make members admins or plain members again,
    /// rename the group or delete it.
    pub fn can_manage_group(self) -> bool {
        self == Self::Owner
    }

    /// Whether a member with this role may leave the group.
    pub fn can_leave(self) -> bool {
        self != Self::Owner
    }
}

#[cfg(test)]
mod tests {
    use super::GroupRole;
    use super::GroupRole::Admin;
    use super::GroupRole::Member;
    use super::GroupRole::Owner;

    #[test]
    fn who_may_do_what() {
        assert!(Owner.can_add_members() && Admin.can_add_members());
        assert!(!Member.can_add_members());
        assert!(Owner.can_remove(Admin) && Owner.can_remove(Member));
        assert!(!Owner.can_remove(Owner), "the owner stays");
        assert!(Admin.can_remove(Member));
        assert!(!Admin.can_remove(Admin) && !Admin.can_remove(Owner));
        assert!(!Member.can_remove(Member));
        assert!(Owner.can_manage_group());
        assert!(!Admin.can_manage_group());
        assert!(Member.can_leave() && Admin.can_leave());
        assert!(!Owner.can_leave());
    }

    #[test]
    fn names_round_trip() {
        for role in [Member, Admin, Owner] {
            assert_eq!(GroupRole::parse(role.as_str()), Some(role));
        }
        assert_eq!(GroupRole::parse("boss"), None);
    }
}
