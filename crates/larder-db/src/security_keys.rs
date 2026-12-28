//! Security keys as a second sign-in step (D-071): the `security_keys` and
//! `key_registrations` tables and the key challenge of `login_challenges`.
//! Each challenge is taken by one `DELETE` or `UPDATE`, so it is used once.

use std::time::Duration;

use larder_core::SecurityKeyId;
use larder_core::UserId;

use crate::database::Database;
use crate::database::DatabaseError;

/// A user's security key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityKeyRecord {
    pub id: SecurityKeyId,
    pub name: String,
    pub credential_id: Vec<u8>,
    /// A COSE_Key.
    pub public_key: Vec<u8>,
    pub sign_count: i64,
    /// Seconds since 1970.
    pub created_at: i64,
    /// Seconds since 1970; `None` until it signs someone in.
    pub last_used_at: Option<i64>,
}

/// A key to add.
#[derive(Debug, Clone, Copy)]
pub struct NewSecurityKey<'a> {
    pub name: &'a str,
    pub credential_id: &'a [u8],
    pub public_key: &'a [u8],
    pub sign_count: i64,
}

/// Most security keys a user may have.
pub const MAX_SECURITY_KEYS: i64 = 20;

/// The challenge of a sign-in's key step, and whose sign-in it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyChallenge {
    pub user_id: UserId,
    pub challenge: [u8; 32],
}

/// What became of a key to add.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddedKey {
    Added,
    /// The user has this key already.
    Taken,
    /// The user has [`MAX_SECURITY_KEYS`] already.
    TooMany,
    /// Two-factor sign-in is off: keys only come beside the app.
    TwoFactorOff,
}

impl Database {
    /// User `user_id`'s security keys, oldest first.
    pub async fn security_keys(
        &self,
        user_id: UserId,
    ) -> Result<Vec<SecurityKeyRecord>, DatabaseError> {
        let rows = sqlx::query!(
            r#"SELECT id, name, credential_id, public_key, sign_count,
                      extract(epoch FROM created_at)::bigint AS "created_at!",
                      extract(epoch FROM last_used_at)::bigint AS last_used_at
               FROM security_keys WHERE user_id = $1 ORDER BY id"#,
            user_id.get(),
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| SecurityKeyRecord {
                id: SecurityKeyId::new(row.id),
                name: row.name,
                credential_id: row.credential_id,
                public_key: row.public_key,
                sign_count: row.sign_count,
                created_at: row.created_at,
                last_used_at: row.last_used_at,
            })
            .collect())
    }

    /// Records the challenge a key being added for `user_id` must sign,
    /// replacing an earlier one; it expires after `lifetime`.
    pub async fn start_key_registration(
        &self,
        user_id: UserId,
        challenge: &[u8; 32],
        lifetime: Duration,
    ) -> Result<(), DatabaseError> {
        sqlx::query!(
            "INSERT INTO key_registrations (user_id, challenge, expires_at)
             VALUES ($1, $2, now() + make_interval(secs => $3))
             ON CONFLICT (user_id) DO UPDATE
             SET challenge = EXCLUDED.challenge, expires_at = EXCLUDED.expires_at",
            user_id.get(),
            challenge.as_slice(),
            lifetime.as_secs_f64(),
        )
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Takes the unexpired challenge of a key being added for `user_id`:
    /// it works once.
    ///
    /// # Panics
    /// If a stored challenge isn't 32 bytes, which the table's CHECK rules
    /// out.
    pub async fn take_key_registration(
        &self,
        user_id: UserId,
    ) -> Result<Option<[u8; 32]>, DatabaseError> {
        let challenge = sqlx::query_scalar!(
            "DELETE FROM key_registrations WHERE user_id = $1 AND expires_at > now()
             RETURNING challenge",
            user_id.get(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(challenge.map(|challenge| {
            challenge
                .try_into()
                .expect("the key_registrations CHECK keeps challenges 32 bytes long")
        }))
    }

    /// Adds `key` for `user_id` if two-factor sign-in is on for them and
    /// they have fewer than [`MAX_SECURITY_KEYS`]. The setting's row is
    /// locked meanwhile, so turning it off can't leave the key behind.
    pub async fn add_security_key(
        &self,
        user_id: UserId,
        key: NewSecurityKey<'_>,
    ) -> Result<AddedKey, DatabaseError> {
        let mut transaction = self.pool().begin().await?;
        let on = sqlx::query_scalar!(
            r#"SELECT enabled_at IS NOT NULL AS "on!" FROM user_totp
               WHERE user_id = $1 FOR SHARE"#,
            user_id.get(),
        )
        .fetch_optional(&mut *transaction)
        .await?;
        if on != Some(true) {
            return Ok(AddedKey::TwoFactorOff);
        }
        // The setting's row lock also keeps two additions from both
        // passing this count.
        let count = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM security_keys WHERE user_id = $1"#,
            user_id.get(),
        )
        .fetch_one(&mut *transaction)
        .await?;
        if count >= MAX_SECURITY_KEYS {
            return Ok(AddedKey::TooMany);
        }
        let added = sqlx::query!(
            "INSERT INTO security_keys (user_id, name, credential_id, public_key, sign_count)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (user_id, credential_id) DO NOTHING",
            user_id.get(),
            key.name,
            key.credential_id,
            key.public_key,
            key.sign_count,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(if added.rows_affected() == 1 {
            AddedKey::Added
        } else {
            AddedKey::Taken
        })
    }

    /// Removes user `user_id`'s key `id`; `false` if they have no such key.
    pub async fn delete_security_key(
        &self,
        user_id: UserId,
        id: SecurityKeyId,
    ) -> Result<bool, DatabaseError> {
        let deleted = sqlx::query!(
            "DELETE FROM security_keys WHERE id = $1 AND user_id = $2",
            id.get(),
            user_id.get(),
        )
        .execute(self.pool())
        .await?;
        Ok(deleted.rows_affected() == 1)
    }

    /// Records the challenge a key must sign to finish the sign-in
    /// `token_hash`, replacing an earlier one. The user it is for, or `None`
    /// if the sign-in has expired or was used.
    pub async fn set_key_challenge(
        &self,
        token_hash: &[u8; 32],
        challenge: &[u8; 32],
    ) -> Result<Option<UserId>, DatabaseError> {
        let id = sqlx::query_scalar!(
            "UPDATE login_challenges SET key_challenge = $2
             WHERE token_hash = $1 AND expires_at > now()
             RETURNING user_id",
            token_hash.as_slice(),
            challenge.as_slice(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(id.map(UserId::new))
    }

    /// Takes the key challenge of the unexpired sign-in `token_hash`: the
    /// user and the challenge, which works once.
    ///
    /// # Panics
    /// If a stored challenge isn't 32 bytes, which the table's CHECK rules
    /// out.
    pub async fn take_key_challenge(
        &self,
        token_hash: &[u8; 32],
    ) -> Result<Option<KeyChallenge>, DatabaseError> {
        let row = sqlx::query!(
            r#"WITH old AS (
                   SELECT token_hash, key_challenge FROM login_challenges
                   WHERE token_hash = $1 AND expires_at > now() AND key_challenge IS NOT NULL
                   FOR UPDATE
               )
               UPDATE login_challenges l SET key_challenge = NULL
               FROM old WHERE l.token_hash = old.token_hash
               RETURNING l.user_id, old.key_challenge AS "challenge!""#,
            token_hash.as_slice(),
        )
        .fetch_optional(self.pool())
        .await?;
        Ok(row.map(|row| KeyChallenge {
            user_id: UserId::new(row.user_id),
            challenge: row
                .challenge
                .try_into()
                .expect("the login_challenges CHECK keeps key challenges 32 bytes long"),
        }))
    }

    /// Records that user `user_id`'s key `id` signed with counter
    /// `sign_count`. `false` if the counter didn't go up (a copied key, or
    /// a signature used again), unless the key keeps no counter (0 before
    /// and now).
    pub async fn use_security_key(
        &self,
        user_id: UserId,
        id: SecurityKeyId,
        sign_count: i64,
    ) -> Result<bool, DatabaseError> {
        let used = sqlx::query!(
            "UPDATE security_keys SET sign_count = $3, last_used_at = now()
             WHERE id = $1 AND user_id = $2
               AND (sign_count < $3 OR (sign_count = 0 AND $3 = 0))",
            id.get(),
            user_id.get(),
            sign_count,
        )
        .execute(self.pool())
        .await?;
        Ok(used.rows_affected() == 1)
    }
}
