//! Content search against a real database and a temporary chunk store.
//! Run with `--features db-tests` and `DATABASE_URL` (AGENTS.md).
#![cfg(feature = "db-tests")]

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use futures::future::BoxFuture;
use larder_core::EntryPath;
use larder_core::LibraryId;
use larder_core::Permission;
use larder_core::Role;
use larder_db::Database;
use larder_db::MATCH_END;
use larder_db::MATCH_START;
use larder_db::UserRecord;
use larder_service::ChunkWriter;
use larder_service::FolderRecipient;
use larder_service::PdfFailure;
use larder_service::ReadPdf;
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
        let root = std::env::temp_dir().join(format!(
            "larder-content-search-{}-{tag}",
            std::process::id()
        ));
        let store = ChunkStore::open(&root, StoreOptions::default()).expect("the temp store opens");
        Self {
            root,
            writer: ChunkWriter::start(store),
        }
    }
}

impl Drop for TempStore {
    fn drop(&mut self) {
        // A folder left behind only takes room in the temp folder.
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Reads PDFs in this process: the server runs a child (tested in
/// larder-server), which these tests have no executable for.
struct InProcessPdf;

impl ReadPdf for InProcessPdf {
    fn read(&self, bytes: Vec<u8>) -> BoxFuture<'_, Result<String, PdfFailure>> {
        Box::pin(async move {
            larder_pdf::pdf_text(bytes, &larder_pdf::PdfLimits::default())
                .map_err(|error| PdfFailure::File(error.to_string()))
        })
    }
}

/// A PDF reader that can't run.
struct BrokenPdf;

impl ReadPdf for BrokenPdf {
    fn read(&self, _: Vec<u8>) -> BoxFuture<'_, Result<String, PdfFailure>> {
        Box::pin(async { Err(PdfFailure::Unavailable("no processes left".to_owned())) })
    }
}

/// The PDF reader the indexer is given.
fn pdf() -> Option<&'static dyn ReadPdf> {
    Some(&InProcessPdf)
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

/// Writes `text` to the file at `at`.
async fn write(
    database: &Database,
    store: &TempStore,
    who: &UserRecord,
    id: LibraryId,
    at: &str,
    text: &[u8],
) {
    let body = futures::stream::iter([Ok::<_, String>(text.to_vec())]);
    larder_service::upload_stream(database, &store.writer, who, id, &path(at), body)
        .await
        .expect("the upload works");
}

/// Indexes everything queued.
async fn index_all(database: &Database, store: &TempStore) {
    loop {
        let report = larder_service::index_queued(database, store.writer.store(), pdf())
            .await
            .expect("indexing works");
        if report.taken == 0 {
            break;
        }
    }
}

/// (scope name, path, through a folder share) of each hit, newest first.
async fn found(database: &Database, who: &UserRecord, term: &str) -> Vec<(String, String, bool)> {
    larder_service::search_contents(database, who, term)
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

/// Rows of indexed text.
async fn texts(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM content_text")
        .fetch_one(pool)
        .await
        .expect("counting works")
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn contents_are_found_where_their_users_can_open_them(pool: PgPool) {
    let database = Database::from_pool(pool);
    let store = TempStore::new("scopes");
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("the library can be created")
        .id;
    larder_service::create_folder(&database, &alice, id, &path("/Reports"))
        .await
        .expect("the folder can be created");
    write(
        &database,
        &store,
        &alice,
        id,
        "/notes.txt",
        b"The quarterly budget, on paper.",
    )
    .await;
    write(
        &database,
        &store,
        &alice,
        id,
        "/page.html",
        b"<p>A budget meeting</p><script>hiddenword()</script>",
    )
    .await;
    // Not a text format: not indexed, whatever it holds.
    write(&database, &store, &alice, id, "/photo.jpg", b"budget").await;
    write(
        &database,
        &store,
        &alice,
        id,
        "/Reports/plan.md",
        b"# Plan\n\nBudget plan for next year.",
    )
    .await;
    index_all(&database, &store).await;

    // The newest first; tags and scripts aren't text.
    assert_eq!(
        found(&database, &alice, "budget").await,
        hits(&[
            ("Work", "/Reports/plan.md", false),
            ("Work", "/page.html", false),
            ("Work", "/notes.txt", false),
        ])
    );
    assert!(found(&database, &alice, "hiddenword").await.is_empty());
    write(
        &database,
        &store,
        &alice,
        id,
        "/july.html",
        b"<p>No <b>zeppelin</b> this time.</p>",
    )
    .await;
    index_all(&database, &store).await;
    assert_eq!(
        found(&database, &alice, "zeppelin").await,
        hits(&[("Work", "/july.html", false)])
    );
    // Web search syntax: phrases, `-word`, `or`.
    assert_eq!(
        found(&database, &alice, "\"quarterly budget\"").await,
        hits(&[("Work", "/notes.txt", false)])
    );
    assert_eq!(
        found(&database, &alice, "budget -paper -meeting").await,
        hits(&[("Work", "/Reports/plan.md", false)])
    );
    assert_eq!(found(&database, &alice, "meeting or year").await.len(), 2);
    // Too short, or no words at all: nothing.
    assert!(found(&database, &alice, "b").await.is_empty());
    assert!(found(&database, &alice, "!! ::").await.is_empty());

    // The snippet marks the words.
    let snippet = larder_service::search_contents(&database, &alice, "quarterly")
        .await
        .expect("searching works")
        .remove(0)
        .snippet;
    assert!(
        snippet.contains(&format!("{MATCH_START}quarterly{MATCH_END}")),
        "{snippet:?}"
    );

    // Bob finds nothing, then what a folder share shows him.
    assert!(found(&database, &bob, "budget").await.is_empty());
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
        found(&database, &bob, "budget").await,
        hits(&[("Reports", "/plan.md", true)])
    );
    // Shared whole too, the library is the way in.
    larder_service::share_library(&database, &alice, id, "bob", Permission::Read)
        .await
        .expect("sharing works");
    assert_eq!(found(&database, &bob, "budget").await.len(), 3);
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn copies_are_indexed_once_and_removed_with_the_last(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let store = TempStore::new("copies");
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("the library can be created")
        .id;
    write(&database, &store, &alice, id, "/a.txt", b"shared words").await;
    larder_service::copy_path(&database, &alice, id, &path("/a.txt"), &path("/"))
        .await
        .expect("copying works");
    write(&database, &store, &alice, id, "/b.txt", b"shared words").await;
    index_all(&database, &store).await;
    assert_eq!(texts(&pool).await, 1, "one text for one content");
    assert_eq!(found(&database, &alice, "shared").await.len(), 3);

    // A new version: the old words go, the new come.
    write(&database, &store, &alice, id, "/b.txt", b"other words").await;
    index_all(&database, &store).await;
    assert_eq!(found(&database, &alice, "shared").await.len(), 2);
    assert_eq!(found(&database, &alice, "other").await.len(), 1);

    // Deleted files aren't found at once; their text goes with the
    // hourly maintenance once no live file has it.
    for file in ["/a.txt", "/a (1).txt"] {
        larder_service::delete_path(&database, &alice, id, &path(file))
            .await
            .expect("deleting works");
    }
    assert!(found(&database, &alice, "shared").await.is_empty());
    let report = larder_service::run_maintenance(&database, store.writer.store(), Duration::ZERO)
        .await
        .expect("maintenance works");
    assert_eq!(report.content_texts, 1, "{report:?}");
    assert_eq!(texts(&pool).await, 1, "the live file's text stays");
    assert_eq!(found(&database, &alice, "other").await.len(), 1);
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn texts_with_too_many_words_are_shortened(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let store = TempStore::new("long");
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("the library can be created")
        .id;
    // 1 MiB of distinct words: more than one index entry holds.
    let mut text = String::from("firstword ");
    let mut index = 0_u64;
    while text.len() < larder_service::MAX_INDEXED_TEXT {
        text.push_str(&format!("{} ", blake3::hash(&index.to_le_bytes()).to_hex()));
        index += 1;
    }
    write(&database, &store, &alice, id, "/long.txt", text.as_bytes()).await;
    write(
        &database,
        &store,
        &alice,
        id,
        "/short.txt",
        b"firstword too",
    )
    .await;
    let report = larder_service::index_queued(&database, store.writer.store(), pdf())
        .await
        .expect("indexing works");
    assert_eq!((report.indexed, report.failed), (2, 0), "{report:?}");
    // Its first half is indexed; the other file in the batch too.
    assert_eq!(found(&database, &alice, "firstword").await.len(), 2);
    let kept: i64 = sqlx::query_scalar("SELECT max(length(body))::bigint FROM content_text")
        .fetch_one(&pool)
        .await
        .expect("the length is read");
    assert!(kept < 600_000, "{kept}");
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn the_queue_takes_what_changes_once(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let store = TempStore::new("queue");
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("the library can be created")
        .id;
    write(&database, &store, &alice, id, "/a.txt", b"words").await;
    // Not a text format. (Bytes equal to a text file's would be found:
    // their text is the same.)
    write(&database, &store, &alice, id, "/b.bin", b"words too").await;
    index_all(&database, &store).await;
    let queued = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM search_queue")
            .fetch_one(&pool)
            .await
            .expect("counting works")
    };
    assert_eq!(queued().await, 0, "all taken");
    // A rename queues the version again; it is known, so not read again.
    larder_service::rename_path(
        &database,
        &alice,
        id,
        &path("/a.txt"),
        &"c.txt".parse().expect("a valid name"),
    )
    .await
    .expect("renaming works");
    assert_eq!(queued().await, 1);
    let report = larder_service::index_queued(&database, store.writer.store(), pdf())
        .await
        .expect("indexing works");
    assert_eq!((report.taken, report.indexed), (1, 0), "{report:?}");
    assert_eq!(
        found(&database, &alice, "words").await,
        hits(&[("Work", "/c.txt", false)])
    );
}

/// The median of `runs` timings of `query` for `who`, in milliseconds,
/// and how many files it found.
async fn timed(database: &Database, who: &UserRecord, query: &str, runs: usize) -> (f64, usize) {
    let mut times = Vec::with_capacity(runs);
    let mut count = 0;
    for _ in 0..runs {
        let started = std::time::Instant::now();
        count = larder_service::search_contents(database, who, query)
            .await
            .expect("searching works")
            .len();
        times.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(f64::total_cmp);
    (times[runs / 2], count)
}

/// Benchmark (D-091): indexing real files through the indexer, then
/// queries over 100,000 indexed files. Ignored: it takes minutes. Run
/// with `--release -- --ignored --nocapture`.
#[sqlx::test(migrator = "larder_db::MIGRATOR")]
#[ignore = "a benchmark"]
async fn bench_content_search(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let store = TempStore::new("bench");
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("the library can be created")
        .id;

    // Indexing: 1,000 files of 4 KiB of words, through the queue.
    for index in 0..1_000 {
        let text: String = (0..700)
            .map(|word| format!("word{} ", (index * 7 + word * 13) % 5_000))
            .collect();
        write(
            &database,
            &store,
            &alice,
            id,
            &format!("/note {index}.txt"),
            text.as_bytes(),
        )
        .await;
    }
    let started = std::time::Instant::now();
    index_all(&database, &store).await;
    let elapsed = started.elapsed();
    println!(
        "indexing 1,000 files of 4 KiB: {:.2} s, {:.0} files/s",
        elapsed.as_secs_f64(),
        1_000.0 / elapsed.as_secs_f64()
    );

    // 100,000 indexed files in all: rows made directly, each of 200
    // words, rare words rarer (word n about 1 / n² as often).
    let started = std::time::Instant::now();
    sqlx::query(
        "WITH lib AS (
             SELECT l.id, l.root_node_id,
                    (SELECT max(c.seq) FROM library_changes c WHERE c.library_id = l.id) AS seq
             FROM libraries l WHERE l.id = $1
         ), made AS (
             SELECT g, sha256(convert_to('bench' || g, 'UTF8')) AS hash,
                    (SELECT string_agg('word' || floor(5000 * power(random(), 3))::int, ' ')
                     FROM generate_series(1, 200) WHERE g > 0) AS body
             FROM generate_series(1, 99000) g
         ), texts AS (
             INSERT INTO content_text (content_hash, body, language, document)
             SELECT hash, body, 'simple', to_tsvector('simple', body) FROM made
         ), versions AS (
             INSERT INTO file_versions (library_id, size, content_hash)
             SELECT lib.id, length(body), hash FROM made, lib
             RETURNING id, content_hash
         )
         INSERT INTO entries (library_id, node_id, parent_node_id, name, is_folder, file_version_id, valid_from)
         SELECT lib.id, nextval('node_ids'), lib.root_node_id,
                'bench ' || v.id || '.txt', false, v.id, lib.seq
         FROM versions v, lib",
    )
    .bind(id.get())
    .execute(&pool)
    .await
    .expect("the rows are made");
    sqlx::query("TRUNCATE search_queue")
        .execute(&pool)
        .await
        .expect("the queue empties");
    sqlx::query("ANALYZE")
        .execute(&pool)
        .await
        .expect("statistics are gathered");
    println!(
        "made 99,000 more indexed files in {:.1} s",
        started.elapsed().as_secs_f64()
    );

    let bob = user(&database, "bob").await;
    for (what, query) in [
        ("a rare word", "word4990"),
        ("a common word", "word1"),
        ("two words", "word2 word3000"),
        ("a phrase", "\"word0 word0\""),
        ("a word nowhere", "nothing"),
    ] {
        let (median, found) = timed(&database, &alice, query, 21).await;
        println!("{what} ({query}): {median:.1} ms median, {found} files");
    }
    let (median, found) = timed(&database, &bob, "word1", 21).await;
    println!("a common word, for someone who can open none: {median:.1} ms median, {found} files");

    // Someone with a library of their own, 200 files indexed first (the
    // oldest), among the 100,000.
    let carol = user(&database, "carol").await;
    let own = larder_service::create_library(&database, &carol, "Own")
        .await
        .expect("the library can be created")
        .id;
    sqlx::query(
        "WITH lib AS (
             SELECT l.id, l.root_node_id,
                    (SELECT max(c.seq) FROM library_changes c WHERE c.library_id = l.id) AS seq
             FROM libraries l WHERE l.id = $1
         ), oldest AS (
             SELECT content_hash, body FROM content_text ORDER BY indexed_at LIMIT 200
         ), versions AS (
             INSERT INTO file_versions (library_id, size, content_hash)
             SELECT lib.id, length(body), content_hash FROM oldest, lib
             RETURNING id
         )
         INSERT INTO entries (library_id, node_id, parent_node_id, name, is_folder, file_version_id, valid_from)
         SELECT lib.id, nextval('node_ids'), lib.root_node_id,
                'own ' || v.id || '.txt', false, v.id, lib.seq
         FROM versions v, lib",
    )
    .bind(own.get())
    .execute(&pool)
    .await
    .expect("the rows are made");
    sqlx::query("ANALYZE")
        .execute(&pool)
        .await
        .expect("statistics are gathered");
    for (what, query) in [("a common word", "word1"), ("a rare word", "word4990")] {
        let (median, found) = timed(&database, &carol, query, 21).await;
        println!("{what}, for someone with 200 old files: {median:.1} ms median, {found} files");
    }

    // Snippets of large texts: 50 files of 1 MiB, the word 15,000
    // characters in, so each snippet reads most of what it may.
    let dave = user(&database, "dave").await;
    let big = larder_service::create_library(&database, &dave, "Big")
        .await
        .expect("the library can be created")
        .id;
    for index in 0..50 {
        let mut body = "filler ".repeat(15_000 / 7);
        body.push_str("needle ");
        body.push_str(&format!("{index} "));
        while body.len() < (1 << 20) - 16 {
            body.push_str("padding ");
        }
        write(
            &database,
            &store,
            &dave,
            big,
            &format!("/big {index}.txt"),
            body.as_bytes(),
        )
        .await;
    }
    index_all(&database, &store).await;
    let (median, found) = timed(&database, &dave, "needle", 11).await;
    println!("snippets of 50 texts of 1 MiB: {median:.1} ms median, {found} files");

    // A copy of a folder of 20,000 indexed files: what the queue's
    // trigger adds (D-015).
    larder_service::create_folder(&database, &alice, id, &path("/Many"))
        .await
        .expect("the folder can be created");
    sqlx::query(
        "WITH lib AS (
             SELECT l.id, (SELECT max(c.seq) FROM library_changes c WHERE c.library_id = l.id) AS seq,
                    (SELECT e.node_id FROM entries e WHERE e.library_id = l.id AND e.name = 'Many'
                     AND e.is_folder) AS folder
             FROM libraries l WHERE l.id = $1
         ), versions AS (
             SELECT v.id, row_number() OVER (ORDER BY v.id) AS n FROM file_versions v
             WHERE v.library_id = $1 ORDER BY v.id LIMIT 20000
         )
         INSERT INTO entries (library_id, node_id, parent_node_id, name, is_folder, file_version_id, valid_from)
         SELECT lib.id, nextval('node_ids'), lib.folder, 'many ' || v.n || '.txt', false, v.id, lib.seq
         FROM versions v, lib",
    )
    .bind(id.get())
    .execute(&pool)
    .await
    .expect("the rows are made");
    sqlx::query("TRUNCATE search_queue")
        .execute(&pool)
        .await
        .expect("the queue empties");
    let started = std::time::Instant::now();
    larder_service::copy_path(&database, &alice, id, &path("/Many"), &path("/"))
        .await
        .expect("copying works");
    println!(
        "copying a folder of 20,000 files: {:.0} ms, {} queued",
        started.elapsed().as_secs_f64() * 1000.0,
        queued(&pool).await
    );
    // The same copy without the queue's triggers, to compare.
    sqlx::query("ALTER TABLE entries DISABLE TRIGGER entries_search_insert")
        .execute(&pool)
        .await
        .expect("the trigger is off");
    let started = std::time::Instant::now();
    larder_service::copy_path(&database, &alice, id, &path("/Many"), &path("/"))
        .await
        .expect("copying works");
    println!(
        "the same copy without queueing: {:.0} ms",
        started.elapsed().as_secs_f64() * 1000.0
    );
}

/// Rows in the search queue.
async fn queued(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM search_queue")
        .fetch_one(pool)
        .await
        .expect("counting works")
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn changes_while_a_batch_runs_are_kept(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let store = TempStore::new("race");
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("the library can be created")
        .id;
    write(&database, &store, &alice, id, "/a.bin", b"renamed words").await;
    // A batch reads the version as `a.bin`; it is renamed to a text name
    // before the batch ends.
    let read = database.search_queue(32).await.expect("the queue reads");
    larder_service::rename_path(
        &database,
        &alice,
        id,
        &path("/a.bin"),
        &"a.txt".parse().expect("a valid name"),
    )
    .await
    .expect("renaming works");
    let tickets: Vec<_> = read.iter().map(|version| version.ticket).collect();
    database
        .index_contents(Vec::new(), &tickets, &[])
        .await
        .expect("the batch ends");
    assert_eq!(queued(&pool).await, 1, "queued again, so kept");
    index_all(&database, &store).await;
    assert_eq!(
        found(&database, &alice, "renamed").await,
        hits(&[("Work", "/a.txt", false)])
    );

    // Maintenance deletes a text after a batch read it as indexed: the
    // version stays queued, and is indexed again.
    larder_service::rename_path(
        &database,
        &alice,
        id,
        &path("/a.txt"),
        &"b.txt".parse().expect("a valid name"),
    )
    .await
    .expect("renaming works");
    let read = database.search_queue(32).await.expect("the queue reads");
    assert!(read[0].indexed, "{read:?}");
    sqlx::query("DELETE FROM content_text")
        .execute(&pool)
        .await
        .expect("the text goes");
    let mut ticket = read[0].ticket;
    ticket.known = Some(read[0].content_hash);
    database
        .index_contents(Vec::new(), &[ticket], &[])
        .await
        .expect("the batch ends");
    assert_eq!(queued(&pool).await, 1, "its text is gone, so kept");
    index_all(&database, &store).await;
    assert_eq!(
        found(&database, &alice, "renamed").await,
        hits(&[("Work", "/b.txt", false)])
    );
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn any_text_name_of_a_content_is_enough(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let store = TempStore::new("names");
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("the library can be created")
        .id;
    // A copy renamed to a text name: one version, two names.
    write(&database, &store, &alice, id, "/notes.bak", b"backup words").await;
    larder_service::copy_path(&database, &alice, id, &path("/notes.bak"), &path("/"))
        .await
        .expect("copying works");
    larder_service::rename_path(
        &database,
        &alice,
        id,
        &path("/notes (1).bak"),
        &"notes.txt".parse().expect("a valid name"),
    )
    .await
    .expect("renaming works");
    // The same bytes, a text file written first and another type after,
    // so the other comes first in the batch.
    write(&database, &store, &alice, id, "/x.txt", b"twin words").await;
    write(&database, &store, &alice, id, "/x.bin", b"twin words").await;
    index_all(&database, &store).await;
    assert_eq!(found(&database, &alice, "backup").await.len(), 2);
    assert_eq!(found(&database, &alice, "twin").await.len(), 2);
    assert_eq!(queued(&pool).await, 0);
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn groups_everyone_and_deleted_libraries(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let store = TempStore::new("groups");
    let alice = user(&database, "alice").await;
    let bob = user(&database, "bob").await;
    let carol = user(&database, "carol").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("the library can be created")
        .id;
    larder_service::create_folder(&database, &alice, id, &path("/Team"))
        .await
        .expect("the folder can be created");
    write(
        &database,
        &store,
        &alice,
        id,
        "/Team/plan.txt",
        b"team words",
    )
    .await;
    write(
        &database,
        &store,
        &alice,
        id,
        "/private.txt",
        b"team words, private",
    )
    .await;
    index_all(&database, &store).await;

    // A folder shared with a group: its members find what is inside.
    let group = larder_service::create_group(&database, &alice, "Crew")
        .await
        .expect("the group can be made");
    larder_service::add_group_member(&database, &alice, group.id, "bob")
        .await
        .expect("bob joins");
    larder_service::share_folder(
        &database,
        &alice,
        id,
        &path("/Team"),
        FolderRecipient::Group(group.id),
        Permission::Read,
    )
    .await
    .expect("sharing works");
    assert_eq!(
        found(&database, &bob, "team").await,
        hits(&[("Team", "/plan.txt", true)])
    );
    assert!(found(&database, &carol, "team").await.is_empty());
    // Only `-word`s: nothing to look up, nothing found.
    assert!(found(&database, &alice, "-team").await.is_empty());
    assert!(
        found(&database, &alice, &"team ".repeat(300))
            .await
            .is_empty()
    );

    // Shared with everyone: carol finds both.
    larder_service::share_with_all(&database, &alice, id, Some(Permission::Read))
        .await
        .expect("sharing works");
    assert_eq!(found(&database, &carol, "team").await.len(), 2);

    // A deleted library is searched by no one, and its texts go.
    larder_service::delete_library(&database, &alice, id)
        .await
        .expect("deleting works");
    assert!(found(&database, &alice, "team").await.is_empty());
    assert!(found(&database, &carol, "team").await.is_empty());
    assert_eq!(texts(&pool).await, 2);
    let report = larder_service::run_maintenance(&database, store.writer.store(), Duration::ZERO)
        .await
        .expect("maintenance works");
    assert_eq!(report.content_texts, 2, "{report:?}");
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn encrypted_libraries_are_never_queued(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let alice = user(&database, "alice").await;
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
    let library = larder_service::create_encrypted_library(&database, &alice, "Vault", record)
        .await
        .expect("created");
    // A sealed file, as the browser commits one.
    sqlx::query(
        "WITH v AS (
             INSERT INTO file_versions (library_id, size, content_hash)
             VALUES ($1, 5, sha256('sealed'::bytea)) RETURNING id
         )
         INSERT INTO entries (library_id, node_id, parent_node_id, name, is_folder, file_version_id, valid_from)
         SELECT l.id, 1000, l.root_node_id, 'sealed.txt', false, v.id,
                (SELECT max(seq) FROM library_changes c WHERE c.library_id = l.id)
         FROM libraries l, v WHERE l.id = $1",
    )
    .bind(library.id.get())
    .execute(&pool)
    .await
    .expect("the file is made");
    assert_eq!(queued(&pool).await, 0, "nothing of it is queued");
}

/// A document the editors' tests use, from larder-odf.
fn office_fixture(file: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/../larder-odf/tests/fixtures/{file}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("the fixture is there")
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn office_files_are_found_by_their_words(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let store = TempStore::new("office");
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("the library can be created")
        .id;
    for (name, fixture) in [
        ("/plan.odt", "libreoffice-text.odt"),
        ("/plan.docx", "libreoffice-text.docx"),
        ("/budget.ods", "libreoffice-budget.ods"),
        ("/budget.xlsx", "libreoffice-budget.xlsx"),
        ("/deck.odp", "libreoffice-deck.odp"),
        ("/deck.pptx", "libreoffice-deck.pptx"),
    ] {
        write(
            &database,
            &store,
            &alice,
            id,
            name,
            &office_fixture(fixture),
        )
        .await;
    }
    // A copy named as text: the bytes are still read as a Word file.
    larder_service::copy_path(&database, &alice, id, &path("/plan.docx"), &path("/"))
        .await
        .expect("copying works");
    larder_service::rename_path(
        &database,
        &alice,
        id,
        &path("/plan (1).docx"),
        &"plan.txt".parse().expect("a valid name"),
    )
    .await
    .expect("renaming works");
    // Not what its name says: logged, taken off the queue, not found.
    write(
        &database,
        &store,
        &alice,
        id,
        "/broken.docx",
        b"quarterly, but no zip",
    )
    .await;
    let mut failed = 0;
    loop {
        let report = larder_service::index_queued(&database, store.writer.store(), pdf())
            .await
            .expect("indexing works");
        failed += report.failed;
        if report.taken == 0 {
            break;
        }
    }
    assert_eq!(failed, 1, "the broken file");
    assert_eq!(queued(&pool).await, 0);

    let mut names: Vec<String> = found(&database, &alice, "quarterly")
        .await
        .into_iter()
        .map(|(_, path, _)| path)
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "/deck.odp",
            "/deck.pptx",
            "/plan.docx",
            "/plan.odt",
            "/plan.txt"
        ]
    );
    let mut names: Vec<String> = found(&database, &alice, "\"line two\"")
        .await
        .into_iter()
        .map(|(_, path, _)| path)
        .collect();
    names.sort();
    assert_eq!(names, ["/budget.ods", "/budget.xlsx"]);
    // Snippets from the words, not the zip.
    let hits = larder_service::search_contents(&database, &alice, "editor")
        .await
        .expect("searching works");
    assert_eq!(hits.len(), 2, "{hits:?}");
    for hit in hits {
        let words: String = larder_service::snippet_parts(&hit.snippet)
            .into_iter()
            .map(|part| part.text)
            .collect();
        assert!(words.contains("Ship the editor"), "{words:?}");
    }
}

/// A one-page PDF file showing `text` in Helvetica.
fn pdf_file(text: &str) -> Vec<u8> {
    let content = format!("BT /F1 12 Tf 72 700 Td ({text}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 \
         /BaseFont /Helvetica >> >> >> >>"
            .to_owned(),
        format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ),
    ];
    let mut file = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (at, object) in objects.iter().enumerate() {
        offsets.push(file.len());
        writeln!(file, "{} 0 obj\n{object}\nendobj", at + 1).expect("writes to memory work");
    }
    let xref = file.len();
    writeln!(file, "xref\n0 5\n0000000000 65535 f ").expect("writes to memory work");
    for offset in offsets {
        writeln!(file, "{offset:010} 00000 n ").expect("writes to memory work");
    }
    writeln!(
        file,
        "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
    )
    .expect("writes to memory work");
    file
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn pdfs_are_found_by_their_words(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let store = TempStore::new("pdf");
    let root = admin(&database, "root").await;
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("the library can be created")
        .id;
    write(
        &database,
        &store,
        &alice,
        id,
        "/report.pdf",
        &pdf_file("Orchard harvest figures"),
    )
    .await;
    // Not what its name says: logged as failed, not found.
    write(
        &database,
        &store,
        &alice,
        id,
        "/scan.pdf",
        b"orchard, no PDF",
    )
    .await;
    let mut failed = 0;
    loop {
        let report = larder_service::index_queued(&database, store.writer.store(), pdf())
            .await
            .expect("indexing works");
        failed += report.failed;
        if report.taken == 0 {
            break;
        }
    }
    assert_eq!(failed, 1, "the broken file");
    assert_eq!(
        found(&database, &alice, "harvest").await,
        hits(&[("Work", "/report.pdf", false)])
    );
    let failures = larder_service::admin_search(&database, &root)
        .await
        .expect("administrators see it")
        .failures;
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(
        failures[0].reason.contains("not a PDF"),
        "{:?}",
        failures[0].reason
    );

    // A reader that can't run leaves the file queued, not failed.
    write(
        &database,
        &store,
        &alice,
        id,
        "/later.pdf",
        &pdf_file("Plum blossoms"),
    )
    .await;
    let broken: &dyn ReadPdf = &BrokenPdf;
    let report = larder_service::index_queued(&database, store.writer.store(), Some(broken))
        .await
        .expect("indexing works");
    assert_eq!(
        (report.taken, report.deferred, report.failed),
        (1, 1, 0),
        "{report:?}"
    );
    assert_eq!(queued(&pool).await, 1);

    // Without a reader PDFs aren't text: taken off, neither read nor
    // failed.
    let report = larder_service::index_queued(&database, store.writer.store(), None)
        .await
        .expect("indexing works");
    assert_eq!(
        (report.taken, report.indexed, report.failed),
        (1, 0, 0),
        "{report:?}"
    );
    assert!(found(&database, &alice, "plum").await.is_empty());
    assert_eq!(queued(&pool).await, 0);
}

/// An administrator.
async fn admin(database: &Database, name: &str) -> UserRecord {
    let username = name.parse().expect("test usernames are valid");
    larder_service::create_user(database, &username, "", "long enough", Role::Admin)
        .await
        .expect("creating a test user works");
    larder_service::log_in(database, name, "long enough")
        .await
        .expect("the test user can log in")
        .into_session()
        .expect("no second step")
        .1
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn administrators_switch_rebuild_and_change_the_language(pool: PgPool) {
    use larder_service::AdminError;
    let database = Database::from_pool(pool.clone());
    let store = TempStore::new("admin");
    let root = admin(&database, "root").await;
    let alice = user(&database, "alice").await;
    let id = larder_service::create_library(&database, &alice, "Work")
        .await
        .expect("the library can be created")
        .id;
    write(
        &database,
        &store,
        &alice,
        id,
        "/plans.txt",
        b"Our plans for the gardens",
    )
    .await;
    write(&database, &store, &alice, id, "/broken.docx", b"no zip").await;
    index_all(&database, &store).await;

    // Members can't see or change it.
    assert!(matches!(
        larder_service::admin_search(&database, &alice).await,
        Err(AdminError::NotAdmin)
    ));
    assert!(matches!(
        larder_service::admin_rebuild_search(&database, &alice).await,
        Err(AdminError::NotAdmin)
    ));
    assert!(matches!(
        larder_service::admin_set_search(
            &database,
            &alice,
            larder_service::SearchSwitch::Off,
            "simple"
        )
        .await,
        Err(AdminError::NotAdmin)
    ));

    let search = larder_service::admin_search(&database, &root)
        .await
        .expect("administrators see it");
    assert!(search.settings.enabled);
    assert_eq!(search.settings.language, "simple");
    assert!(
        search
            .languages
            .iter()
            .any(|language| language == "english"),
        "{:?}",
        search.languages
    );
    assert_eq!(
        (
            search.status.texts,
            search.status.queued,
            search.status.failed
        ),
        (1, 0, 1)
    );
    assert!(search.status.bytes > 0, "{:?}", search.status);
    assert_eq!(search.failures.len(), 1, "{:?}", search.failures);
    assert_eq!(search.failures[0].library, "Work");

    // Off: nothing is found by contents, and new files wait.
    larder_service::admin_set_search(
        &database,
        &root,
        larder_service::SearchSwitch::Off,
        "simple",
    )
    .await
    .expect("turning it off works");
    assert!(found(&database, &alice, "gardens").await.is_empty());
    write(&database, &store, &alice, id, "/more.txt", b"more gardens").await;
    let report = larder_service::index_queued(&database, store.writer.store(), pdf())
        .await
        .expect("indexing works");
    assert_eq!(report.taken, 0, "{report:?}");
    larder_service::admin_set_search(&database, &root, larder_service::SearchSwitch::On, "simple")
        .await
        .expect("turning it on works");
    index_all(&database, &store).await;
    assert_eq!(found(&database, &alice, "gardens").await.len(), 2);
    // `simple` reads words as written.
    assert!(found(&database, &alice, "garden").await.is_empty());

    // Rebuilding: everything is read again, failures tried again, and
    // search keeps finding what it found meanwhile.
    larder_service::admin_rebuild_search(&database, &root)
        .await
        .expect("rebuilding works");
    let status = larder_service::admin_search(&database, &root)
        .await
        .expect("administrators see it")
        .status;
    assert_eq!((status.queued, status.failed), (3, 0), "{status:?}");
    assert_eq!(found(&database, &alice, "gardens").await.len(), 2);
    index_all(&database, &store).await;
    let status = larder_service::admin_search(&database, &root)
        .await
        .expect("administrators see it")
        .status;
    assert_eq!((status.queued, status.failed), (0, 1), "{status:?}");

    // A language: words found in their other forms, after a rebuild.
    assert!(matches!(
        larder_service::admin_set_search(
            &database,
            &root,
            larder_service::SearchSwitch::On,
            "klingon"
        )
        .await,
        Err(AdminError::NoLanguage)
    ));
    larder_service::admin_set_search(
        &database,
        &root,
        larder_service::SearchSwitch::On,
        "english",
    )
    .await
    .expect("setting the language works");
    index_all(&database, &store).await;
    assert_eq!(found(&database, &alice, "garden").await.len(), 2);
    assert_eq!(found(&database, &alice, "plan").await.len(), 1);

    // The newest contents still come first after a rebuild: reading a
    // text again doesn't make it new.
    write(
        &database,
        &store,
        &alice,
        id,
        "/newest.txt",
        b"gardens, the newest",
    )
    .await;
    index_all(&database, &store).await;
    let before = found(&database, &alice, "gardens").await;
    assert_eq!(before[0].1, "/newest.txt", "{before:?}");
    let first_indexed = || async {
        sqlx::query_scalar::<_, Vec<String>>(
            "SELECT array_agg(indexed_at::text ORDER BY content_hash) FROM content_text",
        )
        .fetch_one(&pool)
        .await
        .expect("the times read")
    };
    let times = first_indexed().await;
    larder_service::admin_rebuild_search(&database, &root)
        .await
        .expect("rebuilding works");
    index_all(&database, &store).await;
    assert_eq!(found(&database, &alice, "gardens").await, before);
    assert_eq!(
        first_indexed().await,
        times,
        "read again, not newly indexed"
    );

    // A failure goes once its file is no longer one whose words are read.
    larder_service::rename_path(
        &database,
        &alice,
        id,
        &path("/broken.docx"),
        &"broken.bin".parse().expect("a valid name"),
    )
    .await
    .expect("renaming works");
    index_all(&database, &store).await;
    assert_eq!(failed(&database, &root).await, 0);
    // And once its words are read after all.
    write(&database, &store, &alice, id, "/late.docx", b"zebras later").await;
    index_all(&database, &store).await;
    assert_eq!(failed(&database, &root).await, 1);
    larder_service::rename_path(
        &database,
        &alice,
        id,
        &path("/late.docx"),
        &"late.txt".parse().expect("a valid name"),
    )
    .await
    .expect("renaming works");
    index_all(&database, &store).await;
    assert_eq!(failed(&database, &root).await, 0);
    assert_eq!(found(&database, &alice, "zebra").await.len(), 1);
    larder_service::delete_path(&database, &alice, id, &path("/late.txt"))
        .await
        .expect("deleting works");
    write(
        &database,
        &store,
        &alice,
        id,
        "/broken.docx",
        b"no zip again",
    )
    .await;
    index_all(&database, &store).await;

    // A failure goes once its file does.
    larder_service::delete_path(&database, &alice, id, &path("/broken.docx"))
        .await
        .expect("deleting works");
    larder_service::run_maintenance(&database, store.writer.store(), Duration::ZERO)
        .await
        .expect("maintenance works");
    let search = larder_service::admin_search(&database, &root)
        .await
        .expect("administrators see it");
    assert_eq!(search.status.failed, 0, "{:?}", search.status);
}

/// Files the administrator's page counts as not indexed.
async fn failed(database: &Database, admin: &UserRecord) -> i64 {
    larder_service::admin_search(database, admin)
        .await
        .expect("administrators see it")
        .status
        .failed
}
