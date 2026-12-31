//! The JSON/binary HTTP API under `/api/v1` for uploads (D-006, D-017). Leptos
//! server functions don't fit here: chunk bodies are raw bytes and uploads
//! are streamed.

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::body::Bytes;
use axum::extract::DefaultBodyLimit;
use axum::extract::FromRequestParts;
use axum::extract::Path;
use axum::extract::Query;
use axum::extract::State;
use std::sync::Arc;

use axum::http::HeaderMap;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header;
use axum::http::request::Parts;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::get;
use axum::routing::post;
use axum::routing::put;
use larder_core::EntryPath;
use larder_core::LibraryId;
use larder_service::ChunkId;
use larder_service::CommittedFile;
use larder_service::CurrentUser;
use larder_service::FilesError;
use larder_service::LinkError;
use larder_service::LinkKind;
use larder_service::OpenLink;
use larder_service::UserRecord;
use serde::Deserialize;
use serde::Serialize;

use crate::app_state::AppState;
use crate::download_headers::RangeRequest;
use crate::download_headers::content_disposition;
use crate::download_headers::none_match;
use crate::download_headers::parse_range;
use crate::download_headers::range_allowed;

/// The API routes, to be nested under `/api/v1`.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/libraries/{library}/chunks/needed", post(needed_chunks))
        .route(
            "/libraries/{library}/chunks/{chunk}",
            // The largest chunk plus room for nothing else.
            put(upload_chunk).layer(DefaultBodyLimit::max(larder_service::max_chunk_size())),
        )
        // A commit lists every chunk: 32 MiB is enough for a 2 TiB file.
        .route(
            "/libraries/{library}/files",
            post(commit_file).layer(DefaultBodyLimit::max(32 << 20)),
        )
        .route("/libraries/{library}/folders", post(ensure_folder))
        .route("/libraries/{library}/download", get(download))
        .route("/libraries/{library}/view", get(view))
        .route("/libraries/{library}/thumbnail", get(thumbnail))
        .route("/libraries/{library}/picture", get(document_picture))
        .route("/libraries/{library}/export", get(document_export))
        .route("/libraries/{library}/zip", get(download_zip))
        .route("/libraries/{library}/live", get(crate::live::live))
        // Encrypted libraries: sealed bytes for the browser (D-042).
        .route("/libraries/{library}/sealed", get(sealed_file))
        .route("/libraries/{library}/sealed/chunks", get(sealed_chunks))
        // Share links: no session, the link is the permission (D-035).
        .route("/links/{token}/download", get(link_download))
        .route("/links/{token}/view", get(link_view))
        .route("/links/{token}/zip", get(link_zip))
        .route(
            "/links/{token}/upload",
            put(link_upload).layer(DefaultBodyLimit::disable()),
        )
        // Streamed without a size limit; the owner's quota stops it (D-053).
        .route(
            "/libraries/{library}/upload",
            put(upload_stream).layer(DefaultBodyLimit::disable()),
        )
}

/// A failed API call: a status and `{"error": "..."}`.
#[derive(Debug)]
pub struct ApiError(pub(crate) StatusCode, pub(crate) String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        #[derive(Serialize)]
        struct Body {
            error: String,
        }
        (self.0, Json(Body { error: self.1 })).into_response()
    }
}

impl From<FilesError> for ApiError {
    fn from(error: FilesError) -> Self {
        let status = match &error {
            FilesError::LibraryNotFound | FilesError::NotFound => StatusCode::NOT_FOUND,
            FilesError::LibraryNameTaken | FilesError::NameTaken | FilesError::IsAFolder => {
                StatusCode::CONFLICT
            }
            FilesError::ChunksMissing | FilesError::Encrypted => StatusCode::CONFLICT,
            // An editor's save over a version that is no longer current.
            FilesError::Changed => StatusCode::PRECONDITION_FAILED,
            FilesError::ReadOnly | FilesError::OwnerOnly | FilesError::WholeLibraryOnly => {
                StatusCode::FORBIDDEN
            }
            FilesError::NoSuchUser | FilesError::NoSuchGroup | FilesError::ShareWithOwner => {
                StatusCode::BAD_REQUEST
            }
            FilesError::IntoItself | FilesError::HistoryTooShort | FilesError::BadLibraryKey => {
                StatusCode::BAD_REQUEST
            }
            FilesError::ChunkSize => StatusCode::PAYLOAD_TOO_LARGE,
            // The browser's upload panel tells this one apart (D-059).
            FilesError::QuotaExceeded => StatusCode::INSUFFICIENT_STORAGE,
            FilesError::ChunkMismatch => StatusCode::UNPROCESSABLE_ENTITY,
            FilesError::NotAFolder
            | FilesError::InvalidName(_)
            | FilesError::IsRoot
            | FilesError::Body(_) => StatusCode::BAD_REQUEST,
            FilesError::Storage(_) | FilesError::Database(_) => {
                tracing::error!("upload failed: {error}");
                return Self(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "something went wrong; please try again later".to_owned(),
                );
            }
        };
        Self(status, error.to_string())
    }
}

/// The signed-in user; API calls without a session get 401.
pub struct SignedIn(pub UserRecord);

impl<S: Send + Sync> FromRequestParts<S> for SignedIn {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<CurrentUser>()
            .and_then(|CurrentUser(user)| user.clone())
            .map(Self)
            .ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, "not logged in".to_owned()))
    }
}

pub(crate) fn library_id(text: &str) -> Result<LibraryId, ApiError> {
    text.parse()
        .map_err(|_| ApiError::from(FilesError::LibraryNotFound))
}

fn chunk_id(text: &str) -> Result<ChunkId, ApiError> {
    text.parse().map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            format!("not a chunk id (64 lowercase hex digits): {text:?}"),
        )
    })
}

fn chunk_ids(texts: &[String]) -> Result<Vec<ChunkId>, ApiError> {
    texts.iter().map(|text| chunk_id(text)).collect()
}

pub(crate) fn entry_path(text: &str) -> Result<EntryPath, ApiError> {
    text.parse()
        .map_err(|error| ApiError::from(FilesError::InvalidName(error)))
}

#[derive(Debug, Deserialize)]
struct ChunkList {
    chunks: Vec<String>,
}

#[derive(Debug, Serialize)]
struct Needed {
    needed: Vec<String>,
}

/// `POST /libraries/{library}/chunks/needed` `{"chunks": [id, ...]}`: which of
/// them must be uploaded.
async fn needed_chunks(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(library): Path<String>,
    Json(list): Json<ChunkList>,
) -> Result<Json<Needed>, ApiError> {
    let ids = chunk_ids(&list.chunks)?;
    let needed =
        larder_service::needed_chunks(&state.services.database, &user, library_id(&library)?, &ids)
            .await?;
    Ok(Json(Needed {
        needed: needed.iter().map(ToString::to_string).collect(),
    }))
}

/// `PUT /libraries/{library}/chunks/{chunk}` with the chunk's bytes.
async fn upload_chunk(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path((library, chunk)): Path<(String, String)>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    larder_service::upload_chunk(
        &state.services.database,
        &state.services.chunks,
        &user,
        library_id(&library)?,
        chunk_id(&chunk)?,
        body.to_vec(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct CommitRequest {
    path: String,
    chunks: Vec<String>,
    /// For a save from an editor: the file version it opened. The save is
    /// refused (412) if the file is at another version now.
    #[serde(default)]
    base: Option<i64>,
}

/// What a file commit or upload did.
#[derive(Debug, Serialize)]
struct Committed {
    size: i64,
    replaced: bool,
    /// The new file version: the `base` of the next save.
    version: i64,
}

impl From<CommittedFile> for Committed {
    fn from(file: CommittedFile) -> Self {
        Self {
            size: file.size,
            replaced: file.replaced,
            version: file.file_version_id,
        }
    }
}

/// `POST /libraries/{library}/files` `{"path": "/a/b.txt", "chunks": [...]}`:
/// puts a file made of uploaded chunks at `path`. With `"base": <version>`,
/// only over that version of the file.
async fn commit_file(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(library): Path<String>,
    Json(request): Json<CommitRequest>,
) -> Result<Json<Committed>, ApiError> {
    let database = &state.services.database;
    let (library, path) = (library_id(&library)?, entry_path(&request.path)?);
    let chunks = chunk_ids(&request.chunks)?;
    let committed = match request.base {
        Some(base) => {
            larder_service::save_file(database, &user, library, &path, &chunks, base).await
        }
        None => larder_service::commit_file(database, &user, library, &path, &chunks).await,
    }?;
    Ok(Json(committed.into()))
}

#[derive(Debug, Deserialize)]
struct FolderRequest {
    path: String,
}

/// `POST /libraries/{library}/folders` `{"path": "/a/b"}`: creates the folder
/// and any missing folders above it; an existing folder is fine.
async fn ensure_folder(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(library): Path<String>,
    Json(request): Json<FolderRequest>,
) -> Result<StatusCode, ApiError> {
    larder_service::ensure_folder(
        &state.services.database,
        &user,
        library_id(&library)?,
        &entry_path(&request.path)?,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct UploadQuery {
    path: String,
    /// For a save from an editor: the file version it opened (see
    /// [`CommitRequest`]).
    base: Option<i64>,
}

/// `PUT /libraries/{library}/upload?path=/a/b.txt` with the whole file as the
/// body: chunked on the server. With `&base=<version>`, only over that
/// version of the file.
async fn upload_stream(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(library): Path<String>,
    Query(query): Query<UploadQuery>,
    body: Body,
) -> Result<Json<Committed>, ApiError> {
    let services = &state.services;
    let (library, path) = (library_id(&library)?, entry_path(&query.path)?);
    let body = body.into_data_stream();
    let (database, chunks) = (&services.database, &services.chunks);
    let committed = match query.base {
        Some(base) => {
            larder_service::save_stream(database, chunks, &user, library, &path, body, base).await
        }
        None => larder_service::upload_stream(database, chunks, &user, library, &path, body).await,
    }?;
    Ok(Json(committed.into()))
}

#[derive(Debug, Deserialize)]
struct DownloadQuery {
    path: String,
    /// An earlier version of the file (6.2).
    version: Option<i64>,
    /// The file as it was after this change of the library (6.3).
    at: Option<i64>,
}

/// `GET /libraries/{library}/download?path=/a/b.txt`: the file's bytes, with
/// `Range`, `If-None-Match` and `If-Range` support (D-019).
async fn download(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(library): Path<String>,
    Query(query): Query<DownloadQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let file = FileQuery::from_query(&library, &query)?;
    send_file(&state, &user, &file, &headers, false).await
}

/// `GET /libraries/{library}/view?path=/a/b.png`: like `download`, but inline
/// with the file's own type, for previews (D-028). Only types on the
/// allowlist are served; HTML and SVG come as text. The sandboxing CSP keeps
/// whatever the browser makes of the content from running as the site.
async fn view(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(library): Path<String>,
    Query(query): Query<DownloadQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let file = FileQuery::from_query(&library, &query)?;
    send_file(&state, &user, &file, &headers, true).await
}

/// Which file `send_file` sends.
struct FileQuery {
    library: LibraryId,
    path: EntryPath,
    version: Option<i64>,
    at: Option<i64>,
}

impl FileQuery {
    fn from_query(library: &str, query: &DownloadQuery) -> Result<Self, ApiError> {
        Ok(Self {
            library: library_id(library)?,
            path: entry_path(&query.path)?,
            version: query.version,
            at: query.at,
        })
    }
}

#[derive(Debug, Deserialize)]
struct SealedQuery {
    path: String,
    /// The version the chunk list was given for.
    version: Option<i64>,
    /// The file as it was after this change of the library (D-069).
    at: Option<i64>,
}

/// `GET /libraries/{library}/sealed?path=/<hash>&version=7` (and `&at=` for
/// a snapshot's file): a file of an encrypted library as stored, its sealed chunks one after another, for
/// the browser to split and open (D-042); `Range` works as for downloads.
async fn sealed_file(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(library): Path<String>,
    Query(query): Query<SealedQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let file = larder_service::sealed_download(
        &state.services.database,
        &user,
        library_id(&library)?,
        &entry_path(&query.path)?,
        query.version,
        query.at,
    )
    .await?;
    respond_file(&state, file, &headers, false)
}

#[derive(Debug, Serialize)]
struct SealedChunks {
    version: i64,
    /// Stored bytes in all.
    size: u64,
    /// Where each sealed chunk starts.
    offsets: Vec<i64>,
}

/// `GET /libraries/{library}/sealed/chunks?path=/<hash>`: the current
/// version of a file of an encrypted library (or with `at`, the one in that
/// snapshot) and where its sealed chunks start (D-042).
async fn sealed_chunks(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(library): Path<String>,
    Query(query): Query<SealedQuery>,
) -> Result<Json<SealedChunks>, ApiError> {
    let file = larder_service::sealed_download(
        &state.services.database,
        &user,
        library_id(&library)?,
        &entry_path(&query.path)?,
        query.version,
        query.at,
    )
    .await?;
    Ok(Json(SealedChunks {
        version: file.version,
        size: file.size,
        offsets: file.chunk_offsets(),
    }))
}

/// Answers a download (`inline` false) or a view of one file.
async fn send_file(
    state: &AppState,
    user: &larder_service::UserRecord,
    query: &FileQuery,
    headers: &HeaderMap,
    inline: bool,
) -> Result<Response, ApiError> {
    let file = larder_service::file_download(
        &state.services.database,
        user,
        query.library,
        &query.path,
        query.version,
        query.at,
    )
    .await?;
    respond_file(state, file, headers, inline)
}

/// The response for `file`: its bytes or a range of them, as an attachment
/// or (`inline`) a view.
fn respond_file(
    state: &AppState,
    file: larder_service::FileDownload,
    headers: &HeaderMap,
    inline: bool,
) -> Result<Response, ApiError> {
    let media_type = if inline {
        Some(larder_core::inline_type(&file.name).ok_or_else(|| {
            ApiError(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "this file can only be downloaded".to_owned(),
            )
        })?)
    } else {
        None
    };
    let etag = format!("\"{}\"", ChunkId::from_bytes(file.content_hash));
    let header = |name: header::HeaderName| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    let modified = std::time::UNIX_EPOCH
        + std::time::Duration::from_secs(u64::try_from(file.changed_at).unwrap_or_default());
    let response = Response::builder()
        .header(header::ETAG, &etag)
        .header(header::LAST_MODIFIED, httpdate::fmt_http_date(modified))
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "private, no-cache")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if none_match(header(header::IF_NONE_MATCH).as_deref(), &etag) {
        return Ok(finish(
            response.status(StatusCode::NOT_MODIFIED),
            Body::empty(),
        ));
    }
    let range = if range_allowed(header(header::IF_RANGE).as_deref(), &etag) {
        parse_range(header(header::RANGE).as_deref(), file.size)
    } else {
        RangeRequest::Full
    };
    let (response, range) = match range {
        RangeRequest::Full => (response.status(StatusCode::OK), 0..file.size),
        RangeRequest::Partial(range) => (
            response.status(StatusCode::PARTIAL_CONTENT).header(
                header::CONTENT_RANGE,
                format!("bytes {}-{}/{}", range.start, range.end - 1, file.size),
            ),
            range,
        ),
        RangeRequest::Unsatisfiable => {
            return Ok(finish(
                response
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{}", file.size)),
                Body::empty(),
            ));
        }
    };
    let response = if let Some(media_type) = media_type {
        let response = response
            .header(header::CONTENT_TYPE, media_type)
            .header(
                header::CONTENT_DISPOSITION,
                content_disposition(&file.name).replacen("attachment", "inline", 1),
            )
            .header("cross-origin-resource-policy", "same-origin");
        // Any CSP on a PDF (even `frame-ancestors` alone) keeps Chromium's
        // PDF viewer from loading; browsers run PDFs in their own isolated
        // viewer instead (D-029, the owner's choice).
        if media_type == "application/pdf" {
            response
        } else {
            response.header(header::CONTENT_SECURITY_POLICY, VIEW_POLICY)
        }
    } else {
        response
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CONTENT_DISPOSITION, content_disposition(&file.name))
    };
    let body =
        Body::from_stream(file.stream(Arc::clone(state.services.chunks.store()), range.clone()));
    Ok(finish(
        response.header(header::CONTENT_LENGTH, range.end - range.start),
        body,
    ))
}

#[derive(Debug, Deserialize)]
struct ThumbnailQuery {
    path: String,
    /// The longer side in pixels: 64 or 256.
    size: u32,
}

/// `GET /libraries/{library}/thumbnail?path=/a.jpg&size=64`: a JPEG or PNG
/// thumbnail of an image (D-030), or 404 if the file is not an image type
/// the server decodes. An image it can't decode gets a grey square, marked
/// by `x-larder-thumbnail: none`. The page adds
/// the file's modification time to the URL, so browsers may keep it a day.
async fn thumbnail(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(library): Path<String>,
    Query(query): Query<ThumbnailQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let size = larder_service::ThumbnailSize::from_pixels(query.size)
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "the size is 64 or 256".to_owned()))?;
    let thumbnail = larder_service::thumbnail(
        &state.services.database,
        state.services.chunks.store(),
        &state.services.thumbnails,
        &user,
        library_id(&library)?,
        &entry_path(&query.path)?,
        size,
    )
    .await?
    .ok_or_else(|| {
        ApiError(
            StatusCode::NOT_FOUND,
            "this file has no thumbnail".to_owned(),
        )
    })?;
    let response = Response::builder()
        .header(header::ETAG, &thumbnail.etag)
        .header(header::CACHE_CONTROL, "private, max-age=86400")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CONTENT_SECURITY_POLICY, VIEW_POLICY)
        .header("cross-origin-resource-policy", "same-origin");
    let response = if thumbnail.blank {
        response.header("x-larder-thumbnail", "none")
    } else {
        response
    };
    let if_none_match = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok());
    if none_match(if_none_match, &thumbnail.etag) {
        return Ok(finish(
            response.status(StatusCode::NOT_MODIFIED),
            Body::empty(),
        ));
    }
    Ok(finish(
        response
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, thumbnail.media_type)
            .header(header::CONTENT_LENGTH, thumbnail.bytes.len()),
        Body::from(thumbnail.bytes),
    ))
}

#[derive(Debug, Deserialize)]
struct PictureQuery {
    /// The document.
    path: String,
    /// Its version: a picture is read from one version, never "the
    /// current", so it may be kept.
    version: i64,
    /// The picture's part in the package, such as `Pictures/a.png`.
    part: String,
}

/// `GET /libraries/{library}/picture?path=/a.odt&version=3&part=Pictures/b.png`:
/// a picture inside a document, for its page (D-081). 404 unless the part
/// is a PNG, JPEG, GIF, WebP or BMP picture, by its bytes.
async fn document_picture(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(library): Path<String>,
    Query(query): Query<PictureQuery>,
) -> Result<Response, ApiError> {
    let picture = larder_service::document_picture(
        &state.services.database,
        Arc::clone(state.services.chunks.store()),
        &user,
        library_id(&library)?,
        &entry_path(&query.path)?,
        query.version,
        &query.part,
    )
    .await?
    .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "no such picture".to_owned()))?;
    Ok(finish(
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, picture.media_type)
            .header(header::CONTENT_LENGTH, picture.bytes.len())
            // A version's pictures never change.
            .header(header::CACHE_CONTROL, "private, max-age=86400, immutable")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .header(header::CONTENT_SECURITY_POLICY, VIEW_POLICY)
            .header("cross-origin-resource-policy", "same-origin"),
        Body::from(picture.bytes),
    ))
}

#[derive(Debug, Deserialize)]
struct ExportQuery {
    /// The document.
    path: String,
    /// `md`, `html`, `docx`, `xlsx` or `csv`.
    format: String,
    /// For `csv`: the sheet, from 0.
    #[serde(default)]
    sheet: usize,
}

/// `GET /libraries/{library}/export?path=/a.odt&format=md`: a text
/// document downloaded as Markdown, as a web page (D-084) or as a Word
/// file (D-085); a spreadsheet as an Excel workbook (`xlsx`) or a sheet
/// of it (`&sheet=`, from 0) as CSV (D-105). 404 if it isn't one Larder
/// reads.
async fn document_export(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(library): Path<String>,
    Query(query): Query<ExportQuery>,
) -> Result<Response, ApiError> {
    let format = match query.format.as_str() {
        "md" => larder_service::ExportFormat::Markdown,
        "html" => larder_service::ExportFormat::WebPage,
        "docx" => larder_service::ExportFormat::Word,
        "xlsx" => larder_service::ExportFormat::Excel,
        "csv" => larder_service::ExportFormat::Csv(query.sheet),
        _ => {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                "the format is md, html, docx, xlsx or csv".to_owned(),
            ));
        }
    };
    let export = larder_service::document_export(
        &state.services.database,
        Arc::clone(state.services.chunks.store()),
        &user,
        library_id(&library)?,
        &entry_path(&query.path)?,
        format,
    )
    .await?
    .ok_or_else(|| {
        ApiError(
            StatusCode::NOT_FOUND,
            "not a document Larder reads".to_owned(),
        )
    })?;
    Ok(finish(
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, format.media_type())
            .header(header::CONTENT_LENGTH, export.bytes.len())
            .header(
                header::CONTENT_DISPOSITION,
                content_disposition(&export.name),
            )
            .header(header::CACHE_CONTROL, "private, no-cache")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            // Opened from a link anyway, the page runs nothing.
            .header(header::CONTENT_SECURITY_POLICY, VIEW_POLICY)
            .header("cross-origin-resource-policy", "same-origin"),
        Body::from(export.bytes),
    ))
}

/// CSP for previewed content: a unique origin without scripts, plugins,
/// forms or anything loaded from elsewhere.
const VIEW_POLICY: &str = "sandbox; default-src 'none'; img-src 'self' data:; \
                           media-src 'self'; style-src 'unsafe-inline'";

#[derive(Debug, Deserialize)]
struct ZipQuery {
    /// The folder.
    path: String,
    /// Entries of the folder to include, `/`-separated (names never contain
    /// `/`); empty for everything in it.
    #[serde(default)]
    names: String,
    /// The library as it was after this change (6.3).
    at: Option<i64>,
}

/// `GET /libraries/{library}/zip?path=/a&names=x/y`: a zip of the folder's
/// contents (or of the named entries in it), streamed while it is written.
async fn download_zip(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(library): Path<String>,
    Query(query): Query<ZipQuery>,
) -> Result<Response, ApiError> {
    send_zip(
        &state,
        &user,
        library_id(&library)?,
        &entry_path(&query.path)?,
        &query.names,
        query.at,
    )
    .await
}

/// Answers a zip of `names` (`/`-separated; empty for all) in the folder
/// `folder`.
async fn send_zip(
    state: &AppState,
    user: &UserRecord,
    library: LibraryId,
    folder: &EntryPath,
    names: &str,
    at: Option<i64>,
) -> Result<Response, ApiError> {
    let names = names
        .split('/')
        .filter(|name| !name.is_empty())
        .map(|name| {
            name.parse()
                .map_err(|error| ApiError::from(FilesError::InvalidName(error)))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let zip =
        larder_service::zip_download(&state.services.database, user, library, folder, &names, at)
            .await?;
    let disposition = content_disposition(&zip.name);
    let body = Body::from_stream(zip.stream(
        state.services.database.clone(),
        Arc::clone(state.services.chunks.store()),
    ));
    Ok(finish(
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/zip")
            .header(header::CONTENT_DISPOSITION, disposition)
            .header(header::CACHE_CONTROL, "private, no-cache")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        body,
    ))
}

/// Builds a response whose headers are all valid by construction.
fn finish(builder: axum::http::response::Builder, body: Body) -> Response {
    builder.body(body).unwrap_or_else(|error| {
        tracing::error!("cannot build a download response: {error}");
        StatusCode::INTERNAL_SERVER_ERROR.into_response()
    })
}

impl From<LinkError> for ApiError {
    fn from(error: LinkError) -> Self {
        let status = match &error {
            LinkError::NotFound => StatusCode::NOT_FOUND,
            LinkError::Expired => StatusCode::GONE,
            LinkError::PasswordNeeded | LinkError::WrongPassword => StatusCode::FORBIDDEN,
            LinkError::BadPassword | LinkError::BadExpiry => StatusCode::BAD_REQUEST,
            LinkError::Exists => StatusCode::CONFLICT,
            LinkError::TooManyAttempts(_) => StatusCode::TOO_MANY_REQUESTS,
            LinkError::Files(_) => {
                let LinkError::Files(error) = error else {
                    unreachable!("matched above")
                };
                return error.into();
            }
        };
        Self(status, error.to_string())
    }
}

#[derive(Debug, Deserialize)]
struct LinkQuery {
    /// Inside a folder link: the file's path from the folder.
    path: Option<String>,
}

/// The working, unlocked link `token` of `kind`.
async fn unlocked_link(
    state: &AppState,
    token: &str,
    headers: &HeaderMap,
    kind: LinkKind,
) -> Result<OpenLink, ApiError> {
    let link = larder_service::open_link(&state.services.database, token).await?;
    if link.link.kind != kind {
        return Err(LinkError::NotFound.into());
    }
    if !larder_service::is_unlocked(&link, headers) {
        return Err(LinkError::PasswordNeeded.into());
    }
    Ok(link)
}

/// The working, unlocked download link `token` and the path in its scope
/// of what `query` asks for.
async fn open_link(
    state: &AppState,
    token: &str,
    query: &LinkQuery,
    headers: &HeaderMap,
) -> Result<(OpenLink, EntryPath), ApiError> {
    let link = unlocked_link(state, token, headers, LinkKind::Download).await?;
    let inner = entry_path(query.path.as_deref().unwrap_or("/"))?;
    let path = if inner.is_root() {
        link.path.clone()
    } else if link.is_folder {
        link.path.concat(&inner)
    } else {
        return Err(FilesError::NotFound.into());
    };
    Ok((link, path))
}

/// `GET /links/{token}/download[?path=]`: the link's file, or a file inside
/// its folder, as a download; counted unless it continues one (`Range`) or
/// is a `HEAD`, which axum answers with this handler too.
async fn link_download(
    State(state): State<AppState>,
    method: Method,
    Path(token): Path<String>,
    Query(query): Query<LinkQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (link, path) = open_link(&state, &token, &query, &headers).await?;
    let file = FileQuery {
        library: link.scope,
        path,
        version: None,
        at: None,
    };
    let response = send_file(&state, &link.maker, &file, &headers, false).await?;
    if method == Method::GET && response.status() == StatusCode::OK {
        larder_service::count_link_download(&state.services.database, &link).await?;
    }
    Ok(response)
}

/// `GET /links/{token}/view[?path=]`: like `link_download`, inline for
/// previews, with the same allowlist and sandbox as `view`.
async fn link_view(
    State(state): State<AppState>,
    Path(token): Path<String>,
    Query(query): Query<LinkQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (link, path) = open_link(&state, &token, &query, &headers).await?;
    let file = FileQuery {
        library: link.scope,
        path,
        version: None,
        at: None,
    };
    send_file(&state, &link.maker, &file, &headers, true).await
}

#[derive(Debug, Deserialize)]
struct LinkZipQuery {
    /// The folder inside the link's folder; its top when absent.
    path: Option<String>,
    /// Entries of that folder to include, `/`-separated; empty for all.
    #[serde(default)]
    names: String,
}

/// `GET /links/{token}/zip[?path=&names=]`: a zip from a folder link,
/// counted as a download unless it is a `HEAD`.
async fn link_zip(
    State(state): State<AppState>,
    method: Method,
    Path(token): Path<String>,
    Query(query): Query<LinkZipQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let inner = LinkQuery { path: query.path };
    let (link, folder) = open_link(&state, &token, &inner, &headers).await?;
    if !link.is_folder {
        return Err(FilesError::NotAFolder.into());
    }
    let response = send_zip(&state, &link.maker, link.scope, &folder, &query.names, None).await?;
    if method == Method::GET {
        larder_service::count_link_download(&state.services.database, &link).await?;
    }
    Ok(response)
}

#[derive(Debug, Deserialize)]
struct LinkUploadQuery {
    /// The file's name (no folders).
    name: String,
    /// The folder inside the link to add it to (D-060); its own by default.
    path: Option<String>,
}

#[derive(Debug, Serialize)]
struct LinkUploaded {
    /// The name the file got: a taken one gets a number.
    name: String,
}

/// `PUT /links/{token}/upload?name=[&path=]`: streams one file into an
/// upload link's folder (D-037), or a folder of a download link that takes
/// uploads (D-060); nothing there is ever replaced.
async fn link_upload(
    State(state): State<AppState>,
    Path(token): Path<String>,
    Query(query): Query<LinkUploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<LinkUploaded>, ApiError> {
    let name = query
        .name
        .parse()
        .map_err(|error| ApiError::from(FilesError::InvalidName(error)))?;
    let inside = entry_path(query.path.as_deref().unwrap_or("/"))?;
    let link = larder_service::open_link(&state.services.database, &token).await?;
    if !larder_service::takes_uploads(&link) {
        return Err(LinkError::NotFound.into());
    }
    if !larder_service::is_unlocked(&link, &headers) {
        return Err(LinkError::PasswordNeeded.into());
    }
    let name = larder_service::upload_through_link(
        &state.services.database,
        &state.services.chunks,
        &link,
        &inside,
        &name,
        body.into_data_stream(),
    )
    .await?;
    Ok(Json(LinkUploaded {
        name: name.to_string(),
    }))
}
