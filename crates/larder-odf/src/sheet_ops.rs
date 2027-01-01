//! Operations on a spreadsheet, for editing it together (D-108).
//!
//! A change is a list of [`SheetOp`]s made on one revision of the
//! spreadsheet. The server keeps the copy that counts
//! ([`SheetAuthority`]): it moves each change's places through the
//! changes made since its revision, runs it, and sends it to everyone
//! in order. Each browser keeps that copy too, with its own changes not
//! yet confirmed run again on top of it ([`SheetReplica`]). Every copy
//! runs the same code on the same operations in the same order, so all
//! end the same.
//!
//! Operations carry formats by value, never by style name: automatic
//! style names depend on the order styles were made in, which differs
//! between a browser's own view and the confirmed copy.

use std::collections::HashMap;
use std::collections::VecDeque;

use serde::Deserialize;
use serde::Serialize;

use crate::data_style::Condition;
use crate::data_style::FormatMap;
use crate::data_style::MAX_FORMAT_MAPS;
use crate::data_style::MAX_FORMAT_PARTS;
use crate::data_style::NumberFormat;
use crate::sheet::Bands;
use crate::sheet::CellRange;
use crate::sheet::CellValue;
use crate::sheet::CellWrite;
use crate::sheet::MAX_CELL_TEXT;
use crate::sheet::MAX_COLUMNS;
use crate::sheet::MAX_ROWS;
use crate::sheet::Sheet;
use crate::sheet::SheetError;
use crate::sheet::Span;
use crate::sheet_edit::Fill;
use crate::sheet_edit::MAX_RANGE_EDIT_CELLS;
use crate::sheet_edit::SortOrder;
use crate::spreadsheet::Spreadsheet;
use crate::style_sheet::Borders;
use crate::style_sheet::CellFormat;
use crate::style_sheet::CellProperties;
use crate::style_sheet::TextProperties;

/// The most operations in one change.
pub const MAX_CHANGE_OPS: usize = 64;

/// The most changes the server keeps to move late ones through: a
/// change made on an older revision is refused, and its browser loads
/// the spreadsheet again.
pub const MAX_SHEET_LOG: usize = 1024;

/// The most operations a browser keeps waiting to send.
pub const MAX_WAITING_OPS: usize = 1024;

/// The most different number formats one pasted clip holds.
pub const MAX_CLIP_NUMBER_FORMATS: usize = 256;

/// One change to a spreadsheet, as its editor makes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SheetOp {
    /// Types `text` into a cell, as [`Spreadsheet::enter`] does.
    Enter {
        /// The sheet, from 0.
        sheet: usize,
        /// The cell's row.
        row: u32,
        /// The cell's column.
        column: u32,
        /// What was typed.
        text: String,
    },
    /// Pastes text from another program, as
    /// [`Spreadsheet::paste_text`] does.
    PasteText {
        /// The sheet.
        sheet: usize,
        /// The first cell's row.
        row: u32,
        /// The first cell's column.
        column: u32,
        /// The text, row by row.
        rows: Vec<Vec<String>>,
    },
    /// Pastes cells copied in Larder, with their formats.
    Paste {
        /// The sheet.
        sheet: usize,
        /// The first cell's row.
        row: u32,
        /// The first cell's column.
        column: u32,
        /// What was copied.
        clip: SharedClip,
    },
    /// Fills a range from its first row or column.
    Fill {
        /// The sheet.
        sheet: usize,
        /// The range.
        range: CellRange,
        /// Which way.
        fill: Fill,
    },
    /// Empties a range's cells, keeping their formats.
    Clear {
        /// The sheet.
        sheet: usize,
        /// The range.
        range: CellRange,
    },
    /// Sorts a range's rows by one column.
    Sort {
        /// The sheet.
        sheet: usize,
        /// The range.
        range: CellRange,
        /// The column sorted by.
        key: u32,
        /// Which way.
        order: SortOrder,
    },
    /// Sets the `Some` parts of `format` on a range. It names no number
    /// format: [`SheetOp::NumberFormat`] does that.
    Format {
        /// The sheet.
        sheet: usize,
        /// The range.
        range: CellRange,
        /// What to set.
        format: CellFormat,
    },
    /// Gives a range a number format with no conditions.
    NumberFormat {
        /// The sheet.
        sheet: usize,
        /// The range.
        range: CellRange,
        /// The format.
        format: NumberFormat,
    },
    /// Merges a range.
    Merge {
        /// The sheet.
        sheet: usize,
        /// The range.
        range: CellRange,
    },
    /// Splits the merge holding a cell, if there is one.
    Unmerge {
        /// The sheet.
        sheet: usize,
        /// The cell's row.
        row: u32,
        /// The cell's column.
        column: u32,
    },
    /// Inserts empty rows or columns.
    InsertBands {
        /// The sheet.
        sheet: usize,
        /// Rows or columns.
        bands: Bands,
        /// The first new one.
        at: u32,
        /// How many.
        count: u32,
    },
    /// Deletes rows or columns.
    DeleteBands {
        /// The sheet.
        sheet: usize,
        /// Rows or columns.
        bands: Bands,
        /// The first deleted.
        at: u32,
        /// How many.
        count: u32,
    },
    /// Gives rows or columns from `at` their sizes and cell formats,
    /// run by run, as an undone delete puts them back.
    BandStyles {
        /// The sheet.
        sheet: usize,
        /// Rows or columns.
        bands: Bands,
        /// The first.
        at: u32,
        /// Their runs, in order.
        runs: Vec<SharedBand>,
    },
    /// Adds an empty sheet.
    AddSheet {
        /// Where.
        index: usize,
        /// Its name.
        name: String,
    },
    /// Renames a sheet.
    RenameSheet {
        /// Which.
        index: usize,
        /// The new name.
        name: String,
    },
    /// Moves a sheet.
    MoveSheet {
        /// From where.
        from: usize,
        /// To where.
        to: usize,
    },
    /// Deletes a sheet; references to it become errors. Its undo brings
    /// it back with everything it held ([`SheetOp::RestoreSheet`]), as
    /// long as it holds no more than [`MAX_RANGE_EDIT_CELLS`] cells or
    /// [`MAX_BAND_RUNS`] runs of rows or columns; past those a delete
    /// can't be undone (D-111).
    DeleteSheet {
        /// Which.
        index: usize,
    },
    /// Brings back a sheet a [`SheetOp::DeleteSheet`] took away, as its
    /// undo does: its name and place, its cells with their values,
    /// formulas and formats, the sizes and formats of its rows and
    /// columns from the first, and its merges. The formulas elsewhere
    /// the delete turned into `#REF!` come back as pastes of the same
    /// undo (D-111).
    RestoreSheet {
        /// Where it goes, from 0, at the end if past them.
        index: usize,
        /// Its name.
        name: String,
        /// Its cells, as a paste puts them back.
        cells: SharedClip,
        /// Its rows' runs, from row 0.
        rows: Vec<SharedBand>,
        /// Its columns' runs, from column 0.
        columns: Vec<SharedBand>,
        /// Its merges.
        merges: Vec<CellRange>,
    },
}

/// Cells copied, their formats by value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SharedClip {
    /// Where the range started: pasted elsewhere, its formulas move by
    /// as much.
    pub row: u32,
    /// Its first column.
    pub column: u32,
    /// What a paste of it writes.
    pub what: Pasted,
    /// Its cells, row by row.
    pub cells: Vec<Vec<SharedCell>>,
}

/// What a paste of a [`SharedClip`] writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pasted {
    /// Values, formulas and formats.
    All,
    /// Values and formulas; the cells keep their formats.
    Values,
    /// Formats; the cells keep their values.
    Formats,
}

/// One copied cell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SharedCell {
    /// Its value.
    pub value: CellValue,
    /// Its formula, with its namespace prefix.
    pub formula: Option<String>,
    /// Its format.
    pub format: SharedFormat,
}

/// A cell format by value.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SharedFormat {
    /// What it sets over a new style's
    /// ([`Spreadsheet::base_cell_format`]), naming no number format.
    pub format: CellFormat,
    /// Its number format.
    pub number: Option<SharedNumberFormat>,
}

/// A run of rows or columns, its size and cell format by value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SharedBand {
    /// How many.
    pub count: u32,
    /// Their width or height, if they have one of their own.
    pub size: Option<String>,
    /// The format of their cells without one of their own, if they
    /// give one.
    pub cell: Option<SharedFormat>,
}

/// The most runs of rows or columns a [`SheetOp::BandStyles`] holds.
pub const MAX_BAND_RUNS: usize = 4096;

/// A number format by value, with the formats its conditions send
/// values to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SharedNumberFormat {
    /// The format, without conditions.
    pub format: NumberFormat,
    /// Its conditions, in order, each with its format (itself without
    /// conditions).
    pub maps: Vec<SharedMap>,
}

/// A condition of a number format and the format it sends values to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SharedMap {
    /// The condition.
    pub condition: Condition,
    /// The format, without conditions of its own.
    pub format: NumberFormat,
}

/// Why the server didn't take a change.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// It was made on a revision older than the server keeps changes
    /// for, or one not made yet.
    #[error("the spreadsheet changed too much meanwhile")]
    Behind,
    /// It has no operations, or more than [`MAX_CHANGE_OPS`].
    #[error("not a change Larder takes")]
    BadChange,
    /// It can't be made on the spreadsheet as it is now.
    #[error("{0}")]
    Failed(SheetError),
}

/// A change the server made, to make on every copy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Confirmed {
    /// The revision it made.
    pub revision: u64,
    /// Its operations, their places moved as the server ran them.
    pub ops: Vec<SheetOp>,
    /// Now, as the server worked formulas out, as a serial date.
    pub now: f64,
}

impl Spreadsheet {
    /// Makes `ops`, in order, all or none; `now` as for
    /// [`Spreadsheet::recalculate`]. The operations undoing them, if
    /// they can be undone.
    ///
    /// # Errors
    /// The first operation's error; nothing changes.
    pub fn apply(&mut self, ops: &[SheetOp], now: f64) -> Result<Option<Vec<SheetOp>>, SheetError> {
        let before = self.clone();
        let mut undo = Some(Vec::new());
        for op in ops {
            match self.apply_one(op, now) {
                Ok(inverse) => {
                    undo = undo.zip(inverse).map(|(later, mut first)| {
                        first.extend(later);
                        first
                    });
                }
                Err(error) => {
                    *self = before;
                    return Err(error);
                }
            }
        }
        Ok(undo)
    }

    /// Makes `op`: the operations undoing it, if it can be undone.
    fn apply_one(&mut self, op: &SheetOp, now: f64) -> Result<Option<Vec<SheetOp>>, SheetError> {
        let undo = match op {
            SheetOp::Enter {
                sheet,
                row,
                column,
                text,
            } => {
                let undo =
                    self.restore(*sheet, cell_range(*row, *column, Span::ONE), Pasted::Values)?;
                self.enter(*sheet, *row, *column, text, now)?;
                undo
            }
            SheetOp::PasteText {
                sheet,
                row,
                column,
                rows,
            } => {
                let span = Span {
                    rows: length(rows.len()),
                    columns: length(rows.iter().map(Vec::len).max().unwrap_or(0)),
                };
                let undo = self.restore(*sheet, cell_range(*row, *column, span), Pasted::Values)?;
                self.paste_text(*sheet, *row, *column, rows, now)?;
                undo
            }
            SheetOp::Paste {
                sheet,
                row,
                column,
                clip,
            } => {
                let span = Span {
                    rows: length(clip.cells.len()),
                    columns: length(clip.cells.iter().map(Vec::len).max().unwrap_or(0)),
                };
                let undo = self.restore(*sheet, cell_range(*row, *column, span), clip.what)?;
                self.paste_shared(*sheet, *row, *column, clip, now)?;
                undo
            }
            SheetOp::Fill { sheet, range, fill } => {
                let undo = self.restore(*sheet, *range, Pasted::All)?;
                self.fill(*sheet, *range, *fill, now)?;
                undo
            }
            SheetOp::Clear { sheet, range } => {
                let undo = self.restore(*sheet, *range, Pasted::Values)?;
                self.clear_range(*sheet, *range, now)?;
                undo
            }
            SheetOp::Sort {
                sheet,
                range,
                key,
                order,
            } => {
                let undo = self.restore(*sheet, *range, Pasted::All)?;
                self.sort_range(*sheet, *range, *key, *order, now)?;
                undo
            }
            SheetOp::Format {
                sheet,
                range,
                format,
            } => {
                if format.cell.data_style.is_some() {
                    return Err(SheetError::BadFormat);
                }
                let undo = self.restore(*sheet, *range, Pasted::Formats)?;
                self.format_range(*sheet, *range, format)?;
                undo
            }
            SheetOp::NumberFormat {
                sheet,
                range,
                format,
            } => {
                if !format.maps.is_empty() {
                    return Err(SheetError::BadFormat);
                }
                let undo = self.restore(*sheet, *range, Pasted::Formats)?;
                self.number_format_range(*sheet, *range, format, now)?;
                undo
            }
            SheetOp::Merge { sheet, range } => {
                self.sheet_mut(*sheet)
                    .ok_or(SheetError::NoSuchSheet)?
                    .merge(*range)?;
                Some(vec![SheetOp::Unmerge {
                    sheet: *sheet,
                    row: range.row,
                    column: range.column,
                }])
            }
            SheetOp::Unmerge { sheet, row, column } => {
                let grid = self.sheet_mut(*sheet).ok_or(SheetError::NoSuchSheet)?;
                let merge = grid.merges().into_iter().find(|merge| {
                    (merge.row..merge.row.saturating_add(merge.span.rows)).contains(row)
                        && (merge.column..merge.column.saturating_add(merge.span.columns))
                            .contains(column)
                });
                match merge {
                    Some(merge) => {
                        grid.unmerge(merge.row, merge.column);
                        Some(vec![SheetOp::Merge {
                            sheet: *sheet,
                            range: merge,
                        }])
                    }
                    None => Some(Vec::new()),
                }
            }
            SheetOp::InsertBands {
                sheet,
                bands,
                at,
                count,
            } => {
                self.insert_bands(*sheet, *bands, *at, *count, now)?;
                Some(vec![SheetOp::DeleteBands {
                    sheet: *sheet,
                    bands: *bands,
                    at: *at,
                    count: *count,
                }])
            }
            SheetOp::DeleteBands {
                sheet,
                bands,
                at,
                count,
            } => {
                let undo = self.deleted_bands(*sheet, *bands, *at, *count)?;
                let merges = self
                    .sheets()
                    .nth(*sheet)
                    .map(Sheet::merges)
                    .unwrap_or_default();
                let before = self.formulas();
                self.delete_bands(*sheet, *bands, *at, *count, now)?;
                let shift = BandShift {
                    sheet: *sheet,
                    bands: *bands,
                    shift: Shift::Delete,
                    at: *at,
                    count: *count,
                };
                undo.zip(before)
                    .zip(self.formulas())
                    .map(|((mut undo, before), after)| {
                        undo.extend(broken_formulas(&before, &after, Some(&shift)));
                        // Merges through the bands are made again whole.
                        let back = BandShift {
                            shift: Shift::Insert,
                            ..shift
                        };
                        for merge in merges {
                            let left = shift.range(*sheet, merge);
                            if left.is_some_and(|left| left.span == merge.span) {
                                continue;
                            }
                            // What is left of it, where the insert puts it.
                            if let Some(left) = left.and_then(|left| back.range(*sheet, left)) {
                                undo.push(SheetOp::Unmerge {
                                    sheet: *sheet,
                                    row: left.row,
                                    column: left.column,
                                });
                            }
                            undo.push(SheetOp::Merge {
                                sheet: *sheet,
                                range: merge,
                            });
                        }
                        undo
                    })
            }
            SheetOp::BandStyles {
                sheet,
                bands,
                at,
                runs,
            } => {
                let total = runs
                    .iter()
                    .try_fold(0_u32, |total, run| total.checked_add(run.count))
                    .ok_or(SheetError::BadRange)?;
                let undo = self.band_runs(*sheet, *bands, *at, total)?;
                self.set_band_runs(*sheet, *bands, *at, runs)?;
                undo.map(|runs| {
                    vec![SheetOp::BandStyles {
                        sheet: *sheet,
                        bands: *bands,
                        at: *at,
                        runs,
                    }]
                })
            }
            SheetOp::AddSheet { index, name } => {
                let at = self.add_sheet(*index, name)?;
                Some(vec![SheetOp::DeleteSheet { index: at }])
            }
            SheetOp::RenameSheet { index, name } => {
                let old = self
                    .sheets()
                    .nth(*index)
                    .ok_or(SheetError::NoSuchSheet)?
                    .name()
                    .to_owned();
                self.rename_sheet(*index, name)?;
                Some(vec![SheetOp::RenameSheet {
                    index: *index,
                    name: old,
                }])
            }
            SheetOp::MoveSheet { from, to } => {
                if !self.move_sheet(*from, *to) {
                    return Err(SheetError::NoSuchSheet);
                }
                Some(vec![SheetOp::MoveSheet {
                    from: *to,
                    to: *from,
                }])
            }
            SheetOp::DeleteSheet { index } => {
                // What the undo needs, as it is before the sheet goes.
                let undo = self.deleted_sheet(*index)?;
                let before = self.formulas();
                self.delete_sheet(*index, now)?;
                let after = self.formulas();
                // The sheet comes back, and with it the formulas
                // elsewhere the delete broke.
                undo.zip(before)
                    .zip(after)
                    .map(|((mut undo, before), after)| {
                        undo.extend(broken_formulas(&before, &after, None));
                        undo
                    })
            }
            SheetOp::RestoreSheet {
                index,
                name,
                cells,
                rows,
                columns,
                merges,
            } => {
                let at = self.add_sheet(*index, name)?;
                if !cells.cells.is_empty() {
                    self.paste_shared(at, cells.row, cells.column, cells, now)?;
                }
                self.set_band_runs(at, Bands::Rows, 0, rows)?;
                self.set_band_runs(at, Bands::Columns, 0, columns)?;
                let grid = self.sheet_mut(at).ok_or(SheetError::NoSuchSheet)?;
                for merge in merges {
                    grid.merge(*merge)?;
                }
                Some(vec![SheetOp::DeleteSheet { index: at }])
            }
        };
        Ok(undo)
    }

    /// The operation putting back what `what` of `range` holds now; none
    /// for a range past [`MAX_RANGE_EDIT_CELLS`] cells (the change then
    /// can't be undone).
    fn restore(
        &self,
        sheet: usize,
        range: CellRange,
        what: Pasted,
    ) -> Result<Option<Vec<SheetOp>>, SheetError> {
        if self.sheets().nth(sheet).is_none() {
            return Err(SheetError::NoSuchSheet);
        }
        match self.share_range(sheet, range, what) {
            Ok(clip) => Ok(Some(vec![SheetOp::Paste {
                sheet,
                row: clip.row,
                column: clip.column,
                clip,
            }])),
            Err(SheetError::TooLarge | SheetError::TooMuchText) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The operations bringing back the sheet at `index` with everything
    /// it holds, as its delete's undo; `None` past
    /// [`MAX_RANGE_EDIT_CELLS`] of its cells or [`MAX_BAND_RUNS`] of its
    /// runs, past which the delete can't be undone (D-111).
    fn deleted_sheet(&self, index: usize) -> Result<Option<Vec<SheetOp>>, SheetError> {
        let grid = self.sheets().nth(index).ok_or(SheetError::NoSuchSheet)?;
        let name = grid.name().to_owned();
        let used = grid.used();
        let merges = grid.merges();
        let cells = if used.rows == 0 || used.columns == 0 {
            SharedClip {
                row: 0,
                column: 0,
                what: Pasted::All,
                cells: Vec::new(),
            }
        } else {
            match self.share_range(index, cell_range(0, 0, used), Pasted::All) {
                Ok(clip) => clip,
                Err(SheetError::TooLarge | SheetError::TooMuchText) => return Ok(None),
                Err(error) => return Err(error),
            }
        };
        let Some(rows) = self.band_runs(index, Bands::Rows, 0, MAX_ROWS)? else {
            return Ok(None);
        };
        let Some(columns) = self.band_runs(index, Bands::Columns, 0, MAX_COLUMNS)? else {
            return Ok(None);
        };
        Ok(Some(vec![SheetOp::RestoreSheet {
            index,
            name,
            cells,
            rows,
            columns,
            merges,
        }]))
    }

    /// The formulas of every sheet, by sheet, row and column, with their
    /// values; `None` past [`MAX_RANGE_EDIT_CELLS`] of them.
    fn formulas(&self) -> Option<Formulas> {
        let mut found = Formulas::new();
        let mut room = true;
        for (index, sheet) in self.sheets().enumerate() {
            sheet.for_each_cell_run(&mut |rows, columns, cell, _| {
                let Some(formula) = cell.formula.as_ref() else {
                    return;
                };
                for row in rows {
                    for column in columns.clone() {
                        if u64::try_from(found.len()).unwrap_or(u64::MAX) >= MAX_RANGE_EDIT_CELLS {
                            room = false;
                            return;
                        }
                        found.insert((index, row, column), (cell.value.clone(), formula.clone()));
                    }
                }
            });
        }
        room.then_some(found)
    }

    /// The operations putting back `count` rows or columns about to be
    /// deleted at `at`: inserted again, then their cells pasted.
    fn deleted_bands(
        &self,
        sheet: usize,
        bands: Bands,
        at: u32,
        count: u32,
    ) -> Result<Option<Vec<SheetOp>>, SheetError> {
        let used = self
            .sheets()
            .nth(sheet)
            .ok_or(SheetError::NoSuchSheet)?
            .used();
        let Some(runs) = self.band_runs(sheet, bands, at, count)? else {
            return Ok(None);
        };
        let insert = vec![
            SheetOp::InsertBands {
                sheet,
                bands,
                at,
                count,
            },
            SheetOp::BandStyles {
                sheet,
                bands,
                at,
                runs,
            },
        ];
        let range = match bands {
            Bands::Rows => {
                let end = at.saturating_add(count).min(used.rows);
                (at < end && used.columns > 0).then(|| CellRange {
                    row: at,
                    column: 0,
                    span: Span {
                        rows: end - at,
                        columns: used.columns,
                    },
                })
            }
            Bands::Columns => {
                let end = at.saturating_add(count).min(used.columns);
                (at < end && used.rows > 0).then(|| CellRange {
                    row: 0,
                    column: at,
                    span: Span {
                        rows: used.rows,
                        columns: end - at,
                    },
                })
            }
        };
        let Some(range) = range else {
            return Ok(Some(insert));
        };
        Ok(self.restore(sheet, range, Pasted::All)?.map(|paste| {
            let mut undo = insert;
            undo.extend(paste);
            undo
        }))
    }

    /// The runs of the `count` rows or columns from `at`, their sizes and
    /// cell formats by value; `None` past [`MAX_BAND_RUNS`] of them.
    fn band_runs(
        &self,
        sheet: usize,
        bands: Bands,
        at: u32,
        count: u32,
    ) -> Result<Option<Vec<SharedBand>>, SheetError> {
        let grid = self.sheets().nth(sheet).ok_or(SheetError::NoSuchSheet)?;
        let end = at.saturating_add(count).min(limit(bands));
        let mut declared = Vec::new();
        match bands {
            Bands::Columns => declared = grid.column_runs(),
            Bands::Rows => grid.for_each_row_run(&mut |rows, band, _| declared.push((rows, band))),
        }
        let base = self.base_cell_format();
        let mut runs = Vec::new();
        let mut next = at;
        for (places, band) in declared {
            let start = places.start.max(at);
            let stop = places.end.min(end);
            if start >= stop {
                continue;
            }
            if runs.len() >= MAX_BAND_RUNS {
                return Ok(None);
            }
            let size = band.style.as_ref().and_then(|_| match bands {
                Bands::Columns => self.column_width(sheet, start),
                Bands::Rows => {
                    let height = self.row_height(sheet, start);
                    height.height.filter(|_| height.fits_contents != Some(true))
                }
            });
            let cell = band
                .cell_style
                .as_deref()
                .map(|style| self.shared_format(Some(style), &base));
            runs.push(SharedBand {
                count: stop - start,
                size,
                cell,
            });
            next = stop;
        }
        if next < end {
            runs.push(SharedBand {
                count: end - next,
                size: None,
                cell: None,
            });
        }
        Ok(Some(runs))
    }

    /// Gives the rows or columns from `at` the sizes and cell formats of
    /// `runs`.
    fn set_band_runs(
        &mut self,
        sheet: usize,
        bands: Bands,
        at: u32,
        runs: &[SharedBand],
    ) -> Result<(), SheetError> {
        if runs.len() > MAX_BAND_RUNS {
            return Err(SheetError::TooLarge);
        }
        let mut start = at;
        for run in runs {
            let end = start.checked_add(run.count).ok_or(SheetError::BadRange)?;
            if run.count == 0 {
                continue;
            }
            if let Some(size) = &run.size {
                match bands {
                    Bands::Columns => self.set_column_width(sheet, start..end, size)?,
                    Bands::Rows => self.set_row_height(sheet, start..end, Some(size))?,
                }
            }
            let style = match &run.cell {
                Some(format) => self.style_of(format)?,
                None => None,
            };
            let grid = self.sheet_mut(sheet).ok_or(SheetError::NoSuchSheet)?;
            let has = match bands {
                Bands::Columns => grid.column(start).cell_style,
                Bands::Rows => grid.row(start).cell_style,
            };
            if style.is_some() || has.is_some() {
                grid.set_band_cell_style(bands, start..end, style.as_deref())?;
            }
            start = end;
        }
        Ok(())
    }

    /// The cells of `range` in the sheet `sheet`, their formats by value.
    ///
    /// # Errors
    /// As [`Spreadsheet::copy_range`].
    pub fn share_range(
        &self,
        sheet: usize,
        range: CellRange,
        what: Pasted,
    ) -> Result<SharedClip, SheetError> {
        let clip = self.copy_range(sheet, range)?;
        let base = self.base_cell_format();
        let mut formats: HashMap<Option<String>, SharedFormat> = HashMap::new();
        let cells = clip
            .cells
            .into_iter()
            .map(|line| {
                line.into_iter()
                    .map(|cell| {
                        let format = if what == Pasted::Values {
                            SharedFormat::default()
                        } else {
                            formats
                                .entry(cell.style.clone())
                                .or_insert_with(|| self.shared_format(cell.style.as_deref(), &base))
                                .clone()
                        };
                        let (value, formula) = if what == Pasted::Formats {
                            (CellValue::Empty, None)
                        } else {
                            (cell.value, cell.formula)
                        };
                        SharedCell {
                            value,
                            formula,
                            format,
                        }
                    })
                    .collect()
            })
            .collect();
        Ok(SharedClip {
            row: clip.row,
            column: clip.column,
            what,
            cells,
        })
    }

    /// The format of the cell style `style` by value: what it sets over
    /// `base`, and its number format.
    fn shared_format(&self, style: Option<&str>, base: &CellFormat) -> SharedFormat {
        let mut format = difference(&self.style_format(style), base);
        let number = format.cell.data_style.take().and_then(|name| {
            let mut format = self.data_styles().get(&name)?.clone();
            let maps = std::mem::take(&mut format.maps)
                .into_iter()
                .filter_map(|map| {
                    let mut mapped = self.data_styles().get(&map.style)?.clone();
                    mapped.maps.clear();
                    Some(SharedMap {
                        condition: map.condition,
                        format: mapped,
                    })
                })
                .collect();
            Some(SharedNumberFormat { format, maps })
        });
        SharedFormat { format, number }
    }

    /// Pastes `clip` with its first cell at `row` and `column` of the
    /// sheet `sheet`, as [`Spreadsheet::paste`] pastes a [`crate::Clip`].
    fn paste_shared(
        &mut self,
        sheet: usize,
        row: u32,
        column: u32,
        clip: &SharedClip,
        now: f64,
    ) -> Result<(), SheetError> {
        let cells: u64 = clip
            .cells
            .iter()
            .map(|line| u64::try_from(line.len()).unwrap_or(u64::MAX))
            .fold(0, u64::saturating_add);
        if cells > MAX_RANGE_EDIT_CELLS {
            return Err(SheetError::TooLarge);
        }
        let down = i64::from(row) - i64::from(clip.row);
        let across = i64::from(column) - i64::from(clip.column);
        let mut styles: StylesMade = HashMap::new();
        let mut numbers = 0_usize;
        let mut writes = Vec::new();
        let mut covered = Span {
            rows: 0,
            columns: 0,
        };
        for (r, line) in (row..MAX_ROWS).zip(&clip.cells) {
            for (c, cell) in (column..MAX_COLUMNS).zip(line) {
                covered.rows = covered.rows.max(r - row + 1);
                covered.columns = covered.columns.max(c - column + 1);
                let style = if clip.what == Pasted::Values {
                    None
                } else {
                    let shared = &cell.format;
                    let known = styles.entry(shared.format.clone()).or_default();
                    let name = match known.iter().find(|(number, _)| *number == shared.number) {
                        Some((_, name)) => name.clone(),
                        None => {
                            numbers += usize::from(shared.number.is_some());
                            if numbers > MAX_CLIP_NUMBER_FORMATS {
                                return Err(SheetError::TooLarge);
                            }
                            let name = self.style_of(shared)?;
                            if let Some(known) = styles.get_mut(&shared.format) {
                                known.push((shared.number.clone(), name.clone()));
                            }
                            name
                        }
                    };
                    Some(name)
                };
                let (value, formula) = if clip.what == Pasted::Formats {
                    let held = self
                        .sheets()
                        .nth(sheet)
                        .ok_or(SheetError::NoSuchSheet)?
                        .cell(r, c);
                    (held.value, held.formula)
                } else {
                    (
                        cell.value.clone(),
                        cell.formula.as_deref().map(|formula| {
                            crate::formula_text::moved_formula(formula, down, across)
                        }),
                    )
                };
                writes.push(CellWrite {
                    row: r,
                    column: c,
                    value,
                    formula,
                    shown: None,
                    style,
                });
            }
        }
        let range = cell_range(row, column, covered);
        self.write_cells(sheet, writes, range, now).map(|_| ())
    }

    /// The cell style of `shared`, made if new.
    fn style_of(&mut self, shared: &SharedFormat) -> Result<Option<String>, SheetError> {
        if shared.format.cell.data_style.is_some() {
            return Err(SheetError::BadFormat);
        }
        let mut format = shared.format.clone();
        if let Some(number) = &shared.number {
            if number.maps.len() > MAX_FORMAT_MAPS {
                return Err(SheetError::TooLarge);
            }
            let mut main = number.format.clone();
            main.maps = number
                .maps
                .iter()
                .map(|map| {
                    let mut mapped = map.format.clone();
                    mapped.maps.clear();
                    Ok(FormatMap {
                        condition: map.condition,
                        style: self.add_number_format(&mapped)?,
                    })
                })
                .collect::<Result<_, SheetError>>()?;
            format.cell.data_style = Some(self.add_number_format(&main)?);
        }
        self.exact_cell_style(&format).map(Some)
    }
}

/// The cell styles a paste made: by format, by number format.
type StylesMade = HashMap<CellFormat, Vec<(Option<SharedNumberFormat>, Option<String>)>>;

/// Formulas by sheet, row and column, with their values.
type Formulas = HashMap<(usize, u32, u32), (CellValue, String)>;

/// The operations putting back the formulas of `before` that `shift`
/// broke (they read `#REF!` in `after` where they didn't): each at its
/// place before the shift, with its value; `None` for a shift moves no
/// place.
fn broken_formulas(before: &Formulas, after: &Formulas, shift: Option<&BandShift>) -> Vec<SheetOp> {
    let mut broken: Vec<(usize, u32, u32)> = after
        .iter()
        .filter(|(_, (_, formula))| formula.contains("#REF!"))
        .filter_map(|(&(sheet, row, column), _)| {
            let back = |bands: Bands, place: u32| match shift {
                Some(shift)
                    if sheet == shift.sheet && bands == shift.bands && place >= shift.at =>
                {
                    place.checked_add(shift.count)
                }
                _ => Some(place),
            };
            Some((
                sheet,
                back(Bands::Rows, row)?,
                back(Bands::Columns, column)?,
            ))
        })
        .filter(|place| {
            before
                .get(place)
                .is_some_and(|(_, formula)| !formula.contains("#REF!"))
        })
        .collect();
    // In an order that doesn't depend on the map's.
    broken.sort_unstable();
    broken
        .into_iter()
        .filter_map(|place| {
            let (value, formula) = before.get(&place)?.clone();
            let (sheet, row, column) = place;
            Some(SheetOp::Paste {
                sheet,
                row,
                column,
                clip: SharedClip {
                    row,
                    column,
                    what: Pasted::Values,
                    cells: vec![vec![SharedCell {
                        value,
                        formula: Some(formula),
                        format: SharedFormat::default(),
                    }]],
                },
            })
        })
        .collect()
}

/// What `format` sets that `base` doesn't, each part either way.
fn difference(format: &CellFormat, base: &CellFormat) -> CellFormat {
    /// `value`, unless it is `base`'s.
    fn unless<T: PartialEq + Clone>(value: &Option<T>, base: &Option<T>) -> Option<T> {
        if value == base { None } else { value.clone() }
    }
    let (text, plain) = (&format.text, &base.text);
    let (cell, empty) = (&format.cell, &base.cell);
    CellFormat {
        text: TextProperties {
            bold: unless(&text.bold, &plain.bold),
            italic: unless(&text.italic, &plain.italic),
            underline: unless(&text.underline, &plain.underline),
            strikethrough: unless(&text.strikethrough, &plain.strikethrough),
            font_family: unless(&text.font_family, &plain.font_family),
            font_size: unless(&text.font_size, &plain.font_size),
            color: unless(&text.color, &plain.color),
            highlight: unless(&text.highlight, &plain.highlight),
            position: unless(&text.position, &plain.position),
        },
        align: unless(&format.align, &base.align),
        cell: CellProperties {
            background: unless(&cell.background, &empty.background),
            borders: Borders {
                top: unless(&cell.borders.top, &empty.borders.top),
                right: unless(&cell.borders.right, &empty.borders.right),
                bottom: unless(&cell.borders.bottom, &empty.borders.bottom),
                left: unless(&cell.borders.left, &empty.borders.left),
            },
            vertical: unless(&cell.vertical, &empty.vertical),
            wrap: unless(&cell.wrap, &empty.wrap),
            data_style: unless(&cell.data_style, &empty.data_style),
        },
    }
}

/// The range of `span` from `row` and `column`.
fn cell_range(row: u32, column: u32, span: Span) -> CellRange {
    CellRange { row, column, span }
}

/// A count of rows or columns, at most the sheet's.
fn length(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// Rows or columns made or taken away by an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shift {
    /// `count` new ones at `at`.
    Insert,
    /// `count` gone from `at`.
    Delete,
}

/// The rows or columns an operation makes or takes away.
#[derive(Debug, Clone, Copy)]
struct BandShift {
    /// The sheet.
    sheet: usize,
    /// Rows or columns.
    bands: Bands,
    /// Made or taken away.
    shift: Shift,
    /// The first.
    at: u32,
    /// How many.
    count: u32,
}

impl BandShift {
    /// The shift `op` makes, if it makes one.
    fn of(op: &SheetOp) -> Option<Self> {
        match *op {
            SheetOp::InsertBands {
                sheet,
                bands,
                at,
                count,
            } => Some(Self {
                sheet,
                bands,
                shift: Shift::Insert,
                at,
                count,
            }),
            SheetOp::DeleteBands {
                sheet,
                bands,
                at,
                count,
            } => Some(Self {
                sheet,
                bands,
                shift: Shift::Delete,
                at,
                count,
            }),
            _ => None,
        }
    }

    /// Where the row or column `place` of `bands` in `sheet` is after
    /// this; `None` if it was deleted or pushed off the sheet.
    fn place(&self, sheet: usize, bands: Bands, place: u32) -> Option<u32> {
        if sheet != self.sheet || bands != self.bands {
            return Some(place);
        }
        let end = self.at.saturating_add(self.count);
        match self.shift {
            Shift::Insert if place >= self.at => {
                let moved = place.checked_add(self.count)?;
                (moved < limit(bands)).then_some(moved)
            }
            Shift::Insert => Some(place),
            Shift::Delete if place >= end => Some(place - self.count),
            Shift::Delete if place >= self.at => None,
            Shift::Delete => Some(place),
        }
    }

    /// Where the rows or columns from `start`, `length` of them, are
    /// after this: grown by rows inserted inside them, shrunk by those
    /// deleted; `None` if all were deleted.
    fn stretch(&self, sheet: usize, bands: Bands, start: u32, length: u32) -> Option<(u32, u32)> {
        if sheet != self.sheet || bands != self.bands {
            return Some((start, length));
        }
        let end = start.saturating_add(length);
        let shift_end = self.at.saturating_add(self.count);
        let (start, length) = match self.shift {
            Shift::Insert if self.at <= start => (start.checked_add(self.count)?, length),
            Shift::Insert if self.at < end => (start, length.saturating_add(self.count)),
            Shift::Insert => (start, length),
            Shift::Delete => {
                let overlap = end.min(shift_end).saturating_sub(start.max(self.at));
                let start = if start >= shift_end {
                    start - self.count
                } else if start >= self.at {
                    self.at
                } else {
                    start
                };
                (start, length - overlap)
            }
        };
        let end = start.checked_add(length)?.min(limit(bands));
        (start < end).then_some((start, end - start))
    }

    /// `range` in `sheet` after this; `None` if all of it was deleted.
    fn range(&self, sheet: usize, range: CellRange) -> Option<CellRange> {
        let (row, rows) = self.stretch(sheet, Bands::Rows, range.row, range.span.rows)?;
        let (column, columns) =
            self.stretch(sheet, Bands::Columns, range.column, range.span.columns)?;
        Some(CellRange {
            row,
            column,
            span: Span { rows, columns },
        })
    }
}

/// How many rows or columns a sheet has.
fn limit(bands: Bands) -> u32 {
    match bands {
        Bands::Rows => MAX_ROWS,
        Bands::Columns => MAX_COLUMNS,
    }
}

/// Where the sheet `index` is after `done`; `None` if it was deleted.
fn sheet_after(index: usize, done: &SheetOp) -> Option<usize> {
    match *done {
        SheetOp::AddSheet { index: added, .. } if index >= added => index.checked_add(1),
        SheetOp::DeleteSheet { index: gone } if index == gone => None,
        SheetOp::DeleteSheet { index: gone } if index > gone => Some(index - 1),
        SheetOp::MoveSheet { from, to } if index == from => Some(to),
        SheetOp::MoveSheet { from, to } if from < index && index <= to => Some(index - 1),
        SheetOp::MoveSheet { from, to } if to <= index && index < from => index.checked_add(1),
        _ => Some(index),
    }
}

/// Where a new sheet meant for `index` goes after `done`.
fn gap_after(index: usize, done: &SheetOp) -> usize {
    match *done {
        SheetOp::AddSheet { index: added, .. } if index >= added => index.saturating_add(1),
        SheetOp::DeleteSheet { index: gone } if index > gone => index - 1,
        SheetOp::MoveSheet { from, to } => {
            let taken = if index > from { index - 1 } else { index };
            if taken > to {
                taken.saturating_add(1)
            } else {
                taken
            }
        }
        _ => index,
    }
}

impl SheetOp {
    /// Whether this is an operation a spreadsheet can take, its sizes
    /// within the limits: checked before anything is done with it.
    ///
    /// # Errors
    /// [`SheetError::BadRange`] for places off the sheet or empty
    /// ranges; [`SheetError::TooLarge`] past a limit.
    pub fn check(&self) -> Result<(), SheetError> {
        let place = |row: u32, column: u32| {
            if row < MAX_ROWS && column < MAX_COLUMNS {
                Ok(())
            } else {
                Err(SheetError::BadRange)
            }
        };
        let range = |range: &CellRange| {
            let fits = |start: u32, length: u32, most: u32| {
                length > 0 && start.checked_add(length).is_some_and(|end| end <= most)
            };
            if fits(range.row, range.span.rows, MAX_ROWS)
                && fits(range.column, range.span.columns, MAX_COLUMNS)
            {
                Ok(())
            } else {
                Err(SheetError::BadRange)
            }
        };
        let cells = |count: usize| {
            if u64::try_from(count).unwrap_or(u64::MAX) <= MAX_RANGE_EDIT_CELLS {
                Ok(())
            } else {
                Err(SheetError::TooLarge)
            }
        };
        let number = |number: &NumberFormat| {
            if number.maps.len() <= MAX_FORMAT_MAPS && number.parts.len() <= MAX_FORMAT_PARTS {
                Ok(())
            } else {
                Err(SheetError::TooLarge)
            }
        };
        let shared = |format: &SharedFormat| match &format.number {
            Some(shared) if shared.maps.len() > MAX_FORMAT_MAPS => Err(SheetError::TooLarge),
            Some(shared) => {
                number(&shared.format)?;
                shared.maps.iter().try_for_each(|map| number(&map.format))
            }
            None => Ok(()),
        };
        match self {
            Self::Enter {
                row, column, text, ..
            } => {
                place(*row, *column)?;
                if text.len() > MAX_CELL_TEXT {
                    return Err(SheetError::TooLarge);
                }
                Ok(())
            }
            Self::PasteText {
                row, column, rows, ..
            } => {
                place(*row, *column)?;
                cells(rows.iter().map(Vec::len).fold(0, usize::saturating_add))
            }
            Self::Paste {
                row, column, clip, ..
            } => {
                place(*row, *column)?;
                place(clip.row, clip.column)?;
                cells(
                    clip.cells
                        .iter()
                        .map(Vec::len)
                        .fold(0, usize::saturating_add),
                )?;
                clip.cells
                    .iter()
                    .flatten()
                    .try_for_each(|cell| shared(&cell.format))
            }
            Self::Unmerge { row, column, .. } => place(*row, *column),
            Self::Fill { range: cells, .. }
            | Self::Clear { range: cells, .. }
            | Self::Format { range: cells, .. }
            | Self::Merge { range: cells, .. } => range(cells),
            Self::NumberFormat {
                range: cells,
                format,
                ..
            } => {
                range(cells)?;
                number(format)
            }
            Self::Sort {
                range: cells, key, ..
            } => {
                range(cells)?;
                if (cells.column..cells.column + cells.span.columns).contains(key) {
                    Ok(())
                } else {
                    Err(SheetError::BadRange)
                }
            }
            Self::InsertBands {
                bands, at, count, ..
            }
            | Self::DeleteBands {
                bands, at, count, ..
            } => {
                if *count > 0
                    && at
                        .checked_add(*count)
                        .is_some_and(|end| end <= limit(*bands))
                {
                    Ok(())
                } else {
                    Err(SheetError::BadRange)
                }
            }
            Self::BandStyles {
                bands, at, runs, ..
            } => {
                if runs.len() > MAX_BAND_RUNS {
                    return Err(SheetError::TooLarge);
                }
                let total = runs
                    .iter()
                    .try_fold(*at, |end, run| end.checked_add(run.count))
                    .ok_or(SheetError::BadRange)?;
                if total > limit(*bands) {
                    return Err(SheetError::BadRange);
                }
                let numbers = runs
                    .iter()
                    .filter(|run| run.cell.as_ref().is_some_and(|cell| cell.number.is_some()))
                    .count();
                if numbers > MAX_CLIP_NUMBER_FORMATS {
                    return Err(SheetError::TooLarge);
                }
                runs.iter()
                    .filter_map(|run| run.cell.as_ref())
                    .try_for_each(shared)
            }
            Self::RestoreSheet {
                cells: clip,
                rows,
                columns,
                merges,
                ..
            } => {
                place(clip.row, clip.column)?;
                cells(
                    clip.cells
                        .iter()
                        .map(Vec::len)
                        .fold(0, usize::saturating_add),
                )?;
                clip.cells
                    .iter()
                    .flatten()
                    .try_for_each(|cell| shared(&cell.format))?;
                // As for [`SheetOp::BandStyles`], run by run.
                let band = |runs: &[SharedBand], bands: Bands| {
                    if runs.len() > MAX_BAND_RUNS {
                        return Err(SheetError::TooLarge);
                    }
                    let total = runs
                        .iter()
                        .try_fold(0_u32, |end, run| end.checked_add(run.count))
                        .ok_or(SheetError::BadRange)?;
                    if total > limit(bands) {
                        return Err(SheetError::BadRange);
                    }
                    let numbers = runs
                        .iter()
                        .filter(|run| run.cell.as_ref().is_some_and(|cell| cell.number.is_some()))
                        .count();
                    if numbers > MAX_CLIP_NUMBER_FORMATS {
                        return Err(SheetError::TooLarge);
                    }
                    runs.iter()
                        .filter_map(|run| run.cell.as_ref())
                        .try_for_each(shared)
                };
                band(rows, Bands::Rows)?;
                band(columns, Bands::Columns)?;
                // Every merge covers at least two cells: at most half
                // the cells a restore carries, the same budget.
                cells(merges.len().saturating_mul(2))?;
                merges.iter().try_for_each(range)
            }
            Self::AddSheet { .. }
            | Self::RenameSheet { .. }
            | Self::MoveSheet { .. }
            | Self::DeleteSheet { .. } => Ok(()),
        }
    }

    /// This operation, made on the spreadsheet before `done`, moved to
    /// mean the same after it: its places follow rows, columns and
    /// sheets inserted, deleted and moved. Nothing if what it changes is
    /// gone; two operations for rows deleted around new ones. Both are
    /// [checked](SheetOp::check) operations.
    #[must_use]
    pub fn after(self, done: &Self) -> Vec<Self> {
        let shift = BandShift::of(done);
        let sheet = |index: usize| sheet_after(index, done);
        let point = |index: usize, row: u32, column: u32| -> Option<(u32, u32)> {
            match &shift {
                Some(shift) => Some((
                    shift.place(index, Bands::Rows, row)?,
                    shift.place(index, Bands::Columns, column)?,
                )),
                None => Some((row, column)),
            }
        };
        let range = |index: usize, range: CellRange| -> Option<CellRange> {
            match &shift {
                Some(shift) => shift.range(index, range),
                None => Some(range),
            }
        };
        let moved = match self {
            Self::Enter {
                sheet: at,
                row,
                column,
                text,
            } => point(at, row, column)
                .zip(sheet(at))
                .map(|((row, column), sheet)| Self::Enter {
                    sheet,
                    row,
                    column,
                    text,
                }),
            Self::PasteText {
                sheet: at,
                row,
                column,
                rows,
            } => point(at, row, column)
                .zip(sheet(at))
                .map(|((row, column), sheet)| Self::PasteText {
                    sheet,
                    row,
                    column,
                    rows,
                }),
            Self::Paste {
                sheet: at,
                row,
                column,
                clip,
            } => point(at, row, column)
                .zip(sheet(at))
                .map(|((row, column), sheet)| Self::Paste {
                    sheet,
                    row,
                    column,
                    clip,
                }),
            Self::Unmerge {
                sheet: at,
                row,
                column,
            } => point(at, row, column)
                .zip(sheet(at))
                .map(|((row, column), sheet)| Self::Unmerge { sheet, row, column }),
            Self::Fill {
                sheet: at,
                range: cells,
                fill,
            } => range(at, cells)
                .zip(sheet(at))
                .map(|(range, sheet)| Self::Fill { sheet, range, fill }),
            Self::Clear {
                sheet: at,
                range: cells,
            } => range(at, cells)
                .zip(sheet(at))
                .map(|(range, sheet)| Self::Clear { sheet, range }),
            Self::Sort {
                sheet: at,
                range: cells,
                key,
                order,
            } => range(at, cells).zip(sheet(at)).map(|(range, sheet)| {
                // The key column follows its column, kept inside.
                let last = range
                    .column
                    .saturating_add(range.span.columns.saturating_sub(1));
                let key = point(at, cells.row, key)
                    .map_or(range.column, |(_, key)| key)
                    .max(range.column)
                    .min(last);
                Self::Sort {
                    sheet,
                    range,
                    key,
                    order,
                }
            }),
            Self::Format {
                sheet: at,
                range: cells,
                format,
            } => range(at, cells)
                .zip(sheet(at))
                .map(|(range, sheet)| Self::Format {
                    sheet,
                    range,
                    format,
                }),
            Self::NumberFormat {
                sheet: at,
                range: cells,
                format,
            } => range(at, cells)
                .zip(sheet(at))
                .map(|(range, sheet)| Self::NumberFormat {
                    sheet,
                    range,
                    format,
                }),
            Self::Merge {
                sheet: at,
                range: cells,
            } => range(at, cells)
                .zip(sheet(at))
                .map(|(range, sheet)| Self::Merge { sheet, range }),
            Self::InsertBands {
                sheet: at,
                bands,
                at: start,
                count,
            } => {
                let start = match &shift {
                    Some(shift) if shift.sheet == at && shift.bands == bands => {
                        let end = shift.at.saturating_add(shift.count);
                        match shift.shift {
                            Shift::Insert if start >= shift.at => start.saturating_add(shift.count),
                            Shift::Delete if start >= end => start - shift.count,
                            Shift::Delete if start > shift.at => shift.at,
                            _ => start,
                        }
                    }
                    _ => start,
                };
                sheet(at)
                    .filter(|_| {
                        start
                            .checked_add(count)
                            .is_some_and(|end| end <= limit(bands))
                    })
                    .map(|sheet| Self::InsertBands {
                        sheet,
                        bands,
                        at: start,
                        count,
                    })
            }
            Self::DeleteBands {
                sheet: at,
                bands,
                at: start,
                count,
            } => {
                let Some(index) = sheet(at) else {
                    return Vec::new();
                };
                let delete = |at: u32, count: u32| Self::DeleteBands {
                    sheet: index,
                    bands,
                    at,
                    count,
                };
                return match &shift {
                    Some(shift)
                        if shift.sheet == at
                            && shift.bands == bands
                            && shift.shift == Shift::Insert
                            && start < shift.at
                            && shift.at < start.saturating_add(count) =>
                    {
                        // New rows inside these are kept: the rows after
                        // them go first, then those before.
                        let before = shift.at - start;
                        let after = count - before;
                        match shift.at.checked_add(shift.count) {
                            Some(moved)
                                if moved
                                    .checked_add(after)
                                    .is_some_and(|end| end <= limit(bands)) =>
                            {
                                vec![delete(moved, after), delete(start, before)]
                            }
                            _ => vec![delete(start, before)],
                        }
                    }
                    Some(shift) => shift
                        .stretch(at, bands, start, count)
                        .map(|(start, count)| delete(start, count))
                        .into_iter()
                        .collect(),
                    None => vec![delete(start, count)],
                };
            }
            Self::BandStyles {
                sheet: at,
                bands,
                at: start,
                runs,
            } => {
                let start = match &shift {
                    Some(shift) => shift.place(at, bands, start),
                    None => Some(start),
                };
                let total = runs
                    .iter()
                    .try_fold(0_u32, |total, run| total.checked_add(run.count));
                start
                    .zip(sheet(at))
                    .filter(|(start, _)| {
                        total
                            .and_then(|total| start.checked_add(total))
                            .is_some_and(|end| end <= limit(bands))
                    })
                    .map(|(start, sheet)| Self::BandStyles {
                        sheet,
                        bands,
                        at: start,
                        runs,
                    })
            }
            Self::AddSheet { index, name } => Some(Self::AddSheet {
                index: gap_after(index, done),
                name,
            }),
            Self::RenameSheet { index, name } => {
                sheet(index).map(|index| Self::RenameSheet { index, name })
            }
            Self::MoveSheet { from, to } => sheet(from).map(|from| Self::MoveSheet {
                from,
                to: sheet(to).unwrap_or(to),
            }),
            Self::DeleteSheet { index } => sheet(index).map(|index| Self::DeleteSheet { index }),
            Self::RestoreSheet {
                index,
                name,
                cells,
                rows,
                columns,
                merges,
            } => Some(Self::RestoreSheet {
                // The sheet isn't there yet to lose or keep its place:
                // where the gap it waits in goes.
                index: gap_after(index, done),
                name,
                cells,
                rows,
                columns,
                merges,
            }),
        };
        moved.into_iter().collect()
    }
}

/// The operations `ops`, made before `done`, moved to mean the same
/// after each of `done` in turn ([`SheetOp::after`]).
#[must_use]
pub fn ops_after(ops: Vec<SheetOp>, done: &[SheetOp]) -> Vec<SheetOp> {
    done.iter().fold(ops, |ops, done| {
        ops.into_iter().flat_map(|op| op.after(done)).collect()
    })
}

/// Checks each of `ops` ([`SheetOp::check`]).
///
/// # Errors
/// The first one's error.
pub fn check_ops(ops: &[SheetOp]) -> Result<(), SheetError> {
    ops.iter().try_for_each(SheetOp::check)
}

/// The server's copy of a spreadsheet edited together, with the changes
/// it made lately.
#[derive(Debug, Clone)]
pub struct SheetAuthority {
    spreadsheet: Spreadsheet,
    revision: u64,
    /// The last changes, the newest last: [`MAX_SHEET_LOG`] of them.
    log: VecDeque<Confirmed>,
}

impl SheetAuthority {
    /// Starts from `spreadsheet` as revision 0.
    #[must_use]
    pub fn new(spreadsheet: Spreadsheet) -> Self {
        Self {
            spreadsheet,
            revision: 0,
            log: VecDeque::new(),
        }
    }

    /// The spreadsheet as it is.
    #[must_use]
    pub fn spreadsheet(&self) -> &Spreadsheet {
        &self.spreadsheet
    }

    /// The last revision made.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The changes made after `revision`, oldest first; `None` if some
    /// of them aren't kept any more.
    #[must_use]
    pub fn since(&self, revision: u64) -> Option<Vec<Confirmed>> {
        self.missed(revision)
            .map(|missed| missed.cloned().collect())
    }

    /// The changes made after `revision`, oldest first, if all are kept.
    fn missed(&self, revision: u64) -> Option<impl Iterator<Item = &Confirmed>> {
        if revision > self.revision {
            return None;
        }
        let missed = usize::try_from(self.revision - revision).ok()?;
        let kept = self.log.len();
        (missed <= kept).then(|| self.log.iter().skip(kept - missed))
    }

    /// Makes `ops`, made on `revision`, after moving them through the
    /// changes since: the change as made, to send to every copy.
    ///
    /// # Errors
    /// [`Refusal`]: nothing changes.
    pub fn receive(
        &mut self,
        revision: u64,
        ops: Vec<SheetOp>,
        now: f64,
    ) -> Result<Confirmed, Refusal> {
        if ops.is_empty() || ops.len() > MAX_CHANGE_OPS {
            return Err(Refusal::BadChange);
        }
        check_ops(&ops).map_err(Refusal::Failed)?;
        let missed = self.missed(revision).ok_or(Refusal::Behind)?;
        let ops = missed.fold(ops, |ops, done| ops_after(ops, &done.ops));
        if ops.is_empty() {
            return Err(Refusal::Failed(SheetError::BadRange));
        }
        // Rows deleted around new ones split in two.
        if ops.len() > MAX_CHANGE_OPS {
            return Err(Refusal::BadChange);
        }
        self.spreadsheet.apply(&ops, now).map_err(Refusal::Failed)?;
        self.revision += 1;
        let confirmed = Confirmed {
            revision: self.revision,
            ops,
            now,
        };
        self.log.push_back(confirmed.clone());
        while self.log.len() > MAX_SHEET_LOG {
            self.log.pop_front();
        }
        Ok(confirmed)
    }
}

/// A browser's copy of a spreadsheet edited together: the confirmed
/// copy, and its own changes not yet confirmed made again on top.
#[derive(Debug, Clone)]
pub struct SheetReplica {
    confirmed: Spreadsheet,
    revision: u64,
    /// The change sent, waiting for the server.
    sent: Option<Vec<SheetOp>>,
    /// Changes made since it was sent, in order.
    waiting: Vec<SheetOp>,
    /// The confirmed copy with `sent` and `waiting` made on it; `None`
    /// while there are none.
    view: Option<Spreadsheet>,
    /// Steps undoing this copy's own changes, the last last; at most
    /// [`crate::MAX_LIVE_UNDO`].
    undo: Vec<Vec<SheetOp>>,
    /// Steps redoing changes undone.
    redo: Vec<Vec<SheetOp>>,
}

/// What a confirmed change did to a [`SheetReplica`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Received {
    /// It was this copy's own change.
    Own,
    /// It was someone else's.
    Others,
}

/// How a change was made on a [`SheetReplica`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// A new change: it can be undone, and undone changes can't be
    /// redone any more.
    New,
    /// An undo: it can be redone.
    Undo,
    /// A redo: it can be undone again.
    Redo,
}

impl SheetReplica {
    /// Starts from `spreadsheet` at `revision`.
    #[must_use]
    pub fn new(spreadsheet: Spreadsheet, revision: u64) -> Self {
        Self {
            confirmed: spreadsheet,
            revision,
            sent: None,
            waiting: Vec::new(),
            view: None,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    /// The spreadsheet as this copy shows it.
    #[must_use]
    pub fn view(&self) -> &Spreadsheet {
        self.view.as_ref().unwrap_or(&self.confirmed)
    }

    /// The confirmed copy.
    #[must_use]
    pub fn confirmed(&self) -> &Spreadsheet {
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

    /// Makes `ops` on this copy, to send ([`SheetReplica::outgoing`]).
    ///
    /// # Errors
    /// The operations' error; nothing changes.
    pub fn edit(&mut self, ops: Vec<SheetOp>, now: f64, step: Step) -> Result<(), SheetError> {
        if ops.is_empty() {
            return Ok(());
        }
        check_ops(&ops)?;
        if self.waiting.len().saturating_add(ops.len()) > MAX_WAITING_OPS {
            return Err(SheetError::TooLarge);
        }
        let view = self.view.get_or_insert_with(|| self.confirmed.clone());
        let undone = match view.apply(&ops, now) {
            Ok(undone) => undone,
            Err(error) => {
                if !self.unconfirmed() {
                    self.view = None;
                }
                return Err(error);
            }
        };
        self.waiting.extend(ops);
        match (step, undone) {
            (Step::New, Some(undone)) => {
                self.undo.push(undone);
                if self.undo.len() > crate::MAX_LIVE_UNDO {
                    self.undo.remove(0);
                }
                self.redo.clear();
            }
            (Step::New, None) => {
                // Changes before one that can't be undone can't be
                // either: their places may be gone.
                self.undo.clear();
                self.redo.clear();
            }
            (Step::Undo, undone) => self.redo.extend(undone),
            (Step::Redo, undone) => self.undo.extend(undone),
        }
        Ok(())
    }

    /// Undoes this copy's last change: `false` if there is none, or it
    /// can't be made any more. A step that was refused stays, to be
    /// tried again later.
    #[must_use = "a refused undo is told"]
    pub fn undo(&mut self, now: f64) -> bool {
        let Some(ops) = self.undo.pop() else {
            return false;
        };
        if self.edit(ops.clone(), now, Step::Undo).is_ok() {
            return true;
        }
        self.undo.push(ops);
        false
    }

    /// Redoes the last change undone: `false` if there is none, or it
    /// can't be made any more. A step that was refused stays, to be
    /// tried again later.
    #[must_use = "a refused redo is told"]
    pub fn redo(&mut self, now: f64) -> bool {
        let Some(ops) = self.redo.pop() else {
            return false;
        };
        if self.edit(ops.clone(), now, Step::Redo).is_ok() {
            return true;
        }
        self.redo.push(ops);
        false
    }

    /// The change to send now, with the revision it is made on: the
    /// changes waiting, as one, unless one is already on its way. It
    /// counts as sent: it must be sent.
    #[must_use = "the change is sent once"]
    pub fn outgoing(&mut self) -> Option<(u64, Vec<SheetOp>)> {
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
    /// `whose` says if it is the change this copy sent.
    ///
    /// # Errors
    /// The copy can't make a change the server made: it no longer
    /// matches the server's and has to be loaded again.
    pub fn confirm(&mut self, change: &Confirmed, whose: Received) -> Result<(), SheetError> {
        self.confirmed.apply(&change.ops, change.now)?;
        self.revision = change.revision;
        match whose {
            Received::Own => self.sent = None,
            Received::Others => {
                // What came after the change sent moves through the
                // other change as it is after the one sent.
                let later = match &self.sent {
                    Some(sent) => ops_after(change.ops.clone(), sent),
                    None => change.ops.clone(),
                };
                self.sent = self.sent.take().map(|sent| ops_after(sent, &change.ops));
                self.waiting = ops_after(std::mem::take(&mut self.waiting), &later);
                for steps in self.undo.iter_mut().chain(self.redo.iter_mut()) {
                    *steps = ops_after(std::mem::take(steps), &later);
                }
            }
        }
        self.rebuild(change.now);
        Ok(())
    }

    /// The server refused the change sent: it is dropped.
    pub fn refused(&mut self, now: f64) {
        self.sent = None;
        self.rebuild(now);
    }

    /// Makes the view again: the confirmed copy with the changes not yet
    /// confirmed made on it, those that can't be any more dropped.
    fn rebuild(&mut self, now: f64) {
        if self.sent.is_none() && self.waiting.is_empty() {
            self.view = None;
            return;
        }
        let mut view = self.confirmed.clone();
        if let Some(sent) = &self.sent {
            // One that fails here the server refuses too: the changes
            // waiting are made without it, as they will be there.
            let _ = view.apply(sent, now);
        }
        // All at once, else one by one, those that fail dropped (a
        // failed apply changes nothing).
        if view.apply(&self.waiting, now).is_err() {
            self.waiting
                .retain(|op| view.apply(std::slice::from_ref(op), now).is_ok());
        }
        self.view = Some(view);
    }
}
