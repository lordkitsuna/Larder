//! Text document edits as operations, for editing together (D-109).
//!
//! The scheme is the spreadsheets' (D-108): the server orders changes,
//! moves a late one through those made since its revision, and makes it
//! whole or not at all; a browser keeps the confirmed copy and makes its
//! own changes not yet confirmed again on top. Every copy makes the same
//! operations in the same order with the same code, so all end the same.
//!
//! Where a change moves the text is found by comparing the paragraphs'
//! text before and after it: one [`Region`] an operation. Places in
//! other operations follow it. Undo puts back, by value, what an
//! operation's selection covered before it ([`Editor::copy_out`]).

use std::collections::VecDeque;

use serde::Deserialize;
use serde::Serialize;

use crate::Align;
use crate::ChangeKind;
use crate::Editor;
use crate::ListKind;
use crate::MAX_PASTED_BYTES;
use crate::MAX_PASTED_PARAGRAPHS;
use crate::MAX_PICTURE_BYTES;
use crate::MAX_TABLE_SIDE;
use crate::ParagraphKind;
use crate::PastedParagraph;
use crate::Position;
use crate::Selection;
use crate::TableChange;
use crate::TextProperties;
use crate::html::is_safe_link;
use crate::sheet_ops::MAX_CHANGE_OPS;
use crate::sheet_ops::MAX_WAITING_OPS;
use crate::sheet_ops::Received;
use crate::sheet_ops::Step;

/// The most changes the server keeps, for changes made on older
/// revisions.
pub const MAX_TEXT_LOG: usize = 1024;

/// The most the changes the server keeps hold, about, in bytes.
pub const MAX_TEXT_LOG_BYTES: usize = 64 << 20;

/// The most one change holds, about, in bytes.
pub const MAX_CHANGE_BYTES: usize = 4 << 20;

/// The most paragraphs one change puts in or out of lists.
pub const MAX_LIST_PARAGRAPHS: usize = 2_000;

/// The most changes of its own a browser can undo.
pub const MAX_LIVE_UNDO: usize = 100;

/// The longest link an operation sets, in bytes.
pub const MAX_LINK_BYTES: usize = 8 * 1024;

/// The longest value of a format an operation sets (a font name, a
/// colour), in bytes.
pub const MAX_FORMAT_VALUE_BYTES: usize = 256;

/// One edit of a text document. Places are those of the document it is
/// made on; the editor keeps them inside it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum TextOp {
    /// Replaces the selection with text, formatted as the text before
    /// it, with `format` over that ([`Editor::insert_text`]).
    Insert {
        /// Where.
        at: Selection,
        /// Line breaks as `'\n'`.
        text: String,
        /// Formatting chosen at the caret, waiting for typing.
        format: Option<TextProperties>,
    },
    /// Deletes what the selection covers.
    Delete {
        /// What.
        at: Selection,
    },
    /// Enter ([`Editor::split`]).
    Split {
        /// Where.
        at: Selection,
    },
    /// A plain-text paste, lines as paragraphs ([`Editor::insert_lines`]).
    Lines {
        /// Where.
        at: Selection,
        /// The text.
        text: String,
    },
    /// A formatted paste ([`Editor::insert_pasted`]).
    Paste {
        /// Where.
        at: Selection,
        /// What.
        paragraphs: Vec<PastedParagraph>,
    },
    /// Puts back what [`Editor::copy_out`] took ([`Editor::restore`]):
    /// undo.
    Restore {
        /// Where.
        at: Selection,
        /// What.
        paragraphs: Vec<PastedParagraph>,
    },
    /// Applies what `change` sets ([`Editor::format`]).
    Format {
        /// What.
        at: Selection,
        /// The formatting.
        change: TextProperties,
    },
    /// Takes away direct formatting ([`Editor::clear_format`]).
    ClearFormat {
        /// What.
        at: Selection,
    },
    /// Makes the text a link, or no link ([`Editor::set_link`]).
    Link {
        /// What.
        at: Selection,
        /// Where it goes.
        href: Option<String>,
    },
    /// A paragraph style ([`Editor::set_paragraph_kind`]).
    Kind {
        /// The paragraphs it touches.
        at: Selection,
        /// The kind.
        kind: ParagraphKind,
    },
    /// Alignment ([`Editor::set_align`]).
    Align {
        /// The paragraphs it touches.
        at: Selection,
        /// The alignment.
        align: Align,
    },
    /// A list on or off ([`Editor::toggle_list`]).
    List {
        /// The paragraphs it touches.
        at: Selection,
        /// The kind of list.
        kind: ListKind,
    },
    /// A list level deeper ([`Editor::indent`]).
    Indent {
        /// The paragraphs it touches.
        at: Selection,
    },
    /// A list level less ([`Editor::outdent`]).
    Outdent {
        /// The paragraphs it touches.
        at: Selection,
    },
    /// A new table ([`Editor::insert_table`]).
    Table {
        /// Where.
        at: Selection,
        /// Rows, at most [`MAX_TABLE_SIDE`].
        rows: usize,
        /// Columns, at most [`MAX_TABLE_SIDE`].
        columns: usize,
    },
    /// A row or column more or less ([`Editor::change_table`]).
    ChangeTable {
        /// In the table.
        at: Selection,
        /// The change.
        change: TableChange,
    },
    /// A picture in place of the selection ([`Editor::insert_picture`]).
    /// Its bytes travel by value, like a paste's; like a table, it is
    /// not undone: the undo steps before it go.
    Picture {
        /// Where.
        at: Selection,
        /// The picture's bytes.
        bytes: Vec<u8>,
        /// The title to show it.
        title: String,
    },
}

/// Why an operation isn't made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextError {
    /// It, or the document after it, is past a limit.
    TooLarge,
    /// It isn't an operation an editor takes (a heading level past 6).
    BadOp,
}

/// Where an operation changed the text: what lay from `start` to
/// `removed` lies from `start` to `made` after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Region {
    /// The first place that changed.
    pub start: Position,
    /// The end of what changed, before.
    pub removed: Position,
    /// The end of what changed, after.
    pub made: Position,
}

/// Which way a place at the edge of a [`Region`] goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bias {
    /// Before what was made there.
    Before,
    /// After it.
    After,
}

impl Region {
    /// Where the paragraphs `after` differ from `before`; `None` if their
    /// texts are the same.
    #[must_use]
    pub fn between(before: &[String], after: &[String]) -> Option<Self> {
        Self::around(before, after, None)
    }

    /// Where the paragraphs `after` differ from `before`, taking in at
    /// least `within` (the selection an operation changed, from start to
    /// end): the same text can lie on both sides of a change, and only
    /// the operation knows where it was.
    fn around(
        before: &[String],
        after: &[String],
        within: Option<(Position, Position)>,
    ) -> Option<Self> {
        let shorter = before.len().min(after.len());
        let mut first = before
            .iter()
            .zip(after)
            .take_while(|(old, new)| old == new)
            .count();
        if first == before.len() && first == after.len() {
            return None;
        }
        if let Some((start, _)) = within {
            first = first.min(start.paragraph);
        }
        let after_end = within.map_or(usize::MAX, |(_, end)| {
            before.len().saturating_sub(end.paragraph.saturating_add(1))
        });
        let mut last = before
            .iter()
            .rev()
            .zip(after.iter().rev())
            .take((shorter - first).min(after_end))
            .take_while(|(old, new)| old == new)
            .count();
        // Each side keeps a paragraph that differs, where a break went or
        // came.
        if first + last == shorter {
            if last > 0 {
                last -= 1;
            } else {
                first = first.saturating_sub(1);
            }
        }
        let old_last = before.len().checked_sub(last + 1)?;
        let new_last = after.len().checked_sub(last + 1)?;
        let units = |text: &str| text.encode_utf16().collect::<Vec<_>>();
        let (old_first, new_first) = (units(before.get(first)?), units(after.get(first)?));
        let same = old_first
            .iter()
            .zip(&new_first)
            .take_while(|(old, new)| old == new)
            .count()
            .min(match within {
                Some((start, _)) if start.paragraph == first => start.offset,
                _ => usize::MAX,
            });
        // Not inside a surrogate pair.
        let same = match same.checked_sub(1).and_then(|at| old_first.get(at)) {
            Some(unit) if (0xD800..0xDC00).contains(unit) => same - 1,
            _ => same,
        };
        let (old_end, new_end) = (units(before.get(old_last)?), units(after.get(new_last)?));
        let room = |at: usize, length: usize| {
            if at == first {
                length.saturating_sub(same)
            } else {
                usize::MAX
            }
        };
        let kept = match within {
            Some((_, end)) if end.paragraph == old_last => old_end.len().saturating_sub(end.offset),
            _ => usize::MAX,
        };
        let tail = old_end
            .iter()
            .rev()
            .zip(new_end.iter().rev())
            .take(
                room(old_last, old_end.len())
                    .min(room(new_last, new_end.len()))
                    .min(kept),
            )
            .take_while(|(old, new)| old == new)
            .count();
        let tail = match old_end
            .len()
            .checked_sub(tail)
            .and_then(|at| old_end.get(at))
        {
            Some(unit) if tail > 0 && (0xDC00..0xE000).contains(unit) => tail - 1,
            _ => tail,
        };
        Some(Self {
            start: Position::new(first, same),
            removed: Position::new(old_last, old_end.len() - tail),
            made: Position::new(new_last, new_end.len() - tail),
        })
    }

    /// Where `place`, before the change, is after it. A place in what
    /// changed goes to its start; one at the start of something made
    /// goes before or after it as `bias` says.
    #[must_use]
    pub fn map(&self, place: Position, bias: Bias) -> Position {
        let at_start = place == self.start && self.start == self.removed;
        if place < self.start || (at_start && bias == Bias::Before) {
            return place;
        }
        if place < self.removed {
            return self.start;
        }
        if place.paragraph == self.removed.paragraph {
            Position::new(
                self.made.paragraph,
                self.made
                    .offset
                    .saturating_add(place.offset - self.removed.offset),
            )
        } else {
            Position::new(
                (place.paragraph - self.removed.paragraph).saturating_add(self.made.paragraph),
                place.offset,
            )
        }
    }

    /// The change back: what lies from `start` to `made` goes back to
    /// lying from `start` to `removed`.
    #[must_use]
    pub fn inverse(&self) -> Self {
        Self {
            start: self.start,
            removed: self.made,
            made: self.removed,
        }
    }

    /// This region, of a change made on the same text as `other`'s, moved
    /// to where it is after `other`; at the same place, it goes as
    /// `bias` says.
    #[must_use]
    pub fn after(&self, other: &Self, bias: Bias) -> Self {
        let start = other.map(self.start, bias);
        let removed = if self.start == self.removed {
            start
        } else {
            other.map(self.removed, Bias::Before).max(start)
        };
        // What it made has the same shape from its new start.
        let lines = self.made.paragraph.saturating_sub(self.start.paragraph);
        let made = if lines == 0 {
            Position::new(
                start.paragraph,
                start
                    .offset
                    .saturating_add(self.made.offset.saturating_sub(self.start.offset)),
            )
        } else {
            Position::new(start.paragraph.saturating_add(lines), self.made.offset)
        };
        Self {
            start,
            removed,
            made,
        }
    }

    /// `selection` after the change: its ends go inside what was made at
    /// them (a caret before it), or for `Bias::After` around it (a caret
    /// becomes a selection of what was made there).
    #[must_use]
    pub fn map_selection(&self, selection: Selection, outside: Bias) -> Selection {
        if selection.is_caret() && outside == Bias::Before {
            return Selection::caret(self.map(selection.focus, Bias::Before));
        }
        let forward = selection.anchor <= selection.focus;
        let (start, end) = selection.ordered();
        let (start_bias, end_bias) = match outside {
            Bias::After => (Bias::Before, Bias::After),
            Bias::Before => (Bias::After, Bias::Before),
        };
        let start = self.map(start, start_bias);
        let end = self.map(end, end_bias).max(start);
        if forward {
            Selection {
                anchor: start,
                focus: end,
            }
        } else {
            Selection {
                anchor: end,
                focus: start,
            }
        }
    }
}

impl TextOp {
    /// Its selection.
    fn at(&self) -> Selection {
        match self {
            Self::Insert { at, .. }
            | Self::Delete { at }
            | Self::Split { at }
            | Self::Lines { at, .. }
            | Self::Paste { at, .. }
            | Self::Restore { at, .. }
            | Self::Format { at, .. }
            | Self::ClearFormat { at }
            | Self::Link { at, .. }
            | Self::Kind { at, .. }
            | Self::Align { at, .. }
            | Self::List { at, .. }
            | Self::Indent { at }
            | Self::Outdent { at }
            | Self::Table { at, .. }
            | Self::ChangeTable { at, .. }
            | Self::Picture { at, .. } => *at,
        }
    }

    /// Its selection, to change.
    fn at_mut(&mut self) -> &mut Selection {
        match self {
            Self::Insert { at, .. }
            | Self::Delete { at }
            | Self::Split { at }
            | Self::Lines { at, .. }
            | Self::Paste { at, .. }
            | Self::Restore { at, .. }
            | Self::Format { at, .. }
            | Self::ClearFormat { at }
            | Self::Link { at, .. }
            | Self::Kind { at, .. }
            | Self::Align { at, .. }
            | Self::List { at, .. }
            | Self::Indent { at }
            | Self::Outdent { at }
            | Self::Table { at, .. }
            | Self::ChangeTable { at, .. }
            | Self::Picture { at, .. } => at,
        }
    }

    /// Whether this is an operation an editor takes, its sizes within
    /// the limits: checked before anything is done with it.
    ///
    /// # Errors
    /// [`TextError`].
    pub fn check(&self) -> Result<(), TextError> {
        let value = |value: &Option<String>| {
            value
                .as_ref()
                .is_none_or(|value| value.len() <= MAX_FORMAT_VALUE_BYTES)
        };
        let format = |format: &TextProperties| {
            value(&format.font_family)
                && value(&format.font_size)
                && value(&format.color)
                && value(&format.highlight)
        };
        let kind = |kind: ParagraphKind| match kind {
            ParagraphKind::Heading(level) => (1..=6).contains(&level),
            _ => true,
        };
        let fits = |ok: bool| if ok { Ok(()) } else { Err(TextError::TooLarge) };
        match self {
            Self::Insert {
                text, format: set, ..
            } => fits(text.len() <= MAX_PASTED_BYTES && set.as_ref().is_none_or(format)),
            Self::Lines { text, .. } => fits(
                text.len() <= MAX_PASTED_BYTES && self.new_paragraphs() <= MAX_PASTED_PARAGRAPHS,
            ),
            Self::Paste { paragraphs, .. } | Self::Restore { paragraphs, .. } => {
                if paragraphs.len() > MAX_PASTED_PARAGRAPHS {
                    return Err(TextError::TooLarge);
                }
                let mut bytes = 0_usize;
                for paragraph in paragraphs {
                    if !kind(paragraph.kind) {
                        return Err(TextError::BadOp);
                    }
                    for run in &paragraph.runs {
                        if !format(&run.format) {
                            return Err(TextError::TooLarge);
                        }
                        if run.link.as_deref().is_some_and(|link| !is_safe_link(link)) {
                            return Err(TextError::BadOp);
                        }
                        bytes = bytes
                            .saturating_add(run.text.len())
                            .saturating_add(run.link.as_ref().map_or(0, String::len))
                            // Each run costs something, empty or not.
                            .saturating_add(16);
                    }
                }
                fits(bytes <= MAX_PASTED_BYTES)
            }
            Self::Format { change, .. } => fits(format(change)),
            Self::Link { href, .. } => {
                if href.as_deref().is_some_and(|href| !is_safe_link(href)) {
                    return Err(TextError::BadOp);
                }
                fits(
                    href.as_ref()
                        .is_none_or(|href| href.len() <= MAX_LINK_BYTES),
                )
            }
            Self::Kind { kind: set, .. } => {
                if kind(*set) {
                    Ok(())
                } else {
                    Err(TextError::BadOp)
                }
            }
            Self::Table { rows, columns, .. } => {
                fits(*rows <= MAX_TABLE_SIDE && *columns <= MAX_TABLE_SIDE)
            }
            Self::Picture { bytes, .. } => {
                if bytes.len() > MAX_PICTURE_BYTES {
                    return Err(TextError::TooLarge);
                }
                if crate::picture_type(bytes).is_none() {
                    return Err(TextError::BadOp);
                }
                Ok(())
            }
            Self::Delete { .. }
            | Self::Split { .. }
            | Self::ClearFormat { .. }
            | Self::Align { .. }
            | Self::List { .. }
            | Self::Indent { .. }
            | Self::Outdent { .. }
            | Self::ChangeTable { .. } => Ok(()),
        }
    }

    /// This operation, made before the change `region` stands for, moved
    /// to mean the same after it: its selection's ends stay inside what
    /// was made at them.
    #[must_use]
    pub fn after(mut self, region: &Region) -> Self {
        let at = self.at_mut();
        *at = region.map_selection(*at, Bias::Before);
        self
    }

    /// How many paragraphs it may make.
    fn new_paragraphs(&self) -> usize {
        match self {
            Self::Lines { text, .. } => text.matches('\n').count(),
            Self::Paste { paragraphs, .. } | Self::Restore { paragraphs, .. } => paragraphs.len(),
            Self::Table { rows, columns, .. } => rows.saturating_mul(*columns).saturating_add(1),
            Self::Split { .. } => 1,
            _ => 0,
        }
    }

    /// About how many bytes it holds.
    fn weight(&self) -> usize {
        let paragraphs = |paragraphs: &[PastedParagraph]| {
            paragraphs
                .iter()
                .flat_map(|paragraph| &paragraph.runs)
                .map(|run| {
                    run.text
                        .len()
                        .saturating_add(run.link.as_ref().map_or(0, String::len))
                        .saturating_add(64)
                })
                .fold(0, usize::saturating_add)
        };
        let held = match self {
            Self::Insert { text, .. } | Self::Lines { text, .. } => text.len(),
            Self::Paste {
                paragraphs: held, ..
            }
            | Self::Restore {
                paragraphs: held, ..
            } => paragraphs(held),
            Self::Link { href, .. } => href.as_ref().map_or(0, String::len),
            Self::Picture { bytes, .. } => bytes.len(),
            _ => 0,
        };
        held.saturating_add(128)
    }
}

/// An operation and where it changes the text, as made where it was
/// made: what moves the operations after it in the same change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlacedOp {
    /// The operation.
    pub op: TextOp,
    /// Where it changed the text; `None` if it didn't, or isn't known.
    pub region: Option<Region>,
}

impl From<TextOp> for PlacedOp {
    fn from(op: TextOp) -> Self {
        Self { op, region: None }
    }
}

/// The operations `ops`, made one after another on the text before the
/// changes `theirs` (also one after another), moved to mean the same
/// after them; and `theirs` moved to after `ops`. Each operation moves
/// through `theirs` as they are after the operations before it.
fn transform(ops: Vec<PlacedOp>, mut theirs: Vec<Region>) -> (Vec<PlacedOp>, Vec<Region>) {
    let ops = ops
        .into_iter()
        .map(|placed| {
            let PlacedOp { mut op, mut region } = placed;
            for other in &mut theirs {
                op = op.after(other);
                let moved = region.map(|own| own.after(other, Bias::Before));
                if let Some(own) = &region {
                    // Theirs, at the same place, come after this one's.
                    *other = other.after(own, Bias::After);
                }
                region = moved;
            }
            PlacedOp { op, region }
        })
        .collect();
    (ops, theirs)
}

/// The operations `ops`, made one after another before the changes
/// `regions` stand for, moved to mean the same after them.
#[must_use]
pub fn text_ops_after(ops: Vec<PlacedOp>, regions: &[Region]) -> Vec<PlacedOp> {
    transform(ops, regions.to_vec()).0
}

/// Checks each of `ops` ([`TextOp::check`]), and that together they make
/// at most [`MAX_PASTED_PARAGRAPHS`] paragraphs and hold at most
/// [`MAX_CHANGE_BYTES`].
///
/// # Errors
/// The first one's error.
pub fn check_text_ops<'o>(ops: impl IntoIterator<Item = &'o TextOp>) -> Result<(), TextError> {
    let mut paragraphs = 0_usize;
    let mut bytes = 0_usize;
    for op in ops {
        op.check()?;
        paragraphs = paragraphs.saturating_add(op.new_paragraphs());
        bytes = bytes.saturating_add(op.weight());
    }
    if paragraphs > MAX_PASTED_PARAGRAPHS || bytes > MAX_CHANGE_BYTES {
        return Err(TextError::TooLarge);
    }
    Ok(())
}

/// Whether [`Editor::apply`] works out how to undo what it makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Undo {
    /// It does: a browser's own change.
    Build,
    /// It doesn't: the server, or a change made again.
    Skip,
}

/// What [`Editor::apply`] did.
#[derive(Debug, Clone, PartialEq)]
pub struct Applied {
    /// Where each operation changed the text, in turn.
    pub regions: Vec<Option<Region>>,
    /// The operations that undo the change, if asked for and it can be
    /// undone.
    pub undo: Option<Vec<PlacedOp>>,
}

impl Applied {
    /// The operations `ops` it made, with where each changed the text.
    #[must_use]
    pub fn placed(&self, ops: Vec<TextOp>) -> Vec<PlacedOp> {
        ops.into_iter()
            .zip(self.regions.iter().copied())
            .map(|(op, region)| PlacedOp { op, region })
            .collect()
    }
}

impl Editor {
    /// Makes `ops` in turn, all or none; `undo` says whether to work out
    /// how to undo them.
    ///
    /// # Errors
    /// [`TextError`]: nothing changes.
    pub fn apply(&mut self, ops: &[TextOp], undo: Undo) -> Result<Applied, TextError> {
        check_text_ops(ops)?;
        let kept = self.clone();
        let made = self.apply_checked(ops, undo);
        if made.is_err() {
            *self = kept;
        }
        made
    }

    /// [`Editor::apply`], `ops` checked; on an error the editor is left
    /// part changed.
    fn apply_checked(&mut self, ops: &[TextOp], undo: Undo) -> Result<Applied, TextError> {
        let mut texts = self.paragraph_texts();
        let mut regions = Vec::with_capacity(ops.len());
        let mut back = (undo == Undo::Build).then(Vec::new);
        let mut listed = 0_usize;
        for op in ops {
            let (start, end) = op.at().ordered();
            let within = (self.clamp(start), self.clamp(end));
            if matches!(
                op,
                TextOp::List { .. } | TextOp::Indent { .. } | TextOp::Outdent { .. }
            ) {
                // Each paragraph of a list change costs time in the
                // document's length.
                listed = listed
                    .saturating_add(within.1.paragraph - within.0.paragraph)
                    .saturating_add(1);
                if listed > MAX_LIST_PARAGRAPHS {
                    return Err(TextError::TooLarge);
                }
            }
            let undoing = back.as_ref().and_then(|_| self.undoing(op));
            self.apply_one(op)?;
            let now = self.paragraph_texts();
            let region = Region::around(&texts, &now, Some(within));
            back = back.zip(undoing).map(|(mut back, mut undoing)| {
                if let Some(region) = &region {
                    let at = undoing.at();
                    *undoing.at_mut() = region.map_selection(at, Bias::After);
                }
                back.push(PlacedOp {
                    op: undoing,
                    region: region.map(|region| region.inverse()),
                });
                back
            });
            regions.push(region);
            texts = now;
        }
        let size = texts
            .iter()
            .map(|text| text.len().saturating_add(16))
            .fold(0, usize::saturating_add);
        if size > self.max_text() {
            return Err(TextError::TooLarge);
        }
        Ok(Applied {
            regions,
            undo: back.map(|mut back| {
                back.reverse();
                back
            }),
        })
    }

    /// What puts back what `op` changes, made before it; its places are
    /// moved after.
    fn undoing(&self, op: &TextOp) -> Option<TextOp> {
        let (start, end) = op.at().ordered();
        let (start, end) = match op {
            TextOp::Kind { .. }
            | TextOp::Align { .. }
            | TextOp::List { .. }
            | TextOp::Indent { .. }
            | TextOp::Outdent { .. } => {
                // The whole paragraphs.
                let (start, end) = (self.clamp(start), self.clamp(end));
                (
                    Position::new(start.paragraph, 0),
                    Position::new(end.paragraph, self.paragraph_len(end.paragraph)),
                )
            }
            TextOp::Table { .. } | TextOp::ChangeTable { .. } | TextOp::Picture { .. } => {
                return None;
            }
            _ => (self.clamp(start), self.clamp(end)),
        };
        let paragraphs = self.copy_out(start, end)?;
        Some(TextOp::Restore {
            at: Selection {
                anchor: start,
                focus: end,
            },
            paragraphs,
        })
    }

    /// Makes `op`.
    fn apply_one(&mut self, op: &TextOp) -> Result<(), TextError> {
        match op {
            TextOp::Insert { at, text, format } => {
                self.insert_text(*at, text, format.as_ref());
            }
            TextOp::Delete { at } => {
                self.delete(*at, ChangeKind::Other);
            }
            TextOp::Split { at } => {
                self.split(*at);
            }
            TextOp::Lines { at, text } => {
                self.insert_lines(*at, text);
            }
            TextOp::Paste { at, paragraphs } => {
                self.insert_pasted(*at, paragraphs);
            }
            TextOp::Restore { at, paragraphs } => {
                self.restore(*at, paragraphs);
            }
            TextOp::Format { at, change } => self.format(*at, change),
            TextOp::ClearFormat { at } => self.clear_format(*at),
            TextOp::Link { at, href } => self.set_link(*at, href.as_deref()),
            TextOp::Kind { at, kind } => self.set_paragraph_kind(*at, *kind),
            TextOp::Align { at, align } => self.set_align(*at, *align),
            TextOp::List { at, kind } => self.toggle_list(*at, *kind),
            TextOp::Indent { at } => self.indent(*at),
            TextOp::Outdent { at } => self.outdent(*at),
            TextOp::Table { at, rows, columns } => {
                self.insert_table(*at, *rows, *columns);
            }
            TextOp::ChangeTable { at, change } => {
                // Outside a table it changes nothing, on every copy.
                let _ = self.change_table(*at, *change);
            }
            TextOp::Picture { at, bytes, title } => {
                self.insert_picture(*at, bytes.clone(), title)
                    .map_err(picture_refused)?;
            }
        }
        Ok(())
    }
}

/// Why [`Editor::insert_picture`] refused, as an operation's error.
fn picture_refused(refused: crate::PictureRefused) -> TextError {
    match refused {
        crate::PictureRefused::TooLarge | crate::PictureRefused::DocumentFull => {
            TextError::TooLarge
        }
        crate::PictureRefused::NotAPicture | crate::PictureRefused::Unwritable => TextError::BadOp,
    }
}

/// A change the server made: its operations, in order, as made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextChange {
    /// The revision it made.
    pub revision: u64,
    /// The operations.
    pub ops: Vec<TextOp>,
}

/// Why the server didn't make a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextRefusal {
    /// It was made on a revision too old to move it from: load again.
    Behind,
    /// Empty, or too many operations.
    BadChange,
    /// The operations' error.
    Failed(TextError),
}

/// A change made, and where it changed the text.
#[derive(Debug, Clone)]
struct Logged {
    /// The change.
    change: TextChange,
    /// Where its operations changed the text, in turn.
    regions: Vec<Region>,
    /// About how many bytes it holds.
    weight: usize,
}

/// The server's copy of a text document edited together, with the
/// changes it made lately.
#[derive(Debug, Clone)]
pub struct TextAuthority {
    editor: Editor,
    revision: u64,
    /// The last changes, the newest last: at most [`MAX_TEXT_LOG`] of
    /// them, holding at most [`MAX_TEXT_LOG_BYTES`].
    log: VecDeque<Logged>,
    /// What the changes logged hold, in bytes.
    logged: usize,
}

impl TextAuthority {
    /// Starts from `editor` as revision 0, keeping no snapshot history.
    #[must_use]
    pub fn new(mut editor: Editor) -> Self {
        editor.forget_history();
        Self {
            editor,
            revision: 0,
            log: VecDeque::new(),
            logged: 0,
        }
    }

    /// The document as it is.
    #[must_use]
    pub fn editor(&self) -> &Editor {
        &self.editor
    }

    /// The last revision made.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The changes made after `revision`, oldest first; `None` if some
    /// of them aren't kept any more.
    #[must_use]
    pub fn since(&self, revision: u64) -> Option<Vec<TextChange>> {
        self.missed(revision)
            .map(|missed| missed.map(|logged| logged.change.clone()).collect())
    }

    /// The changes made after `revision`, oldest first, if all are kept.
    fn missed(&self, revision: u64) -> Option<impl Iterator<Item = &Logged>> {
        if revision > self.revision {
            return None;
        }
        let missed = usize::try_from(self.revision - revision).ok()?;
        let kept = self.log.len();
        (missed <= kept).then(|| self.log.iter().skip(kept - missed))
    }

    /// Makes `ops`, made one after another on `revision`, after moving
    /// them through the changes since: the change as made, to send to
    /// every copy. The regions `ops` carry only move each other.
    ///
    /// # Errors
    /// [`TextRefusal`]: nothing changes.
    pub fn receive(
        &mut self,
        revision: u64,
        ops: Vec<PlacedOp>,
    ) -> Result<TextChange, TextRefusal> {
        if ops.is_empty() || ops.len() > MAX_CHANGE_OPS {
            return Err(TextRefusal::BadChange);
        }
        check_text_ops(ops.iter().map(|placed| &placed.op)).map_err(TextRefusal::Failed)?;
        let missed = self.missed(revision).ok_or(TextRefusal::Behind)?;
        let ops: Vec<TextOp> = missed
            .fold(ops, |ops, done| text_ops_after(ops, &done.regions))
            .into_iter()
            .map(|placed| placed.op)
            .collect();
        let applied = self
            .editor
            .apply(&ops, Undo::Skip)
            .map_err(TextRefusal::Failed)?;
        self.revision += 1;
        let weight = ops
            .iter()
            .map(TextOp::weight)
            .fold(0, usize::saturating_add);
        let change = TextChange {
            revision: self.revision,
            ops,
        };
        self.log.push_back(Logged {
            change: change.clone(),
            regions: applied.regions.into_iter().flatten().collect(),
            weight,
        });
        self.logged = self.logged.saturating_add(weight);
        while self.log.len() > MAX_TEXT_LOG || self.logged > MAX_TEXT_LOG_BYTES {
            let Some(oldest) = self.log.pop_front() else {
                break;
            };
            self.logged = self.logged.saturating_sub(oldest.weight);
        }
        Ok(change)
    }
}

/// A browser's copy of a text document edited together: the confirmed
/// copy, and its own changes not yet confirmed made again on top.
#[derive(Debug, Clone)]
pub struct TextReplica {
    confirmed: Editor,
    revision: u64,
    /// The change sent, waiting for the server.
    sent: Option<Vec<PlacedOp>>,
    /// Changes made since it was sent, in order.
    waiting: Vec<PlacedOp>,
    /// The confirmed copy with `sent` and `waiting` made on it; `None`
    /// while there are none.
    view: Option<Editor>,
    /// Steps undoing this copy's own changes, the last last: at most
    /// [`MAX_LIVE_UNDO`].
    undo: VecDeque<Vec<PlacedOp>>,
    /// Steps redoing changes undone.
    redo: Vec<Vec<PlacedOp>>,
}

impl TextReplica {
    /// Starts from `editor` at `revision`, keeping no snapshot history.
    #[must_use]
    pub fn new(mut editor: Editor, revision: u64) -> Self {
        editor.forget_history();
        Self {
            confirmed: editor,
            revision,
            sent: None,
            waiting: Vec::new(),
            view: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
        }
    }

    /// The document as this copy shows it.
    #[must_use]
    pub fn view(&self) -> &Editor {
        self.view.as_ref().unwrap_or(&self.confirmed)
    }

    /// The confirmed copy.
    #[must_use]
    pub fn confirmed(&self) -> &Editor {
        &self.confirmed
    }

    /// The last confirmed revision.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether changes of this copy wait to be confirmed.
    #[must_use]
    pub fn unconfirmed(&self) -> bool {
        self.sent.is_some() || !self.waiting.is_empty()
    }

    /// Whether there is a change of this copy's own to undo.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Whether there is a change undone to redo.
    #[must_use]
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Makes `ops` on this copy, to send ([`TextReplica::outgoing`]):
    /// where each changed the text.
    ///
    /// # Errors
    /// The operations' error; nothing changes.
    pub fn edit(&mut self, ops: Vec<TextOp>, step: Step) -> Result<Vec<Option<Region>>, TextError> {
        if ops.is_empty() {
            return Ok(Vec::new());
        }
        if self.waiting.len().saturating_add(ops.len()) > MAX_WAITING_OPS {
            return Err(TextError::TooLarge);
        }
        let view = self.view.get_or_insert_with(|| self.confirmed.clone());
        let applied = match view.apply(&ops, Undo::Build) {
            Ok(applied) => applied,
            Err(error) => {
                if !self.unconfirmed() {
                    self.view = None;
                }
                return Err(error);
            }
        };
        self.waiting.extend(applied.placed(ops));
        match (step, applied.undo) {
            (Step::New, Some(undone)) => {
                self.undo.push_back(undone);
                if self.undo.len() > MAX_LIVE_UNDO {
                    self.undo.pop_front();
                }
                self.redo.clear();
            }
            (Step::New, None) => {
                // Changes before one that can't be undone can't be
                // either.
                self.undo.clear();
                self.redo.clear();
            }
            (Step::Undo, undone) => self.redo.extend(undone),
            (Step::Redo, undone) => self.undo.extend(undone),
        }
        Ok(applied.regions)
    }

    /// Undoes this copy's last change: `false` if there is none, or it
    /// can't be made any more. A step that was refused stays, to be
    /// tried again later.
    #[must_use = "a refused undo is told"]
    pub fn undo(&mut self) -> bool {
        let Some(ops) = self.undo.pop_back() else {
            return false;
        };
        let text: Vec<TextOp> = ops.iter().map(|placed| placed.op.clone()).collect();
        if self.edit(text, Step::Undo).is_ok() {
            return true;
        }
        self.undo.push_back(ops);
        false
    }

    /// Redoes the last change undone: `false` if there is none, or it
    /// can't be made any more. A step that was refused stays, to be
    /// tried again later.
    #[must_use = "a refused redo is told"]
    pub fn redo(&mut self) -> bool {
        let Some(ops) = self.redo.pop() else {
            return false;
        };
        let text: Vec<TextOp> = ops.iter().map(|placed| placed.op.clone()).collect();
        if self.edit(text, Step::Redo).is_ok() {
            return true;
        }
        self.redo.push(ops);
        false
    }

    /// The change to send now, with the revision it is made on, unless
    /// one is already on its way. It counts as sent: it must be sent.
    #[must_use = "the change is sent once"]
    pub fn outgoing(&mut self) -> Option<(u64, Vec<PlacedOp>)> {
        if self.sent.is_some() || self.waiting.is_empty() {
            return None;
        }
        let rest = self
            .waiting
            .split_off(self.waiting.len().min(MAX_CHANGE_OPS));
        let ops = std::mem::replace(&mut self.waiting, rest);
        self.sent = Some(ops.clone());
        Some((self.revision, ops))
    }

    /// Makes `change`, confirmed by the server, on the confirmed copy;
    /// `whose` says if it is the change this copy sent. Returns where
    /// another's change moved the text as this copy shows it, for the
    /// caret.
    ///
    /// # Errors
    /// The copy can't make a change the server made: it no longer
    /// matches the server's and has to be loaded again.
    pub fn confirm(
        &mut self,
        change: &TextChange,
        whose: Received,
    ) -> Result<Vec<Region>, TextError> {
        let applied = self.confirmed.apply(&change.ops, Undo::Skip)?;
        self.revision = change.revision;
        let theirs: Vec<Region> = applied.regions.into_iter().flatten().collect();
        let later = match whose {
            Received::Own => {
                self.sent = None;
                Vec::new()
            }
            Received::Others => {
                // The server makes the change sent after this one: edits
                // made after the change sent move through this one as it
                // is after the one sent.
                let later = match self.sent.take() {
                    Some(sent) => {
                        let (sent, later) = transform(sent, theirs);
                        self.sent = Some(sent);
                        later
                    }
                    None => theirs,
                };
                self.waiting = text_ops_after(std::mem::take(&mut self.waiting), &later);
                for steps in self.undo.iter_mut().chain(self.redo.iter_mut()) {
                    *steps = text_ops_after(std::mem::take(steps), &later);
                }
                later
            }
        };
        self.rebuild();
        Ok(later)
    }

    /// The server refused the change sent: it is dropped.
    pub fn refused(&mut self) {
        self.sent = None;
        self.rebuild();
    }

    /// Shows the picture `part`, not saved yet, from `url` (a `blob:`
    /// URL the page made for it), until the session saves it: on the
    /// confirmed copy and on the view the page draws from.
    pub fn show_picture(&mut self, part: &str, url: &str) {
        self.confirmed.show_local_picture(part, url);
        if let Some(view) = &mut self.view {
            view.show_local_picture(part, url);
        }
    }

    /// Makes the view again: the confirmed copy with the changes not yet
    /// confirmed made on it, those that can't be any more dropped, each
    /// with where it now changes the text.
    fn rebuild(&mut self) {
        if self.sent.is_none() && self.waiting.is_empty() {
            self.view = None;
            return;
        }
        let mut view = self.confirmed.clone();
        if let Some(sent) = &mut self.sent {
            let ops: Vec<TextOp> = sent.iter().map(|placed| placed.op.clone()).collect();
            // One that fails here the server refuses too.
            if let Ok(applied) = view.apply(&ops, Undo::Skip) {
                *sent = applied.placed(ops);
            }
        }
        let ops: Vec<TextOp> = self
            .waiting
            .iter()
            .map(|placed| placed.op.clone())
            .collect();
        self.waiting = match view.apply(&ops, Undo::Skip) {
            Ok(applied) => applied.placed(ops),
            // One by one, those that fail dropped (a failed apply
            // changes nothing).
            Err(_) => ops
                .into_iter()
                .filter_map(|op| {
                    let applied = view.apply(std::slice::from_ref(&op), Undo::Skip).ok()?;
                    applied.placed(vec![op]).pop()
                })
                .collect(),
        };
        self.view = Some(view);
    }
}
