//! Server-side application logic: accounts and sessions now, libraries and
//! files later. Used by `larder-server` (HTTP middleware, CLI) and by the
//! Leptos server functions in `larder-app`.

pub use larder_db::UserRecord;

mod auth;
mod current_user;
mod libraries;
mod password;
mod services;
mod session_cookie;
mod session_token;

pub use auth::AuthError;
pub use auth::SESSION_LIFETIME;
pub use auth::change_password;
pub use auth::create_user;
pub use auth::log_in;
pub use auth::log_out;
pub use auth::session_user;
pub use current_user::CurrentUser;
pub use larder_db::EntryRecord;
pub use larder_db::LibraryRecord;
pub use libraries::FilesError;
pub use libraries::create_folder;
pub use libraries::create_library;
pub use libraries::delete_library;
pub use libraries::delete_path;
pub use libraries::library;
pub use libraries::list_folder;
pub use libraries::list_libraries;
pub use libraries::rename_library;
pub use password::MAX_PASSWORD_LENGTH;
pub use password::MIN_PASSWORD_LENGTH;
pub use services::Services;
pub use session_cookie::CookieScheme;
pub use session_cookie::SESSION_COOKIE;
pub use session_cookie::clear_session_cookie;
pub use session_cookie::session_cookie;
pub use session_cookie::session_token_from_headers;
pub use session_token::SessionToken;
