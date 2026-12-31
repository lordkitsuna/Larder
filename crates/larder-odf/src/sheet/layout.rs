//! Rows and columns inserted and deleted (D-102). Runs are cut where the
//! change starts and ends, so repeated rows and cells stay repeated; a
//! merge the change goes through grows or shrinks, and one whose first
//! cell is deleted starts at its first cell left. References are the
//! spreadsheet's to change ([`crate::reference_edit`]).

use std::ops::Range;
use std::sync::Arc;

use super::Bands;
use super::CELLS;
use super::COLUMNS;
use super::Element;
use super::Node;
use super::ROWS;
use super::Sheet;
use super::SheetError;
use super::SheetPrefixes;
use super::Span;
use crate::MAX_COLUMNS;
use crate::MAX_MERGES_LISTED;
use crate::MAX_ROWS;
use crate::namespace;

/// The most merges one insertion or deletion of rows or columns grows,
/// shrinks or moves the start of: each is a walk through the sheet's
/// runs.
pub const MAX_MERGES_CHANGED: usize = 4096;

/// A merge: its first cell and how far it spans.
#[derive(Debug, Clone, Copy)]
struct Merge {
    row: u32,
    column: u32,
    span: Span,
}

impl Merge {
    /// Its first place along `bands` and how many it spans.
    fn along(self, bands: Bands) -> (u64, u64) {
        match bands {
            Bands::Rows => (u64::from(self.row), u64::from(self.span.rows)),
            Bands::Columns => (u64::from(self.column), u64::from(self.span.columns)),
        }
    }

    /// Whether `at` is inside it along `bands`, past its first place.
    fn goes_through(self, bands: Bands, at: u64) -> bool {
        let (start, length) = self.along(bands);
        start < at && at < start + length
    }

    /// Its span with `length` along `bands`.
    fn span_with(self, bands: Bands, length: u64) -> Span {
        let length = u32::try_from(length).unwrap_or(u32::MAX);
        match bands {
            Bands::Rows => Span {
                rows: length,
                columns: self.span.columns,
            },
            Bands::Columns => Span {
                rows: self.span.rows,
                columns: length,
            },
        }
    }
}

/// How many places the sheet has along `bands`.
fn most(bands: Bands) -> u32 {
    match bands {
        Bands::Rows => MAX_ROWS,
        Bands::Columns => MAX_COLUMNS,
    }
}

impl Sheet {
    /// Inserts `count` empty rows or columns before `at`. Merges they go
    /// through grow; rows and columns pushed past the sheet's end, which
    /// must be empty, are dropped. New rows take the height and cell style
    /// of the row above, new columns the width and cell style of the one
    /// to the left.
    ///
    /// # Errors
    /// [`SheetError::BadRange`] past the sheet; [`SheetError::NoRoom`] if
    /// cells holding something would be pushed off it;
    /// [`SheetError::TooLarge`] past [`MAX_MERGES_LISTED`] merges.
    pub(crate) fn insert_bands(
        &mut self,
        bands: Bands,
        at: u32,
        count: u32,
    ) -> Result<(), SheetError> {
        let most = most(bands);
        if at >= most {
            return Err(SheetError::BadRange);
        }
        let count = count.min(most - at);
        if count == 0 {
            return Ok(());
        }
        let used = match bands {
            Bands::Rows => self.used().rows,
            Bands::Columns => self.used().columns,
        };
        if at < used && u64::from(used) + u64::from(count) > u64::from(most) {
            return Err(SheetError::NoRoom);
        }
        let inside: Vec<Merge> = self
            .all_merges()?
            .into_iter()
            .filter(|merge| merge.goes_through(bands, u64::from(at)))
            .collect();
        if inside.len() > MAX_MERGES_CHANGED {
            return Err(SheetError::TooLarge);
        }
        match bands {
            Bands::Rows => self.insert_rows(at, count, &inside),
            Bands::Columns => self.insert_columns(at, count, &inside),
        }
        for merge in &inside {
            let (_, length) = merge.along(bands);
            let span = merge.span_with(bands, length + u64::from(count));
            let prefixes = Arc::clone(&self.prefixes);
            let cell = self.cell_mut(merge.row, merge.column)?;
            super::set_span(cell, span, &prefixes);
        }
        self.drop_places(bands, u64::from(most)..u64::MAX);
        Ok(())
    }

    /// Deletes `count` rows or columns from `at`. Merges they go through
    /// shrink; one whose first cell goes starts at its first cell left.
    ///
    /// # Errors
    /// [`SheetError::BadRange`] past the sheet; [`SheetError::TooLarge`]
    /// past [`MAX_MERGES_LISTED`] merges.
    pub(crate) fn delete_bands(
        &mut self,
        bands: Bands,
        at: u32,
        count: u32,
    ) -> Result<(), SheetError> {
        let most = most(bands);
        if at >= most {
            return Err(SheetError::BadRange);
        }
        let count = count.min(most - at);
        if count == 0 {
            return Ok(());
        }
        let start = u64::from(at);
        let end = start + u64::from(count);
        let prefixes = Arc::clone(&self.prefixes);
        let changed: Vec<Merge> = self
            .all_merges()?
            .into_iter()
            .filter(|merge| {
                let (first, length) = merge.along(bands);
                let past = first + length;
                (first < start && past > start) || (first >= start && first < end && past > end)
            })
            .collect();
        if changed.len() > MAX_MERGES_CHANGED {
            return Err(SheetError::TooLarge);
        }
        for merge in changed {
            let (first, length) = merge.along(bands);
            let past = first + length;
            if first < start && past > start {
                let overlap = past.min(end) - start;
                let cell = self.cell_mut(merge.row, merge.column)?;
                super::set_span(cell, merge.span_with(bands, length - overlap), &prefixes);
            } else if first >= start && first < end && past > end {
                // The first cell left, `end` along the bands, starts it.
                let (row, column) = match bands {
                    Bands::Rows => (u32::try_from(end).unwrap_or(MAX_ROWS), merge.column),
                    Bands::Columns => (merge.row, u32::try_from(end).unwrap_or(MAX_COLUMNS)),
                };
                // It keeps the look of the cell that started it.
                let style = self.cell(merge.row, merge.column).style;
                let cell = self.cell_mut(row, column)?;
                super::rename_cell(cell, "table-cell", &prefixes);
                match style {
                    Some(style) => {
                        super::set_table_attribute(cell, "style-name", &style, &prefixes)
                    }
                    None => super::remove_attribute(
                        &mut cell.attributes,
                        namespace::TABLE,
                        "style-name",
                    ),
                }
                super::set_span(cell, merge.span_with(bands, past - end), &prefixes);
            }
        }
        self.drop_places(bands, start..end);
        Ok(())
    }

    /// Every merge.
    ///
    /// # Errors
    /// [`SheetError::TooLarge`] past [`MAX_MERGES_LISTED`].
    fn all_merges(&self) -> Result<Vec<Merge>, SheetError> {
        let mut merges = Vec::new();
        let mut over = false;
        self.for_each_merge_run(&mut |area, span| {
            for row in area.rows.clone() {
                for column in area.columns.clone() {
                    if merges.len() == MAX_MERGES_LISTED {
                        over = true;
                        return false;
                    }
                    merges.push(Merge {
                        row: super::clamp(row, MAX_ROWS),
                        column: super::clamp(column, MAX_COLUMNS),
                        span,
                    });
                }
            }
            true
        });
        if over {
            return Err(SheetError::TooLarge);
        }
        Ok(merges)
    }

    /// Inserts `count` rows before `at`, covered where `inside` (merges
    /// going through `at`) are.
    fn insert_rows(&mut self, at: u32, count: u32, inside: &[Merge]) {
        let prefixes = Arc::clone(&self.prefixes);
        let children = &mut self.element.children;
        let at = u64::from(at);
        if super::locate(children, &ROWS, at).is_err() {
            // The sheet ends before: nothing moves.
            return;
        }
        let template = super::locate(children, &ROWS, at.saturating_sub(1))
            .ok()
            .and_then(|found| super::element_at(children, &found.path));
        let mut row = super::table_element(&prefixes, "table-row");
        if let Some(template) = template {
            keep_band_styles(template, &mut row);
        }
        super::set_count(&mut row, ROWS.repeat, u64::from(count), &prefixes);
        let mut columns: Vec<(u64, u64)> = inside
            .iter()
            .map(|merge| (u64::from(merge.column), u64::from(merge.span.columns)))
            .collect();
        columns.sort_unstable();
        let mut place = 0;
        for (column, across) in columns {
            if column > place {
                row.children.push(Node::Element(cells(
                    &prefixes,
                    "table-cell",
                    column - place,
                )));
            }
            row.children.push(Node::Element(cells(
                &prefixes,
                "covered-table-cell",
                across,
            )));
            place = column + across;
        }
        if row.children.is_empty() {
            row.children
                .push(Node::Element(cells(&prefixes, "table-cell", 1)));
        }
        insert_at(children, &ROWS, at, row, &prefixes);
    }

    /// Inserts `count` columns before `at`, covered where `inside`
    /// (merges going through `at`) are.
    fn insert_columns(&mut self, at: u32, count: u32, inside: &[Merge]) {
        let prefixes = Arc::clone(&self.prefixes);
        let children = &mut self.element.children;
        let at = u64::from(at);
        let count = u64::from(count);
        if super::locate(children, &COLUMNS, at).is_ok() {
            let template = super::locate(children, &COLUMNS, at.saturating_sub(1))
                .ok()
                .and_then(|found| super::element_at(children, &found.path));
            let mut column = super::table_element(&prefixes, "table-column");
            if let Some(template) = template {
                keep_band_styles(template, &mut column);
            }
            super::set_count(&mut column, COLUMNS.repeat, count, &prefixes);
            insert_at(children, &COLUMNS, at, column, &prefixes);
        }
        // Rows a merge covers are runs of their own.
        let mut covered: Vec<Range<u64>> = Vec::with_capacity(inside.len());
        for merge in inside {
            let rows = u64::from(merge.row)..u64::from(merge.row) + u64::from(merge.span.rows);
            super::cut(children, &ROWS, rows.start, &prefixes);
            super::cut(children, &ROWS, rows.end, &prefixes);
            covered.push(rows);
        }
        each_row_mut(children, &mut 0, &mut |start, row| {
            let is_covered = covered.iter().any(|rows| rows.contains(&start));
            let kind = if is_covered {
                "covered-table-cell"
            } else {
                "table-cell"
            };
            let have = super::row_cells(row)
                .fold(0u64, |sum, cell| sum.saturating_add(CELLS.repeat(cell)));
            if at < have {
                super::cut_cells(row, &[at], &prefixes);
                let index = cell_index(row, at).unwrap_or(row.children.len());
                row.children
                    .insert(index, Node::Element(cells(&prefixes, kind, count)));
            } else if is_covered {
                super::pad(row, at, &prefixes);
                let index = row
                    .children
                    .iter()
                    .rposition(|node| matches!(node, Node::Element(cell) if CELLS.is_item(cell)))
                    .map_or(row.children.len(), |last| last + 1);
                row.children
                    .insert(index, Node::Element(cells(&prefixes, kind, count)));
            }
        });
    }

    /// Removes the rows or columns at `places`, keeping a row, a column
    /// and a cell in each row, as a table must have.
    fn drop_places(&mut self, bands: Bands, places: Range<u64>) {
        let prefixes = Arc::clone(&self.prefixes);
        let children = &mut self.element.children;
        match bands {
            Bands::Rows => {
                remove_places(children, &ROWS, &places, &prefixes);
                if super::first_position(children, &ROWS).is_none() {
                    let at = super::last_position(children, &COLUMNS)
                        .map_or_else(|| super::end_of_grid(children), |at| at + 1);
                    children.insert(at, Node::Element(super::new_row(&prefixes)));
                }
            }
            Bands::Columns => {
                remove_places(children, &COLUMNS, &places, &prefixes);
                if super::first_position(children, &COLUMNS).is_none() {
                    let at = super::first_position(children, &ROWS)
                        .unwrap_or_else(|| super::end_of_grid(children));
                    children.insert(
                        at,
                        Node::Element(super::table_element(&prefixes, "table-column")),
                    );
                }
                each_row_mut(children, &mut 0, &mut |_, row| {
                    remove_places(&mut row.children, &CELLS, &places, &prefixes);
                    if super::row_cells(row).next().is_none() {
                        row.children
                            .push(Node::Element(cells(&prefixes, "table-cell", 1)));
                    }
                });
            }
        }
    }
}

/// `count` empty cells, `local` (`table-cell` or `covered-table-cell`).
fn cells(prefixes: &SheetPrefixes, local: &str, count: u64) -> Element {
    let mut cell = super::table_element(prefixes, local);
    super::set_count(&mut cell, CELLS.repeat, count, prefixes);
    cell
}

/// Gives `band`, a new row or column, the height or width and the cell
/// style of `template`.
fn keep_band_styles(template: &Element, band: &mut Element) {
    band.attributes.extend(
        template
            .attributes
            .iter()
            .filter(|attribute| {
                attribute.is(namespace::TABLE, "style-name")
                    || attribute.is(namespace::TABLE, "default-cell-style-name")
            })
            .cloned(),
    );
}

/// Inserts `element`, a run of `axis`, so it starts at `at` among
/// `children` (which reach past `at`), in the group the place `at` was
/// in.
fn insert_at(
    children: &mut Vec<Node>,
    axis: &super::Axis,
    at: u64,
    element: Element,
    prefixes: &SheetPrefixes,
) {
    super::cut(children, axis, at, prefixes);
    let Ok(found) = super::locate(children, axis, at) else {
        return;
    };
    let Some((last, groups)) = found.path.split_last() else {
        return;
    };
    if let Some(siblings) = super::children_at(children, groups) {
        siblings.insert(*last, Node::Element(element));
    }
}

/// The index among `row`'s children of the cell run starting at `at`.
fn cell_index(row: &Element, at: u64) -> Option<usize> {
    let mut start: u64 = 0;
    for (index, node) in row.children.iter().enumerate() {
        let Node::Element(cell) = node else {
            continue;
        };
        if !CELLS.is_item(cell) {
            continue;
        }
        if start == at {
            return Some(index);
        }
        start = start.saturating_add(CELLS.repeat(cell));
    }
    None
}

/// Calls `visit` with each row run among `children` and the row it
/// starts at, counting from `start`.
fn each_row_mut(children: &mut [Node], start: &mut u64, visit: &mut dyn FnMut(u64, &mut Element)) {
    for node in children {
        let Node::Element(element) = node else {
            continue;
        };
        if ROWS.is_item(element) {
            let repeat = ROWS.repeat(element);
            visit(*start, element);
            *start = start.saturating_add(repeat);
        } else if ROWS.is_group(element) {
            each_row_mut(&mut element.children, start, visit);
        }
    }
}

/// Removes the places `places` of `axis` from `children`, runs cut at
/// its ends first; groups left with none go too.
fn remove_places(
    children: &mut Vec<Node>,
    axis: &super::Axis,
    places: &Range<u64>,
    prefixes: &SheetPrefixes,
) {
    super::cut(children, axis, places.start, prefixes);
    super::cut(children, axis, places.end, prefixes);
    let mut start = 0;
    keep_outside(children, axis, places, &mut start);
}

/// Keeps the runs of `axis` among `children` outside `places`, counting
/// from `start`.
fn keep_outside(
    children: &mut Vec<Node>,
    axis: &super::Axis,
    places: &Range<u64>,
    start: &mut u64,
) {
    children.retain_mut(|node| {
        let Node::Element(element) = node else {
            return true;
        };
        if axis.is_item(element) {
            let repeat = axis.repeat(element);
            let from = *start;
            *start = start.saturating_add(repeat);
            !(from >= places.start && from.saturating_add(repeat) <= places.end)
        } else if axis.is_group(element) {
            keep_outside(&mut element.children, axis, places, start);
            super::first_position(&element.children, axis).is_some()
        } else {
            true
        }
    });
}
