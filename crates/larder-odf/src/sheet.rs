//! A sheet of an OpenDocument spreadsheet, for editing (D-095).
//!
//! A sheet is its `table:table` element, kept whole: rows and columns
//! stay the runs the file repeats them in (`number-rows-repeated`,
//! `number-columns-repeated`), inside their groups and header rows, and
//! everything Larder doesn't read is written back as it was. Reading a
//! cell walks the runs; changing one splits only the run it is in, and a
//! merge changes whole runs, so a sheet declaring a million empty rows
//! costs one element, and an edit a few more.

use std::ops::Range;
use std::sync::Arc;

use crate::Attribute;
use crate::Element;
use crate::Node;
use crate::element;
use crate::is_xml_char;
use crate::namespace;
use serde::Deserialize;
use serde::Serialize;

mod layout;

pub use layout::MAX_MERGES_CHANGED;

/// The rows a sheet addresses: LibreOffice's largest sheet. Rows past it
/// are kept as written but can't be read or changed.
pub const MAX_ROWS: u32 = 1 << 20;

/// The columns a sheet addresses, as for rows.
pub const MAX_COLUMNS: u32 = 1 << 14;

/// The most merges [`Sheet::merges`] lists: a repeated merging cell is a
/// merge each time it repeats.
pub const MAX_MERGES_LISTED: usize = 1 << 16;

/// The most runs of cells one format change may restyle: the runs the
/// rows in its range have there, and those cutting them makes.
pub const MAX_RESTYLED_RUNS: u64 = 1 << 20;

/// The most bytes of cells and rows one format change may copy in
/// cutting runs, roughly: a run cut in two is copied whole.
pub const MAX_RESTYLED_BYTES: u64 = 64 << 20;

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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
    /// A range of no cells, or past the sheet.
    #[error("not a range of cells in the sheet")]
    BadRange,
    /// A length, colour, border or font that isn't one.
    #[error("not a format a file can hold")]
    BadFormat,
    /// A change that would make more than [`MAX_RESTYLED_RUNS`] runs.
    #[error("too many differently formatted cells to change at once")]
    TooLarge,
    /// A copy holding more than [`crate::MAX_CLIP_TEXT`] of text.
    #[error("too much text to copy at once")]
    TooMuchText,
    /// No sheet at that place.
    #[error("no such sheet")]
    NoSuchSheet,
    /// A part the file's manifest can't list (it names its namespace by
    /// a default namespace only).
    #[error("the file's manifest can't list a new part")]
    Unlistable,
    /// A formula typed that Larder doesn't read.
    #[error("not a formula Larder reads")]
    BadFormula,
    /// A sheet name another sheet has, or that can't be one.
    #[error("not a name a sheet can have here")]
    BadName,
    /// Rows or columns inserted would push cells holding something off
    /// the sheet.
    #[error("no room: cells would be pushed off the sheet")]
    NoRoom,
    /// A merge is in the way of a change, as of a sort.
    #[error("merged cells are in the way")]
    Merged,
}

/// A row or a column, as its run declares it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Band {
    /// Its style, `table:style-name`: its width or height.
    pub style: Option<String>,
    /// The style of its cells without one of their own.
    pub cell_style: Option<String>,
    /// Hidden or filtered out (`table:visibility`).
    pub hidden: bool,
}

/// Which bands a change is to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Bands {
    /// Rows.
    Rows,
    /// Columns.
    Columns,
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
    locate_hinted(children, axis, target, &[]).map(|(found, _)| found)
}

/// Where a run of `axis` is found: each level's child and the place it
/// starts at (counted within its group), from the table down.
type Trail = Vec<(usize, u64)>;

/// As [`locate`], looking from `hint` (the trail of a place at most
/// `target`) rather than the first child, and giving the trail too.
fn locate_hinted(
    children: &[Node],
    axis: &Axis,
    target: u64,
    hint: &[(usize, u64)],
) -> Result<(Found, Trail), u64> {
    let (from, mut start, inner) = match hint.split_first() {
        Some((&(from, start), inner)) if start <= target => (from, start, inner),
        _ => (0, 0, &[][..]),
    };
    for (at, node) in children.iter().enumerate().skip(from) {
        let Node::Element(element) = node else {
            continue;
        };
        if axis.is_item(element) {
            let repeat = axis.repeat(element);
            if target < start.saturating_add(repeat) {
                let found = Found {
                    path: vec![at],
                    offset: target - start,
                };
                return Ok((found, vec![(at, start)]));
            }
            start = start.saturating_add(repeat);
        } else if axis.is_group(element) {
            // The hint goes on inside only the group it was in.
            let inner = if at == from { inner } else { &[] };
            match locate_hinted(&element.children, axis, target - start, inner) {
                Ok((mut found, mut trail)) => {
                    found.path.insert(0, at);
                    trail.insert(0, (at, start));
                    return Ok((found, trail));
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

/// `trail` once [`split`] has cut the run it ends at so one starts at
/// `found`: that run is one further on, `found.offset` later.
fn split_trail(mut trail: Trail, found: &Found) -> Trail {
    if let Some(last) = trail.last_mut()
        && found.offset > 0
    {
        *last = (last.0 + 1, last.1 + found.offset);
    }
    trail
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

/// Cuts the cell runs of `row` at each of `at` (sorted), in one pass, so
/// a run starts at each.
fn cut_cells(row: &mut Element, at: &[u64], prefixes: &SheetPrefixes) {
    let mut start: u64 = 0;
    let mut next = 0;
    let mut children = Vec::with_capacity(row.children.len());
    for node in std::mem::take(&mut row.children) {
        let Node::Element(cell) = node else {
            children.push(node);
            continue;
        };
        if !CELLS.is_item(&cell) {
            children.push(Node::Element(cell));
            continue;
        }
        let repeat = CELLS.repeat(&cell);
        let end = start.saturating_add(repeat);
        while at.get(next).is_some_and(|point| *point <= start) {
            next += 1;
        }
        let mut from = start;
        while let Some(point) = at.get(next).copied().filter(|point| *point < end) {
            let mut part = cell.clone();
            set_count(&mut part, CELLS.repeat, point - from, prefixes);
            children.push(Node::Element(part));
            from = point;
            next += 1;
        }
        if from == start {
            children.push(Node::Element(cell));
        } else {
            let mut rest = cell;
            set_count(&mut rest, CELLS.repeat, end - from, prefixes);
            children.push(Node::Element(rest));
        }
        start = end;
    }
    row.children = children;
}

/// Calls `change` with each run of `axis` among `children` whose places
/// all lie in `places`, and where it starts, counting from `start`. Runs are cut at its ends
/// first ([`cut`]), so none lies across them.
fn each_in(
    children: &mut [Node],
    axis: &Axis,
    places: &std::ops::Range<u64>,
    start: &mut u64,
    change: &mut dyn FnMut(u64, &mut Element),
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
                change(*start, element);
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

    /// The `table:table` element, to change.
    pub(crate) fn element_mut(&mut self) -> &mut Element {
        &mut self.element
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

    /// Renames the sheet: [`Spreadsheet::rename_sheet`](crate::Spreadsheet::rename_sheet)
    /// checks the name.
    pub(crate) fn set_name(&mut self, name: &str) {
        set_attribute(
            &mut self.element.attributes,
            namespace::TABLE,
            &self.prefixes.table,
            "name",
            name,
        );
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

    /// Calls `visit` with each run of cells holding something, row by
    /// row: the rows and columns the run covers (within [`MAX_ROWS`] and
    /// [`MAX_COLUMNS`]), the cell, and its row's default cell style. One
    /// pass over the sheet.
    pub(crate) fn for_each_cell_run(&self, visit: &mut CellRunVisitor<'_>) {
        let mut start: u64 = 0;
        for_each_row(&self.element.children, &mut |row: &Element, repeat: u64| {
            let rows = clamp(start, MAX_ROWS)..clamp(start.saturating_add(repeat), MAX_ROWS);
            let mut column: u64 = 0;
            for cell in row_cells(row) {
                let across = CELLS.repeat(cell);
                let columns =
                    clamp(column, MAX_COLUMNS)..clamp(column.saturating_add(across), MAX_COLUMNS);
                if !rows.is_empty() && !columns.is_empty() && holds_something(cell) {
                    let row_style = row.attribute(namespace::TABLE, "default-cell-style-name");
                    visit(rows.clone(), columns, read_cell(cell), row_style);
                }
                column = column.saturating_add(across);
            }
            start = start.saturating_add(repeat);
        });
    }

    /// The cells of `rows` and `columns` (within [`MAX_ROWS`] and
    /// [`MAX_COLUMNS`]), row by row, each with its style: its own, else
    /// its row's or its column's default. One walk down to the window's
    /// last row; rows before it are only counted.
    pub fn window(&self, rows: Range<u32>, columns: Range<u32>) -> Vec<WindowRow> {
        self.window_cut(rows, columns, Cut::Shown)
            .unwrap_or_default()
    }

    /// As [`Sheet::window`], its cells cut as `cut` says; `None` if they
    /// are whole and hold more text than it allows.
    pub(crate) fn window_cut(
        &self,
        rows: Range<u32>,
        columns: Range<u32>,
        cut: Cut,
    ) -> Option<Vec<WindowRow>> {
        let mut text_bytes: usize = 0;
        let mut over = false;
        let rows = rows.start.min(MAX_ROWS)..rows.end.min(MAX_ROWS);
        let columns = columns.start.min(MAX_COLUMNS)..columns.end.min(MAX_COLUMNS);
        let column_styles = self.column_cell_styles();
        let column_style = |column: u32| style_at(&column_styles, column);
        let mut window: Vec<WindowRow> = Vec::new();
        let mut start: u64 = 0;
        walk_rows(
            &self.element.children,
            &mut start,
            u64::from(rows.end),
            &mut |row, from, repeat| {
                if over {
                    return;
                }
                let first = from.max(u64::from(rows.start));
                let last = from.saturating_add(repeat).min(u64::from(rows.end));
                if first >= last {
                    return;
                }
                let row_style = row
                    .attribute(namespace::TABLE, "default-cell-style-name")
                    .map(str::to_owned);
                let mut line = Vec::new();
                let mut column: u64 = 0;
                for cell in row_cells(row) {
                    let across = CELLS.repeat(cell);
                    let cell_end = column.saturating_add(across);
                    let first_column = column.max(u64::from(columns.start));
                    let last_column = cell_end.min(u64::from(columns.end));
                    if first_column < last_column {
                        let read = match cut {
                            Cut::Shown => window_cell(read_cell(cell)),
                            Cut::Whole { .. } => read_cell(cell),
                        };
                        // Whole cells are counted before they are copied
                        // into each place of the window they cover.
                        if let Cut::Whole { most_bytes } = cut {
                            let bytes = read
                                .text
                                .len()
                                .saturating_add(value_parts(&read.value).1.len())
                                .saturating_add(read.formula.as_ref().map_or(0, String::len));
                            let places = (last_column - first_column).saturating_mul(last - first);
                            let places = usize::try_from(places).unwrap_or(usize::MAX);
                            text_bytes = text_bytes.saturating_add(bytes.saturating_mul(places));
                            if text_bytes > most_bytes {
                                over = true;
                                return;
                            }
                        }
                        for at in first_column..last_column {
                            let at = clamp(at, MAX_COLUMNS);
                            let style = read
                                .style
                                .clone()
                                .or_else(|| row_style.clone())
                                .or_else(|| column_style(at));
                            line.push((read.clone(), style));
                        }
                    }
                    column = cell_end;
                    if column >= u64::from(columns.end) {
                        break;
                    }
                }
                // Past the row's last cell: empty, in its row's or column's
                // style.
                let have = u32::try_from(line.len()).unwrap_or(u32::MAX);
                for at in columns.start.saturating_add(have)..columns.end {
                    line.push((
                        Cell::empty(),
                        row_style.clone().or_else(|| column_style(at)),
                    ));
                }
                let band = band(row);
                for _ in first..last {
                    window.push(WindowRow {
                        band: band.clone(),
                        cells: line.clone(),
                    });
                }
            },
        );
        // Past the sheet's last row.
        let have = u32::try_from(window.len()).unwrap_or(u32::MAX);
        for _ in rows.start.saturating_add(have)..rows.end {
            window.push(WindowRow {
                band: Band::default(),
                cells: columns
                    .clone()
                    .map(|at| (Cell::empty(), column_style(at)))
                    .collect(),
            });
        }
        (!over).then_some(window)
    }

    /// Calls `visit` with each run of rows, through groups: the rows it
    /// covers (within [`MAX_ROWS`]), the run as a [`Band`], and its cell
    /// runs, empty ones too, each with the columns it covers (within
    /// [`MAX_COLUMNS`]). One pass over the sheet.
    pub(crate) fn for_each_row_run(&self, visit: &mut RowRunVisitor<'_>) {
        let mut start: u64 = 0;
        for_each_row(&self.element.children, &mut |row: &Element, repeat: u64| {
            let rows = clamp(start, MAX_ROWS)..clamp(start.saturating_add(repeat), MAX_ROWS);
            start = start.saturating_add(repeat);
            if rows.is_empty() {
                return;
            }
            let mut column: u64 = 0;
            let mut cells = Vec::new();
            for cell in row_cells(row) {
                let across = CELLS.repeat(cell);
                let columns =
                    clamp(column, MAX_COLUMNS)..clamp(column.saturating_add(across), MAX_COLUMNS);
                column = column.saturating_add(across);
                if !columns.is_empty() {
                    cells.push((columns, read_cell(cell)));
                }
            }
            visit(rows, band(row), cells);
        });
    }

    /// Each run of columns: the columns it covers (within
    /// [`MAX_COLUMNS`]) and the run as a [`Band`].
    pub(crate) fn column_runs(&self) -> Vec<(Range<u32>, Band)> {
        let mut runs = Vec::new();
        let mut start = 0;
        for_each_band(
            &self.element.children,
            &COLUMNS,
            &mut start,
            &mut |at: u64, repeat: u64, element: &Element| {
                let columns = clamp(at, MAX_COLUMNS)..clamp(at.saturating_add(repeat), MAX_COLUMNS);
                if !columns.is_empty() {
                    runs.push((columns, band(element)));
                }
            },
        );
        runs
    }

    /// The columns' default cell styles, run by run, within
    /// [`MAX_COLUMNS`]: one pass over the columns.
    pub(crate) fn column_cell_styles(&self) -> Vec<(Range<u32>, Option<String>)> {
        let mut styles = Vec::new();
        let mut start = 0;
        for_each_band(
            &self.element.children,
            &COLUMNS,
            &mut start,
            &mut |from, repeat, column| {
                let columns =
                    clamp(from, MAX_COLUMNS)..clamp(from.saturating_add(repeat), MAX_COLUMNS);
                if !columns.is_empty() {
                    styles.push((columns, band(column).cell_style));
                }
            },
        );
        styles
    }

    /// Writes `writes`, each as [`Sheet::set_cell_shown`] would, in one
    /// pass for cells in order: each found from where the last one was,
    /// not from the first row. Those it can't write are left as they
    /// were.
    pub(crate) fn write_cells(&mut self, writes: &mut [CellWrite]) {
        self.write_cells_typed(
            writes,
            &|_, write| (write.value.clone(), write.shown.clone()),
            Grow::AsIs,
        );
    }

    /// As [`Sheet::write_cells`], each cell's value and shown text what
    /// `typed` makes of the write in the cell's style (its own, else its
    /// row's or column's default).
    pub(crate) fn write_cells_typed(
        &mut self,
        writes: &mut [CellWrite],
        typed: &Typed,
        grow: Grow,
    ) {
        writes.sort_by_key(|write| (write.row, write.column));
        // The sheet reaches the last row and column written, so each is
        // found along it rather than added one at a time.
        let last_row_written = writes.iter().map(|write| write.row).max();
        let last_column_written = writes.iter().map(|write| write.column).max();
        if grow == Grow::ToLast
            && let (Some(row), Some(column)) = (last_row_written, last_column_written)
        {
            // Past the sheet, each write fails alone below.
            let _ = self.cell_mut(row, column);
        }
        let prefixes = Arc::clone(&self.prefixes);
        let column_styles = self.column_cell_styles();
        // Where the last row written is, and its last cell written.
        let mut rows: Trail = Vec::new();
        let mut cells_hint: Trail = Vec::new();
        let mut last_row = None;
        // The end of the cells written in the row being written.
        let mut row_end: u64 = 0;
        for (at, write) in writes.iter().enumerate() {
            if !write.allowed() {
                continue;
            }
            if last_row != Some(write.row) {
                cells_hint.clear();
                last_row = Some(write.row);
                row_end = writes[at..]
                    .iter()
                    .take_while(|next| next.row == write.row)
                    .last()
                    .map_or(0, |last| u64::from(last.column) + 1);
            }
            let children = &mut self.element.children;
            let target = u64::from(write.row);
            let written = match locate_hinted(children, &ROWS, target, &rows) {
                Ok((found, trail)) => {
                    rows = split_trail(trail, &found);
                    split(children, &ROWS, &found, &prefixes).is_some_and(|row| {
                        let row_style = row
                            .attribute(namespace::TABLE, "default-cell-style-name")
                            .map(str::to_owned);
                        let column = u64::from(write.column);
                        let mut located = locate_hinted(&row.children, &CELLS, column, &cells_hint);
                        if located.is_err() {
                            // The row ends before this cell: it is
                            // padded once, to the last cell written.
                            pad(row, row_end, &prefixes);
                            cells_hint.clear();
                            located = locate_hinted(&row.children, &CELLS, column, &cells_hint);
                        }
                        let cells = &mut row.children;
                        match located {
                            Ok((found, trail)) => {
                                cells_hint = split_trail(trail, &found);
                                match split(cells, &CELLS, &found, &prefixes) {
                                    Some(cell) => {
                                        let style = match &write.style {
                                            Some(style) => style.clone(),
                                            None => cell
                                                .attribute(namespace::TABLE, "style-name")
                                                .map(str::to_owned),
                                        }
                                        .or(row_style)
                                        .or_else(|| style_at(&column_styles, write.column));
                                        let (value, shown) = typed(style.as_deref(), write);
                                        let shown = shown.filter(|shown| writable(shown));
                                        write_value(
                                            cell,
                                            &value,
                                            write.formula.as_deref(),
                                            shown.as_deref(),
                                            &prefixes,
                                        );
                                        if let Some(style) = &write.style {
                                            set_style_of(cell, style.as_deref(), &prefixes);
                                        }
                                        true
                                    }
                                    None => false,
                                }
                            }
                            Err(_) => false,
                        }
                    })
                }
                Err(_) => false,
            };
            if !written {
                // Past the rows or cells written so far: the slow way,
                // which adds them. It can't fail here: the value and
                // style were checked.
                if let Some(style) = &write.style {
                    let _ = self.set_style(write.row, write.column, style.as_deref());
                }
                let style = self.cell_style(write.row, write.column);
                let (value, shown) = typed(style.as_deref(), write);
                let shown = shown.filter(|shown| writable(shown));
                let _ = self.set_cell_shown(
                    write.row,
                    write.column,
                    &value,
                    write.formula.as_deref(),
                    shown.as_deref(),
                );
                rows.clear();
                cells_hint.clear();
            }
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
        self.set_cell_shown(row, column, value, formula, None)
    }

    /// As [`Sheet::set_cell`], the text shown `shown` if given (as its
    /// number format shows the value).
    pub(crate) fn set_cell_shown(
        &mut self,
        row: u32,
        column: u32,
        value: &CellValue,
        formula: Option<&str>,
        shown: Option<&str>,
    ) -> Result<(), SheetError> {
        let (number, _) = value_parts(value);
        if number.is_some_and(|n| !n.is_finite()) {
            return Err(SheetError::NotFinite);
        }
        if !write_allowed(value, formula, shown) {
            return Err(SheetError::BadText);
        }
        let prefixes = Arc::clone(&self.prefixes);
        let cell = self.cell_mut(row, column)?;
        write_value(cell, value, formula, shown, &prefixes);
        Ok(())
    }
}

/// The most characters of a cell's shown text a window keeps: a grid
/// shows no more, and a long text repeated over a window would
/// otherwise be copied into every cell of it.
pub(crate) const MAX_WINDOW_TEXT: usize = 300;

/// `cell` as a window holds it: its shown text cut to
/// [`MAX_WINDOW_TEXT`] characters, and a text value's kind kept without
/// its text (the formula bar reads the cell itself).
fn window_cell(mut cell: Cell) -> Cell {
    if let Some((cut, _)) = cell.text.char_indices().nth(MAX_WINDOW_TEXT) {
        cell.text.truncate(cut);
    }
    if let CellValue::Text(text) = &mut cell.value {
        text.clear();
    }
    cell
}

/// How [`Sheet::window_cut`] cuts cells.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Cut {
    /// As a grid shows them ([`MAX_WINDOW_TEXT`]).
    Shown,
    /// Whole, with at most `most_bytes` of text among them.
    Whole { most_bytes: usize },
}

/// A row of [`Sheet::window`].
#[derive(Debug, Clone, PartialEq)]
pub struct WindowRow {
    /// The row's style and visibility.
    pub band: Band,
    /// Its cells in the window, each with its style; their text cut
    /// short ([`MAX_WINDOW_TEXT`]).
    pub cells: Vec<(Cell, Option<String>)>,
}

/// What [`Sheet::for_each_row_run`] calls: rows, their run, and its
/// cell runs.
pub(crate) type RowRunVisitor<'v> = dyn FnMut(Range<u32>, Band, Vec<(Range<u32>, Cell)>) + 'v;

/// What [`Sheet::for_each_cell_run`] calls: the rows and columns of a
/// run, its cell, and its row's default cell style.
pub(crate) type CellRunVisitor<'v> = dyn FnMut(Range<u32>, Range<u32>, Cell, Option<&str>) + 'v;

/// A cell's value and formula to write, and the text it shows.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CellWrite {
    /// Its row.
    pub(crate) row: u32,
    /// Its column.
    pub(crate) column: u32,
    /// Its value.
    pub(crate) value: CellValue,
    /// Its formula.
    pub(crate) formula: Option<String>,
    /// The text it shows, if its format shows it.
    pub(crate) shown: Option<String>,
    /// Its own style: `Some(None)` takes it away; `None` keeps it.
    pub(crate) style: Option<Option<String>>,
}

impl CellWrite {
    /// Whether a file can hold it.
    pub(crate) fn allowed(&self) -> bool {
        write_allowed(&self.value, self.formula.as_deref(), self.shown.as_deref())
            && self
                .style
                .as_ref()
                .is_none_or(|style| style.as_deref().is_none_or(writable))
    }
}

/// Whether [`Sheet::write_cells_typed`] first makes the sheet reach the
/// last row and column written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Grow {
    /// Many new cells: each found along the sheet, not added alone.
    ToLast,
    /// Cells that are there already (results of formulas): the sheet's
    /// layout is kept.
    AsIs,
}

/// What [`Sheet::write_cells_typed`] calls for each cell: given its
/// style, the value it holds and the text it shows.
pub(crate) type Typed<'t> = dyn Fn(Option<&str>, &CellWrite) -> (CellValue, Option<String>) + 't;

/// The default cell style of `column`, from runs of columns' styles.
fn style_at(column_styles: &[(Range<u32>, Option<String>)], column: u32) -> Option<String> {
    let at = column_styles.partition_point(|(run, _)| run.end <= column);
    column_styles
        .get(at)
        .filter(|(run, _)| run.contains(&column))
        .and_then(|(_, style)| style.clone())
}

/// Sets `cell`'s own style to `style`, or takes it away.
fn set_style_of(cell: &mut Element, style: Option<&str>, prefixes: &SheetPrefixes) {
    match style {
        Some(style) => set_table_attribute(cell, "style-name", style, prefixes),
        None => remove_attribute(&mut cell.attributes, namespace::TABLE, "style-name"),
    }
}

/// A value's number, if it has one, and its text.
fn value_parts(value: &CellValue) -> (Option<f64>, &str) {
    match value {
        CellValue::Number(n) | CellValue::Percentage(n) => (Some(*n), ""),
        CellValue::Currency { amount, currency } => (Some(*amount), currency.as_str()),
        CellValue::Date(text)
        | CellValue::Time(text)
        | CellValue::Text(text)
        | CellValue::Error(text) => (None, text.as_str()),
        CellValue::Empty | CellValue::Boolean(_) => (None, ""),
    }
}

/// Whether a file can hold `value`, `formula` and `shown`: numbers
/// finite, text XML can hold.
fn write_allowed(value: &CellValue, formula: Option<&str>, shown: Option<&str>) -> bool {
    let (number, text) = value_parts(value);
    number.is_none_or(f64::is_finite)
        && writable(text)
        && formula.is_none_or(writable)
        && shown.is_none_or(writable)
}

impl Sheet {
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
        set_style_of(cell, style, &prefixes);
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
        self.change_runs(&area, &[], &mut |_, _, cell| {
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
        // Only what is inside the sheet: a file's span may reach past it.
        let area = Area {
            rows: u64::from(row)
                ..u64::from(row)
                    .saturating_add(u64::from(span.rows))
                    .min(u64::from(MAX_ROWS)),
            columns: u64::from(column)
                ..u64::from(column)
                    .saturating_add(u64::from(span.columns))
                    .min(u64::from(MAX_COLUMNS)),
        };
        self.change_runs(&area, &[], &mut |_, _, cell| {
            if is_covered(cell) {
                rename_cell(cell, "table-cell", &prefixes);
            }
        });
        // In the sheet: it was read there.
        if let Ok(first) = self.cell_mut(row, column) {
            set_span(first, Span::ONE, &prefixes);
        }
    }

    /// Calls `change` with every run of cells inside `area`, its row's
    /// default cell style and the column it starts at. The rows must exist ([`Sheet::cell_mut`]
    /// on the far corner); rows shorter than the area get an empty run up
    /// to it, and runs are cut at its edges and at `cuts` first.
    fn change_runs(
        &mut self,
        area: &Area,
        cuts: &[u64],
        change: &mut dyn FnMut(Option<&str>, u64, &mut Element),
    ) {
        let prefixes = Arc::clone(&self.prefixes);
        let children = &mut self.element.children;
        cut(children, &ROWS, area.rows.start, &prefixes);
        cut(children, &ROWS, area.rows.end, &prefixes);
        let mut start = 0;
        each_in(children, &ROWS, &area.rows, &mut start, &mut |_, row| {
            pad(row, area.columns.end, &prefixes);
            let mut at: Vec<u64> = [area.columns.start, area.columns.end]
                .into_iter()
                .chain(cuts.iter().copied())
                .collect();
            at.sort_unstable();
            at.dedup();
            cut_cells(row, &at, &prefixes);
            let default = row
                .attribute(namespace::TABLE, "default-cell-style-name")
                .map(str::to_owned);
            let mut start = 0;
            each_in(
                &mut row.children,
                &CELLS,
                &area.columns,
                &mut start,
                &mut |column, cell| change(default.as_deref(), column, cell),
            );
        });
    }

    /// The row at `row`: empty past the sheet's end.
    pub fn row(&self, row: u32) -> Band {
        match locate(&self.element.children, &ROWS, u64::from(row)) {
            Ok(found) => {
                element_at(&self.element.children, &found.path).map_or_else(Band::default, band)
            }
            Err(_) => Band::default(),
        }
    }

    /// The column at `column`, as for rows.
    pub fn column(&self, column: u32) -> Band {
        match locate(&self.element.children, &COLUMNS, u64::from(column)) {
            Ok(found) => {
                element_at(&self.element.children, &found.path).map_or_else(Band::default, band)
            }
            Err(_) => Band::default(),
        }
    }

    /// The style the cell at `row` and `column` has: its own, else its
    /// row's default, else its column's.
    pub fn cell_style(&self, row: u32, column: u32) -> Option<String> {
        self.cell(row, column)
            .style
            .or_else(|| self.row(row).cell_style)
            .or_else(|| self.column(column).cell_style)
    }

    /// Gives every cell in `range` the style `change` makes of the style
    /// it has ([`Sheet::cell_style`]), a run of cells at a time: `change`
    /// is called once for each run, so it should remember what it made.
    ///
    /// # Errors
    /// A range of no cells or past the sheet; [`SheetError::TooLarge`]
    /// past [`MAX_RESTYLED_RUNS`], and nothing changed.
    pub(crate) fn restyle_cells(
        &mut self,
        range: CellRange,
        change: &mut dyn FnMut(Option<&str>) -> String,
    ) -> Result<(), SheetError> {
        let area = self.area_in_sheet(range)?;
        // Where the columns' default cell styles change inside the range,
        // the cells are cut, as each part's style differs.
        let mut columns: Vec<(u64, Option<String>)> = Vec::new();
        let mut declared = 0;
        for_each_band(
            &self.element.children,
            &COLUMNS,
            &mut declared,
            &mut |at, repeat, column| {
                let end = at.saturating_add(repeat);
                if end > area.columns.start && at < area.columns.end {
                    columns.push((at.max(area.columns.start), band(column).cell_style));
                }
            },
        );
        // Columns past the declared ones have no default.
        if declared < area.columns.end {
            columns.push((declared.max(area.columns.start), None));
        }
        let cuts: Vec<u64> = columns.iter().map(|(at, _)| *at).collect();
        let mut edges = cuts.clone();
        edges.push(area.columns.end);
        if !within_restyle_limits(&self.element.children, &area, &edges) {
            return Err(SheetError::TooLarge);
        }
        // Inside the sheet, checked above: no overflow.
        self.cell_mut(
            range.row + range.span.rows - 1,
            range.column + range.span.columns - 1,
        )?;
        let prefixes = Arc::clone(&self.prefixes);
        self.change_runs(&area, &cuts, &mut |row_default, column, cell| {
            let column_default = match columns.binary_search_by(|(at, _)| at.cmp(&column)) {
                Ok(index) => columns.get(index),
                Err(index) => index.checked_sub(1).and_then(|index| columns.get(index)),
            }
            .and_then(|(_, style)| style.as_deref());
            let style = cell
                .attribute(namespace::TABLE, "style-name")
                .or(row_default)
                .or(column_default)
                .map(str::to_owned);
            let style = change(style.as_deref());
            set_table_attribute(cell, "style-name", &style, &prefixes);
        });
        Ok(())
    }

    /// Gives the rows or columns `places` the style `change` makes of the
    /// style each run has, as for cells.
    ///
    /// # Errors
    /// No places, or past the sheet.
    pub(crate) fn restyle_bands(
        &mut self,
        bands: Bands,
        places: std::ops::Range<u32>,
        change: &mut dyn FnMut(Option<&str>) -> String,
    ) -> Result<(), SheetError> {
        self.each_band(bands, places, &mut |band, prefixes| {
            let style = band
                .attribute(namespace::TABLE, "style-name")
                .map(str::to_owned);
            let style = change(style.as_deref());
            set_table_attribute(band, "style-name", &style, prefixes);
        })
    }

    /// Gives the rows or columns `places` `style` as the style of their
    /// cells without one of their own; none for `None`.
    ///
    /// # Errors
    /// No places, or past the sheet.
    pub(crate) fn set_band_cell_style(
        &mut self,
        bands: Bands,
        places: std::ops::Range<u32>,
        style: Option<&str>,
    ) -> Result<(), SheetError> {
        self.each_band(bands, places, &mut |band, prefixes| match style {
            Some(style) => set_table_attribute(band, "default-cell-style-name", style, prefixes),
            None => band.attributes.retain(|attribute| {
                attribute.namespace.as_deref() != Some(namespace::TABLE)
                    || element::local_part(&attribute.name) != "default-cell-style-name"
            }),
        })
    }

    /// Calls `visit` with each run of the rows or columns `places`, cut
    /// to them, made first if the sheet ends before.
    fn each_band(
        &mut self,
        bands: Bands,
        places: std::ops::Range<u32>,
        visit: &mut dyn FnMut(&mut Element, &SheetPrefixes),
    ) -> Result<(), SheetError> {
        let (axis, most) = match bands {
            Bands::Rows => (&ROWS, MAX_ROWS),
            Bands::Columns => (&COLUMNS, MAX_COLUMNS),
        };
        if places.is_empty() || places.end > most {
            return Err(SheetError::BadRange);
        }
        // They exist up to the last.
        match bands {
            Bands::Rows => self.cell_mut(places.end - 1, 0)?,
            Bands::Columns => self.cell_mut(0, places.end - 1)?,
        };
        let prefixes = Arc::clone(&self.prefixes);
        let places = u64::from(places.start)..u64::from(places.end);
        let children = &mut self.element.children;
        cut(children, axis, places.start, &prefixes);
        cut(children, axis, places.end, &prefixes);
        let mut start = 0;
        each_in(children, axis, &places, &mut start, &mut |_, band| {
            visit(band, &prefixes);
        });
        Ok(())
    }

    /// `range` in 64-bit places, if it is cells inside the sheet.
    fn area_in_sheet(&self, range: CellRange) -> Result<Area, SheetError> {
        let area = Area::of(&range);
        let inside =
            area.rows.end <= u64::from(MAX_ROWS) && area.columns.end <= u64::from(MAX_COLUMNS);
        if range.span.rows == 0 || range.span.columns == 0 || !inside {
            return Err(SheetError::BadRange);
        }
        Ok(area)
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

/// Adds an empty run of cells to `row` if it ends before `end`, after
/// its last cell.
fn pad(row: &mut Element, end: u64, prefixes: &SheetPrefixes) {
    let have = row_cells(row).fold(0u64, |sum, cell| sum.saturating_add(CELLS.repeat(cell)));
    if have >= end {
        return;
    }
    let mut filler = table_element(prefixes, "table-cell");
    set_count(&mut filler, CELLS.repeat, end - have, prefixes);
    let at = row
        .children
        .iter()
        .rposition(|node| matches!(node, Node::Element(cell) if CELLS.is_item(cell)))
        .map_or(row.children.len(), |at| at + 1);
    row.children.insert(at, Node::Element(filler));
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

/// Whether restyling `area` of the table `children`, cutting each row's
/// cells at `cuts` (the area's end among them), stays within
/// [`MAX_RESTYLED_RUNS`] and [`MAX_RESTYLED_BYTES`]. One pass over the
/// rows in the area, before anything changes.
fn within_restyle_limits(children: &[Node], area: &Area, cuts: &[u64]) -> bool {
    let cut_count = u64::try_from(cuts.len()).unwrap_or(u64::MAX);
    let mut runs: u64 = 0;
    let mut bytes: u64 = 0;
    let mut start = 0;
    for_each_band(children, &ROWS, &mut start, &mut |at, repeat, row| {
        let end = at.saturating_add(repeat);
        if end <= area.rows.start || at >= area.rows.end {
            return;
        }
        // A row run across an edge of the area is cut, copied whole.
        if at < area.rows.start || end > area.rows.end {
            bytes = bytes.saturating_add(copy_size(row));
        }
        // Each cut, the padding and the area's start make a run.
        runs = runs.saturating_add(cut_count.saturating_add(2));
        let mut column: u64 = 0;
        for cell in row_cells(row) {
            let after = column.saturating_add(CELLS.repeat(cell));
            if after > area.columns.start && column < area.columns.end {
                runs = runs.saturating_add(1);
                let inside = cuts
                    .iter()
                    .chain([&area.columns.start])
                    .filter(|at| **at > column && **at < after)
                    .count();
                if inside > 0 {
                    let copies = u64::try_from(inside).unwrap_or(u64::MAX);
                    bytes = bytes.saturating_add(copies.saturating_mul(copy_size(cell)));
                }
            }
            column = after;
        }
    });
    // Rows the sheet doesn't have yet are added: a run of them, cut.
    if start < area.rows.end {
        runs = runs.saturating_add(cut_count.saturating_add(3));
    }
    runs <= MAX_RESTYLED_RUNS && bytes <= MAX_RESTYLED_BYTES
}

/// About how many bytes copying `element` takes: its names, values and
/// text, and a little for each element and attribute.
fn copy_size(element: &Element) -> u64 {
    let length = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    let mut size: u64 = 0;
    let mut stack = vec![element];
    while let Some(element) = stack.pop() {
        size = size.saturating_add(64 + length(element.name.len()));
        for attribute in &element.attributes {
            size = size.saturating_add(length(attribute.name.len() + attribute.value.len() + 32));
        }
        for node in &element.children {
            match node {
                Node::Element(child) => stack.push(child),
                Node::Text(text) | Node::Comment(text) | Node::ProcessingInstruction(text) => {
                    size = size.saturating_add(length(text.len()));
                }
            }
        }
    }
    size
}

/// The row or column `element` as a [`Band`].
fn band(element: &Element) -> Band {
    let table = |local| {
        element
            .attribute(namespace::TABLE, local)
            .map(str::to_owned)
    };
    Band {
        style: table("style-name"),
        cell_style: table("default-cell-style-name"),
        hidden: table("visibility").is_some_and(|visibility| visibility != "visible"),
    }
}

/// Calls `visit` with each run of `axis` among `children`, through
/// groups: where it starts (from `start`), how many it stands for, and
/// the run.
fn for_each_band(
    children: &[Node],
    axis: &Axis,
    start: &mut u64,
    visit: &mut dyn FnMut(u64, u64, &Element),
) {
    for node in children {
        let Node::Element(element) = node else {
            continue;
        };
        if axis.is_item(element) {
            let repeat = axis.repeat(element);
            visit(*start, repeat, element);
            *start = start.saturating_add(repeat);
        } else if axis.is_group(element) {
            for_each_band(&element.children, axis, start, visit);
        }
    }
}

/// Calls `visit` with each row run among `children` (through groups),
/// where it starts (from `start`) and how many rows it stands for, until
/// the run starting at or past `end`.
fn walk_rows(
    children: &[Node],
    start: &mut u64,
    end: u64,
    visit: &mut dyn FnMut(&Element, u64, u64),
) {
    for node in children {
        if *start >= end {
            return;
        }
        let Node::Element(element) = node else {
            continue;
        };
        if ROWS.is_item(element) {
            let repeat = ROWS.repeat(element);
            visit(element, *start, repeat);
            *start = start.saturating_add(repeat);
        } else if ROWS.is_group(element) {
            walk_rows(&element.children, start, end, visit);
        }
    }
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
    formatted: Option<&str>,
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
    let shown = formatted.map_or(shown, str::to_owned);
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
