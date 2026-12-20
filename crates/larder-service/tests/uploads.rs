//! Uploading file contents against a real database and a temporary chunk
//! store. Run with `--features db-tests` and `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use std::path::PathBuf;

use larder_core::EntryPath;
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
    let found = larder_service::file_download(database, user, id, &path(file), version).await?;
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
