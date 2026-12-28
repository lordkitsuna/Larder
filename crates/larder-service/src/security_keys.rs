//! Security keys as a second sign-in step beside the authenticator app
//! (D-071): adding and removing them in Settings, and signing in with one.
//! The browser talks to the key; the checks are in [`crate::webauthn`].

use std::time::Duration;

use larder_core::SecurityKeyId;
use larder_core::UserId;
use larder_db::AddedKey;
use larder_db::Database;
use larder_db::DatabaseError;
use larder_db::NewSecurityKey;
use larder_db::UserRecord;

use crate::attempts::Attempts;
use crate::attempts::ClientAddress;
use crate::auth;
use crate::auth::AuthError;
use crate::auth::MAX_KEY_NAME;
use crate::auth::SESSION_LIFETIME;
use crate::session_token::SessionToken;
use crate::webauthn;
use crate::webauthn::ALGORITHMS;
use crate::webauthn::CHALLENGE_LEN;
use crate::webauthn::KeyAnswer;
use crate::webauthn::KeyError;
use crate::webauthn::RelyingParty;

/// How long the browser has to add a key once it was asked to.
const KEY_REGISTRATION_LIFETIME: Duration = Duration::from_secs(5 * 60);

/// A user's security key, as Settings lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityKeyInfo {
    pub id: SecurityKeyId,
    pub name: String,
    /// Seconds since 1970.
    pub created_at: i64,
    /// Seconds since 1970; `None` until it signs the user in.
    pub last_used_at: Option<i64>,
}

/// What the browser passes to `navigator.credentials.create()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyRegistrationOptions {
    pub challenge: [u8; CHALLENGE_LEN],
    pub rp_id: String,
    /// The account's handle on the key: its id, not its name.
    pub user_handle: Vec<u8>,
    pub user_name: String,
    /// The algorithms accepted (COSE ids), in order of preference.
    pub algorithms: Vec<i64>,
    /// Keys the user has already, which the browser won't add again.
    pub exclude: Vec<Vec<u8>>,
}

/// What the browser passes to `navigator.credentials.get()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySignInOptions {
    pub challenge: [u8; CHALLENGE_LEN],
    pub rp_id: String,
    /// The user's keys.
    pub allow: Vec<Vec<u8>>,
}

/// The signed-in user's security keys, oldest first.
pub async fn security_keys(
    database: &Database,
    user: &UserRecord,
) -> Result<Vec<SecurityKeyInfo>, DatabaseError> {
    Ok(database
        .security_keys(user.id)
        .await?
        .into_iter()
        .map(|key| SecurityKeyInfo {
            id: key.id,
            name: key.name,
            created_at: key.created_at,
            last_used_at: key.last_used_at,
        })
        .collect())
}

/// Starts adding a security key for the site at `origin`, after checking
/// the user's password (limited as signing in is, D-066). Keys come beside
/// the app: two-factor sign-in must be on.
///
/// # Panics
/// If the blocking password check panics, which would be a bug.
pub async fn start_key_registration(
    database: &Database,
    attempts: &Attempts,
    from: Option<ClientAddress>,
    user: &UserRecord,
    password: &str,
    origin: &str,
) -> Result<KeyRegistrationOptions, AuthError> {
    auth::check_current_password(database, attempts, from, user, password).await?;
    let party = relying_party(origin)?;
    let on = database
        .two_factor(user.id)
        .await?
        .is_some_and(|setting| setting.enabled);
    if !on {
        return Err(AuthError::TwoFactorOff);
    }
    let challenge = new_challenge();
    database
        .start_key_registration(user.id, &challenge, KEY_REGISTRATION_LIFETIME)
        .await?;
    Ok(KeyRegistrationOptions {
        challenge,
        rp_id: party.id().to_owned(),
        user_handle: user.id.get().to_be_bytes().to_vec(),
        user_name: user.username.as_str().to_owned(),
        algorithms: ALGORITHMS.to_vec(),
        exclude: credential_ids(database, user.id).await?,
    })
}

/// Adds the key that answered [`start_key_registration`]'s challenge,
/// under `name`.
pub async fn finish_key_registration(
    database: &Database,
    user: &UserRecord,
    origin: &str,
    name: &str,
    client_data_json: &[u8],
    attestation_object: &[u8],
) -> Result<(), AuthError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_KEY_NAME {
        return Err(AuthError::KeyName);
    }
    let party = relying_party(origin)?;
    let challenge = database
        .take_key_registration(user.id)
        .await?
        .ok_or(AuthError::KeyRequestExpired)?;
    let key =
        webauthn::check_registration(&party, &challenge, client_data_json, attestation_object)?;
    let added = database
        .add_security_key(
            user.id,
            NewSecurityKey {
                name,
                credential_id: &key.credential_id,
                public_key: &key.public_key,
                sign_count: i64::from(key.sign_count),
            },
        )
        .await?;
    match added {
        AddedKey::Added => Ok(()),
        AddedKey::Taken => Err(AuthError::KeyTaken),
        AddedKey::TooMany => Err(AuthError::TooManyKeys),
        AddedKey::TwoFactorOff => Err(AuthError::TwoFactorOff),
    }
}

/// Removes one of the user's keys. The app and the other keys still guard
/// the account, so no password is asked for.
pub async fn delete_security_key(
    database: &Database,
    user: &UserRecord,
    id: SecurityKeyId,
) -> Result<(), AuthError> {
    if database.delete_security_key(user.id, id).await? {
        Ok(())
    } else {
        Err(AuthError::NoSuchKey)
    }
}

/// Whether the sign-in waiting for its second step can use a security key.
pub async fn sign_in_has_keys(
    database: &Database,
    challenge: &SessionToken,
) -> Result<bool, AuthError> {
    let user_id = database
        .login_challenge_user(&challenge.hash())
        .await?
        .ok_or(AuthError::SignInExpired)?;
    Ok(!database.security_keys(user_id).await?.is_empty())
}

/// Starts the second step of a sign-in with a security key, for the site
/// at `origin`: a new challenge for the sign-in, replacing an earlier one.
pub async fn start_key_sign_in(
    database: &Database,
    challenge: &SessionToken,
    origin: &str,
) -> Result<KeySignInOptions, AuthError> {
    let party = relying_party(origin)?;
    let key_challenge = new_challenge();
    let user_id = database
        .set_key_challenge(&challenge.hash(), &key_challenge)
        .await?
        .ok_or(AuthError::SignInExpired)?;
    let allow = credential_ids(database, user_id).await?;
    if allow.is_empty() {
        return Err(AuthError::NoKeys);
    }
    Ok(KeySignInOptions {
        challenge: key_challenge,
        rp_id: party.id().to_owned(),
        allow,
    })
}

/// Finishes a sign-in with a key's `answer` to [`start_key_sign_in`]'s
/// challenge, which works once. Refused answers count against the same
/// limits as wrong codes (D-038).
pub async fn log_in_key(
    database: &Database,
    attempts: &Attempts,
    from: Option<ClientAddress>,
    challenge: &SessionToken,
    origin: &str,
    answer: &KeyAnswer,
) -> Result<(SessionToken, UserRecord), AuthError> {
    let party = relying_party(origin)?;
    let larder_db::KeyChallenge {
        user_id,
        challenge: key_challenge,
    } = database
        .take_key_challenge(&challenge.hash())
        .await?
        .ok_or(AuthError::SignInExpired)?;
    let target = auth::code_target(user_id);
    attempts.check(&target, from)?;
    let checked = async {
        let keys = database.security_keys(user_id).await?;
        let key = keys
            .iter()
            .find(|key| key.credential_id == answer.credential_id)
            .ok_or(KeyError::WrongRequest)?;
        let count = webauthn::check_assertion(&party, &key_challenge, &key.public_key, answer)?;
        if database
            .use_security_key(user_id, key.id, i64::from(count))
            .await?
        {
            Ok(())
        } else {
            Err(AuthError::Key(KeyError::Replayed))
        }
    }
    .await;
    match checked {
        Ok(()) => attempts.succeeded(&target, from),
        Err(error @ AuthError::Key(_)) => {
            attempts.failed(&target, from);
            return Err(error);
        }
        Err(error) => return Err(error),
    }
    let token = SessionToken::generate();
    let user = database
        .finish_login_challenge(&challenge.hash(), &token.hash(), SESSION_LIFETIME)
        .await?
        .ok_or(AuthError::SignInExpired)?;
    Ok((token, user))
}

fn relying_party(origin: &str) -> Result<RelyingParty, AuthError> {
    RelyingParty::from_origin(origin).ok_or(AuthError::Key(KeyError::WrongRequest))
}

/// The credential ids of user `user_id`'s keys.
async fn credential_ids(
    database: &Database,
    user_id: UserId,
) -> Result<Vec<Vec<u8>>, DatabaseError> {
    Ok(database
        .security_keys(user_id)
        .await?
        .into_iter()
        .map(|key| key.credential_id)
        .collect())
}

/// A fresh random challenge.
///
/// # Panics
/// If the operating system's random number generator fails.
fn new_challenge() -> [u8; CHALLENGE_LEN] {
    let mut challenge = [0; CHALLENGE_LEN];
    getrandom::fill(&mut challenge).expect("the OS random number generator must work");
    challenge
}
