//! Accounts and sessions against a real database. Run with `--features
//! db-tests` and `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use larder_core::Role;
use larder_core::Username;
use larder_db::Database;
use larder_service::Attempts;
use larder_service::AuthError;
use larder_service::SessionToken;
use sqlx::PgPool;

fn name(text: &str) -> Username {
    text.parse().expect("test usernames are valid")
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn log_in_with_the_right_password_only(pool: PgPool) {
    let database = Database::from_pool(pool);
    larder_service::create_user(
        &database,
        &name("alice"),
        "Alice",
        "correct horse",
        Role::Member,
    )
    .await
    .unwrap();

    let (token, user) = larder_service::log_in(&database, "ALICE", "correct horse")
        .await
        .unwrap()
        .into_session()
        .expect("no second step");
    assert_eq!(user.username.as_str(), "alice", "login is case-insensitive");
    assert_eq!(user.display_name, "Alice");
    let found = larder_service::session_user(&database, &token)
        .await
        .unwrap();
    assert_eq!(
        found.map(|user| user.id),
        Some(user.id),
        "session finds the user"
    );

    for (username, password) in [
        ("alice", "wrong horse"),
        ("bob", "correct horse"),
        ("not valid!", "x"),
    ] {
        let result = larder_service::log_in(&database, username, password).await;
        assert!(
            matches!(result, Err(AuthError::InvalidCredentials)),
            "{username}/{password}: expected InvalidCredentials, got {result:?}"
        );
    }
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn log_out_ends_the_session(pool: PgPool) {
    let database = Database::from_pool(pool);
    larder_service::create_user(&database, &name("carol"), "", "long enough", Role::Admin)
        .await
        .unwrap();
    let (token, user) = larder_service::log_in(&database, "carol", "long enough")
        .await
        .unwrap()
        .into_session()
        .expect("no second step");
    assert_eq!(user.role, Role::Admin, "role is stored");
    larder_service::log_out(&database, &token).await.unwrap();
    assert_eq!(
        larder_service::session_user(&database, &token)
            .await
            .unwrap(),
        None
    );
    let stranger = SessionToken::generate();
    assert_eq!(
        larder_service::session_user(&database, &stranger)
            .await
            .unwrap(),
        None
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn expired_sessions_are_not_accepted_and_get_cleaned_up(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    larder_service::create_user(&database, &name("dave"), "", "long enough", Role::Member)
        .await
        .unwrap();
    let (token, _) = larder_service::log_in(&database, "dave", "long enough")
        .await
        .unwrap()
        .into_session()
        .expect("no second step");
    sqlx::query("UPDATE sessions SET expires_at = now() - interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        larder_service::session_user(&database, &token)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        database.delete_expired_sessions().await.unwrap(),
        1,
        "one expired session"
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn account_rules_are_enforced(pool: PgPool) {
    let database = Database::from_pool(pool);
    let short =
        larder_service::create_user(&database, &name("erin"), "", "short", Role::Member).await;
    assert!(
        matches!(short, Err(AuthError::PasswordTooShort)),
        "got {short:?}"
    );
    let long = "x".repeat(1025);
    let too_long =
        larder_service::create_user(&database, &name("erin"), "", &long, Role::Member).await;
    assert!(
        matches!(too_long, Err(AuthError::PasswordTooLong)),
        "got {too_long:?}"
    );
    larder_service::create_user(&database, &name("erin"), "", "long enough", Role::Member)
        .await
        .unwrap();
    let again =
        larder_service::create_user(&database, &name("Erin"), "", "long enough", Role::Member)
            .await;
    assert!(
        matches!(again, Err(AuthError::UsernameTaken)),
        "got {again:?}"
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn changing_the_password_keeps_only_the_current_session(pool: PgPool) {
    let database = Database::from_pool(pool);
    larder_service::create_user(&database, &name("frank"), "", "old password", Role::Member)
        .await
        .unwrap();
    let (here, frank) = larder_service::log_in(&database, "frank", "old password")
        .await
        .unwrap()
        .into_session()
        .expect("no second step");
    let (elsewhere, _) = larder_service::log_in(&database, "frank", "old password")
        .await
        .unwrap()
        .into_session()
        .expect("no second step");

    let wrong = larder_service::change_password(
        &database,
        &Attempts::default(),
        None,
        &frank,
        "not it",
        "new password",
        &here,
    )
    .await;
    assert!(
        matches!(wrong, Err(AuthError::InvalidCredentials)),
        "got {wrong:?}"
    );
    let short = larder_service::change_password(
        &database,
        &Attempts::default(),
        None,
        &frank,
        "old password",
        "short",
        &here,
    )
    .await;
    assert!(
        matches!(short, Err(AuthError::PasswordTooShort)),
        "got {short:?}"
    );
    assert!(
        larder_service::session_user(&database, &elsewhere)
            .await
            .unwrap()
            .is_some(),
        "failed changes end no sessions"
    );

    larder_service::change_password(
        &database,
        &Attempts::default(),
        None,
        &frank,
        "old password",
        "new password",
        &here,
    )
    .await
    .unwrap();
    assert!(
        larder_service::session_user(&database, &here)
            .await
            .unwrap()
            .is_some(),
        "current session stays"
    );
    assert_eq!(
        larder_service::session_user(&database, &elsewhere)
            .await
            .unwrap(),
        None,
        "others end"
    );
    let old = larder_service::log_in(&database, "frank", "old password").await;
    assert!(
        matches!(old, Err(AuthError::InvalidCredentials)),
        "old password must stop working"
    );
    larder_service::log_in(&database, "frank", "new password")
        .await
        .unwrap()
        .into_session()
        .expect("no second step");
}
