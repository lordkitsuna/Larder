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
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::post;
use axum::routing::put;
use larder_core::EntryPath;
use larder_core::LibraryId;
use larder_service::ChunkId;
use larder_service::CommittedFile;
use larder_service::CurrentUser;
use larder_service::FilesError;
use larder_service::UserRecord;
use serde::Deserialize;
use serde::Serialize;

use crate::app_state::AppState;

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
        // Streamed without a size limit (quotas come in phase 11).
        .route(
            "/libraries/{library}/upload",
            put(upload_stream).layer(DefaultBodyLimit::disable()),
        )
}

/// A failed API call: a status and `{"error": "..."}`.
#[derive(Debug)]
pub struct ApiError(StatusCode, String);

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
            FilesError::ChunksMissing => StatusCode::CONFLICT,
            FilesError::ChunkSize => StatusCode::PAYLOAD_TOO_LARGE,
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

fn library_id(text: &str) -> Result<LibraryId, ApiError> {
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

fn entry_path(text: &str) -> Result<EntryPath, ApiError> {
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
}

/// What a file commit or upload did.
#[derive(Debug, Serialize)]
struct Committed {
    size: i64,
    replaced: bool,
}

impl From<CommittedFile> for Committed {
    fn from(file: CommittedFile) -> Self {
        Self {
            size: file.size,
            replaced: file.replaced,
        }
    }
}

/// `POST /libraries/{library}/files` `{"path": "/a/b.txt", "chunks": [...]}`:
/// puts a file made of uploaded chunks at `path`.
async fn commit_file(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(library): Path<String>,
    Json(request): Json<CommitRequest>,
) -> Result<Json<Committed>, ApiError> {
    let committed = larder_service::commit_file(
        &state.services.database,
        &user,
        library_id(&library)?,
        &entry_path(&request.path)?,
        &chunk_ids(&request.chunks)?,
    )
    .await?;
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
}

/// `PUT /libraries/{library}/upload?path=/a/b.txt` with the whole file as the
/// body: chunked on the server.
async fn upload_stream(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(library): Path<String>,
    Query(query): Query<UploadQuery>,
    body: Body,
) -> Result<Json<Committed>, ApiError> {
    let committed = larder_service::upload_stream(
        &state.services.database,
        &state.services.chunks,
        &user,
        library_id(&library)?,
        &entry_path(&query.path)?,
        body.into_data_stream(),
    )
    .await?;
    Ok(Json(committed.into()))
}
