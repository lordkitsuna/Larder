//! A sheet of an OpenDocument spreadsheet, for editing (D-095).
//!
//! A sheet is its `table:table` element, kept whole: rows and columns
//! stay the runs the file repeats them in (`number-rows-repeated`,
//! `number-columns-repeated`), inside their groups and header rows, and
//! everything Larder doesn't read is written back as it was. Reading a
//! cell walks the runs; changing one splits only the run it is in, and a
//! merge changes whole runs, so a sheet declaring a million empty rows
//! costs one element, and an edit a few more.

use std::sync::Arc;

use crate::Attribute;
use crate::Element;
use crate::Node;
use crate::element;
use crate::is_xml_char;
use crate::namespace;

/// The rows a sheet addresses: LibreOffice's largest sheet. Rows past it
/// are kept as written but can't be read or changed.
pub const MAX_ROWS: u32 = 1 << 20;

/// The columns a sheet addresses, as for rows.
pub const MAX_COLUMNS: u32 = 1 << 14;

/// The most merges [`Sheet::merges`] lists: a repeated merging cell is a
/// merge each time it repeats.
pub const MAX_MERGES_LISTED: usize = 1 << 16;

/// The most bytes of a cell's text read.
pub const MAX_CELL_TEXT: usize = 1 << 20;

/// The prefixes `content.xml` binds to the namespaces new elements and
/// attributes are written in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SheetPrefixes {
    pub(crate) office: String,
    pub(crate) table: String,
    pub(crate) text: String,
}

/// One sheet.
#[derive(Debug, Clone, PartialEq)]
pub struct Sheet {
    element: Element,
    prefixes: Arc<SheetPrefixes>,
}

/// What a cell holds, by OpenDocument's value types.
#[derive(Debug, Clone, PartialEq)]
pub enum CellValue {
    /// Nothing.
    Empty,
    /// A number (`float`).
    Number(f64),
    /// A fraction shown as a percentage: 0.25 is 25 %.
    Percentage(f64),
    /// An amount, with its ISO 4217 currency code if the file gives one.
    Currency {
        /// The amount.
        amount: f64,
        /// The currency's code, `EUR`; may be empty.
        currency: String,
    },
    /// A date or date and time, as written: `2024-03-01`,
    /// `2024-03-01T14:30:00`.
    Date(String),
    /// A duration, as written: `PT14H30M00S`.
    Time(String),
    /// `TRUE` or `FALSE`.
    Boolean(bool),
    /// Text.
    Text(String),
    /// A formula's error, as shown: `#DIV/0!`. Written as text: the
    /// program opening the file computes the error again.
    Error(String),
}

/// How many rows and columns a cell spans, both at least 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// Rows, down from the cell.
    pub rows: u32,
    /// Columns, right of the cell.
    pub columns: u32,
}

impl Span {
    /// One cell.
    pub const ONE: Self = Self {
        rows: 1,
        columns: 1,
    };
}

/// A cell as read.
#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    /// Its value.
    pub value: CellValue,
    /// Its formula as written, with its namespace prefix: `of:=SUM([.A1:.A3])`.
    pub formula: Option<String>,
    /// The text the program that saved it showed, lines joined with
    /// `\n`.
    pub text: String,
    /// Its style, `table:style-name`.
    pub style: Option<String>,
    /// How far it spans, if it starts a merge.
    pub span: Span,
    /// Whether a merge starting elsewhere covers it.
    pub covered: bool,
}

impl Cell {
    /// An empty cell.
    pub fn empty() -> Self {
        Self {
            value: CellValue::Empty,
            formula: None,
            text: String::new(),
            style: None,
            span: Span::ONE,
            covered: false,
        }
    }
}

/// A rectangle of cells, from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellRange {
    /// Its first row.
    pub row: u32,
    /// Its first column.
    pub column: u32,
    /// How many rows and columns.
    pub span: Span,
}

/// A rectangle in 64-bit places: rows `rows`, columns `columns`.
#[derive(Debug, Clone)]
struct Area {
    rows: std::ops::Range<u64>,
    columns: std::ops::Range<u64>,
}

impl Area {
    fn of(range: &CellRange) -> Self {
        Self {
            rows: u64::from(range.row)..u64::from(range.row) + u64::from(range.span.rows),
            columns: u64::from(range.column)
                ..u64::from(range.column) + u64::from(range.span.columns),
        }
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.rows.start < other.rows.end
            && other.rows.start < self.rows.end
            && self.columns.start < other.columns.end
            && other.columns.start < self.columns.end
    }
}

/// A change a sheet refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SheetError {
    /// Past [`MAX_ROWS`] or [`MAX_COLUMNS`].
    #[error("row {row}, column {column} is outside the sheet")]
    OutOfRange {
        /// The row asked for.
        row: u32,
        /// The column asked for.
        column: u32,
    },
    /// A number that is infinite or not a number.
    #[error("not a finite number")]
    NotFinite,
    /// Text with a character XML can't hold.
    #[error("text with a character a file can't hold")]
    BadText,
    /// A merge of one cell, past the sheet, or over another merge.
    #[error("those cells can't be merged")]
    BadMerge,
}

/// Rows or columns: what their elements and groups are called.
struct Axis {
    /// The elements of one run.
    items: &'static [&'static str],
    /// Their repeat count's attribute.
    repeat: &'static str,
    /// The groups they may be inside.
    groups: &'static [&'static str],
}

const ROWS: Axis = Axis {
    items: &["table-row"],
    repeat: "number-rows-repeated",
    groups: &["table-header-rows", "table-rows", "table-row-group"],
};

const COLUMNS: Axis = Axis {
    items: &["table-column"],
    repeat: "number-columns-repeated",
    groups: &[
        "table-header-columns",
        "table-columns",
        "table-column-group",
    ],
};

const CELLS: Axis = Axis {
    items: &["table-cell", "covered-table-cell"],
    repeat: "number-columns-repeated",
    groups: &[],
};

impl Axis {
    fn is_item(&self, element: &Element) -> bool {
        element.namespace.as_deref() == Some(namespace::TABLE)
            && self.items.contains(&element.local_name())
    }

    fn is_group(&self, element: &Element) -> bool {
        element.namespace.as_deref() == Some(namespace::TABLE)
            && self.groups.contains(&element.local_name())
    }

    /// How many of the axis `element`, an item, stands for.
    fn repeat(&self, element: &Element) -> u64 {
        count(element, self.repeat)
    }
}

/// Where a run is: the indexes of the groups down to it and its own, and
/// how far into it the place asked for is.
struct Found {
    path: Vec<usize>,
    offset: u64,
}

/// Where the place `target` of `axis` is among `children`, or how many
/// the axis has there in all.
fn locate(children: &[Node], axis: &Axis, target: u64) -> Result<Found, u64> {
    let mut start: u64 = 0;
    for (at, node) in children.iter().enumerate() {
        let Node::Element(element) = node else {
            continue;
        };
        if axis.is_item(element) {
            let repeat = axis.repeat(element);
            if target < start.saturating_add(repeat) {
                return Ok(Found {
                    path: vec![at],
                    offset: target - start,
                });
            }
            start = start.saturating_add(repeat);
        } else if axis.is_group(element) {
            match locate(&element.children, axis, target - start) {
                Ok(mut found) => {
                    found.path.insert(0, at);
                    return Ok(found);
                }
                Err(inside) => start = start.saturating_add(inside),
            }
        }
        if start > target {
            break;
        }
    }
    Err(start)
}

/// The children of the group at `path` among `children`.
fn children_at<'a>(children: &'a mut Vec<Node>, path: &[usize]) -> Option<&'a mut Vec<Node>> {
    match path.split_first() {
        Some((first, rest)) => match children.get_mut(*first) {
            Some(Node::Element(group)) => children_at(&mut group.children, rest),
            _ => None,
        },
        None => Some(children),
    }
}

/// Splits the run at `found` so the place asked for is a run of one, and
/// returns it.
fn split<'a>(
    children: &'a mut Vec<Node>,
    axis: &Axis,
    found: &Found,
    prefixes: &SheetPrefixes,
) -> Option<&'a mut Element> {
    let (last, groups) = found.path.split_last()?;
    let siblings = children_at(children, groups)?;
    let Some(Node::Element(element)) = siblings.get(*last) else {
        return None;
    };
    let repeat = axis.repeat(element);
    if repeat > 1 {
        let run = |n: u64| {
            let mut copy = element.clone();
            set_count(&mut copy, axis.repeat, n, prefixes);
            Node::Element(copy)
        };
        let mut runs = Vec::with_capacity(3);
        if found.offset > 0 {
            runs.push(run(found.offset));
        }
        runs.push(run(1));
        if repeat - found.offset > 1 {
            runs.push(run(repeat - found.offset - 1));
        }
        siblings.splice(*last..=*last, runs);
    }
    let at = *last + usize::from(found.offset > 0 && repeat > 1);
    match siblings.get_mut(at) {
        Some(Node::Element(element)) => Some(element),
        _ => None,
    }
}

/// Splits the run of `axis` that `at` is inside, so a run starts there.
fn cut(children: &mut Vec<Node>, axis: &Axis, at: u64, prefixes: &SheetPrefixes) {
    let Ok(found) = locate(children, axis, at) else {
        return;
    };
    if found.offset == 0 {
        return;
    }
    let Some((last, groups)) = found.path.split_last() else {
        return;
    };
    let Some(siblings) = children_at(children, groups) else {
        return;
    };
    let Some(Node::Element(element)) = siblings.get(*last) else {
        return;
    };
    let repeat = axis.repeat(element);
    let mut before = element.clone();
    let mut after = element.clone();
    set_count(&mut before, axis.repeat, found.offset, prefixes);
    set_count(&mut after, axis.repeat, repeat - found.offset, prefixes);
    siblings.splice(*last..=*last, [Node::Element(before), Node::Element(after)]);
}

/// Calls `change` on each run of `axis` among `children` whose places all
/// lie in `places`, counting from `start`. Runs are cut at its ends
/// first ([`cut`]), so none lies across them.
fn each_in(
    children: &mut [Node],
    axis: &Axis,
    places: &std::ops::Range<u64>,
    start: &mut u64,
    change: &mut dyn FnMut(&mut Element),
) {
    for node in children {
        if *start >= places.end {
            return;
        }
        let Node::Element(element) = node else {
            continue;
        };
        if axis.is_item(element) {
            let repeat = axis.repeat(element);
            if *start >= places.start && start.saturating_add(repeat) <= places.end {
                change(element);
            }
            *start = start.saturating_add(repeat);
        } else if axis.is_group(element) {
            each_in(&mut element.children, axis, places, start, change);
        }
    }
}

/// The count in the attribute `local` (table namespace) of `element`:
/// from 1 to `u32::MAX`, so sums of them fit in 64 bits.
fn count(element: &Element, local: &str) -> u64 {
    element
        .attribute(namespace::TABLE, local)
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map_or(1, |n| n.clamp(1, u64::from(u32::MAX)))
}

/// Sets the count `local` of `element` to `n`, removing it for 1.
fn set_count(element: &mut Element, local: &str, n: u64, prefixes: &SheetPrefixes) {
    if n == 1 {
        remove_attribute(&mut element.attributes, namespace::TABLE, local);
    } else {
        set_table_attribute(element, local, &n.to_string(), prefixes);
    }
}

/// Sets the table attribute `local` of `element`, written with a prefix
/// one of its table attributes has, else the sheet's: never the element
/// name's own, which may be none (a default namespace), and unprefixed
/// attributes are in no namespace.
fn set_table_attribute(element: &mut Element, local: &str, value: &str, prefixes: &SheetPrefixes) {
    let prefix = element
        .attributes
        .iter()
        .find(|attribute| attribute.namespace.as_deref() == Some(namespace::TABLE))
        .map(|attribute| element::prefix_part(&attribute.name))
        .filter(|prefix| !prefix.is_empty())
        .unwrap_or(&prefixes.table)
        .to_owned();
    set_attribute(
        &mut element.attributes,
        namespace::TABLE,
        &prefix,
        local,
        value,
    );
}

/// Sets the attribute `local` in `uri` (written with `prefix` if new).
fn set_attribute(
    attributes: &mut Vec<Attribute>,
    uri: &str,
    prefix: &str,
    local: &str,
    value: &str,
) {
    if let Some(attribute) = attributes
        .iter_mut()
        .find(|attribute| attribute.is(uri, local))
    {
        value.clone_into(&mut attribute.value);
    } else {
        attributes.push(Attribute {
            name: element::qualified(prefix, local),
            namespace: Some(Arc::from(uri)),
            value: value.to_owned(),
        });
    }
}

/// Removes the attribute `local` in `uri`.
fn remove_attribute(attributes: &mut Vec<Attribute>, uri: &str, local: &str) {
    attributes.retain(|attribute| !attribute.is(uri, local));
}

/// A new element `local` in the table namespace.
fn table_element(prefixes: &SheetPrefixes, local: &str) -> Element {
    Element {
        name: element::qualified(&prefixes.table, local),
        namespace: Some(Arc::from(namespace::TABLE)),
        attributes: Vec::new(),
        children: Vec::new(),
    }
}

/// Whether `text` can be written in XML.
fn writable(text: &str) -> bool {
    text.chars().all(is_xml_char)
}

impl Sheet {
    /// The sheet `element`, a `table:table`.
    pub(crate) fn new(element: Element, prefixes: Arc<SheetPrefixes>) -> Self {
        Self { element, prefixes }
    }

    /// A new, empty sheet called `name` (its characters XML can't hold
    /// left out).
    pub(crate) fn blank(name: &str, prefixes: Arc<SheetPrefixes>) -> Self {
        let mut table = table_element(&prefixes, "table");
        let name: String = name.chars().filter(|c| is_xml_char(*c)).collect();
        set_attribute(
            &mut table.attributes,
            namespace::TABLE,
            &prefixes.table,
            "name",
            &name,
        );
        table
            .children
            .push(Node::Element(table_element(&prefixes, "table-column")));
        table.children.push(Node::Element(new_row(&prefixes)));
        Self::new(table, prefixes)
    }

    /// The `table:table` element.
    pub fn element(&self) -> &Element {
        &self.element
    }

    /// The element, to write back.
    pub(crate) fn into_element(self) -> Element {
        self.element
    }

    /// The sheet's name.
    pub fn name(&self) -> &str {
        self.element
            .attribute(namespace::TABLE, "name")
            .unwrap_or_default()
    }

    /// Renames the sheet.
    ///
    /// # Errors
    /// [`SheetError::BadText`]: a character XML can't hold.
    pub fn set_name(&mut self, name: &str) -> Result<(), SheetError> {
        if !writable(name) {
            return Err(SheetError::BadText);
        }
        set_attribute(
            &mut self.element.attributes,
            namespace::TABLE,
            &self.prefixes.table,
            "name",
            name,
        );
        Ok(())
    }

    /// The rows and columns holding something, from the first: up to the
    /// last row and column with a value, text, a formula or a note, or
    /// that a merge covers. Within [`MAX_ROWS`] and [`MAX_COLUMNS`].
    pub fn used(&self) -> Span {
        let mut rows: u64 = 0;
        let mut columns: u64 = 0;
        let mut start: u64 = 0;
        for_each_row(&self.element.children, &mut |row: &Element, repeat: u64| {
            let mut column: u64 = 0;
            for cell in row_cells(row) {
                let across = CELLS.repeat(cell);
                if holds_something(cell) {
                    let span = if is_covered(cell) {
                        Span::ONE
                    } else {
                        span_of(cell)
                    };
                    let end = column
                        .saturating_add(across - 1)
                        .saturating_add(u64::from(span.columns));
                    let down = start
                        .saturating_add(repeat - 1)
                        .saturating_add(u64::from(span.rows));
                    columns = columns.max(end);
                    rows = rows.max(down);
                }
                column = column.saturating_add(across);
            }
            start = start.saturating_add(repeat);
        });
        Span {
            rows: clamp(rows, MAX_ROWS),
            columns: clamp(columns, MAX_COLUMNS),
        }
    }

    /// The cell at `row` and `column`: empty past the sheet's end or
    /// outside [`MAX_ROWS`] and [`MAX_COLUMNS`].
    pub fn cell(&self, row: u32, column: u32) -> Cell {
        if row >= MAX_ROWS || column >= MAX_COLUMNS {
            return Cell::empty();
        }
        let Ok(found) = locate(&self.element.children, &ROWS, u64::from(row)) else {
            return Cell::empty();
        };
        let Some(row) = element_at(&self.element.children, &found.path) else {
            return Cell::empty();
        };
        match locate(&row.children, &CELLS, u64::from(column)) {
            Ok(found) => element_at(&row.children, &found.path).map_or_else(Cell::empty, read_cell),
            Err(_) => Cell::empty(),
        }
    }

    /// The merges, each cell spanning more than itself, at most
    /// [`MAX_MERGES_LISTED`]; within [`MAX_ROWS`] and [`MAX_COLUMNS`].
    pub fn merges(&self) -> Vec<CellRange> {
        let mut merges = Vec::new();
        self.for_each_merge_run(&mut |area, span| {
            for row in area.rows.clone() {
                for column in area.columns.clone() {
                    if merges.len() == MAX_MERGES_LISTED {
                        return false;
                    }
                    merges.push(CellRange {
                        row: clamp(row, MAX_ROWS),
                        column: clamp(column, MAX_COLUMNS),
                        span,
                    });
                }
            }
            true
        });
        merges
    }

    /// Calls `visit` with each run of merging cells: the places the run's
    /// cells start at, within the sheet, and their span. Stops when it
    /// returns false.
    fn for_each_merge_run(&self, visit: &mut dyn FnMut(Area, Span) -> bool) {
        let mut start: u64 = 0;
        let mut going = true;
        for_each_row(&self.element.children, &mut |row: &Element, repeat: u64| {
            let mut column: u64 = 0;
            for cell in row_cells(row) {
                let across = CELLS.repeat(cell);
                let span = span_of(cell);
                let rows = start..start.saturating_add(repeat).min(u64::from(MAX_ROWS));
                let columns = column..column.saturating_add(across).min(u64::from(MAX_COLUMNS));
                if going
                    && span != Span::ONE
                    && !is_covered(cell)
                    && !rows.is_empty()
                    && !columns.is_empty()
                {
                    going = visit(Area { rows, columns }, span);
                }
                column = column.saturating_add(across);
            }
            start = start.saturating_add(repeat);
        });
    }

    /// Sets the value and formula of the cell at `row` and `column`, its
    /// style, note and merge kept. The text shown is written plainly; the
    /// program opening the file formats it again.
    ///
    /// # Errors
    /// A place outside the sheet, a number not finite, text XML can't
    /// hold.
    pub fn set_cell(
        &mut self,
        row: u32,
        column: u32,
        value: &CellValue,
        formula: Option<&str>,
    ) -> Result<(), SheetError> {
        let (number, text) = match value {
            CellValue::Number(n) | CellValue::Percentage(n) => (Some(*n), ""),
            CellValue::Currency { amount, currency } => (Some(*amount), currency.as_str()),
            CellValue::Date(text)
            | CellValue::Time(text)
            | CellValue::Text(text)
            | CellValue::Error(text) => (None, text.as_str()),
            CellValue::Empty | CellValue::Boolean(_) => (None, ""),
        };
        if number.is_some_and(|n| !n.is_finite()) {
            return Err(SheetError::NotFinite);
        }
        if !writable(text) || !formula.is_none_or(writable) {
            return Err(SheetError::BadText);
        }
        let prefixes = Arc::clone(&self.prefixes);
        let cell = self.cell_mut(row, column)?;
        write_value(cell, value, formula, &prefixes);
        Ok(())
    }

    /// Sets the style of the cell at `row` and `column`; `None` for the
    /// column's default.
    ///
    /// # Errors
    /// A place outside the sheet, a name XML can't hold.
    pub fn set_style(
        &mut self,
        row: u32,
        column: u32,
        style: Option<&str>,
    ) -> Result<(), SheetError> {
        if !style.is_none_or(writable) {
            return Err(SheetError::BadText);
        }
        let prefixes = Arc::clone(&self.prefixes);
        let cell = self.cell_mut(row, column)?;
        match style {
            Some(style) => set_table_attribute(cell, "style-name", style, &prefixes),
            None => remove_attribute(&mut cell.attributes, namespace::TABLE, "style-name"),
        }
        Ok(())
    }

    /// Merges `range`: its first cell spans it, the others are covered,
    /// their contents kept as LibreOffice keeps them. Whole runs change,
    /// so merging whole columns costs no more than a few cells.
    ///
    /// # Errors
    /// A range of one cell or none, past the sheet, or over another merge.
    pub fn merge(&mut self, range: CellRange) -> Result<(), SheetError> {
        let area = Area::of(&range);
        let inside =
            area.rows.end <= u64::from(MAX_ROWS) && area.columns.end <= u64::from(MAX_COLUMNS);
        if range.span.rows == 0 || range.span.columns == 0 || range.span == Span::ONE || !inside {
            return Err(SheetError::BadMerge);
        }
        let mut clash = false;
        self.for_each_merge_run(&mut |cells, span| {
            // Everything the run's merges cover, at its widest.
            let covered = Area {
                rows: cells.rows.start..(cells.rows.end - 1).saturating_add(u64::from(span.rows)),
                columns: cells.columns.start
                    ..(cells.columns.end - 1).saturating_add(u64::from(span.columns)),
            };
            clash = covered.overlaps(&area);
            !clash
        });
        if clash {
            return Err(SheetError::BadMerge);
        }
        let prefixes = Arc::clone(&self.prefixes);
        // The rows and cells exist up to the range's far corner.
        let last_row = range.row + range.span.rows - 1;
        let last_column = range.column + range.span.columns - 1;
        self.cell_mut(last_row, last_column)?;
        self.change_runs(&area, &mut |cell| {
            rename_cell(cell, "covered-table-cell", &prefixes);
        });
        let first = self.cell_mut(range.row, range.column)?;
        rename_cell(first, "table-cell", &prefixes);
        set_span(first, range.span, &prefixes);
        Ok(())
    }

    /// Undoes the merge starting at `row` and `column`, if one does: its
    /// covered cells become cells again, a run at a time.
    pub fn unmerge(&mut self, row: u32, column: u32) {
        let span = match self.cell(row, column) {
            cell if !cell.covered && cell.span != Span::ONE => cell.span,
            _ => return,
        };
        let prefixes = Arc::clone(&self.prefixes);
        let area = Area {
            rows: u64::from(row)..u64::from(row).saturating_add(u64::from(span.rows)),
            columns: u64::from(column)..u64::from(column).saturating_add(u64::from(span.columns)),
        };
        self.change_runs(&area, &mut |cell| {
            if is_covered(cell) {
                rename_cell(cell, "table-cell", &prefixes);
            }
        });
        // In the sheet: it was read there.
        if let Ok(first) = self.cell_mut(row, column) {
            set_span(first, Span::ONE, &prefixes);
        }
    }

    /// Calls `change` on every run of cells inside `area` that exists,
    /// runs cut at its edges first.
    fn change_runs(&mut self, area: &Area, change: &mut dyn FnMut(&mut Element)) {
        let prefixes = Arc::clone(&self.prefixes);
        let children = &mut self.element.children;
        cut(children, &ROWS, area.rows.start, &prefixes);
        cut(children, &ROWS, area.rows.end, &prefixes);
        let mut start = 0;
        each_in(children, &ROWS, &area.rows, &mut start, &mut |row| {
            cut(&mut row.children, &CELLS, area.columns.start, &prefixes);
            cut(&mut row.children, &CELLS, area.columns.end, &prefixes);
            let mut start = 0;
            each_in(&mut row.children, &CELLS, &area.columns, &mut start, change);
        });
    }

    /// The cell at `row` and `column` as a run of its own, rows, cells and
    /// columns added up to it if the sheet ends before.
    fn cell_mut(&mut self, row: u32, column: u32) -> Result<&mut Element, SheetError> {
        if row >= MAX_ROWS || column >= MAX_COLUMNS {
            return Err(SheetError::OutOfRange { row, column });
        }
        let prefixes = Arc::clone(&self.prefixes);
        let children = &mut self.element.children;
        if let Err(declared) = locate(children, &COLUMNS, u64::from(column)) {
            let mut columns = table_element(&prefixes, "table-column");
            set_count(
                &mut columns,
                COLUMNS.repeat,
                u64::from(column) + 1 - declared,
                &prefixes,
            );
            // After the columns, else before the rows, else before what
            // comes after both.
            let at = last_position(children, &COLUMNS)
                .map(|at| at + 1)
                .or_else(|| first_position(children, &ROWS))
                .unwrap_or_else(|| end_of_grid(children));
            children.insert(at, Node::Element(columns));
        }
        let found = match locate(children, &ROWS, u64::from(row)) {
            Ok(found) => found,
            Err(rows) => {
                let at = last_position(children, &ROWS)
                    .or_else(|| last_position(children, &COLUMNS))
                    .map_or_else(|| end_of_grid(children), |at| at + 1);
                let mut added = Vec::new();
                if u64::from(row) > rows {
                    let mut filler = new_row(&prefixes);
                    set_count(&mut filler, ROWS.repeat, u64::from(row) - rows, &prefixes);
                    added.push(Node::Element(filler));
                }
                added.push(Node::Element(new_row(&prefixes)));
                let path = vec![at + added.len() - 1];
                children.splice(at..at, added);
                Found { path, offset: 0 }
            }
        };
        let out = SheetError::OutOfRange { row, column };
        let row_element = split(children, &ROWS, &found, &prefixes).ok_or(out)?;
        let cells = &mut row_element.children;
        let found = match locate(cells, &CELLS, u64::from(column)) {
            Ok(found) => found,
            Err(have) => {
                // After the row's last cell.
                let at = cells
                    .iter()
                    .rposition(|node| matches!(node, Node::Element(cell) if CELLS.is_item(cell)))
                    .map_or(cells.len(), |at| at + 1);
                let mut added = Vec::new();
                if u64::from(column) > have {
                    let mut filler = table_element(&prefixes, "table-cell");
                    set_count(
                        &mut filler,
                        CELLS.repeat,
                        u64::from(column) - have,
                        &prefixes,
                    );
                    added.push(Node::Element(filler));
                }
                added.push(Node::Element(table_element(&prefixes, "table-cell")));
                let path = vec![at + added.len() - 1];
                cells.splice(at..at, added);
                Found { path, offset: 0 }
            }
        };
        split(cells, &CELLS, &found, &prefixes).ok_or(out)
    }
}

/// A new row of one empty cell.
fn new_row(prefixes: &SheetPrefixes) -> Element {
    let mut row = table_element(prefixes, "table-row");
    row.children
        .push(Node::Element(table_element(prefixes, "table-cell")));
    row
}

/// Where rows and columns end in a table having neither: before its
/// named ranges, which come after them.
fn end_of_grid(children: &[Node]) -> usize {
    children
        .iter()
        .position(|node| {
            matches!(node, Node::Element(element)
                if element.is(namespace::TABLE, "named-expressions"))
        })
        .unwrap_or(children.len())
}

/// The index of the first item or group of `axis` among `children`.
fn first_position(children: &[Node], axis: &Axis) -> Option<usize> {
    children.iter().position(|node| {
        matches!(node, Node::Element(element) if axis.is_item(element) || axis.is_group(element))
    })
}

/// The index of the last item or group of `axis` among `children`.
fn last_position(children: &[Node], axis: &Axis) -> Option<usize> {
    children.iter().rposition(|node| {
        matches!(node, Node::Element(element) if axis.is_item(element) || axis.is_group(element))
    })
}

/// The element at `path` among `children`.
fn element_at<'a>(children: &'a [Node], path: &[usize]) -> Option<&'a Element> {
    let (first, rest) = path.split_first()?;
    let Some(Node::Element(element)) = children.get(*first) else {
        return None;
    };
    if rest.is_empty() {
        Some(element)
    } else {
        element_at(&element.children, rest)
    }
}

/// The cells of `row`.
fn row_cells(row: &Element) -> impl Iterator<Item = &Element> {
    row.elements().filter(|cell| CELLS.is_item(cell))
}

/// Calls `visit` with each row run among `children`, through groups, and
/// how many rows it stands for.
fn for_each_row(children: &[Node], visit: &mut dyn FnMut(&Element, u64)) {
    for node in children {
        let Node::Element(element) = node else {
            continue;
        };
        if ROWS.is_item(element) {
            visit(element, ROWS.repeat(element));
        } else if ROWS.is_group(element) {
            for_each_row(&element.children, visit);
        }
    }
}

/// `n`, at most `most`.
fn clamp(n: u64, most: u32) -> u32 {
    u32::try_from(n.min(u64::from(most))).unwrap_or(most)
}

/// Whether `cell` is covered by a merge.
fn is_covered(cell: &Element) -> bool {
    cell.local_name() == "covered-table-cell"
}

/// How far `cell` spans.
fn span_of(cell: &Element) -> Span {
    let read = |local| clamp(count(cell, local), u32::MAX);
    Span {
        rows: read("number-rows-spanned"),
        columns: read("number-columns-spanned"),
    }
}

/// Whether `cell` holds anything: a value, a formula, text, a note, a
/// merge.
fn holds_something(cell: &Element) -> bool {
    cell.attribute(namespace::OFFICE, "value-type").is_some()
        || cell.attribute(namespace::TABLE, "formula").is_some()
        || cell
            .children
            .iter()
            .any(|node| matches!(node, Node::Element(_)))
        || (!is_covered(cell) && span_of(cell) != Span::ONE)
}

/// `cell` as a [`Cell`].
fn read_cell(cell: &Element) -> Cell {
    let office = |local| cell.attribute(namespace::OFFICE, local);
    let text = cell_text(cell);
    let number = |local| {
        office(local)
            .and_then(|value| value.trim().parse::<f64>().ok())
            .filter(|n| n.is_finite())
    };
    let as_text = || CellValue::Text(text.clone());
    let error = cell.attribute(namespace::CALCEXT, "value-type") == Some("error");
    let value = match office("value-type") {
        _ if error => CellValue::Error(text.clone()),
        Some("float") => number("value").map_or_else(as_text, CellValue::Number),
        Some("percentage") => number("value").map_or_else(as_text, CellValue::Percentage),
        Some("currency") => number("value").map_or_else(as_text, |amount| CellValue::Currency {
            amount,
            currency: office("currency").unwrap_or_default().to_owned(),
        }),
        Some("date") => CellValue::Date(office("date-value").unwrap_or_default().to_owned()),
        Some("time") => CellValue::Time(office("time-value").unwrap_or_default().to_owned()),
        Some("boolean") => CellValue::Boolean(office("boolean-value") == Some("true")),
        Some("string") => {
            CellValue::Text(office("string-value").map_or_else(|| text.clone(), str::to_owned))
        }
        _ if text.is_empty() => CellValue::Empty,
        _ => as_text(),
    };
    Cell {
        value,
        formula: cell
            .attribute(namespace::TABLE, "formula")
            .map(str::to_owned),
        style: cell
            .attribute(namespace::TABLE, "style-name")
            .map(str::to_owned),
        span: if is_covered(cell) {
            Span::ONE
        } else {
            span_of(cell)
        },
        covered: is_covered(cell),
        text,
    }
}

/// The text of `cell`'s paragraphs, lines joined with `\n`, at most
/// [`MAX_CELL_TEXT`] bytes.
fn cell_text(cell: &Element) -> String {
    let mut text = String::new();
    let mut first = true;
    for paragraph in cell
        .elements()
        .filter(|element| element.is(namespace::TEXT, "p") || element.is(namespace::TEXT, "h"))
    {
        if !first {
            push_limited(&mut text, "\n");
        }
        first = false;
        paragraph_text(paragraph, &mut text);
    }
    text
}

/// Adds the text inside `element` to `out`.
fn paragraph_text(element: &Element, out: &mut String) {
    for node in &element.children {
        match node {
            Node::Text(text) => push_limited(out, text),
            Node::Element(child) if child.is(namespace::TEXT, "s") => {
                let spaces = child
                    .attribute(namespace::TEXT, "c")
                    .and_then(|c| c.parse::<usize>().ok())
                    .unwrap_or(1)
                    .min(MAX_CELL_TEXT.saturating_sub(out.len()));
                push_limited(out, &" ".repeat(spaces));
            }
            Node::Element(child) if child.is(namespace::TEXT, "tab") => push_limited(out, "\t"),
            Node::Element(child) if child.is(namespace::TEXT, "line-break") => {
                push_limited(out, "\n");
            }
            // Notes inside text aren't the cell's text.
            Node::Element(child)
                if child.is(namespace::TEXT, "note")
                    || child.is(namespace::OFFICE, "annotation") => {}
            Node::Element(child) => paragraph_text(child, out),
            Node::Comment(_) | Node::ProcessingInstruction(_) => {}
        }
    }
}

/// Adds as much of `text` to `out` as [`MAX_CELL_TEXT`] allows.
fn push_limited(out: &mut String, text: &str) {
    let room = MAX_CELL_TEXT.saturating_sub(out.len());
    out.push_str(&text[..text.floor_char_boundary(room)]);
}

/// The attributes a cell's value and formula are in, replaced when it
/// changes: the value, LibreOffice's copy of its type, and the formula
/// with its array's size.
const VALUE_ATTRIBUTES: [(&str, &str); 11] = [
    (namespace::OFFICE, "value-type"),
    (namespace::OFFICE, "value"),
    (namespace::OFFICE, "currency"),
    (namespace::OFFICE, "date-value"),
    (namespace::OFFICE, "time-value"),
    (namespace::OFFICE, "boolean-value"),
    (namespace::OFFICE, "string-value"),
    (namespace::CALCEXT, "value-type"),
    (namespace::TABLE, "formula"),
    (namespace::TABLE, "number-matrix-columns-spanned"),
    (namespace::TABLE, "number-matrix-rows-spanned"),
];

/// Writes `value` and `formula` into `cell`: its old value, formula and
/// paragraphs replaced, everything else kept.
fn write_value(
    cell: &mut Element,
    value: &CellValue,
    formula: Option<&str>,
    prefixes: &SheetPrefixes,
) {
    for (uri, local) in VALUE_ATTRIBUTES {
        remove_attribute(&mut cell.attributes, uri, local);
    }
    cell.children.retain(|node| {
        !matches!(node, Node::Element(element)
            if element.is(namespace::TEXT, "p") || element.is(namespace::TEXT, "h"))
    });
    let mut set = |local: &str, text: &str| {
        set_attribute(
            &mut cell.attributes,
            namespace::OFFICE,
            &prefixes.office,
            local,
            text,
        );
    };
    let shown = match value {
        CellValue::Empty => String::new(),
        CellValue::Number(n) => {
            set("value-type", "float");
            set("value", &n.to_string());
            n.to_string()
        }
        CellValue::Percentage(n) => {
            set("value-type", "percentage");
            set("value", &n.to_string());
            format!("{}%", n * 100.0)
        }
        CellValue::Currency { amount, currency } => {
            set("value-type", "currency");
            set("value", &amount.to_string());
            if currency.is_empty() {
                amount.to_string()
            } else {
                set("currency", currency);
                format!("{amount} {currency}")
            }
        }
        CellValue::Date(date) => {
            set("value-type", "date");
            set("date-value", date);
            date.clone()
        }
        CellValue::Time(time) => {
            set("value-type", "time");
            set("time-value", time);
            time.clone()
        }
        CellValue::Boolean(yes) => {
            set("value-type", "boolean");
            set("boolean-value", if *yes { "true" } else { "false" });
            (if *yes { "TRUE" } else { "FALSE" }).to_owned()
        }
        CellValue::Text(text) | CellValue::Error(text) => {
            set("value-type", "string");
            text.clone()
        }
    };
    if let Some(formula) = formula {
        set_table_attribute(cell, "formula", formula, prefixes);
    }
    if !shown.is_empty() {
        for line in shown.split('\n') {
            cell.children.push(Node::Element(paragraph(line, prefixes)));
        }
    }
}

/// A `text:p` of `line`, its spaces and tabs written as OpenDocument
/// keeps them: a space after another, or first, as `text:s`, a tab as
/// `text:tab` (plain white space in a paragraph collapses).
fn paragraph(line: &str, prefixes: &SheetPrefixes) -> Element {
    let text_element = |local: &str| Element {
        name: element::qualified(&prefixes.text, local),
        namespace: Some(Arc::from(namespace::TEXT)),
        attributes: Vec::new(),
        children: Vec::new(),
    };
    let mut paragraph = text_element("p");
    let mut plain = String::new();
    let mut spaces = 0;
    let flush = |paragraph: &mut Element, plain: &mut String, spaces: &mut usize| {
        if !plain.is_empty() {
            paragraph.children.push(Node::Text(std::mem::take(plain)));
        }
        if *spaces > 0 {
            let mut space = text_element("s");
            if *spaces > 1 {
                set_attribute(
                    &mut space.attributes,
                    namespace::TEXT,
                    &prefixes.text,
                    "c",
                    &spaces.to_string(),
                );
            }
            paragraph.children.push(Node::Element(space));
            *spaces = 0;
        }
    };
    for c in line.chars() {
        match c {
            ' ' if spaces == 0 && !plain.is_empty() && !plain.ends_with(' ') => plain.push(' '),
            ' ' => spaces += 1,
            '\t' => {
                flush(&mut paragraph, &mut plain, &mut spaces);
                paragraph.children.push(Node::Element(text_element("tab")));
            }
            other => {
                flush(&mut paragraph, &mut plain, &mut spaces);
                plain.push(other);
            }
        }
    }
    // A space at the end collapses too.
    if plain.ends_with(' ') {
        plain.pop();
        flush(&mut paragraph, &mut plain, &mut spaces);
        spaces = 1;
    }
    flush(&mut paragraph, &mut plain, &mut spaces);
    paragraph
}

/// Sets the span of `cell`.
fn set_span(cell: &mut Element, span: Span, prefixes: &SheetPrefixes) {
    for (local, n) in [
        ("number-rows-spanned", span.rows),
        ("number-columns-spanned", span.columns),
    ] {
        if n == 1 {
            remove_attribute(&mut cell.attributes, namespace::TABLE, local);
        } else {
            set_table_attribute(cell, local, &n.to_string(), prefixes);
        }
    }
}

/// Makes `cell` a `table:local` (a cell or a covered one), its span gone.
fn rename_cell(cell: &mut Element, local: &str, prefixes: &SheetPrefixes) {
    let prefix = element::prefix_part(&cell.name).to_owned();
    cell.name = element::qualified(&prefix, local);
    set_span(cell, Span::ONE, prefixes);
}
