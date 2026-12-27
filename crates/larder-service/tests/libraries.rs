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
        .into_session()
        .expect("no second step")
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

async fn node_of(database: &Database, id: LibraryId, at: &str) -> Option<i64> {
    database
        .resolve_path(id, path(at).names())
        .await
        .expect("paths resolve")
        .map(|entry| entry.node_id.get())
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn entries_are_renamed_moved_and_copied(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Files")
        .await
        .expect("the library can be created")
        .id;
    for folder in ["/A", "/A/B", "/C"] {
        larder_service::create_folder(&database, &alice, id, &path(folder))
            .await
            .expect("the folder can be created");
    }
    for file in ["/A/B/f.txt", "/f.txt"] {
        larder_service::commit_file(&database, &alice, id, &path(file), &[])
            .await
            .expect("an empty file can be committed");
    }
    let name = |text: &str| text.parse::<larder_core::EntryName>().expect("valid name");

    // Rename keeps the node; the old name stays in history.
    let a = node_of(&database, id, "/A").await;
    larder_service::rename_path(&database, &alice, id, &path("/A"), &name("Alpha"))
        .await
        .expect("renaming works");
    assert_eq!(node_of(&database, id, "/Alpha").await, a, "same node");
    assert_eq!(node_of(&database, id, "/A").await, None);
    let old: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM entry_history WHERE library_id = $1 AND node_id = $2 AND name = 'A'",
    )
    .bind(id.get())
    .bind(a.expect("A existed"))
    .fetch_one(&pool)
    .await
    .expect("history can be read");
    assert_eq!(old, 1, "the old name is in history");
    let result =
        larder_service::rename_path(&database, &alice, id, &path("/Alpha"), &name("C")).await;
    assert!(matches!(result, Err(FilesError::NameTaken)), "{result:?}");
    let result = larder_service::rename_path(&database, &alice, id, &path("/"), &name("x")).await;
    assert!(matches!(result, Err(FilesError::IsRoot)), "{result:?}");

    // Moving a folder takes what is inside along.
    let moved = larder_service::move_path(&database, &alice, id, &path("/Alpha/B"), &path("/C"))
        .await
        .expect("moving works");
    assert_eq!(moved.as_str(), "B");
    assert_eq!(names(&database, &alice, id, "/C/B").await, ["f.txt"]);
    assert!(names(&database, &alice, id, "/Alpha").await.is_empty());
    for (from, into) in [("/C", "/C/B"), ("/C", "/C")] {
        let result =
            larder_service::move_path(&database, &alice, id, &path(from), &path(into)).await;
        assert!(
            matches!(result, Err(FilesError::IntoItself)),
            "{from} into {into}: {result:?}"
        );
    }
    let result =
        larder_service::move_path(&database, &alice, id, &path("/C"), &path("/f.txt")).await;
    assert!(matches!(result, Err(FilesError::NotAFolder)), "{result:?}");
    let moved = larder_service::move_path(&database, &alice, id, &path("/C/B/f.txt"), &path("/"))
        .await
        .expect("moving a file works");
    assert_eq!(moved.as_str(), "f (1).txt", "the taken name is numbered");

    // A copy gets new nodes, shares the file versions and lives on its own.
    larder_service::commit_file(&database, &alice, id, &path("/C/B/g.txt"), &[])
        .await
        .expect("an empty file can be committed");
    let copied = larder_service::copy_path(&database, &alice, id, &path("/C"), &path("/"))
        .await
        .expect("copying works");
    assert_eq!(copied.as_str(), "C (1)");
    assert_eq!(names(&database, &alice, id, "/C (1)/B").await, ["g.txt"]);
    assert_ne!(
        node_of(&database, id, "/C (1)/B").await,
        node_of(&database, id, "/C/B").await
    );
    let version = |at: &'static str| {
        let database = database.clone();
        async move {
            database
                .resolve_path(id, path(at).names())
                .await
                .expect("paths resolve")
                .and_then(|entry| entry.file_version_id)
        }
    };
    assert_eq!(
        version("/C (1)/B/g.txt").await,
        version("/C/B/g.txt").await,
        "content is shared"
    );
    larder_service::delete_path(&database, &alice, id, &path("/C/B"))
        .await
        .expect("deleting works");
    assert_eq!(
        names(&database, &alice, id, "/C (1)/B").await,
        ["g.txt"],
        "the copy stays"
    );
    let copied = larder_service::copy_path(&database, &alice, id, &path("/f.txt"), &path("/"))
        .await
        .expect("copying a file into its own folder works");
    assert_eq!(copied.as_str(), "f (2).txt");
    let result =
        larder_service::copy_path(&database, &alice, id, &path("/C (1)"), &path("/C (1)/B")).await;
    assert!(matches!(result, Err(FilesError::IntoItself)), "{result:?}");
    assert_eq!(orphans(&pool).await, 0);
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn copying_a_big_folder_is_one_statement(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Files")
        .await
        .expect("the library can be created")
        .id;
    larder_service::create_folder(&database, &alice, id, &path("/big"))
        .await
        .expect("the folder can be created");
    // 100 folders with 100 entries each: 10,100 entries.
    sqlx::query(
        "INSERT INTO entries (library_id, node_id, parent_node_id, name, is_folder, valid_from)
         SELECT $1, nextval('node_ids'), p.node_id, 'folder ' || n, true, p.valid_from
         FROM entries p, generate_series(1, 100) n
         WHERE p.library_id = $1 AND p.name = 'big'",
    )
    .bind(id.get())
    .execute(&pool)
    .await
    .expect("the folders can be inserted");
    sqlx::query(
        "INSERT INTO entries (library_id, node_id, parent_node_id, name, is_folder, valid_from)
         SELECT $1, nextval('node_ids'), p.node_id, 'item ' || n, true, p.valid_from
         FROM entries p, generate_series(1, 100) n
         WHERE p.library_id = $1 AND p.name LIKE 'folder %'",
    )
    .bind(id.get())
    .execute(&pool)
    .await
    .expect("the items can be inserted");
    sqlx::query("ANALYZE entries")
        .execute(&pool)
        .await
        .expect("statistics can be updated");

    let start = std::time::Instant::now();
    larder_service::copy_path(&database, &alice, id, &path("/big"), &path("/"))
        .await
        .expect("copying works");
    let copy = start.elapsed();
    let start = std::time::Instant::now();
    larder_service::move_path(
        &database,
        &alice,
        id,
        &path("/big (1)"),
        &path("/big/folder 7"),
    )
    .await
    .expect("moving works");
    let r#move = start.elapsed();
    eprintln!("copying 10,101 entries: {copy:?}; moving them: {move:?}", move = r#move);
    assert_eq!(
        names(&database, &alice, id, "/big/folder 7/big (1)/folder 99")
            .await
            .len(),
        100
    );
    assert_eq!(orphans(&pool).await, 0);
    assert!(
        copy < std::time::Duration::from_secs(5),
        "copy took {copy:?}"
    );
    assert!(r#move < std::time::Duration::from_millis(250), "move took {move:?}", move = r#move);
}

async fn changes(pool: &PgPool, id: LibraryId) -> Vec<String> {
    sqlx::query_scalar("SELECT description FROM library_changes WHERE library_id = $1 ORDER BY seq")
        .bind(id.get())
        .fetch_all(pool)
        .await
        .expect("changes can be read")
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn batches_are_one_change_and_all_or_nothing(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Files")
        .await
        .expect("the library can be created")
        .id;
    for folder in ["/T", "/X", "/Y", "/Y/inner", "/Z"] {
        larder_service::create_folder(&database, &alice, id, &path(folder))
            .await
            .expect("the folder can be created");
    }
    for file in ["/a.txt", "/b.txt"] {
        larder_service::create_file(&database, &alice, id, &path(file))
            .await
            .expect("an empty file can be created");
    }
    let result = larder_service::create_file(&database, &alice, id, &path("/a.txt")).await;
    assert!(matches!(result, Err(FilesError::NameTaken)), "{result:?}");
    let names = |list: &[&str]| -> Vec<larder_core::EntryName> {
        list.iter()
            .map(|name| name.parse().expect("valid name"))
            .collect()
    };
    let before = changes(&pool, id).await.len();

    let moved = larder_service::move_paths(
        &database,
        &alice,
        id,
        &path("/"),
        &names(&["a.txt", "X"]),
        &path("/T"),
    )
    .await
    .expect("moving several works");
    assert_eq!(moved, names(&["a.txt", "X"]));
    assert_eq!(names_in(&database, &alice, id, "/T").await, ["X", "a.txt"]);
    let log = changes(&pool, id).await;
    assert_eq!(log.len(), before + 1, "one change");
    assert_eq!(log.last().map(String::as_str), Some("Moved 2 items"));

    // A missing name or a folder moved into itself: nothing happens.
    let result = larder_service::move_paths(
        &database,
        &alice,
        id,
        &path("/"),
        &names(&["b.txt", "nope"]),
        &path("/T"),
    )
    .await;
    assert!(matches!(result, Err(FilesError::NotFound)), "{result:?}");
    let result = larder_service::move_paths(
        &database,
        &alice,
        id,
        &path("/"),
        &names(&["b.txt", "Y"]),
        &path("/Y/inner"),
    )
    .await;
    assert!(matches!(result, Err(FilesError::IntoItself)), "{result:?}");
    assert_eq!(
        names_in(&database, &alice, id, "/").await,
        ["T", "Y", "Z", "b.txt"],
        "unchanged"
    );
    assert_eq!(
        changes(&pool, id).await.len(),
        before + 1,
        "no change recorded"
    );

    for _ in 0..2 {
        larder_service::copy_paths(
            &database,
            &alice,
            id,
            &path("/"),
            &names(&["b.txt", "Y"]),
            &path("/T"),
        )
        .await
        .expect("copying several works");
    }
    assert_eq!(
        names_in(&database, &alice, id, "/T").await,
        ["X", "Y", "Y (1)", "a.txt", "b (1).txt", "b.txt"]
    );
    assert_eq!(names_in(&database, &alice, id, "/T/Y (1)").await, ["inner"]);

    let removed = larder_service::delete_paths(
        &database,
        &alice,
        id,
        &path("/"),
        &names(&["Z", "Y", "b.txt"]),
    )
    .await
    .expect("deleting several works");
    assert_eq!(removed, 4, "Z, Y, Y/inner and b.txt");
    assert_eq!(names_in(&database, &alice, id, "/").await, ["T"]);
    assert_eq!(
        changes(&pool, id).await.last().map(String::as_str),
        Some("Deleted 3 items")
    );
    assert_eq!(orphans(&pool).await, 0);
}

/// Names in a folder, sorted bytewise.
async fn names_in(
    database: &Database,
    owner: &UserRecord,
    id: LibraryId,
    folder: &str,
) -> Vec<String> {
    let mut list = names(database, owner, id, folder).await;
    list.sort();
    list
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn deleting_a_huge_folder(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Files")
        .await
        .expect("the library can be created")
        .id;
    larder_service::create_folder(&database, &alice, id, &path("/huge"))
        .await
        .expect("the folder can be created");
    // 100 folders with 1,000 (empty) files each: 100,101 entries.
    let version: i64 = sqlx::query_scalar(
        "INSERT INTO file_versions (library_id, size, content_hash)
         VALUES ($1, 0, decode(repeat('00', 32), 'hex')) RETURNING id",
    )
    .bind(id.get())
    .fetch_one(&pool)
    .await
    .expect("a version can be inserted");
    for (name, parent_filter, count, is_folder, version) in [
        ("folder ", "p.name = 'huge'", 100, true, "NULL".to_owned()),
        (
            "file ",
            "p.name LIKE 'folder %'",
            1000,
            false,
            version.to_string(),
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO entries (library_id, node_id, parent_node_id, name, is_folder,
                                  file_version_id, valid_from)
             SELECT $1, nextval('node_ids'), p.node_id, '{name}' || n, {is_folder}, {version},
                    p.valid_from
             FROM entries p, generate_series(1, {count}) n
             WHERE p.library_id = $1 AND {parent_filter}",
        )))
        .bind(id.get())
        .execute(&pool)
        .await
        .expect("the entries can be inserted");
    }
    sqlx::query("ANALYZE entries")
        .execute(&pool)
        .await
        .expect("statistics");

    let start = std::time::Instant::now();
    let removed = larder_service::delete_path(&database, &alice, id, &path("/huge"))
        .await
        .expect("deleting works");
    let took = start.elapsed();
    eprintln!("deleting 100,101 entries: {took:?}");
    assert_eq!(removed, 100_101);
    assert_eq!(orphans(&pool).await, 0);

    // The trash shows the folder once; restoring puts all of it back.
    let start = std::time::Instant::now();
    let items = larder_service::list_trash(&database, &alice, id)
        .await
        .expect("the trash can be listed");
    let listed = start.elapsed();
    assert_eq!(items.len(), 1);
    let start = std::time::Instant::now();
    larder_service::restore_from_trash(
        &database,
        &alice,
        id,
        items[0].node_id,
        items[0].deleted_seq,
    )
    .await
    .expect("the folder can be restored");
    eprintln!(
        "trash after it: listed in {listed:?}, restored in {:?}",
        start.elapsed()
    );
    assert_eq!(
        names(&database, &alice, id, "/huge/folder 7").await.len(),
        1000
    );
    assert_eq!(orphans(&pool).await, 0);

    // A snapshot from before the delete: the trash brought back the same
    // rows, so the library is as it was then; deleted again, restoring the
    // library to it brings back all of it.
    let before_delete = items[0].deleted_seq - 1;
    let start = std::time::Instant::now();
    let listed = larder_service::list_folder_at(
        &database,
        &alice,
        id,
        before_delete,
        &path("/huge/folder 7"),
    )
    .await
    .expect("the snapshot can be listed");
    let listed_in = start.elapsed();
    assert_eq!(listed.len(), 1000);
    assert!(
        !larder_service::restore_library(&database, &alice, id, before_delete)
            .await
            .expect("the library can be restored"),
        "nothing differs"
    );
    larder_service::delete_path(&database, &alice, id, &path("/huge"))
        .await
        .expect("deleting again works");
    let start = std::time::Instant::now();
    assert!(
        larder_service::restore_library(&database, &alice, id, before_delete)
            .await
            .expect("the library can be restored")
    );
    eprintln!(
        "snapshot of it: folder listed in {listed_in:?}, library restored in {:?}",
        start.elapsed()
    );
    assert_eq!(
        names(&database, &alice, id, "/huge/folder 7").await.len(),
        1000
    );
    assert_eq!(orphans(&pool).await, 0);

    // Deleted 40 days ago: retention purges it from the trash and history.
    larder_service::delete_path(&database, &alice, id, &path("/huge"))
        .await
        .expect("deleting again works");
    sqlx::query(
        "UPDATE library_changes SET created_at = created_at - interval '40 days'
         WHERE library_id = $1",
    )
    .bind(id.get())
    .execute(&pool)
    .await
    .expect("the changes can be aged");
    /// Removes the temp store however the test ends.
    struct TempRoot(std::path::PathBuf);
    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root =
        TempRoot(std::env::temp_dir().join(format!("larder-huge-store-{}", std::process::id())));
    let store = std::sync::Arc::new(
        larder_store::ChunkStore::open(&root.0, larder_store::StoreOptions::default())
            .expect("the temp store opens"),
    );
    let start = std::time::Instant::now();
    let report = larder_service::run_maintenance(&database, &store, std::time::Duration::ZERO)
        .await
        .expect("maintenance runs");
    eprintln!("retention purged {report:?} in {:?}", start.elapsed());
    assert!(report.pruned.trash_rows >= 100_101, "{report:?}");
    assert!(trash(&database, &alice, id).await.is_empty());
    assert!(took < std::time::Duration::from_secs(60), "took {took:?}");
}

/// (name, folder) of each trash item, newest delete first.
async fn trash(database: &Database, owner: &UserRecord, id: LibraryId) -> Vec<(String, String)> {
    larder_service::list_trash(database, owner, id)
        .await
        .expect("the trash can be listed")
        .into_iter()
        .map(|item| (item.name, format!("/{}", item.folder.join("/"))))
        .collect()
}

/// Restores the trash item named `name`; returns where it went.
async fn restore(database: &Database, owner: &UserRecord, id: LibraryId, name: &str) -> String {
    let item = larder_service::list_trash(database, owner, id)
        .await
        .expect("the trash can be listed")
        .into_iter()
        .find(|item| item.name == name)
        .expect("the item is in the trash");
    larder_service::restore_from_trash(database, owner, id, item.node_id, item.deleted_seq)
        .await
        .expect("the item can be restored")
        .to_string()
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn deleted_entries_are_restored_from_the_trash(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let id = larder_service::create_library(&database, &alice, "Files")
        .await
        .expect("the library can be created")
        .id;
    for folder in ["/Docs", "/Docs/Sub"] {
        larder_service::create_folder(&database, &alice, id, &path(folder))
            .await
            .expect("the folder can be created");
    }
    for file in ["/Docs/a.txt", "/Docs/Sub/b.txt", "/c.txt"] {
        larder_service::create_file(&database, &alice, id, &path(file))
            .await
            .expect("the file can be created");
    }
    for gone in ["/Docs/Sub/b.txt", "/Docs", "/c.txt"] {
        larder_service::delete_path(&database, &alice, id, &path(gone))
            .await
            .expect("deleting works");
    }
    let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
        list.iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    };
    assert_eq!(
        trash(&database, &alice, id).await,
        pairs(&[("c.txt", "/"), ("Docs", "/"), ("b.txt", "/Docs/Sub")]),
        "the top of each delete, with the folder it was in"
    );
    let result = larder_service::list_trash(&database, &bob, id).await;
    assert!(
        matches!(result, Err(FilesError::LibraryNotFound)),
        "{result:?}"
    );

    // The folder comes back with what was in it when it was deleted; b.txt,
    // deleted earlier, stays in the trash until restored on its own.
    assert_eq!(restore(&database, &alice, id, "Docs").await, "/Docs");
    assert_eq!(
        names_in(&database, &alice, id, "/Docs").await,
        ["Sub", "a.txt"]
    );
    assert_eq!(
        names_in(&database, &alice, id, "/Docs/Sub").await,
        Vec::<String>::new()
    );
    assert_eq!(
        restore(&database, &alice, id, "b.txt").await,
        "/Docs/Sub/b.txt"
    );

    // A taken name is numbered; a restored item leaves the trash.
    larder_service::create_file(&database, &alice, id, &path("/c.txt"))
        .await
        .expect("the file can be created");
    let item = larder_service::list_trash(&database, &alice, id)
        .await
        .expect("the trash can be listed")
        .remove(0);
    assert_eq!(restore(&database, &alice, id, "c.txt").await, "/c (1).txt");
    let again =
        larder_service::restore_from_trash(&database, &alice, id, item.node_id, item.deleted_seq)
            .await;
    assert!(matches!(again, Err(FilesError::NotFound)), "{again:?}");
    assert!(trash(&database, &alice, id).await.is_empty());

    // An item whose folder is gone goes to the root.
    larder_service::delete_path(&database, &alice, id, &path("/Docs/a.txt"))
        .await
        .expect("deleting works");
    larder_service::delete_path(&database, &alice, id, &path("/Docs"))
        .await
        .expect("deleting works");
    assert_eq!(restore(&database, &alice, id, "a.txt").await, "/a.txt");
    assert_eq!(trash(&database, &alice, id).await, pairs(&[("Docs", "/")]));
    assert_eq!(
        changes(&pool, id).await.last().map(String::as_str),
        Some("Restored \"a.txt\"")
    );
    assert_eq!(orphans(&pool).await, 0);
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn owners_empty_the_trash(pool: PgPool) {
    use larder_core::Permission;

    let database = Database::from_pool(pool.clone());
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let id = larder_service::create_library(&database, &alice, "Files")
        .await
        .expect("the library can be created")
        .id;
    larder_service::create_folder(&database, &alice, id, &path("/Docs"))
        .await
        .expect("the folder can be created");
    for file in ["/Docs/a.txt", "/b.txt", "/kept.txt"] {
        larder_service::create_file(&database, &alice, id, &path(file))
            .await
            .expect("the file can be created");
    }
    for gone in ["/Docs", "/b.txt"] {
        larder_service::delete_path(&database, &alice, id, &path(gone))
            .await
            .expect("deleting works");
    }
    let kept_history = larder_service::file_history(&database, &alice, id, &path("/kept.txt"))
        .await
        .expect("the history can be read")
        .len();

    // Writers restore from the trash, but only the owner empties it.
    larder_service::share_library(&database, &alice, id, "bob", Permission::ReadWrite)
        .await
        .expect("sharing works");
    refused(
        larder_service::empty_trash(&database, &bob, id).await,
        "OwnerOnly",
    );
    assert_eq!(trash(&database, &alice, id).await.len(), 2);

    // Docs, a.txt inside it and b.txt go, from the history too; kept.txt
    // and its history stay.
    assert_eq!(
        larder_service::empty_trash(&database, &alice, id)
            .await
            .expect("emptying works"),
        3
    );
    assert!(trash(&database, &alice, id).await.is_empty());
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM entry_history h WHERE h.library_id = $1
           AND NOT EXISTS (SELECT 1 FROM entries e WHERE e.library_id = $1 AND e.node_id = h.node_id)",
    )
    .bind(id.get())
    .fetch_one(&pool)
    .await
    .expect("counting works");
    assert_eq!(left, 0, "no history of deleted entries is left");
    assert_eq!(names_in(&database, &alice, id, "/").await, ["kept.txt"]);
    assert_eq!(
        larder_service::file_history(&database, &alice, id, &path("/kept.txt"))
            .await
            .expect("the history can be read")
            .len(),
        kept_history
    );
    assert_eq!(
        larder_service::empty_trash(&database, &alice, id)
            .await
            .expect("emptying works"),
        0,
        "an empty trash empties to nothing"
    );
    assert_eq!(orphans(&pool).await, 0);
}

/// Whether `result` failed with the error `expected` names.
fn refused<T: std::fmt::Debug>(result: Result<T, FilesError>, expected: &str) {
    match result {
        Err(error) => assert_eq!(format!("{error:?}"), expected, "the wrong refusal"),
        Ok(value) => panic!("expected {expected}, got Ok({value:?})"),
    }
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn shares_grant_read_or_write_access(pool: PgPool) {
    use larder_core::Permission;
    let database = Database::from_pool(pool);
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let _carol = user(&database, "carol").await;
    let id = larder_service::create_library(&database, &alice, "Team")
        .await
        .expect("the library can be created")
        .id;
    larder_service::create_folder(&database, &alice, id, &path("/docs"))
        .await
        .expect("the folder can be made");
    for _ in 0..2 {
        // Twice, so the file has an earlier version.
        larder_service::commit_file(&database, &alice, id, &path("/docs/a.txt"), &[])
            .await
            .expect("the file can be committed");
    }
    larder_service::create_file(&database, &alice, id, &path("/gone.txt"))
        .await
        .expect("the file can be made");
    larder_service::delete_path(&database, &alice, id, &path("/gone.txt"))
        .await
        .expect("the file can be deleted");

    // Not shared: bob can't even tell the library exists.
    refused(
        larder_service::list_folder(&database, &bob, id, &path("/")).await,
        "LibraryNotFound",
    );
    assert!(
        larder_service::shared_with_me(&database, &bob)
            .await
            .expect("listed")
            .is_empty()
    );

    // Whom to share with: others only, by prefix, wildcards taken literally.
    let found = larder_service::find_users(&database, &alice, "B")
        .await
        .expect("the search works");
    assert_eq!(
        found
            .iter()
            .map(|user| user.username.as_str())
            .collect::<Vec<_>>(),
        ["bob"]
    );
    assert!(
        larder_service::find_users(&database, &alice, "%")
            .await
            .expect("searched")
            .is_empty()
    );
    assert!(
        larder_service::find_users(&database, &alice, "ali")
            .await
            .expect("searched")
            .is_empty()
    );
    refused(
        larder_service::share_library(&database, &alice, id, "alice", Permission::Read).await,
        "ShareWithOwner",
    );
    refused(
        larder_service::share_library(&database, &alice, id, "nobody", Permission::Read).await,
        "NoSuchUser",
    );

    // Read-only: everything that reads works, nothing that writes does.
    larder_service::share_library(&database, &alice, id, "bob", Permission::Read)
        .await
        .expect("the library can be shared");
    let shared = larder_service::shared_with_me(&database, &bob)
        .await
        .expect("listed");
    assert_eq!(shared.len(), 1);
    assert_eq!(shared[0].library.id, id);
    assert_eq!(shared[0].owner.username.as_str(), "alice");
    assert_eq!(shared[0].permission, Permission::Read);
    assert_eq!(names(&database, &bob, id, "/docs").await, ["a.txt"]);
    let versions = larder_service::file_history(&database, &bob, id, &path("/docs/a.txt"))
        .await
        .expect("bob can see the history");
    let trash = larder_service::list_trash(&database, &bob, id)
        .await
        .expect("bob sees the trash");
    larder_service::list_changes(&database, &bob, id, None, 10)
        .await
        .expect("bob sees the changes");
    let name: larder_core::EntryName = "b.txt".parse().expect("a valid name");
    refused(
        larder_service::create_folder(&database, &bob, id, &path("/x")).await,
        "ReadOnly",
    );
    refused(
        larder_service::create_file(&database, &bob, id, &path("/x.txt")).await,
        "ReadOnly",
    );
    refused(
        larder_service::commit_file(&database, &bob, id, &path("/docs/a.txt"), &[]).await,
        "ReadOnly",
    );
    refused(
        larder_service::rename_path(&database, &bob, id, &path("/docs/a.txt"), &name).await,
        "ReadOnly",
    );
    refused(
        larder_service::copy_path(&database, &bob, id, &path("/docs/a.txt"), &path("/")).await,
        "ReadOnly",
    );
    refused(
        larder_service::delete_path(&database, &bob, id, &path("/docs")).await,
        "ReadOnly",
    );
    refused(
        larder_service::restore_from_trash(
            &database,
            &bob,
            id,
            trash[0].node_id,
            trash[0].deleted_seq,
        )
        .await,
        "ReadOnly",
    );
    refused(
        larder_service::restore_file_version(
            &database,
            &bob,
            id,
            &path("/docs/a.txt"),
            versions[1].file_version_id,
        )
        .await,
        "ReadOnly",
    );
    refused(
        larder_service::ensure_folder(&database, &bob, id, &path("/y/z")).await,
        "ReadOnly",
    );

    // Read-write: contents can change, the library itself can't.
    larder_service::share_library(&database, &alice, id, "bob", Permission::ReadWrite)
        .await
        .expect("the permission can change");
    larder_service::create_folder(&database, &bob, id, &path("/bobs"))
        .await
        .expect("bob can now write");
    larder_service::restore_file_version(
        &database,
        &bob,
        id,
        &path("/docs/a.txt"),
        versions[1].file_version_id,
    )
    .await
    .expect("bob can restore a version");
    refused(
        larder_service::rename_library(&database, &bob, id, "Mine").await,
        "OwnerOnly",
    );
    refused(
        larder_service::delete_library(&database, &bob, id).await,
        "OwnerOnly",
    );
    refused(
        larder_service::set_history_days(&database, &bob, id, None).await,
        "OwnerOnly",
    );
    refused(
        larder_service::restore_library(&database, &bob, id, 1).await,
        "OwnerOnly",
    );
    refused(
        larder_service::library_shares(&database, &bob, id).await,
        "OwnerOnly",
    );
    refused(
        larder_service::share_library(&database, &bob, id, "carol", Permission::Read).await,
        "OwnerOnly",
    );
    let shares = larder_service::library_shares(&database, &alice, id)
        .await
        .expect("listed");
    assert_eq!(shares.len(), 1);
    assert_eq!(shares[0].user.id, bob.id);
    assert_eq!(shares[0].permission, Permission::ReadWrite);

    // Unshared, and deleted libraries are not listed.
    larder_service::unshare_library(&database, &alice, id, bob.id)
        .await
        .expect("the share can end");
    refused(
        larder_service::list_folder(&database, &bob, id, &path("/")).await,
        "LibraryNotFound",
    );
    larder_service::share_library(&database, &alice, id, "bob", Permission::Read)
        .await
        .expect("shared again");
    larder_service::delete_library(&database, &alice, id)
        .await
        .expect("alice can delete it");
    assert!(
        larder_service::shared_with_me(&database, &bob)
            .await
            .expect("listed")
            .is_empty()
    );
}

/// Whether `result` failed with the group error `expected` names.
fn group_refused<T: std::fmt::Debug>(
    result: Result<T, larder_service::GroupError>,
    expected: &str,
) {
    match result {
        Err(error) => assert_eq!(format!("{error:?}"), expected, "the wrong refusal"),
        Ok(value) => panic!("expected {expected}, got Ok({value:?})"),
    }
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn groups_follow_their_roles_and_share_libraries(pool: PgPool) {
    use larder_core::GroupRole;
    use larder_core::Permission;
    let database = Database::from_pool(pool);
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let carol = user(&database, "carol").await;
    let dave = user(&database, "dave").await;

    let group = larder_service::create_group(&database, &alice, " Team ")
        .await
        .expect("the group can be created");
    assert_eq!(group.name, "Team");
    group_refused(
        larder_service::create_group(&database, &bob, "TEAM").await,
        "NameTaken",
    );
    group_refused(
        larder_service::create_group(&database, &bob, "  ").await,
        "InvalidName",
    );
    group_refused(
        larder_service::group(&database, &bob, group.id).await,
        "NotFound",
    );
    group_refused(
        larder_service::group_members(&database, &bob, group.id).await,
        "NotFound",
    );

    // Owners and admins add people; plain members don't.
    for name in ["bob", "carol"] {
        larder_service::add_group_member(&database, &alice, group.id, name)
            .await
            .expect("the owner adds members");
    }
    group_refused(
        larder_service::add_group_member(&database, &alice, group.id, "bob").await,
        "AlreadyMember",
    );
    group_refused(
        larder_service::add_group_member(&database, &alice, group.id, "nobody").await,
        "NoSuchUser",
    );
    group_refused(
        larder_service::add_group_member(&database, &bob, group.id, "dave").await,
        "NotAllowed",
    );
    larder_service::set_group_admin(&database, &alice, group.id, bob.id, true)
        .await
        .expect("the owner makes admins");
    larder_service::add_group_member(&database, &bob, group.id, "dave")
        .await
        .expect("an admin adds members");
    larder_service::remove_group_member(&database, &bob, group.id, carol.id)
        .await
        .expect("an admin removes plain members");
    group_refused(
        larder_service::remove_group_member(&database, &bob, group.id, alice.id).await,
        "NotAllowed",
    );
    group_refused(
        larder_service::set_group_admin(&database, &bob, group.id, dave.id, true).await,
        "NotAllowed",
    );
    group_refused(
        larder_service::rename_group(&database, &bob, group.id, "Mine").await,
        "NotAllowed",
    );
    group_refused(
        larder_service::leave_group(&database, &alice, group.id).await,
        "OwnerCannotLeave",
    );
    let members: Vec<(String, GroupRole)> =
        larder_service::group_members(&database, &dave, group.id)
            .await
            .expect("members see the members")
            .into_iter()
            .map(|member| (member.user.username.to_string(), member.role))
            .collect();
    assert_eq!(
        members,
        [
            ("alice".to_owned(), GroupRole::Owner),
            ("bob".to_owned(), GroupRole::Admin),
            ("dave".to_owned(), GroupRole::Member),
        ]
    );
    let mine = larder_service::my_groups(&database, &alice)
        .await
        .expect("listed");
    assert_eq!((mine[0].role, mine[0].members), (GroupRole::Owner, 3));

    // A library shared with the group: its members get the access; the
    // best of a direct share and the group's counts.
    let id = larder_service::create_library(&database, &alice, "Plans")
        .await
        .expect("the library can be created")
        .id;
    larder_service::share_library_with_group(&database, &alice, id, group.id, Permission::Read)
        .await
        .expect("shared with the group");
    names(&database, &dave, id, "/").await;
    refused(
        larder_service::create_folder(&database, &dave, id, &path("/d")).await,
        "ReadOnly",
    );
    refused(
        larder_service::list_folder(&database, &carol, id, &path("/")).await,
        "LibraryNotFound",
    );
    larder_service::share_library(&database, &alice, id, "dave", Permission::ReadWrite)
        .await
        .expect("shared with dave too");
    larder_service::create_folder(&database, &dave, id, &path("/d"))
        .await
        .expect("the direct share is the better one");
    larder_service::unshare_library(&database, &alice, id, dave.id)
        .await
        .expect("unshared");
    refused(
        larder_service::create_folder(&database, &dave, id, &path("/e")).await,
        "ReadOnly",
    );
    let libraries = larder_service::group_libraries(&database, &dave, group.id)
        .await
        .expect("members see the group's libraries");
    assert_eq!(libraries.len(), 1);
    assert_eq!(libraries[0].owner.username.as_str(), "alice");
    let shares = larder_service::library_group_shares(&database, &alice, id)
        .await
        .expect("the owner sees the group shares");
    assert_eq!(shares[0].group.name, "Team");
    let other = larder_service::create_group(&database, &carol, "Other")
        .await
        .expect("carol makes a group");
    refused(
        larder_service::share_library_with_group(&database, &alice, id, other.id, Permission::Read)
            .await,
        "NoSuchGroup",
    );

    // Leaving, renaming and deleting.
    larder_service::leave_group(&database, &dave, group.id)
        .await
        .expect("a member leaves");
    refused(
        larder_service::list_folder(&database, &dave, id, &path("/")).await,
        "LibraryNotFound",
    );
    larder_service::rename_group(&database, &alice, group.id, "Team B")
        .await
        .expect("the owner renames");
    larder_service::delete_group(&database, &alice, group.id)
        .await
        .expect("the owner deletes");
    group_refused(
        larder_service::group(&database, &bob, group.id).await,
        "NotFound",
    );
    refused(
        larder_service::list_folder(&database, &bob, id, &path("/")).await,
        "LibraryNotFound",
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn folder_shares_reach_only_their_folder(pool: PgPool) {
    use larder_core::Permission;
    use larder_service::FolderRecipient;
    let database = Database::from_pool(pool);
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let carol = user(&database, "carol").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("the library can be created")
        .id;
    for folder in ["/Docs", "/Docs/inner", "/Secret"] {
        larder_service::create_folder(&database, &alice, id, &path(folder))
            .await
            .expect("the folder can be made");
    }
    larder_service::create_file(&database, &alice, id, &path("/Docs/a.txt"))
        .await
        .expect("the file can be made");
    larder_service::create_file(&database, &alice, id, &path("/Secret/s.txt"))
        .await
        .expect("the file can be made");

    // Only the owner shares, only folders, never the root.
    refused(
        larder_service::share_folder(
            &database,
            &bob,
            id,
            &path("/Docs"),
            FolderRecipient::User("carol".to_owned()),
            Permission::Read,
        )
        .await,
        "LibraryNotFound",
    );
    refused(
        larder_service::share_folder(
            &database,
            &alice,
            id,
            &path("/"),
            FolderRecipient::User("bob".to_owned()),
            Permission::Read,
        )
        .await,
        "IsRoot",
    );
    refused(
        larder_service::share_folder(
            &database,
            &alice,
            id,
            &path("/Docs/a.txt"),
            FolderRecipient::User("bob".to_owned()),
            Permission::Read,
        )
        .await,
        "NotAFolder",
    );
    refused(
        larder_service::share_folder(
            &database,
            &alice,
            id,
            &path("/Docs"),
            FolderRecipient::User("alice".to_owned()),
            Permission::Read,
        )
        .await,
        "ShareWithOwner",
    );
    let docs = larder_service::share_folder(
        &database,
        &alice,
        id,
        &path("/Docs"),
        FolderRecipient::User("bob".to_owned()),
        Permission::Read,
    )
    .await
    .expect("the folder can be shared");
    let again = larder_service::share_folder(
        &database,
        &alice,
        id,
        &path("/Docs"),
        FolderRecipient::User("bob".to_owned()),
        Permission::Read,
    )
    .await
    .expect("sharing again changes nothing");
    assert_eq!(docs, again, "one share per folder and user");

    // Bob sees the folder as its own root, and nothing outside it.
    let received = larder_service::folders_shared_with_me(&database, &bob)
        .await
        .expect("listed");
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].name.as_str(), "Docs");
    assert_eq!(received[0].share.share_id, docs);
    assert_eq!(names(&database, &bob, docs, "/").await, ["a.txt", "inner"]);
    refused(
        larder_service::list_folder(&database, &bob, id, &path("/")).await,
        "LibraryNotFound",
    );
    refused(
        larder_service::list_folder(&database, &bob, docs, &path("/Secret")).await,
        "NotFound",
    );
    let file = larder_service::file_download(&database, &bob, docs, &path("/a.txt"), None, None)
        .await
        .expect("the shared file can be read");
    assert_eq!(file.name, "a.txt");
    let zip = larder_service::zip_download(&database, &bob, docs, &path("/"), &[], None)
        .await
        .expect("the shared folder can be zipped");
    assert_eq!(
        zip.name, "Docs.zip",
        "named after the folder, not the library"
    );
    refused(
        larder_service::list_folder(&database, &carol, docs, &path("/")).await,
        "LibraryNotFound",
    );

    // Read-only means read-only; whole-library things stay with the library.
    refused(
        larder_service::create_folder(&database, &bob, docs, &path("/new")).await,
        "ReadOnly",
    );
    refused(
        larder_service::list_trash(&database, &bob, docs).await,
        "WholeLibraryOnly",
    );
    refused(
        larder_service::list_changes(&database, &bob, docs, None, 10).await,
        "WholeLibraryOnly",
    );
    refused(
        larder_service::zip_download(&database, &bob, docs, &path("/"), &[], Some(1)).await,
        "WholeLibraryOnly",
    );
    refused(
        larder_service::folder_shares(&database, &bob, docs, &path("/inner")).await,
        "OwnerOnly",
    );

    // Read-write: changes land in the right place, and stay inside.
    larder_service::share_folder(
        &database,
        &alice,
        id,
        &path("/Docs"),
        FolderRecipient::User("bob".to_owned()),
        Permission::ReadWrite,
    )
    .await
    .expect("the permission can change");
    larder_service::create_folder(&database, &bob, docs, &path("/new"))
        .await
        .expect("bob can write now");
    larder_service::commit_file(&database, &bob, docs, &path("/new/b.txt"), &[])
        .await
        .expect("bob can upload");
    larder_service::ensure_folder(&database, &bob, docs, &path("/deep/er"))
        .await
        .expect("folders are made below the share");
    assert_eq!(
        names(&database, &alice, id, "/Docs").await,
        ["a.txt", "deep", "inner", "new"]
    );
    assert_eq!(names(&database, &alice, id, "/Docs/new").await, ["b.txt"]);
    larder_service::move_path(&database, &bob, docs, &path("/a.txt"), &path("/inner"))
        .await
        .expect("moves within the share work");
    refused(
        larder_service::delete_path(&database, &bob, docs, &path("/")).await,
        "IsRoot",
    );
    refused(
        larder_service::rename_path(
            &database,
            &bob,
            docs,
            &path("/"),
            &"X".parse().expect("valid"),
        )
        .await,
        "IsRoot",
    );
    assert_eq!(names(&database, &alice, id, "/Secret").await, ["s.txt"]);

    // The share follows the folder when it moves, and leads nowhere while
    // it is deleted.
    larder_service::move_path(&database, &alice, id, &path("/Docs"), &path("/Secret"))
        .await
        .expect("alice can move the folder");
    assert_eq!(
        names(&database, &bob, docs, "/").await,
        ["deep", "inner", "new"]
    );
    refused(
        larder_service::list_folder(&database, &bob, docs, &path("/s.txt")).await,
        "NotFound",
    );
    larder_service::delete_path(&database, &alice, id, &path("/Secret"))
        .await
        .expect("alice can delete it");
    refused(
        larder_service::list_folder(&database, &bob, docs, &path("/")).await,
        "LibraryNotFound",
    );
    assert!(
        larder_service::folders_shared_with_me(&database, &bob)
            .await
            .expect("listed")
            .is_empty()
    );

    // Groups: members of the group reach the folder; the owner must be in it.
    larder_service::create_folder(&database, &alice, id, &path("/Team"))
        .await
        .expect("the folder can be made");
    let group = larder_service::create_group(&database, &bob, "Crew")
        .await
        .expect("the group can be made");
    refused(
        larder_service::share_folder(
            &database,
            &alice,
            id,
            &path("/Team"),
            FolderRecipient::Group(group.id),
            Permission::Read,
        )
        .await,
        "NoSuchGroup",
    );
    larder_service::add_group_member(&database, &bob, group.id, "alice")
        .await
        .expect("alice joins");
    larder_service::add_group_member(&database, &bob, group.id, "carol")
        .await
        .expect("carol joins");
    let team = larder_service::share_folder(
        &database,
        &alice,
        id,
        &path("/Team"),
        FolderRecipient::Group(group.id),
        Permission::Read,
    )
    .await
    .expect("the folder can be shared with the group");
    assert!(names(&database, &carol, team, "/").await.is_empty());
    let folders = larder_service::group_folders(&database, &carol, group.id)
        .await
        .expect("listed");
    assert_eq!(folders.len(), 1);
    assert_eq!(folders[0].name.as_str(), "Team");
    let shares = larder_service::folder_shares(&database, &alice, id, &path("/Team"))
        .await
        .expect("listed");
    assert_eq!(shares.len(), 1);
    assert_eq!(
        shares[0].group.as_ref().map(|group| group.name.as_str()),
        Some("Crew")
    );
    larder_service::unshare_folder(&database, &alice, id, team)
        .await
        .expect("the share can end");
    refused(
        larder_service::list_folder(&database, &carol, team, &path("/")).await,
        "LibraryNotFound",
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn libraries_are_shared_with_all_and_listed_in_share_admin(pool: PgPool) {
    use larder_core::Permission;
    use larder_service::FolderRecipient;
    use larder_service::ShareTarget;
    let database = Database::from_pool(pool);
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let id = larder_service::create_library(&database, &alice, "Handbook")
        .await
        .expect("the library can be created")
        .id;
    larder_service::create_folder(&database, &alice, id, &path("/Forms"))
        .await
        .expect("the folder can be made");

    // Only the owner shares with all; then everyone can read, not write.
    refused(
        larder_service::share_with_all(&database, &bob, id, Some(Permission::Read)).await,
        "LibraryNotFound",
    );
    larder_service::share_with_all(&database, &alice, id, Some(Permission::Read))
        .await
        .expect("alice shares it with all");
    assert_eq!(
        larder_service::public_share(&database, &alice, id)
            .await
            .expect("read"),
        Some(Permission::Read)
    );
    let all = larder_service::shared_with_all(&database, &bob)
        .await
        .expect("listed");
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].library.id, id);
    assert!(
        larder_service::shared_with_all(&database, &alice)
            .await
            .expect("listed")
            .is_empty(),
        "the owner's own libraries aren't listed for them"
    );
    assert_eq!(names(&database, &bob, id, "/").await, ["Forms"]);
    refused(
        larder_service::create_folder(&database, &bob, id, &path("/x")).await,
        "ReadOnly",
    );
    // A better direct share wins.
    larder_service::share_library(&database, &alice, id, "bob", Permission::ReadWrite)
        .await
        .expect("shared with bob");
    larder_service::create_folder(&database, &bob, id, &path("/x"))
        .await
        .expect("bob can write with his own share");
    larder_service::share_folder(
        &database,
        &alice,
        id,
        &path("/Forms"),
        FolderRecipient::User("bob".to_owned()),
        Permission::Read,
    )
    .await
    .expect("the folder can be shared");

    // Share Admin: library shares first, then the folder's.
    let made = larder_service::my_shares(&database, &alice)
        .await
        .expect("listed");
    let summary: Vec<(String, String, &str)> = made
        .iter()
        .map(|made| {
            let target = match &made.share.target {
                ShareTarget::User(user) => user.username.to_string(),
                ShareTarget::Group(group) => group.name.clone(),
                ShareTarget::Everyone => "everyone".to_owned(),
            };
            (
                made.path
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default(),
                target,
                made.share.permission.as_str(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("/".to_owned(), "bob".to_owned(), "rw"),
            ("/".to_owned(), "everyone".to_owned(), "r"),
            ("/Forms".to_owned(), "bob".to_owned(), "r"),
        ]
    );
    assert!(
        larder_service::my_shares(&database, &bob)
            .await
            .expect("listed")
            .is_empty()
    );

    // A deleted folder's share is still listed, without a path, so it can
    // be removed.
    larder_service::delete_path(&database, &alice, id, &path("/Forms"))
        .await
        .expect("deleted");
    let made = larder_service::my_shares(&database, &alice)
        .await
        .expect("listed");
    assert_eq!(made.len(), 3);
    assert_eq!(made[2].path, None);

    // Stopping the share with all leaves bob's own.
    larder_service::share_with_all(&database, &alice, id, None)
        .await
        .expect("stopped");
    assert!(
        larder_service::shared_with_all(&database, &bob)
            .await
            .expect("listed")
            .is_empty()
    );
    assert_eq!(names(&database, &bob, id, "/").await, ["x"]);
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn download_links_open_as_their_maker(pool: PgPool) {
    use larder_core::Permission;
    use larder_service::FolderRecipient;
    use larder_service::LinkError;
    use larder_service::LinkOptions;
    let database = Database::from_pool(pool.clone());
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("the library can be created")
        .id;
    larder_service::create_folder(&database, &alice, id, &path("/Docs"))
        .await
        .expect("the folder can be made");
    larder_service::create_file(&database, &alice, id, &path("/Docs/a.txt"))
        .await
        .expect("the file can be made");
    fn link_error<T>(result: Result<T, LinkError>) -> String {
        match result {
            Err(error) => format!("{error:?}"),
            Ok(_) => "Ok".to_owned(),
        }
    }

    // Bob, with a read-only share of the folder, can't make links.
    let docs = larder_service::share_folder(
        &database,
        &alice,
        id,
        &path("/Docs"),
        FolderRecipient::User("bob".to_owned()),
        Permission::Read,
    )
    .await
    .expect("shared");
    assert_eq!(
        link_error(
            larder_service::create_download_link(
                &database,
                &bob,
                docs,
                &path("/a.txt"),
                LinkOptions::default()
            )
            .await
        ),
        "Files(ReadOnly)"
    );

    // Options are checked.
    let short = LinkOptions {
        password: Some("short".to_owned()),
        expire_days: None,
        allow_upload: false,
    };
    assert_eq!(
        link_error(
            larder_service::create_download_link(
                &database,
                &alice,
                id,
                &path("/Docs/a.txt"),
                short
            )
            .await
        ),
        "BadPassword"
    );
    let forever = LinkOptions {
        password: None,
        expire_days: Some(0),
        allow_upload: false,
    };
    assert_eq!(
        link_error(
            larder_service::create_download_link(
                &database,
                &alice,
                id,
                &path("/Docs/a.txt"),
                forever
            )
            .await
        ),
        "BadExpiry"
    );

    // Alice's link opens as her, at the file, and follows a move.
    let link = larder_service::create_download_link(
        &database,
        &alice,
        id,
        &path("/Docs/a.txt"),
        LinkOptions {
            password: Some("link password".to_owned()),
            expire_days: Some(7),
            allow_upload: false,
        },
    )
    .await
    .expect("the link can be made");
    assert_eq!(link.token.len(), 32);
    assert_eq!(
        link_error(
            larder_service::create_download_link(
                &database,
                &alice,
                id,
                &path("/Docs/a.txt"),
                LinkOptions::default()
            )
            .await
        ),
        "Exists"
    );
    let found = larder_service::download_link_of(&database, &alice, id, &path("/Docs/a.txt"))
        .await
        .expect("looked up");
    assert_eq!(found.map(|found| found.token), Some(link.token.clone()));
    let open = larder_service::open_link(&database, &link.token)
        .await
        .expect("the link opens");
    assert_eq!(open.maker.id, alice.id);
    assert_eq!(open.path.to_string(), "/Docs/a.txt");
    assert_eq!(open.name, "a.txt");
    assert!(!open.is_folder);
    larder_service::rename_path(
        &database,
        &alice,
        id,
        &path("/Docs/a.txt"),
        &"b.txt".parse().expect("valid"),
    )
    .await
    .expect("renamed");
    let open = larder_service::open_link(&database, &link.token)
        .await
        .expect("the link still opens");
    assert_eq!(open.path.to_string(), "/Docs/b.txt");

    // The password: no cookie, a wrong one, then the cookie unlock sets.
    let mut headers = http::HeaderMap::new();
    assert!(!larder_service::is_unlocked(&open, &headers));
    let attempts = larder_service::Attempts::default();
    let address = |text: &str| Some(larder_service::ClientAddress(text.parse().expect("valid")));
    let unlock = |password: &str, from: &str| {
        larder_service::unlock(
            &open,
            password.to_owned(),
            larder_service::CookieScheme::Http,
            &attempts,
            address(from),
        )
    };
    assert_eq!(
        link_error(unlock("wrong password", "192.0.2.1").await),
        "WrongPassword"
    );
    let cookie = unlock("link password", "192.0.2.1")
        .await
        .expect("the right password unlocks");
    // Guessing is cut off: after ten wrong tries even the right password
    // is refused from that address for a while, but not from others.
    for _ in 0..larder_service::TARGET_FAILURES {
        assert_eq!(
            link_error(unlock("guess", "192.0.2.9").await),
            "WrongPassword"
        );
    }
    assert!(
        link_error(unlock("link password", "192.0.2.9").await).starts_with("TooManyAttempts"),
        "the guesser is held back"
    );
    unlock("link password", "192.0.2.10")
        .await
        .expect("others still unlock");
    let pair = cookie
        .to_str()
        .expect("ASCII")
        .split(';')
        .next()
        .expect("a name and value")
        .to_owned();
    headers.insert(http::header::COOKIE, pair.parse().expect("a header value"));
    assert!(larder_service::is_unlocked(&open, &headers));
    let other = pair.replacen(&link.token, &"0".repeat(32), 1);
    headers.insert(http::header::COOKIE, other.parse().expect("a header value"));
    assert!(!larder_service::is_unlocked(&open, &headers), "per link");

    // Unknown, malformed and expired links.
    for bad in ["nonsense", &"0".repeat(32)] {
        assert_eq!(
            link_error(larder_service::open_link(&database, bad).await),
            "NotFound"
        );
    }
    sqlx::query("UPDATE share_links SET expires_at = now() - interval '1 second'")
        .execute(&pool)
        .await
        .expect("the link can be aged");
    assert_eq!(
        link_error(larder_service::open_link(&database, &link.token).await),
        "Expired"
    );

    // A link made through a folder share stops when the share ends.
    larder_service::share_folder(
        &database,
        &alice,
        id,
        &path("/Docs"),
        FolderRecipient::User("bob".to_owned()),
        Permission::ReadWrite,
    )
    .await
    .expect("bob can write now");
    let bobs = larder_service::create_download_link(
        &database,
        &bob,
        docs,
        &path("/b.txt"),
        LinkOptions::default(),
    )
    .await
    .expect("bob makes a link");
    let open = larder_service::open_link(&database, &bobs.token)
        .await
        .expect("it opens");
    assert_eq!(open.path.to_string(), "/b.txt", "inside bob's share");
    assert!(larder_service::is_unlocked(&open, &http::HeaderMap::new()));
    larder_service::unshare_folder(&database, &alice, id, docs)
        .await
        .expect("unshared");
    assert_eq!(
        link_error(larder_service::open_link(&database, &bobs.token).await),
        "NotFound"
    );

    // Deleted items and deleted links.
    let again = larder_service::create_download_link(
        &database,
        &alice,
        id,
        &path("/Docs"),
        LinkOptions::default(),
    )
    .await
    .expect("a folder link");
    assert!(
        larder_service::open_link(&database, &again.token)
            .await
            .expect("opens")
            .is_folder
    );
    assert_eq!(
        link_error(larder_service::delete_link(&database, &bob, &again.token).await),
        "NotFound",
        "only the maker deletes"
    );
    larder_service::delete_path(&database, &alice, id, &path("/Docs"))
        .await
        .expect("deleted");
    assert_eq!(
        link_error(larder_service::open_link(&database, &again.token).await),
        "NotFound"
    );
    larder_service::delete_link(&database, &alice, &again.token)
        .await
        .expect("the maker deletes it");
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn links_are_listed_for_their_maker(pool: PgPool) {
    use larder_core::Permission;
    use larder_service::FolderRecipient;
    use larder_service::LinkOptions;
    let database = Database::from_pool(pool.clone());
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("the library can be created")
        .id;
    larder_service::create_folder(&database, &alice, id, &path("/Docs"))
        .await
        .expect("the folder can be made");
    larder_service::create_file(&database, &alice, id, &path("/Docs/a.txt"))
        .await
        .expect("the file can be made");
    let docs = larder_service::share_folder(
        &database,
        &alice,
        id,
        &path("/Docs"),
        FolderRecipient::User("bob".to_owned()),
        Permission::ReadWrite,
    )
    .await
    .expect("shared");
    let file = larder_service::create_download_link(
        &database,
        &alice,
        id,
        &path("/Docs/a.txt"),
        LinkOptions::default(),
    )
    .await
    .expect("alice's link");
    let inbox = larder_service::create_upload_link(
        &database,
        &bob,
        docs,
        &path("/"),
        LinkOptions::default(),
    )
    .await
    .expect("bob's link through the folder share");
    let places = |links: Vec<larder_service::MadeLink>| {
        links
            .into_iter()
            .map(|made| {
                let place = made.place.map(|place| {
                    (
                        place.scope,
                        place.scope_name,
                        place.path.to_string(),
                        place.is_folder,
                    )
                });
                (made.link.token, place)
            })
            .collect::<Vec<_>>()
    };

    // Each sees their own, as they reach it.
    let mine = larder_service::my_links(&database, &alice)
        .await
        .expect("listed");
    assert_eq!(
        places(mine),
        [(
            file.token.clone(),
            Some((id, "Work".to_owned(), "/Docs/a.txt".to_owned(), false))
        )]
    );
    let bobs = larder_service::my_links(&database, &bob)
        .await
        .expect("listed");
    assert_eq!(
        places(bobs),
        [(
            inbox.token.clone(),
            Some((docs, "Docs".to_owned(), "/".to_owned(), true))
        )]
    );

    // A deleted item or a lost share leaves the link listed, placeless.
    larder_service::delete_path(&database, &alice, id, &path("/Docs/a.txt"))
        .await
        .expect("deleted");
    larder_service::unshare_folder(&database, &alice, id, docs)
        .await
        .expect("unshared");
    for (who, token) in [(&alice, &file.token), (&bob, &inbox.token)] {
        let links = larder_service::my_links(&database, who)
            .await
            .expect("listed");
        assert_eq!(places(links), [(token.clone(), None)]);
    }
}

/// Key data for an encrypted library with the library key `key`, as a
/// browser would send it; the password's key is fixed, not derived.
fn key_record(key: &larder_crypto::Key, wrap_with: u8) -> larder_service::LibraryKeyRecord {
    let kek = larder_crypto::Key::from_bytes([wrap_with; 32]);
    larder_service::LibraryKeyRecord {
        salt: vec![wrap_with; 16],
        kdf_memory_kib: 64 * 1024,
        kdf_iterations: 3,
        kdf_parallelism: 1,
        wrapped_key: larder_crypto::wrap_key(&kek, key, &[wrap_with; 24]),
        key_check: larder_crypto::key_check(key).to_vec(),
    }
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn encrypted_libraries_keep_only_wrapped_keys(pool: PgPool) {
    use larder_service::FilesError;
    let database = Database::from_pool(pool.clone());
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let key = larder_crypto::Key::from_bytes([9; 32]);
    let record = key_record(&key, 1);
    let library =
        larder_service::create_encrypted_library(&database, &alice, "Secrets", record.clone())
            .await
            .expect("created");
    assert!(library.encrypted, "marked encrypted");
    assert_eq!(
        larder_service::library_key(&database, &alice, library.id)
            .await
            .expect("alice reads the key data"),
        record
    );
    let listed = larder_service::list_libraries(&database, &alice)
        .await
        .expect("listed");
    assert!(listed.iter().any(|library| library.encrypted), "{listed:?}");

    // Bad key data, plaintext operations and strangers are refused.
    let mut weak = record.clone();
    weak.kdf_memory_kib = 1024;
    let mut short = record.clone();
    short.wrapped_key.pop();
    for bad in [weak, short] {
        assert!(matches!(
            larder_service::create_encrypted_library(&database, &alice, "Other", bad).await,
            Err(FilesError::BadLibraryKey)
        ));
    }
    assert!(matches!(
        larder_service::create_folder(&database, &alice, library.id, &path("/Docs")).await,
        Err(FilesError::Encrypted)
    ));
    assert!(matches!(
        larder_service::list_folder(&database, &alice, library.id, &path("/Docs")).await,
        Err(FilesError::Encrypted)
    ));
    assert!(
        larder_service::list_folder(&database, &alice, library.id, &path("/"))
            .await
            .expect("the root lists")
            .is_empty(),
        "nothing in it yet"
    );
    assert!(matches!(
        larder_service::library_key(&database, &bob, library.id).await,
        Err(FilesError::LibraryNotFound)
    ));
    let plain = larder_service::create_library(&database, &alice, "Plain")
        .await
        .expect("created");
    assert!(matches!(
        larder_service::library_key(&database, &alice, plain.id).await,
        Err(FilesError::NotFound)
    ));

    // A new password must wrap the same key.
    let stranger = key_record(&larder_crypto::Key::from_bytes([8; 32]), 2);
    assert!(matches!(
        larder_service::change_library_password(&database, &alice, library.id, stranger).await,
        Err(FilesError::BadLibraryKey)
    ));
    let renewed = key_record(&key, 3);
    assert!(matches!(
        larder_service::change_library_password(&database, &bob, library.id, renewed.clone()).await,
        Err(FilesError::LibraryNotFound)
    ));
    larder_service::change_library_password(&database, &alice, library.id, renewed.clone())
        .await
        .expect("the same key, wrapped anew");
    let stored = larder_service::library_key(&database, &alice, library.id)
        .await
        .expect("read");
    assert_eq!(stored, renewed);
    let kek = larder_crypto::Key::from_bytes([3; 32]);
    assert_eq!(
        larder_crypto::unwrap_key(&kek, &stored.wrapped_key).expect("the new password opens it"),
        key
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn encrypted_trees_hold_only_name_hashes(pool: PgPool) {
    use larder_service::FilesError;
    let database = Database::from_pool(pool.clone());
    let alice = user(&database, "alice").await;
    let key = larder_crypto::Key::from_bytes([9; 32]);
    let keys = larder_crypto::LibraryKeys::new(&key);
    let id =
        larder_service::create_encrypted_library(&database, &alice, "Vault", key_record(&key, 1))
            .await
            .expect("created")
            .id;
    let hash = |name: &str| {
        keys.name_hash(name)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let (docs, old, notes) = (hash("Docs"), hash("Old"), hash("notes.txt"));

    // Folders named by hashes, their sealed names kept beside.
    for folder in [&docs, &old] {
        larder_service::create_folder(&database, &alice, id, &path(&format!("/{folder}")))
            .await
            .expect("a hash-named folder");
    }
    larder_service::add_sealed_names(
        &database,
        &alice,
        id,
        vec![
            (docs.clone(), keys.seal_name("Docs", &[1; 24])),
            (old.clone(), keys.seal_name("Old", &[2; 24])),
        ],
    )
    .await
    .expect("stored");
    // A second sealing of a known name changes nothing.
    larder_service::add_sealed_names(
        &database,
        &alice,
        id,
        vec![(docs.clone(), keys.seal_name("Docs", &[3; 24]))],
    )
    .await
    .expect("ignored");
    let mut found = larder_service::sealed_names(
        &database,
        &alice,
        id,
        vec![docs.clone(), old.clone(), notes.clone()],
    )
    .await
    .expect("read");
    found.sort();
    let mut opened: Vec<String> = found
        .iter()
        .map(|(_, sealed)| keys.open_name(sealed).expect("opens"))
        .collect();
    opened.sort();
    assert_eq!(opened, ["Docs", "Old"], "unknown hashes are left out");
    assert!(
        found
            .iter()
            .any(|(hash, sealed)| *hash == docs && *sealed == keys.seal_name("Docs", &[1; 24])),
        "the first sealing stays"
    );

    // Moves work on hashes; a taken name is refused, never numbered.
    larder_service::move_path(
        &database,
        &alice,
        id,
        &path(&format!("/{old}")),
        &path(&format!("/{docs}")),
    )
    .await
    .expect("moved");
    larder_service::create_folder(&database, &alice, id, &path(&format!("/{old}")))
        .await
        .expect("made again");
    assert!(
        matches!(
            larder_service::copy_path(
                &database,
                &alice,
                id,
                &path(&format!("/{old}")),
                &path(&format!("/{docs}")),
            )
            .await,
            Err(FilesError::NameTaken)
        ),
        "no \"hash (1)\" names"
    );
    let listed = larder_service::list_folder(&database, &alice, id, &path(&format!("/{docs}")))
        .await
        .expect("listed");
    assert_eq!(
        listed
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        [old.as_str()]
    );

    // A folder and everything in it, for a zip built in the browser.
    let paths = |subtree: Vec<larder_db::SubtreeEntry>| {
        let mut paths: Vec<_> = subtree.into_iter().map(|entry| entry.path).collect();
        paths.sort();
        paths
    };
    let sorted = |mut paths: Vec<String>| {
        paths.sort();
        paths
    };
    let subtree =
        larder_service::sealed_subtree(&database, &alice, id, &path(&format!("/{docs}")), None)
            .await
            .expect("the subtree");
    assert_eq!(
        paths(subtree),
        sorted(vec![docs.clone(), format!("{docs}/{old}")])
    );
    // The root zips what is in it (a snapshot's "Download all").
    let everything = larder_service::sealed_subtree(&database, &alice, id, &path("/"), None)
        .await
        .expect("the whole library");
    let all = sorted(vec![old.clone(), docs.clone(), format!("{docs}/{old}")]);
    assert_eq!(paths(everything), all);
    assert!(matches!(
        larder_service::sealed_subtree(
            &database,
            &alice,
            id,
            &path(&format!("/{docs}/{old}/{notes}")),
            None
        )
        .await,
        Err(FilesError::NotFound)
    ));

    // A snapshot from before a deletion still has the folder.
    let snapshot = larder_service::list_changes(&database, &alice, id, None, 1)
        .await
        .expect("listed")[0]
        .seq;
    larder_service::delete_path(&database, &alice, id, &path(&format!("/{docs}")))
        .await
        .expect("deleted");
    let now = larder_service::sealed_subtree(&database, &alice, id, &path("/"), None)
        .await
        .expect("the whole library");
    assert_eq!(paths(now), std::slice::from_ref(&old));
    let then = larder_service::sealed_subtree(&database, &alice, id, &path("/"), Some(snapshot))
        .await
        .expect("the snapshot");
    assert_eq!(paths(then), all);
    let then = larder_service::sealed_subtree(
        &database,
        &alice,
        id,
        &path(&format!("/{docs}/{old}")),
        Some(snapshot),
    )
    .await
    .expect("a folder of the snapshot");
    assert_eq!(paths(then), std::slice::from_ref(&old));
    larder_service::restore_from_snapshot(
        &database,
        &alice,
        id,
        snapshot,
        &path(&format!("/{docs}")),
    )
    .await
    .expect("restored");
    let plain = larder_service::create_library(&database, &alice, "Unencrypted")
        .await
        .expect("created")
        .id;
    larder_service::create_folder(&database, &alice, plain, &path("/Docs"))
        .await
        .expect("made");
    assert!(
        matches!(
            larder_service::sealed_subtree(&database, &alice, plain, &path("/Docs"), None).await,
            Err(FilesError::NotFound)
        ),
        "plain libraries zip on the server"
    );

    assert!(
        matches!(
            larder_service::rename_path(
                &database,
                &alice,
                id,
                &path(&format!("/{docs}")),
                &"Docs".parse().expect("valid"),
            )
            .await,
            Err(FilesError::Encrypted)
        ),
        "no plaintext names, renamed either"
    );

    // Bad sealed names, plain libraries and reading contents are refused.
    for bad in [
        vec![("Docs".to_owned(), keys.seal_name("Docs", &[1; 24]))],
        vec![(docs.clone(), vec![0; 10])],
    ] {
        assert!(matches!(
            larder_service::add_sealed_names(&database, &alice, id, bad).await,
            Err(FilesError::BadLibraryKey)
        ));
    }
    let plain = larder_service::create_library(&database, &alice, "Plain")
        .await
        .expect("created");
    assert!(matches!(
        larder_service::sealed_names(&database, &alice, plain.id, vec![docs.clone()]).await,
        Err(FilesError::NotFound)
    ));
    assert!(matches!(
        larder_service::create_download_link(
            &database,
            &alice,
            id,
            &path(&format!("/{docs}")),
            larder_service::LinkOptions::default(),
        )
        .await,
        Err(larder_service::LinkError::Files(FilesError::Encrypted))
    ));
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn links_are_changed_by_their_maker(pool: PgPool) {
    use larder_service::LinkEdit;
    use larder_service::LinkError;
    use larder_service::LinkOptions;
    let database = Database::from_pool(pool);
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("the library can be created")
        .id;
    larder_service::create_folder(&database, &alice, id, &path("/Docs"))
        .await
        .expect("the folder can be made");
    larder_service::create_file(&database, &alice, id, &path("/a.txt"))
        .await
        .expect("the file can be made");
    let file_link = larder_service::create_download_link(
        &database,
        &alice,
        id,
        &path("/a.txt"),
        LinkOptions {
            password: Some("first password".to_owned()),
            expire_days: Some(7),
            allow_upload: false,
        },
    )
    .await
    .expect("the link can be made");
    let edit = |token: String, who: UserRecord, edit: LinkEdit| {
        let database = database.clone();
        async move { larder_service::edit_link(&database, &who, &token, edit).await }
    };
    let error = |result: Result<larder_db::LinkRecord, LinkError>| match result {
        Err(error) => format!("{error:?}"),
        Ok(_) => "Ok".to_owned(),
    };

    // Only its maker changes it, and only to what is allowed.
    let nothing = LinkEdit::default;
    assert_eq!(
        error(edit(file_link.token.clone(), bob.clone(), nothing()).await),
        "NotFound"
    );
    assert_eq!(
        error(edit("not a token".to_owned(), alice.clone(), nothing()).await),
        "NotFound"
    );
    let uploads = LinkEdit {
        allow_upload: Some(true),
        ..nothing()
    };
    assert_eq!(
        error(edit(file_link.token.clone(), alice.clone(), uploads.clone()).await),
        "Files(NotAFolder)"
    );
    let short = LinkEdit {
        password: Some(Some("short".to_owned())),
        ..nothing()
    };
    assert_eq!(
        error(edit(file_link.token.clone(), alice.clone(), short).await),
        "BadPassword"
    );
    let zero = LinkEdit {
        expire_days: Some(Some(0)),
        ..nothing()
    };
    assert_eq!(
        error(edit(file_link.token.clone(), alice.clone(), zero).await),
        "BadExpiry"
    );

    // Nothing asked, nothing changes.
    let same = edit(file_link.token.clone(), alice.clone(), nothing())
        .await
        .expect("changed");
    assert_eq!(same, file_link);

    // A new password and expiry; then neither.
    let changed = edit(
        file_link.token.clone(),
        alice.clone(),
        LinkEdit {
            password: Some(Some("second password".to_owned())),
            expire_days: Some(Some(30)),
            allow_upload: None,
        },
    )
    .await
    .expect("changed");
    assert!(changed.password_hash.is_some());
    assert_ne!(changed.password_hash, file_link.password_hash);
    let expires = changed.expires_at.expect("it expires");
    let expected = file_link.expires_at.expect("it expired") + 23 * 86_400;
    assert!(
        (expected - 5..=expected + 5).contains(&expires),
        "30 days from now"
    );
    let cleared = edit(
        file_link.token.clone(),
        alice.clone(),
        LinkEdit {
            password: Some(None),
            expire_days: Some(None),
            allow_upload: None,
        },
    )
    .await
    .expect("changed");
    assert_eq!((cleared.password_hash, cleared.expires_at), (None, None));
    assert_eq!(cleared.views, file_link.views);

    // A folder's download link may take uploads; an upload link has no
    // such setting.
    let folder_link = larder_service::create_download_link(
        &database,
        &alice,
        id,
        &path("/Docs"),
        LinkOptions {
            allow_upload: true,
            ..LinkOptions::default()
        },
    )
    .await
    .expect("the link can be made");
    assert!(folder_link.allows_upload);
    let closed = edit(
        folder_link.token.clone(),
        alice.clone(),
        LinkEdit {
            allow_upload: Some(false),
            ..nothing()
        },
    )
    .await
    .expect("changed");
    assert!(!closed.allows_upload);
    let upload_link = larder_service::create_upload_link(
        &database,
        &alice,
        id,
        &path("/Docs"),
        LinkOptions::default(),
    )
    .await
    .expect("the link can be made");
    assert!(!upload_link.allows_upload);
    assert_eq!(
        error(edit(upload_link.token.clone(), alice.clone(), uploads).await),
        "NotFound"
    );
    assert!(matches!(
        larder_service::create_download_link(
            &database,
            &alice,
            id,
            &path("/a.txt"),
            LinkOptions {
                allow_upload: true,
                ..LinkOptions::default()
            },
        )
        .await,
        Err(LinkError::Files(FilesError::NotAFolder))
    ));
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn changes_list_their_entries_and_are_filtered(pool: PgPool) {
    use larder_service::ChangeFilter;
    use larder_service::ItemChange;
    let database = Database::from_pool(pool);
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("the library can be created")
        .id;
    let name = |text: &str| -> larder_core::EntryName { text.parse().expect("valid") };
    larder_service::create_folder(&database, &alice, id, &path("/Docs"))
        .await
        .expect("made");
    for file in ["/Docs/a.txt", "/b.txt", "/x.txt", "/y.txt"] {
        larder_service::create_file(&database, &alice, id, &path(file))
            .await
            .expect("made");
    }
    larder_service::rename_path(&database, &alice, id, &path("/b.txt"), &name("c.txt"))
        .await
        .expect("renamed");
    larder_service::move_path(&database, &alice, id, &path("/c.txt"), &path("/Docs"))
        .await
        .expect("moved");
    larder_service::delete_paths(
        &database,
        &alice,
        id,
        &path("/"),
        &[name("x.txt"), name("y.txt")],
    )
    .await
    .expect("deleted");
    larder_service::delete_path(&database, &alice, id, &path("/Docs"))
        .await
        .expect("deleted");
    let changes = larder_service::list_changes(&database, &alice, id, None, 100)
        .await
        .expect("listed");
    let seq_of = |description: &str| {
        changes
            .iter()
            .find(|change| change.description == description)
            .unwrap_or_else(|| panic!("no change {description:?} in {changes:#?}"))
            .seq
    };
    let items = |seq: i64| {
        let database = database.clone();
        let alice = alice.clone();
        async move {
            larder_service::change_items(&database, &alice, id, seq)
                .await
                .expect("listed")
                .into_iter()
                .map(|item| (item.change, item.name, item.old_name, item.is_folder))
                .collect::<Vec<_>>()
        }
    };

    // Each change says what it did to which entry; a deleted folder's
    // contents went with it, unlisted.
    assert_eq!(
        items(seq_of("Renamed \"b.txt\" to \"c.txt\"")).await,
        [(
            ItemChange::Renamed,
            "c.txt".to_owned(),
            Some("b.txt".to_owned()),
            false
        )]
    );
    assert_eq!(
        items(seq_of("Moved \"c.txt\"")).await,
        [(ItemChange::Moved, "c.txt".to_owned(), None, false)]
    );
    assert_eq!(
        items(seq_of("Deleted 2 items")).await,
        [
            (ItemChange::Deleted, "x.txt".to_owned(), None, false),
            (ItemChange::Deleted, "y.txt".to_owned(), None, false),
        ]
    );
    assert_eq!(
        items(seq_of("Deleted \"Docs\"")).await,
        [(ItemChange::Deleted, "Docs".to_owned(), None, true)]
    );
    assert_eq!(
        items(seq_of("Created folder \"Docs\"")).await,
        [(ItemChange::Added, "Docs".to_owned(), None, true)]
    );

    // A name finds the changes that touched it, under any of its names.
    let filtered = |filter: ChangeFilter| {
        let database = database.clone();
        let alice = alice.clone();
        async move {
            larder_service::filtered_changes(&database, &alice, id, &filter, 100)
                .await
                .expect("listed")
                .into_iter()
                .map(|change| change.description)
                .collect::<Vec<_>>()
        }
    };
    let touched = filtered(ChangeFilter {
        name: Some("C.TXT".to_owned()),
        ..ChangeFilter::default()
    })
    .await;
    assert_eq!(
        touched,
        [
            "Deleted \"Docs\"",
            "Moved \"c.txt\"",
            "Renamed \"b.txt\" to \"c.txt\""
        ]
    );
    assert!(
        filtered(ChangeFilter {
            name: Some("%".to_owned()),
            ..ChangeFilter::default()
        })
        .await
        .is_empty(),
        "wildcards are plain characters"
    );
    // A time bound leaves out what came later; `before` pages.
    assert!(
        filtered(ChangeFilter {
            until: Some(1),
            ..ChangeFilter::default()
        })
        .await
        .is_empty()
    );
    assert_eq!(
        filtered(ChangeFilter {
            until: Some(i64::from(i32::MAX)),
            ..ChangeFilter::default()
        })
        .await
        .len(),
        changes.len()
    );
    let paged = filtered(ChangeFilter {
        before: Some(changes[1].seq),
        ..ChangeFilter::default()
    })
    .await;
    assert_eq!(paged.len(), changes.len() - 2);
}
