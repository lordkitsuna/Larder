//! OpenDocument text files shown as HTML (D-076).

use std::sync::Arc;

use larder_core::EntryPath;
use larder_core::LibraryId;
use larder_db::Database;
use larder_db::UserRecord;
use larder_odf::Limits;
use larder_odf::TextDocument;
use larder_store::ChunkStore;
use tokio::sync::Semaphore;

use crate::FilesError;
use crate::file_download;

/// The largest document shown, as stored (zipped). Its parts unpack within
/// [`Limits`]; this keeps the read itself small.
pub const DOCUMENT_PREVIEW_BYTES: u64 = 32 << 20;

/// Documents rendered at once, server-wide. Rendering is bounded
/// ([`larder_odf::MAX_HTML`]) but takes a core for a while on a large
/// document; anyone with a share link can ask for one.
static RENDERING: Semaphore = Semaphore::const_new(2);

/// A text document rendered for its page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentPreview {
    /// The document as HTML, every value from it checked
    /// ([`larder_odf::render_html`]).
    pub html: String,
    /// The file version shown: the `base` an editor saves over (D-075).
    pub version: i64,
}

/// The document at `path` as HTML, read as `user`. `None` if it is larger
/// than [`DOCUMENT_PREVIEW_BYTES`] or isn't a text document Larder can
/// read (a broken file, a password-protected one, one past the limits or
/// whose HTML would be).
pub async fn document_preview(
    database: &Database,
    store: Arc<ChunkStore>,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<Option<DocumentPreview>, FilesError> {
    use futures::StreamExt;

    let file = file_download(database, user, id, path, None, None).await?;
    if file.size > DOCUMENT_PREVIEW_BYTES {
        return Ok(None);
    }
    let mut stream = std::pin::pin!(file.stream(store, 0..file.size));
    let mut bytes = Vec::with_capacity(usize::try_from(file.size).unwrap_or_default());
    while let Some(piece) = stream.next().await {
        bytes.extend(piece.map_err(|error| FilesError::Storage(error.to_string()))?);
    }
    // Unzipping and parsing take a while on a large document: off the
    // async threads.
    let permit = RENDERING
        .acquire()
        .await
        .map_err(|error| FilesError::Storage(error.to_string()))?;
    // The permit goes with the work: a viewer who leaves drops this
    // future, but the render runs on, and still counts.
    let html = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        render(&bytes)
    })
    .await
    .map_err(|error| FilesError::Storage(error.to_string()))?;
    Ok(html.map(|html| DocumentPreview {
        html,
        version: file.version,
    }))
}

/// `bytes` as HTML, if they are a text document within the limits.
fn render(bytes: &[u8]) -> Option<String> {
    let limits = Limits::default();
    // Whatever is wrong with the file, the page offers its download
    // instead: the reason isn't the viewer's concern.
    let document = TextDocument::open(bytes, &limits).ok()?;
    let blocks = document.blocks(&limits).ok()?;
    larder_odf::render_html(&document, &blocks)
}
