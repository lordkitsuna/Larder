//! The relying party's side of WebAuthn, for security keys as a second
//! sign-in step (D-071): checking what a key answers when it is added and
//! when it signs in. CBOR is read with `ciborium`, signatures checked with
//! `ring`. Attestation is not checked (the "none" policy): any key the
//! browser accepts may be added.

use ciborium::Value;
use ciborium::value::Integer;
use data_encoding::BASE64URL_NOPAD;
use ring::digest;
use ring::signature;

/// Bytes in a challenge.
pub const CHALLENGE_LEN: usize = 32;

/// The algorithms accepted (COSE ids), in order of preference: ES256,
/// EdDSA (Ed25519) and RS256.
pub const ALGORITHMS: [i64; 3] = [ES256, EDDSA, RS256];

const ES256: i64 = -7;
const EDDSA: i64 = -8;
const RS256: i64 = -257;

/// Longest credential id the specification allows.
pub const MAX_CREDENTIAL_ID: usize = 1023;

/// Longest client data accepted.
pub const MAX_CLIENT_DATA: usize = 4096;

/// Longest authenticator data or attestation object accepted.
pub const MAX_KEY_DATA: usize = 16 * 1024;

/// Longest signature accepted (an RSA signature of 8192 bits is 1024).
pub const MAX_SIGNATURE: usize = 1024;

/// Largest RSA modulus accepted: 8192 bits, `ring`'s own limit.
const MAX_RSA_MODULUS: usize = 1024;

/// Longest RSA exponent accepted.
const MAX_RSA_EXPONENT: usize = 8;

/// Authenticator data flags.
const USER_PRESENT: u8 = 0x01;
const ATTESTED_DATA: u8 = 0x40;

/// Why a key's answer was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    #[error("the security key's answer is malformed")]
    Malformed,
    /// For another challenge, ceremony or site.
    #[error("the security key answered another request")]
    WrongRequest,
    #[error("the security key uses an algorithm that is not supported")]
    Unsupported,
    #[error("the security key's signature does not match")]
    BadSignature,
    #[error("the security key was not touched")]
    NotPresent,
    /// The key's counter didn't go up: a copied key or a replayed answer.
    #[error("the security key's counter went back")]
    Replayed,
}

/// The site keys are bound to: its origin, and its host as the relying
/// party id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelyingParty {
    id: String,
    origin: String,
}

impl RelyingParty {
    /// The relying party of the site at `origin` (`scheme://host[:port]`),
    /// or `None` if that is not an origin.
    pub fn from_origin(origin: &str) -> Option<Self> {
        let rest = origin
            .strip_prefix("https://")
            .or_else(|| origin.strip_prefix("http://"))?;
        let host = rest.split(':').next().unwrap_or_default();
        let bad = |c: char| c.is_control() || matches!(c, '/' | '"' | '\\' | '[' | '@');
        if host.is_empty() || rest.contains(bad) {
            return None;
        }
        Some(Self {
            id: host.to_ascii_lowercase(),
            origin: origin.to_ascii_lowercase(),
        })
    }

    /// The relying party id: the site's host.
    pub fn id(&self) -> &str {
        &self.id
    }
}

/// A key that passed the checks when it was added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredKey {
    pub credential_id: Vec<u8>,
    /// Its public key, a COSE_Key.
    pub public_key: Vec<u8>,
    pub sign_count: u32,
}

/// Checks a new key's answer to `navigator.credentials.create()` for
/// `challenge`: its client data and its attestation object.
///
/// # Errors
/// [`KeyError`] for an answer that is malformed, for another request or
/// site, untouched, or with an unsupported algorithm.
pub fn check_registration(
    party: &RelyingParty,
    challenge: &[u8; CHALLENGE_LEN],
    client_data_json: &[u8],
    attestation_object: &[u8],
) -> Result<RegisteredKey, KeyError> {
    if client_data_json.len() > MAX_CLIENT_DATA || attestation_object.len() > MAX_KEY_DATA {
        return Err(KeyError::Malformed);
    }
    check_client_data(party, "webauthn.create", challenge, client_data_json)?;
    let attestation: Value =
        ciborium::from_reader(attestation_object).map_err(|_| KeyError::Malformed)?;
    let auth_data = attestation
        .as_map()
        .and_then(|entries| {
            entries
                .iter()
                .find(|(label, _)| label.as_text() == Some("authData"))
        })
        .and_then(|(_, value)| value.as_bytes())
        .ok_or(KeyError::Malformed)?;
    let data = AuthenticatorData::parse(auth_data)?;
    data.check(party)?;
    let credential = data.attested.ok_or(KeyError::Malformed)?;
    PublicKey::from_cose(&credential.key)?;
    let mut public_key = Vec::new();
    ciborium::into_writer(&credential.key, &mut public_key).map_err(|_| KeyError::Malformed)?;
    Ok(RegisteredKey {
        credential_id: credential.id,
        public_key,
        sign_count: data.sign_count,
    })
}

/// What a key answers to `navigator.credentials.get()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyAnswer {
    pub credential_id: Vec<u8>,
    pub client_data_json: Vec<u8>,
    pub authenticator_data: Vec<u8>,
    pub signature: Vec<u8>,
}

/// Checks a key's answer for `challenge` against its stored `public_key`
/// (a COSE_Key), and returns its signature counter.
///
/// # Errors
/// [`KeyError`] for an answer that is malformed, for another request or
/// site, untouched, or not signed by the key.
pub fn check_assertion(
    party: &RelyingParty,
    challenge: &[u8; CHALLENGE_LEN],
    public_key: &[u8],
    answer: &KeyAnswer,
) -> Result<u32, KeyError> {
    if answer.client_data_json.len() > MAX_CLIENT_DATA
        || answer.authenticator_data.len() > MAX_KEY_DATA
        || answer.signature.len() > MAX_SIGNATURE
    {
        return Err(KeyError::Malformed);
    }
    check_client_data(party, "webauthn.get", challenge, &answer.client_data_json)?;
    // Signing in carries no credential (and so no CBOR to read).
    if answer
        .authenticator_data
        .get(32)
        .is_some_and(|flags| flags & ATTESTED_DATA != 0)
    {
        return Err(KeyError::Malformed);
    }
    let data = AuthenticatorData::parse(&answer.authenticator_data)?;
    data.check(party)?;
    let key: Value = ciborium::from_reader(public_key).map_err(|_| KeyError::Malformed)?;
    let mut signed = answer.authenticator_data.clone();
    signed.extend_from_slice(digest::digest(&digest::SHA256, &answer.client_data_json).as_ref());
    PublicKey::from_cose(&key)?.verify(&signed, &answer.signature)?;
    Ok(data.sign_count)
}

/// Checks the client data with the specification's limited verification
/// algorithm (WebAuthn level 3, 5.8.1.3): browsers write `type`,
/// `challenge` and `origin` first, in that order, so the JSON must start
/// with exactly those; then `crossOrigin`, if present, must be `false`.
fn check_client_data(
    party: &RelyingParty,
    kind: &str,
    challenge: &[u8; CHALLENGE_LEN],
    json: &[u8],
) -> Result<(), KeyError> {
    let start = format!(
        r#"{{"type":"{kind}","challenge":"{}","origin":"{}""#,
        BASE64URL_NOPAD.encode(challenge),
        party.origin
    );
    let rest = json
        .strip_prefix(start.as_bytes())
        .ok_or(KeyError::WrongRequest)?;
    let cross_origin = br#","crossOrigin":"#;
    if rest == b"}"
        || rest.starts_with(br#","crossOrigin":false"#)
        || (rest.starts_with(b",") && !rest.starts_with(cross_origin))
    {
        Ok(())
    } else {
        Err(KeyError::WrongRequest)
    }
}

/// The parts of authenticator data checked here.
struct AuthenticatorData {
    rp_id_hash: Vec<u8>,
    flags: u8,
    sign_count: u32,
    /// The credential of a key being added.
    attested: Option<AttestedCredential>,
}

/// A credential in authenticator data.
struct AttestedCredential {
    id: Vec<u8>,
    /// A COSE_Key.
    key: Value,
}

impl AuthenticatorData {
    fn parse(bytes: &[u8]) -> Result<Self, KeyError> {
        let malformed = || KeyError::Malformed;
        let rp_id_hash = bytes.get(..32).ok_or_else(malformed)?.to_vec();
        let flags = *bytes.get(32).ok_or_else(malformed)?;
        let count = bytes.get(33..37).ok_or_else(malformed)?;
        let sign_count = u32::from_be_bytes(count.try_into().map_err(|_| malformed())?);
        let attested = if flags & ATTESTED_DATA == 0 {
            None
        } else {
            // AAGUID (16 bytes), the id's length (2), the id, the key.
            let rest = bytes.get(37..).ok_or_else(malformed)?;
            let length = rest.get(16..18).ok_or_else(malformed)?;
            let length = usize::from(u16::from_be_bytes(
                length.try_into().map_err(|_| malformed())?,
            ));
            if length == 0 || length > MAX_CREDENTIAL_ID {
                return Err(malformed());
            }
            let id = rest.get(18..18 + length).ok_or_else(malformed)?;
            let key_bytes = rest.get(18 + length..).ok_or_else(malformed)?;
            let key: Value = ciborium::from_reader(key_bytes).map_err(|_| malformed())?;
            Some(AttestedCredential {
                id: id.to_vec(),
                key,
            })
        };
        Ok(Self {
            rp_id_hash,
            flags,
            sign_count,
            attested,
        })
    }

    /// For this site, and the user touched the key.
    fn check(&self, party: &RelyingParty) -> Result<(), KeyError> {
        if self.rp_id_hash != digest::digest(&digest::SHA256, party.id.as_bytes()).as_ref() {
            return Err(KeyError::WrongRequest);
        }
        if self.flags & USER_PRESENT == 0 {
            return Err(KeyError::NotPresent);
        }
        Ok(())
    }
}

/// A public key of an accepted algorithm.
enum PublicKey {
    /// An uncompressed P-256 point.
    Es256(Vec<u8>),
    Ed25519(Vec<u8>),
    Rs256 {
        n: Vec<u8>,
        e: Vec<u8>,
    },
}

impl PublicKey {
    /// Reads a COSE_Key (RFC 9053).
    fn from_cose(key: &Value) -> Result<Self, KeyError> {
        let entries = key.as_map().ok_or(KeyError::Malformed)?;
        let field = |label: i64| {
            entries
                .iter()
                .find(|(key, _)| key.as_integer() == Some(Integer::from(label)))
                .map(|(_, value)| value)
        };
        let int = |label: i64| {
            field(label)
                .and_then(Value::as_integer)
                .and_then(|value| i64::try_from(value).ok())
        };
        let bytes = |label: i64, length: usize| {
            field(label)
                .and_then(Value::as_bytes)
                .filter(|bytes| bytes.len() == length)
                .ok_or(KeyError::Malformed)
        };
        // Labels: 1 key type, 3 algorithm, -1 curve (or RSA n), -2 x (or
        // RSA e), -3 y.
        match (int(1), int(3)) {
            (Some(2), Some(ES256)) if int(-1) == Some(1) => {
                let mut point = vec![0x04];
                point.extend_from_slice(bytes(-2, 32)?);
                point.extend_from_slice(bytes(-3, 32)?);
                Ok(Self::Es256(point))
            }
            (Some(1), Some(EDDSA)) if int(-1) == Some(6) => {
                Ok(Self::Ed25519(bytes(-2, 32)?.clone()))
            }
            (Some(3), Some(RS256)) => {
                let part = |label: i64| field(label).and_then(Value::as_bytes);
                match (part(-1), part(-2)) {
                    // 2048 to 8192 bits, as `ring` requires.
                    (Some(n), Some(e))
                        if (256..=MAX_RSA_MODULUS).contains(&n.len())
                            && (1..=MAX_RSA_EXPONENT).contains(&e.len()) =>
                    {
                        Ok(Self::Rs256 {
                            n: n.clone(),
                            e: e.clone(),
                        })
                    }
                    _ => Err(KeyError::Unsupported),
                }
            }
            _ => Err(KeyError::Unsupported),
        }
    }

    fn verify(&self, message: &[u8], signature: &[u8]) -> Result<(), KeyError> {
        match self {
            Self::Es256(point) => {
                signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, point)
                    .verify(message, signature)
            }
            Self::Ed25519(key) => signature::UnparsedPublicKey::new(&signature::ED25519, key)
                .verify(message, signature),
            Self::Rs256 { n, e } => signature::RsaPublicKeyComponents { n, e }.verify(
                &signature::RSA_PKCS1_2048_8192_SHA256,
                message,
                signature,
            ),
        }
        .map_err(|_| KeyError::BadSignature)
    }
}

#[cfg(test)]
mod tests {
    use ring::rand::SystemRandom;
    use ring::signature::EcdsaKeyPair;
    use ring::signature::Ed25519KeyPair;
    use ring::signature::KeyPair;

    use super::*;

    const ORIGIN: &str = "https://files.example.com";

    fn party() -> RelyingParty {
        RelyingParty::from_origin(ORIGIN).expect("an origin")
    }

    fn client_data(kind: &str, challenge: &[u8; 32], origin: &str, tail: &str) -> Vec<u8> {
        format!(
            r#"{{"type":"{kind}","challenge":"{}","origin":"{origin}"{tail}"#,
            BASE64URL_NOPAD.encode(challenge)
        )
        .into_bytes()
    }

    fn cose(pairs: Vec<(i64, Value)>) -> Value {
        Value::Map(
            pairs
                .into_iter()
                .map(|(label, value)| (Value::Integer(label.into()), value))
                .collect(),
        )
    }

    /// Authenticator data for `rp_id`, with `flags`, `count` and, when
    /// given, a credential being added.
    fn auth_data(rp_id: &str, flags: u8, count: u32, added: Option<(&[u8], &Value)>) -> Vec<u8> {
        let mut data = digest::digest(&digest::SHA256, rp_id.as_bytes())
            .as_ref()
            .to_vec();
        data.push(flags | if added.is_some() { ATTESTED_DATA } else { 0 });
        data.extend_from_slice(&count.to_be_bytes());
        if let Some((id, key)) = added {
            data.extend_from_slice(&[0; 16]);
            data.extend_from_slice(&u16::try_from(id.len()).expect("short").to_be_bytes());
            data.extend_from_slice(id);
            ciborium::into_writer(key, &mut data).expect("encodes");
        }
        data
    }

    fn attestation(auth_data: Vec<u8>) -> Vec<u8> {
        let object = Value::Map(vec![
            (Value::Text("fmt".into()), Value::Text("none".into())),
            (Value::Text("attStmt".into()), Value::Map(Vec::new())),
            (Value::Text("authData".into()), Value::Bytes(auth_data)),
        ]);
        let mut bytes = Vec::new();
        ciborium::into_writer(&object, &mut bytes).expect("encodes");
        bytes
    }

    /// Signs a message as a key does.
    type Signer = Box<dyn Fn(&[u8]) -> Vec<u8>>;

    /// A software key: its COSE public key and a signer.
    struct SoftKey {
        cose: Value,
        sign: Signer,
    }

    fn p256_key() -> SoftKey {
        let random = SystemRandom::new();
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&signature::ECDSA_P256_SHA256_ASN1_SIGNING, &random)
                .expect("a key");
        let pair = EcdsaKeyPair::from_pkcs8(
            &signature::ECDSA_P256_SHA256_ASN1_SIGNING,
            pkcs8.as_ref(),
            &random,
        )
        .expect("it reads");
        let point = pair.public_key().as_ref().to_vec();
        let cose = cose(vec![
            (1, Value::Integer(2.into())),
            (3, Value::Integer(ES256.into())),
            (-1, Value::Integer(1.into())),
            (-2, Value::Bytes(point[1..33].to_vec())),
            (-3, Value::Bytes(point[33..].to_vec())),
        ]);
        SoftKey {
            cose,
            sign: Box::new(move |message| {
                pair.sign(&SystemRandom::new(), message)
                    .expect("it signs")
                    .as_ref()
                    .to_vec()
            }),
        }
    }

    fn ed25519_key() -> SoftKey {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).expect("a key");
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("it reads");
        let cose = cose(vec![
            (1, Value::Integer(1.into())),
            (3, Value::Integer(EDDSA.into())),
            (-1, Value::Integer(6.into())),
            (-2, Value::Bytes(pair.public_key().as_ref().to_vec())),
        ]);
        SoftKey {
            cose,
            sign: Box::new(move |message| pair.sign(message).as_ref().to_vec()),
        }
    }

    /// Adds `key` and signs in with it, checking both answers.
    fn add_and_sign_in(key: &SoftKey) {
        let party = party();
        let challenge = [7; 32];
        let created = client_data(
            "webauthn.create",
            &challenge,
            ORIGIN,
            r#","crossOrigin":false}"#,
        );
        let data = auth_data(
            "files.example.com",
            USER_PRESENT,
            0,
            Some((b"key one", &key.cose)),
        );
        let added = check_registration(&party, &challenge, &created, &attestation(data))
            .expect("the key is added");
        assert_eq!(added.credential_id, b"key one");
        assert_eq!(added.sign_count, 0);

        let challenge = [9; 32];
        let authenticator_data = auth_data("files.example.com", USER_PRESENT, 5, None);
        let client_data_json = client_data("webauthn.get", &challenge, ORIGIN, "}");
        let mut signed = authenticator_data.clone();
        signed.extend_from_slice(digest::digest(&digest::SHA256, &client_data_json).as_ref());
        let answer = KeyAnswer {
            credential_id: b"key one".to_vec(),
            client_data_json,
            authenticator_data,
            signature: (key.sign)(&signed),
        };
        assert_eq!(
            check_assertion(&party, &challenge, &added.public_key, &answer),
            Ok(5)
        );

        // Anything changed after signing breaks the signature.
        let mut changed = answer.clone();
        changed.authenticator_data[33..37].copy_from_slice(&6_u32.to_be_bytes());
        assert_eq!(
            check_assertion(&party, &challenge, &added.public_key, &changed),
            Err(KeyError::BadSignature)
        );
        // Signing in carries no credential, and answers have a size limit.
        let mut attested = answer.clone();
        attested.authenticator_data[32] |= ATTESTED_DATA;
        assert_eq!(
            check_assertion(&party, &challenge, &added.public_key, &attested),
            Err(KeyError::Malformed)
        );
        let mut long = answer.clone();
        long.signature = vec![0; MAX_SIGNATURE + 1];
        assert_eq!(
            check_assertion(&party, &challenge, &added.public_key, &long),
            Err(KeyError::Malformed)
        );
        // Another challenge is another request.
        assert_eq!(
            check_assertion(&party, &[8; 32], &added.public_key, &answer),
            Err(KeyError::WrongRequest)
        );
    }

    #[test]
    fn es256_and_ed25519_keys_are_added_and_sign_in() {
        add_and_sign_in(&p256_key());
        add_and_sign_in(&ed25519_key());
    }

    #[test]
    fn rs256_keys_need_2048_bits() {
        let small = cose(vec![
            (1, Value::Integer(3.into())),
            (3, Value::Integer(RS256.into())),
            (-1, Value::Bytes(vec![0xff; 128])),
            (-2, Value::Bytes(vec![1, 0, 1])),
        ]);
        assert!(matches!(
            PublicKey::from_cose(&small),
            Err(KeyError::Unsupported)
        ));
        let large = cose(vec![
            (1, Value::Integer(3.into())),
            (3, Value::Integer(RS256.into())),
            (-1, Value::Bytes(vec![0xff; 256])),
            (-2, Value::Bytes(vec![1, 0, 1])),
        ]);
        let huge = cose(vec![
            (1, Value::Integer(3.into())),
            (3, Value::Integer(RS256.into())),
            (-1, Value::Bytes(vec![0xff; 1025])),
            (-2, Value::Bytes(vec![1, 0, 1])),
        ]);
        assert!(matches!(
            PublicKey::from_cose(&huge),
            Err(KeyError::Unsupported)
        ));
        let key = PublicKey::from_cose(&large).expect("2048 bits are accepted");
        assert_eq!(
            key.verify(b"message", &[0; 256]),
            Err(KeyError::BadSignature)
        );
    }

    #[test]
    fn answers_for_other_requests_or_sites_are_refused() {
        let party = party();
        let key = p256_key();
        let challenge = [7; 32];
        let good_data = || {
            auth_data(
                "files.example.com",
                USER_PRESENT,
                0,
                Some((b"id", &key.cose)),
            )
        };
        let refused = |client: Vec<u8>, data: Vec<u8>| {
            check_registration(&party, &challenge, &client, &attestation(data)).err()
        };
        let create =
            |origin: &str, tail: &str| client_data("webauthn.create", &challenge, origin, tail);
        // Another ceremony, origin, challenge, or a cross-origin frame.
        assert_eq!(
            refused(
                client_data("webauthn.get", &challenge, ORIGIN, "}"),
                good_data()
            ),
            Some(KeyError::WrongRequest)
        );
        assert_eq!(
            refused(create("https://evil.example", "}"), good_data()),
            Some(KeyError::WrongRequest)
        );
        assert_eq!(
            refused(create(&format!("{ORIGIN}.evil.example"), "}"), good_data()),
            Some(KeyError::WrongRequest),
            "the origin ends where the JSON string does"
        );
        assert_eq!(
            refused(
                client_data("webauthn.create", &[1; 32], ORIGIN, "}"),
                good_data()
            ),
            Some(KeyError::WrongRequest)
        );
        assert_eq!(
            refused(create(ORIGIN, r#","crossOrigin":true}"#), good_data()),
            Some(KeyError::WrongRequest)
        );
        // Other fields after the origin are fine.
        assert_eq!(
            refused(
                create(ORIGIN, r#","other_keys_can_be_added_here":"x"}"#),
                good_data()
            ),
            None
        );
        // Another site's key, an untouched key, a key without a credential.
        assert_eq!(
            refused(
                create(ORIGIN, "}"),
                auth_data("evil.example", USER_PRESENT, 0, Some((b"id", &key.cose)))
            ),
            Some(KeyError::WrongRequest)
        );
        assert_eq!(
            refused(
                create(ORIGIN, "}"),
                auth_data("files.example.com", 0, 0, Some((b"id", &key.cose)))
            ),
            Some(KeyError::NotPresent)
        );
        assert_eq!(
            refused(
                create(ORIGIN, "}"),
                auth_data("files.example.com", USER_PRESENT, 0, None)
            ),
            Some(KeyError::Malformed)
        );
        // Truncated data and garbage.
        let mut short = good_data();
        short.truncate(60);
        assert_eq!(
            refused(create(ORIGIN, "}"), short),
            Some(KeyError::Malformed)
        );
        assert_eq!(
            check_registration(&party, &challenge, &create(ORIGIN, "}"), b"\xff\x00").err(),
            Some(KeyError::Malformed)
        );
        // An unsupported algorithm.
        let other = cose(vec![
            (1, Value::Integer(2.into())),
            (3, Value::Integer((-35).into())),
        ]);
        assert_eq!(
            refused(
                create(ORIGIN, "}"),
                auth_data("files.example.com", USER_PRESENT, 0, Some((b"id", &other)))
            ),
            Some(KeyError::Unsupported)
        );
    }

    #[test]
    fn relying_parties_come_from_origins() {
        let party = RelyingParty::from_origin("http://localhost:3000").expect("an origin");
        assert_eq!(party.id(), "localhost");
        assert_eq!(
            RelyingParty::from_origin("https://Files.Example.com")
                .expect("an origin")
                .id(),
            "files.example.com"
        );
        for bad in [
            "files.example.com",
            "ftp://files.example.com",
            "https://",
            "https://a.example/path",
            "https://a\"b.example",
            "https://user@a.example",
        ] {
            assert_eq!(RelyingParty::from_origin(bad), None, "{bad}");
        }
    }
}
