//! Time-based one-time passwords (RFC 6238, the codes authenticator apps
//! show) and recovery codes, for two-factor sign-in (D-063).

use std::fmt;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use hmac::Hmac;
use sha1::Sha1;

/// Seconds a code is shown for, as every common authenticator app expects.
pub const STEP_SECONDS: u64 = 30;

/// Digits in a code.
pub const DIGITS: usize = 6;

/// Codes are the HOTP number modulo this: `10^DIGITS`.
const MODULUS: u32 = 10_u32.pow(DIGITS as u32);

/// Bytes of a secret: 160 bits, as RFC 4226 recommends for SHA-1.
const SECRET_BYTES: usize = 20;

/// Recovery codes made at a time.
pub const RECOVERY_CODES: usize = 10;

/// Letters of a recovery code, without the dash shown in the middle. Each is
/// one of 32, so a code holds 50 random bits.
const RECOVERY_LENGTH: usize = 10;

/// Lowercase letters and digits without `0`, `1`, `l` and `o`, which are easy
/// to misread.
const RECOVERY_ALPHABET: &[u8; 32] = b"23456789abcdefghijkmnpqrstuvwxyz";

/// The secret an authenticator app and the server share.
#[derive(Clone, PartialEq, Eq)]
pub struct TotpSecret([u8; SECRET_BYTES]);

impl fmt::Debug for TotpSecret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("TotpSecret(redacted)")
    }
}

impl TotpSecret {
    /// A fresh secret from the operating system's random source.
    ///
    /// # Panics
    /// If the OS random source fails, which leaves no safe way to continue.
    pub fn generate() -> Self {
        let mut bytes = [0_u8; SECRET_BYTES];
        getrandom::fill(&mut bytes).expect("the OS random number generator must work");
        Self(bytes)
    }

    /// The secret as stored; `None` unless `bytes` has the right length.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        bytes.try_into().ok().map(Self)
    }

    /// The secret from its base32 form ([`Self::to_base32`]), with any
    /// spaces and in either case, as an app shows it; `None` if it is not
    /// one.
    pub fn from_base32(key: &str) -> Option<Self> {
        let key: String = key
            .chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| c.to_ascii_uppercase())
            .collect();
        let bytes = data_encoding::BASE32_NOPAD.decode(key.as_bytes()).ok()?;
        Self::from_bytes(&bytes)
    }

    /// What the database stores.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Base32 without padding, as typed into an app by hand.
    pub fn to_base32(&self) -> String {
        data_encoding::BASE32_NOPAD.encode(&self.0)
    }

    /// The `otpauth://` address a QR code carries. `account` is a username,
    /// whose characters (`a-z0-9._-`) need no escaping.
    pub fn otpauth_uri(&self, issuer: &str, account: &str) -> String {
        format!(
            "otpauth://totp/{issuer}:{account}?secret={}&issuer={issuer}&algorithm=SHA1&digits={DIGITS}&period={STEP_SECONDS}",
            self.to_base32()
        )
    }

    /// The code for time step `step` (HOTP, RFC 4226, with the step as the
    /// counter).
    ///
    /// # Panics
    /// Never: HMAC takes keys of any length.
    pub fn code_at(&self, step: u64) -> String {
        use hmac::KeyInit;
        use hmac::Mac;

        let mut mac = <Hmac<Sha1> as KeyInit>::new_from_slice(&self.0)
            .expect("HMAC takes keys of any length");
        mac.update(&step.to_be_bytes());
        let digest = mac.finalize().into_bytes();
        // Dynamic truncation: the low four bits of the last byte pick where
        // the 31-bit number starts.
        let offset = usize::from(digest[digest.len() - 1] & 0x0f);
        let number = u32::from_be_bytes([
            digest[offset] & 0x7f,
            digest[offset + 1],
            digest[offset + 2],
            digest[offset + 3],
        ]);
        format!("{:0DIGITS$}", number % MODULUS)
    }

    /// The step `code` belongs to, if it is the code of the step before
    /// `now`, of `now` or of the one after (allowing for clocks a little
    /// apart and for typing time).
    pub fn matching_step(&self, code: &str, now: u64) -> Option<u64> {
        let code = normalized_code(code)?;
        [now.saturating_sub(1), now, now.saturating_add(1)]
            .into_iter()
            .find(|&step| self.code_at(step) == code)
    }
}

/// The time step at `time`.
pub fn step_at(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() / STEP_SECONDS)
}

/// `code` without spaces, if it is six digits.
fn normalized_code(code: &str) -> Option<String> {
    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    (code.len() == DIGITS && code.bytes().all(|byte| byte.is_ascii_digit())).then_some(code)
}

/// Whether `code` looks like an app's code rather than a recovery code.
pub fn is_app_code(code: &str) -> bool {
    normalized_code(code).is_some()
}

/// A fresh recovery code, shown as `xxxxx-xxxxx`.
///
/// # Panics
/// If the OS random source fails, which leaves no safe way to continue.
pub fn generate_recovery_code() -> String {
    let mut bytes = [0_u8; RECOVERY_LENGTH];
    getrandom::fill(&mut bytes).expect("the OS random number generator must work");
    // 256 is a multiple of 32, so every letter is equally likely.
    let letters: String = bytes
        .iter()
        .map(|byte| char::from(RECOVERY_ALPHABET[usize::from(byte % 32)]))
        .collect();
    let (first, second) = letters.split_at(RECOVERY_LENGTH / 2);
    format!("{first}-{second}")
}

/// What the database stores for a recovery code: the BLAKE3 hash of its
/// letters, lowercase, without dashes or spaces. The codes are random, so a
/// fast hash is enough. `None` if `code` can't be one.
pub fn recovery_code_hash(code: &str) -> Option<[u8; 32]> {
    let letters: String = code
        .chars()
        .filter(|c| *c != '-' && !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let valid = letters.len() == RECOVERY_LENGTH
        && letters
            .bytes()
            .all(|byte| RECOVERY_ALPHABET.contains(&byte));
    valid.then(|| *blake3::hash(letters.as_bytes()).as_bytes())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn rfc_secret() -> TotpSecret {
        TotpSecret::from_bytes(b"12345678901234567890").expect("20 bytes")
    }

    #[test]
    fn codes_match_rfc_6238() {
        // RFC 6238 appendix B, SHA-1, the last six of its eight digits.
        let secret = rfc_secret();
        for (seconds, code) in [
            (59, "287082"),
            (1_111_111_109, "081804"),
            (1_111_111_111, "050471"),
            (1_234_567_890, "005924"),
            (2_000_000_000, "279037"),
            (20_000_000_000, "353130"),
        ] {
            let step = step_at(UNIX_EPOCH + Duration::from_secs(seconds));
            assert_eq!(secret.code_at(step), code, "at {seconds} s");
        }
        assert_eq!(
            secret.to_base32(),
            "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ",
            "the RFC secret in base32"
        );
    }

    #[test]
    fn codes_of_neighbouring_steps_match() {
        let secret = rfc_secret();
        let now = 1_000;
        for step in [999, 1_000, 1_001] {
            let code = secret.code_at(step);
            assert_eq!(secret.matching_step(&code, now), Some(step), "step {step}");
        }
        for step in [998, 1_002] {
            assert_eq!(
                secret.matching_step(&secret.code_at(step), now),
                None,
                "step {step}"
            );
        }
        let spaced = format!(
            "{} {}",
            &secret.code_at(now)[..3],
            &secret.code_at(now)[3..]
        );
        assert_eq!(
            secret.matching_step(&spaced, now),
            Some(now),
            "spaces are ignored"
        );
        assert_eq!(secret.matching_step("12345", now), None, "too short");
        assert_eq!(secret.matching_step("12345a", now), None, "not digits");
    }

    #[test]
    fn recovery_codes_are_read_loosely() {
        let code = generate_recovery_code();
        assert_eq!(code.len(), RECOVERY_LENGTH + 1, "{code}");
        assert_eq!(code.as_bytes()[5], b'-', "{code}");
        let hash = recovery_code_hash(&code).expect("a fresh code is valid");
        let typed = format!(" {} ", code.replace('-', "").to_uppercase());
        assert_eq!(
            recovery_code_hash(&typed),
            Some(hash),
            "case, dashes and spaces"
        );
        assert_eq!(
            recovery_code_hash("abcde-fghi0"),
            None,
            "0 is not in the alphabet"
        );
        assert_eq!(recovery_code_hash("abcde"), None, "too short");
        assert!(!is_app_code(&code), "{code}");
        assert!(is_app_code("123 456"), "an app code");
    }

    #[test]
    fn secrets_round_trip_and_stay_out_of_logs() {
        let secret = TotpSecret::generate();
        assert_eq!(
            TotpSecret::from_bytes(secret.as_bytes()),
            Some(secret.clone()),
            "round trip"
        );
        assert_eq!(TotpSecret::from_bytes(&[0; 19]), None, "wrong length");
        let shown = secret.to_base32().to_lowercase();
        let (first, rest) = shown.split_at(4);
        assert_eq!(
            TotpSecret::from_base32(&format!("{first} {rest}")),
            Some(secret.clone()),
            "the key as shown"
        );
        assert_eq!(TotpSecret::from_base32("not base32!"), None, "not a key");
        assert_eq!(
            format!("{secret:?}"),
            "TotpSecret(redacted)",
            "no secret in Debug"
        );
        let uri = secret.otpauth_uri("Larder", "ada");
        assert!(
            uri.starts_with("otpauth://totp/Larder:ada?secret=") && uri.ends_with("&period=30"),
            "{uri}"
        );
    }
}
