//! Security keys as a second sign-in step against a real database (D-071),
//! with a software key made here. Run with `--features db-tests` and
//! `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use std::time::SystemTime;

use ciborium::Value;
use data_encoding::BASE64URL_NOPAD;
use larder_core::Role;
use larder_db::Database;
use larder_service::Attempts;
use larder_service::AuthError;
use larder_service::KeyAnswer;
use larder_service::KeyError;
use larder_service::SessionToken;
use larder_service::SignIn;
use larder_service::TotpSecret;
use larder_service::UserRecord;
use ring::digest;
use ring::rand::SystemRandom;
use ring::signature;
use ring::signature::EcdsaKeyPair;
use ring::signature::KeyPair;
use sqlx::PgPool;

const ORIGIN: &str = "http://localhost:3000";

/// A security key in software: one ES256 credential.
struct SoftKey {
    pair: EcdsaKeyPair,
    id: Vec<u8>,
}

impl SoftKey {
    fn new(id: &[u8]) -> Self {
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
        Self {
            pair,
            id: id.to_vec(),
        }
    }

    /// Authenticator data for `rp_id`: touched, counter `count`, and with
    /// the credential when it is being added.
    fn auth_data(&self, rp_id: &str, count: u32, adding: bool) -> Vec<u8> {
        let mut data = digest::digest(&digest::SHA256, rp_id.as_bytes())
            .as_ref()
            .to_vec();
        data.push(if adding { 0x41 } else { 0x01 });
        data.extend_from_slice(&count.to_be_bytes());
        if adding {
            let point = self.pair.public_key().as_ref();
            let key = Value::Map(vec![
                (Value::Integer(1.into()), Value::Integer(2.into())),
                (Value::Integer(3.into()), Value::Integer((-7).into())),
                (Value::Integer((-1).into()), Value::Integer(1.into())),
                (
                    Value::Integer((-2).into()),
                    Value::Bytes(point[1..33].to_vec()),
                ),
                (
                    Value::Integer((-3).into()),
                    Value::Bytes(point[33..].to_vec()),
                ),
            ]);
            data.extend_from_slice(&[0; 16]);
            data.extend_from_slice(&u16::try_from(self.id.len()).expect("short").to_be_bytes());
            data.extend_from_slice(&self.id);
            ciborium::into_writer(&key, &mut data).expect("encodes");
        }
        data
    }

    /// The client data JSON and attestation object a browser sends for
    /// adding this key.
    fn attest(&self, options: &larder_service::KeyRegistrationOptions) -> (Vec<u8>, Vec<u8>) {
        let object = Value::Map(vec![
            (Value::Text("fmt".into()), Value::Text("none".into())),
            (Value::Text("attStmt".into()), Value::Map(Vec::new())),
            (
                Value::Text("authData".into()),
                Value::Bytes(self.auth_data(&options.rp_id, 0, true)),
            ),
        ]);
        let mut attestation = Vec::new();
        ciborium::into_writer(&object, &mut attestation).expect("encodes");
        (
            client_data("webauthn.create", &options.challenge),
            attestation,
        )
    }

    /// The key's answer to a sign-in with `options`, counter `count`.
    fn sign(&self, options: &larder_service::KeySignInOptions, count: u32) -> KeyAnswer {
        let authenticator_data = self.auth_data(&options.rp_id, count, false);
        let client_data_json = client_data("webauthn.get", &options.challenge);
        let mut signed = authenticator_data.clone();
        signed.extend_from_slice(digest::digest(&digest::SHA256, &client_data_json).as_ref());
        KeyAnswer {
            credential_id: self.id.clone(),
            client_data_json,
            authenticator_data,
            signature: self
                .pair
                .sign(&SystemRandom::new(), &signed)
                .expect("it signs")
                .as_ref()
                .to_vec(),
        }
    }
}

fn client_data(kind: &str, challenge: &[u8; 32]) -> Vec<u8> {
    format!(
        r#"{{"type":"{kind}","challenge":"{}","origin":"{ORIGIN}","crossOrigin":false}}"#,
        BASE64URL_NOPAD.encode(challenge)
    )
    .into_bytes()
}

async fn user(database: &Database, name: &str) -> UserRecord {
    let username = name.parse().expect("test usernames are valid");
    larder_service::create_user(database, &username, "", "long enough", Role::Member)
        .await
        .expect("created");
    larder_service::log_in(database, name, "long enough")
        .await
        .expect("the password is right")
        .into_session()
        .expect("no second step")
        .1
}

/// Turns two-factor sign-in on for `user` with the app.
async fn turn_on_two_factor(database: &Database, user: &UserRecord) {
    larder_service::start_two_factor(database, &Attempts::default(), None, user, "long enough")
        .await
        .expect("started");
    let setting = database
        .two_factor(user.id)
        .await
        .expect("read")
        .expect("set up");
    let secret = TotpSecret::from_bytes(&setting.secret).expect("20 bytes");
    let code = secret.code_at(larder_service::step_at(SystemTime::now()));
    larder_service::confirm_two_factor(database, user, &code, &SessionToken::generate())
        .await
        .expect("confirmed");
}

/// The challenge after the password; the account must need a second step.
async fn challenge(database: &Database, name: &str) -> SessionToken {
    match larder_service::log_in(database, name, "long enough")
        .await
        .expect("the password is right")
    {
        SignIn::NeedsCode(challenge) => challenge,
        SignIn::Done(..) => panic!("{name} should need a second step"),
    }
}

/// Adds `key` for `user` under `name`.
async fn add_key(
    database: &Database,
    user: &UserRecord,
    key: &SoftKey,
    name: &str,
) -> Result<(), AuthError> {
    let options = larder_service::start_key_registration(
        database,
        &Attempts::default(),
        None,
        user,
        "long enough",
        ORIGIN,
    )
    .await?;
    let (client, attestation) = key.attest(&options);
    larder_service::finish_key_registration(database, user, ORIGIN, name, &client, &attestation)
        .await
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn keys_are_added_beside_the_app(pool: PgPool) {
    let database = Database::from_pool(pool);
    let ada = user(&database, "ada").await;
    let key = SoftKey::new(b"ada's key");

    // Only beside the app, and with the password.
    assert!(matches!(
        add_key(&database, &ada, &key, "Blue key").await,
        Err(AuthError::TwoFactorOff)
    ));
    turn_on_two_factor(&database, &ada).await;
    assert!(matches!(
        larder_service::start_key_registration(
            &database,
            &Attempts::default(),
            None,
            &ada,
            "wrong password",
            ORIGIN,
        )
        .await,
        Err(AuthError::InvalidCredentials)
    ));

    let options = larder_service::start_key_registration(
        &database,
        &Attempts::default(),
        None,
        &ada,
        "long enough",
        ORIGIN,
    )
    .await
    .expect("started");
    assert_eq!(options.rp_id, "localhost");
    assert_eq!(options.user_name, "ada");
    assert_eq!(options.algorithms, [-7, -8, -257]);
    assert!(options.exclude.is_empty());
    let (client, attestation) = key.attest(&options);
    assert!(matches!(
        larder_service::finish_key_registration(
            &database,
            &ada,
            ORIGIN,
            " ",
            &client,
            &attestation
        )
        .await,
        Err(AuthError::KeyName)
    ));
    larder_service::finish_key_registration(
        &database,
        &ada,
        ORIGIN,
        " Blue key ",
        &client,
        &attestation,
    )
    .await
    .expect("added");
    // The challenge worked once.
    assert!(matches!(
        larder_service::finish_key_registration(
            &database,
            &ada,
            ORIGIN,
            "Again",
            &client,
            &attestation
        )
        .await,
        Err(AuthError::KeyRequestExpired)
    ));
    let keys = larder_service::security_keys(&database, &ada)
        .await
        .expect("listed");
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].name, "Blue key");
    assert_eq!(keys[0].last_used_at, None);

    // The same key again is refused, and listed for the browser to skip.
    assert!(matches!(
        add_key(&database, &ada, &key, "Blue key").await,
        Err(AuthError::KeyTaken)
    ));
    let options = larder_service::start_key_registration(
        &database,
        &Attempts::default(),
        None,
        &ada,
        "long enough",
        ORIGIN,
    )
    .await
    .expect("started");
    assert_eq!(options.exclude, std::slice::from_ref(&key.id));
    // An answer for another site.
    let (client, attestation) = key.attest(&options);
    assert!(matches!(
        larder_service::finish_key_registration(
            &database,
            &ada,
            "https://evil.example",
            "Evil",
            &client,
            &attestation
        )
        .await,
        Err(AuthError::Key(KeyError::WrongRequest))
    ));

    // At most 20 keys.
    for number in 1..larder_db::MAX_SECURITY_KEYS {
        let id = format!("key {number}");
        let added = database
            .add_security_key(
                ada.id,
                larder_db::NewSecurityKey {
                    name: "Spare",
                    credential_id: id.as_bytes(),
                    public_key: b"\xa0",
                    sign_count: 0,
                },
            )
            .await
            .expect("added");
        assert_eq!(added, larder_db::AddedKey::Added);
    }
    assert!(matches!(
        add_key(&database, &ada, &SoftKey::new(b"one too many"), "Red key").await,
        Err(AuthError::TooManyKeys)
    ));

    // Others can't remove it; turning two-factor off removes it.
    let bob = user(&database, "bob").await;
    assert!(matches!(
        larder_service::delete_security_key(&database, &bob, keys[0].id).await,
        Err(AuthError::NoSuchKey)
    ));
    larder_service::turn_off_two_factor(&database, &Attempts::default(), None, &ada, "long enough")
        .await
        .expect("turned off");
    assert!(
        larder_service::security_keys(&database, &ada)
            .await
            .expect("listed")
            .is_empty()
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn a_key_finishes_the_sign_in_once(pool: PgPool) {
    let database = Database::from_pool(pool);
    let attempts = Attempts::default();
    let ada = user(&database, "ada").await;
    turn_on_two_factor(&database, &ada).await;
    let waiting = challenge(&database, "ada").await;
    assert!(
        !larder_service::sign_in_has_keys(&database, &waiting)
            .await
            .expect("checked")
    );
    assert!(matches!(
        larder_service::start_key_sign_in(&database, &waiting, ORIGIN).await,
        Err(AuthError::NoKeys)
    ));
    let key = SoftKey::new(b"ada's key");
    add_key(&database, &ada, &key, "Blue key")
        .await
        .expect("added");
    assert!(
        larder_service::sign_in_has_keys(&database, &waiting)
            .await
            .expect("checked")
    );

    // A signature that doesn't match, then the key's real answer.
    let options = larder_service::start_key_sign_in(&database, &waiting, ORIGIN)
        .await
        .expect("started");
    assert_eq!(options.allow, std::slice::from_ref(&key.id));
    let mut forged = key.sign(&options, 1);
    forged.signature[10] ^= 1;
    assert!(matches!(
        larder_service::log_in_key(&database, &attempts, None, &waiting, ORIGIN, &forged).await,
        Err(AuthError::Key(KeyError::BadSignature))
    ));
    // Each key challenge is used once, right or wrong.
    assert!(matches!(
        larder_service::log_in_key(
            &database,
            &attempts,
            None,
            &waiting,
            ORIGIN,
            &key.sign(&options, 1)
        )
        .await,
        Err(AuthError::SignInExpired)
    ));
    let options = larder_service::start_key_sign_in(&database, &waiting, ORIGIN)
        .await
        .expect("started");
    let (session, user) = larder_service::log_in_key(
        &database,
        &attempts,
        None,
        &waiting,
        ORIGIN,
        &key.sign(&options, 1),
    )
    .await
    .expect("signed in");
    assert_eq!(user.id, ada.id);
    assert!(
        larder_service::session_user(&database, &session)
            .await
            .expect("checked")
            .is_some()
    );
    assert!(matches!(
        larder_service::start_key_sign_in(&database, &waiting, ORIGIN).await,
        Err(AuthError::SignInExpired)
    ));
    let keys = larder_service::security_keys(&database, &ada)
        .await
        .expect("listed");
    assert!(keys[0].last_used_at.is_some());

    // A counter that doesn't go up: a copied key.
    let again = challenge(&database, "ada").await;
    let options = larder_service::start_key_sign_in(&database, &again, ORIGIN)
        .await
        .expect("started");
    assert!(matches!(
        larder_service::log_in_key(
            &database,
            &attempts,
            None,
            &again,
            ORIGIN,
            &key.sign(&options, 1)
        )
        .await,
        Err(AuthError::Key(KeyError::Replayed))
    ));

    // Another key of nobody's is refused.
    let options = larder_service::start_key_sign_in(&database, &again, ORIGIN)
        .await
        .expect("started");
    let stranger = SoftKey::new(b"someone else's");
    assert!(matches!(
        larder_service::log_in_key(
            &database,
            &attempts,
            None,
            &again,
            ORIGIN,
            &stranger.sign(&options, 9)
        )
        .await,
        Err(AuthError::Key(KeyError::WrongRequest))
    ));
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn refused_keys_count_like_wrong_codes(pool: PgPool) {
    let database = Database::from_pool(pool);
    let attempts = Attempts::default();
    let ada = user(&database, "ada").await;
    turn_on_two_factor(&database, &ada).await;
    let key = SoftKey::new(b"ada's key");
    add_key(&database, &ada, &key, "Blue key")
        .await
        .expect("added");
    let waiting = challenge(&database, "ada").await;
    let mut refused = 0;
    let limited = loop {
        let options = larder_service::start_key_sign_in(&database, &waiting, ORIGIN)
            .await
            .expect("started");
        let mut forged = key.sign(&options, 1);
        forged.signature[10] ^= 1;
        match larder_service::log_in_key(&database, &attempts, None, &waiting, ORIGIN, &forged)
            .await
        {
            Err(AuthError::Key(KeyError::BadSignature)) => refused += 1,
            Err(AuthError::TooManyAttempts(_)) => break true,
            other => panic!("unexpected: {other:?}"),
        }
        if refused > 50 {
            break false;
        }
    };
    assert!(limited, "refused answers are limited");
    // Codes share the limit.
    assert!(matches!(
        larder_service::log_in_code(&database, &attempts, None, &waiting, "123456").await,
        Err(AuthError::TooManyAttempts(_))
    ));
}
