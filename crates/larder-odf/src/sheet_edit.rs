//! Changing ranges of a spreadsheet's cells (16.3b, D-100): copying and
//! pasting, from Larder and from other programs, filling, and clearing;
//! inserting and deleting rows and columns, and sorting (16.3c, D-102).
//! Each is one change: on any error the spreadsheet is as it was.

use std::cmp::Ordering;

use crate::Bands;
use crate::Cell;
use crate::CellFormat;
use crate::CellRange;
use crate::CellValue;
use crate::FormatKind;
use crate::MAX_COLUMNS;
use crate::MAX_ROWS;
use crate::NumberFormat;
use crate::Recalculated;
use crate::SheetError;
use crate::Span;
use crate::Spreadsheet;
use crate::data_style;
use crate::formula_text;
use crate::html;
use crate::numbers::CivilDate;
use crate::reference_edit::ReferenceEdit;
use crate::reference_edit::Shift;
use crate::sheet::CellWrite;
use crate::sheet::Cut;
use crate::sheet_grid;
use crate::spreadsheet::Retype;
use serde::Deserialize;
use serde::Serialize;

/// The most cells one copy, paste, fill or clear changes.
pub const MAX_RANGE_EDIT_CELLS: u64 = 20_000;

/// The most bytes of text a copy holds: long text repeated over a range
/// would otherwise be copied into every cell of the clip.
pub const MAX_CLIP_TEXT: usize = 32 << 20;

/// Cells copied from a range, row by row, each as the file held it.
#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    /// Where the range started: pasted elsewhere, its formulas move by
    /// as much.
    pub row: u32,
    /// Its first column.
    pub column: u32,
    /// Its cells, row by row.
    pub cells: Vec<Vec<Cell>>,
}

/// What a range change did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeChange {
    /// The recalculation after it.
    pub recalculated: Recalculated,
    /// The range it covered.
    pub range: CellRange,
    /// How many cells it wrote: none means nothing changed.
    pub cells: u64,
}

/// Which way a sort goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortOrder {
    /// Smallest first: numbers, then text from A, then errors.
    Ascending,
    /// Largest first. Empty cells are last either way.
    Descending,
}

/// Which way a fill goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fill {
    /// The range's first row into the rows under it.
    Down,
    /// Its first column into the columns right of it.
    Right,
}

impl Clip {
    /// As tab-separated text, as LibreOffice copies it: each cell's
    /// shown text, quoted if it holds a tab, a line break or a quote.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for row in &self.cells {
            let fields: Vec<String> = row.iter().map(|cell| tsv_field(&cell.text)).collect();
            out.push_str(&fields.join("\t"));
            out.push('\n');
        }
        out
    }

    /// As an HTML table, for programs that paste HTML: each cell's
    /// shown text, escaped.
    pub fn html(&self) -> String {
        let mut out = String::from("<table>");
        for row in &self.cells {
            out.push_str("<tr>");
            for cell in row {
                out.push_str("<td>");
                for (at, line) in cell.text.split('\n').enumerate() {
                    if at > 0 {
                        out.push_str("<br>");
                    }
                    html::escape(&mut out, line);
                }
                out.push_str("</td>");
            }
            out.push_str("</tr>");
        }
        out.push_str("</table>");
        out
    }
}

/// `text` as a field of tab-separated text.
fn tsv_field(text: &str) -> String {
    if text.contains(['\t', '\n', '\r', '"']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_owned()
    }
}

/// Tab-separated `text` (as LibreOffice, spreadsheets and tables copy
/// it) as rows of fields: a field in quotes may hold tabs, line breaks
/// and doubled quotes; a last line break ends the last row. No rows for
/// no text. It stops after one field more than [`MAX_RANGE_EDIT_CELLS`],
/// so a paste of it is refused without reading it all.
pub fn read_tsv(text: &str) -> Vec<Vec<String>> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut fields: u64 = 0;
    let text = text.strip_suffix('\n').unwrap_or(text);
    let text = text.strip_suffix('\r').unwrap_or(text);
    let mut rows = vec![Vec::new()];
    let mut field = String::new();
    let mut chars = text.chars().peekable();
    let mut at_start = true;
    while let Some(c) = chars.next() {
        match c {
            '"' if at_start => {
                // Quoted: to the closing quote.
                while let Some(c) = chars.next() {
                    if c == '"' {
                        if chars.peek() == Some(&'"') {
                            chars.next();
                            field.push('"');
                        } else {
                            break;
                        }
                    } else {
                        field.push(c);
                    }
                }
                at_start = false;
            }
            '\t' => {
                push_field(&mut rows, &mut field);
                at_start = true;
                fields += 1;
                if fields > MAX_RANGE_EDIT_CELLS {
                    return rows;
                }
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' | '\r' => {
                push_field(&mut rows, &mut field);
                fields += 1;
                if fields > MAX_RANGE_EDIT_CELLS {
                    return rows;
                }
                rows.push(Vec::new());
                at_start = true;
            }
            _ => {
                field.push(c);
                at_start = false;
            }
        }
    }
    push_field(&mut rows, &mut field);
    rows
}

/// Ends `field` as the last row's next field.
fn push_field(rows: &mut [Vec<String>], field: &mut String) {
    if let Some(row) = rows.last_mut() {
        row.push(std::mem::take(field));
    }
}

/// How many cells `range` covers.
fn area(range: CellRange) -> u64 {
    u64::from(range.span.rows) * u64::from(range.span.columns)
}

/// `range` cut to the sheet.
fn on_sheet(range: CellRange) -> CellRange {
    let rows = range.span.rows.min(MAX_ROWS.saturating_sub(range.row));
    let columns = range
        .span
        .columns
        .min(MAX_COLUMNS.saturating_sub(range.column));
    CellRange {
        row: range.row,
        column: range.column,
        span: Span { rows, columns },
    }
}

impl Spreadsheet {
    /// The cells of `range` of the sheet `sheet`, to paste, each with
    /// its style (its own, else its row's or column's).
    ///
    /// # Errors
    /// No such sheet; more than [`MAX_RANGE_EDIT_CELLS`] cells
    /// ([`SheetError::TooLarge`]) or [`MAX_CLIP_TEXT`] of text
    /// ([`SheetError::TooMuchText`]).
    pub fn copy_range(&self, sheet: usize, range: CellRange) -> Result<Clip, SheetError> {
        let range = on_sheet(range);
        if area(range) > MAX_RANGE_EDIT_CELLS {
            return Err(SheetError::TooLarge);
        }
        let window = self
            .sheets()
            .nth(sheet)
            .ok_or(SheetError::NoSuchSheet)?
            .window_cut(
                range.row..range.row + range.span.rows,
                range.column..range.column + range.span.columns,
                Cut::Whole {
                    most_bytes: MAX_CLIP_TEXT,
                },
            )
            .ok_or(SheetError::TooMuchText)?;
        let cells = window
            .into_iter()
            .map(|line| {
                line.cells
                    .into_iter()
                    .map(|(mut cell, style)| {
                        cell.style = style;
                        cell
                    })
                    .collect()
            })
            .collect();
        Ok(Clip {
            row: range.row,
            column: range.column,
            cells,
        })
    }

    /// Pastes `clip` with its first cell at `row` and `column` of the
    /// sheet `sheet`: values, formulas (their references moved, as
    /// LibreOffice moves them) and styles; cells past the sheet's edge
    /// are left out. Works the formulas out again; `now` as for
    /// [`Spreadsheet::recalculate`]. The range pasted over.
    ///
    /// # Errors
    /// More than [`MAX_RANGE_EDIT_CELLS`] cells, no such sheet, a cell
    /// that can't be written, or too many formulas to work out; nothing
    /// changes.
    pub fn paste(
        &mut self,
        sheet: usize,
        row: u32,
        column: u32,
        clip: &Clip,
        now: f64,
    ) -> Result<RangeChange, SheetError> {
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
        let mut writes = Vec::new();
        for (r, line) in (row..MAX_ROWS).zip(&clip.cells) {
            for (c, cell) in (column..MAX_COLUMNS).zip(line) {
                writes.push(CellWrite {
                    row: r,
                    column: c,
                    value: cell.value.clone(),
                    formula: cell
                        .formula
                        .as_deref()
                        .map(|formula| formula_text::moved_formula(formula, down, across)),
                    shown: None,
                    style: Some(cell.style.clone()),
                });
            }
        }
        let range = written_range(row, column, &writes);
        self.write_range(sheet, writes, Retype::Kept, range, now)
    }

    /// Pastes `rows` of text (from another program) with its first cell
    /// at `row` and `column`, each read as if typed
    /// ([`sheet_grid::read_input`]; a formula Larder can't read is kept
    /// as text). The cells keep their styles. The range pasted over.
    ///
    /// # Errors
    /// As [`Spreadsheet::paste`].
    pub fn paste_text(
        &mut self,
        sheet: usize,
        row: u32,
        column: u32,
        rows: &[Vec<String>],
        now: f64,
    ) -> Result<RangeChange, SheetError> {
        let fields: u64 = rows
            .iter()
            .map(|line| u64::try_from(line.len()).unwrap_or(u64::MAX))
            .fold(0, u64::saturating_add);
        if fields > MAX_RANGE_EDIT_CELLS {
            return Err(SheetError::TooLarge);
        }
        let mut writes = Vec::new();
        for (r, line) in (row..MAX_ROWS).zip(rows) {
            for (c, text) in (column..MAX_COLUMNS).zip(line) {
                let input = sheet_grid::read_input(text).unwrap_or(sheet_grid::CellInput {
                    value: CellValue::Text(text.clone()),
                    formula: None,
                });
                // A new formula shows #NAME? until it is worked out: what
                // is left if Larder doesn't know its function.
                let value = if input.formula.is_some() {
                    CellValue::Error("#NAME?".to_owned())
                } else {
                    input.value
                };
                writes.push(CellWrite {
                    row: r,
                    column: c,
                    value,
                    formula: input.formula,
                    shown: None,
                    style: None,
                });
            }
        }
        let range = written_range(row, column, &writes);
        self.write_range(sheet, writes, Retype::Numbers, range, now)
    }

    /// Fills `range` from its first row down (or first column right):
    /// each cell takes the value, formula (moved) and style of the
    /// first in its column (or row), as LibreOffice's Fill Down does.
    ///
    /// # Errors
    /// As [`Spreadsheet::paste`].
    pub fn fill(
        &mut self,
        sheet: usize,
        range: CellRange,
        fill: Fill,
        now: f64,
    ) -> Result<RangeChange, SheetError> {
        let range = on_sheet(range);
        if area(range) > MAX_RANGE_EDIT_CELLS {
            return Err(SheetError::TooLarge);
        }
        let first = match fill {
            Fill::Down => CellRange {
                span: Span {
                    rows: 1,
                    columns: range.span.columns,
                },
                ..range
            },
            Fill::Right => CellRange {
                span: Span {
                    rows: range.span.rows,
                    columns: 1,
                },
                ..range
            },
        };
        let clip = self.copy_range(sheet, first)?;
        let mut writes = Vec::new();
        for (r, at_row) in (range.row..range.row + range.span.rows).zip(0_usize..) {
            for (c, at_column) in (range.column..range.column + range.span.columns).zip(0_usize..) {
                let (from_row, from_column, source) = match fill {
                    Fill::Down => (
                        range.row,
                        c,
                        clip.cells.first().and_then(|line| line.get(at_column)),
                    ),
                    Fill::Right => (
                        r,
                        range.column,
                        clip.cells.get(at_row).and_then(|line| line.first()),
                    ),
                };
                let Some(cell) = source else {
                    continue;
                };
                if (r, c) == (from_row, from_column) {
                    continue;
                }
                let down = i64::from(r) - i64::from(from_row);
                let across = i64::from(c) - i64::from(from_column);
                writes.push(CellWrite {
                    row: r,
                    column: c,
                    value: cell.value.clone(),
                    formula: cell
                        .formula
                        .as_deref()
                        .map(|formula| formula_text::moved_formula(formula, down, across)),
                    shown: None,
                    style: Some(cell.style.clone()),
                });
            }
        }
        self.write_range(sheet, writes, Retype::Kept, range, now)
    }

    /// Empties the cells of `range`, keeping their styles, as Delete
    /// does in LibreOffice.
    ///
    /// # Errors
    /// As [`Spreadsheet::paste`].
    pub fn clear_range(
        &mut self,
        sheet: usize,
        range: CellRange,
        now: f64,
    ) -> Result<RangeChange, SheetError> {
        let range = on_sheet(range);
        if area(range) > MAX_RANGE_EDIT_CELLS {
            return Err(SheetError::TooLarge);
        }
        let window = self
            .sheets()
            .nth(sheet)
            .ok_or(SheetError::NoSuchSheet)?
            .window(
                range.row..range.row + range.span.rows,
                range.column..range.column + range.span.columns,
            );
        let mut writes = Vec::new();
        for (r, line) in (range.row..).zip(&window) {
            for (c, (cell, _)) in (range.column..).zip(&line.cells) {
                // Cells already empty are left alone, so clearing a
                // large empty range costs nothing to write.
                if cell.value != CellValue::Empty || cell.formula.is_some() {
                    writes.push(CellWrite {
                        row: r,
                        column: c,
                        value: CellValue::Empty,
                        formula: None,
                        shown: None,
                        style: None,
                    });
                }
            }
        }
        self.write_range(sheet, writes, Retype::Kept, range, now)
    }

    /// Inserts `count` empty rows or columns before `at` in the sheet
    /// `sheet`, moving the references to the cells after them, in every
    /// sheet (D-102); merges they go through grow. Works the formulas out
    /// again; `now` as for [`Spreadsheet::recalculate`].
    ///
    /// # Errors
    /// [`SheetError::NoSuchSheet`]; [`SheetError::BadRange`] past the
    /// sheet; [`SheetError::NoRoom`] if cells holding something would be
    /// pushed off it; [`SheetError::TooLarge`] for too many merges or
    /// formulas.
    pub fn insert_bands(
        &mut self,
        sheet: usize,
        bands: Bands,
        at: u32,
        count: u32,
        now: f64,
    ) -> Result<Recalculated, SheetError> {
        self.change_bands(sheet, bands, at, count, Shift::Insert, now)
    }

    /// Deletes `count` rows or columns from `at` in the sheet `sheet`:
    /// references to their cells become `#REF!`, ranges through them
    /// shrink, references after them move back (D-102). Works the
    /// formulas out again.
    ///
    /// # Errors
    /// As [`Spreadsheet::insert_bands`], [`SheetError::NoRoom`] aside.
    pub fn delete_bands(
        &mut self,
        sheet: usize,
        bands: Bands,
        at: u32,
        count: u32,
        now: f64,
    ) -> Result<Recalculated, SheetError> {
        self.change_bands(sheet, bands, at, count, Shift::Delete, now)
    }

    /// Sets what `format` sets (its `Some` parts) on every cell of
    /// `range` in the sheet `sheet`, as [`Spreadsheet::format_cells`]
    /// does; on an error nothing changes.
    ///
    /// # Errors
    /// As [`Spreadsheet::format_cells`].
    pub fn format_range(
        &mut self,
        sheet: usize,
        range: CellRange,
        format: &CellFormat,
    ) -> Result<(), SheetError> {
        let before = self.clone();
        let result = self.format_cells(sheet, range, format);
        if result.is_err() {
            *self = before;
        }
        result
    }

    /// Gives every cell of `range` in the sheet `sheet` the number format
    /// `format`, and shows its cells holding values (not text or errors)
    /// again: at most [`MAX_RANGE_EDIT_CELLS`] of them. One change.
    ///
    /// # Errors
    /// As [`Spreadsheet::set_number_format`]; [`SheetError::TooLarge`]
    /// past [`MAX_RANGE_EDIT_CELLS`] cells to show again.
    pub fn number_format_range(
        &mut self,
        sheet: usize,
        range: CellRange,
        format: &NumberFormat,
        now: f64,
    ) -> Result<RangeChange, SheetError> {
        let range = on_sheet(range);
        let null_date = self.data_styles().null_date();
        let rows = range.row..range.row.saturating_add(range.span.rows);
        let columns = range.column..range.column.saturating_add(range.span.columns);
        let mut writes = Vec::new();
        let mut over = false;
        self.sheets()
            .nth(sheet)
            .ok_or(SheetError::NoSuchSheet)?
            .for_each_cell_run(&mut |run_rows, run_columns, cell, _| {
                // Text and errors show as they are, whatever the format.
                if over
                    || cell.covered
                    || matches!(
                        cell.value,
                        CellValue::Empty | CellValue::Text(_) | CellValue::Error(_)
                    )
                {
                    return;
                }
                let inside_rows = run_rows.start.max(rows.start)..run_rows.end.min(rows.end);
                let inside_columns =
                    run_columns.start.max(columns.start)..run_columns.end.min(columns.end);
                for row in inside_rows {
                    for column in inside_columns.clone() {
                        if u64::try_from(writes.len()).unwrap_or(u64::MAX) >= MAX_RANGE_EDIT_CELLS {
                            over = true;
                            return;
                        }
                        writes.push(CellWrite {
                            row,
                            column,
                            value: as_kind(&cell.value, format.kind, null_date),
                            formula: cell.formula.clone(),
                            shown: None,
                            style: None,
                        });
                    }
                }
            });
        if over {
            return Err(SheetError::TooLarge);
        }
        let before = self.clone();
        let result = self
            .set_number_format(sheet, range, format)
            .and_then(|()| self.write_range(sheet, writes, Retype::Kept, range, now))
            .map(|mut change| {
                // The format changed every cell, written or not.
                change.cells = change.cells.max(1);
                change
            });
        if result.is_err() {
            *self = before;
        }
        result
    }

    /// Deletes the sheet at `index`, unless it is the only one:
    /// references to it become `#REF!`, and the formulas are worked out
    /// again. One change: on error the spreadsheet is as it was.
    ///
    /// # Errors
    /// [`SheetError::NoSuchSheet`] for no such sheet or the only one;
    /// [`SheetError::TooLarge`] as for [`Spreadsheet::recalculate`].
    pub fn delete_sheet(&mut self, index: usize, now: f64) -> Result<Recalculated, SheetError> {
        let before = self.clone();
        if !self.remove_sheet(index) {
            return Err(SheetError::NoSuchSheet);
        }
        let result = self.recalculate(now);
        if result.is_err() {
            *self = before;
        }
        result
    }

    /// Inserts or deletes bands, as one change.
    fn change_bands(
        &mut self,
        sheet: usize,
        bands: Bands,
        at: u32,
        count: u32,
        change: Shift,
        now: f64,
    ) -> Result<Recalculated, SheetError> {
        let name = self
            .sheets()
            .nth(sheet)
            .ok_or(SheetError::NoSuchSheet)?
            .name()
            .to_owned();
        let before = self.clone();
        let result = (|| {
            let target = self.sheet_mut(sheet).ok_or(SheetError::NoSuchSheet)?;
            let edit = match change {
                Shift::Insert => {
                    target.insert_bands(bands, at, count)?;
                    ReferenceEdit::Insert {
                        sheet: &name,
                        bands,
                        at,
                        count,
                    }
                }
                Shift::Delete => {
                    target.delete_bands(bands, at, count)?;
                    ReferenceEdit::Delete {
                        sheet: &name,
                        bands,
                        at,
                        count,
                    }
                }
            };
            self.edit_references(&edit);
            self.recalculate(now)
        })();
        if result.is_err() {
            *self = before;
        }
        result
    }

    /// Sorts the rows of `range` in the sheet `sheet` by their cells in
    /// the column `key`, keeping rows whose keys are equal in their
    /// order. Each row moves whole: values, formulas (their references
    /// moved with the row, as when pasted) and styles. Works the formulas
    /// out again; the range sorted.
    ///
    /// # Errors
    /// [`SheetError::BadRange`] for a key outside the range;
    /// [`SheetError::Merged`] if a merge is inside it or across its edge;
    /// otherwise as [`Spreadsheet::copy_range`] and
    /// [`Spreadsheet::paste`].
    pub fn sort_range(
        &mut self,
        sheet: usize,
        range: CellRange,
        key: u32,
        order: SortOrder,
        now: f64,
    ) -> Result<RangeChange, SheetError> {
        let range = on_sheet(range);
        let Some(key) = key
            .checked_sub(range.column)
            .filter(|key| *key < range.span.columns)
            .and_then(|key| usize::try_from(key).ok())
        else {
            return Err(SheetError::BadRange);
        };
        let target = self.sheets().nth(sheet).ok_or(SheetError::NoSuchSheet)?;
        let rows = u64::from(range.row)..u64::from(range.row) + u64::from(range.span.rows);
        let columns =
            u64::from(range.column)..u64::from(range.column) + u64::from(range.span.columns);
        let merges = target.merges();
        if merges.len() >= crate::MAX_MERGES_LISTED {
            // Some may not be listed: one could be in the way.
            return Err(SheetError::TooLarge);
        }
        let merged = merges.iter().any(|merge| {
            let merge_rows =
                u64::from(merge.row)..u64::from(merge.row) + u64::from(merge.span.rows);
            let merge_columns =
                u64::from(merge.column)..u64::from(merge.column) + u64::from(merge.span.columns);
            merge_rows.start < rows.end
                && rows.start < merge_rows.end
                && merge_columns.start < columns.end
                && columns.start < merge_columns.end
        });
        if merged {
            return Err(SheetError::Merged);
        }
        let clip = self.copy_range(sheet, range)?;
        let null_date = self.data_styles().null_date();
        let mut lines: Vec<(usize, SortKey, Vec<Cell>)> = clip
            .cells
            .into_iter()
            .enumerate()
            .map(|(from, line)| {
                let key = line
                    .get(key)
                    .map_or(SortKey::Empty, |cell| sort_key(&cell.value, null_date));
                (from, key, line)
            })
            .collect();
        lines.sort_by(|a, b| compare(&a.1, &b.1, order));
        let cells = lines
            .into_iter()
            .enumerate()
            .map(|(to, (from, _, line))| {
                let down = i64::try_from(to).unwrap_or(0) - i64::try_from(from).unwrap_or(0);
                line.into_iter()
                    .map(|mut cell| {
                        cell.formula = cell
                            .formula
                            .map(|formula| formula_text::moved_formula(&formula, down, 0));
                        cell
                    })
                    .collect()
            })
            .collect();
        let sorted = Clip {
            row: range.row,
            column: range.column,
            cells,
        };
        self.paste(sheet, range.row, range.column, &sorted, now)
    }

    /// Writes `writes` into the sheet `sheet`, values as given, and works
    /// the formulas out again, as [`Spreadsheet::paste`] does: for the
    /// operations of documents edited together (D-108).
    pub(crate) fn write_cells(
        &mut self,
        sheet: usize,
        writes: Vec<CellWrite>,
        range: CellRange,
        now: f64,
    ) -> Result<RangeChange, SheetError> {
        self.write_range(sheet, writes, Retype::Kept, range, now)
    }

    /// Writes `writes` into the sheet `sheet` in one pass and works the
    /// formulas out again; on any error, nothing changes. With nothing
    /// to write, nothing is done.
    fn write_range(
        &mut self,
        sheet: usize,
        mut writes: Vec<CellWrite>,
        retype: Retype,
        range: CellRange,
        now: f64,
    ) -> Result<RangeChange, SheetError> {
        let cells = u64::try_from(writes.len()).unwrap_or(u64::MAX);
        if cells > MAX_RANGE_EDIT_CELLS {
            return Err(SheetError::TooLarge);
        }
        if self.sheets().nth(sheet).is_none() {
            return Err(SheetError::NoSuchSheet);
        }
        if writes.is_empty() {
            return Ok(RangeChange {
                recalculated: Recalculated::default(),
                range,
                cells,
            });
        }
        let before = self.clone();
        let result = self
            .write_typed(sheet, &mut writes, retype)
            .and_then(|()| self.recalculate(now));
        match result {
            Ok(recalculated) => Ok(RangeChange {
                recalculated,
                range,
                cells,
            }),
            Err(error) => {
                *self = before;
                Err(error)
            }
        }
    }
}

/// The range `writes` cover, from `row` and `column`.
fn written_range(row: u32, column: u32, writes: &[CellWrite]) -> CellRange {
    let rows = writes
        .iter()
        .map(|write| write.row - row + 1)
        .max()
        .unwrap_or(0);
    let columns = writes
        .iter()
        .map(|write| write.column - column + 1)
        .max()
        .unwrap_or(0);
    CellRange {
        row,
        column,
        span: Span { rows, columns },
    }
}

/// What a sort compares a cell by.
#[derive(Debug, Clone, PartialEq)]
enum SortKey {
    /// Numbers, dates and times as numbers, `TRUE` as 1.
    Number(f64),
    /// Text, as compared ignoring case.
    Text(String),
    /// A formula's error.
    Error(String),
    /// Nothing.
    Empty,
}

/// What `value` sorts by; dates count from `null_date`.
fn sort_key(value: &CellValue, null_date: CivilDate) -> SortKey {
    match value {
        CellValue::Empty => SortKey::Empty,
        CellValue::Number(n) | CellValue::Percentage(n) => SortKey::Number(*n),
        CellValue::Currency { amount, .. } => SortKey::Number(*amount),
        CellValue::Boolean(b) => SortKey::Number(if *b { 1.0 } else { 0.0 }),
        CellValue::Date(text) => data_style::date_serial(text, null_date)
            .map_or_else(|| SortKey::Text(text.to_lowercase()), SortKey::Number),
        CellValue::Time(text) => data_style::duration_days(text)
            .map_or_else(|| SortKey::Text(text.to_lowercase()), SortKey::Number),
        CellValue::Text(text) if text.is_empty() => SortKey::Empty,
        CellValue::Text(text) => SortKey::Text(text.to_lowercase()),
        CellValue::Error(text) => SortKey::Error(text.clone()),
    }
}

/// How `a` and `b` sort in `order`: empty cells last either way.
fn compare(a: &SortKey, b: &SortKey, order: SortOrder) -> Ordering {
    /// Numbers before text before errors.
    fn rank(key: &SortKey) -> u8 {
        match key {
            SortKey::Number(_) => 0,
            SortKey::Text(_) => 1,
            SortKey::Error(_) => 2,
            SortKey::Empty => 3,
        }
    }
    let ascending = match (a, b) {
        (SortKey::Empty, SortKey::Empty) => return Ordering::Equal,
        (SortKey::Empty, _) => return Ordering::Greater,
        (_, SortKey::Empty) => return Ordering::Less,
        (SortKey::Number(x), SortKey::Number(y)) => x.total_cmp(y),
        (SortKey::Text(x), SortKey::Text(y)) | (SortKey::Error(x), SortKey::Error(y)) => x.cmp(y),
        _ => rank(a).cmp(&rank(b)),
    };
    match order {
        SortOrder::Ascending => ascending,
        SortOrder::Descending => ascending.reverse(),
    }
}

/// `value` as a format of `kind` shows it: a date or time given a number
/// format becomes the number it stands for, as in LibreOffice; dates
/// count from `null_date`.
fn as_kind(value: &CellValue, kind: FormatKind, null_date: CivilDate) -> CellValue {
    let numeric = matches!(
        kind,
        FormatKind::Number | FormatKind::Percentage | FormatKind::Currency
    );
    let number = match value {
        CellValue::Date(text) if numeric => data_style::date_serial(text, null_date),
        CellValue::Time(text) if numeric => data_style::duration_days(text),
        _ => None,
    };
    number.map_or_else(|| value.clone(), CellValue::Number)
}
