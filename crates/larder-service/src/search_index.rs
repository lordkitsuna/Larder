//! Indexing file contents for search (D-091): a batch of the queued
//! versions at a time, each read up to a limit, its text extracted and
//! handed to PostgreSQL's full-text search.

use std::collections::HashSet;
use std::sync::Arc;

use larder_core::IndexedText;
use larder_core::OfficeText;
use larder_db::ContentHit;
use larder_db::ContentText;
use larder_db::Database;
use larder_db::DatabaseError;
use larder_db::IndexFailure;
use larder_db::IndexOutcome;
use larder_db::QueuedVersion;
use larder_db::UserRecord;
use larder_odf::Limits;
use larder_odf::OdfError;
use larder_odf::OfficeFormat;
use larder_odf::office_text;
use larder_store::ChunkStore;

use crate::documents::DOCUMENT_PREVIEW_BYTES;
use crate::libraries::FilesError;
use crate::pdf_reader::MAX_PDF_BYTES;
use crate::pdf_reader::PdfFailure;
use crate::pdf_reader::ReadPdf;
use crate::search::MIN_SEARCH_LENGTH;

/// Versions taken from the queue at a time: their texts, up to 1 MiB
/// each, are held together.
const INDEX_BATCH: i64 = 32;

/// The most text indexed per file: the first 1 MiB (the owner,
/// 2026-12-29).
pub const MAX_INDEXED_TEXT: usize = 1 << 20;

/// The most bytes of a markup file read: tags take room, so more than the
/// text kept.
const MAX_MARKUP_READ: u64 = 4 << 20;

/// The longest content search, in characters: longer ones find nothing.
pub const MAX_SEARCH_TERM: usize = 1_000;

/// The most files with matching contents one search returns.
pub const CONTENT_SEARCH_LIMIT: usize = 50;

/// What one batch did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IndexReport {
    /// Versions read from the queue; all but the deferred ones are taken
    /// off it.
    pub taken: usize,
    /// Contents whose text was indexed.
    pub indexed: usize,
    /// Contents that couldn't be read or indexed, left out.
    pub failed: usize,
    /// Versions left queued as their reader couldn't run: tried again
    /// later.
    pub deferred: usize,
}

/// Indexes the next batch of queued versions, the newest first, in one
/// transaction. Versions already indexed, no longer a live file, in an
/// encrypted library or with no name of a text format are taken off the
/// queue unread; files that can't be read, whose text has too many words
/// even when shortened, or that the database refuses are left out and
/// logged, not tried again. A version queued again while the batch ran
/// stays queued. PDFs are read by `pdf`; without one they aren't text.
///
/// # Errors
/// The database failing; the batch is tried again later.
pub async fn index_queued(
    database: &Database,
    store: &Arc<ChunkStore>,
    pdf: Option<&dyn ReadPdf>,
) -> Result<IndexReport, DatabaseError> {
    // Turned off: files wait in the queue until it is on again.
    if !database.search_settings().await?.enabled {
        return Ok(IndexReport::default());
    }
    let queued = database.search_queue(INDEX_BATCH).await?;
    let mut report = IndexReport {
        taken: queued.len(),
        ..IndexReport::default()
    };
    let mut tickets = Vec::with_capacity(queued.len());
    let mut texts = Vec::new();
    let mut versions = Vec::new();
    let mut taken = HashSet::new();
    let mut failures = Vec::new();
    for version in &queued {
        let mut ticket = version.ticket;
        // Of the names its copies have, an office one first, then a PDF:
        // the bytes are a zip or a PDF, whatever another name says.
        let kind = version
            .names
            .iter()
            .filter_map(|name| larder_core::indexed_text(name))
            .filter(|kind| *kind != IndexedText::Pdf || pdf.is_some())
            .min_by_key(|kind| match kind {
                IndexedText::Office(_) => 0,
                IndexedText::Pdf => 1,
                IndexedText::Markup => 2,
                IndexedText::Plain => 3,
            });
        if version.indexed {
            // Taken off only if its text is still there when the batch
            // ends (maintenance may delete it meanwhile).
            ticket.known = Some(version.content_hash);
        } else if let Some(kind) = kind
            && taken.insert(version.content_hash)
        {
            match read_text(database, store, pdf, version, kind).await {
                Ok(body) => {
                    texts.push(ContentText {
                        file_version_id: ticket.file_version_id,
                        content_hash: version.content_hash,
                        body,
                    });
                    versions.push(ticket.file_version_id);
                }
                Err(IndexError::Database(error)) => return Err(error),
                Err(IndexError::Unavailable(error)) => {
                    // Not the file's fault: it stays queued.
                    report.deferred += 1;
                    tracing::warn!(
                        "file version {} not indexed for search yet: {error}",
                        ticket.file_version_id
                    );
                    continue;
                }
                Err(IndexError::Read(error)) => {
                    report.failed += 1;
                    tracing::warn!(
                        "file version {} not indexed for search: {error}",
                        ticket.file_version_id
                    );
                    failures.push(IndexFailure {
                        file_version_id: ticket.file_version_id,
                        reason: error,
                    });
                }
            }
        }
        tickets.push(ticket);
    }
    // Read newest first, indexed oldest first: within the batch the newest
    // file is indexed last, so it comes first in results.
    texts.reverse();
    versions.reverse();
    let outcomes = database.index_contents(texts, &tickets, &failures).await?;
    for (outcome, version) in outcomes.into_iter().zip(versions) {
        match outcome {
            IndexOutcome::Indexed => report.indexed += 1,
            IndexOutcome::TooLong => {
                report.failed += 1;
                tracing::warn!("file version {version} not indexed for search: too many words");
            }
            IndexOutcome::Refused(why) => {
                report.failed += 1;
                tracing::warn!("file version {version} not indexed for search: {why}");
            }
        }
    }
    Ok(report)
}

/// Why a version wasn't indexed.
#[derive(Debug, thiserror::Error)]
enum IndexError {
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error("reading it failed: {0}")]
    Read(String),
    #[error("{0}")]
    Unavailable(String),
}

/// The text to index of `version`, of `kind`, PDFs read by `pdf`.
async fn read_text(
    database: &Database,
    store: &Arc<ChunkStore>,
    pdf: Option<&dyn ReadPdf>,
    version: &QueuedVersion,
    kind: IndexedText,
) -> Result<String, IndexError> {
    let size = u64::try_from(version.size).unwrap_or(u64::MAX);
    let read = match kind {
        IndexedText::Plain => u64::try_from(MAX_INDEXED_TEXT).unwrap_or(u64::MAX),
        IndexedText::Markup => MAX_MARKUP_READ,
        // Zipped: the whole file, if it is one the previews open.
        IndexedText::Office(_) if size > DOCUMENT_PREVIEW_BYTES => {
            return Err(IndexError::Read(format!(
                "{size} bytes, more than office files indexed ({DOCUMENT_PREVIEW_BYTES})"
            )));
        }
        IndexedText::Office(_) => size,
        IndexedText::Pdf if size > MAX_PDF_BYTES => {
            return Err(IndexError::Read(format!(
                "{size} bytes, more than PDF files indexed ({MAX_PDF_BYTES})"
            )));
        }
        IndexedText::Pdf => size,
    };
    let bytes = crate::downloads::read_version(
        database,
        Arc::clone(store),
        version.ticket.file_version_id,
        size,
        read,
    )
    .await
    .map_err(|error| match error {
        FilesError::Database(error) => IndexError::Database(error),
        other => IndexError::Read(other.to_string()),
    })?;
    if kind == IndexedText::Pdf {
        let Some(pdf) = pdf else {
            return Err(IndexError::Read("PDFs aren't read here".to_owned()));
        };
        let text = pdf.read(bytes).await.map_err(|failure| match failure {
            PdfFailure::File(why) => IndexError::Read(why),
            PdfFailure::Unavailable(why) => IndexError::Unavailable(why),
        })?;
        return Ok(clean_text(&text));
    }
    tokio::task::spawn_blocking(move || indexed_body(&bytes, kind))
        .await
        .map_err(|error| IndexError::Read(error.to_string()))?
        .map_err(IndexError::Read)
}

/// What an office file may unpack to while its words are read: less
/// than a preview may, as the indexer reads files nobody asked to see.
/// A part past `max_entry_size` is read that far (D-092).
fn office_limits() -> Limits {
    Limits {
        max_entry_size: 32 << 20,
        max_total_size: 64 << 20,
        ..Limits::default()
    }
}

/// The text indexed for `bytes`, of `kind`: UTF-8 (other bytes replaced),
/// tags left out of markup, the words of office files unpacked, control
/// characters but tabs and line ends left out, at most
/// [`MAX_INDEXED_TEXT`]. PDFs are read in a process of their own
/// ([`ReadPdf`]), not here.
///
/// # Errors
/// An office file that can't be read: not of its format, protected with
/// a password, or unpacking past the limits; a PDF.
pub fn indexed_body(bytes: &[u8], kind: IndexedText) -> Result<String, String> {
    let text = match kind {
        IndexedText::Plain => String::from_utf8_lossy(bytes).into_owned(),
        IndexedText::Markup => markup_text(&String::from_utf8_lossy(bytes)),
        IndexedText::Office(office) => {
            let format = match office {
                OfficeText::OpenDocument => OfficeFormat::OpenDocument,
                OfficeText::Word => OfficeFormat::Word,
                OfficeText::Excel => OfficeFormat::Excel,
                OfficeText::PowerPoint => OfficeFormat::PowerPoint,
            };
            office_text(bytes, format, MAX_INDEXED_TEXT, &office_limits())
                .map_err(|error: OdfError| error.to_string())?
        }
        IndexedText::Pdf => return Err("PDFs are read by a PDF reader".to_owned()),
    };
    Ok(clean_text(&text))
}

/// `text` without control characters but tabs and line ends, at most
/// [`MAX_INDEXED_TEXT`].
fn clean_text(text: &str) -> String {
    let mut body: String = text
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r'))
        .collect();
    cut(&mut body, MAX_INDEXED_TEXT);
    body
}

/// Cuts `text` to at most `bytes`, at a character's start.
fn cut(text: &mut String, bytes: usize) {
    text.truncate(text.floor_char_boundary(bytes));
}

/// The text of HTML or XML `markup`: tags, comments and the contents of
/// `script` and `style` left out, the common character references read.
/// One pass, so a hostile file costs no more than its length.
fn markup_text(markup: &str) -> String {
    let mut out = String::with_capacity(markup.len() / 2);
    let mut rest = markup;
    while let Some(start) = rest.find(['<', '&']) {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        if rest.starts_with('&') {
            let reference = character_reference(rest);
            match reference.character {
                Some(character) => out.push(character),
                None => out.push('&'),
            }
            rest = &rest[reference.length..];
            continue;
        }
        if let Some(after) = rest.strip_prefix("<!--") {
            rest = after.find("-->").map_or("", |end| &after[end + 3..]);
            continue;
        }
        if let Some(after) = rest.strip_prefix("<![CDATA[") {
            // Text as it is, up to its end.
            let end = after.find("]]>").unwrap_or(after.len());
            out.push_str(&after[..end]);
            rest = after.get(end + 3..).unwrap_or("");
            continue;
        }
        let Some(end) = rest.find('>') else {
            // An unclosed tag: the rest is inside it.
            rest = "";
            break;
        };
        let tag = &rest[1..end];
        rest = &rest[end + 1..];
        let name: String = tag
            .strip_prefix('/')
            .unwrap_or(tag)
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase();
        if !tag.starts_with('/')
            && matches!(name.as_str(), "script" | "style")
            && !tag.ends_with('/')
        {
            // Up to the closing tag, whatever is inside.
            let close = format!("</{name}");
            rest = find_ignoring_case(rest, &close).map_or("", |at| {
                let after = &rest[at..];
                after.find('>').map_or("", |end| &after[end + 1..])
            });
        }
        // Other tags separate words; these sit inside them.
        if !INLINE_TAGS.contains(&name.as_str()) {
            out.push(' ');
        }
    }
    out.push_str(rest);
    out
}

/// HTML tags that can sit inside a word: they don't separate words.
const INLINE_TAGS: &[&str] = &[
    "a", "abbr", "b", "bdi", "bdo", "cite", "code", "data", "del", "dfn", "em", "font", "i", "ins",
    "kbd", "mark", "q", "s", "samp", "small", "span", "strong", "sub", "sup", "time", "tt", "u",
    "var", "wbr",
];

/// Where `needle` (ASCII) starts in `haystack`, ignoring ASCII case.
fn find_ignoring_case(haystack: &str, needle: &str) -> Option<usize> {
    let needle = needle.as_bytes();
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
}

/// A character reference read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Reference {
    /// The character it stands for; `None` if it isn't one Larder reads
    /// (then the `&` is text).
    character: Option<char>,
    /// The bytes it takes: 1 for a stray `&`.
    length: usize,
}

/// The character reference at the start of `reference` (which starts
/// with `&`).
fn character_reference(reference: &str) -> Reference {
    const STRAY: Reference = Reference {
        character: None,
        length: 1,
    };
    // References are short: looking further would make a file of `&`s
    // slow, and a longer one is text with a stray `&`.
    let Some(end) = reference
        .bytes()
        .skip(1)
        .take(11)
        .position(|byte| byte == b';')
    else {
        return STRAY;
    };
    let name = &reference[1..=end];
    let character = match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        _ => name.strip_prefix('#').and_then(|number| {
            let value = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => number.parse().ok(),
            };
            value.and_then(char::from_u32)
        }),
    };
    match character {
        Some(_) => Reference {
            character,
            length: end + 2,
        },
        None => STRAY,
    }
}

/// Files `user` can open whose contents match `term` (words, "phrases",
/// `or`, `-word`), at most [`CONTENT_SEARCH_LIMIT`], the newest first.
/// Encrypted libraries are never indexed.
///
/// # Errors
/// The database failing.
pub async fn search_contents(
    database: &Database,
    user: &UserRecord,
    term: &str,
) -> Result<Vec<ContentHit>, FilesError> {
    let term = term.trim();
    let length = term.chars().count();
    if !(MIN_SEARCH_LENGTH..=MAX_SEARCH_TERM).contains(&length) {
        return Ok(Vec::new());
    }
    let limit = i64::try_from(CONTENT_SEARCH_LIMIT).unwrap_or(i64::MAX);
    Ok(database.search_contents(user.id, term, limit).await?)
}

/// A piece of a snippet: text, and whether it is a match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetPart {
    /// The text, as in the file.
    pub text: String,
    /// It is one of the words searched for.
    pub matched: bool,
}

/// The pieces of the snippet of a [`ContentHit`], its matches marked.
#[must_use]
pub fn snippet_parts(snippet: &str) -> Vec<SnippetPart> {
    let mut parts = Vec::new();
    let mut matched = false;
    let mut text = String::new();
    for character in snippet.chars() {
        let starts = character == larder_db::MATCH_START;
        if starts || character == larder_db::MATCH_END {
            if !text.is_empty() {
                parts.push(SnippetPart {
                    text: std::mem::take(&mut text),
                    matched,
                });
            }
            matched = starts;
        } else {
            text.push(character);
        }
    }
    if !text.is_empty() {
        parts.push(SnippetPart { text, matched });
    }
    parts
}

/// Whether file contents are searched on this server (D-093).
///
/// # Errors
/// The database failing.
pub async fn content_search_enabled(database: &Database) -> Result<bool, DatabaseError> {
    Ok(database.search_settings().await?.enabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_split_at_their_marks() {
        let parts = snippet_parts("a \u{1}tea\u{2} b \u{1}cup\u{2}");
        let pieces: Vec<(&str, bool)> = parts
            .iter()
            .map(|part| (part.text.as_str(), part.matched))
            .collect();
        assert_eq!(
            pieces,
            [("a ", false), ("tea", true), (" b ", false), ("cup", true)]
        );
    }

    #[test]
    fn markup_keeps_its_text() {
        let text = markup_text(
            "<html><head><title>Tea</title><style>p { color: red }</style><SCRIPT>let secret = 1;</script></head>\
             <body><!-- hidden --><p>Fish &amp; chips&#33; caf&eacute; &#x263A;</p><br/>end</body></html>",
        );
        let words: Vec<&str> = text.split_whitespace().collect();
        assert_eq!(
            words,
            ["Tea", "Fish", "&", "chips!", "caf&eacute;", "☺", "end"],
            "{text:?}"
        );
        let text = markup_text("<p>W<b>or</b>d <![CDATA[a > b]]> c<br>d</p>");
        let words: Vec<&str> = text.split_whitespace().collect();
        assert_eq!(words, ["Word", "a", ">", "b", "c", "d"], "{text:?}");
    }

    #[test]
    fn hostile_markup_ends() {
        assert_eq!(markup_text("a <b"), "a ");
        assert_eq!(markup_text("a <!-- b").trim(), "a");
        assert_eq!(markup_text("<script>never closed").trim(), "");
        assert_eq!(
            markup_text("&#xFFFFFFFF; &#; & x").trim(),
            "&#xFFFFFFFF; &#; & x"
        );
        // Linear: a long run of `<` or `&` is quick.
        let started = std::time::Instant::now();
        let _ = markup_text(&"<a>&".repeat(1 << 20));
        let _ = markup_text(&"<script>".repeat(1 << 18));
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }

    #[test]
    fn bodies_are_clean_and_bounded() {
        let body = indexed_body(b"a\x00b\x01c\td\ne\xff", IndexedText::Plain).expect("text reads");
        assert_eq!(body, "abc\td\ne\u{fffd}");
        let long = "é".repeat(MAX_INDEXED_TEXT);
        let body = indexed_body(long.as_bytes(), IndexedText::Plain).expect("text reads");
        assert!(body.len() <= MAX_INDEXED_TEXT && body.len() > MAX_INDEXED_TEXT - 2);
    }
}
