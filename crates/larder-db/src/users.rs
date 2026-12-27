//! The `users` table.

use larder_core::Role;
use larder_core::UserId;
use larder_core::Username;

use crate::database::Database;
use crate::database::DatabaseError;
use crate::database::is_unique_violation;

/// A user as the rest of Larder sees it (no password hash).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRecord {
    pub id: UserId,
    pub username: Username,
    pub display_name: String,
    pub role: Role,
}

/// Why a user could not be created.
#[derive(Debug, thiserror::Error)]
pub enum CreateUserError {
    #[error("the username is already taken")]
    UsernameTaken,
    #[error(transparent)]
    Database(#[from] DatabaseError),
}

impl Database {
    /// Adds a user. `password_hash` is an Argon2id PHC string.
    pub async fn create_user(
        &self,
        username: &Username,
        display_name: &str,
        password_hash: &str,
        role: Role,
    ) -> Result<UserId, CreateUserError> {
        let result = sqlx::query_scalar!(
            "INSERT INTO users (username, display_name, password_hash, is_admin)
             VALUES ($1, $2, $3, $4)
             RETURNING id",
            username.as_str(),
            display_name,
            password_hash,
            role.is_admin(),
        )
        .fetch_one(self.pool())
        .await;
        match result {
            Ok(id) => Ok(UserId::new(id)),
            Err(error) if is_unique_violation(&error) => Err(CreateUserError::UsernameTaken),
            Err(error) => Err(CreateUserError::Database(error.into())),
        }
    }

    /// The user called `username`.
    pub async fn user_by_username(
        &self,
        username: &Username,
    ) -> Result<Option<UserRecord>, DatabaseError> {
        let row = sqlx::query!(
            "SELECT id, username, display_name, is_admin FROM users WHERE username = $1",
            username.as_str(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|row| user_record(row.id, &row.username, row.display_name, row.is_admin)))
    }

    /// The user and their password hash, for checking a login.
    pub async fn user_with_password_hash(
        &self,
        username: &Username,
    ) -> Result<Option<(UserRecord, String)>, DatabaseError> {
        let row = sqlx::query!(
            "SELECT id, username, display_name, is_admin, password_hash
             FROM users WHERE username = $1",
            username.as_str(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|row| {
            let user = user_record(row.id, &row.username, row.display_name, row.is_admin);
            (user, row.password_hash)
        }))
    }
}

/// Builds a [`UserRecord`] from column values.
pub(crate) fn user_record(
    id: i64,
    username: &str,
    display_name: String,
    is_admin: bool,
) -> UserRecord {
    UserRecord {
        id: UserId::new(id),
        username: username
            .parse()
            .expect("the users.username CHECK constraint only admits valid usernames"),
        display_name,
        role: Role::from_is_admin(is_admin),
    }
}

impl Database {
    /// The stored password hash of a user, if the user exists.
    pub async fn password_hash(&self, user_id: UserId) -> Result<Option<String>, DatabaseError> {
        let hash = sqlx::query_scalar!(
            "SELECT password_hash FROM users WHERE id = $1",
            user_id.get()
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(hash)
    }

    /// Stores a new password hash and ends every session of the user except
    /// the one whose token hashes to `keep_session`, in one transaction.
    /// Sign-ins waiting for their second step end too: they were begun with
    /// the old password.
    pub async fn replace_password(
        &self,
        user_id: UserId,
        password_hash: &str,
        keep_session: &[u8; 32],
    ) -> Result<(), DatabaseError> {
        let mut transaction = self.pool().begin().await?;
        sqlx::query!(
            "UPDATE users SET password_hash = $2 WHERE id = $1",
            user_id.get(),
            password_hash,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query!(
            "DELETE FROM sessions WHERE user_id = $1 AND token_hash <> $2",
            user_id.get(),
            keep_session.as_slice(),
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query!(
            "DELETE FROM login_challenges WHERE user_id = $1",
            user_id.get()
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }
}
