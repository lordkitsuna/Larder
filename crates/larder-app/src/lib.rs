//! Larder's user interface: Leptos components rendered on the server (`ssr`)
//! and hydrated in the browser (`hydrate`), plus the server functions they call.

mod admin_api;
mod admin_page;
mod app;
mod auth;
mod changes_page;
mod csv_table;
mod document_editor;
mod encrypted_library;
mod encryption;
mod favorites;
mod file_page;
mod files_api;
mod format;
mod frame;
mod groups_api;
mod groups_page;
mod history_page;
mod icons;
mod libraries_page;
mod library_page;
mod link_dialog;
mod link_page;
mod links_api;
mod live_link;
mod login_page;
mod markdown;
mod modal;
mod navigation;
mod sealed_files;
mod search;
mod security_keys;
mod settings_page;
mod share_admin_page;
mod share_dialog;
mod shared_page;
mod sharing_api;
mod shell;
mod snapshots_page;
mod spreadsheet_editor;
mod text_editor;
mod trash_page;
mod two_factor;
mod uploads;
mod user_info;
mod view_mode;
mod zip_stream;

pub use app::App;
#[cfg(feature = "ssr")]
pub use shell::page_policy;
pub use shell::shell;
