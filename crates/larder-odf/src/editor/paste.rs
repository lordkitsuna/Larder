//! Formatted paste into the editor (D-083).

use super::Editor;
use super::Leaving;
use super::MAX_LIST_LEVEL;
use super::Position;
use super::Selection;
use super::inherited_wrappers;
use super::list_style_of;
use crate::Align;
use crate::ChangeKind;
use crate::ParagraphKind;
use crate::PastedList;
use crate::PastedParagraph;

impl Editor {
    /// Replaces `selection` with `paragraphs` (from
    /// [`crate::pasted_paragraphs`]), as one undo step. The caret after
    /// them.
    ///
    /// Text keeps the formatting it came with, over that of the text where
    /// it goes. The first pasted paragraph joins the paragraph at the
    /// selection, keeping its kind, unless that one was empty. The others
    /// take their kind, alignment and list; the last joins the text that
    /// was after the selection, which takes them too. When nothing pasted
    /// is in a list, paragraphs stay in the list they are pasted into, as
    /// plain text pastes.
    pub fn insert_pasted(
        &mut self,
        selection: Selection,
        paragraphs: &[PastedParagraph],
    ) -> Position {
        self.paste_as(selection, paragraphs, PasteAs::Pasted)
    }

    /// Replaces `selection` with `paragraphs` as [`Editor::insert_pasted`]
    /// does, `how` they were taken.
    pub(super) fn paste_as(
        &mut self,
        selection: Selection,
        paragraphs: &[PastedParagraph],
        how: PasteAs,
    ) -> Position {
        if paragraphs.is_empty() {
            return self.clamp(selection.focus);
        }
        self.record(ChangeKind::Other, selection);
        self.paused = true;
        let mut at = self.delete_range(selection);
        let first_was_empty = self.paragraph_len(at.paragraph) == 0;
        // Where the paste goes: what a pasted paragraph without an
        // alignment of its own goes back to, when a split copied the
        // alignment of the pasted paragraph before it.
        let destination = Destination {
            kind: self.paragraph_kind(Selection::caret(at)),
            align: self.align_at(Selection::caret(at)),
        };
        let lists =
            how == PasteAs::Restored || paragraphs.iter().any(|paragraph| paragraph.list.is_some());
        for (index, paragraph) in paragraphs.iter().enumerate() {
            if index > 0 {
                at = self.split(Selection::caret(at));
            }
            if index > 0 || first_was_empty {
                // The alignment a split copied: the previous paragraph's,
                // if it was pasted with one.
                let copied = (index > 1 || (index == 1 && first_was_empty))
                    .then(|| paragraphs[index - 1].align)
                    .flatten();
                self.shape_pasted(at, paragraph, lists, copied, destination, how);
            }
            // Each run is formatted over what the paragraph has where the
            // paste goes, not over the run pasted before it.
            let base = match how {
                PasteAs::Pasted => self
                    .paragraph(at.paragraph)
                    .map(|here| inherited_wrappers(here.runs(), at.offset))
                    .unwrap_or_default(),
                // Its runs hold all their formatting.
                PasteAs::Restored => Vec::new(),
            };
            for run in &paragraph.runs {
                if run.text.is_empty() {
                    continue;
                }
                let start = at;
                at = self.insert_over(at, &run.text, &base, &run.format);
                if let Some(link) = &run.link {
                    self.set_link(
                        Selection {
                            anchor: start,
                            focus: at,
                        },
                        Some(link),
                    );
                }
            }
        }
        self.paused = false;
        self.last = None;
        at
    }

    /// Gives the paragraph at `at` the kind, alignment and list of
    /// `pasted`. Without an alignment of its own, one `copied` from the
    /// pasted paragraph before it goes back to the destination's (or, for
    /// another kind, its style's); one put back is aligned to the start.
    /// With `lists` false (nothing pasted is in a list), its list is left
    /// as it is.
    fn shape_pasted(
        &mut self,
        at: Position,
        pasted: &PastedParagraph,
        lists: bool,
        copied: Option<Align>,
        destination: Destination,
        how: PasteAs,
    ) {
        let here = Selection::caret(at);
        if self.paragraph_kind(here) != Some(pasted.kind) {
            self.set_paragraph_kind(here, pasted.kind);
        }
        let current = self.align_at(here);
        let wanted = match pasted.align {
            Some(align) => Some(align),
            // Put back, no alignment is the default one.
            None if how == PasteAs::Restored => Some(Align::Start),
            None if copied.is_some() && current == copied => Some(
                if destination.kind == Some(pasted.kind) {
                    destination.align
                } else {
                    self.style_align(at.paragraph)
                }
                .unwrap_or(Align::Start),
            ),
            None => None,
        };
        if let Some(align) = wanted
            && current != Some(align)
        {
            self.set_align(here, align);
        }
        if lists {
            self.list_pasted(at.paragraph, pasted.list);
        }
    }

    /// The alignment paragraph `index`'s named style gives, under any
    /// automatic style of its own.
    fn style_align(&self, index: usize) -> Option<Align> {
        let style = self.paragraph(index)?.style()?;
        let sheet = self.document.style_sheet();
        let named = sheet.parent(style).unwrap_or(style);
        sheet.paragraph(Some(named)).align
    }

    /// Puts paragraph `index` in a list of `list`'s kind at its level, or
    /// out of every list for `None`.
    fn list_pasted(&mut self, index: usize, list: Option<PastedList>) {
        let here = Selection::caret(Position::new(index, 0));
        let Some(list) = list else {
            self.leave_lists(index);
            return;
        };
        if self.list_level(index) == 0 {
            self.toggle_list(here, list.kind);
        }
        let wanted = list.level.clamp(1, MAX_LIST_LEVEL);
        for _ in 0..MAX_LIST_LEVEL {
            let level = self.list_level(index);
            if level < wanted {
                self.indent(here);
            } else if level > wanted {
                self.outdent(here);
            }
            if self.list_level(index) == level {
                // There or stuck (no item before it to go into).
                break;
            }
        }
        if self.list_at(here) != Some(list.kind) {
            if self.list_level(index) == 1 {
                // A pasted list doesn't restyle the list it lands in: an
                // item of the other kind starts a list of its own.
                self.leave_lists(index);
            }
            // Nested, the list is mostly the paste's own: restyled.
            self.toggle_list(here, list.kind);
        }
    }

    /// How deep in lists paragraph `index` is: 0 outside any.
    pub(super) fn list_level(&self, index: usize) -> usize {
        self.paths
            .get(index)
            .and_then(|path| list_style_of(&self.blocks, path))
            .map_or(0, |(_, level)| level)
    }

    /// Takes paragraph `index` out of every list, alone.
    fn leave_lists(&mut self, index: usize) {
        if self.list_level(index) == 0 {
            return;
        }
        self.isolate(index);
        for _ in 0..=MAX_LIST_LEVEL {
            if !self.outdent_paragraph(index, Leaving::Paragraph) {
                break;
            }
        }
    }
}

/// How paragraphs to paste were taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PasteAs {
    /// From elsewhere: their formatting goes over that where they go,
    /// and their lists only if some are in one.
    Pasted,
    /// From this document, to put back ([`Editor::copy_out`]): their
    /// formatting is all they have, and each is in the lists it says.
    Restored,
}

/// The kind and alignment of the paragraph a paste goes into.
#[derive(Debug, Clone, Copy)]
struct Destination {
    kind: Option<ParagraphKind>,
    align: Option<Align>,
}
