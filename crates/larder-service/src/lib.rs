//! Server-side application logic: accounts and sessions now, libraries and
//! files later. Used by `larder-server` (HTTP middleware, CLI) and by the
//! Leptos server functions in `larder-app`.

pub use larder_db::UserRecord;

mod auth;
mod chunk_writer;
mod current_user;
mod downloads;
mod libraries;
mod password;
mod services;
mod session_cookie;
mod session_token;
mod uploads;

pub use auth::AuthError;
pub use auth::SESSION_LIFETIME;
pub use auth::change_password;
pub use auth::create_user;
pub use auth::log_in;
pub use auth::log_out;
pub use auth::session_user;
pub use chunk_writer::ChunkWriter;
pub use current_user::CurrentUser;
pub use downloads::FileDownload;
pub use downloads::ZipDownload;
pub use downloads::file_download;
pub use downloads::zip_download;
pub use larder_chunk::ChunkId;
pub use larder_db::CommittedFile;
pub use larder_db::EntryRecord;
pub use larder_db::LibraryRecord;
pub use larder_db::TrashRecord;
pub use libraries::FilesError;
pub use libraries::copy_path;
pub use libraries::copy_paths;
pub use libraries::create_file;
pub use libraries::create_folder;
pub use libraries::create_library;
pub use libraries::delete_library;
pub use libraries::delete_path;
pub use libraries::delete_paths;
pub use libraries::ensure_folder;
pub use libraries::library;
pub use libraries::list_folder;
pub use libraries::list_libraries;
pub use libraries::list_trash;
pub use libraries::move_path;
pub use libraries::move_paths;
pub use libraries::rename_library;
pub use libraries::rename_path;
pub use libraries::restore_from_trash;
pub use password::MAX_PASSWORD_LENGTH;
pub use password::MIN_PASSWORD_LENGTH;
pub use services::Services;
pub use session_cookie::CookieScheme;
pub use session_cookie::SESSION_COOKIE;
pub use session_cookie::clear_session_cookie;
pub use session_cookie::session_cookie;
pub use session_cookie::session_token_from_headers;
pub use session_token::SessionToken;
pub use uploads::commit_file;
pub use uploads::max_chunk_size;
pub use uploads::needed_chunks;
pub use uploads::upload_chunk;
pub use uploads::upload_stream;
