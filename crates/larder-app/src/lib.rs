//! Larder's user interface: Leptos components rendered on the server (`ssr`)
//! and hydrated in the browser (`hydrate`), plus the server functions they call.

mod app;
mod auth;
mod frame;
mod home_page;
mod login_page;
mod settings_page;
mod shell;
mod user_info;

pub use app::App;
pub use shell::shell;
