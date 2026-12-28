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

use crate::attempts::Attempts;
use crate::attempts::ClientAddress;
use crate::password::MAX_PASSWORD_LENGTH;
use crate::password::MIN_PASSWORD_LENGTH;
use crate::password::hash_password;
use crate::password::verify_password;
use crate::session_token::SessionToken;

/// Longest name a security key may have, in characters.
pub const MAX_KEY_NAME: usize = 100;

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
    /// A wrong or already used code from the app, or an unknown recovery
    /// code (D-063).
    #[error("wrong code")]
    WrongCode,
    /// The sign-in waiting for its second step has expired or was used.
    #[error("the sign-in has expired")]
    SignInExpired,
    #[error("two-factor sign-in is already on")]
    TwoFactorOn,
    #[error("two-factor sign-in is not on")]
    TwoFactorOff,
    /// A security key's answer was refused (D-071).
    #[error(transparent)]
    Key(#[from] crate::webauthn::KeyError),
    #[error("this security key is already added")]
    KeyTaken,
    #[error("the account has the most security keys allowed")]
    TooManyKeys,
    #[error("no such security key")]
    NoSuchKey,
    #[error("the account has no security keys")]
    NoKeys,
    #[error("a security key's name needs 1 to {MAX_KEY_NAME} characters")]
    KeyName,
    /// Adding a key took too long, or another tab started again.
    #[error("adding the security key has expired")]
    KeyRequestExpired,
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

/// The attempt-limit target of signing in as `username` (D-038).
fn login_target(username: &str) -> String {
    format!("login:{}", username.trim().to_lowercase())
}

/// Checks that `password` is `user`'s current password, counted against the
/// same limits as signing in to their account (D-038, D-066), so a stolen
/// session can't guess the password faster than the login page allows.
///
/// # Panics
/// If the blocking verification task panics, which would be a bug.
pub(crate) async fn check_current_password(
    database: &Database,
    attempts: &Attempts,
    from: Option<ClientAddress>,
    user: &UserRecord,
    password: &str,
) -> Result<(), AuthError> {
    let target = login_target(user.username.as_str());
    attempts.check(&target, from)?;
    if is_current_password(database, user.id, password).await? {
        attempts.succeeded(&target, from);
        Ok(())
    } else {
        attempts.failed(&target, from);
        Err(AuthError::InvalidCredentials)
    }
}

/// Changes a user's password after checking the current one (limited as
/// signing in is), and ends all of the user's sessions except
/// `current_session` (so a stolen session dies with the old password).
///
/// # Panics
/// If a blocking hashing task panics, which would be a bug.
pub async fn change_password(
    database: &Database,
    attempts: &Attempts,
    from: Option<ClientAddress>,
    user: &UserRecord,
    current_password: &str,
    new_password: &str,
    current_session: &SessionToken,
) -> Result<(), AuthError> {
    check_current_password(database, attempts, from, user, current_password).await?;
    let hash = hash_new_password(new_password).await?;
    database
        .replace_password(user.id, &hash, &current_session.hash())
        .await?;
    Ok(())
}

/// How long a sign-in waits for its second step (D-063).
pub const LOGIN_CHALLENGE_LIFETIME: Duration = Duration::from_secs(5 * 60);

/// What a right password leads to.
#[derive(Debug)]
pub enum SignIn {
    /// A session has started.
    Done(SessionToken, UserRecord),
    /// The user has two-factor sign-in on: the session starts once a code
    /// is given with this challenge token ([`log_in_code`]).
    NeedsCode(SessionToken),
}

impl SignIn {
    /// The session, if the sign-in needed no second step.
    pub fn into_session(self) -> Option<(SessionToken, UserRecord)> {
        match self {
            Self::Done(token, user) => Some((token, user)),
            Self::NeedsCode(_) => None,
        }
    }
}

/// Checks a username and password and starts a session, or, with
/// two-factor sign-in on, a challenge for the second step. Unknown users,
/// invalid usernames and wrong passwords all give
/// [`AuthError::InvalidCredentials`] after the same amount of work.
///
/// # Panics
/// If the blocking verification task panics, which would be a bug.
pub async fn log_in(
    database: &Database,
    username: &str,
    password: &str,
) -> Result<SignIn, AuthError> {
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
    let second_step = database
        .two_factor(user.id)
        .await?
        .is_some_and(|setting| setting.enabled);
    if second_step {
        database
            .create_login_challenge(&token.hash(), user.id, LOGIN_CHALLENGE_LIFETIME)
            .await?;
        return Ok(SignIn::NeedsCode(token));
    }
    database
        .create_session(&token.hash(), user.id, SESSION_LIFETIME)
        .await?;
    Ok(SignIn::Done(token, user))
}

/// [`log_in`], refused after too many wrong passwords for the account from
/// the same address, or from that address at all (D-038).
pub async fn log_in_limited(
    database: &Database,
    attempts: &Attempts,
    from: Option<ClientAddress>,
    username: &str,
    password: &str,
) -> Result<SignIn, AuthError> {
    let target = login_target(username);
    attempts.check(&target, from)?;
    let result = log_in(database, username, password).await;
    match &result {
        Ok(_) => attempts.succeeded(&target, from),
        Err(AuthError::InvalidCredentials) => attempts.failed(&target, from),
        Err(_) => {}
    }
    result
}

/// The second step of a sign-in: a code from the user's app or one of their
/// recovery codes, with the challenge token [`log_in`] gave. Wrong codes
/// count against the same limits as wrong passwords (D-038), per account.
pub async fn log_in_code(
    database: &Database,
    attempts: &Attempts,
    from: Option<ClientAddress>,
    challenge: &SessionToken,
    code: &str,
) -> Result<(SessionToken, UserRecord), AuthError> {
    let Some(user_id) = database.login_challenge_user(&challenge.hash()).await? else {
        return Err(AuthError::SignInExpired);
    };
    let target = code_target(user_id);
    attempts.check(&target, from)?;
    if !crate::two_factor::code_is_good(database, user_id, code).await? {
        attempts.failed(&target, from);
        return Err(AuthError::WrongCode);
    }
    attempts.succeeded(&target, from);
    let token = SessionToken::generate();
    let user = database
        .finish_login_challenge(&challenge.hash(), &token.hash(), SESSION_LIFETIME)
        .await?
        .ok_or(AuthError::SignInExpired)?;
    Ok((token, user))
}

/// What wrong second steps of user `user_id` count against: codes and
/// security keys alike.
pub(crate) fn code_target(user_id: UserId) -> String {
    format!("code:{}", user_id.get())
}

/// Drops a sign-in challenge, when the visitor starts over.
pub async fn cancel_log_in(
    database: &Database,
    challenge: &SessionToken,
) -> Result<(), DatabaseError> {
    database.delete_login_challenge(&challenge.hash()).await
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
