//! Password hashing with Argon2id (D-014).

use argon2::Argon2;
use argon2::PasswordHash;
use argon2::PasswordHasher;
use argon2::PasswordVerifier;

/// Shortest accepted password, in characters (NIST SP 800-63B minimum).
pub const MIN_PASSWORD_LENGTH: usize = 8;
/// Longest accepted password, in bytes: bounds the work an attacker can force.
pub const MAX_PASSWORD_LENGTH: usize = 1024;

/// Argon2id PHC string for `password` with a fresh random salt and the crate's
/// defaults (m = 19 MiB, t = 2, p = 1: OWASP's recommendation). Takes tens of
/// milliseconds of CPU: call from a blocking thread.
pub(crate) fn hash_password(password: &str) -> String {
    Argon2::default()
        .hash_password(password.as_bytes())
        .expect("Argon2 with default parameters and an OS-random salt cannot fail")
        .to_string()
}

/// Whether `password` matches `hash`. A malformed hash counts as a mismatch
/// (and is logged). Blocking, like [`hash_password`].
pub(crate) fn verify_password(password: &str, hash: &str) -> bool {
    match PasswordHash::new(hash) {
        Ok(parsed) => Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok(),
        Err(error) => {
            tracing::error!("stored password hash is malformed: {error}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_verifies_only_the_right_password() {
        let hash = hash_password("correct horse");
        assert!(hash.starts_with("$argon2id$"), "unexpected format: {hash}");
        assert!(
            verify_password("correct horse", &hash),
            "right password must verify"
        );
        assert!(
            !verify_password("wrong horse", &hash),
            "wrong password must not verify"
        );
    }

    #[test]
    fn same_password_gets_different_salts() {
        assert_ne!(
            hash_password("same"),
            hash_password("same"),
            "salts must differ"
        );
    }

    #[test]
    fn malformed_hash_never_verifies() {
        assert!(
            !verify_password("anything", "not a hash"),
            "garbage must not verify"
        );
    }
}
