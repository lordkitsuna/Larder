//! Two-factor sign-in against a real database (D-063). Run with `--features
//! db-tests` and `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use std::time::SystemTime;

use larder_core::Role;
use larder_core::UserId;
use larder_db::Database;
use larder_service::Attempts;
use larder_service::AuthError;
use larder_service::SessionToken;
use larder_service::SignIn;
use larder_service::TotpSecret;
use larder_service::UserRecord;
use sqlx::PgPool;

async fn user(database: &Database, name: &str, role: Role) -> UserRecord {
    let username = name.parse().expect("test usernames are valid");
    larder_service::create_user(database, &username, "", "long enough", role)
        .await
        .expect("created");
    sign_in(database, name).await.1
}

/// Signs in with the password; the account must not need a code.
async fn sign_in(database: &Database, name: &str) -> (SessionToken, UserRecord) {
    larder_service::log_in(database, name, "long enough")
        .await
        .expect("the password is right")
        .into_session()
        .expect("no second step")
}

/// The challenge after the password; the account must need a code.
async fn challenge(database: &Database, name: &str) -> SessionToken {
    match larder_service::log_in(database, name, "long enough")
        .await
        .expect("the password is right")
    {
        SignIn::NeedsCode(challenge) => challenge,
        SignIn::Done(..) => panic!("{name} should need a code"),
    }
}

async fn secret(database: &Database, id: UserId) -> TotpSecret {
    let setting = database
        .two_factor(id)
        .await
        .expect("read")
        .expect("set up");
    TotpSecret::from_bytes(&setting.secret).expect("20 bytes")
}

fn now() -> u64 {
    larder_service::step_at(SystemTime::now())
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn codes_guard_the_sign_in(pool: PgPool) {
    let database = Database::from_pool(pool);
    let attempts = Attempts::default();
    let ada = user(&database, "ada", Role::Member).await;
    let (here, _) = sign_in(&database, "ada").await;
    let (elsewhere, _) = sign_in(&database, "ada").await;

    // Setting up needs the password, and a code from the new secret.
    assert!(matches!(
        larder_service::start_two_factor(
            &database,
            &Attempts::default(),
            None,
            &ada,
            "wrong password"
        )
        .await,
        Err(AuthError::InvalidCredentials)
    ));
    let setup = larder_service::start_two_factor(
        &database,
        &Attempts::default(),
        None,
        &ada,
        "long enough",
    )
    .await
    .expect("started");
    assert!(
        setup.qr_svg.starts_with("<?xml") && setup.qr_svg.contains("<svg"),
        "an SVG"
    );
    assert!(
        setup.uri.contains(&setup.key),
        "the address carries the key"
    );
    sign_in(&database, "ada").await;
    let key = secret(&database, ada.id).await;
    assert_eq!(
        key.to_base32(),
        setup.key,
        "the key shown is the one stored"
    );
    assert!(matches!(
        larder_service::confirm_two_factor(&database, &ada, "000000x", &here).await,
        Err(AuthError::WrongCode)
    ));
    // Steps are taken once: if the clock moves on, `step + 1` is still in
    // the window of steps accepted.
    let step = now();
    let codes = larder_service::confirm_two_factor(&database, &ada, &key.code_at(step), &here)
        .await
        .expect("confirmed")
        .codes;
    assert_eq!(codes.len(), 10, "{codes:?}");
    let status = larder_service::two_factor_status(&database, &ada)
        .await
        .expect("read");
    assert!(status.enabled && status.recovery_left == 10, "{status:?}");
    assert!(
        larder_service::session_user(&database, &here)
            .await
            .expect("checked")
            .is_some(),
        "the current session stays"
    );
    assert!(
        larder_service::session_user(&database, &elsewhere)
            .await
            .expect("checked")
            .is_none(),
        "other sessions end"
    );
    assert!(matches!(
        larder_service::start_two_factor(
            &database,
            &Attempts::default(),
            None,
            &ada,
            "long enough"
        )
        .await,
        Err(AuthError::TwoFactorOn)
    ));

    // The password alone gives a challenge, not a session.
    let first = challenge(&database, "ada").await;
    assert!(
        larder_service::session_user(&database, &first)
            .await
            .expect("checked")
            .is_none(),
        "a challenge is no session"
    );
    assert!(
        matches!(
            larder_service::log_in_code(&database, &attempts, None, &first, "123456").await,
            Err(AuthError::WrongCode)
        ),
        "a wrong code"
    );
    // The code that confirmed the setup was used; the next step's works once.
    assert!(
        matches!(
            larder_service::log_in_code(&database, &attempts, None, &first, &key.code_at(step))
                .await,
            Err(AuthError::WrongCode)
        ),
        "a used code is refused"
    );
    let next = key.code_at(step + 1);
    let (session, signed_in) =
        larder_service::log_in_code(&database, &attempts, None, &first, &next)
            .await
            .expect("the next code works");
    assert_eq!(signed_in.id, ada.id);
    assert!(
        larder_service::session_user(&database, &session)
            .await
            .expect("checked")
            .is_some(),
        "a session started"
    );
    assert!(
        matches!(
            larder_service::log_in_code(&database, &attempts, None, &first, &next).await,
            Err(AuthError::SignInExpired)
        ),
        "a challenge starts one session"
    );
    let second = challenge(&database, "ada").await;
    assert!(
        matches!(
            larder_service::log_in_code(&database, &attempts, None, &second, &next).await,
            Err(AuthError::WrongCode)
        ),
        "a code works once, even with a new challenge"
    );

    // A recovery code works once, typed loosely.
    let typed = codes[0].to_uppercase().replace('-', " ");
    larder_service::log_in_code(&database, &attempts, None, &second, &typed)
        .await
        .expect("a recovery code works");
    let third = challenge(&database, "ada").await;
    assert!(matches!(
        larder_service::log_in_code(&database, &attempts, None, &third, &codes[0]).await,
        Err(AuthError::WrongCode)
    ));
    let status = larder_service::two_factor_status(&database, &ada)
        .await
        .expect("read");
    assert_eq!(status.recovery_left, 9, "one used");

    // New codes replace the old ones.
    let renewed = larder_service::replace_recovery_codes(
        &database,
        &Attempts::default(),
        None,
        &ada,
        "long enough",
    )
    .await
    .expect("renewed")
    .codes;
    assert!(matches!(
        larder_service::log_in_code(&database, &attempts, None, &third, &codes[1]).await,
        Err(AuthError::WrongCode)
    ));
    larder_service::log_in_code(&database, &attempts, None, &third, &renewed[0])
        .await
        .expect("a new code works");

    // Turning it off needs the password; then the password is enough.
    assert!(matches!(
        larder_service::turn_off_two_factor(
            &database,
            &Attempts::default(),
            None,
            &ada,
            "wrong password"
        )
        .await,
        Err(AuthError::InvalidCredentials)
    ));
    larder_service::turn_off_two_factor(&database, &Attempts::default(), None, &ada, "long enough")
        .await
        .expect("turned off");
    sign_in(&database, "ada").await;
    assert!(matches!(
        larder_service::replace_recovery_codes(
            &database,
            &Attempts::default(),
            None,
            &ada,
            "long enough"
        )
        .await,
        Err(AuthError::TwoFactorOff)
    ));
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn wrong_codes_are_limited_and_admins_can_turn_it_off(pool: PgPool) {
    let database = Database::from_pool(pool);
    let attempts = Attempts::default();
    let admin = user(&database, "root", Role::Admin).await;
    let bob = user(&database, "bob", Role::Member).await;
    let (here, _) = sign_in(&database, "bob").await;
    larder_service::start_two_factor(&database, &Attempts::default(), None, &bob, "long enough")
        .await
        .expect("started");
    let key = secret(&database, bob.id).await;
    larder_service::confirm_two_factor(&database, &bob, &key.code_at(now()), &here)
        .await
        .expect("confirmed");
    let users = larder_service::admin_users(&database, &admin)
        .await
        .expect("listed");
    assert!(
        users
            .iter()
            .any(|user| user.user.id == bob.id && user.two_factor),
        "the admin list shows it"
    );

    let waiting = challenge(&database, "bob").await;
    for _ in 0..larder_service::TARGET_FAILURES {
        assert!(matches!(
            larder_service::log_in_code(&database, &attempts, None, &waiting, "abcde-fghij").await,
            Err(AuthError::WrongCode)
        ));
    }
    assert!(
        matches!(
            larder_service::log_in_code(
                &database,
                &attempts,
                None,
                &waiting,
                &key.code_at(now() + 1)
            )
            .await,
            Err(AuthError::TooManyAttempts(_))
        ),
        "even the right code waits after too many wrong ones"
    );

    assert!(
        larder_service::admin_turn_off_two_factor(&database, &bob, bob.id)
            .await
            .is_err(),
        "members can't"
    );
    larder_service::admin_turn_off_two_factor(&database, &admin, bob.id)
        .await
        .expect("turned off");
    sign_in(&database, "bob").await;
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn a_newer_setup_replaces_the_one_being_confirmed(pool: PgPool) {
    let database = Database::from_pool(pool);
    let eve = user(&database, "eve", Role::Member).await;
    let (here, _) = sign_in(&database, "eve").await;
    larder_service::start_two_factor(&database, &Attempts::default(), None, &eve, "long enough")
        .await
        .expect("started in one tab");
    let first = secret(&database, eve.id).await;
    // Another tab starts again before the first one confirms: the first
    // tab's code, checked against the secret it read, must not turn on
    // the second tab's secret.
    larder_service::start_two_factor(&database, &Attempts::default(), None, &eve, "long enough")
        .await
        .expect("started in another tab");
    assert!(
        !database
            .enable_two_factor(eve.id, first.as_bytes(), now(), &[], &here.hash())
            .await
            .expect("checked"),
        "the replaced secret can't turn it on"
    );
    let status = larder_service::two_factor_status(&database, &eve)
        .await
        .expect("read");
    assert!(!status.enabled, "still off");
    let second = secret(&database, eve.id).await;
    larder_service::confirm_two_factor(&database, &eve, &second.code_at(now()), &here)
        .await
        .expect("the newer setup confirms");
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn a_new_password_ends_waiting_sign_ins(pool: PgPool) {
    let database = Database::from_pool(pool);
    let attempts = Attempts::default();
    let admin = user(&database, "root", Role::Admin).await;
    let kim = user(&database, "kim", Role::Member).await;
    let (here, _) = sign_in(&database, "kim").await;
    larder_service::start_two_factor(&database, &Attempts::default(), None, &kim, "long enough")
        .await
        .expect("started");
    let key = secret(&database, kim.id).await;
    let step = now();
    larder_service::confirm_two_factor(&database, &kim, &key.code_at(step), &here)
        .await
        .expect("confirmed");
    let next = key.code_at(step + 1);

    // A sign-in begun with the old password can't finish after a change.
    let waiting = challenge(&database, "kim").await;
    larder_service::change_password(
        &database,
        &Attempts::default(),
        None,
        &kim,
        "long enough",
        "longer still",
        &here,
    )
    .await
    .expect("changed");
    assert!(
        matches!(
            larder_service::log_in_code(&database, &attempts, None, &waiting, &next).await,
            Err(AuthError::SignInExpired)
        ),
        "the change ends the waiting sign-in"
    );

    // Nor after an administrator's reset.
    let waiting = match larder_service::log_in(&database, "kim", "longer still")
        .await
        .expect("the new password is right")
    {
        SignIn::NeedsCode(challenge) => challenge,
        SignIn::Done(..) => panic!("kim should need a code"),
    };
    larder_service::admin_reset_password(&database, &admin, kim.id, "long enough")
        .await
        .expect("reset");
    assert!(
        matches!(
            larder_service::log_in_code(&database, &attempts, None, &waiting, &next).await,
            Err(AuthError::SignInExpired)
        ),
        "the reset ends the waiting sign-in"
    );
}

/// Wrong current passwords count against the account's sign-in limit
/// (D-066): a stolen session can't guess faster than the login page.
#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn wrong_current_passwords_are_limited_like_signing_in(pool: PgPool) {
    let database = Database::from_pool(pool);
    let attempts = Attempts::default();
    let lee = user(&database, "lee", Role::Member).await;
    let (here, _) = sign_in(&database, "lee").await;
    for _ in 0..larder_service::TARGET_FAILURES {
        assert!(matches!(
            larder_service::turn_off_two_factor(&database, &attempts, None, &lee, "a guess").await,
            Err(AuthError::InvalidCredentials)
        ));
    }

    // Now even the right password is refused, on every path that asks.
    let refused = |result: Result<(), AuthError>| {
        assert!(
            matches!(result, Err(AuthError::TooManyAttempts(_))),
            "got {result:?}"
        );
    };
    refused(
        larder_service::start_two_factor(&database, &attempts, None, &lee, "long enough")
            .await
            .map(drop),
    );
    refused(
        larder_service::replace_recovery_codes(&database, &attempts, None, &lee, "long enough")
            .await
            .map(drop),
    );
    refused(
        larder_service::change_password(
            &database,
            &attempts,
            None,
            &lee,
            "long enough",
            "longer still",
            &here,
        )
        .await,
    );
    refused(
        larder_service::log_in_limited(&database, &attempts, None, "lee", "long enough")
            .await
            .map(drop),
    );
}
