//! Name search against a real database. Run with `--features db-tests` and
//! `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use larder_core::EntryPath;
use larder_core::Permission;
use larder_core::Role;
use larder_db::Database;
use larder_db::UserRecord;
use larder_service::FolderRecipient;
use sqlx::PgPool;

async fn user(database: &Database, name: &str) -> UserRecord {
    let username = name.parse().expect("test usernames are valid");
    larder_service::create_user(database, &username, "", "long enough", Role::Member)
        .await
        .expect("creating a test user works");
    larder_service::log_in(database, name, "long enough")
        .await
        .expect("the test user can log in")
        .into_session()
        .expect("no second step")
        .1
}

fn path(text: &str) -> EntryPath {
    text.parse().expect("test paths are valid")
}

/// (scope name, path, through a folder share) of each hit, in order.
async fn found(database: &Database, who: &UserRecord, term: &str) -> Vec<(String, String, bool)> {
    larder_service::search(database, who, term)
        .await
        .expect("searching works")
        .into_iter()
        .map(|hit| {
            (
                hit.scope_name,
                format!("/{}", hit.path.join("/")),
                hit.folder_share,
            )
        })
        .collect()
}

fn hits(list: &[(&str, &str, bool)]) -> Vec<(String, String, bool)> {
    list.iter()
        .map(|(scope, path, share)| ((*scope).to_owned(), (*path).to_owned(), *share))
        .collect()
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn names_are_found_where_their_users_can_open_them(pool: PgPool) {
    let database = Database::from_pool(pool);
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("the library can be created")
        .id;
    for folder in ["/Reports", "/Reports/Old", "/Other"] {
        larder_service::create_folder(&database, &alice, id, &path(folder))
            .await
            .expect("the folder can be created");
    }
    for file in [
        "/report.txt",
        "/Reports/Q1 Report.txt",
        "/Reports/Old/report 2019.txt",
        "/Other/notes.md",
        "/Other/100%_done.txt",
        "/Other/gone report.txt",
    ] {
        larder_service::create_file(&database, &alice, id, &path(file))
            .await
            .expect("the file can be created");
    }
    larder_service::delete_path(&database, &alice, id, &path("/Other/gone report.txt"))
        .await
        .expect("deleting works");

    // Case is ignored; the exact name first, then shorter names; deleted
    // entries aren't found.
    assert_eq!(
        found(&database, &alice, "REPORT.txt").await,
        hits(&[
            ("Work", "/report.txt", false),
            ("Work", "/Reports/Q1 Report.txt", false),
        ])
    );
    assert_eq!(
        found(&database, &alice, "reports").await,
        hits(&[("Work", "/Reports", false)])
    );
    // Wildcards are plain characters; one character finds nothing.
    assert_eq!(
        found(&database, &alice, "%_").await,
        hits(&[("Work", "/Other/100%_done.txt", false)])
    );
    assert!(found(&database, &alice, "r").await.is_empty());
    assert!(found(&database, &alice, "  ").await.is_empty());

    // Bob sees nothing, then what a folder share shows him, by its paths.
    assert!(found(&database, &bob, "report").await.is_empty());
    larder_service::share_folder(
        &database,
        &alice,
        id,
        &path("/Reports"),
        FolderRecipient::User("bob".to_owned()),
        Permission::Read,
    )
    .await
    .expect("sharing works");
    assert_eq!(
        found(&database, &bob, "report").await,
        hits(&[
            ("Reports", "/Q1 Report.txt", true),
            ("Reports", "/Old/report 2019.txt", true),
        ])
    );

    // Shared whole too, the library is the way in.
    larder_service::share_library(&database, &alice, id, "bob", Permission::Read)
        .await
        .expect("sharing works");
    assert_eq!(
        found(&database, &bob, "report").await,
        hits(&[
            ("Work", "/Reports", false),
            ("Work", "/report.txt", false),
            ("Work", "/Reports/Q1 Report.txt", false),
            ("Work", "/Reports/Old/report 2019.txt", false),
        ])
    );
}

/// The limit counts only what the user can open: matches outside the
/// folder shared with them don't use it up (D-067).
#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn matches_outside_a_shared_folder_leave_room_for_those_inside(pool: PgPool) {
    let database = Database::from_pool(pool);
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let id = larder_service::create_library(&database, &alice, "Big")
        .await
        .expect("the library can be created")
        .id;
    larder_service::create_folder(&database, &alice, id, &path("/Shared"))
        .await
        .expect("the folder can be created");
    // Shorter names, so they come first, and more than the limit of them.
    for index in 0..=larder_service::SEARCH_LIMIT {
        larder_service::create_file(&database, &alice, id, &path(&format!("/plan {index}")))
            .await
            .expect("the file can be created");
    }
    larder_service::create_file(&database, &alice, id, &path("/Shared/the long plan.txt"))
        .await
        .expect("the file can be created");
    larder_service::share_folder(
        &database,
        &alice,
        id,
        &path("/Shared"),
        FolderRecipient::User("bob".to_owned()),
        Permission::Read,
    )
    .await
    .expect("sharing works");

    assert_eq!(
        found(&database, &bob, "plan").await,
        hits(&[("Shared", "/the long plan.txt", true)])
    );
}

/// Matches from a library opened whole and from a folder share are merged
/// in one order and cut to the limit.
#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn whole_libraries_and_folder_shares_share_one_limit(pool: PgPool) {
    let database = Database::from_pool(pool);
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let mine = larder_service::create_library(&database, &bob, "Mine")
        .await
        .expect("the library can be created")
        .id;
    for index in 0..larder_service::SEARCH_LIMIT {
        larder_service::create_file(&database, &bob, mine, &path(&format!("/plan {index:03}")))
            .await
            .expect("the file can be created");
    }
    let theirs = larder_service::create_library(&database, &alice, "Theirs")
        .await
        .expect("the library can be created")
        .id;
    larder_service::create_folder(&database, &alice, theirs, &path("/Shared"))
        .await
        .expect("the folder can be created");
    // Shorter than all of Bob's, so it comes first and pushes one out.
    larder_service::create_file(&database, &alice, theirs, &path("/Shared/plan"))
        .await
        .expect("the file can be created");
    larder_service::share_folder(
        &database,
        &alice,
        theirs,
        &path("/Shared"),
        FolderRecipient::User("bob".to_owned()),
        Permission::Read,
    )
    .await
    .expect("sharing works");

    let result = found(&database, &bob, "plan").await;
    assert_eq!(result.len(), larder_service::SEARCH_LIMIT);
    assert_eq!(result[0], ("Shared".to_owned(), "/plan".to_owned(), true));
    assert_eq!(
        result[1],
        ("Mine".to_owned(), "/plan 000".to_owned(), false)
    );
    assert_eq!(
        result.last(),
        Some(&(
            "Mine".to_owned(),
            format!("/plan {:03}", larder_service::SEARCH_LIMIT - 2),
            false
        ))
    );
}
