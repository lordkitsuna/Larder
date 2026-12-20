//! The `sessions` table. Sessions are found by the BLAKE3 hash of their token.

use std::time::Duration;

use larder_core::UserId;

use crate::database::Database;
use crate::database::DatabaseError;
use crate::users::UserRecord;
use crate::users::user_record;

impl Database {
    /// Records a session that expires after `lifetime` without use.
    pub async fn create_session(
        &self,
        token_hash: &[u8; 32],
        user_id: UserId,
        lifetime: Duration,
    ) -> Result<(), DatabaseError> {
        sqlx::query!(
            "INSERT INTO sessions (token_hash, user_id, expires_at)
             VALUES ($1, $2, now() + make_interval(secs => $3))",
            token_hash.as_slice(),
            user_id.get(),
            lifetime.as_secs_f64(),
        )
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// The user of an unexpired session. A session last used more than
    /// `touch_after` ago gets a fresh expiry (`lifetime` from now), so active
    /// users stay logged in without a write on every request.
    pub async fn session_user(
        &self,
        token_hash: &[u8; 32],
        lifetime: Duration,
        touch_after: Duration,
    ) -> Result<Option<UserRecord>, DatabaseError> {
        let row = sqlx::query!(
            r#"SELECT u.id, u.username, u.display_name, u.is_admin,
                      s.last_seen_at < now() - make_interval(secs => $2) AS "stale!"
               FROM sessions s JOIN users u ON u.id = s.user_id
               WHERE s.token_hash = $1 AND s.expires_at > now()"#,
            token_hash.as_slice(),
            touch_after.as_secs_f64(),
        )
        .fetch_optional(self.pool())
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        if row.stale {
            sqlx::query!(
                "UPDATE sessions
                 SET last_seen_at = now(), expires_at = now() + make_interval(secs => $2)
                 WHERE token_hash = $1",
                token_hash.as_slice(),
                lifetime.as_secs_f64(),
            )
            .execute(self.pool())
            .await?;
        }
        Ok(Some(user_record(
            row.id,
            &row.username,
            row.display_name,
            row.is_admin,
        )))
    }

    /// Ends a session; ending one that doesn't exist is not an error.
    pub async fn delete_session(&self, token_hash: &[u8; 32]) -> Result<(), DatabaseError> {
        sqlx::query!(
            "DELETE FROM sessions WHERE token_hash = $1",
            token_hash.as_slice()
        )
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Deletes expired sessions; returns how many.
    pub async fn delete_expired_sessions(&self) -> Result<u64, DatabaseError> {
        let result = sqlx::query!("DELETE FROM sessions WHERE expires_at <= now()")
            .execute(self.pool())
            .await?;
        Ok(result.rows_affected())
    }
}
