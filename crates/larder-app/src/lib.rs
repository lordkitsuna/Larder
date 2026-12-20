//! Larder's user interface: Leptos components rendered on the server (`ssr`)
//! and hydrated in the browser (`hydrate`).

mod app;
mod home_page;
mod shell;

pub use app::App;
pub use shell::shell;
