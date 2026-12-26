//! Favorites against a real database (D-050). Run with `--features
//! db-tests` and `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use larder_core::EntryPath;
use larder_core::Permission;
use larder_core::Role;
use larder_db::Database;
use larder_db::UserRecord;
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

/// (scope name, path, is folder) of each favorite, newest first.
async fn starred(database: &Database, user: &UserRecord) -> Vec<(String, String, bool)> {
    larder_service::favorites(database, user)
        .await
        .expect("listed")
        .into_iter()
        .map(|favorite| {
            (
                favorite.scope_name,
                favorite.path.to_string(),
                favorite.is_folder,
            )
        })
        .collect()
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn favorites_follow_their_items(pool: PgPool) {
    let database = Database::from_pool(pool);
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("made")
        .id;
    for folder in ["/Docs", "/Docs/Old", "/Other"] {
        larder_service::create_folder(&database, &alice, id, &path(folder))
            .await
            .expect("made");
    }

    larder_service::set_favorite(&database, &alice, id, &path("/"), true)
        .await
        .expect("starred");
    larder_service::set_favorite(&database, &alice, id, &path("/Docs/Old"), true)
        .await
        .expect("starred");
    // Starring twice changes nothing.
    larder_service::set_favorite(&database, &alice, id, &path("/Docs/Old"), true)
        .await
        .expect("starred");
    assert!(matches!(
        larder_service::set_favorite(&database, &alice, id, &path("/Nothing"), true).await,
        Err(larder_service::FilesError::NotFound)
    ));
    assert!(
        larder_service::set_favorite(&database, &bob, id, &path("/Docs"), true)
            .await
            .is_err()
    );
    let mut listed = starred(&database, &alice).await;
    listed.sort();
    assert_eq!(
        listed,
        [
            ("Work".to_owned(), "/".to_owned(), true),
            ("Work".to_owned(), "/Docs/Old".to_owned(), true)
        ]
    );
    assert!(
        larder_service::starred_libraries(&database, &alice)
            .await
            .expect("read")
            .contains(&id)
    );

    // A star follows its item through a rename and a move, and is hidden
    // while the item is in the trash.
    larder_service::set_favorite(&database, &alice, id, &path("/"), false)
        .await
        .expect("unstarred");
    larder_service::rename_path(
        &database,
        &alice,
        id,
        &path("/Docs/Old"),
        &"Older".parse().expect("valid"),
    )
    .await
    .expect("renamed");
    larder_service::move_path(&database, &alice, id, &path("/Docs/Older"), &path("/Other"))
        .await
        .expect("moved");
    assert_eq!(
        starred(&database, &alice).await,
        [("Work".to_owned(), "/Other/Older".to_owned(), true)]
    );
    larder_service::delete_path(&database, &alice, id, &path("/Other"))
        .await
        .expect("deleted");
    assert!(starred(&database, &alice).await.is_empty());

    // Bob stars through a folder share; it goes when the share does.
    let share = larder_service::share_folder(
        &database,
        &alice,
        id,
        &path("/Docs"),
        larder_service::FolderRecipient::User("bob".to_owned()),
        Permission::Read,
    )
    .await
    .expect("shared");
    larder_service::set_favorite(&database, &bob, share, &path("/"), true)
        .await
        .expect("starred");
    assert_eq!(
        starred(&database, &bob).await,
        [("Docs".to_owned(), "/".to_owned(), true)]
    );
    assert!(
        larder_service::starred_libraries(&database, &bob)
            .await
            .expect("read")
            .contains(&share)
    );
    let root = larder_service::list_folder(&database, &alice, id, &path("/"))
        .await
        .expect("listed")
        .into_iter()
        .find(|entry| entry.name.as_str() == "Docs")
        .expect("there");
    assert!(
        larder_service::favorite_nodes(&database, &bob, share)
            .await
            .expect("read")
            .contains(&root.node_id)
    );
    larder_service::unshare_folder(&database, &alice, id, share)
        .await
        .expect("unshared");
    assert!(starred(&database, &bob).await.is_empty());
}
