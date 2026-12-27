//! Turning two-factor sign-in on and off, and checking its codes (D-063).

use std::time::SystemTime;

use larder_core::UserId;
use larder_db::Database;
use larder_db::DatabaseError;
use larder_db::UserRecord;
use qrcode::QrCode;
use qrcode::render::svg::Color;

use crate::attempts::Attempts;
use crate::attempts::ClientAddress;
use crate::auth;
use crate::auth::AuthError;
use crate::session_token::SessionToken;
use crate::totp::RECOVERY_CODES;
use crate::totp::TotpSecret;
use crate::totp::generate_recovery_code;
use crate::totp::is_app_code;
use crate::totp::recovery_code_hash;
use crate::totp::step_at;

/// The name authenticator apps list the account under.
pub const ISSUER: &str = "Larder";

/// Where a user's two-factor sign-in stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TwoFactorStatus {
    pub enabled: bool,
    /// Unused recovery codes; 0 while off.
    pub recovery_left: i64,
}

/// What an authenticator app needs to be set up.
#[derive(Clone, PartialEq, Eq)]
pub struct TwoFactorSetup {
    /// The secret in base32, for typing in.
    pub key: String,
    /// The `otpauth://` address, for phones.
    pub uri: String,
    /// The address as a QR code, an SVG image.
    pub qr_svg: String,
}

impl std::fmt::Debug for TwoFactorSetup {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("TwoFactorSetup(redacted)")
    }
}

/// Recovery codes just made, to be shown once.
#[derive(Clone, PartialEq, Eq)]
pub struct RecoveryCodes {
    pub codes: Vec<String>,
}

impl std::fmt::Debug for RecoveryCodes {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "RecoveryCodes({} redacted)", self.codes.len())
    }
}

/// The signed-in user's two-factor status.
pub async fn two_factor_status(
    database: &Database,
    user: &UserRecord,
) -> Result<TwoFactorStatus, DatabaseError> {
    let setting = database.two_factor(user.id).await?;
    Ok(match setting {
        Some(setting) if setting.enabled => TwoFactorStatus {
            enabled: true,
            recovery_left: setting.recovery_left,
        },
        _ => TwoFactorStatus {
            enabled: false,
            recovery_left: 0,
        },
    })
}

/// Starts setting up two-factor sign-in after checking the user's password
/// (limited as signing in is, D-066):
/// a new secret, which takes effect once [`confirm_two_factor`] gets a code
/// made with it.
///
/// # Panics
/// If the blocking password check panics, which would be a bug; an
/// `otpauth` address is far below a QR code's capacity.
pub async fn start_two_factor(
    database: &Database,
    attempts: &Attempts,
    from: Option<ClientAddress>,
    user: &UserRecord,
    password: &str,
) -> Result<TwoFactorSetup, AuthError> {
    auth::check_current_password(database, attempts, from, user, password).await?;
    let secret = TotpSecret::generate();
    if !database
        .start_two_factor(user.id, secret.as_bytes())
        .await?
    {
        return Err(AuthError::TwoFactorOn);
    }
    let uri = secret.otpauth_uri(ISSUER, user.username.as_str());
    let qr_svg = QrCode::new(uri.as_bytes())
        .expect("an otpauth address fits in a QR code")
        .render::<Color<'_>>()
        .min_dimensions(200, 200)
        .build();
    Ok(TwoFactorSetup {
        key: secret.to_base32(),
        uri,
        qr_svg,
    })
}

/// Turns two-factor sign-in on with a code from the app just set up, and
/// returns the new recovery codes, shown this once. The user's other
/// sessions end, as when the password changes.
pub async fn confirm_two_factor(
    database: &Database,
    user: &UserRecord,
    code: &str,
    current_session: &SessionToken,
) -> Result<RecoveryCodes, AuthError> {
    let setting = match database.two_factor(user.id).await? {
        Some(setting) if setting.enabled => return Err(AuthError::TwoFactorOn),
        Some(setting) => setting,
        None => return Err(AuthError::TwoFactorOff),
    };
    let secret = stored_secret(&setting.secret);
    let Some(step) = secret.matching_step(code, step_at(SystemTime::now())) else {
        return Err(AuthError::WrongCode);
    };
    let (codes, hashes) = new_recovery_codes();
    if database
        .enable_two_factor(
            user.id,
            secret.as_bytes(),
            step,
            &hashes,
            &current_session.hash(),
        )
        .await?
    {
        Ok(codes)
    } else {
        Err(AuthError::WrongCode)
    }
}

/// New recovery codes, after checking the password (limited as signing in
/// is, D-066); the old ones stop working.
///
/// # Panics
/// If the blocking password check panics, which would be a bug.
pub async fn replace_recovery_codes(
    database: &Database,
    attempts: &Attempts,
    from: Option<ClientAddress>,
    user: &UserRecord,
    password: &str,
) -> Result<RecoveryCodes, AuthError> {
    auth::check_current_password(database, attempts, from, user, password).await?;
    let (codes, hashes) = new_recovery_codes();
    if database.replace_recovery_codes(user.id, &hashes).await? {
        Ok(codes)
    } else {
        Err(AuthError::TwoFactorOff)
    }
}

/// Turns two-factor sign-in off, after checking the password (limited as
/// signing in is, D-066).
///
/// # Panics
/// If the blocking password check panics, which would be a bug.
pub async fn turn_off_two_factor(
    database: &Database,
    attempts: &Attempts,
    from: Option<ClientAddress>,
    user: &UserRecord,
    password: &str,
) -> Result<(), AuthError> {
    auth::check_current_password(database, attempts, from, user, password).await?;
    if database.disable_two_factor(user.id).await? {
        Ok(())
    } else {
        Err(AuthError::TwoFactorOff)
    }
}

/// Whether `code` lets user `user_id` in, using it up if so: a code from
/// their app for a step not used before, or one of their unused recovery
/// codes.
pub(crate) async fn code_is_good(
    database: &Database,
    user_id: UserId,
    code: &str,
) -> Result<bool, DatabaseError> {
    if is_app_code(code) {
        let Some(setting) = database.two_factor(user_id).await? else {
            return Ok(false);
        };
        let secret = stored_secret(&setting.secret);
        return match secret.matching_step(code, step_at(SystemTime::now())) {
            Some(step) => database.use_totp_step(user_id, step).await,
            None => Ok(false),
        };
    }
    match recovery_code_hash(code) {
        Some(hash) => database.use_recovery_code(user_id, &hash).await,
        None => Ok(false),
    }
}

/// A secret as the database holds it.
///
/// # Panics
/// If it has the wrong length, which the table's CHECK constraint rules out.
fn stored_secret(bytes: &[u8]) -> TotpSecret {
    TotpSecret::from_bytes(bytes).expect("the user_totp CHECK keeps secrets 20 bytes long")
}

/// Fresh recovery codes and the hashes stored for them.
///
/// # Panics
/// Never: fresh codes are valid codes.
fn new_recovery_codes() -> (RecoveryCodes, Vec<[u8; 32]>) {
    let codes: Vec<String> = (0..RECOVERY_CODES)
        .map(|_| generate_recovery_code())
        .collect();
    let hashes = codes
        .iter()
        .map(|code| recovery_code_hash(code).expect("fresh codes are valid"))
        .collect();
    (RecoveryCodes { codes }, hashes)
}
