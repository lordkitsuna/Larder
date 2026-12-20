//! Libraries and their trees against a real database. Run with `--features
//! db-tests` and `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use larder_core::EntryPath;
use larder_core::LibraryId;
use larder_core::Role;
use larder_db::Database;
use larder_db::UserRecord;
use larder_service::FilesError;
use sqlx::PgPool;

async fn user(database: &Database, name: &str) -> UserRecord {
    let username = name.parse().expect("test usernames are valid");
    larder_service::create_user(database, &username, "", "long enough", Role::Member)
        .await
        .expect("creating a test user works");
    larder_service::log_in(database, name, "long enough")
        .await
        .expect("the test user can log in")
        .1
}

fn path(text: &str) -> EntryPath {
    text.parse().expect("test paths are valid")
}

async fn names(
    database: &Database,
    owner: &UserRecord,
    id: LibraryId,
    folder: &str,
) -> Vec<String> {
    larder_service::list_folder(database, owner, id, &path(folder))
        .await
        .expect("the folder can be listed")
        .into_iter()
        .map(|entry| entry.name)
        .collect()
}

/// Live rows whose parent is not a live folder: must never exist (D-015).
async fn orphans(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM entries c
         WHERE c.parent_node_id IS NOT NULL AND NOT EXISTS (
             SELECT 1 FROM entries p
             WHERE p.library_id = c.library_id AND p.node_id = c.parent_node_id AND p.is_folder)",
    )
    .fetch_one(pool)
    .await
    .expect("the orphan check query runs")
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn libraries_are_private_to_their_owner(pool: PgPool) {
    let database = Database::from_pool(pool);
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;

    let photos = larder_service::create_library(&database, &alice, "Photos")
        .await
        .unwrap();
    larder_service::create_library(&database, &alice, "Documents")
        .await
        .unwrap();
    larder_service::create_library(&database, &bob, "Photos")
        .await
        .unwrap();
    let taken = larder_service::create_library(&database, &alice, "Photos").await;
    assert!(
        matches!(taken, Err(FilesError::LibraryNameTaken)),
        "got {taken:?}"
    );
    let invalid = larder_service::create_library(&database, &alice, "a/b").await;
    assert!(
        matches!(invalid, Err(FilesError::InvalidName(_))),
        "got {invalid:?}"
    );

    let listed: Vec<String> = larder_service::list_libraries(&database, &alice)
        .await
        .unwrap()
        .into_iter()
        .map(|library| library.name.to_string())
        .collect();
    assert_eq!(listed, ["Documents", "Photos"], "own libraries, by name");

    for result in [
        larder_service::rename_library(&database, &bob, photos.id, "Mine").await,
        larder_service::delete_library(&database, &bob, photos.id).await,
        larder_service::create_folder(&database, &bob, photos.id, &path("/x")).await,
    ] {
        assert!(
            matches!(result, Err(FilesError::LibraryNotFound)),
            "got {result:?}"
        );
    }

    larder_service::rename_library(&database, &alice, photos.id, "Pictures")
        .await
        .unwrap();
    let renamed = larder_service::library(&database, &alice, photos.id)
        .await
        .unwrap();
    assert_eq!(renamed.name.as_str(), "Pictures");

    larder_service::delete_library(&database, &alice, photos.id)
        .await
        .unwrap();
    let gone = larder_service::library(&database, &alice, photos.id).await;
    assert!(
        matches!(gone, Err(FilesError::LibraryNotFound)),
        "got {gone:?}"
    );
    larder_service::create_library(&database, &alice, "Pictures")
        .await
        .expect("a deleted library's name is free again");
    assert!(
        database.purge_library(photos.id).await.unwrap(),
        "the deleted library is purged"
    );
    assert!(
        !database.purge_library(photos.id).await.unwrap(),
        "nothing left to purge"
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn folders_can_be_created_listed_and_deleted(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let alice = user(&database, "alice").await;
    let library = larder_service::create_library(&database, &alice, "Files")
        .await
        .unwrap();
    let id = library.id;

    for folder in ["/b", "/a", "/a/x", "/a/x/deep", "/a/y"] {
        larder_service::create_folder(&database, &alice, id, &path(folder))
            .await
            .unwrap();
    }
    assert_eq!(
        names(&database, &alice, id, "/").await,
        ["a", "b"],
        "listed by name"
    );
    assert_eq!(names(&database, &alice, id, "/a").await, ["x", "y"]);

    let taken = larder_service::create_folder(&database, &alice, id, &path("/a/x")).await;
    assert!(matches!(taken, Err(FilesError::NameTaken)), "got {taken:?}");
    let orphan = larder_service::create_folder(&database, &alice, id, &path("/nope/x")).await;
    assert!(
        matches!(orphan, Err(FilesError::NotFound)),
        "got {orphan:?}"
    );
    let missing = larder_service::list_folder(&database, &alice, id, &path("/nope")).await;
    assert!(
        matches!(missing, Err(FilesError::NotFound)),
        "got {missing:?}"
    );
    let root = larder_service::delete_path(&database, &alice, id, &EntryPath::root()).await;
    assert!(matches!(root, Err(FilesError::IsRoot)), "got {root:?}");

    let head_before = larder_service::library(&database, &alice, id)
        .await
        .unwrap()
        .head_seq;
    let moved = larder_service::delete_path(&database, &alice, id, &path("/a"))
        .await
        .unwrap();
    assert_eq!(moved, 4, "a, x, deep and y move to history");
    assert_eq!(names(&database, &alice, id, "/").await, ["b"]);
    assert_eq!(orphans(&pool).await, 0, "no live row may lose its parent");

    // The tree just before the delete is still there, in history.
    let snapshot: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM (
             SELECT name, valid_from, NULL::bigint AS valid_to FROM entries WHERE library_id = $1
             UNION ALL
             SELECT name, valid_from, valid_to FROM entry_history WHERE library_id = $1
         ) t
         WHERE name <> '' AND valid_from <= $2 AND (valid_to IS NULL OR valid_to > $2)
         ORDER BY name",
    )
    .bind(id.get())
    .bind(head_before)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        snapshot,
        ["a", "b", "deep", "x", "y"],
        "snapshot before the delete"
    );

    // Every change took the next number, with a description.
    let changes: Vec<(i64, String)> = sqlx::query_as(
        "SELECT seq, description FROM library_changes WHERE library_id = $1 ORDER BY seq",
    )
    .bind(id.get())
    .fetch_all(&pool)
    .await
    .unwrap();
    let seqs: Vec<i64> = changes.iter().map(|(seq, _)| *seq).collect();
    assert_eq!(
        seqs,
        (1..=7).collect::<Vec<_>>(),
        "no gaps: failed changes roll back"
    );
    assert_eq!(changes[6].1, "Deleted \"a\"");

    let again = larder_service::create_folder(&database, &alice, id, &path("/a")).await;
    assert!(
        again.is_ok(),
        "the name is free after the delete: {again:?}"
    );
}

/// docs/ARCHITECTURE.md target: listing a 10,000-entry folder takes under 50 ms
/// of server time. The bound here is looser because the test machine is shared;
/// run with `--nocapture` to see the measured time.
#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn listing_ten_thousand_entries_is_fast(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let alice = user(&database, "alice").await;
    let library = larder_service::create_library(&database, &alice, "Big")
        .await
        .unwrap();
    larder_service::create_folder(&database, &alice, library.id, &path("/big"))
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO entries (library_id, node_id, parent_node_id, name, is_folder, valid_from)
         SELECT $1, nextval('node_ids'), p.node_id, 'folder ' || n, true, p.valid_from
         FROM entries p, generate_series(1, 10000) n
         WHERE p.library_id = $1 AND p.name = 'big'",
    )
    .bind(library.id.get())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("ANALYZE entries").execute(&pool).await.unwrap();

    let mut fastest = std::time::Duration::MAX;
    for _ in 0..5 {
        let start = std::time::Instant::now();
        let entries = larder_service::list_folder(&database, &alice, library.id, &path("/big"))
            .await
            .unwrap();
        fastest = fastest.min(start.elapsed());
        assert_eq!(entries.len(), 10_000, "every entry is listed");
    }
    eprintln!("listing 10,000 entries: fastest of 5 runs {fastest:?}");
    assert!(
        fastest < std::time::Duration::from_millis(250),
        "took {fastest:?}"
    );
}
