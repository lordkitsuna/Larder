//! The connection pool and schema migrations.

use std::time::Duration;

use sqlx::PgPool;
use sqlx::migrate::MigrateError;
use sqlx::migrate::Migrator;
use sqlx::postgres::PgPoolOptions;

use crate::database_url::DatabaseUrl;

/// How long a query waits for a free connection (or for a new one to be
/// established) before failing, instead of sqlx's 30 s default.
const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);

/// All migrations in `crates/larder-db/migrations`, embedded at build time.
pub static MIGRATOR: Migrator = sqlx::migrate!();

/// Why a database operation failed.
#[derive(Debug, thiserror::Error)]
pub enum DatabaseError {
    #[error("cannot connect to the database: {0}")]
    Connect(#[source] sqlx::Error),
    #[error("cannot apply database migrations: {0}")]
    Migrate(#[from] MigrateError),
    #[error("database query failed: {0}")]
    Query(#[from] sqlx::Error),
}

/// Whether `error` is PostgreSQL's `unique_violation`.
pub(crate) fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(error) if error.code().as_deref() == Some("23505"))
}

/// Handle to the Larder database. Cheap to clone: clones share one pool.
#[derive(Debug, Clone)]
pub struct Database {
    pool: PgPool,
    /// Commits waiting to be committed together (D-052).
    commits: std::sync::Arc<crate::commit_queue::CommitQueues>,
}

impl Database {
    /// Connects a pool of at most `max_connections`, failing at once if the
    /// database can't be reached.
    pub async fn connect(url: &DatabaseUrl, max_connections: u32) -> Result<Self, DatabaseError> {
        let pool = PgPoolOptions::new()
            .max_connections(max_connections)
            .acquire_timeout(ACQUIRE_TIMEOUT)
            .connect(url.as_str())
            .await
            .map_err(DatabaseError::Connect)?;
        Ok(Self::from_pool(pool))
    }

    /// Creates a pool that connects only when first used. For tests that never
    /// touch the database, and for ones checking what happens when it is down.
    pub fn connect_lazy(url: &DatabaseUrl) -> Result<Self, DatabaseError> {
        let pool = PgPoolOptions::new()
            .acquire_timeout(ACQUIRE_TIMEOUT)
            .connect_lazy(url.as_str())
            .map_err(DatabaseError::Connect)?;
        Ok(Self::from_pool(pool))
    }

    /// Wraps an existing pool, e.g. the one `#[sqlx::test]` provides.
    pub fn from_pool(pool: PgPool) -> Self {
        Self {
            pool,
            commits: std::sync::Arc::default(),
        }
    }

    pub(crate) fn commit_queues(&self) -> &crate::commit_queue::CommitQueues {
        &self.commits
    }

    pub(crate) fn commit_queues_arc(&self) -> &std::sync::Arc<crate::commit_queue::CommitQueues> {
        &self.commits
    }

    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Applies any migrations the database doesn't have yet.
    pub async fn migrate(&self) -> Result<(), DatabaseError> {
        MIGRATOR.run(&self.pool).await?;
        Ok(())
    }

    /// Round-trips a trivial query, for health checks.
    pub async fn ping(&self) -> Result<(), DatabaseError> {
        let one = sqlx::query_scalar!(r#"SELECT 1 AS "one!""#)
            .fetch_one(&self.pool)
            .await?;
        debug_assert_eq!(one, 1, "SELECT 1 returned {one}");
        Ok(())
    }
}
