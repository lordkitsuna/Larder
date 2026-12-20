//! Database smoke tests. Run with `--features db-tests` and `DATABASE_URL`
//! pointing at a server where the user may create databases (AGENTS.md).
#![cfg(feature = "db-tests")]

use larder_db::Database;
use sqlx::PgPool;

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
