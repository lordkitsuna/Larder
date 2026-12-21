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

/// What a file is, for its icon (D-057), from the extension of its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Image,
    Video,
    Audio,
    Pdf,
    Archive,
    Spreadsheet,
    Document,
    Slides,
    Text,
    Other,
}

const KINDS: &[(FileKind, &[&str])] = &[
    (
        FileKind::Image,
        &[
            "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "ico", "tif", "tiff", "heic", "avif",
        ],
    ),
    (
        FileKind::Video,
        &["mp4", "webm", "mkv", "mov", "avi", "m4v", "ogv"],
    ),
    (
        FileKind::Audio,
        &["mp3", "ogg", "oga", "wav", "flac", "m4a", "aac", "opus"],
    ),
    (FileKind::Pdf, &["pdf"]),
    (
        FileKind::Archive,
        &["zip", "gz", "tgz", "tar", "bz2", "xz", "zst", "7z", "rar"],
    ),
    (FileKind::Spreadsheet, &["csv", "tsv", "xls", "xlsx", "ods"]),
    (FileKind::Document, &["doc", "docx", "odt", "rtf"]),
    (FileKind::Slides, &["ppt", "pptx", "odp", "key"]),
    (
        FileKind::Text,
        &[
            "txt", "md", "markdown", "log", "json", "toml", "yaml", "yml", "xml", "html", "css",
            "js", "ts", "rs", "py", "go", "c", "h", "cpp", "java", "sh", "ini", "conf", "sql",
        ],
    ),
];

impl FileKind {
    /// The kind of a file called `name`.
    pub fn of(name: &str) -> Self {
        let Some((_, extension)) = name.rsplit_once('.') else {
            return Self::Other;
        };
        let extension = extension.to_ascii_lowercase();
        KINDS
            .iter()
            .find(|(_, extensions)| extensions.contains(&extension.as_str()))
            .map_or(Self::Other, |(kind, _)| *kind)
    }

    /// The colour of the page and a white glyph drawn on it.
    fn look(self) -> (&'static str, &'static str) {
        const LINES: &str = "M8 11h8v1.4H8zM8 14h8v1.4H8zM8 17h5v1.4H8z";
        match self {
            Self::Image => (
                "#3d9a5b",
                "M7 19l3.5-4.5 2.5 3 1.8-2.2L18 19zM10 12.2a1.4 1.4 0 1 0 0-.01z",
            ),
            Self::Video => ("#d9534f", "M10 11.5v6l5-3z"),
            Self::Audio => (
                "#8e5bd0",
                "M11.3 10.5h1.3v6.3a2 2 0 1 1-1.3-1.9zM12.6 10.5l3 1.2v1.5l-3-1.2z",
            ),
            Self::Pdf => ("#c8432b", LINES),
            Self::Archive => (
                "#a77b2d",
                "M11 9h2v1.5h-2zM11 11.5h2V13h-2zM11 14h2v1.5h-2zM10.5 16.2h3v3h-3z",
            ),
            Self::Spreadsheet => (
                "#2e8b57",
                "M7.5 11h9v8h-9zM9 12.4v1.6h2.3v-1.6zM12.7 12.4v1.6H15v-1.6zM9 15.4V17h2.3v-1.6zM12.7 15.4V17H15v-1.6z",
            ),
            Self::Document => ("#2f6fdb", LINES),
            Self::Slides => ("#e07b24", "M7.5 11h9v6h-9zM9 12.4v3.2h6v-3.2z"),
            Self::Text => ("#7a8796", LINES),
            Self::Other => ("#9aa5b1", ""),
        }
    }
}

/// A file; with its `name`, drawn for its kind ([`FileKind`]).
#[component]
pub fn FileIcon(#[prop(optional, into)] name: String) -> impl IntoView {
    let kind = FileKind::of(&name);
    let (colour, glyph) = kind.look();
    view! {
        <svg class="icon" viewBox="0 0 24 24" aria-hidden="true" data-kind=format!("{kind:?}").to_lowercase()>
            <path d="M6 2h8l5 5v13a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2z" fill=colour/>
            <path d="M14 2v5h5" fill="#fff" fill-opacity="0.55"/>
            <path d=glyph fill="#fff" fill-rule="evenodd"/>
        </svg>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_come_from_extensions() {
        assert_eq!(FileKind::of("Holiday.JPG"), FileKind::Image);
        assert_eq!(FileKind::of("backup.tar.gz"), FileKind::Archive);
        assert_eq!(FileKind::of("budget.csv"), FileKind::Spreadsheet);
        assert_eq!(FileKind::of("README.md"), FileKind::Text);
        assert_eq!(FileKind::of("report.pdf"), FileKind::Pdf);
        assert_eq!(FileKind::of("Makefile"), FileKind::Other);
        assert_eq!(FileKind::of("unknown.xyz"), FileKind::Other);
        assert_eq!(FileKind::of(""), FileKind::Other);
    }
}

/// A group of people.
#[component]
pub fn GroupIcon() -> impl IntoView {
    view! {
        <svg class="icon" viewBox="0 0 24 24" aria-hidden="true">
            <circle cx="9" cy="8" r="3.5" fill="#ed7109"/>
            <path d="M2 19a7 7 0 0 1 14 0v1H2z" fill="#ed7109"/>
            <circle cx="17" cy="9" r="2.8" fill="#f9b03d"/>
            <path d="M14.5 13.6A5.5 5.5 0 0 1 22 19v1h-5v-1a8.5 8.5 0 0 0-2.5-5.4z" fill="#f9b03d"/>
        </svg>
    }
}
