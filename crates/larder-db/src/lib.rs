//! PostgreSQL access for Larder: the connection pool, embedded migrations and
//! (from phase 2 on) all queries.

mod database;
mod database_url;

pub use database::Database;
pub use database::DatabaseError;
pub use database::MIGRATOR;
pub use database_url::DatabaseUrl;
