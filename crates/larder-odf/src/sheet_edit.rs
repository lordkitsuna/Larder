//! Changing ranges of a spreadsheet's cells (16.3b, D-100): copying and
//! pasting, from Larder and from other programs, filling, and clearing.
//! Each is one change: on any error the spreadsheet is as it was.

use crate::Cell;
use crate::CellRange;
use crate::CellValue;
use crate::MAX_COLUMNS;
use crate::MAX_ROWS;
use crate::Recalculated;
use crate::SheetError;
use crate::Span;
use crate::Spreadsheet;
use crate::formula_text;
use crate::html;
use crate::sheet::CellWrite;
use crate::sheet::Cut;
use crate::sheet_grid;
use crate::spreadsheet::Retype;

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

/// Which way a fill goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
