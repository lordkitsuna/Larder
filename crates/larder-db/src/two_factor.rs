//! Two-factor sign-in (D-063): the `user_totp`, `recovery_codes` and
//! `login_challenges` tables. Every check that lets a code in is a single
//! conditional `UPDATE` or `DELETE`, so two requests can't both use one code.

use std::time::Duration;

use larder_core::UserId;

use crate::database::Database;
use crate::database::DatabaseError;
use crate::users::UserRecord;
use crate::users::user_record;

/// A user's two-factor setting.
#[derive(Clone, PartialEq, Eq)]
pub struct TwoFactorRecord {
    /// The shared secret.
    pub secret: Vec<u8>,
    /// Whether a code has confirmed the setup; until then sign-in ignores it.
    pub enabled: bool,
    /// Unused recovery codes.
    pub recovery_left: i64,
}

impl std::fmt::Debug for TwoFactorRecord {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TwoFactorRecord")
            .field("secret", &"redacted")
            .field("enabled", &self.enabled)
            .field("recovery_left", &self.recovery_left)
            .finish()
    }
}

impl Database {
    /// User `user_id`'s two-factor setting, if they have started one.
    pub async fn two_factor(
        &self,
        user_id: UserId,
    ) -> Result<Option<TwoFactorRecord>, DatabaseError> {
        let row = sqlx::query!(
            r#"SELECT t.secret, t.enabled_at IS NOT NULL AS "enabled!",
                      (SELECT count(*) FROM recovery_codes r
                       WHERE r.user_id = t.user_id AND r.used_at IS NULL) AS "recovery_left!"
               FROM user_totp t WHERE t.user_id = $1"#,
            user_id.get(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|row| TwoFactorRecord {
            secret: row.secret,
            enabled: row.enabled,
            recovery_left: row.recovery_left,
        }))
    }

    /// Starts setting up two-factor sign-in with `secret`, replacing an
    /// unconfirmed earlier start. `false` if it is already on.
    pub async fn start_two_factor(
        &self,
        user_id: UserId,
        secret: &[u8],
    ) -> Result<bool, DatabaseError> {
        let result = sqlx::query!(
            "INSERT INTO user_totp (user_id, secret) VALUES ($1, $2)
             ON CONFLICT (user_id) DO UPDATE
                 SET secret = EXCLUDED.secret, last_step = 0, created_at = now()
                 WHERE user_totp.enabled_at IS NULL",
            user_id.get(),
            secret,
        )
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Turns two-factor sign-in on with a code for time step `step` made
    /// with `secret`, gives the user the recovery codes `code_hashes` and
    /// ends their sessions except `keep_session`. `false` if the setup was
    /// not waiting, the step was used already, or a newer start replaced
    /// `secret` meanwhile (another tab).
    pub async fn enable_two_factor(
        &self,
        user_id: UserId,
        secret: &[u8],
        step: u64,
        code_hashes: &[[u8; 32]],
        keep_session: &[u8; 32],
    ) -> Result<bool, DatabaseError> {
        let step = step_value(step);
        let mut transaction = self.pool().begin().await?;
        let enabled = sqlx::query!(
            "UPDATE user_totp SET enabled_at = now(), last_step = $2
             WHERE user_id = $1 AND enabled_at IS NULL AND last_step < $2 AND secret = $3",
            user_id.get(),
            step,
            secret,
        )
        .execute(&mut *transaction)
        .await?;
        if enabled.rows_affected() != 1 {
            return Ok(false);
        }
        insert_recovery_codes(&mut transaction, user_id, code_hashes).await?;
        sqlx::query!(
            "DELETE FROM sessions WHERE user_id = $1 AND token_hash <> $2",
            user_id.get(),
            keep_session.as_slice(),
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// Replaces the user's recovery codes; `false` if two-factor sign-in is
    /// not on.
    pub async fn replace_recovery_codes(
        &self,
        user_id: UserId,
        code_hashes: &[[u8; 32]],
    ) -> Result<bool, DatabaseError> {
        let mut transaction = self.pool().begin().await?;
        // Locks the setting, so turning it off can't run in between.
        let on = sqlx::query_scalar!(
            "SELECT 1 FROM user_totp WHERE user_id = $1 AND enabled_at IS NOT NULL FOR UPDATE",
            user_id.get(),
        )
        .fetch_optional(&mut *transaction)
        .await?;
        if on.is_none() {
            return Ok(false);
        }
        insert_recovery_codes(&mut transaction, user_id, code_hashes).await?;
        transaction.commit().await?;
        Ok(true)
    }

    /// Records that a code for `step` was used: `false` if that step or a
    /// later one was used before (the code was replayed), or two-factor
    /// sign-in is not on.
    pub async fn use_totp_step(&self, user_id: UserId, step: u64) -> Result<bool, DatabaseError> {
        let result = sqlx::query!(
            "UPDATE user_totp SET last_step = $2
             WHERE user_id = $1 AND enabled_at IS NOT NULL AND last_step < $2",
            user_id.get(),
            step_value(step),
        )
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Uses up a recovery code: `false` if it is not one of the user's unused
    /// codes.
    pub async fn use_recovery_code(
        &self,
        user_id: UserId,
        code_hash: &[u8; 32],
    ) -> Result<bool, DatabaseError> {
        let result = sqlx::query!(
            "UPDATE recovery_codes SET used_at = now()
             WHERE user_id = $1 AND code_hash = $2 AND used_at IS NULL",
            user_id.get(),
            code_hash.as_slice(),
        )
        .execute(self.pool())
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Turns two-factor sign-in off (or drops an unfinished setup) with its
    /// recovery codes and security keys (D-071); `false` if there was
    /// nothing to turn off.
    pub async fn disable_two_factor(&self, user_id: UserId) -> Result<bool, DatabaseError> {
        let mut transaction = self.pool().begin().await?;
        let removed = sqlx::query!("DELETE FROM user_totp WHERE user_id = $1", user_id.get())
            .execute(&mut *transaction)
            .await?;
        sqlx::query!(
            "DELETE FROM recovery_codes WHERE user_id = $1",
            user_id.get()
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query!(
            "DELETE FROM security_keys WHERE user_id = $1",
            user_id.get()
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query!(
            "DELETE FROM key_registrations WHERE user_id = $1",
            user_id.get()
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(removed.rows_affected() == 1)
    }

    /// Records a sign-in waiting for its second step, which expires after
    /// `lifetime`. Expired ones are cleared on the way.
    pub async fn create_login_challenge(
        &self,
        token_hash: &[u8; 32],
        user_id: UserId,
        lifetime: Duration,
    ) -> Result<(), DatabaseError> {
        sqlx::query!("DELETE FROM login_challenges WHERE expires_at <= now()")
            .execute(self.pool())
            .await?;
        sqlx::query!(
            "INSERT INTO login_challenges (token_hash, user_id, expires_at)
             VALUES ($1, $2, now() + make_interval(secs => $3))",
            token_hash.as_slice(),
            user_id.get(),
            lifetime.as_secs_f64(),
        )
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// The user an unexpired sign-in challenge belongs to.
    pub async fn login_challenge_user(
        &self,
        token_hash: &[u8; 32],
    ) -> Result<Option<UserId>, DatabaseError> {
        let id = sqlx::query_scalar!(
            "SELECT user_id FROM login_challenges WHERE token_hash = $1 AND expires_at > now()",
            token_hash.as_slice(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(id.map(UserId::new))
    }

    /// Ends a sign-in challenge and starts the session `session_hash` in its
    /// place, in one transaction: a challenge starts one session at most.
    /// `None` if the challenge has expired or was used.
    pub async fn finish_login_challenge(
        &self,
        token_hash: &[u8; 32],
        session_hash: &[u8; 32],
        lifetime: Duration,
    ) -> Result<Option<UserRecord>, DatabaseError> {
        let mut transaction = self.pool().begin().await?;
        let id = sqlx::query_scalar!(
            "DELETE FROM login_challenges WHERE token_hash = $1 AND expires_at > now()
             RETURNING user_id",
            token_hash.as_slice(),
        )
        .fetch_optional(&mut *transaction)
        .await?;
        let Some(id) = id else {
            return Ok(None);
        };
        sqlx::query!(
            "INSERT INTO sessions (token_hash, user_id, expires_at)
             VALUES ($1, $2, now() + make_interval(secs => $3))",
            session_hash.as_slice(),
            id,
            lifetime.as_secs_f64(),
        )
        .execute(&mut *transaction)
        .await?;
        let row = sqlx::query!(
            "SELECT id, username, display_name, is_admin FROM users WHERE id = $1",
            id,
        )
        .fetch_one(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(Some(user_record(
            row.id,
            &row.username,
            row.display_name,
            row.is_admin,
        )))
    }

    /// Ends a sign-in challenge without a session (the visitor started over).
    pub async fn delete_login_challenge(&self, token_hash: &[u8; 32]) -> Result<(), DatabaseError> {
        sqlx::query!(
            "DELETE FROM login_challenges WHERE token_hash = $1",
            token_hash.as_slice()
        )
        .execute(self.pool())
        .await?;
        Ok(())
    }
}

/// A time step as the `bigint` column holds it. Steps are seconds since 1970
/// divided by 30, far below `i64::MAX`; a larger one is clamped, which only
/// makes later codes fail.
fn step_value(step: u64) -> i64 {
    i64::try_from(step).unwrap_or(i64::MAX)
}

/// Replaces the user's recovery codes with `code_hashes`.
async fn insert_recovery_codes(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    user_id: UserId,
    code_hashes: &[[u8; 32]],
) -> Result<(), DatabaseError> {
    sqlx::query!(
        "DELETE FROM recovery_codes WHERE user_id = $1",
        user_id.get()
    )
    .execute(&mut **transaction)
    .await?;
    let hashes: Vec<Vec<u8>> = code_hashes.iter().map(|hash| hash.to_vec()).collect();
    sqlx::query!(
        "INSERT INTO recovery_codes (user_id, code_hash) SELECT $1, unnest($2::bytea[])",
        user_id.get(),
        &hashes,
    )
    .execute(&mut **transaction)
    .await?;
    Ok(())
}
