//! The `users` table.

use larder_core::Role;
use larder_core::UserId;
use larder_core::Username;

use crate::database::Database;
use crate::database::DatabaseError;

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

/// PostgreSQL's `unique_violation`.
const UNIQUE_VIOLATION: &str = "23505";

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
            Err(sqlx::Error::Database(error))
                if error.code().as_deref() == Some(UNIQUE_VIOLATION) =>
            {
                Err(CreateUserError::UsernameTaken)
            }
            Err(error) => Err(CreateUserError::Database(error.into())),
        }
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
