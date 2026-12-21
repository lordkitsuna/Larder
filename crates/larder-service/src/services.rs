//! Handles to everything the application logic needs, shared by all requests.

use larder_db::Database;

use crate::attempts::Attempts;
use crate::chunk_writer::ChunkWriter;
use crate::session_cookie::CookieScheme;
use crate::thumbnails::Thumbnails;

/// Cheap to clone; given to Leptos server functions as context.
#[derive(Debug, Clone)]
pub struct Services {
    pub database: Database,
    /// Whether the site is served over HTTPS (decides cookies' `Secure` flag).
    pub cookie_scheme: CookieScheme,
    /// The chunk store and its writer thread.
    pub chunks: ChunkWriter,
    /// The thumbnail cache (D-030).
    pub thumbnails: Thumbnails,
    /// Wrong-password counters (D-038).
    pub attempts: Attempts,
}
