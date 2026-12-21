//! Accounts and sessions: creating users, logging in and out, and finding the
//! user behind a session cookie (D-014).

use std::sync::LazyLock;
use std::time::Duration;

use larder_core::InvalidUsername;
use larder_core::Role;
use larder_core::UserId;
use larder_core::Username;
use larder_db::CreateUserError;
use larder_db::Database;
use larder_db::DatabaseError;
use larder_db::UserRecord;

use crate::password::MAX_PASSWORD_LENGTH;
use crate::password::MIN_PASSWORD_LENGTH;
use crate::password::hash_password;
use crate::password::verify_password;
use crate::session_token::SessionToken;

/// A session expires after this long without use (D-014).
pub const SESSION_LIFETIME: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// A session's expiry is pushed back at most this often, to avoid a database
/// write on every request.
const SESSION_TOUCH_AFTER: Duration = Duration::from_secs(60 * 60);

/// Verified against when a login names an unknown user, so that the answer
/// takes as long as for a known user with a wrong password.
static DUMMY_HASH: LazyLock<String> = LazyLock::new(|| hash_password("no such user"));

/// Why an account operation failed.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// Unknown user or wrong password; deliberately not saying which.
    #[error("wrong username or password")]
    InvalidCredentials,
    #[error(transparent)]
    InvalidUsername(#[from] InvalidUsername),
    #[error("a password needs at least {MIN_PASSWORD_LENGTH} characters")]
    PasswordTooShort,
    #[error("a password may be at most {MAX_PASSWORD_LENGTH} bytes long")]
    PasswordTooLong,
    #[error("the username is already taken")]
    UsernameTaken,
    #[error(transparent)]
    TooManyAttempts(#[from] crate::attempts::TooManyAttempts),
    #[error(transparent)]
    Database(#[from] DatabaseError),
}

/// Creates an account.
///
/// # Panics
/// If the blocking hashing task panics, which would be a bug.
pub async fn create_user(
    database: &Database,
    username: &Username,
    display_name: &str,
    password: &str,
    role: Role,
) -> Result<UserId, AuthError> {
    let hash = hash_new_password(password).await?;
    match database
        .create_user(username, display_name, &hash, role)
        .await
    {
        Ok(id) => Ok(id),
        Err(CreateUserError::UsernameTaken) => Err(AuthError::UsernameTaken),
        Err(CreateUserError::Database(error)) => Err(AuthError::Database(error)),
    }
}

/// Sets a new password for user `id` without the old one (an
/// administrator's reset) and ends all of their sessions.
///
/// # Panics
/// If the blocking hashing task panics, which would be a bug.
pub(crate) async fn set_password(
    database: &Database,
    id: UserId,
    password: &str,
) -> Result<(), AuthError> {
    let hash = hash_new_password(password).await?;
    // No session's token hashes to all zeroes: every session ends.
    database.replace_password(id, &hash, &[0; 32]).await?;
    Ok(())
}

/// Checks the rules for a new password and hashes it on a blocking thread.
async fn hash_new_password(password: &str) -> Result<String, AuthError> {
    if password.chars().count() < MIN_PASSWORD_LENGTH {
        return Err(AuthError::PasswordTooShort);
    }
    if password.len() > MAX_PASSWORD_LENGTH {
        return Err(AuthError::PasswordTooLong);
    }
    let password = password.to_owned();
    Ok(
        tokio::task::spawn_blocking(move || hash_password(&password))
            .await
            .expect("password hashing does not panic"),
    )
}

/// Whether `password` is the user's current password (blocking work on a
/// blocking thread). A user that no longer exists has no password.
async fn is_current_password(
    database: &Database,
    user_id: UserId,
    password: &str,
) -> Result<bool, DatabaseError> {
    if password.len() > MAX_PASSWORD_LENGTH {
        return Ok(false);
    }
    let Some(hash) = database.password_hash(user_id).await? else {
        return Ok(false);
    };
    let password = password.to_owned();
    Ok(
        tokio::task::spawn_blocking(move || verify_password(&password, &hash))
            .await
            .expect("password verification does not panic"),
    )
}

/// Changes a user's password after checking the current one, and ends all of
/// the user's sessions except `current_session` (so a stolen session dies with
/// the old password).
///
/// # Panics
/// If a blocking hashing task panics, which would be a bug.
pub async fn change_password(
    database: &Database,
    user_id: UserId,
    current_password: &str,
    new_password: &str,
    current_session: &SessionToken,
) -> Result<(), AuthError> {
    if !is_current_password(database, user_id, current_password).await? {
        return Err(AuthError::InvalidCredentials);
    }
    let hash = hash_new_password(new_password).await?;
    database
        .replace_password(user_id, &hash, &current_session.hash())
        .await?;
    Ok(())
}

/// Checks a username and password and starts a session. Unknown users,
/// invalid usernames and wrong passwords all give
/// [`AuthError::InvalidCredentials`] after the same amount of work.
///
/// # Panics
/// If the blocking verification task panics, which would be a bug.
pub async fn log_in(
    database: &Database,
    username: &str,
    password: &str,
) -> Result<(SessionToken, UserRecord), AuthError> {
    if password.len() > MAX_PASSWORD_LENGTH {
        return Err(AuthError::InvalidCredentials);
    }
    let found = match username.parse::<Username>() {
        Ok(username) => database.user_with_password_hash(&username).await?,
        Err(_) => None,
    };
    let (user, hash) = match found {
        Some((user, hash)) => (Some(user), hash),
        None => (None, DUMMY_HASH.clone()),
    };
    let password = password.to_owned();
    let matches = tokio::task::spawn_blocking(move || verify_password(&password, &hash))
        .await
        .expect("password verification does not panic");
    let Some(user) = user.filter(|_| matches) else {
        return Err(AuthError::InvalidCredentials);
    };
    let token = SessionToken::generate();
    database
        .create_session(&token.hash(), user.id, SESSION_LIFETIME)
        .await?;
    Ok((token, user))
}

/// [`log_in`], refused after too many wrong passwords for the account from
/// the same address, or from that address at all (D-038).
pub async fn log_in_limited(
    database: &Database,
    attempts: &crate::attempts::Attempts,
    from: Option<crate::attempts::ClientAddress>,
    username: &str,
    password: &str,
) -> Result<(SessionToken, UserRecord), AuthError> {
    let target = format!("login:{}", username.trim().to_lowercase());
    attempts.check(&target, from)?;
    let result = log_in(database, username, password).await;
    match &result {
        Ok(_) => attempts.succeeded(&target, from),
        Err(AuthError::InvalidCredentials) => attempts.failed(&target, from),
        Err(_) => {}
    }
    result
}

/// The user a session token belongs to, if the session is live.
pub async fn session_user(
    database: &Database,
    token: &SessionToken,
) -> Result<Option<UserRecord>, DatabaseError> {
    database
        .session_user(&token.hash(), SESSION_LIFETIME, SESSION_TOUCH_AFTER)
        .await
}

/// Ends a session.
pub async fn log_out(database: &Database, token: &SessionToken) -> Result<(), DatabaseError> {
    database.delete_session(&token.hash()).await
}
