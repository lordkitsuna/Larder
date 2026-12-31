//! OpenDocument text files shown as HTML (D-076), and Word files (D-088)
//! spreadsheets (D-089) and presentations (D-090) too.

use std::convert::Infallible;
use std::sync::Arc;

use larder_core::EntryName;
use larder_core::EntryPath;
use larder_core::LibraryId;
use larder_db::CommittedFile;
use larder_db::Database;
use larder_db::SaveAs;
use larder_db::UserRecord;
use larder_odf::Limits;
use larder_odf::PictureLinks;
use larder_odf::SheetFormat;
use larder_odf::SlideFormat;
use larder_odf::TextDocument;
use larder_store::ChunkStore;
use tokio::sync::Semaphore;

use crate::ChunkWriter;
use crate::FilesError;
use crate::file_download;

/// The largest document shown, as stored (zipped): the most the editor
/// saves. Its parts unpack within [`Limits`]; this keeps the read itself
/// small. (`usize` to `u64` loses nothing; a constant can't `try_from`.)
pub const DOCUMENT_PREVIEW_BYTES: u64 = larder_odf::MAX_DOCUMENT_BYTES as u64;

/// Documents rendered or exported at once, server-wide. Each is bounded
/// ([`larder_odf::MAX_HTML`], [`larder_odf::MAX_MARKDOWN`],
/// [`larder_odf::MAX_WEB_PAGE`]) but takes a core and memory for a while
/// on a large document; anyone with a share link can ask for a preview.
static RENDERING: Semaphore = Semaphore::const_new(2);

/// Pictures read out of documents at once, server-wide (D-081). Each read
/// holds the stored document in memory, so the permit comes first; a
/// page of many pictures waits on this, not on [`RENDERING`].
static PICTURES: Semaphore = Semaphore::const_new(4);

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
///
/// `pictures` gives, for the version read, where the page loads the
/// document's pictures from (D-081).
pub async fn document_preview(
    database: &Database,
    store: Arc<ChunkStore>,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    pictures: impl FnOnce(i64) -> PictureLinks + Send + 'static,
) -> Result<Option<DocumentPreview>, FilesError> {
    let Some((bytes, version)) = read_document(database, store, user, id, path, None).await? else {
        return Ok(None);
    };
    let links = pictures(version);
    let kind = file_kind(path);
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
        render(&bytes, &links, kind)
    })
    .await
    .map_err(|error| FilesError::Storage(error.to_string()))?;
    Ok(html.map(|html| DocumentPreview { html, version }))
}

/// The bytes of the document at `path` (its `version`, else the current
/// one) and the version read; `None` if it is larger than
/// [`DOCUMENT_PREVIEW_BYTES`].
async fn read_document(
    database: &Database,
    store: Arc<ChunkStore>,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    version: Option<i64>,
) -> Result<Option<(Vec<u8>, i64)>, FilesError> {
    use futures::StreamExt;

    let file = file_download(database, user, id, path, version, None).await?;
    if file.size > DOCUMENT_PREVIEW_BYTES {
        return Ok(None);
    }
    let mut stream = std::pin::pin!(file.stream(store, 0..file.size));
    let mut bytes = Vec::with_capacity(usize::try_from(file.size).unwrap_or_default());
    while let Some(piece) = stream.next().await {
        bytes.extend(piece.map_err(|error| FilesError::Storage(error.to_string()))?);
    }
    Ok(Some((bytes, file.version)))
}

/// Whether the file at `path` is a Word file, which Larder shows as a
/// document but doesn't edit (D-088).
#[must_use]
pub fn is_word_file(path: &EntryPath) -> bool {
    path.split_last().is_some_and(|(_, name)| {
        name.as_str()
            .rsplit_once('.')
            .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("docx"))
    })
}

/// What a file shown as a document is.
#[derive(Debug, Clone, Copy)]
enum FileKind {
    /// An OpenDocument text.
    Text,
    /// A Word file (D-088).
    Word,
    /// A spreadsheet (D-089).
    Sheet(SheetFormat),
    /// A presentation (D-090).
    Slides(SlideFormat),
}

/// What the file at `path` is, by its name.
fn file_kind(path: &EntryPath) -> FileKind {
    let name = path
        .split_last()
        .map(|(_, name)| name.as_str())
        .unwrap_or_default();
    if let Some(format) = SheetFormat::of_name(name) {
        FileKind::Sheet(format)
    } else if let Some(format) = SlideFormat::of_name(name) {
        FileKind::Slides(format)
    } else if is_word_file(path) {
        FileKind::Word
    } else {
        FileKind::Text
    }
}

/// `bytes` as HTML, if they are a file of `kind` Larder reads within the
/// limits.
fn render(bytes: &[u8], pictures: &PictureLinks, kind: FileKind) -> Option<String> {
    let limits = Limits::default();
    // Whatever is wrong with the file, the page offers its download
    // instead: the reason isn't the viewer's concern.
    match kind {
        FileKind::Sheet(format) => larder_odf::spreadsheet_html(bytes, format, &limits).ok(),
        FileKind::Slides(format) => larder_odf::slides_html(bytes, format, &limits, pictures).ok(),
        FileKind::Word => {
            let mut editor = larder_odf::Editor::from_docx(bytes, &limits).ok()?;
            editor.set_picture_links(pictures.clone());
            editor.html()
        }
        FileKind::Text => {
            let document = TextDocument::open(bytes, &limits).ok()?;
            let blocks = document.blocks(&limits).ok()?;
            larder_odf::render_html_with(&document, &blocks, pictures)
        }
    }
}

/// A picture inside a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentPicture {
    pub bytes: Vec<u8>,
    /// From the bytes, not the name ([`larder_odf::picture_type`]).
    pub media_type: &'static str,
}

/// The picture `part` (such as `Pictures/a.png`) inside `version` of the
/// document at `path`, read as `user` (D-081). `None` if the document is
/// too large or unreadable, or `part` isn't a picture in it of a type the
/// page shows.
pub async fn document_picture(
    database: &Database,
    store: Arc<ChunkStore>,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    version: i64,
    part: &str,
) -> Result<Option<DocumentPicture>, FilesError> {
    if !larder_odf::is_picture_part(part) {
        return Ok(None);
    }
    let permit = PICTURES
        .acquire()
        .await
        .map_err(|error| FilesError::Storage(error.to_string()))?;
    let Some((bytes, _)) = read_document(database, store, user, id, path, Some(version)).await?
    else {
        return Ok(None);
    };
    let part = part.to_owned();
    // Word and PowerPoint files' pictures are named after their place
    // in the file (D-088, D-090).
    let office = matches!(
        file_kind(path),
        FileKind::Word | FileKind::Slides(SlideFormat::PowerPoint)
    );
    let picture = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        // Only this part is unpacked.
        let limits = Limits::default();
        let picture = if office {
            let inside = larder_odf::office_picture_source(&part)?;
            larder_odf::Package::read_zip_entry(&bytes, &limits, &inside)
        } else {
            larder_odf::Package::read_entry(&bytes, &limits, &part)
        }
        .ok()
        .flatten()?;
        let media_type = larder_odf::picture_type(&picture)?;
        Some(DocumentPicture {
            bytes: picture,
            media_type,
        })
    })
    .await
    .map_err(|error| FilesError::Storage(error.to_string()))?;
    Ok(picture)
}

/// A format an office file is downloaded as: a text document's (D-084)
/// or a spreadsheet's (D-105).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    /// Markdown, `.md`.
    Markdown,
    /// A web page of its own, its pictures written in, `.html`.
    WebPage,
    /// A Word file, `.docx` (D-085).
    Word,
    /// An Excel workbook, `.xlsx`.
    Excel,
    /// One sheet, by its place from 0, as CSV.
    Csv(usize),
}

impl ExportFormat {
    /// The file extension, without the dot.
    #[must_use]
    pub fn extension(self) -> &'static str {
        match self {
            Self::Markdown => "md",
            Self::WebPage => "html",
            Self::Word => "docx",
            Self::Excel => "xlsx",
            Self::Csv(_) => "csv",
        }
    }

    /// The media type.
    #[must_use]
    pub fn media_type(self) -> &'static str {
        match self {
            Self::Markdown => "text/markdown; charset=utf-8",
            Self::WebPage => "text/html; charset=utf-8",
            Self::Word => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            Self::Excel => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            Self::Csv(_) => "text/csv; charset=utf-8",
        }
    }
}

/// An office file converted for download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentExport {
    /// The file's name: the document's, with the format's extension.
    pub name: String,
    /// What is downloaded.
    pub bytes: Vec<u8>,
}

/// The office file at `path`, read as `user`, as `format`. `None` if it
/// isn't a text document (or, for a spreadsheet's formats, an
/// OpenDocument spreadsheet) Larder can read, has no such sheet, or is
/// past the limits [`document_preview`] keeps to.
pub async fn document_export(
    database: &Database,
    store: Arc<ChunkStore>,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
    format: ExportFormat,
) -> Result<Option<DocumentExport>, FilesError> {
    let Some((_, file_name)) = path.split_last() else {
        return Ok(None);
    };
    let stem = file_name
        .as_str()
        .rsplit_once('.')
        .map_or(file_name.as_str(), |(stem, _)| stem)
        .to_owned();
    let mut name = format!("{stem}.{}", format.extension());
    // The permit first: the read holds the whole document in memory.
    let permit = RENDERING
        .acquire()
        .await
        .map_err(|error| FilesError::Storage(error.to_string()))?;
    let Some((bytes, _)) = read_document(database, store, user, id, path, None).await? else {
        return Ok(None);
    };
    let export = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let limits = Limits::default();
        let text = || larder_odf::Editor::open(&bytes, &limits).ok();
        let spreadsheet = || larder_odf::Spreadsheet::open(&bytes, &limits).ok();
        let bytes = match format {
            ExportFormat::Markdown => text()?.to_markdown().map(String::into_bytes),
            ExportFormat::WebPage => text()?.to_web_page(&stem).map(String::into_bytes),
            ExportFormat::Word => text()?.to_docx(),
            ExportFormat::Excel => spreadsheet()?.to_xlsx(),
            ExportFormat::Csv(sheet) => {
                let spreadsheet = spreadsheet()?;
                // One sheet of several is named in the file's name.
                if spreadsheet.sheets().nth(1).is_some() {
                    let sheet_name: String = spreadsheet
                        .sheets()
                        .nth(sheet)?
                        .name()
                        .chars()
                        .filter(|c| !matches!(c, '/' | '\\') && !c.is_control())
                        .collect();
                    name = format!("{stem} - {sheet_name}.csv");
                }
                spreadsheet.to_csv(sheet).map(String::into_bytes)
            }
        }?;
        Some(DocumentExport { name, bytes })
    })
    .await
    .map_err(|error| FilesError::Storage(error.to_string()))?;
    Ok(export)
}

/// Makes a text document of the Word file at `path`, beside it: the same
/// name ending in `.odt`, or "name (n).odt" if that is taken, with what
/// Larder keeps of the Word file (D-088). The Word file is not changed.
/// `None` if it isn't a Word file Larder reads. Not in encrypted
/// libraries, whose content only browsers read (D-041).
pub async fn import_word_file(
    database: &Database,
    store: Arc<ChunkStore>,
    writer: &ChunkWriter,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<Option<CommittedFile>, FilesError> {
    let place = Place {
        database,
        store,
        writer,
        user,
        id,
        path,
    };
    import_copy(place, is_word_file, "odt", |bytes| {
        // Whatever is wrong with the Word file, the answer is the same:
        // Larder can't read it.
        let Ok(editor) = larder_odf::Editor::from_docx(bytes, &Limits::default()) else {
            return Ok(None);
        };
        editor.to_bytes().map(Some)
    })
    .await
}

/// Whether the file at `path` is an Excel workbook, which Larder shows
/// but edits only as a copy (D-106).
#[must_use]
pub fn is_excel_file(path: &EntryPath) -> bool {
    path.split_last().is_some_and(|(_, name)| {
        name.as_str()
            .rsplit_once('.')
            .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("xlsx"))
    })
}

/// Makes a spreadsheet of the Excel workbook at `path`, beside it: the
/// same name ending in `.ods`, or "name (n).ods" if that is taken, with
/// what Larder keeps of the workbook (D-106). The workbook is not
/// changed. `None` if it isn't a workbook Larder reads. Not in encrypted
/// libraries, whose content only browsers read (D-041).
pub async fn import_excel_file(
    database: &Database,
    store: Arc<ChunkStore>,
    writer: &ChunkWriter,
    user: &UserRecord,
    id: LibraryId,
    path: &EntryPath,
) -> Result<Option<CommittedFile>, FilesError> {
    let place = Place {
        database,
        store,
        writer,
        user,
        id,
        path,
    };
    import_copy(place, is_excel_file, "ods", |bytes| {
        // As for Word files: one answer for whatever is wrong.
        let Ok(spreadsheet) = larder_odf::Spreadsheet::from_xlsx(bytes, &Limits::default()) else {
            return Ok(None);
        };
        spreadsheet.to_bytes().map(Some)
    })
    .await
}

/// What makes an office file of another: `None` if it can't.
type Convert = fn(&[u8]) -> Result<Option<Vec<u8>>, larder_odf::OdfError>;

/// A file, and who asks for it.
struct Place<'p> {
    database: &'p Database,
    store: Arc<ChunkStore>,
    writer: &'p ChunkWriter,
    user: &'p UserRecord,
    id: LibraryId,
    path: &'p EntryPath,
}

/// Writes what `convert` makes of the file at `place` beside it, named
/// as it is but ending in `extension`, or "name (n).extension" if that
/// is taken. `None` if the file isn't of the kind `is_kind` (asked
/// after the right to write), is past the size read, or `convert`
/// makes nothing of it.
async fn import_copy(
    place: Place<'_>,
    is_kind: fn(&EntryPath) -> bool,
    extension: &str,
    convert: Convert,
) -> Result<Option<CommittedFile>, FilesError> {
    let Place {
        database,
        store,
        writer,
        user,
        id,
        path,
    } = place;
    crate::libraries::writable(database, user, id)
        .await?
        .plain()?;
    if !is_kind(path) {
        return Ok(None);
    }
    let Some((folder, file_name)) = path.split_last() else {
        return Ok(None);
    };
    let stem = file_name
        .as_str()
        .rsplit_once('.')
        .map_or(file_name.as_str(), |(stem, _)| stem);
    let name: EntryName = format!("{stem}.{extension}")
        .parse()
        .map_err(FilesError::InvalidName)?;
    let Some((bytes, _)) = read_document(database, store, user, id, path, None).await? else {
        return Ok(None);
    };
    let permit = RENDERING
        .acquire()
        .await
        .map_err(|error| FilesError::Storage(error.to_string()))?;
    let converted = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        convert(&bytes)
    })
    .await
    .map_err(|error| FilesError::Storage(error.to_string()))?
    .map_err(|error| FilesError::Storage(error.to_string()))?;
    let Some(converted) = converted else {
        return Ok(None);
    };
    let body = futures::stream::iter([Ok::<_, Infallible>(converted)]);
    crate::uploads::upload_stream_as(
        database,
        writer,
        user,
        id,
        &folder.join(name),
        body,
        SaveAs::NewFile,
    )
    .await
    .map(Some)
}

/// What kind of new office file to make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfficeKind {
    /// A text document: A4, one empty paragraph (D-079).
    Text,
    /// A spreadsheet of one empty sheet, "Sheet1" (D-104).
    Spreadsheet,
}

/// Makes a new, empty office file of `kind` named `name` in `folder`, or
/// "name (n).ext" if the name is taken (D-079). Not in encrypted
/// libraries, whose content only browsers write (D-041).
pub async fn create_document(
    database: &Database,
    writer: &ChunkWriter,
    user: &UserRecord,
    id: LibraryId,
    folder: &EntryPath,
    name: &EntryName,
    kind: OfficeKind,
) -> Result<CommittedFile, FilesError> {
    // Checked first, before any work: the upload checks again.
    crate::libraries::writable(database, user, id)
        .await?
        .plain()?;
    // Zipping is blocking work.
    let bytes = tokio::task::spawn_blocking(move || match kind {
        OfficeKind::Text => larder_odf::Editor::blank().to_bytes(),
        OfficeKind::Spreadsheet => larder_odf::Spreadsheet::new().to_bytes(),
    })
    .await
    .map_err(|error| FilesError::Storage(error.to_string()))?
    .map_err(|error| FilesError::Storage(error.to_string()))?;
    let body = futures::stream::iter([Ok::<_, Infallible>(bytes)]);
    crate::uploads::upload_stream_as(
        database,
        writer,
        user,
        id,
        &folder.join(name.clone()),
        body,
        SaveAs::NewFile,
    )
    .await
}
