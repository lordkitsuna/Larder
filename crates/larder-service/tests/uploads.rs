//! Uploading file contents against a real database and a temporary chunk
//! store. Run with `--features db-tests` and `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use std::path::PathBuf;

use larder_core::EntryPath;
use larder_core::Permission;
use larder_core::Role;
use larder_db::Database;
use larder_db::UserRecord;
use larder_service::ChunkId;
use larder_service::ChunkWriter;
use larder_service::FilesError;
use larder_store::ChunkStore;
use larder_store::StoreOptions;
use sqlx::PgPool;

/// A chunk store in a fresh temp folder, removed on drop.
struct TempStore {
    root: PathBuf,
    writer: ChunkWriter,
}

impl TempStore {
    fn new(tag: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("larder-uploads-{}-{tag}", std::process::id()));
        let store = ChunkStore::open(&root, StoreOptions::default()).expect("the temp store opens");
        Self {
            root,
            writer: ChunkWriter::start(store),
        }
    }
}

impl Drop for TempStore {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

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

/// Deterministic pseudo-random bytes.
fn bytes(seed: &str, length: usize) -> Vec<u8> {
    let mut data = vec![0; length];
    blake3::Hasher::new()
        .update(seed.as_bytes())
        .finalize_xof()
        .fill(&mut data);
    data
}

/// Streams `data` in 64 KiB pieces, like an HTTP body.
fn body(data: &[u8]) -> impl futures::Stream<Item = Result<Vec<u8>, String>> + Unpin {
    futures::stream::iter(
        data.chunks(64 * 1024)
            .map(|piece| Ok(piece.to_vec()))
            .collect::<Vec<_>>(),
    )
}

/// The stored content of the file at `path`, read back through the store.
async fn read_back(
    database: &Database,
    store: &TempStore,
    user: &UserRecord,
    id: larder_core::LibraryId,
    file: &str,
) -> Vec<u8> {
    let entry = database
        .resolve_path(id, path(file).names())
        .await
        .expect("the path resolves")
        .expect("the file exists");
    larder_service::library(database, user, id)
        .await
        .expect("the user may read the library");
    let mut content = Vec::new();
    for chunk in database
        .version_chunks(entry.file_version_id.expect("a file has a version"))
        .await
        .expect("the chunk list loads")
    {
        assert_eq!(
            chunk.offset,
            i64::try_from(content.len()).expect("offsets fit in i64"),
            "offsets are contiguous"
        );
        content.extend(
            store
                .writer
                .store()
                .read(&ChunkId::from_bytes(chunk.chunk_id))
                .expect("the chunk is in the store"),
        );
    }
    content
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn streamed_files_round_trip_and_get_new_versions(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let store = TempStore::new("stream");
    let alice = user(&database, "alice").await;
    let library = larder_service::create_library(&database, &alice, "Files")
        .await
        .unwrap();
    let id = library.id;

    let small = bytes("small", 100_000);
    let large = bytes("large", 40 * 1024 * 1024);
    let empty = Vec::new();
    for (name, data) in [
        ("/small.bin", &small),
        ("/large.bin", &large),
        ("/empty.txt", &empty),
    ] {
        let committed = larder_service::upload_stream(
            &database,
            &store.writer,
            &alice,
            id,
            &path(name),
            body(data),
        )
        .await
        .unwrap();
        assert_eq!(
            committed.size,
            i64::try_from(data.len()).unwrap(),
            "{name}: size from chunk rows"
        );
        assert!(!committed.replaced, "{name} is new");
        assert_eq!(
            &read_back(&database, &store, &alice, id, name).await,
            data,
            "{name} reads back"
        );
    }
    let listing = larder_service::list_folder(&database, &alice, id, &EntryPath::root())
        .await
        .unwrap();
    let sizes: Vec<(String, Option<i64>)> = listing
        .into_iter()
        .map(|entry| (entry.name, entry.size))
        .collect();
    assert_eq!(
        sizes,
        [
            ("empty.txt".to_owned(), Some(0)),
            ("large.bin".to_owned(), Some(41_943_040)),
            ("small.bin".to_owned(), Some(100_000))
        ]
    );

    // A new version keeps the node and moves the old row to history.
    let mut edited = large.clone();
    edited[20_000_000] ^= 1;
    let before = database
        .resolve_path(id, path("/large.bin").names())
        .await
        .unwrap()
        .unwrap();
    let committed = larder_service::upload_stream(
        &database,
        &store.writer,
        &alice,
        id,
        &path("/large.bin"),
        body(&edited),
    )
    .await
    .unwrap();
    assert!(committed.replaced, "the file got a new version");
    assert_eq!(committed.node_id, before.node_id, "same node");
    assert_eq!(
        read_back(&database, &store, &alice, id, "/large.bin").await,
        edited
    );
    let history: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM entry_history WHERE library_id = $1 AND name = 'large.bin'",
    )
    .bind(id.get())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(history, 1, "the previous version is in history");

    // Unchanged chunks were stored once: 40 MiB in ~4 MiB chunks, one edit.
    let chunk_count: i64 = sqlx::query_scalar("SELECT count(*) FROM chunks")
        .fetch_one(&pool)
        .await
        .unwrap();
    let large_chunks = i64::try_from(
        database
            .version_chunks(committed.file_version_id)
            .await
            .unwrap()
            .len(),
    )
    .unwrap();
    assert!(
        chunk_count <= 1 + large_chunks + 3 + 3,
        "dedup keeps most chunks: {chunk_count} chunks"
    );

    let folder = larder_service::upload_stream(
        &database,
        &store.writer,
        &alice,
        id,
        &EntryPath::root(),
        body(&small),
    )
    .await;
    assert!(
        matches!(folder, Err(FilesError::IsAFolder)),
        "got {folder:?}"
    );
    let orphan = larder_service::upload_stream(
        &database,
        &store.writer,
        &alice,
        id,
        &path("/nope/x"),
        body(&small),
    )
    .await;
    assert!(
        matches!(orphan, Err(FilesError::NotFound)),
        "got {orphan:?}"
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn chunks_are_private_to_the_library_they_were_uploaded_to(pool: PgPool) {
    let database = Database::from_pool(pool);
    let store = TempStore::new("oracle");
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let alices = larder_service::create_library(&database, &alice, "A")
        .await
        .unwrap()
        .id;
    let bobs = larder_service::create_library(&database, &bob, "B")
        .await
        .unwrap()
        .id;

    let data = bytes("secret", 50_000);
    let chunk = ChunkId::for_data(&data);
    let needed = larder_service::needed_chunks(&database, &alice, alices, &[chunk, chunk])
        .await
        .unwrap();
    assert_eq!(needed, [chunk], "needed once");
    larder_service::upload_chunk(
        &database,
        &store.writer,
        &alice,
        alices,
        chunk,
        data.clone(),
    )
    .await
    .unwrap();
    assert!(
        larder_service::needed_chunks(&database, &alice, alices, &[chunk])
            .await
            .unwrap()
            .is_empty()
    );

    // Bob's library has never seen the chunk: it is needed there, and a commit
    // naming it without uploading fails.
    assert_eq!(
        larder_service::needed_chunks(&database, &bob, bobs, &[chunk])
            .await
            .unwrap(),
        [chunk]
    );
    let stolen = larder_service::commit_file(&database, &bob, bobs, &path("/x"), &[chunk]).await;
    assert!(
        matches!(stolen, Err(FilesError::ChunksMissing)),
        "got {stolen:?}"
    );
    let other = larder_service::needed_chunks(&database, &bob, alices, &[chunk]).await;
    assert!(
        matches!(other, Err(FilesError::LibraryNotFound)),
        "got {other:?}"
    );

    // Uploading the bytes proves possession: then Bob may use it.
    larder_service::upload_chunk(&database, &store.writer, &bob, bobs, chunk, data.clone())
        .await
        .unwrap();
    let committed = larder_service::commit_file(&database, &bob, bobs, &path("/x"), &[chunk])
        .await
        .unwrap();
    assert_eq!(committed.size, 50_000);

    let wrong = larder_service::upload_chunk(
        &database,
        &store.writer,
        &bob,
        bobs,
        chunk,
        bytes("other", 10),
    )
    .await;
    assert!(
        matches!(wrong, Err(FilesError::ChunkMismatch)),
        "got {wrong:?}"
    );
    let empty = larder_service::upload_chunk(
        &database,
        &store.writer,
        &bob,
        bobs,
        ChunkId::for_data(&[]),
        Vec::new(),
    )
    .await;
    assert!(matches!(empty, Err(FilesError::ChunkSize)), "got {empty:?}");
}

/// The whole content of the file at `file` (`version` if given), downloaded.
async fn download(
    database: &Database,
    store: &TempStore,
    user: &UserRecord,
    id: larder_core::LibraryId,
    file: &str,
    version: Option<i64>,
) -> Result<Vec<u8>, larder_service::FilesError> {
    use futures::StreamExt;
    let found =
        larder_service::file_download(database, user, id, &path(file), version, None).await?;
    let mut stream =
        std::pin::pin!(found.stream(std::sync::Arc::clone(store.writer.store()), 0..found.size));
    let mut content = Vec::new();
    while let Some(piece) = stream.next().await {
        content.extend(piece.expect("the chunks can be read"));
    }
    Ok(content)
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn file_history_downloads_and_restores_versions(pool: PgPool) {
    let database = Database::from_pool(pool);
    let store = TempStore::new("history");
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let id = larder_service::create_library(&database, &alice, "Files")
        .await
        .expect("the library can be created")
        .id;
    let upload = |name: &'static str, data: &'static [u8]| {
        let (database, store, alice) = (&database, &store, &alice);
        async move {
            larder_service::upload_stream(
                database,
                &store.writer,
                alice,
                id,
                &path(name),
                body(data),
            )
            .await
            .expect("the upload works")
        }
    };
    let first = upload("/a.txt", b"one").await.file_version_id;
    let second = upload("/a.txt", b"two two").await.file_version_id;
    larder_service::rename_path(
        &database,
        &alice,
        id,
        &path("/a.txt"),
        &"b.txt".parse().expect("valid"),
    )
    .await
    .expect("renaming works");
    let third = upload("/b.txt", b"three").await.file_version_id;
    let other = upload("/other.txt", b"other").await.file_version_id;

    let history = larder_service::file_history(&database, &alice, id, &path("/b.txt"))
        .await
        .expect("the history loads");
    let summary: Vec<(i64, i64, &str, bool)> = history
        .iter()
        .map(|version| {
            (
                version.file_version_id,
                version.size,
                version.name.as_str(),
                version.current,
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            (third, 5, "b.txt", true),
            (second, 7, "b.txt", false),
            (first, 3, "a.txt", false)
        ],
        "newest first; the rename is not a version"
    );
    assert!(
        history
            .iter()
            .all(|version| version.changed_by.as_deref() == Some("alice"))
    );

    assert_eq!(
        download(&database, &store, &alice, id, "/b.txt", Some(second))
            .await
            .expect("found"),
        b"two two"
    );
    let foreign = download(&database, &store, &alice, id, "/b.txt", Some(other)).await;
    assert!(
        matches!(foreign, Err(larder_service::FilesError::NotFound)),
        "another file's version"
    );
    let result = larder_service::file_history(&database, &bob, id, &path("/b.txt")).await;
    assert!(
        matches!(result, Err(larder_service::FilesError::LibraryNotFound)),
        "{result:?}"
    );
    let result =
        larder_service::restore_file_version(&database, &alice, id, &path("/b.txt"), other).await;
    assert!(
        matches!(result, Err(larder_service::FilesError::NotFound)),
        "{result:?}"
    );

    larder_service::restore_file_version(&database, &alice, id, &path("/b.txt"), first)
        .await
        .expect("restoring works");
    assert_eq!(
        download(&database, &store, &alice, id, "/b.txt", None)
            .await
            .expect("found"),
        b"one"
    );
    let history = larder_service::file_history(&database, &alice, id, &path("/b.txt"))
        .await
        .expect("the history loads");
    let ids: Vec<(i64, bool)> = history
        .iter()
        .map(|version| (version.file_version_id, version.current))
        .collect();
    assert_eq!(
        ids,
        [
            (first, true),
            (third, false),
            (second, false),
            (first, false)
        ]
    );
    // Restoring the current version again changes nothing.
    larder_service::restore_file_version(&database, &alice, id, &path("/b.txt"), first)
        .await
        .expect("restoring the current version is a no-op");
    assert_eq!(
        larder_service::file_history(&database, &alice, id, &path("/b.txt"))
            .await
            .expect("loads")
            .len(),
        4
    );
}

/// The whole content of the file at `file` as it was after change `at`.
async fn content_at(
    database: &Database,
    store: &TempStore,
    user: &UserRecord,
    id: larder_core::LibraryId,
    file: &str,
    at: i64,
) -> Result<Vec<u8>, larder_service::FilesError> {
    use futures::StreamExt;
    let found =
        larder_service::file_download(database, user, id, &path(file), None, Some(at)).await?;
    let mut stream =
        std::pin::pin!(found.stream(std::sync::Arc::clone(store.writer.store()), 0..found.size));
    let mut content = Vec::new();
    while let Some(piece) = stream.next().await {
        content.extend(piece.expect("the chunks can be read"));
    }
    Ok(content)
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn snapshots_are_browsed_and_restored(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let store = TempStore::new("snapshots");
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let id = larder_service::create_library(&database, &alice, "Files")
        .await
        .expect("the library can be created")
        .id;
    let upload = |name: &'static str, data: &'static [u8]| {
        let (database, store, alice) = (&database, &store, &alice);
        async move {
            larder_service::upload_stream(
                database,
                &store.writer,
                alice,
                id,
                &path(name),
                body(data),
            )
            .await
            .expect("the upload works")
        }
    };
    let head = || async {
        larder_service::list_changes(&database, &alice, id, None, 1)
            .await
            .expect("the changes load")[0]
            .seq
    };
    let names_at = |folder: &'static str, at: i64| {
        let (database, alice) = (&database, &alice);
        async move {
            larder_service::list_folder_at(database, alice, id, at, &path(folder))
                .await
                .map(|entries| {
                    entries
                        .into_iter()
                        .map(|entry| entry.name)
                        .collect::<Vec<_>>()
                })
        }
    };
    let names = |folder: &'static str| {
        let (database, alice) = (&database, &alice);
        async move {
            larder_service::list_folder(database, alice, id, &path(folder))
                .await
                .expect("the folder lists")
                .into_iter()
                .map(|entry| entry.name)
                .collect::<Vec<_>>()
        }
    };

    upload("/a.txt", b"one").await;
    larder_service::create_folder(&database, &alice, id, &path("/docs"))
        .await
        .expect("the folder can be created");
    upload("/docs/x.txt", b"x one").await;
    let snapshot = head().await;

    upload("/a.txt", b"two").await;
    upload("/docs/x.txt", b"x two").await;
    upload("/new.txt", b"new").await;
    larder_service::delete_path(&database, &alice, id, &path("/docs"))
        .await
        .expect("deleting works");

    // The list of changes, newest first, in pages.
    let changes = larder_service::list_changes(&database, &alice, id, None, 100)
        .await
        .expect("the changes load");
    assert_eq!(changes[0].description, "Deleted \"docs\"");
    assert!(changes.windows(2).all(|pair| pair[0].seq > pair[1].seq));
    assert!(
        changes
            .iter()
            .all(|change| change.author.as_deref() == Some("alice"))
    );
    let older = larder_service::list_changes(&database, &alice, id, Some(changes[1].seq), 2)
        .await
        .expect("the changes load");
    assert_eq!(older, changes[2..4]);
    let change = larder_service::change(&database, &alice, id, snapshot)
        .await
        .expect("the change exists");
    assert_eq!(change.seq, snapshot);

    // Browsing and downloading the snapshot.
    assert_eq!(names_at("/", snapshot).await.unwrap(), ["a.txt", "docs"]);
    assert_eq!(names_at("/docs", snapshot).await.unwrap(), ["x.txt"]);
    assert_eq!(names("/").await, ["a.txt", "new.txt"]);
    assert_eq!(
        content_at(&database, &store, &alice, id, "/a.txt", snapshot)
            .await
            .unwrap(),
        b"one"
    );
    assert_eq!(
        content_at(&database, &store, &alice, id, "/docs/x.txt", snapshot)
            .await
            .unwrap(),
        b"x one"
    );
    let zip = larder_service::zip_download(&database, &alice, id, &path("/"), &[], Some(snapshot))
        .await
        .expect("the snapshot can be zipped");
    assert_eq!(zip.name, "Files.zip");
    let missing = names_at("/new.txt", snapshot).await;
    assert!(matches!(missing, Err(FilesError::NotFound)), "{missing:?}");
    let future = names_at("/", head().await + 1).await;
    assert!(matches!(future, Err(FilesError::NotFound)), "{future:?}");
    let foreign = larder_service::list_folder_at(&database, &bob, id, snapshot, &path("/")).await;
    assert!(
        matches!(foreign, Err(FilesError::LibraryNotFound)),
        "{foreign:?}"
    );
    let foreign = larder_service::restore_library(&database, &bob, id, snapshot).await;
    assert!(
        matches!(foreign, Err(FilesError::LibraryNotFound)),
        "{foreign:?}"
    );

    // A live file gets its old content in place; again, nothing happens.
    let restored =
        larder_service::restore_from_snapshot(&database, &alice, id, snapshot, &path("/a.txt"))
            .await
            .expect("restoring works");
    assert_eq!(restored.to_string(), "/a.txt");
    assert_eq!(
        read_back(&database, &store, &alice, id, "/a.txt").await,
        b"one"
    );
    let before = head().await;
    larder_service::restore_from_snapshot(&database, &alice, id, snapshot, &path("/a.txt"))
        .await
        .expect("restoring again works");
    assert_eq!(head().await, before, "no change for nothing");

    // A deleted folder comes back with its contents as they were, and a
    // second time under a numbered name.
    let restored =
        larder_service::restore_from_snapshot(&database, &alice, id, snapshot, &path("/docs"))
            .await
            .expect("restoring works");
    assert_eq!(restored.to_string(), "/docs");
    assert_eq!(names("/docs").await, ["x.txt"]);
    assert_eq!(
        read_back(&database, &store, &alice, id, "/docs/x.txt").await,
        b"x one"
    );
    let again =
        larder_service::restore_from_snapshot(&database, &alice, id, snapshot, &path("/docs"))
            .await
            .expect("restoring again works");
    assert_eq!(again.to_string(), "/docs (1)");
    assert_eq!(
        head_description(&database, &alice, id).await,
        "Restored \"docs (1)\" from a snapshot"
    );

    // The whole library, as one change; then undone the same way.
    let before_library_restore = head().await;
    assert!(
        larder_service::restore_library(&database, &alice, id, snapshot)
            .await
            .expect("restoring the library works")
    );
    assert_eq!(names("/").await, ["a.txt", "docs"]);
    assert_eq!(names("/docs").await, ["x.txt"]);
    assert_eq!(
        read_back(&database, &store, &alice, id, "/a.txt").await,
        b"one"
    );
    assert_eq!(
        read_back(&database, &store, &alice, id, "/docs/x.txt").await,
        b"x one"
    );
    assert!(
        head_description(&database, &alice, id)
            .await
            .starts_with("Restored the library to how it was after ")
    );
    let trash: Vec<String> = larder_service::list_trash(&database, &alice, id)
        .await
        .expect("the trash loads")
        .into_iter()
        .map(|item| item.name)
        .collect();
    assert!(trash.contains(&"new.txt".to_owned()), "{trash:?}");
    let after = head().await;
    assert!(
        !larder_service::restore_library(&database, &alice, id, snapshot)
            .await
            .expect("restoring again works")
    );
    assert_eq!(head().await, after, "no change for nothing");
    assert!(
        larder_service::restore_library(&database, &alice, id, before_library_restore)
            .await
            .expect("undoing works")
    );
    assert_eq!(names("/").await, ["a.txt", "docs", "docs (1)", "new.txt"]);
    let orphans: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM entries c
         WHERE c.parent_node_id IS NOT NULL AND NOT EXISTS (
             SELECT 1 FROM entries p
             WHERE p.library_id = c.library_id AND p.node_id = c.parent_node_id AND p.is_folder)",
    )
    .fetch_one(&pool)
    .await
    .expect("the orphan check runs");
    assert_eq!(orphans, 0);
}

async fn head_description(
    database: &Database,
    user: &UserRecord,
    id: larder_core::LibraryId,
) -> String {
    larder_service::list_changes(database, user, id, None, 1)
        .await
        .expect("the changes load")
        .remove(0)
        .description
}

/// Moves every change of the library so far `days` into the past.
async fn age(pool: &PgPool, id: larder_core::LibraryId, days: i32) {
    sqlx::query(
        "UPDATE library_changes SET created_at = created_at - make_interval(days => $2)
         WHERE library_id = $1",
    )
    .bind(id.get())
    .bind(days)
    .execute(pool)
    .await
    .expect("the changes can be aged");
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn retention_prunes_old_history_and_the_trash(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let store = TempStore::new("retention");
    let alice = user(&database, "alice").await;
    let library = |name: &'static str| {
        let (database, alice) = (&database, &alice);
        async move {
            larder_service::create_library(database, alice, name)
                .await
                .expect("the library can be created")
                .id
        }
    };
    let (limited, unlimited, recent) = (
        library("Limited").await,
        library("Unlimited").await,
        library("Recent").await,
    );
    larder_service::set_history_days(&database, &alice, unlimited, None)
        .await
        .expect("the setting can be changed");
    let too_short = larder_service::set_history_days(&database, &alice, limited, Some(7)).await;
    assert!(
        matches!(too_short, Err(FilesError::HistoryTooShort)),
        "{too_short:?}"
    );

    // Three versions of a.txt, a deleted b.txt and a folder, all old.
    for id in [limited, unlimited, recent] {
        for data in [&b"one"[..], b"two", b"three"] {
            larder_service::upload_stream(
                &database,
                &store.writer,
                &alice,
                id,
                &path("/a.txt"),
                body(data),
            )
            .await
            .expect("the upload works");
        }
        for name in ["/b.txt", "/c.txt"] {
            larder_service::upload_stream(
                &database,
                &store.writer,
                &alice,
                id,
                &path(name),
                body(b"x"),
            )
            .await
            .expect("the upload works");
        }
        larder_service::delete_path(&database, &alice, id, &path("/b.txt"))
            .await
            .expect("deleting works");
    }
    age(&pool, limited, 400).await;
    age(&pool, unlimited, 400).await;
    age(&pool, recent, 40).await;
    // Then a new version and a fresh delete.
    for id in [limited, unlimited, recent] {
        larder_service::upload_stream(
            &database,
            &store.writer,
            &alice,
            id,
            &path("/a.txt"),
            body(b"four"),
        )
        .await
        .expect("the upload works");
        larder_service::delete_path(&database, &alice, id, &path("/c.txt"))
            .await
            .expect("deleting works");
    }
    let report =
        larder_service::run_maintenance(&database, store.writer.store(), std::time::Duration::ZERO)
            .await
            .expect("maintenance runs");
    assert_eq!(report.libraries, 2, "the unlimited library is skipped");

    let versions = |id| {
        let (database, alice) = (&database, &alice);
        async move {
            larder_service::file_history(database, alice, id, &path("/a.txt"))
                .await
                .expect("the history loads")
                .into_iter()
                .map(|version| version.size)
                .collect::<Vec<_>>()
        }
    };
    let trash = |id| {
        let (database, alice) = (&database, &alice);
        async move {
            larder_service::list_trash(database, alice, id)
                .await
                .expect("the trash loads")
                .into_iter()
                .map(|item| item.name)
                .collect::<Vec<_>>()
        }
    };
    // A year: versions older than it go, but the previous one stays; the
    // trash keeps 30 days.
    assert_eq!(
        versions(limited).await,
        [4, 5],
        "four, then three (kept as the previous one)"
    );
    assert_eq!(trash(limited).await, ["c.txt"]);
    // 40 days: every version stays; b.txt's delete is past the trash's 30.
    assert_eq!(versions(recent).await, [4, 5, 3, 3]);
    assert_eq!(trash(recent).await, ["c.txt"]);
    // Unlimited keeps everything.
    assert_eq!(versions(unlimited).await, [4, 5, 3, 3]);
    assert_eq!(trash(unlimited).await, ["c.txt", "b.txt"]);
    assert_eq!(
        download(&database, &store, &alice, limited, "/a.txt", None)
            .await
            .expect("found"),
        b"four"
    );

    // Snapshots: only within the year, and the oldest kept one is whole.
    let changes = larder_service::list_changes(&database, &alice, limited, None, 100)
        .await
        .expect("the changes load");
    let oldest = changes.last().expect("some changes are kept").seq;
    assert!(oldest > 1, "the oldest changes are hidden");
    assert_eq!(changes.len(), 3, "the last old change and the two new ones");
    let names_then = larder_service::list_folder_at(&database, &alice, limited, oldest, &path("/"))
        .await
        .expect("the oldest kept snapshot lists");
    let names_then: Vec<String> = names_then.into_iter().map(|entry| entry.name).collect();
    assert_eq!(names_then, ["a.txt", "c.txt"]);
    let hidden =
        larder_service::list_folder_at(&database, &alice, limited, oldest - 1, &path("/")).await;
    assert!(matches!(hidden, Err(FilesError::NotFound)), "{hidden:?}");
    let hidden = larder_service::restore_library(&database, &alice, limited, oldest - 1).await;
    assert!(matches!(hidden, Err(FilesError::NotFound)), "{hidden:?}");

    let again =
        larder_service::run_maintenance(&database, store.writer.store(), std::time::Duration::ZERO)
            .await
            .expect("maintenance runs again");
    assert_eq!(
        again.pruned,
        larder_service::Pruned::default(),
        "nothing more to prune"
    );
}

/// Rows and files of the chunks of `data` (chunked as uploads chunk it).
async fn chunk_state(pool: &PgPool, store: &TempStore, data: &[u8]) -> Vec<(bool, bool)> {
    let mut ids = Vec::new();
    let mut chunker = larder_chunk::Chunker::new(larder_chunk::ChunkParams::default());
    let mut collect = |chunk: larder_chunk::ChunkRef<'_>| {
        ids.push(chunk.id);
        Ok::<(), std::convert::Infallible>(())
    };
    chunker.push(data, &mut collect).expect("chunking works");
    chunker.finish(&mut collect).expect("chunking works");
    let mut state = Vec::new();
    for id in ids {
        let row: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM chunks WHERE id = $1)")
            .bind(id.as_bytes().as_slice())
            .fetch_one(pool)
            .await
            .expect("the chunk query runs");
        state.push((
            row,
            store
                .writer
                .store()
                .contains(&id)
                .expect("the store answers"),
        ));
    }
    state
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn gc_deletes_what_nothing_uses(pool: PgPool) {
    use std::time::Duration;
    let database = Database::from_pool(pool.clone());
    let store = TempStore::new("gc");
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Files")
        .await
        .expect("the library can be created")
        .id;
    let gone = larder_service::create_library(&database, &alice, "Gone")
        .await
        .expect("the library can be created")
        .id;
    let shared = bytes("shared", 300_000);
    let alone = bytes("alone", 200_000);
    let text = b"compressible text, line after line\n".repeat(20_000);
    for (library, name, data) in [
        (id, "/a.bin", &shared),
        (id, "/b.bin", &alone),
        (id, "/c.bin", &shared),
        (id, "/text.txt", &text),
        (gone, "/g.bin", &bytes("gone", 100_000)),
    ] {
        larder_service::upload_stream(
            &database,
            &store.writer,
            &alice,
            library,
            &path(name),
            body(data),
        )
        .await
        .expect("the upload works");
    }
    let (size, stored): (i32, Option<i32>) =
        sqlx::query_as("SELECT size, stored_size FROM chunks ORDER BY size DESC LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("the chunk row loads");
    assert_eq!(size, i32::try_from(text.len()).expect("small"));
    assert!(
        stored.expect("recorded") < size / 10,
        "the stored size is the compressed one"
    );

    // A chunk uploaded but never committed, and a file left without a row.
    let pending = bytes("pending", 50_000);
    larder_service::upload_chunk(
        &database,
        &store.writer,
        &alice,
        id,
        ChunkId::for_data(&pending),
        pending.clone(),
    )
    .await
    .expect("the chunk uploads");
    let orphan = bytes("orphan", 40_000);
    store
        .writer
        .store()
        .write(&ChunkId::for_data(&orphan), &orphan)
        .expect("the orphan is written");

    for name in ["/a.bin", "/b.bin"] {
        larder_service::delete_path(&database, &alice, id, &path(name))
            .await
            .expect("deleting works");
    }
    // a.bin's chunk is still used by c.bin; b.bin's is only in history.
    let (current, history) = larder_service::library_space(&database, &alice, id)
        .await
        .expect("the space is measured");
    assert_eq!(history, 200_000, "b.bin's chunk, stored raw");
    assert!(
        current > 300_000 && current < 400_000,
        "shared once, text compressed: {current}"
    );
    larder_service::delete_library(&database, &alice, gone)
        .await
        .expect("the library can be deleted");
    age(&pool, id, 40).await;
    sqlx::query("UPDATE libraries SET deleted_at = deleted_at - interval '40 days' WHERE id = $1")
        .bind(gone.get())
        .execute(&pool)
        .await
        .expect("the library can be aged");

    // Within the grace period, new chunks and files stay.
    let report =
        larder_service::run_maintenance(&database, store.writer.store(), Duration::from_secs(3600))
            .await
            .expect("maintenance runs");
    assert_eq!(report.purged_libraries, 1);
    assert_eq!(
        report.versions, 2,
        "b.bin's and a.bin's (c.bin has its own)"
    );
    assert_eq!((report.chunks, report.orphan_files), (0, 0), "all recent");
    assert_eq!(chunk_state(&pool, &store, &alone).await, [(true, true)]);

    let report = larder_service::run_maintenance(&database, store.writer.store(), Duration::ZERO)
        .await
        .expect("maintenance runs");
    assert_eq!(report.chunks, 3, "b.bin's, g.bin's and the uncommitted one");
    assert_eq!(report.orphan_files, 1);
    assert_eq!(chunk_state(&pool, &store, &alone).await, [(false, false)]);
    assert_eq!(
        chunk_state(&pool, &store, &shared).await,
        [(true, true)],
        "c.bin uses it"
    );
    assert_eq!(chunk_state(&pool, &store, &pending).await, [(false, false)]);
    assert!(
        !store
            .writer
            .store()
            .contains(&ChunkId::for_data(&orphan))
            .expect("answers")
    );
    assert_eq!(
        read_back(&database, &store, &alice, id, "/c.bin").await,
        shared
    );
    assert_eq!(
        read_back(&database, &store, &alice, id, "/text.txt").await,
        text
    );

    // Uploading swept content again stores it again.
    larder_service::upload_stream(
        &database,
        &store.writer,
        &alice,
        id,
        &path("/b2.bin"),
        body(&alone),
    )
    .await
    .expect("the upload works");
    assert_eq!(
        read_back(&database, &store, &alice, id, "/b2.bin").await,
        alone
    );

    // A row whose file went missing (a sweep between the check and the
    // record): uploading the chunk again writes the file back.
    let chunk = ChunkId::for_data(&pending);
    larder_service::upload_chunk(&database, &store.writer, &alice, id, chunk, pending.clone())
        .await
        .expect("the chunk uploads");
    store
        .writer
        .store()
        .remove(&chunk)
        .expect("the file can be removed");
    larder_service::upload_chunk(&database, &store.writer, &alice, id, chunk, pending.clone())
        .await
        .expect("the chunk uploads again");
    assert_eq!(
        store.writer.store().read(&chunk).expect("the file is back"),
        pending
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn a_failed_sweep_leaves_no_row_without_its_file(pool: PgPool) {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;
    let database = Database::from_pool(pool.clone());
    let store = TempStore::new("gc-fail");
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Files")
        .await
        .expect("the library can be created")
        .id;
    // Chunks uploaded but never committed: the sweep deletes them all.
    let mut ids = Vec::new();
    for n in 0..16 {
        let data = bytes(&format!("loose {n}"), 1000);
        let chunk = ChunkId::for_data(&data);
        larder_service::upload_chunk(&database, &store.writer, &alice, id, chunk, data)
            .await
            .expect("the chunk uploads");
        ids.push(chunk);
    }
    // One chunk file can't be removed: its folder is read-only.
    let folder = store
        .writer
        .store()
        .path(&ids[7])
        .parent()
        .expect("chunk files are in folders")
        .to_owned();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555))
        .expect("the folder's mode can be set");
    // This run fails (as root the removal works; the checks hold either way).
    let _ = larder_service::run_maintenance(&database, store.writer.store(), Duration::ZERO).await;
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755))
        .expect("the folder's mode can be set back");
    for chunk in &ids {
        let row: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM chunks WHERE id = $1)")
            .bind(chunk.as_bytes().as_slice())
            .fetch_one(&pool)
            .await
            .expect("the chunk query runs");
        let file = store
            .writer
            .store()
            .contains(chunk)
            .expect("the store answers");
        assert!(file || !row, "a chunk row is left without its file");
    }
    // The next sweep removes what is left, the file without a row included.
    larder_service::run_maintenance(&database, store.writer.store(), Duration::ZERO)
        .await
        .expect("maintenance runs");
    for chunk in &ids {
        assert!(
            !store
                .writer
                .store()
                .contains(chunk)
                .expect("the store answers"),
            "every loose chunk is gone"
        );
    }
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn thumbnails_are_shared_and_swept(pool: PgPool) {
    use larder_service::ThumbnailSize;
    let database = Database::from_pool(pool);
    let store = TempStore::new("thumbnails");
    let thumbnails = larder_service::Thumbnails::open(&store.root).expect("the cache opens");
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Files")
        .await
        .expect("the library can be created")
        .id;
    let image = image::RgbaImage::from_pixel(90, 300, image::Rgba([1, 2, 3, 100]));
    let mut png = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .expect("the PNG encodes");
    larder_service::upload_stream(
        &database,
        &store.writer,
        &alice,
        id,
        &path("/a.png"),
        body(&png),
    )
    .await
    .expect("the upload works");
    larder_service::create_folder(&database, &alice, id, &path("/copies"))
        .await
        .expect("the folder can be made");
    larder_service::copy_path(&database, &alice, id, &path("/a.png"), &path("/copies"))
        .await
        .expect("the copy works");
    let mut tags = Vec::new();
    for name in ["/a.png", "/copies/a.png"] {
        let thumb = larder_service::thumbnail(
            &database,
            store.writer.store(),
            &thumbnails,
            &alice,
            id,
            &path(name),
            ThumbnailSize::Small,
        )
        .await
        .expect("the lookup works")
        .expect("a PNG has a thumbnail");
        assert_eq!(thumb.media_type, "image/png", "transparency is kept");
        tags.push(thumb.etag);
    }
    assert_eq!(tags[0], tags[1], "copies share one thumbnail");
    assert_eq!(thumbnails.hashes().expect("the cache lists").len(), 1);

    // A thumbnail whose content no version has any more.
    let stale = [7_u8; 32];
    let hex = blake3::Hash::from_bytes(stale).to_hex();
    let dir = store.root.join("thumbnails/256").join(&hex[..2]);
    std::fs::create_dir_all(&dir).expect("the folder is made");
    std::fs::write(dir.join(hex.as_str()), b"old").expect("the file is written");
    assert_eq!(thumbnails.hashes().expect("the cache lists").len(), 2);
    let removed = larder_service::sweep_thumbnails(&database, &thumbnails)
        .await
        .expect("the sweep works");
    assert_eq!(removed, 1);
    assert_eq!(
        thumbnails.hashes().expect("the cache lists").len(),
        1,
        "the used one stays"
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn commits_made_together_are_committed_together(pool: PgPool) {
    let database = Database::from_pool(pool);
    let store = TempStore::new("group");
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Files")
        .await
        .expect("made")
        .id;
    larder_service::create_folder(&database, &alice, id, &path("/taken.txt"))
        .await
        .expect("made");
    let changes = |database: &Database| {
        let (database, alice) = (database.clone(), alice.clone());
        async move {
            larder_service::list_changes(&database, &alice, id, None, 1000)
                .await
                .expect("listed")
                .len()
        }
    };
    let before = changes(&database).await;

    // 40 files, two versions of one of them, and one commit that must fail
    // (a folder has its name), all at once.
    let mut paths: Vec<String> = (0..40).map(|index| format!("/f{index:02}.txt")).collect();
    paths.push("/f00.txt".to_owned());
    paths.push("/taken.txt".to_owned());
    let uploads = paths.iter().enumerate().map(|(index, name)| {
        let data = bytes(&format!("file {index}"), 1000);
        let (database, store, alice) = (&database, &store, &alice);
        async move {
            larder_service::upload_stream(
                database,
                &store.writer,
                alice,
                id,
                &path(name),
                body(&data),
            )
            .await
        }
    });
    let results = futures::future::join_all(uploads).await;
    for (name, result) in paths.iter().zip(&results) {
        if name == "/taken.txt" {
            assert!(
                matches!(result, Err(FilesError::IsAFolder)),
                "{name}: {result:?}"
            );
        } else {
            assert!(result.is_ok(), "{name}: {result:?}");
        }
    }
    let listed = larder_service::list_folder(&database, &alice, id, &path("/"))
        .await
        .expect("listed");
    assert_eq!(listed.len(), 41, "40 files and the folder");
    // Fewer changes than files; f00.txt's two versions are in two changes.
    let made = changes(&database).await - before;
    assert!((2..41).contains(&made), "{made} changes for 41 commits");
    let versions = larder_service::file_history(&database, &alice, id, &path("/f00.txt"))
        .await
        .expect("listed");
    assert_eq!(versions.len(), 2, "both versions of f00.txt are kept");
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn saves_go_over_the_version_they_opened_only(pool: PgPool) {
    let database = Database::from_pool(pool);
    let store = TempStore::new("save");
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Docs")
        .await
        .unwrap()
        .id;
    let doc = path("/plan.odt");
    let first =
        larder_service::upload_stream(&database, &store.writer, &alice, id, &doc, body(b"one"))
            .await
            .unwrap();

    // An editor opened the first version and saves over it.
    let saved = larder_service::save_stream(
        &database,
        &store.writer,
        &alice,
        id,
        &doc,
        body(b"two"),
        first.file_version_id,
    )
    .await
    .unwrap();
    assert!(saved.replaced, "the save is a new version of the file");

    // Another editor still holds the first version: its save is refused.
    let stale = larder_service::save_stream(
        &database,
        &store.writer,
        &alice,
        id,
        &doc,
        body(b"three"),
        first.file_version_id,
    )
    .await;
    assert!(matches!(stale, Err(FilesError::Changed)), "got {stale:?}");
    assert_eq!(
        read_back(&database, &store, &alice, id, "/plan.odt").await,
        b"two",
        "the refused save changed nothing"
    );

    // Chunk commits (encrypted libraries) check the same way.
    let data = bytes("four", 1_000);
    let chunk = ChunkId::for_data(&data);
    larder_service::upload_chunk(&database, &store.writer, &alice, id, chunk, data)
        .await
        .unwrap();
    let stale =
        larder_service::save_file(&database, &alice, id, &doc, &[chunk], first.file_version_id)
            .await;
    assert!(matches!(stale, Err(FilesError::Changed)), "got {stale:?}");
    let next =
        larder_service::save_file(&database, &alice, id, &doc, &[chunk], saved.file_version_id)
            .await
            .unwrap();
    assert_ne!(next.file_version_id, saved.file_version_id, "a new version");

    // A file deleted meanwhile, or never there, isn't saved over either.
    let missing = larder_service::save_stream(
        &database,
        &store.writer,
        &alice,
        id,
        &path("/gone.odt"),
        body(b"x"),
        next.file_version_id,
    )
    .await;
    assert!(
        matches!(missing, Err(FilesError::Changed)),
        "got {missing:?}"
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn of_two_saves_over_one_version_one_wins(pool: PgPool) {
    let database = Database::from_pool(pool);
    let store = TempStore::new("race");
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let id = larder_service::create_library(&database, &alice, "Docs")
        .await
        .unwrap()
        .id;
    larder_service::share_library(&database, &alice, id, "bob", Permission::ReadWrite)
        .await
        .unwrap();
    let doc = path("/plan.odt");
    let mut base =
        larder_service::upload_stream(&database, &store.writer, &alice, id, &doc, body(b"0"))
            .await
            .unwrap()
            .file_version_id;
    // Two people (separate commits), then one person twice (commits that
    // may share a batch).
    for (first, second) in [(&alice, &bob), (&alice, &alice)] {
        let (a, b) = futures::join!(
            larder_service::save_stream(
                &database,
                &store.writer,
                first,
                id,
                &doc,
                body(b"a"),
                base
            ),
            larder_service::save_stream(
                &database,
                &store.writer,
                second,
                id,
                &doc,
                body(b"b"),
                base
            ),
        );
        let won: Vec<_> = [&a, &b]
            .into_iter()
            .filter_map(|result| result.as_ref().ok())
            .collect();
        let refused = [&a, &b]
            .into_iter()
            .filter(|result| matches!(result, Err(FilesError::Changed)))
            .count();
        assert_eq!(
            (won.len(), refused),
            (1, 1),
            "one wins, one is refused: {a:?} {b:?}"
        );
        base = won.first().expect("one won").file_version_id;
    }
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn a_folder_in_the_way_of_a_save_is_a_folder_error(pool: PgPool) {
    let database = Database::from_pool(pool);
    let store = TempStore::new("folder");
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Docs")
        .await
        .unwrap()
        .id;
    larder_service::ensure_folder(&database, &alice, id, &path("/plan.odt"))
        .await
        .unwrap();
    let saved = larder_service::save_stream(
        &database,
        &store.writer,
        &alice,
        id,
        &path("/plan.odt"),
        body(b"x"),
        1,
    )
    .await;
    assert!(matches!(saved, Err(FilesError::IsAFolder)), "got {saved:?}");
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn new_documents_are_blank_and_never_replace_a_file(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let store = TempStore::new("document");
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Files")
        .await
        .unwrap()
        .id;
    let name: larder_core::EntryName = "Notes.odt".parse().unwrap();
    let first = larder_service::create_document(
        &database,
        &store.writer,
        &alice,
        id,
        &path("/"),
        &name,
        larder_service::OfficeKind::Text,
    )
    .await
    .expect("a document is made");
    assert_eq!(first.name.as_str(), "Notes.odt");
    let second = larder_service::create_document(
        &database,
        &store.writer,
        &alice,
        id,
        &path("/"),
        &name,
        larder_service::OfficeKind::Text,
    )
    .await
    .expect("a second one is made");
    assert_eq!(second.name.as_str(), "Notes (1).odt", "the first is kept");
    let content = read_back(&database, &store, &alice, id, "/Notes.odt").await;
    let editor = larder_odf::Editor::open(&content, &larder_odf::Limits::default())
        .expect("the new document opens");
    assert_eq!(editor.paragraph_count(), 1);
    assert_eq!(editor.paragraph_text(0), "");

    // A folder of the name is kept too.
    larder_service::create_folder(&database, &alice, id, &path("/Plan.odt"))
        .await
        .expect("the folder is made");
    let plan: larder_core::EntryName = "Plan.odt".parse().unwrap();
    let made = larder_service::create_document(
        &database,
        &store.writer,
        &alice,
        id,
        &path("/"),
        &plan,
        larder_service::OfficeKind::Text,
    )
    .await
    .expect("a document beside the folder is made");
    assert_eq!(made.name.as_str(), "Plan (1).odt");

    // A spreadsheet: one empty sheet, kept beside a file of its name.
    let budget: larder_core::EntryName = "Budget.ods".parse().unwrap();
    for expected in ["Budget.ods", "Budget (1).ods"] {
        let made = larder_service::create_document(
            &database,
            &store.writer,
            &alice,
            id,
            &path("/"),
            &budget,
            larder_service::OfficeKind::Spreadsheet,
        )
        .await
        .expect("a spreadsheet is made");
        assert_eq!(made.name.as_str(), expected);
    }
    let content = read_back(&database, &store, &alice, id, "/Budget.ods").await;
    let spreadsheet = larder_odf::Spreadsheet::open(&content, &larder_odf::Limits::default())
        .expect("the new spreadsheet opens");
    let names: Vec<&str> = spreadsheet.sheets().map(larder_odf::Sheet::name).collect();
    assert_eq!(names, ["Sheet1"]);

    // Not in an encrypted library: the server can't write its content.
    let key = larder_crypto::Key::from_bytes([9; 32]);
    let kek = larder_crypto::Key::from_bytes([1; 32]);
    let record = larder_service::LibraryKeyRecord {
        salt: vec![1; 16],
        kdf_memory_kib: 64 * 1024,
        kdf_iterations: 3,
        kdf_parallelism: 1,
        wrapped_key: larder_crypto::wrap_key(&kek, &key, &[1; 24]),
        key_check: larder_crypto::key_check(&key).to_vec(),
    };
    let secrets = larder_service::create_encrypted_library(&database, &alice, "Secrets", record)
        .await
        .expect("the encrypted library is made")
        .id;
    let refused = larder_service::create_document(
        &database,
        &store.writer,
        &alice,
        secrets,
        &path("/"),
        &name,
        larder_service::OfficeKind::Text,
    )
    .await;
    assert!(matches!(refused, Err(FilesError::Encrypted)), "{refused:?}");
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn excel_workbooks_open_as_spreadsheet_copies(pool: PgPool) {
    let database = Database::from_pool(pool);
    let store = TempStore::new("excel");
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let id = larder_service::create_library(&database, &alice, "Sums")
        .await
        .unwrap()
        .id;
    let workbook = path("/Budget.xlsx");
    let fixture = include_bytes!("../../larder-odf/tests/fixtures/libreoffice-budget.xlsx");
    larder_service::upload_stream(
        &database,
        &store.writer,
        &alice,
        id,
        &workbook,
        body(fixture),
    )
    .await
    .unwrap();
    let import = |user| {
        larder_service::import_excel_file(
            &database,
            std::sync::Arc::clone(store.writer.store()),
            &store.writer,
            user,
            id,
            &workbook,
        )
    };
    for expected in ["Budget.ods", "Budget (1).ods"] {
        let made = import(&alice)
            .await
            .expect("it is imported")
            .expect("a copy is made");
        assert_eq!(made.name.as_str(), expected, "the first copy is kept");
    }
    let content = read_back(&database, &store, &alice, id, "/Budget.ods").await;
    let spreadsheet = larder_odf::Spreadsheet::open(&content, &larder_odf::Limits::default())
        .expect("the copy opens");
    let names: Vec<&str> = spreadsheet.sheets().map(larder_odf::Sheet::name).collect();
    assert_eq!(names, ["Budget", "Notes"]);
    let total = spreadsheet.sheets().next().expect("a sheet").cell(3, 2);
    assert_eq!(total.formula.as_deref(), Some("of:=[.B2]+[.B3]"));
    // The workbook is as it was.
    assert_eq!(
        read_back(&database, &store, &alice, id, "/Budget.xlsx").await,
        fixture
    );

    // Not a workbook by its name, nor one by its content.
    let notes = path("/notes.txt");
    larder_service::upload_stream(&database, &store.writer, &alice, id, &notes, body(b"words"))
        .await
        .unwrap();
    let not_excel = larder_service::import_excel_file(
        &database,
        std::sync::Arc::clone(store.writer.store()),
        &store.writer,
        &alice,
        id,
        &notes,
    )
    .await
    .expect("asked");
    assert!(not_excel.is_none());
    let fake = path("/fake.xlsx");
    larder_service::upload_stream(
        &database,
        &store.writer,
        &alice,
        id,
        &fake,
        body(b"not a zip"),
    )
    .await
    .unwrap();
    let unreadable = larder_service::import_excel_file(
        &database,
        std::sync::Arc::clone(store.writer.store()),
        &store.writer,
        &alice,
        id,
        &fake,
    )
    .await
    .expect("asked");
    assert!(unreadable.is_none());
    // Someone who may not write here makes no copy.
    assert!(import(&bob).await.is_err(), "bob has no access");
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn pictures_in_documents_are_served_by_version(pool: PgPool) {
    let database = Database::from_pool(pool);
    let store = TempStore::new("picture");
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let id = larder_service::create_library(&database, &alice, "Docs")
        .await
        .unwrap()
        .id;
    let doc = path("/picture.odt");
    let fixture = include_bytes!("../../larder-odf/tests/fixtures/libreoffice-picture.odt");
    let first =
        larder_service::upload_stream(&database, &store.writer, &alice, id, &doc, body(fixture))
            .await
            .unwrap();
    let part = "Pictures/100000000000002800000014E8C38C47.png";
    let chunks = || std::sync::Arc::clone(store.writer.store());
    let picture = |user, part| {
        larder_service::document_picture(
            &database,
            chunks(),
            user,
            id,
            &doc,
            first.file_version_id,
            part,
        )
    };
    let shown = picture(&alice, part)
        .await
        .expect("the document reads")
        .expect("the picture is found");
    assert_eq!(shown.media_type, "image/png");
    assert!(shown.bytes.starts_with(b"\x89PNG"));
    for other in ["Pictures/none.png", "content.xml", "../picture.png"] {
        assert_eq!(picture(&alice, other).await.unwrap(), None, "{other}");
    }
    assert!(
        picture(&bob, part).await.is_err(),
        "only those who may read the document see its pictures"
    );

    // A part named as a picture but holding something else isn't sent.
    let mut package = larder_odf::Package::read(fixture, &larder_odf::Limits::default()).unwrap();
    package.set(
        "Pictures/fake.png",
        b"<html><script>alert(1)</script>".to_vec(),
    );
    let fake_doc = path("/fake.odt");
    let fake = larder_service::upload_stream(
        &database,
        &store.writer,
        &alice,
        id,
        &fake_doc,
        body(&package.write().unwrap()),
    )
    .await
    .unwrap();
    let refused = larder_service::document_picture(
        &database,
        chunks(),
        &alice,
        id,
        &fake_doc,
        fake.file_version_id,
        "Pictures/fake.png",
    )
    .await
    .unwrap();
    assert_eq!(refused, None, "the bytes decide, not the name");

    // The page links the pictures of the version it shows.
    let preview =
        larder_service::document_preview(&database, chunks(), &alice, id, &doc, |version| {
            larder_odf::PictureLinks {
                base: Some(format!("/v{version}/")),
                local: std::collections::HashMap::new(),
            }
        })
        .await
        .unwrap()
        .expect("the document shows");
    assert_eq!(preview.version, first.file_version_id);
    assert!(
        preview
            .html
            .contains(&format!("src=\"/v{}/{part}\"", first.file_version_id)),
        "{}",
        preview.html
    );

    // An old version's pictures still load after a save over it.
    larder_service::save_stream(
        &database,
        &store.writer,
        &alice,
        id,
        &doc,
        body(b"not a document now"),
        first.file_version_id,
    )
    .await
    .unwrap();
    assert!(picture(&alice, part).await.unwrap().is_some());
}
