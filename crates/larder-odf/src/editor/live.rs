//! What editing a text document together needs of the editor (D-109):
//! no snapshot history, and text copied out by value to put back.

use super::Editor;
use super::Marks;
use super::Position;
use super::Recording;
use super::Selection;
use super::cell_of;
use super::list_style_of;
use super::paste::PasteAs;
use super::runs_len;
use super::span_properties;
use super::split_runs;
use crate::PastedList;
use crate::PastedParagraph;
use crate::PastedRun;
use crate::Run;
use crate::html;
use crate::namespace;

impl Editor {
    /// Stops keeping the document before each change for undo, and
    /// forgets what was kept: edited together, undo is by operation.
    pub fn forget_history(&mut self) {
        self.recording = Recording::Off;
        self.undo.clear();
        self.redo.clear();
        self.last = None;
    }

    /// What all the paragraphs may read as together
    /// ([`crate::Limits::max_text`]).
    #[must_use]
    pub(crate) fn max_text(&self) -> usize {
        self.limits.max_text
    }

    /// How deep in lists paragraph `index` is: 0 outside any.
    #[must_use]
    pub fn list_depth(&self, index: usize) -> usize {
        self.list_level(index)
    }

    /// Every paragraph's text, in reading order
    /// ([`Editor::paragraph_text`]).
    #[must_use]
    pub fn paragraph_texts(&self) -> Vec<String> {
        (0..self.paragraph_count())
            .map(|index| self.paragraph_text(index))
            .collect()
    }

    /// What lies from `start` to `end`, by value, to put back with
    /// [`Editor::restore`]: one paragraph for each it touches, the first
    /// and last only from and to those places. Each says its kind,
    /// alignment and list; each run all of its formatting.
    ///
    /// `None` if it holds what can't be put back so: a picture or other
    /// object that shows, or paragraphs of different table cells.
    #[must_use]
    pub fn copy_out(&self, start: Position, end: Position) -> Option<Vec<PastedParagraph>> {
        let (start, end) = Selection {
            anchor: start,
            focus: end,
        }
        .ordered();
        let (start, end) = (self.clamp(start), self.clamp(end));
        let cell = cell_of(&self.blocks, self.paths.get(start.paragraph)?);
        let mut paragraphs = Vec::new();
        for index in start.paragraph..=end.paragraph {
            let path = self.paths.get(index)?;
            if cell_of(&self.blocks, path) != cell {
                return None;
            }
            let paragraph = self.paragraph(index)?;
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
            let rest = split_runs(paragraph.runs(), from, Marks::Left).1;
            let middle = split_runs(&rest, to.saturating_sub(from), Marks::Right).0;
            let mut runs = Vec::new();
            for run in middle {
                match run {
                    Run::Text { text, wrappers } => {
                        let link = wrappers
                            .iter()
                            .find(|wrapper| wrapper.is(namespace::TEXT, "a"))
                            .and_then(|link| link.attribute(namespace::XLINK, "href"))
                            // One that isn't safe isn't put back.
                            .filter(|href| html::is_safe_link(href))
                            .map(str::to_owned);
                        runs.push(PastedRun {
                            text,
                            format: span_properties(self, &wrappers),
                            link,
                        });
                    }
                    Run::Object { node, .. } if html::object_shows(&node) => return None,
                    // A mark (a bookmark, an empty span) isn't put back.
                    Run::Object { .. } => {}
                }
            }
            let here = Selection::caret(Position::new(index, 0));
            let list = list_style_of(&self.blocks, path)
                .filter(|(_, level)| *level > 0)
                .and_then(|(_, level)| {
                    Some(PastedList {
                        kind: self.list_at(here)?,
                        level,
                    })
                });
            paragraphs.push(PastedParagraph {
                kind: self.paragraph_kind(here)?,
                align: self.align_at(here),
                list,
                runs,
            });
        }
        Some(paragraphs)
    }

    /// Replaces `selection` with `paragraphs` from [`Editor::copy_out`]:
    /// each run with only its own formatting, each paragraph but a first
    /// joining text in the lists it says. The caret after them.
    pub fn restore(&mut self, selection: Selection, paragraphs: &[PastedParagraph]) -> Position {
        if paragraphs.is_empty() {
            return self.delete(selection, super::ChangeKind::Other);
        }
        self.paste_as(selection, paragraphs, PasteAs::Restored)
    }
}
