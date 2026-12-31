//! Administration of users (D-047): only for administrators, who see
//! metadata, not content.

use larder_core::Role;
use larder_core::UserId;
use larder_core::Username;
use larder_db::Database;
use larder_db::DatabaseError;
use larder_db::FailedFile;
use larder_db::SearchSettings;
use larder_db::SearchStatus;
use larder_db::SearchSwitch;
use larder_db::UserRecord;

use crate::auth::AuthError;

/// Why an administrative action failed.
#[derive(Debug, thiserror::Error)]
pub enum AdminError {
    #[error("only administrators can do this")]
    NotAdmin,
    #[error("there is no such user")]
    NotFound,
    #[error("the last administrator can't be made a member or deleted")]
    LastAdmin,
    #[error("you can't delete your own account")]
    Yourself,
    #[error("their libraries and groups can't go to the user being deleted")]
    SameHeir,
    #[error("a quota can't be negative")]
    BadQuota,
    #[error("there is no such library")]
    NoLibrary,
    #[error("there is no such search language")]
    NoLanguage,
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error(transparent)]
    Database(#[from] DatabaseError),
}

/// A user on the admin pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminUser {
    pub user: UserRecord,
    /// Seconds since 1970.
    pub created_at: i64,
    /// Bytes; `None` for no quota.
    pub quota: Option<i64>,
    /// Bytes of current files in the libraries they own (D-047).
    pub usage: i64,
    /// Whether two-factor sign-in is on (D-063).
    pub two_factor: bool,
    /// How many groups they own (D-068).
    pub groups_owned: i64,
}

fn require_admin(user: &UserRecord) -> Result<(), AdminError> {
    if user.role.is_admin() {
        Ok(())
    } else {
        Err(AdminError::NotAdmin)
    }
}

/// Every user, with quota and usage.
pub async fn admin_users(
    database: &Database,
    admin: &UserRecord,
) -> Result<Vec<AdminUser>, AdminError> {
    require_admin(admin)?;
    let usage = database.usage_by_owner().await?;
    Ok(database
        .all_users()
        .await?
        .into_iter()
        .map(|record| AdminUser {
            usage: usage.get(&record.user.id).copied().unwrap_or_default(),
            user: record.user,
            created_at: record.created_at,
            quota: record.quota,
            two_factor: record.two_factor,
            groups_owned: record.groups_owned,
        })
        .collect())
}

/// Creates an account.
pub async fn admin_create_user(
    database: &Database,
    admin: &UserRecord,
    username: &Username,
    display_name: &str,
    password: &str,
    role: Role,
) -> Result<UserId, AdminError> {
    require_admin(admin)?;
    Ok(crate::auth::create_user(database, username, display_name, password, role).await?)
}

/// Gives user `id` a new password and ends their sessions.
pub async fn admin_reset_password(
    database: &Database,
    admin: &UserRecord,
    id: UserId,
    password: &str,
) -> Result<(), AdminError> {
    require_admin(admin)?;
    if database.user_by_id(id).await?.is_none() {
        return Err(AdminError::NotFound);
    }
    Ok(crate::auth::set_password(database, id, password).await?)
}

/// Turns off user `id`'s two-factor sign-in, for someone who lost their
/// app and recovery codes (D-063).
pub async fn admin_turn_off_two_factor(
    database: &Database,
    admin: &UserRecord,
    id: UserId,
) -> Result<(), AdminError> {
    require_admin(admin)?;
    if database.user_by_id(id).await?.is_none() {
        return Err(AdminError::NotFound);
    }
    database.disable_two_factor(id).await?;
    Ok(())
}

/// Makes user `id` an administrator or a member.
pub async fn admin_set_role(
    database: &Database,
    admin: &UserRecord,
    id: UserId,
    role: Role,
) -> Result<(), AdminError> {
    require_admin(admin)?;
    if database.user_by_id(id).await?.is_none() {
        return Err(AdminError::NotFound);
    }
    if database.set_admin(id, role.is_admin()).await? {
        Ok(())
    } else {
        Err(AdminError::LastAdmin)
    }
}

/// Sets user `id`'s quota in bytes; `None` removes it.
pub async fn admin_set_quota(
    database: &Database,
    admin: &UserRecord,
    id: UserId,
    quota: Option<i64>,
) -> Result<(), AdminError> {
    require_admin(admin)?;
    if quota.is_some_and(|bytes| bytes < 0) {
        return Err(AdminError::BadQuota);
    }
    if database.set_quota(id, quota).await? {
        Ok(())
    } else {
        Err(AdminError::NotFound)
    }
}

/// Deletes user `id`: their libraries go to `heir`, or with `None` are
/// deleted at once with them (D-047); the groups they own go to
/// `group_heir`, who becomes their owner, or with `None` are deleted
/// (D-068). Their links go too (links act as their maker, D-035).
pub async fn admin_delete_user(
    database: &Database,
    admin: &UserRecord,
    id: UserId,
    heir: Option<UserId>,
    group_heir: Option<UserId>,
) -> Result<(), AdminError> {
    require_admin(admin)?;
    if id == admin.id {
        return Err(AdminError::Yourself);
    }
    if database.user_by_id(id).await?.is_none() {
        return Err(AdminError::NotFound);
    }
    if let Some(group_heir) = group_heir {
        if group_heir == id {
            return Err(AdminError::SameHeir);
        }
        if database.user_by_id(group_heir).await?.is_none() {
            return Err(AdminError::NotFound);
        }
    }
    let deleted = match heir {
        Some(heir) if heir == id => return Err(AdminError::SameHeir),
        Some(heir) => {
            if database.user_by_id(heir).await?.is_none() {
                return Err(AdminError::NotFound);
            }
            database
                .delete_user_giving_libraries(id, heir, group_heir)
                .await?
        }
        None => {
            // The last administrator stays, libraries and all.
            if database
                .all_users()
                .await?
                .iter()
                .filter(|record| record.user.role.is_admin())
                .map(|record| record.user.id)
                .eq([id])
            {
                return Err(AdminError::LastAdmin);
            }
            // Purged before the user goes and not undone if that fails:
            // a refusal found only then (the last administrator, or the
            // groups' heir deleted meanwhile) leaves them gone.
            for library in database.libraries_of_owner(id).await? {
                // Live libraries are marked deleted first; purging takes
                // only deleted ones.
                let _ = database.delete_library(library).await;
                database.purge_library(library).await?;
            }
            database.delete_user(id, group_heir).await?
        }
    };
    if deleted {
        Ok(())
    } else {
        Err(AdminError::LastAdmin)
    }
}

/// Every live library with owner, file count and size (D-049).
pub async fn admin_libraries(
    database: &Database,
    admin: &UserRecord,
) -> Result<Vec<larder_db::AdminLibraryRecord>, AdminError> {
    require_admin(admin)?;
    Ok(database.all_libraries().await?)
}

/// Gives library `id` to user `to`. Returns the name it has now (renamed
/// if `to` has one of that name).
pub async fn admin_transfer_library(
    database: &Database,
    admin: &UserRecord,
    id: larder_core::LibraryId,
    to: UserId,
) -> Result<String, AdminError> {
    require_admin(admin)?;
    if database.user_by_id(to).await?.is_none() {
        return Err(AdminError::NotFound);
    }
    database
        .transfer_library(id, to)
        .await?
        .ok_or(AdminError::NoLibrary)
}

/// Deletes library `id` as its owner would: it disappears at once and is
/// purged after the trash period.
pub async fn admin_delete_library(
    database: &Database,
    admin: &UserRecord,
    id: larder_core::LibraryId,
) -> Result<(), AdminError> {
    require_admin(admin)?;
    database
        .delete_library(id)
        .await
        .map_err(|error| match error {
            larder_db::LibraryError::Database(error) => AdminError::Database(error),
            _ => AdminError::NoLibrary,
        })
}

/// Counts and bytes of what the store holds (D-049).
pub async fn admin_storage(
    database: &Database,
    admin: &UserRecord,
) -> Result<larder_db::StorageStats, AdminError> {
    require_admin(admin)?;
    Ok(database.storage_stats().await?)
}

/// The latest failures shown to administrators.
const FAILURES_SHOWN: i64 = 100;

/// Content search as administrators see it (D-093).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchAdmin {
    /// Whether it is on, and its language.
    pub settings: SearchSettings,
    /// What the index holds and waits for.
    pub status: SearchStatus,
    /// The languages words can be read in.
    pub languages: Vec<String>,
    /// The latest files whose words couldn't be indexed.
    pub failures: Vec<FailedFile>,
}

/// How content search is set up, what the index holds, and what failed.
pub async fn admin_search(
    database: &Database,
    admin: &UserRecord,
) -> Result<SearchAdmin, AdminError> {
    require_admin(admin)?;
    Ok(SearchAdmin {
        settings: database.search_settings().await?,
        status: database.search_status().await?,
        languages: database.search_languages().await?,
        failures: database.failed_files(FAILURES_SHOWN).await?,
    })
}

/// Turns content search on or off and sets its language; a new language
/// rebuilds the index in it.
pub async fn admin_set_search(
    database: &Database,
    admin: &UserRecord,
    switch: SearchSwitch,
    language: &str,
) -> Result<(), AdminError> {
    require_admin(admin)?;
    if database.set_search(switch, language).await? {
        Ok(())
    } else {
        Err(AdminError::NoLanguage)
    }
}

/// Reads every file's words again, failed ones too.
pub async fn admin_rebuild_search(
    database: &Database,
    admin: &UserRecord,
) -> Result<(), AdminError> {
    require_admin(admin)?;
    Ok(database.rebuild_search_index().await?)
}
