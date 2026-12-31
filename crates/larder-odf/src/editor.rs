//! Editing a text document (14.2, D-077): the operations the editor's
//! toolbar and keys perform, on the model, with undo.
//!
//! A [`Position`] is a paragraph's index in reading order (as `data-p` in
//! [`crate::render_html`]) and an offset into it in UTF-16 code units, as
//! browsers count them. A character outside the Basic Multilingual Plane
//! takes two; a tab or line break one; an object one if it shows (a note,
//! a picture, a field) and none if it doesn't (a bookmark).
//!
//! The editor never deletes a table's structure by deleting text: a
//! selection across cells empties their paragraphs and joins nothing.

mod docx;
mod export;
mod live;
mod paste;
mod pictures;
mod tables;
mod word_import;

pub use docx::MAX_DOCX_XML;
pub use export::MAX_MARKDOWN;
pub use export::MAX_WEB_PAGE;
pub use pictures::InsertedPicture;
pub use pictures::MAX_PICTURE_BYTES;
pub use pictures::PictureRefused;
pub use tables::MAX_TABLE_SIDE;
pub use tables::TableChange;

use std::ops::RangeInclusive;
use std::sync::Arc;

use serde::Deserialize;
use serde::Serialize;

use crate::Align;
use crate::Attribute;
use crate::Block;
use crate::Container;
use crate::ContainerKind;
use crate::Limits;
use crate::ListKind;
use crate::OdfError;
use crate::Paragraph;
use crate::ParagraphProperties;
use crate::Run;
use crate::TextDocument;
use crate::TextProperties;
use crate::Wrapper;
use crate::block;
use crate::element;
use crate::html;
use crate::namespace;
use crate::run;

/// The deepest list nesting: the levels a list style describes.
const MAX_LIST_LEVEL: usize = 10;

/// Steps of undo kept.
const MAX_UNDO: usize = 100;

/// Paragraphs kept over all undo steps together: a large document keeps
/// fewer steps, so undo stays within a bounded multiple of its size.
const MAX_UNDO_PARAGRAPHS: usize = 200_000;

/// Whether undo and redo have anything to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct History {
    /// There is a step to undo.
    pub undo: bool,
    /// There is a step to redo.
    pub redo: bool,
}

/// A place in the text: before the unit at `offset` of paragraph
/// `paragraph`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub struct Position {
    /// The paragraph, in reading order.
    pub paragraph: usize,
    /// UTF-16 code units from its start.
    pub offset: usize,
}

impl Position {
    /// `offset` units into paragraph `paragraph`.
    pub fn new(paragraph: usize, offset: usize) -> Self {
        Self { paragraph, offset }
    }
}

/// The text between two positions, in either order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Selection {
    /// Where the selection started.
    pub anchor: Position,
    /// Where it ends, with the caret.
    pub focus: Position,
}

impl Selection {
    /// An empty selection: a caret.
    pub fn caret(at: Position) -> Self {
        Self {
            anchor: at,
            focus: at,
        }
    }

    /// Its start and end, in order.
    pub fn ordered(self) -> (Position, Position) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }

    /// Whether it selects nothing.
    pub fn is_caret(self) -> bool {
        self.anchor == self.focus
    }
}

/// What a paragraph is, as its style says: the choices of the toolbar's
/// paragraph style menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParagraphKind {
    /// Body text.
    Normal,
    /// A heading of level 1 to 6.
    Heading(u8),
    /// The document's title.
    Title,
    /// Its subtitle.
    Subtitle,
    /// A quotation.
    Quote,
    /// Preformatted text, such as code.
    Code,
}

impl ParagraphKind {
    /// The common style it uses, as LibreOffice names them.
    fn style(self) -> String {
        match self {
            Self::Normal => "Text_20_body".to_owned(),
            Self::Heading(level) => format!("Heading_20_{}", level.clamp(1, 6)),
            Self::Title => "Title".to_owned(),
            Self::Subtitle => "Subtitle".to_owned(),
            Self::Quote => "Quotations".to_owned(),
            Self::Code => "Preformatted_20_Text".to_owned(),
        }
    }
}

/// Which kind of change a step of undo holds. Typing coalesces: one undo
/// step takes back a run of typing, not a character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// Characters typed.
    Typing,
    /// Characters deleted with Backspace or Delete, one at a time.
    Deleting,
    /// Anything else: each is its own step.
    Other,
}

/// A text document being edited.
#[derive(Debug, Clone)]
pub struct Editor {
    document: TextDocument,
    blocks: Vec<Block>,
    /// Where each paragraph is in `blocks`, in reading order: the index at
    /// each level.
    paths: Vec<Vec<usize>>,
    text_prefix: String,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// The kind of the last change, while it may coalesce.
    last: Option<ChangeKind>,
    /// Whether the document changed since it was opened or last saved.
    changed: bool,
    /// What it must stay within to open again.
    limits: Limits,
    /// Set while one operation is made of several: only its first step is
    /// recorded for undo.
    paused: bool,
    /// Whether changes are recorded for undo.
    recording: Recording,
    /// Where the page loads pictures from (D-081).
    pictures: crate::PictureLinks,
    /// The parts of the pictures added here (D-082).
    added_pictures: Vec<String>,
}

/// Whether an [`Editor`] records changes for undo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Recording {
    /// Each change keeps the document as it was, for undo.
    On,
    /// Nothing is kept: edited together, undo is by operation (D-109).
    Off,
}

/// What leaves a list when a paragraph moves out of the outermost one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leaving {
    /// Its whole item: Shift+Tab.
    Item,
    /// The paragraph only: Enter in an empty item, or turning the list
    /// off. The item's other blocks stay in the list, unnumbered.
    Paragraph,
}

/// The document before a change, and the selection then.
#[derive(Debug, Clone)]
struct Step {
    blocks: Vec<Block>,
    selection: Selection,
}

impl Editor {
    /// Opens the `.odt` file in `bytes` for editing.
    pub fn open(bytes: &[u8], limits: &Limits) -> Result<Self, OdfError> {
        Self::from_document(TextDocument::open(bytes, limits)?, limits)
    }

    /// A new, empty document (A4) with one paragraph.
    pub fn blank() -> Self {
        let mut document = TextDocument::new();
        let text = document.prefix(namespace::TEXT, "text");
        let blocks = vec![Block::Paragraph(Paragraph::new(&text, Some("Standard")))];
        let mut editor = Self::with_blocks(document, blocks, text, Limits::default());
        editor.changed = true;
        editor
    }

    /// `document`, opened for editing.
    pub fn from_document(mut document: TextDocument, limits: &Limits) -> Result<Self, OdfError> {
        let mut blocks = document.blocks(limits)?;
        let text = document.prefix(namespace::TEXT, "text");
        keep_a_paragraph(&mut blocks, &text);
        Ok(Self::with_blocks(document, blocks, text, *limits))
    }

    fn with_blocks(
        document: TextDocument,
        blocks: Vec<Block>,
        text_prefix: String,
        limits: Limits,
    ) -> Self {
        Self {
            limits,
            paused: false,
            recording: Recording::On,
            pictures: crate::PictureLinks::default(),
            added_pictures: Vec::new(),
            paths: paragraph_paths(&blocks),
            document,
            blocks,
            text_prefix,
            undo: Vec::new(),
            redo: Vec::new(),
            last: None,
            changed: false,
        }
    }

    /// The document as it stands, with the edits.
    pub fn document(&self) -> TextDocument {
        let mut document = self.document.clone();
        document.set_blocks(&self.blocks);
        for part in self.unused_pictures() {
            // A manifest that won't change keeps the part and its entry:
            // harmless, it is only not removed.
            let _ = document.remove_part(part);
        }
        document
    }

    /// The `.odt` file as it stands.
    pub fn to_bytes(&self) -> Result<Vec<u8>, OdfError> {
        let bytes = self.document().to_bytes()?;
        if bytes.len() > crate::MAX_DOCUMENT_BYTES {
            return Err(OdfError::TooLarge(
                "the document is larger than Larder opens",
            ));
        }
        // Edits can take a document past what Larder opens (a large paste,
        // deep lists): refused here rather than saved unopenable.
        let saved = TextDocument::open(&bytes, &self.limits)?;
        saved.blocks(&self.limits)?;
        Ok(bytes)
    }

    /// The blocks of the body as they stand.
    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// Where the page loads the document's pictures from (D-081).
    pub fn set_picture_links(&mut self, pictures: crate::PictureLinks) {
        self.pictures = pictures;
    }

    /// The whole document as HTML ([`crate::render_html_with`]), its
    /// pictures loaded as [`Editor::set_picture_links`] says.
    pub fn html(&self) -> Option<String> {
        crate::render_html_with(&self.document, &self.blocks, &self.pictures)
    }

    /// Paragraph `index` alone as HTML ([`crate::render_paragraph`]).
    pub fn paragraph_html(&self, index: usize) -> Option<String> {
        let paragraph = self.paragraph(index)?;
        Some(crate::render_paragraph(
            &self.document,
            paragraph,
            index,
            &self.pictures,
        ))
    }

    /// How many paragraphs there are.
    pub fn paragraph_count(&self) -> usize {
        self.paths.len()
    }

    /// Paragraph `index`.
    pub fn paragraph(&self, index: usize) -> Option<&Paragraph> {
        match block_at(&self.blocks, self.paths.get(index)?)? {
            Block::Paragraph(paragraph) => Some(paragraph),
            Block::Container(_) | Block::Other(_) => None,
        }
    }

    fn paragraph_mut(&mut self, index: usize) -> Option<&mut Paragraph> {
        let path = self.paths.get(index)?;
        match block_at_mut(&mut self.blocks, path)? {
            Block::Paragraph(paragraph) => Some(paragraph),
            Block::Container(_) | Block::Other(_) => None,
        }
    }

    /// The length of paragraph `index` in UTF-16 code units.
    pub fn paragraph_len(&self, index: usize) -> usize {
        self.paragraph(index)
            .map_or(0, |paragraph| runs_len(paragraph.runs()))
    }

    /// The paragraph's text, objects that show as U+FFFC (one unit each,
    /// as in offsets).
    pub fn paragraph_text(&self, index: usize) -> String {
        let mut text = String::new();
        let runs = self
            .paragraph(index)
            .map(Paragraph::runs)
            .unwrap_or_default();
        for run in runs {
            match run {
                Run::Text { text: piece, .. } => text.push_str(piece),
                Run::Object { node, .. } if html::object_shows(node) => text.push('\u{fffc}'),
                Run::Object { .. } => {}
            }
        }
        text
    }

    /// Whether the document changed since it was opened or marked saved.
    pub fn is_changed(&self) -> bool {
        self.changed
    }

    /// Notes that the document as it stands has been saved.
    pub fn mark_saved(&mut self) {
        self.changed = false;
    }

    /// `position` moved into the document: an existing paragraph, an
    /// offset within it and not inside a surrogate pair. A place after
    /// another stays after it, or at it.
    #[must_use]
    pub fn clamp(&self, position: Position) -> Position {
        let last = self.paths.len().saturating_sub(1);
        // Past the last paragraph is its end, so that clamped places keep
        // their order.
        let (paragraph, offset) = if position.paragraph > last {
            (last, usize::MAX)
        } else {
            (position.paragraph, position.offset)
        };
        let runs = self
            .paragraph(paragraph)
            .map(Paragraph::runs)
            .unwrap_or_default();
        Position::new(paragraph, boundary(runs, offset))
    }

    /// Records the document before a change of `kind`, for undo, with
    /// `selection` to restore. Typing after typing (and deleting after
    /// deleting) joins the step before.
    fn record(&mut self, kind: ChangeKind, selection: Selection) {
        self.changed = true;
        self.redo.clear();
        if self.paused
            || self.recording == Recording::Off
            || (kind != ChangeKind::Other && self.last == Some(kind))
        {
            return;
        }
        self.last = Some(kind);
        self.undo.push(Step {
            blocks: self.blocks.clone(),
            selection,
        });
        let size = self.paths.len().max(1);
        let most = (MAX_UNDO_PARAGRAPHS / size).clamp(1, MAX_UNDO);
        if self.undo.len() > most {
            let extra = self.undo.len() - most;
            self.undo.drain(..extra);
        }
    }

    /// Ends a run of typing or deleting: the next change starts a new undo
    /// step (after a pause, or when the caret moves).
    pub fn break_undo(&mut self) {
        self.last = None;
    }

    /// Takes back the last step; the selection to show, if there was one.
    /// `selection` is the selection now, for redo.
    pub fn undo(&mut self, selection: Selection) -> Option<Selection> {
        let step = self.undo.pop()?;
        self.redo.push(Step {
            blocks: std::mem::replace(&mut self.blocks, step.blocks),
            selection,
        });
        self.after_structure();
        self.last = None;
        self.changed = true;
        Some(step.selection)
    }

    /// Does again what undo took back.
    pub fn redo(&mut self, selection: Selection) -> Option<Selection> {
        let step = self.redo.pop()?;
        self.undo.push(Step {
            blocks: std::mem::replace(&mut self.blocks, step.blocks),
            selection,
        });
        self.after_structure();
        self.last = None;
        self.changed = true;
        Some(step.selection)
    }

    /// Whether there is something to undo, and to redo.
    pub fn history(&self) -> History {
        History {
            undo: !self.undo.is_empty(),
            redo: !self.redo.is_empty(),
        }
    }

    fn after_structure(&mut self) {
        self.paths = paragraph_paths(&self.blocks);
    }

    /// Replaces `selection` with `text` (line breaks as `'\n'`), formatted
    /// as the text before it, or with `format` applied over that (a format
    /// chosen at the caret, waiting for typing). The caret after it.
    pub fn insert_text(
        &mut self,
        selection: Selection,
        text: &str,
        format: Option<&TextProperties>,
    ) -> Position {
        if text.is_empty() && selection.is_caret() {
            return self.clamp(selection.focus);
        }
        let kind = if selection.is_caret() {
            ChangeKind::Typing
        } else {
            ChangeKind::Other
        };
        self.record(kind, selection);
        let at = self.delete_range(selection);
        let wrappers = {
            let runs = self
                .paragraph(at.paragraph)
                .map(Paragraph::runs)
                .unwrap_or_default();
            let inherited = inherited_wrappers(runs, at.offset);
            match format {
                Some(format) => self.formatted(&inherited, format),
                None => inherited,
            }
        };
        let Some(paragraph) = self.paragraph_mut(at.paragraph) else {
            return at;
        };
        let (mut left, right) = split_runs(paragraph.runs(), at.offset, Marks::Left);
        left.push(Run::Text {
            text: text.to_owned(),
            wrappers,
        });
        left.extend(right);
        paragraph.set_runs(run::normalize(&left));
        // What normalizing drops (carriage returns, characters XML
        // forbids) isn't there to step over.
        let inserted = run::clean_text(text);
        Position::new(at.paragraph, at.offset + utf16_len(&inserted))
    }

    /// Puts `text` at `at` with `format` over the spans and links `base`,
    /// as part of a change already recorded. The caret after it.
    fn insert_over(
        &mut self,
        at: Position,
        text: &str,
        base: &[Arc<Wrapper>],
        format: &TextProperties,
    ) -> Position {
        let wrappers = self.formatted(base, format);
        let Some(paragraph) = self.paragraph_mut(at.paragraph) else {
            return at;
        };
        let (mut left, right) = split_runs(paragraph.runs(), at.offset, Marks::Left);
        left.push(Run::Text {
            text: text.to_owned(),
            wrappers,
        });
        left.extend(right);
        paragraph.set_runs(run::normalize(&left));
        let inserted = run::clean_text(text);
        Position::new(at.paragraph, at.offset + utf16_len(&inserted))
    }

    /// Deletes what `selection` covers, as one undo step of `kind`. The
    /// caret after it.
    pub fn delete(&mut self, selection: Selection, kind: ChangeKind) -> Position {
        if selection.is_caret() {
            return self.clamp(selection.focus);
        }
        self.record(kind, selection);
        self.delete_range(selection)
    }

    /// The selection Backspace deletes at the caret `at`: the unit before
    /// it, the paragraph break before it, or nothing at the very start.
    /// A character outside the Basic Multilingual Plane goes whole.
    #[must_use]
    pub fn before(&self, at: Position) -> Selection {
        let at = self.clamp(at);
        if at.offset == 0 {
            let start = match at.paragraph.checked_sub(1) {
                Some(previous) if self.same_cell(previous, at.paragraph) => {
                    Position::new(previous, self.paragraph_len(previous))
                }
                // The start of the text, or of a cell: nothing to join.
                Some(_) | None => at,
            };
            return Selection {
                anchor: at,
                focus: start,
            };
        }
        let runs = self
            .paragraph(at.paragraph)
            .map(Paragraph::runs)
            .unwrap_or_default();
        let start = boundary(runs, at.offset - 1);
        Selection {
            anchor: at,
            focus: Position::new(at.paragraph, start),
        }
    }

    /// The selection Delete deletes at the caret `at`: the unit after it,
    /// or the paragraph break after it.
    #[must_use]
    pub fn after(&self, at: Position) -> Selection {
        let at = self.clamp(at);
        let length = self.paragraph_len(at.paragraph);
        if at.offset >= length {
            let next = at.paragraph + 1;
            let end = if next < self.paths.len() && self.same_cell(at.paragraph, next) {
                Position::new(next, 0)
            } else {
                at
            };
            return Selection {
                anchor: at,
                focus: end,
            };
        }
        let runs = self
            .paragraph(at.paragraph)
            .map(Paragraph::runs)
            .unwrap_or_default();
        let end = boundary_up(runs, at.offset + 1);
        Selection {
            anchor: at,
            focus: Position::new(at.paragraph, end),
        }
    }

    /// Whether paragraphs `a` and `b` are in the same table cell, or both
    /// in none.
    fn same_cell(&self, a: usize, b: usize) -> bool {
        match (self.paths.get(a), self.paths.get(b)) {
            (Some(a), Some(b)) => cell_of(&self.blocks, a) == cell_of(&self.blocks, b),
            _ => false,
        }
    }

    /// Deletes `selection` without recording it.
    fn delete_range(&mut self, selection: Selection) -> Position {
        let (start, end) = selection.ordered();
        let (start, end) = (self.clamp(start), self.clamp(end));
        if start == end {
            // Nothing to delete; cutting here would keep the marks at the
            // caret on both sides.
            return start;
        }
        if start.paragraph == end.paragraph {
            if let Some(paragraph) = self.paragraph_mut(start.paragraph) {
                let mut runs = split_runs(paragraph.runs(), start.offset, Marks::Left).0;
                runs.extend(split_runs(paragraph.runs(), end.offset, Marks::Right).1);
                paragraph.set_runs(run::normalize(&runs));
            }
            return start;
        }
        let Some(first) = self.paths.get(start.paragraph).cloned() else {
            return start;
        };
        let cell = cell_of(&self.blocks, &first);
        // The ends join only with nothing of another cell between: a
        // table in the way stays, and so do the ends around it.
        let joined = (start.paragraph + 1..=end.paragraph)
            .all(|index| cell_of(&self.blocks, &self.paths[index]) == cell);
        let tail = self
            .paragraph(end.paragraph)
            .map(|paragraph| split_runs(paragraph.runs(), end.offset, Marks::Right).1)
            .unwrap_or_default();
        if let Some(paragraph) = self.paragraph_mut(start.paragraph) {
            let mut runs = split_runs(paragraph.runs(), start.offset, Marks::Left).0;
            if joined {
                runs.extend(tail.iter().cloned());
            }
            paragraph.set_runs(run::normalize(&runs));
        }
        if !joined && let Some(paragraph) = self.paragraph_mut(end.paragraph) {
            paragraph.set_runs(tail);
        }
        // Paragraphs between go if they are in the first's cell or in
        // none; in other cells they are emptied: a cell always keeps its
        // paragraph.
        let mut removed = Vec::new();
        for index in start.paragraph + 1..=end.paragraph {
            let path = self.paths[index].clone();
            let their_cell = cell_of(&self.blocks, &path);
            let goes =
                (their_cell == cell || their_cell.is_none()) && (index < end.paragraph || joined);
            if goes {
                removed.push(path);
            } else if index < end.paragraph
                && let Some(paragraph) = self.paragraph_mut(index)
            {
                paragraph.set_runs(Vec::new());
            }
        }
        for path in removed.iter().rev() {
            remove_and_prune(&mut self.blocks, path, &self.text_prefix);
        }
        self.after_structure();
        start
    }

    /// Replaces `selection` with `text`, its lines (`'\n'`) as paragraphs:
    /// a plain-text paste. One undo step. The caret after it.
    pub fn insert_lines(&mut self, selection: Selection, text: &str) -> Position {
        if text.is_empty() && selection.is_caret() {
            return self.clamp(selection.focus);
        }
        self.record(ChangeKind::Other, selection);
        self.paused = true;
        let mut at = self.delete_range(selection);
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                at = self.split(Selection::caret(at));
            }
            at = self.insert_text(Selection::caret(at), line, None);
        }
        self.paused = false;
        self.last = None;
        at
    }

    /// Splits the paragraph at the caret after deleting `selection`: Enter.
    /// In a list, the new paragraph is a new item; Enter in an empty item
    /// leaves the list instead. After a heading, body text follows. The
    /// caret at the start of the new paragraph.
    pub fn split(&mut self, selection: Selection) -> Position {
        self.record(ChangeKind::Other, selection);
        let at = self.delete_range(selection);
        let Some(path) = self.paths.get(at.paragraph).cloned() else {
            return at;
        };
        let in_item = item_of(&self.blocks, &path);
        // (Not within a paste, whose blank lines stay in the list.)
        if in_item.is_some() && !self.paused && self.paragraph_len(at.paragraph) == 0 {
            self.isolate(at.paragraph);
            self.outdent_paragraph(at.paragraph, Leaving::Paragraph);
            return Position::new(at.paragraph, 0);
        }
        let body_style = self
            .document
            .style_sheet()
            .has("paragraph", "Text_20_body")
            .then_some("Text_20_body");
        let text = self.text_prefix.clone();
        let Some(paragraph) = self.paragraph_mut(at.paragraph) else {
            return at;
        };
        // Marks at the caret (a heading's bookmark) go with the text after.
        let (left, right) = split_runs(paragraph.runs(), at.offset, Marks::Right);
        let at_end = right.is_empty();
        let mut next = paragraph.sibling();
        if at_end && paragraph.heading_level().is_some() {
            next.set_heading_level(None, &text);
            next.set_style(body_style, &text);
        }
        paragraph.set_runs(run::normalize(&left));
        next.set_runs(run::normalize(&right));
        let parent = &path[..path.len() - 1];
        let numbered = matches!(
            block_at(&self.blocks, parent),
            Some(Block::Container(container)) if container.kind == ContainerKind::NumberedParagraph
        );
        match in_item {
            _ if numbered => {
                // A numbered paragraph holds one paragraph: the new one is
                // a numbered paragraph of its own.
                let Some(Block::Container(old)) = block_at(&self.blocks, parent) else {
                    return at;
                };
                let container = Container {
                    kind: ContainerKind::NumberedParagraph,
                    wrapper: without_ids(&old.wrapper),
                    children: vec![Block::Paragraph(next)],
                };
                insert_after(&mut self.blocks, parent, Block::Container(container));
            }
            Some(item) if path.len() == item.len() + 1 => {
                // A new item after this one, taking what followed the
                // paragraph in it.
                let index = path[path.len() - 1];
                let Some(Block::Container(old)) = block_at_mut(&mut self.blocks, &item) else {
                    return at;
                };
                let mut rest = old.children.split_off(index + 1);
                rest.insert(0, Block::Paragraph(next));
                let new_item = Container {
                    kind: ContainerKind::ListItem,
                    wrapper: without_ids(&old.wrapper),
                    children: rest,
                };
                insert_after(&mut self.blocks, &item, Block::Container(new_item));
            }
            _ => insert_after(&mut self.blocks, &path, Block::Paragraph(next)),
        }
        self.after_structure();
        Position::new(at.paragraph + 1, 0)
    }

    /// The formatting at the start of `selection` (or before the caret):
    /// the paragraph's, with the spans' over it. For the toolbar.
    #[must_use]
    pub fn format_at(&self, selection: Selection) -> TextProperties {
        let (start, end) = selection.ordered();
        let start = self.clamp(start);
        let Some(paragraph) = self.paragraph(start.paragraph) else {
            return TextProperties::default();
        };
        let sheet = self.document.style_sheet();
        let mut properties = sheet.paragraph_text(paragraph.style());
        let runs = paragraph.runs();
        // Inside a selection, its first character; at a caret, the one
        // before it.
        let probe = if selection.is_caret() || start == end {
            start.offset.saturating_sub(1)
        } else {
            start.offset
        };
        if let Some(run) = run_at(runs, probe) {
            properties.apply(&span_properties(self, run.wrappers()));
        }
        properties
    }

    /// Applies `change` (what it sets) to the text `selection` covers.
    pub fn format(&mut self, selection: Selection, change: &TextProperties) {
        if selection.is_caret() {
            return;
        }
        self.record(ChangeKind::Other, selection);
        self.map_runs(selection, |editor, wrappers| {
            editor.formatted(wrappers, change)
        });
    }

    /// Bold, italic and the like on or off over `selection`: off if all of
    /// it has it, on otherwise. `get` reads the setting, `set` makes the
    /// change. Returns the change made, for a caret to keep for typing.
    pub fn toggle(
        &mut self,
        selection: Selection,
        get: fn(&TextProperties) -> Option<bool>,
        set: fn(&mut TextProperties, bool),
    ) -> TextProperties {
        let on = !self.all_have(selection, get);
        let mut change = TextProperties::default();
        set(&mut change, on);
        self.format(selection, &change);
        change
    }

    /// Whether every character `selection` covers has `get` on (at a
    /// caret, the character before it).
    fn all_have(&self, selection: Selection, get: fn(&TextProperties) -> Option<bool>) -> bool {
        if selection.is_caret() {
            return get(&self.format_at(selection)) == Some(true);
        }
        let (start, end) = selection.ordered();
        let (start, end) = (self.clamp(start), self.clamp(end));
        let sheet = self.document.style_sheet();
        for index in start.paragraph..=end.paragraph {
            let Some(paragraph) = self.paragraph(index) else {
                continue;
            };
            let base = sheet.paragraph_text(paragraph.style());
            let from = if index == start.paragraph {
                start.offset
            } else {
                0
            };
            let to = if index == end.paragraph {
                end.offset
            } else {
                usize::MAX
            };
            let mut offset = 0;
            for run in paragraph.runs() {
                let length = run_len(run);
                if length > 0 && offset < to && offset + length > from {
                    let mut properties = base.clone();
                    properties.apply(&span_properties(self, run.wrappers()));
                    if get(&properties) != Some(true) {
                        return false;
                    }
                }
                offset += length;
            }
        }
        true
    }

    /// Removes the spans' formatting from `selection`: the text takes its
    /// paragraph's. Links stay.
    pub fn clear_format(&mut self, selection: Selection) {
        if selection.is_caret() {
            return;
        }
        self.record(ChangeKind::Other, selection);
        self.map_runs(selection, |editor, wrappers| {
            editor.without(wrappers, "span")
        });
    }

    /// Makes the text `selection` covers a link to `href`, or, for `None`,
    /// no link.
    pub fn set_link(&mut self, selection: Selection, href: Option<&str>) {
        if selection.is_caret() {
            return;
        }
        self.record(ChangeKind::Other, selection);
        let xlink = href.map(|_| self.document.prefix(namespace::XLINK, "xlink"));
        let text = self.text_prefix.clone();
        self.map_runs(selection, |editor, wrappers| {
            let mut kept = editor.without(wrappers, "a");
            if let (Some(href), Some(xlink)) = (href, &xlink) {
                // Outermost, as LibreOffice writes links.
                kept.insert(
                    0,
                    Arc::new(Wrapper {
                        name: element::qualified(&text, "a"),
                        namespace: Some(Arc::from(namespace::TEXT)),
                        attributes: vec![
                            Attribute {
                                name: element::qualified(xlink, "type"),
                                namespace: Some(Arc::from(namespace::XLINK)),
                                value: "simple".to_owned(),
                            },
                            Attribute {
                                name: element::qualified(xlink, "href"),
                                namespace: Some(Arc::from(namespace::XLINK)),
                                value: href.to_owned(),
                            },
                        ],
                    }),
                );
            }
            kept
        });
    }

    /// The link at the start of `selection`, if any.
    #[must_use]
    pub fn link_at(&self, selection: Selection) -> Option<String> {
        let (start, end) = selection.ordered();
        let probe = if start == end {
            start.offset.saturating_sub(1)
        } else {
            start.offset
        };
        let run = run_at(self.paragraph(start.paragraph)?.runs(), probe)?;
        run.wrappers()
            .iter()
            .find(|wrapper| wrapper.is(namespace::TEXT, "a"))?
            .attribute(namespace::XLINK, "href")
            .map(str::to_owned)
    }

    /// Replaces the wrappers of every run `selection` covers, splitting the
    /// runs at its ends.
    fn map_runs(
        &mut self,
        selection: Selection,
        mut change: impl FnMut(&mut Self, &[Arc<Wrapper>]) -> Vec<Arc<Wrapper>>,
    ) {
        let (start, end) = selection.ordered();
        let (start, end) = (self.clamp(start), self.clamp(end));
        for index in start.paragraph..=end.paragraph {
            let Some(paragraph) = self.paragraph(index) else {
                continue;
            };
            let length = runs_len(paragraph.runs());
            let from = if index == start.paragraph {
                start.offset
            } else {
                0
            };
            let to = if index == end.paragraph {
                end.offset
            } else {
                length
            };
            let (left, rest) = split_runs(paragraph.runs(), from, Marks::Left);
            let (middle, right) = split_runs(&rest, to - from, Marks::Right);
            let mut runs = left;
            for run in middle {
                let wrappers = change(self, run.wrappers());
                runs.push(match run {
                    Run::Text { text, .. } => Run::Text { text, wrappers },
                    Run::Object { node, .. } => Run::Object { node, wrappers },
                });
            }
            runs.extend(right);
            if let Some(paragraph) = self.paragraph_mut(index) {
                paragraph.set_runs(run::normalize(&runs));
            }
        }
    }

    /// `wrappers` with their spans replaced by one span whose automatic
    /// style sets what they did, with `change` over it.
    fn formatted(
        &mut self,
        wrappers: &[Arc<Wrapper>],
        change: &TextProperties,
    ) -> Vec<Arc<Wrapper>> {
        let mut properties = span_properties(self, wrappers);
        properties.apply(change);
        let mut kept = self.without(wrappers, "span");
        if properties != TextProperties::default() {
            let style = self.document.text_style(&properties);
            kept.push(Arc::new(Wrapper {
                name: element::qualified(&self.text_prefix, "span"),
                namespace: Some(Arc::from(namespace::TEXT)),
                attributes: vec![Attribute {
                    name: element::qualified(&self.text_prefix, "style-name"),
                    namespace: Some(Arc::from(namespace::TEXT)),
                    value: style,
                }],
            }));
        }
        kept
    }

    /// `wrappers` without the `text:` wrappers named `local`. What those
    /// declare moves to the root; one whose declarations can't move stays.
    fn without(&mut self, wrappers: &[Arc<Wrapper>], local: &str) -> Vec<Arc<Wrapper>> {
        wrappers
            .iter()
            .filter(|wrapper| {
                !wrapper.is(namespace::TEXT, local) || !self.document.declare(&wrapper.attributes)
            })
            .cloned()
            .collect()
    }

    /// The paragraphs `selection` touches.
    fn touched(&self, selection: Selection) -> RangeInclusive<usize> {
        let (start, end) = selection.ordered();
        let last = self.paths.len().saturating_sub(1);
        start.paragraph.min(last)..=end.paragraph.min(last)
    }

    /// The paragraph style of the paragraphs `selection` touches, as the
    /// first has it.
    pub fn paragraph_kind(&self, selection: Selection) -> Option<ParagraphKind> {
        let paragraph = self.paragraph(*self.touched(selection).start())?;
        if let Some(level) = paragraph.heading_level() {
            return Some(ParagraphKind::Heading(level.min(6)));
        }
        let style = paragraph.style()?;
        // An automatic style stands for its parent.
        let named = self.document.style_sheet().parent(style).unwrap_or(style);
        [
            ParagraphKind::Title,
            ParagraphKind::Subtitle,
            ParagraphKind::Quote,
            ParagraphKind::Code,
        ]
        .into_iter()
        .find(|kind| kind.style() == named)
        .or(Some(ParagraphKind::Normal))
    }

    /// Gives the paragraphs `selection` touches the style of `kind`.
    pub fn set_paragraph_kind(&mut self, selection: Selection, kind: ParagraphKind) {
        self.record(ChangeKind::Other, selection);
        let text = self.text_prefix.clone();
        let style = kind.style();
        let level = match kind {
            ParagraphKind::Heading(level) => Some(level),
            _ => None,
        };
        for index in self.touched(selection) {
            // What an automatic style set over its parent (alignment, a
            // page break) stays, over the new style.
            let own = self
                .paragraph(index)
                .and_then(Paragraph::style)
                .and_then(|current| self.document.style_sheet().own_paragraph(current))
                .filter(|own| **own != ParagraphProperties::default())
                .cloned();
            let style = match own {
                Some(own) => self.document.paragraph_style(Some(&style), &own),
                None => style.clone(),
            };
            if let Some(paragraph) = self.paragraph_mut(index) {
                paragraph.set_style(Some(&style), &text);
                paragraph.set_heading_level(level, &text);
            }
        }
    }

    /// The alignment of the first paragraph `selection` touches.
    pub fn align_at(&self, selection: Selection) -> Option<Align> {
        let paragraph = self.paragraph(*self.touched(selection).start())?;
        self.document
            .style_sheet()
            .paragraph(paragraph.style())
            .align
    }

    /// Aligns the paragraphs `selection` touches.
    pub fn set_align(&mut self, selection: Selection, align: Align) {
        self.record(ChangeKind::Other, selection);
        let text = self.text_prefix.clone();
        let properties = ParagraphProperties {
            align: Some(align),
            ..ParagraphProperties::default()
        };
        for index in self.touched(selection) {
            let Some(current) = self.paragraph(index).map(|p| p.style().map(str::to_owned)) else {
                continue;
            };
            let style = self
                .document
                .paragraph_style(current.as_deref(), &properties);
            if let Some(paragraph) = self.paragraph_mut(index) {
                paragraph.set_style(Some(&style), &text);
            }
        }
    }

    /// The kind of list the first paragraph `selection` touches is in.
    pub fn list_at(&self, selection: Selection) -> Option<ListKind> {
        let index = *self.touched(selection).start();
        let path = self.paths.get(index)?;
        let (style, level) = list_style_of(&self.blocks, path)?;
        style
            .and_then(|style| self.document.list_marker(&style, level))
            .or(Some(ListKind::Bulleted))
    }

    /// Bulleted or numbered list on or off for the paragraphs `selection`
    /// touches: off if they are all in such a list, on otherwise. Lists of
    /// the other kind change kind.
    pub fn toggle_list(&mut self, selection: Selection, kind: ListKind) {
        let changed = self.changed;
        self.record(ChangeKind::Other, selection);
        let touched: Vec<usize> = self.touched(selection).collect();
        let all_in = touched
            .iter()
            .all(|&index| self.list_at(Selection::caret(Position::new(index, 0))) == Some(kind));
        if all_in {
            // Out of the list, last first. Each paragraph leaves on its
            // own, its item's other paragraphs staying; each step moves
            // it a level or stops.
            let mut moved = false;
            for &index in touched.iter().rev() {
                self.isolate(index);
                for _ in 0..=MAX_LIST_LEVEL {
                    if !self.outdent_paragraph(index, Leaving::Paragraph) {
                        break;
                    }
                    moved = true;
                }
            }
            if !moved {
                // Nothing could leave (a namespace clash): no undo step.
                let _unchanged = self.undo.pop();
                self.changed = changed;
            }
            return;
        }
        let style = self.document.list_style(kind);
        let text = self.text_prefix.clone();
        // Paragraphs in a list: that list takes the new style. Others
        // become items of a new list, one list for neighbours.
        let mut previous_new: Option<Vec<usize>> = None;
        for &index in &touched {
            let path = self.unit_path(index);
            if let Some(item) = item_of(&self.blocks, &path) {
                let list = item[..item.len() - 1].to_vec();
                if let Some(Block::Container(list)) = block_at_mut(&mut self.blocks, &list) {
                    let style = Some(style.clone());
                    block::set_text_attribute(
                        &mut list.wrapper.attributes,
                        "style-name",
                        style,
                        &text,
                    );
                }
                previous_new = None;
                continue;
            }
            let Some(block) = take(&mut self.blocks, &path) else {
                continue;
            };
            let mut item = Container::new(ContainerKind::ListItem, &text);
            item.children.push(block);
            // Joins the list just made before it, if that is its
            // neighbour.
            let joins = previous_new.as_ref().is_some_and(|list| {
                list.len() == path.len()
                    && list[..list.len() - 1] == path[..path.len() - 1]
                    && list[list.len() - 1] + 1 == path[path.len() - 1]
            });
            match &previous_new {
                Some(list_path) if joins => {
                    if let Some(Block::Container(list)) = block_at_mut(&mut self.blocks, list_path)
                    {
                        list.children.push(Block::Container(item));
                    }
                }
                _ => {
                    let mut list = Container::new(ContainerKind::List, &text);
                    let style = Some(style.clone());
                    block::set_text_attribute(
                        &mut list.wrapper.attributes,
                        "style-name",
                        style,
                        &text,
                    );
                    list.children.push(Block::Container(item));
                    insert_at(&mut self.blocks, &path, Block::Container(list));
                    previous_new = Some(path);
                }
            }
            self.after_structure();
        }
        self.after_structure();
    }

    /// Indents the list items of the paragraphs `selection` touches, each
    /// once: it goes into a list inside the item before it. Outside a
    /// list, or with no item before it, nothing.
    pub fn indent(&mut self, selection: Selection) {
        let items: Vec<usize> = self
            .selected_items(selection)
            .into_iter()
            .filter(|(_, item)| {
                item.last().is_some_and(|&position| position > 0)
                    && list_style_of(&self.blocks, item)
                        .is_some_and(|(_, level)| level < MAX_LIST_LEVEL)
            })
            .map(|(index, _)| index)
            .collect();
        if items.is_empty() {
            return;
        }
        self.record(ChangeKind::Other, selection);
        for index in items {
            self.indent_paragraph(index);
        }
    }

    /// Outdents the list items of the paragraphs `selection` touches, each
    /// once; from the outermost list, they leave it.
    pub fn outdent(&mut self, selection: Selection) {
        let items: Vec<usize> = self
            .selected_items(selection)
            .into_iter()
            .filter(|(_, item)| item.len() > 1)
            .map(|(index, _)| index)
            .collect();
        if items.is_empty() {
            return;
        }
        self.record(ChangeKind::Other, selection);
        for index in items.into_iter().rev() {
            self.outdent_paragraph(index, Leaving::Item);
        }
    }

    /// The list items the paragraphs `selection` touches are in, each once
    /// with the first of its paragraphs touched, leaving out items inside
    /// another one listed (they move with it).
    fn selected_items(&self, selection: Selection) -> Vec<(usize, Vec<usize>)> {
        let mut items: Vec<(usize, Vec<usize>)> = Vec::new();
        for index in self.touched(selection) {
            let Some(item) = self
                .paths
                .get(index)
                .and_then(|path| item_of(&self.blocks, path))
            else {
                continue;
            };
            if items.iter().any(|(_, seen)| item.starts_with(seen)) {
                continue;
            }
            items.push((index, item));
        }
        items
    }

    /// The path of paragraph `index`, or of the numbered paragraph holding
    /// it: what a list wraps.
    fn unit_path(&self, index: usize) -> Vec<usize> {
        let path = self.paths.get(index).cloned().unwrap_or_default();
        let parent = &path[..path.len().saturating_sub(1)];
        match block_at(&self.blocks, parent) {
            Some(Block::Container(container))
                if container.kind == ContainerKind::NumberedParagraph =>
            {
                parent.to_vec()
            }
            _ => path,
        }
    }

    /// Makes paragraph `index` the first block of a list item of its own:
    /// the blocks before it in its item stay there, it and those after it
    /// go into a new item after that one.
    fn isolate(&mut self, index: usize) {
        let Some(path) = self.paths.get(index).cloned() else {
            return;
        };
        let Some(item) = item_of(&self.blocks, &path) else {
            return;
        };
        let position = path[path.len() - 1];
        if path.len() != item.len() + 1 || position == 0 {
            return;
        }
        let Some(Block::Container(old)) = block_at_mut(&mut self.blocks, &item) else {
            return;
        };
        let rest = old.children.split_off(position);
        let new_item = Container {
            kind: ContainerKind::ListItem,
            wrapper: without_ids(&old.wrapper),
            children: rest,
        };
        insert_after(&mut self.blocks, &item, Block::Container(new_item));
        self.after_structure();
    }

    /// Moves the list item of paragraph `index` into a list inside the item
    /// before it.
    fn indent_paragraph(&mut self, index: usize) {
        let Some(item) = self
            .paths
            .get(index)
            .and_then(|path| item_of(&self.blocks, path))
        else {
            return;
        };
        let position = item[item.len() - 1];
        if position == 0 {
            return;
        }
        let text = self.text_prefix.clone();
        let list_path = item[..item.len() - 1].to_vec();
        let Some(Block::Container(list)) = block_at_mut(&mut self.blocks, &list_path) else {
            return;
        };
        let style = list
            .wrapper
            .attribute(namespace::TEXT, "style-name")
            .map(str::to_owned);
        let Some(Block::Container(_)) = list.children.get(position - 1) else {
            return;
        };
        let moved = list.children.remove(position);
        let Some(Block::Container(previous)) = list.children.get_mut(position - 1) else {
            return;
        };
        match previous.children.last_mut() {
            Some(Block::Container(inner)) if inner.kind == ContainerKind::List => {
                inner.children.push(moved);
            }
            _ => {
                let mut inner = Container::new(ContainerKind::List, &text);
                // Nested lists continue the outer one's style.
                block::set_text_attribute(
                    &mut inner.wrapper.attributes,
                    "style-name",
                    style,
                    &text,
                );
                inner.children.push(moved);
                previous.children.push(Block::Container(inner));
            }
        }
        self.after_structure();
    }

    /// Moves the list item of paragraph `index` out by one level, keeping
    /// the reading order: into the outer list after the item holding its
    /// list, or, from the outermost list, out of lists. The items after it
    /// stay in a list of their own after it (or, nested, inside it).
    /// Out of the outermost list, `leaving` says what goes. Whether
    /// anything moved.
    fn outdent_paragraph(&mut self, index: usize, leaving: Leaving) -> bool {
        let Some(path) = self.paths.get(index).cloned() else {
            return false;
        };
        let Some(item) = item_of(&self.blocks, &path) else {
            return false;
        };
        let position = item[item.len() - 1];
        let list_path = item[..item.len() - 1].to_vec();
        if list_path.is_empty()
            || !matches!(
                block_at(&self.blocks, &list_path),
                Some(Block::Container(list)) if list.kind == ContainerKind::List
            )
        {
            // An item outside a list: nowhere to go.
            return false;
        }
        // The item the list stands directly in, if any.
        let outer = item_of_container(&self.blocks, &list_path)
            .filter(|outer| outer.len() + 1 == list_path.len());
        // The item leaves its list (and, out of lists, its own wrapper):
        // what they declare must move to the root, or nothing moves.
        let mut declarations = Vec::new();
        for wrapped in [&list_path, &item] {
            if let Some(Block::Container(container)) = block_at(&self.blocks, wrapped) {
                declarations.extend(container.wrapper.attributes.iter().cloned());
            }
        }
        if !self.document.declare(&declarations) {
            return false;
        }
        let text = self.text_prefix.clone();
        let Some(Block::Container(list)) = block_at_mut(&mut self.blocks, &list_path) else {
            return false;
        };
        let mut after = list.children.split_off(position);
        let Block::Container(mut moved) = after.remove(0) else {
            list.children.append(&mut after);
            return false;
        };
        // Leaving lists, the item's other blocks stay in the list, at the
        // head of the tail, unnumbered.
        if outer.is_none() && leaving == Leaving::Paragraph && moved.children.len() > 1 {
            let rest = moved.children.split_off(1);
            let mut header = Container::new(ContainerKind::ListHeader, &text);
            header.wrapper.attributes = moved
                .wrapper
                .attributes
                .iter()
                .filter(|attribute| attribute.declared_prefix().is_some())
                .cloned()
                .collect();
            header.children = rest;
            after.insert(0, Block::Container(header));
        }
        let tail = (!after.is_empty()).then(|| {
            let mut wrapper = without_ids(&list.wrapper);
            // A numbered list goes on counting after the item taken out.
            let continues = Some("true".to_owned());
            block::set_text_attribute(
                &mut wrapper.attributes,
                "continue-numbering",
                continues,
                &text,
            );
            Container {
                kind: ContainerKind::List,
                wrapper,
                children: after,
            }
        });
        let list_empty = list.children.is_empty();
        match outer {
            Some(outer) => {
                // The outer item's blocks after the list come after the
                // moved item's, as they did.
                let list_index = list_path[list_path.len() - 1];
                let Some(Block::Container(outer_item)) = block_at_mut(&mut self.blocks, &outer)
                else {
                    return false;
                };
                let rest = outer_item.children.split_off(list_index + 1);
                moved.children.extend(tail.map(Block::Container));
                moved.children.extend(rest);
                insert_after(&mut self.blocks, &outer, Block::Container(moved));
                if list_empty {
                    // The list is inside the outer item, before the moved
                    // one: removing it shifts nothing after.
                    let _emptied = take(&mut self.blocks, &list_path);
                }
            }
            None => {
                // What the item declared is at the root now (above).
                let mut blocks = moved.children;
                blocks.extend(tail.map(Block::Container));
                for block in blocks.into_iter().rev() {
                    insert_after(&mut self.blocks, &list_path, block);
                }
                if list_empty {
                    remove_and_prune(&mut self.blocks, &list_path, &text);
                }
            }
        }
        self.after_structure();
        true
    }
}

/// The formatting `wrappers`' spans set, resolved through their styles.
fn span_properties(editor: &Editor, wrappers: &[Arc<Wrapper>]) -> TextProperties {
    let sheet = editor.document.style_sheet();
    let mut properties = TextProperties::default();
    for wrapper in wrappers {
        if wrapper.is(namespace::TEXT, "span")
            && let Some(style) = wrapper.attribute(namespace::TEXT, "style-name")
        {
            properties = sheet.text(&properties, style);
        }
    }
    properties
}

/// The wrappers text typed at `offset` takes: those of the unit before it
/// (after it at the start), without a link it would only extend at its
/// end.
fn inherited_wrappers(runs: &[Run], offset: usize) -> Vec<Arc<Wrapper>> {
    let before = offset.checked_sub(1).and_then(|probe| run_at(runs, probe));
    let after = run_at(runs, offset);
    let Some(run) = before.or(after) else {
        return Vec::new();
    };
    let inside_link = |run: Option<&Run>| {
        run.is_some_and(|run| run.wrappers().iter().any(|w| w.is(namespace::TEXT, "a")))
    };
    let keep_link = inside_link(before) && inside_link(after);
    run.wrappers()
        .iter()
        .filter(|wrapper| keep_link || !wrapper.is(namespace::TEXT, "a"))
        .cloned()
        .collect()
}

/// A run's length in offsets.
fn run_len(run: &Run) -> usize {
    match run {
        Run::Text { text, .. } => utf16_len(text),
        Run::Object { node, .. } => usize::from(html::object_shows(node)),
    }
}

fn runs_len(runs: &[Run]) -> usize {
    runs.iter().map(run_len).sum()
}

fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// The run holding the unit at `offset`.
fn run_at(runs: &[Run], offset: usize) -> Option<&Run> {
    let mut start = 0;
    for run in runs {
        let length = run_len(run);
        if length > 0 && offset < start + length {
            return Some(run);
        }
        start += length;
    }
    None
}

/// `offset`, moved back out of the middle of a surrogate pair and to the
/// paragraph's end at most.
fn boundary(runs: &[Run], offset: usize) -> usize {
    let mut start = 0;
    for run in runs {
        let length = run_len(run);
        if offset < start + length {
            if let Run::Text { text, .. } = run {
                let mut at = start;
                for c in text.chars() {
                    if at + c.len_utf16() > offset {
                        return at;
                    }
                    at += c.len_utf16();
                }
            }
            return offset;
        }
        start += length;
    }
    start
}

/// `offset`, moved forward out of the middle of a surrogate pair.
fn boundary_up(runs: &[Run], offset: usize) -> usize {
    let length = runs_len(runs);
    if offset >= length {
        return length;
    }
    let down = boundary(runs, offset);
    if down == offset { offset } else { down + 2 }
}

/// Which side of a cut the objects that take no room (bookmarks,
/// comments) right at it go to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Marks {
    /// Before the cut: the start of a deletion keeps them.
    Left,
    /// After the cut: the end of a deletion keeps them.
    Right,
}

/// `runs` split at `offset`, with the marks right at it on the side
/// `marks` says.
fn split_runs(runs: &[Run], offset: usize, marks: Marks) -> (Vec<Run>, Vec<Run>) {
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut start = 0;
    for run in runs {
        let length = run_len(run);
        let at_cut = length == 0 && start == offset;
        if at_cut {
            match marks {
                Marks::Left => left.push(run.clone()),
                Marks::Right => right.push(run.clone()),
            }
        } else if start + length <= offset {
            left.push(run.clone());
        } else if start >= offset {
            right.push(run.clone());
        } else if let Run::Text { text, wrappers } = run {
            let mut at = start;
            let mut cut = text.len();
            for (index, c) in text.char_indices() {
                if at >= offset {
                    cut = index;
                    break;
                }
                at += c.len_utf16();
            }
            let (a, b) = text.split_at(cut);
            left.push(Run::Text {
                text: a.to_owned(),
                wrappers: wrappers.clone(),
            });
            right.push(Run::Text {
                text: b.to_owned(),
                wrappers: wrappers.clone(),
            });
        } else {
            left.push(run.clone());
        }
        start += length;
    }
    (left, right)
}

/// Where every paragraph is, in reading order.
fn paragraph_paths(blocks: &[Block]) -> Vec<Vec<usize>> {
    fn walk(blocks: &[Block], prefix: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        for (index, block) in blocks.iter().enumerate() {
            prefix.push(index);
            match block {
                Block::Paragraph(_) => out.push(prefix.clone()),
                Block::Container(container) => walk(&container.children, prefix, out),
                Block::Other(_) => {}
            }
            prefix.pop();
        }
    }
    let mut out = Vec::new();
    walk(blocks, &mut Vec::new(), &mut out);
    out
}

fn block_at<'b>(blocks: &'b [Block], path: &[usize]) -> Option<&'b Block> {
    let (&first, rest) = path.split_first()?;
    let block = blocks.get(first)?;
    if rest.is_empty() {
        return Some(block);
    }
    match block {
        Block::Container(container) => block_at(&container.children, rest),
        Block::Paragraph(_) | Block::Other(_) => None,
    }
}

fn block_at_mut<'b>(blocks: &'b mut [Block], path: &[usize]) -> Option<&'b mut Block> {
    let (&first, rest) = path.split_first()?;
    let block = blocks.get_mut(first)?;
    if rest.is_empty() {
        return Some(block);
    }
    match block {
        Block::Container(container) => block_at_mut(&mut container.children, rest),
        Block::Paragraph(_) | Block::Other(_) => None,
    }
}

/// The list of blocks holding the block at `path`, and its index there.
fn siblings_mut<'b>(
    blocks: &'b mut Vec<Block>,
    path: &[usize],
) -> Option<(&'b mut Vec<Block>, usize)> {
    let (&last, parent) = path.split_last()?;
    if parent.is_empty() {
        return Some((blocks, last));
    }
    match block_at_mut(blocks, parent)? {
        Block::Container(container) => Some((&mut container.children, last)),
        Block::Paragraph(_) | Block::Other(_) => None,
    }
}

fn insert_after(blocks: &mut Vec<Block>, path: &[usize], block: Block) {
    if let Some((siblings, index)) = siblings_mut(blocks, path) {
        siblings.insert((index + 1).min(siblings.len()), block);
    }
}

fn insert_at(blocks: &mut Vec<Block>, path: &[usize], block: Block) {
    if let Some((siblings, index)) = siblings_mut(blocks, path) {
        siblings.insert(index.min(siblings.len()), block);
    }
}

fn take(blocks: &mut Vec<Block>, path: &[usize]) -> Option<Block> {
    let (siblings, index) = siblings_mut(blocks, path)?;
    (index < siblings.len()).then(|| siblings.remove(index))
}

/// Removes the block at `path`, then the containers it leaves empty that
/// mean nothing empty: lists, items, sections. A table cell left empty
/// gets an empty paragraph instead, named with `text`, the text prefix.
fn remove_and_prune(blocks: &mut Vec<Block>, path: &[usize], text: &str) {
    // The block itself isn't wanted back.
    let _removed = take(blocks, path);
    let mut parent = path[..path.len().saturating_sub(1)].to_vec();
    while !parent.is_empty() {
        let Some(Block::Container(container)) = block_at_mut(blocks, &parent) else {
            return;
        };
        if !container.children.is_empty() {
            return;
        }
        match container.kind {
            ContainerKind::TableCell => {
                container
                    .children
                    .push(Block::Paragraph(Paragraph::new(text, None)));
                return;
            }
            ContainerKind::List
            | ContainerKind::ListItem
            | ContainerKind::ListHeader
            | ContainerKind::Section
            | ContainerKind::NumberedParagraph => {
                let _emptied = take(blocks, &parent);
                parent.pop();
            }
            _ => return,
        }
    }
}

/// The innermost table cell around `path`, as a path.
fn cell_of(blocks: &[Block], path: &[usize]) -> Option<Vec<usize>> {
    innermost(blocks, path, |kind| kind == ContainerKind::TableCell)
}

/// The innermost list item (or header) holding the block at `path`
/// directly or in its blocks, as a path; not if a table cell comes
/// between.
fn item_of(blocks: &[Block], path: &[usize]) -> Option<Vec<usize>> {
    let item = innermost(blocks, path, |kind| {
        matches!(kind, ContainerKind::ListItem | ContainerKind::ListHeader)
    })?;
    let cell = cell_of(blocks, path);
    match cell {
        Some(cell) if cell.len() > item.len() => None,
        _ => Some(item),
    }
}

/// The list item holding the container at `path`, if any.
fn item_of_container(blocks: &[Block], path: &[usize]) -> Option<Vec<usize>> {
    item_of(blocks, path).filter(|item| item.len() < path.len())
}

/// The path of the innermost container around `path` (not the block
/// itself) whose kind passes `wanted`.
fn innermost(
    blocks: &[Block],
    path: &[usize],
    wanted: impl Fn(ContainerKind) -> bool,
) -> Option<Vec<usize>> {
    let mut found = None;
    let mut level = blocks;
    for depth in 0..path.len().saturating_sub(1) {
        let Some(Block::Container(container)) = level.get(path[depth]) else {
            break;
        };
        if wanted(container.kind) {
            found = Some(path[..=depth].to_vec());
        }
        level = &container.children;
    }
    found
}

/// The list style in force at `path` and how deep in lists it is (from
/// 1), if it is in a list.
fn list_style_of(blocks: &[Block], path: &[usize]) -> Option<(Option<String>, usize)> {
    let mut style = None;
    let mut level = 0;
    let mut current = blocks;
    for &index in &path[..path.len().saturating_sub(1)] {
        let Some(Block::Container(container)) = current.get(index) else {
            break;
        };
        match container.kind {
            ContainerKind::List => {
                level += 1;
                if let Some(name) = container.wrapper.attribute(namespace::TEXT, "style-name") {
                    style = Some(name.to_owned());
                }
            }
            ContainerKind::TableCell => {
                style = None;
                level = 0;
            }
            _ => {}
        }
        current = &container.children;
    }
    (level > 0).then_some((style, level))
}

/// `wrapper` for a copy that follows it: without its ids (`xml:id`,
/// `text:id`), which must stay unique, and without a numbering start
/// (`text:start-value`, `text:restart-numbering`), which would count the
/// copy from the same number again.
fn without_ids(wrapper: &Wrapper) -> Wrapper {
    let once = ["id", "start-value", "restart-numbering"];
    Wrapper {
        attributes: wrapper
            .attributes
            .iter()
            .filter(|attribute| {
                !attribute.is(namespace::XML, "id")
                    && !once
                        .iter()
                        .any(|local| attribute.is(namespace::TEXT, local))
            })
            .cloned()
            .collect(),
        ..wrapper.clone()
    }
}

/// Adds an empty paragraph to `blocks` if they hold none: there must be
/// somewhere to type.
fn keep_a_paragraph(blocks: &mut Vec<Block>, text: &str) {
    if paragraph_paths(blocks).is_empty() {
        blocks.push(Block::Paragraph(Paragraph::new(text, None)));
    }
}
