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

/// A padlock: encrypted libraries (D-039).
#[component]
pub fn LockIcon() -> impl IntoView {
    view! {
        <svg class="icon" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M8 10V7a4 4 0 0 1 8 0v3" fill="none" stroke="#8a8a8a" stroke-width="2"/>
            <rect x="5" y="10" width="14" height="10" rx="2" fill="#ed7109"/>
            <circle cx="12" cy="15" r="1.6" fill="#fff"/>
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

/// A group of people.
#[component]
pub fn GroupIcon() -> impl IntoView {
    view! {
        <svg class="icon" viewBox="0 0 24 24" aria-hidden="true">
            <circle cx="9" cy="8" r="3.5" fill="#5b8def"/>
            <path d="M2 19a7 7 0 0 1 14 0v1H2z" fill="#5b8def"/>
            <circle cx="17" cy="9" r="2.8" fill="#9dbcf5"/>
            <path d="M14.5 13.6A5.5 5.5 0 0 1 22 19v1h-5v-1a8.5 8.5 0 0 0-2.5-5.4z" fill="#9dbcf5"/>
        </svg>
    }
}
