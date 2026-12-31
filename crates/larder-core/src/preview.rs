//! How files are previewed, by the extension of their name (D-028).

/// The viewer the file page uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewKind {
    Image,
    /// Plain text and source code, shown as text.
    Text,
    Markdown,
    Audio,
    Video,
    Pdf,
    /// OpenDocument text, rendered to HTML on the server (D-076).
    Document,
    /// Spreadsheets, rendered to HTML tables on the server (D-089).
    Spreadsheet,
    /// Presentations, rendered to HTML slides on the server (D-090).
    Slides,
    /// No viewer: offer the download.
    None,
}

/// What each previewable extension is, and the type the `view` endpoint
/// sends it as. SVG and HTML are text: served as images or pages they could
/// run scripts.
const TYPES: &[(&str, PreviewKind, &str)] = &[
    ("png", PreviewKind::Image, "image/png"),
    ("jpg", PreviewKind::Image, "image/jpeg"),
    ("jpeg", PreviewKind::Image, "image/jpeg"),
    ("gif", PreviewKind::Image, "image/gif"),
    ("webp", PreviewKind::Image, "image/webp"),
    ("avif", PreviewKind::Image, "image/avif"),
    ("bmp", PreviewKind::Image, "image/bmp"),
    ("ico", PreviewKind::Image, "image/x-icon"),
    ("mp3", PreviewKind::Audio, "audio/mpeg"),
    ("m4a", PreviewKind::Audio, "audio/mp4"),
    ("aac", PreviewKind::Audio, "audio/aac"),
    ("ogg", PreviewKind::Audio, "audio/ogg"),
    ("oga", PreviewKind::Audio, "audio/ogg"),
    ("opus", PreviewKind::Audio, "audio/ogg"),
    ("flac", PreviewKind::Audio, "audio/flac"),
    ("wav", PreviewKind::Audio, "audio/wav"),
    ("mp4", PreviewKind::Video, "video/mp4"),
    ("m4v", PreviewKind::Video, "video/mp4"),
    ("webm", PreviewKind::Video, "video/webm"),
    ("ogv", PreviewKind::Video, "video/ogg"),
    ("mov", PreviewKind::Video, "video/quicktime"),
    ("pdf", PreviewKind::Pdf, "application/pdf"),
    ("md", PreviewKind::Markdown, "text/plain; charset=utf-8"),
    (
        "markdown",
        PreviewKind::Markdown,
        "text/plain; charset=utf-8",
    ),
];

/// Extensions shown as text, served as `text/plain`.
const TEXT: &[&str] = &[
    "txt",
    "text",
    "log",
    "csv",
    "tsv",
    "json",
    "jsonl",
    "xml",
    "yaml",
    "yml",
    "toml",
    "ini",
    "cfg",
    "conf",
    "env",
    "properties",
    "rs",
    "py",
    "js",
    "mjs",
    "cjs",
    "ts",
    "tsx",
    "jsx",
    "c",
    "h",
    "cc",
    "cpp",
    "hpp",
    "cs",
    "java",
    "kt",
    "go",
    "rb",
    "php",
    "pl",
    "lua",
    "swift",
    "sh",
    "bash",
    "zsh",
    "fish",
    "ps1",
    "bat",
    "sql",
    "css",
    "scss",
    "html",
    "htm",
    "svg",
    "vue",
    "diff",
    "patch",
    "tex",
    "rst",
    "org",
    "srt",
    "vtt",
    "gitignore",
    "dockerfile",
    "makefile",
];

fn extension(name: &str) -> String {
    let lower = name.to_lowercase();
    match lower.rsplit_once('.') {
        Some((_, extension)) => extension.to_owned(),
        // Files like `Makefile` and `Dockerfile` have no extension.
        None => lower,
    }
}

/// OpenDocument text documents and templates, and Word files (D-088).
/// Never served inline: shown rendered, or downloaded.
const DOCUMENTS: &[&str] = &["odt", "ott", "docx"];

/// OpenDocument spreadsheets and templates, and Excel workbooks (D-089).
/// Never served inline: shown rendered, or downloaded.
const SPREADSHEETS: &[&str] = &["ods", "ots", "xlsx"];

/// OpenDocument presentations and templates, and PowerPoint files
/// (D-090). Never served inline: shown rendered, or downloaded.
const PRESENTATIONS: &[&str] = &["odp", "otp", "pptx"];

/// Extensions the server makes thumbnails of (D-030).
const THUMBNAILS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];

/// Whether the server makes thumbnails of a file called `name`.
pub fn has_thumbnail(name: &str) -> bool {
    THUMBNAILS.contains(&extension(name).as_str())
}

/// The viewer for a file called `name`.
pub fn preview_kind(name: &str) -> PreviewKind {
    let extension = extension(name);
    if let Some((_, kind, _)) = TYPES.iter().find(|(known, _, _)| *known == extension) {
        return *kind;
    }
    if TEXT.contains(&extension.as_str()) {
        return PreviewKind::Text;
    }
    if DOCUMENTS.contains(&extension.as_str()) {
        return PreviewKind::Document;
    }
    if SPREADSHEETS.contains(&extension.as_str()) {
        return PreviewKind::Spreadsheet;
    }
    if PRESENTATIONS.contains(&extension.as_str()) {
        return PreviewKind::Slides;
    }
    PreviewKind::None
}

/// How the text of a file is read for content search (D-091).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexedText {
    /// Text, Markdown, CSV, JSON and source code: read as it is.
    Plain,
    /// HTML, XML and SVG: read without their tags.
    Markup,
    /// Office files: their words unpacked (D-092).
    Office(OfficeText),
    /// PDF files: the text their pages show (D-094).
    Pdf,
}

/// The kind of office file whose words are indexed (D-092).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfficeText {
    /// OpenDocument text, spreadsheets, presentations and their
    /// templates.
    OpenDocument,
    /// `.docx`.
    Word,
    /// `.xlsx`.
    Excel,
    /// `.pptx`.
    PowerPoint,
}

/// Text formats read without their tags.
const MARKUP: &[&str] = &["html", "htm", "xml", "svg", "vue"];

/// How the text of a file called `name` is indexed, if it is: the
/// formats shown as text and Markdown (D-091), the office files shown as
/// documents, spreadsheets and slides (D-092), and PDFs (D-094).
#[must_use]
pub fn indexed_text(name: &str) -> Option<IndexedText> {
    let extension = extension(name);
    if extension == "pdf" {
        return Some(IndexedText::Pdf);
    }
    if MARKUP.contains(&extension.as_str()) {
        return Some(IndexedText::Markup);
    }
    let office = match extension.as_str() {
        "docx" => Some(OfficeText::Word),
        "xlsx" => Some(OfficeText::Excel),
        "pptx" => Some(OfficeText::PowerPoint),
        other
            if DOCUMENTS.contains(&other)
                || SPREADSHEETS.contains(&other)
                || PRESENTATIONS.contains(&other) =>
        {
            Some(OfficeText::OpenDocument)
        }
        _ => None,
    };
    if let Some(office) = office {
        return Some(IndexedText::Office(office));
    }
    (TEXT.contains(&extension.as_str()) || preview_kind(name) == PreviewKind::Markdown)
        .then_some(IndexedText::Plain)
}

/// The `Content-Type` the `view` endpoint serves a file called `name` with,
/// or `None` if it serves it only as a download.
pub fn inline_type(name: &str) -> Option<&'static str> {
    let extension = extension(name);
    if let Some((_, _, media_type)) = TYPES.iter().find(|(known, _, _)| *known == extension) {
        return Some(media_type);
    }
    TEXT.contains(&extension.as_str())
        .then_some("text/plain; charset=utf-8")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_formats_are_indexed() {
        assert_eq!(indexed_text("Notes.TXT"), Some(IndexedText::Plain));
        assert_eq!(indexed_text("read.md"), Some(IndexedText::Plain));
        assert_eq!(indexed_text("data.csv"), Some(IndexedText::Plain));
        assert_eq!(indexed_text("main.rs"), Some(IndexedText::Plain));
        assert_eq!(indexed_text("Makefile"), Some(IndexedText::Plain));
        assert_eq!(indexed_text("page.html"), Some(IndexedText::Markup));
        assert_eq!(indexed_text("Logo.svg"), Some(IndexedText::Markup));
        assert_eq!(indexed_text("photo.jpg"), None);
        assert_eq!(indexed_text("report.PDF"), Some(IndexedText::Pdf));
        for (name, kind) in [
            ("report.odt", OfficeText::OpenDocument),
            ("Sums.OTS", OfficeText::OpenDocument),
            ("deck.odp", OfficeText::OpenDocument),
            ("letter.docx", OfficeText::Word),
            ("budget.xlsx", OfficeText::Excel),
            ("talk.pptx", OfficeText::PowerPoint),
        ] {
            assert_eq!(
                indexed_text(name),
                Some(IndexedText::Office(kind)),
                "{name}"
            );
        }
    }

    #[test]
    fn kinds_and_types() {
        assert_eq!(preview_kind("Photo.JPG"), PreviewKind::Image);
        assert_eq!(inline_type("Photo.JPG"), Some("image/jpeg"));
        assert_eq!(preview_kind("notes.md"), PreviewKind::Markdown);
        assert_eq!(preview_kind("main.rs"), PreviewKind::Text);
        assert_eq!(preview_kind("Makefile"), PreviewKind::Text);
        assert_eq!(preview_kind("song.flac"), PreviewKind::Audio);
        assert_eq!(preview_kind("clip.webm"), PreviewKind::Video);
        assert_eq!(preview_kind("archive.zip"), PreviewKind::None);
        assert_eq!(preview_kind("Plan.ODT"), PreviewKind::Document);
        assert_eq!(preview_kind("Plan.docx"), PreviewKind::Document);
        assert_eq!(preview_kind("Sums.ODS"), PreviewKind::Spreadsheet);
        assert_eq!(preview_kind("Sums.xlsx"), PreviewKind::Spreadsheet);
        assert_eq!(preview_kind("Talk.ODP"), PreviewKind::Slides);
        assert_eq!(preview_kind("Talk.pptx"), PreviewKind::Slides);
        assert_eq!(
            inline_type("Plan.ODT"),
            None,
            "documents are never served inline"
        );
        assert_eq!(inline_type("archive.zip"), None);
        assert_eq!(preview_kind("no-extension"), PreviewKind::None);
    }

    #[test]
    fn active_content_is_only_ever_text() {
        for name in ["page.html", "page.htm", "drawing.svg", "x.xml"] {
            assert_eq!(preview_kind(name), PreviewKind::Text, "{name}");
            assert_eq!(
                inline_type(name),
                Some("text/plain; charset=utf-8"),
                "{name}"
            );
        }
    }

    #[test]
    fn thumbnails_only_for_decodable_images() {
        use super::has_thumbnail;
        assert!(has_thumbnail("Photo.JPG"));
        assert!(has_thumbnail("a.webp"));
        assert!(!has_thumbnail("logo.svg"), "SVG is text, never rendered");
        assert!(!has_thumbnail("a.avif"));
        assert!(!has_thumbnail("photo.png.txt"));
    }
}
