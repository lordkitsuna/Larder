//! Database smoke tests. Run with `--features db-tests` and `DATABASE_URL`
//! pointing at a server where the user may create databases (AGENTS.md).
#![cfg(feature = "db-tests")]

use larder_core::EntryName;
use larder_core::LibraryId;
use larder_core::Role;
use larder_core::UserId;
use larder_db::Database;
use larder_db::LibraryRecord;
use larder_db::OnConflict;
use larder_db::TreeError;
use sqlx::PgPool;
use sqlx::Postgres;
use sqlx::Transaction;

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn migrated_database_answers_ping(pool: PgPool) {
    let database = Database::from_pool(pool);
    database.ping().await.unwrap();
}

#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn migrating_twice_is_harmless(pool: PgPool) {
    let database = Database::from_pool(pool);
    database.migrate().await.unwrap();
}

async fn owner_and_library(database: &Database) -> (UserId, LibraryRecord) {
    let username = "alice".parse().expect("the test username is valid");
    let owner = database
        .create_user(&username, "", "not a real hash", Role::Member)
        .await
        .unwrap();
    let library = database
        .create_library(owner, &name("Files"))
        .await
        .unwrap();
    (owner, library)
}

fn name(text: &str) -> EntryName {
    text.parse().expect("test names are valid")
}

/// Starts a transaction holding the library's row lock, as a change made
/// by another request would.
async fn hold_library_lock(pool: &PgPool, library: LibraryId) -> Transaction<'static, Postgres> {
    let mut other = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM libraries WHERE id = $1 FOR UPDATE")
        .bind(library.get())
        .execute(&mut *other)
        .await
        .unwrap();
    other
}

/// Waits until some connection of the test database waits for a lock.
async fn wait_for_lock_wait(pool: &PgPool) {
    for _ in 0..1000 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting > 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("no connection waited for the library's lock within 10 s");
}

/// A move checks the tree once it holds the library's lock: another change
/// that put the target inside the moved folder meanwhile makes it fail
/// instead of making a cycle.
#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn moves_check_the_tree_under_the_library_lock(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let (owner, library) = owner_and_library(&database).await;
    let root = library.root_node_id;
    let a = database
        .create_folder(library.id, root, &name("a"), owner)
        .await
        .unwrap();
    let b = database
        .create_folder(library.id, root, &name("b"), owner)
        .await
        .unwrap();

    let mut other = hold_library_lock(&pool, library.id).await;
    let moving = tokio::spawn({
        let database = database.clone();
        async move {
            database
                .move_entry(library.id, a, b, None, OnConflict::Number, owner)
                .await
        }
    });
    wait_for_lock_wait(&pool).await;
    // The other change moves b into a.
    sqlx::query("UPDATE entries SET parent_node_id = $2 WHERE library_id = $1 AND node_id = $3")
        .bind(library.id.get())
        .bind(a.get())
        .bind(b.get())
        .execute(&mut *other)
        .await
        .unwrap();
    other.commit().await.unwrap();

    let result = moving.await.unwrap();
    assert!(
        matches!(result, Err(TreeError::IntoItself)),
        "got {result:?}"
    );
}

/// A copy checks its target once it holds the library's lock: a target
/// deleted meanwhile makes it fail instead of leaving live rows below a
/// deleted folder.
#[sqlx::test(migrator = "larder_db::MIGRATOR")]
async fn copies_check_their_target_under_the_library_lock(pool: PgPool) {
    let database = Database::from_pool(pool.clone());
    let (owner, library) = owner_and_library(&database).await;
    let root = library.root_node_id;
    let a = database
        .create_folder(library.id, root, &name("a"), owner)
        .await
        .unwrap();
    let b = database
        .create_folder(library.id, root, &name("b"), owner)
        .await
        .unwrap();

    let mut other = hold_library_lock(&pool, library.id).await;
    let copying = tokio::spawn({
        let database = database.clone();
        async move { database.copy_entry(library.id, a, b, owner).await }
    });
    wait_for_lock_wait(&pool).await;
    // The other change deletes b.
    sqlx::query("DELETE FROM entries WHERE library_id = $1 AND node_id = $2")
        .bind(library.id.get())
        .bind(b.get())
        .execute(&mut *other)
        .await
        .unwrap();
    other.commit().await.unwrap();

    let result = copying.await.unwrap();
    assert!(matches!(result, Err(TreeError::NotFound)), "got {result:?}");
    let below_b: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM entries WHERE library_id = $1 AND parent_node_id = $2",
    )
    .bind(library.id.get())
    .bind(b.get())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(below_b, 0, "no live rows below the deleted folder");
}
