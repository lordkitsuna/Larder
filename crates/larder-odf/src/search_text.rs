//! The words of office files, for content search (D-092): OpenDocument
//! text, spreadsheets and presentations, Word, Excel and PowerPoint.
//!
//! Only the parts holding words are unpacked, each at most once and only
//! its start if it is large, all of them within [`Limits`]. The parts are
//! read as a stream of XML events, not built into trees (relationships,
//! which are small, are), and reading stops once the text wanted is
//! full.

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::HashSet;
use std::io::Cursor;

use quick_xml::NsReader;
use quick_xml::XmlVersion;
use quick_xml::events::BytesStart;
use quick_xml::events::Event;
use quick_xml::name::NamespaceResolver;
use quick_xml::name::ResolveResult;
use zip::ZipArchive;

use crate::Limits;
use crate::OdfError;
use crate::namespace::DC;
use crate::namespace::OFFICE;
use crate::namespace::SVG;
use crate::namespace::TEXT;
use crate::ooxml::A;
use crate::ooxml::MC;
use crate::ooxml::MainPart;
use crate::ooxml::R;
use crate::ooxml::Relationship;
use crate::ooxml::package_relationships;
use crate::package::Package;
use crate::package::check_open_document;
use crate::package::entry_start;
use crate::package::open_archive;

/// The kind of office file to read the words of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfficeFormat {
    /// Any OpenDocument file: `.odt`, `.ods`, `.odp` and their templates.
    OpenDocument,
    /// `.docx`.
    Word,
    /// `.xlsx`.
    Excel,
    /// `.pptx`.
    PowerPoint,
}

/// The most parts of one file unpacked: slides, their relationships and
/// notes, sheets, headers.
const MAX_PARTS: usize = 4_096;

/// The most shared strings of a workbook kept: a cell naming one past
/// them has no words.
const MAX_SHARED_STRINGS: usize = 1 << 20;

/// WordprocessingML, as Word writes it and as ISO 29500 Strict names it.
const W: [&str; 2] = [
    "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    "http://purl.oclc.org/ooxml/wordprocessingml/main",
];

/// SpreadsheetML.
const S: [&str; 2] = [
    "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
    "http://purl.oclc.org/ooxml/spreadsheetml/main",
];

/// PresentationML.
const P: [&str; 2] = [
    "http://schemas.openxmlformats.org/presentationml/2006/main",
    "http://purl.oclc.org/ooxml/presentationml/main",
];

/// The words of the office file `bytes`, of `format`, at most
/// `max_text` bytes of them: paragraphs on lines of their own, cells
/// apart. Unpacked within `limits`: a part larger than one entry may be
/// is read as far as that, and once the parts together reach the total,
/// the words read so far are the file's.
///
/// A part that turns out malformed partway gives the words before the
/// fault. Hidden sheets and slides are read too: their words are in the
/// file whoever opens it.
///
/// # Errors
/// Not a zip, not of `format` (no main part), protected with a password,
/// or past `limits` before any words were read.
pub fn office_text(
    bytes: &[u8],
    format: OfficeFormat,
    max_text: usize,
    limits: &Limits,
) -> Result<String, OdfError> {
    let mut parts = Parts::open(bytes, limits)?;
    let mut text = Text::new(max_text);
    match format {
        OfficeFormat::OpenDocument => {
            check_open_document(&mut parts.archive, limits)?;
            let content = parts
                .part("content.xml")?
                .ok_or(OdfError::MissingPart("content"))?;
            walk(content, &mut OpenDocumentWords::default(), &mut text);
        }
        OfficeFormat::Word => word(&mut parts, &mut text)?,
        OfficeFormat::Excel => excel(&mut parts, &mut text)?,
        OfficeFormat::PowerPoint => powerpoint(&mut parts, &mut text)?,
    }
    if parts.exhausted && text.out.is_empty() {
        return Err(OdfError::TooLarge("the parts unpack too large"));
    }
    Ok(text.out)
}

/// The parts of a zip unpacked so far, the zip open once.
struct Parts<'a> {
    archive: ZipArchive<Cursor<&'a [u8]>>,
    limits: &'a Limits,
    /// The parts unpacked, for the relationship readers.
    package: Package,
    /// Parts looked for and not there: a miss costs a scan of the zip.
    missing: HashSet<String>,
    /// Parts already read for words: one named many times is read once.
    walked: HashSet<String>,
    /// Bytes unpacked, all parts together.
    unpacked: u64,
    /// The total or the count of parts was reached: no more are read.
    exhausted: bool,
}

impl<'a> Parts<'a> {
    fn open(bytes: &'a [u8], limits: &'a Limits) -> Result<Self, OdfError> {
        Ok(Self {
            archive: open_archive(bytes, limits)?,
            limits,
            package: Package::default(),
            missing: HashSet::new(),
            walked: HashSet::new(),
            unpacked: 0,
            exhausted: false,
        })
    }

    /// Unpacks the start of `path`, as much as the limits leave, unless
    /// it is unpacked already; whether it is there to read.
    fn load(&mut self, path: &str) -> Result<bool, OdfError> {
        if self.package.get(path).is_some() {
            return Ok(true);
        }
        if self.exhausted || self.missing.contains(path) {
            return Ok(false);
        }
        let left = self.limits.max_total_size.saturating_sub(self.unpacked);
        if left == 0 || self.package.entries().len() >= MAX_PARTS {
            self.exhausted = true;
            return Ok(false);
        }
        let Some(data) = entry_start(
            &mut self.archive,
            path,
            left.min(self.limits.max_entry_size),
        )?
        else {
            self.missing.insert(path.to_owned());
            return Ok(false);
        };
        self.unpacked = self
            .unpacked
            .saturating_add(u64::try_from(data.len()).unwrap_or(u64::MAX));
        self.package.set(path, data);
        Ok(true)
    }

    /// The part at `path`, unpacked; `None` if it isn't there or no more
    /// may be unpacked.
    fn part(&mut self, path: &str) -> Result<Option<&[u8]>, OdfError> {
        Ok(if self.load(path)? {
            self.package.get(path)
        } else {
            None
        })
    }

    /// The part at `path` to read for words: `None` if it was read
    /// already, or isn't there.
    fn unread(&mut self, path: &str) -> Result<Option<&[u8]>, OdfError> {
        if !self.walked.insert(path.to_owned()) {
            return Ok(None);
        }
        self.part(path)
    }

    /// The relationships of the part at `path`. None if their part is
    /// missing, or too large or malformed to read: the words they lead
    /// to are then left out, not the file.
    fn relationships(&mut self, path: &str) -> Result<HashMap<String, Relationship>, OdfError> {
        let (folder, name) = match path.rsplit_once('/') {
            Some((folder, name)) => (format!("{folder}/"), name),
            None => (String::new(), path),
        };
        let rels = format!("{folder}_rels/{name}.rels");
        if !self.load(&rels)? {
            return Ok(HashMap::new());
        }
        Ok(package_relationships(&self.package, &rels, &folder, self.limits).unwrap_or_default())
    }

    /// The main part and its relationships; `fallback` where the package
    /// names none (of several, the one with the first id).
    ///
    /// # Errors
    /// The main part isn't there: the zip isn't of its format.
    fn main(&mut self, fallback: &str) -> Result<MainPart, OdfError> {
        let mut named: Vec<(String, String)> = self
            .relationships("")?
            .into_iter()
            .filter(|(_, relationship)| {
                !relationship.external && relationship.kind.ends_with("/officeDocument")
            })
            .map(|(id, relationship)| (id, relationship.target))
            .collect();
        named.sort_unstable();
        let path = named
            .into_iter()
            .next()
            .map_or_else(|| fallback.to_owned(), |(_, target)| target);
        if !self.load(&path)? {
            return Err(OdfError::MissingPart("main part"));
        }
        let folder = path
            .rsplit_once('/')
            .map_or(String::new(), |(folder, _)| format!("{folder}/"));
        let relationships = self.relationships(&path)?;
        Ok(MainPart {
            path,
            folder,
            relationships,
        })
    }
}

/// The words of a Word file: the body, then headers, footers, notes and
/// comments.
fn word(parts: &mut Parts<'_>, text: &mut Text) -> Result<(), OdfError> {
    let main = parts.main("word/document.xml")?;
    let mut more: Vec<&str> = main
        .relationships
        .values()
        .filter(|relationship| {
            !relationship.external
                && ["/header", "/footer", "/footnotes", "/endnotes", "/comments"]
                    .iter()
                    .any(|kind| relationship.kind.ends_with(kind))
        })
        .map(|relationship| relationship.target.as_str())
        .collect();
    more.sort_unstable();
    for path in std::iter::once(main.path.as_str()).chain(more) {
        if text.is_full() {
            break;
        }
        if let Some(part) = parts.unread(path)? {
            walk(part, &mut WordWords::default(), text);
        }
    }
    Ok(())
}

/// The words of a workbook: each sheet's name, then its cells row by
/// row, shared strings put in their cells.
fn excel(parts: &mut Parts<'_>, text: &mut Text) -> Result<(), OdfError> {
    let main = parts.main("xl/workbook.xml")?;
    let mut sheets = Sheets::default();
    if let Some(workbook) = parts.part(&main.path)? {
        walk(workbook, &mut sheets, &mut Text::unlimited());
    }
    let mut shared = SharedStrings::default();
    let shared_path = main.part_of("/sharedStrings", "sharedStrings.xml");
    if let Some(part) = parts.part(&shared_path)? {
        walk(part, &mut shared, &mut Text::unlimited());
    }
    for sheet in sheets.found {
        if text.is_full() {
            break;
        }
        let Some(relationship) = main.relationships.get(&sheet.id) else {
            continue;
        };
        if relationship.external || !relationship.kind.ends_with("/worksheet") {
            continue;
        }
        let Some(part) = parts.unread(&relationship.target)? else {
            continue;
        };
        text.push(&sheet.name);
        text.separate('\n');
        let mut cells = SheetWords {
            shared: &shared,
            shared_cell: false,
            value: None,
            inline: 0,
            phonetic: 0,
        };
        walk(part, &mut cells, text);
        text.separate('\n');
    }
    Ok(())
}

/// The words of a presentation: each slide in order, then its notes.
fn powerpoint(parts: &mut Parts<'_>, text: &mut Text) -> Result<(), OdfError> {
    let main = parts.main("ppt/presentation.xml")?;
    let mut order = SlideOrder::default();
    if let Some(presentation) = parts.part(&main.path)? {
        walk(presentation, &mut order, &mut Text::unlimited());
    }
    for id in order.ids {
        if text.is_full() {
            break;
        }
        let Some(relationship) = main.relationships.get(&id) else {
            continue;
        };
        if relationship.external || !relationship.kind.ends_with("/slide") {
            continue;
        }
        let slide = relationship.target.clone();
        let Some(part) = parts.unread(&slide)? else {
            continue;
        };
        walk(part, &mut DrawingWords::default(), text);
        let notes = parts
            .relationships(&slide)?
            .into_values()
            .find(|relationship| {
                !relationship.external && relationship.kind.ends_with("/notesSlide")
            });
        if let Some(notes) = notes
            && let Some(part) = parts.unread(&notes.target)?
        {
            walk(part, &mut DrawingWords::default(), text);
        }
    }
    Ok(())
}

/// The text gathered, up to its limit.
struct Text {
    out: String,
    max: usize,
}

impl Text {
    fn new(max: usize) -> Self {
        Self {
            out: String::new(),
            max,
        }
    }

    /// For walks that gather no words, only names and ids.
    fn unlimited() -> Self {
        Self::new(usize::MAX)
    }

    fn is_full(&self) -> bool {
        self.out.len() >= self.max
    }

    /// Adds `words`, as much of them as fits.
    fn push(&mut self, words: &str) {
        let room = self.max.saturating_sub(self.out.len());
        if words.len() <= room {
            self.out.push_str(words);
        } else {
            self.out.push_str(&words[..words.floor_char_boundary(room)]);
            // Cut: nothing after it, or the text would skip words.
            self.max = self.out.len();
        }
    }

    /// Ends a word, cell or line with `separator`, unless the text is
    /// empty or already ends with white space (a line end over a tab).
    fn separate(&mut self, separator: char) {
        match self.out.chars().next_back() {
            None | Some('\n') => {}
            Some(last) if last.is_whitespace() && separator != '\n' => {}
            Some(last) if last.is_whitespace() => {
                self.out.pop();
                self.push("\n");
            }
            Some(_) => {
                let mut buffer = [0; 4];
                self.push(separator.encode_utf8(&mut buffer));
            }
        }
    }
}

/// An element's name: its namespace and local name.
#[derive(Debug, Clone, Copy)]
struct Name<'a> {
    namespace: &'a str,
    local: &'a str,
}

impl Name<'_> {
    fn is(&self, namespaces: &[&str], local: &str) -> bool {
        self.local == local && namespaces.contains(&self.namespace)
    }
}

/// An element as it opens, its attributes read in its namespace scope.
struct Opened<'a, 'e> {
    element: &'a BytesStart<'e>,
    resolver: &'a NamespaceResolver,
}

impl Opened<'_, '_> {
    /// The value of the attribute `local`: in no namespace if
    /// `namespaces` is empty, else in one of them (as `r:id`).
    fn attribute(&self, namespaces: &[&str], local: &str) -> Option<String> {
        self.element
            .attributes()
            // A malformed attribute ends the search: the part is
            // malformed, and the reader stops at it soon.
            .map_while(Result::ok)
            .find(|each| {
                if each.key.as_namespace_binding().is_some() {
                    return false;
                }
                let (namespace, name) = self.resolver.resolve_attribute(each.key);
                let wanted = match namespace {
                    ResolveResult::Bound(namespace) => namespaces.contains(&namespace.0),
                    ResolveResult::Unbound => namespaces.is_empty(),
                    ResolveResult::Unknown(_) => false,
                };
                wanted && name.as_ref() == local
            })
            // A value with a reference that isn't predefined: no value.
            .and_then(|each| each.normalized_value(XmlVersion::Implicit1_0).ok())
            .map(Cow::into_owned)
    }
}

/// What a format makes of the events of one part.
trait Words {
    fn open(&mut self, name: Name<'_>, opened: &Opened<'_, '_>, text: &mut Text);
    fn close(&mut self, name: Name<'_>, text: &mut Text);
    fn text(&mut self, words: &str, text: &mut Text);
}

/// Reads `part` as XML into `words`, until it ends, turns out malformed
/// or `text` is full.
fn walk(part: &[u8], words: &mut impl Words, text: &mut Text) {
    let part = String::from_utf8_lossy(part);
    let mut reader = NsReader::from_str(&part);
    let config = reader.config_mut();
    config.expand_empty_elements = false;
    config.trim_text_start = false;
    config.trim_text_end = false;
    // A malformed part gives the words before the fault.
    while let Ok(event) = reader.read_event() {
        let resolver = reader.resolver();
        let (namespace, event) = resolver.resolve_event(event);
        let namespace = match namespace {
            ResolveResult::Bound(namespace) => namespace.0,
            ResolveResult::Unbound | ResolveResult::Unknown(_) => "",
        };
        match event {
            Event::Start(start) => {
                let local = start.local_name();
                let opened = Opened {
                    element: &start,
                    resolver,
                };
                words.open(name_of(namespace, local.as_ref()), &opened, text);
            }
            Event::Empty(start) => {
                let local = start.local_name();
                let name = name_of(namespace, local.as_ref());
                let opened = Opened {
                    element: &start,
                    resolver,
                };
                words.open(name, &opened, text);
                words.close(name, text);
            }
            Event::End(end) => {
                let local = end.local_name();
                words.close(name_of(namespace, local.as_ref()), text);
            }
            Event::Text(content) => words.text(&content.xml10_content(), text),
            Event::CData(content) => words.text(&content.xml10_content(), text),
            Event::GeneralRef(reference) => {
                let resolved = if reference.is_char_ref() {
                    // Not a character: no words.
                    reference.resolve_char_ref().ok().flatten()
                } else {
                    quick_xml::escape::resolve_predefined_entity(&reference.xml10_content())
                        .and_then(|entity| entity.chars().next())
                };
                if let Some(character) = resolved {
                    let mut buffer = [0; 4];
                    words.text(character.encode_utf8(&mut buffer), text);
                }
            }
            Event::Eof => break,
            Event::Comment(_) | Event::PI(_) | Event::Decl(_) | Event::DocType(_) => {}
        }
        if text.is_full() {
            break;
        }
    }
}

fn name_of<'a>(namespace: &'a str, local: &'a str) -> Name<'a> {
    Name { namespace, local }
}

/// OpenDocument `content.xml`: the text of paragraphs and headings,
/// wherever they are (tables, frames, notes, comments), each apart. Not
/// deleted text kept for tracked changes, a comment's author and date,
/// a note's number, or a shape's title and description.
#[derive(Default)]
struct OpenDocumentWords {
    paragraphs: usize,
    skipped: usize,
}

impl OpenDocumentWords {
    fn is_skipped(name: Name<'_>) -> bool {
        name.is(&[TEXT], "tracked-changes")
            || name.is(&[TEXT], "note-citation")
            || name.namespace == DC
            || name.is(&[SVG], "title")
            || name.is(&[SVG], "desc")
    }
}

impl Words for OpenDocumentWords {
    fn open(&mut self, name: Name<'_>, _: &Opened<'_, '_>, text: &mut Text) {
        if Self::is_skipped(name) {
            self.skipped += 1;
        } else if name.is(&[TEXT], "p") || name.is(&[TEXT], "h") {
            self.paragraphs += 1;
            // A paragraph inside another (a note, a comment, a frame)
            // isn't the same words.
            text.separate('\n');
        } else if self.paragraphs > 0 && self.skipped == 0 && name.namespace == TEXT {
            match name.local {
                // One space, whatever `text:c` says: a word gap.
                "s" => text.push(" "),
                "tab" => text.push("\t"),
                "line-break" => text.push("\n"),
                _ => {}
            }
        }
    }

    fn close(&mut self, name: Name<'_>, text: &mut Text) {
        if Self::is_skipped(name) {
            self.skipped = self.skipped.saturating_sub(1);
        } else if name.is(&[TEXT], "p") || name.is(&[TEXT], "h") {
            self.paragraphs = self.paragraphs.saturating_sub(1);
            if self.skipped == 0 {
                text.separate('\n');
            }
        } else if name.is(&[OFFICE], "annotation") && self.skipped == 0 {
            text.separate('\n');
        }
    }

    fn text(&mut self, words: &str, text: &mut Text) {
        if self.paragraphs > 0 && self.skipped == 0 {
            text.push(words);
        }
    }
}

/// A Word part: the text of runs, tabs and breaks in runs, each
/// paragraph apart (text boxes sit inside runs), without the fallback
/// copies of `mc:AlternateContent`.
#[derive(Default)]
struct WordWords {
    runs: usize,
    texts: usize,
    skipped: usize,
}

impl Words for WordWords {
    fn open(&mut self, name: Name<'_>, _: &Opened<'_, '_>, text: &mut Text) {
        if name.is(&[MC], "Fallback") {
            self.skipped += 1;
        } else if name.is(&W, "p") && self.skipped == 0 {
            text.separate('\n');
        } else if name.is(&W, "r") {
            self.runs += 1;
        } else if name.is(&W, "t") {
            self.texts += 1;
        } else if self.runs > 0 && self.skipped == 0 {
            if name.is(&W, "tab") {
                text.push("\t");
            } else if name.is(&W, "br") || name.is(&W, "cr") {
                text.push("\n");
            }
        }
    }

    fn close(&mut self, name: Name<'_>, text: &mut Text) {
        if name.is(&[MC], "Fallback") {
            self.skipped = self.skipped.saturating_sub(1);
        } else if name.is(&W, "r") {
            self.runs = self.runs.saturating_sub(1);
        } else if name.is(&W, "t") {
            self.texts = self.texts.saturating_sub(1);
        } else if name.is(&W, "p") && self.skipped == 0 {
            text.separate('\n');
        }
    }

    fn text(&mut self, words: &str, text: &mut Text) {
        if self.texts > 0 && self.skipped == 0 {
            text.push(words);
        }
    }
}

/// DrawingML text, as on slides and notes: each paragraph apart, without
/// the fallback copies of `mc:AlternateContent`, or slide numbers and
/// dates filled in by fields.
#[derive(Default)]
struct DrawingWords {
    texts: usize,
    skipped: usize,
    /// For each field open, whether it was skipped.
    fields: Vec<bool>,
}

impl Words for DrawingWords {
    fn open(&mut self, name: Name<'_>, opened: &Opened<'_, '_>, text: &mut Text) {
        if name.is(&[MC], "Fallback") {
            self.skipped += 1;
        } else if name.is(&A, "fld") {
            let kind = opened.attribute(&[], "type").unwrap_or_default();
            let filled_in = kind == "slidenum" || kind.starts_with("datetime");
            if filled_in {
                self.skipped += 1;
            }
            self.fields.push(filled_in);
        } else if name.is(&A, "p") && self.skipped == 0 {
            text.separate('\n');
        } else if name.is(&A, "t") {
            self.texts += 1;
        } else if name.is(&A, "br") && self.skipped == 0 {
            text.separate('\n');
        }
    }

    fn close(&mut self, name: Name<'_>, text: &mut Text) {
        if name.is(&[MC], "Fallback") {
            self.skipped = self.skipped.saturating_sub(1);
        } else if name.is(&A, "fld") {
            if self.fields.pop() == Some(true) {
                self.skipped = self.skipped.saturating_sub(1);
            }
        } else if name.is(&A, "t") {
            self.texts = self.texts.saturating_sub(1);
        } else if name.is(&A, "p") && self.skipped == 0 {
            text.separate('\n');
        }
    }

    fn text(&mut self, words: &str, text: &mut Text) {
        if self.texts > 0 && self.skipped == 0 {
            text.push(words);
        }
    }
}

/// A workbook's shared strings, in order, without phonetic readings: one
/// string, and where each ends in it, so a part of many empty strings
/// costs no more than its size.
#[derive(Default)]
struct SharedStrings {
    all: String,
    ends: Vec<usize>,
    open: bool,
    texts: usize,
    phonetic: usize,
}

impl SharedStrings {
    /// Shared string `index`, if it is one kept.
    fn get(&self, index: usize) -> Option<&str> {
        let end = *self.ends.get(index)?;
        let start = match index.checked_sub(1) {
            Some(before) => *self.ends.get(before)?,
            None => 0,
        };
        self.all.get(start..end)
    }
}

impl Words for SharedStrings {
    fn open(&mut self, name: Name<'_>, _: &Opened<'_, '_>, _: &mut Text) {
        if name.is(&S, "si") {
            self.open = self.ends.len() < MAX_SHARED_STRINGS;
        } else if name.is(&S, "rPh") {
            self.phonetic += 1;
        } else if name.is(&S, "t") {
            self.texts += 1;
        }
    }

    fn close(&mut self, name: Name<'_>, _: &mut Text) {
        if name.is(&S, "si") {
            if self.open {
                self.ends.push(self.all.len());
            }
            self.open = false;
        } else if name.is(&S, "rPh") {
            self.phonetic = self.phonetic.saturating_sub(1);
        } else if name.is(&S, "t") {
            self.texts = self.texts.saturating_sub(1);
        }
    }

    fn text(&mut self, words: &str, _: &mut Text) {
        if self.open && self.texts > 0 && self.phonetic == 0 {
            self.all.push_str(words);
        }
    }
}

/// A sheet named in a workbook.
struct SheetEntry {
    name: String,
    /// Its relationship id.
    id: String,
}

/// The sheets a workbook names, in order.
#[derive(Default)]
struct Sheets {
    found: Vec<SheetEntry>,
}

impl Words for Sheets {
    fn open(&mut self, name: Name<'_>, opened: &Opened<'_, '_>, _: &mut Text) {
        if name.is(&S, "sheet")
            && self.found.len() < MAX_PARTS
            && let (Some(sheet), Some(id)) =
                (opened.attribute(&[], "name"), opened.attribute(&R, "id"))
        {
            self.found.push(SheetEntry { name: sheet, id });
        }
    }

    fn close(&mut self, _: Name<'_>, _: &mut Text) {}

    fn text(&mut self, _: &str, _: &mut Text) {}
}

/// A worksheet: each cell's value (shared strings put in), cells apart,
/// a line per row. Formulas aren't words; their results are.
struct SheetWords<'a> {
    shared: &'a SharedStrings,
    /// The cell's `t` is `s`: its value is a shared string's number.
    shared_cell: bool,
    value: Option<String>,
    inline: usize,
    phonetic: usize,
}

impl Words for SheetWords<'_> {
    fn open(&mut self, name: Name<'_>, opened: &Opened<'_, '_>, _: &mut Text) {
        if name.is(&S, "c") {
            self.shared_cell = opened.attribute(&[], "t").as_deref() == Some("s");
        } else if name.is(&S, "v") {
            self.value = Some(String::new());
        } else if name.is(&S, "is") {
            self.inline += 1;
        } else if name.is(&S, "rPh") {
            self.phonetic += 1;
        }
    }

    fn close(&mut self, name: Name<'_>, text: &mut Text) {
        if name.is(&S, "v") {
            let value = self.value.take().unwrap_or_default();
            if self.shared_cell {
                // Not a number of a string kept: no words.
                let index = value.trim().parse::<usize>().ok();
                if let Some(shared) = index.and_then(|index| self.shared.get(index)) {
                    text.push(shared);
                }
            } else {
                text.push(&value);
            }
        } else if name.is(&S, "is") {
            self.inline = self.inline.saturating_sub(1);
        } else if name.is(&S, "rPh") {
            self.phonetic = self.phonetic.saturating_sub(1);
        } else if name.is(&S, "c") {
            text.separate('\t');
        } else if name.is(&S, "row") {
            text.separate('\n');
        }
    }

    fn text(&mut self, words: &str, text: &mut Text) {
        if let Some(value) = &mut self.value {
            value.push_str(words);
        } else if self.inline > 0 && self.phonetic == 0 {
            text.push(words);
        }
    }
}

/// The relationship ids of a presentation's slides, in order.
#[derive(Default)]
struct SlideOrder {
    ids: Vec<String>,
}

impl Words for SlideOrder {
    fn open(&mut self, name: Name<'_>, opened: &Opened<'_, '_>, _: &mut Text) {
        if name.is(&P, "sldId")
            && self.ids.len() < MAX_PARTS
            && let Some(id) = opened.attribute(&R, "id")
        {
            self.ids.push(id);
        }
    }

    fn close(&mut self, _: Name<'_>, _: &mut Text) {}

    fn text(&mut self, _: &str, _: &mut Text) {}
}
