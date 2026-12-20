//! Small inline SVG icons.

use leptos::prelude::*;

/// A library (a stack of folders).
#[component]
pub fn LibraryIcon() -> impl IntoView {
    view! {
        <svg class="icon" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" fill="#f9b03d"/>
            <rect x="3" y="9" width="18" height="10" rx="2" fill="#ed7109"/>
        </svg>
    }
}

/// A folder.
#[component]
pub fn FolderIcon() -> impl IntoView {
    view! {
        <svg class="icon" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M3 6a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" fill="#f9b03d"/>
        </svg>
    }
}

/// A file.
#[component]
pub fn FileIcon() -> impl IntoView {
    view! {
        <svg class="icon" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M6 2h8l5 5v13a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2z" fill="#9aa5b1"/>
            <path d="M14 2v5h5" fill="#d5dbe1"/>
        </svg>
    }
}
