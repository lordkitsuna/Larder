//! Spreadsheets shown as tables (14.4, D-089): OpenDocument spreadsheets
//! (`.ods`, `.ots`) and Excel workbooks (`.xlsx`) read for their page,
//! each sheet a table with its row numbers and column letters.
//!
//! Only a preview: a cell shows the text the program that saved it
//! showed (OpenDocument keeps it), or its value in its number format
//! (Excel workbooks keep values only). Merged cells are kept; formatting,
//! charts and pictures aren't, nor hidden sheets, rows and columns. The
//! file comes from a user: it is read within the [`Limits`], repeated
//! rows and columns are counted, not made, nothing is copied past what
//! is shown, and what is shown stops at [`MAX_SHEET_ROWS`] rows and
//! [`MAX_SHEET_COLUMNS`] columns a sheet, [`MAX_SHEETS`] sheets,
//! [`MAX_SHEET_CELLS`] cells and [`MAX_HTML`] of HTML in all, with a
//! note saying so.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;

use crate::Element;
use crate::Limits;
use crate::MAX_HTML;
use crate::Node;
use crate::OdfError;
use crate::html::escape;
use crate::namespace;
use crate::ooxml::R;
use crate::ooxml::attribute_in;
use crate::ooxml::is_in;
use crate::ooxml::plain;
use crate::package::Package;
use crate::xml_document::XmlDocument;

/// The most rows of a sheet shown.
pub const MAX_SHEET_ROWS: usize = 1_000;

/// The most columns of a sheet shown.
pub const MAX_SHEET_COLUMNS: usize = 100;

/// The most cells with something in them kept, all sheets together.
pub const MAX_SHEET_CELLS: usize = 200_000;

/// The most sheets shown.
pub const MAX_SHEETS: usize = 256;

/// The most characters of one cell shown.
const MAX_CELL_TEXT: usize = 2_000;

/// The most bytes of one cell's text read before it is cut.
const MAX_CELL_BYTES: usize = MAX_CELL_TEXT * 4;

/// The longest number format read, as Excel allows; a longer one shows
/// its numbers as General.
const MAX_FORMAT_CODE: usize = 255;

/// The most decimals a number format shows, as Excel allows.
const MAX_DECIMALS: usize = 30;

/// The most rows (and columns) one row (cell) of an OpenDocument
/// spreadsheet repeats: past a sheet's size it means nothing more.
const MAX_REPEAT: usize = 1 << 20;

/// How deep row groups and text spans are followed.
const MAX_NESTING: usize = 16;

/// SpreadsheetML, as Excel writes it and as ISO 29500 Strict names it.
const S: [&str; 2] = [
    "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
    "http://purl.oclc.org/ooxml/spreadsheetml/main",
];

/// The kind of spreadsheet file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SheetFormat {
    /// `.ods`, `.ots`.
    OpenDocument,
    /// `.xlsx`.
    Excel,
}

impl SheetFormat {
    /// The kind of spreadsheet a file called `name` is, if it is one.
    #[must_use]
    pub fn of_name(name: &str) -> Option<Self> {
        let (_, extension) = name.rsplit_once('.')?;
        match extension.to_ascii_lowercase().as_str() {
            "ods" | "ots" => Some(Self::OpenDocument),
            "xlsx" => Some(Self::Excel),
            _ => None,
        }
    }
}

/// The spreadsheet `bytes`, of `format`, as HTML: links to its sheets,
/// then each sheet as a table. Every value in it is escaped.
///
/// # Errors
/// A file that isn't a spreadsheet of `format`, a protected one, and one
/// past `limits`.
pub fn spreadsheet_html(
    bytes: &[u8],
    format: SheetFormat,
    limits: &Limits,
) -> Result<String, OdfError> {
    let book = match format {
        SheetFormat::OpenDocument => read_ods(bytes, limits)?,
        SheetFormat::Excel => read_xlsx(bytes, limits)?,
    };
    Ok(render(&book))
}

/// The sheets read.
#[derive(Debug)]
struct Book {
    sheets: Vec<Sheet>,
    /// Cells may still be kept ([`MAX_SHEET_CELLS`]).
    cells_left: usize,
    /// Text that may still be kept ([`Limits::max_text`]).
    text_left: usize,
    /// Cells were left out for either.
    cut: bool,
    /// Sheets were left out for [`MAX_SHEETS`].
    more_sheets: bool,
}

/// A sheet read.
#[derive(Debug, Default)]
struct Sheet {
    name: String,
    /// The cells with something in them, by row, then column (from 0).
    cells: BTreeMap<usize, BTreeMap<usize, Cell>>,
    /// The rows down to the last with something in it.
    rows: usize,
    /// The columns across to the last with something in it.
    columns: usize,
    /// The shown columns that are hidden.
    hidden_columns: HashSet<usize>,
}

/// A cell shown.
#[derive(Debug, Clone, Default)]
struct Cell {
    text: String,
    /// A number, date or time: aligned right.
    number: bool,
    /// The columns it covers, 1 for itself.
    across: usize,
    /// The rows it covers, 1 for itself.
    down: usize,
}

impl Book {
    /// No sheets yet, within `limits`.
    fn new(limits: &Limits) -> Self {
        Self {
            sheets: Vec::new(),
            cells_left: MAX_SHEET_CELLS,
            text_left: limits.max_text,
            cut: false,
            more_sheets: false,
        }
    }

    /// Starts a sheet called `name`; `false` past [`MAX_SHEETS`], noted.
    fn start_sheet(&mut self, name: &str) -> bool {
        if self.sheets.len() == MAX_SHEETS {
            self.more_sheets = true;
            return false;
        }
        self.sheets.push(Sheet {
            name: name.to_owned(),
            ..Sheet::default()
        });
        true
    }

    /// Whether a cell at `row`, `column` of the last sheet would be shown.
    fn shows(&self, row: usize, column: usize) -> bool {
        row < MAX_SHEET_ROWS
            && column < MAX_SHEET_COLUMNS
            && self
                .sheets
                .last()
                .is_some_and(|sheet| !sheet.hidden_columns.contains(&column))
    }

    /// Whether a new cell of `bytes` of text may be kept; if not, notes
    /// the cut.
    fn room(&mut self, bytes: usize) -> bool {
        let room = self.cells_left > 0 && self.text_left >= bytes;
        if !room {
            self.cut = true;
        }
        room
    }

    /// Keeps `cell` at `row`, `column` of the last sheet, if it is shown
    /// and the cells allow.
    fn put(&mut self, row: usize, column: usize, cell: Cell) {
        if !self.shows(row, column) {
            return;
        }
        let kept = self
            .sheets
            .last()
            .and_then(|sheet| sheet.cells.get(&row)?.get(&column))
            .map(|old| old.text.len());
        match kept {
            Some(old) => {
                let more = cell.text.len().saturating_sub(old);
                if self.text_left < more {
                    self.cut = true;
                    return;
                }
                self.text_left -= more;
            }
            None => {
                if !self.room(cell.text.len()) {
                    return;
                }
                self.cells_left -= 1;
                self.text_left -= cell.text.len();
            }
        }
        if let Some(sheet) = self.sheets.last_mut() {
            sheet.cells.entry(row).or_default().insert(column, cell);
        }
    }

    /// Notes that the last sheet has something down to `rows` and across
    /// to `columns`.
    fn reaches(&mut self, rows: usize, columns: usize) {
        if let Some(sheet) = self.sheets.last_mut() {
            sheet.rows = sheet.rows.max(rows);
            sheet.columns = sheet.columns.max(columns);
        }
    }

    /// Hides `column` of the last sheet, if it is one shown.
    fn hide_column(&mut self, column: usize) {
        if column < MAX_SHEET_COLUMNS
            && let Some(sheet) = self.sheets.last_mut()
        {
            sheet.hidden_columns.insert(column);
        }
    }
}

/// `text` cut to [`MAX_CELL_TEXT`] characters, an ellipsis saying so.
fn shortened(mut text: String) -> String {
    if let Some((end, _)) = text.char_indices().nth(MAX_CELL_TEXT) {
        text.truncate(end);
        text.push('…');
    }
    text
}

/// A count written in the attribute `local` of `element` (namespace
/// `ns`), at least 1 and at most `most`.
fn count(element: &Element, ns: &str, local: &str, most: usize) -> usize {
    element
        .attribute(ns, local)
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, most)
}

// --- OpenDocument ---

/// The sheets of an OpenDocument spreadsheet, hidden ones left out.
fn read_ods(bytes: &[u8], limits: &Limits) -> Result<Book, OdfError> {
    let package = Package::read(bytes, limits)?;
    let content = package
        .xml("content.xml", limits)?
        .ok_or(OdfError::MissingPart("content.xml"))?;
    let spreadsheet = content
        .root
        .child(namespace::OFFICE, "body")
        .and_then(|body| body.child(namespace::OFFICE, "spreadsheet"))
        .ok_or(OdfError::MissingPart("spreadsheet"))?;
    let hidden = hidden_table_styles(&content.root);
    let mut book = Book::new(limits);
    for table in spreadsheet
        .elements()
        .filter(|each| each.is(namespace::TABLE, "table"))
    {
        let hidden_table = table
            .attribute(namespace::TABLE, "style-name")
            .is_some_and(|style| hidden.contains(style));
        if hidden_table {
            continue;
        }
        let name = table
            .attribute(namespace::TABLE, "name")
            .unwrap_or_default();
        if !book.start_sheet(name) {
            break;
        }
        let mut column = 0;
        ods_columns(table, &mut book, &mut column, 0);
        let mut row = 0;
        ods_rows(table, &mut book, &mut row, 0);
    }
    Ok(book)
}

/// The automatic table styles of `content.xml` that hide their table.
fn hidden_table_styles(root: &Element) -> HashSet<String> {
    root.child(namespace::OFFICE, "automatic-styles")
        .into_iter()
        .flat_map(Element::elements)
        .filter(|style| {
            style.is(namespace::STYLE, "style")
                && style.attribute(namespace::STYLE, "family") == Some("table")
                && style
                    .child(namespace::STYLE, "table-properties")
                    .and_then(|properties| properties.attribute(namespace::TABLE, "display"))
                    == Some("false")
        })
        .filter_map(|style| style.attribute(namespace::STYLE, "name"))
        .map(str::to_owned)
        .collect()
}

/// Whether the row or column `element` is hidden (collapsed or filtered).
fn ods_hidden(element: &Element) -> bool {
    element
        .attribute(namespace::TABLE, "visibility")
        .is_some_and(|visibility| visibility != "visible")
}

/// The columns inside `parent` (a table, a group of columns), from
/// `column` on: the hidden ones are noted.
fn ods_columns(parent: &Element, book: &mut Book, column: &mut usize, depth: usize) {
    if depth > MAX_NESTING {
        return;
    }
    for child in parent.elements() {
        if child.is(namespace::TABLE, "table-column") {
            let repeat = count(
                child,
                namespace::TABLE,
                "number-columns-repeated",
                MAX_REPEAT,
            );
            if ods_hidden(child) {
                let shown = (*column).min(MAX_SHEET_COLUMNS)
                    ..column.saturating_add(repeat).min(MAX_SHEET_COLUMNS);
                for each in shown {
                    book.hide_column(each);
                }
            }
            *column = column.saturating_add(repeat);
        } else if [
            "table-header-columns",
            "table-columns",
            "table-column-group",
        ]
        .iter()
        .any(|local| child.is(namespace::TABLE, local))
        {
            ods_columns(child, book, column, depth + 1);
        }
    }
}

/// The rows inside `parent` (a table, a group of rows), from `row` on.
fn ods_rows(parent: &Element, book: &mut Book, row: &mut usize, depth: usize) {
    if depth > MAX_NESTING {
        return;
    }
    for child in parent.elements() {
        if child.is(namespace::TABLE, "table-row") {
            let repeat = count(child, namespace::TABLE, "number-rows-repeated", MAX_REPEAT);
            if !ods_hidden(child) {
                ods_row(child, book, *row, repeat);
            }
            *row = row.saturating_add(repeat);
        } else if ["table-header-rows", "table-rows", "table-row-group"]
            .iter()
            .any(|local| child.is(namespace::TABLE, local))
        {
            ods_rows(child, book, row, depth + 1);
        }
    }
}

/// Whether the OpenDocument cell `cell` holds anything.
fn ods_has_content(cell: &Element) -> bool {
    cell.attribute(namespace::OFFICE, "value-type").is_some()
        || cell
            .elements()
            .any(|each| each.is(namespace::TEXT, "p") || each.is(namespace::TEXT, "h"))
}

/// The cells of the row `element`, at `row`, repeated `repeat` times.
fn ods_row(element: &Element, book: &mut Book, row: usize, repeat: usize) {
    let mut column: usize = 0;
    for cell in element.elements() {
        let covered = cell.is(namespace::TABLE, "covered-table-cell");
        if !covered && !cell.is(namespace::TABLE, "table-cell") {
            continue;
        }
        let across = count(
            cell,
            namespace::TABLE,
            "number-columns-repeated",
            MAX_REPEAT,
        );
        let spans = Cell {
            across: count(cell, namespace::TABLE, "number-columns-spanned", MAX_REPEAT),
            down: count(cell, namespace::TABLE, "number-rows-spanned", MAX_REPEAT),
            ..Cell::default()
        };
        if !covered && (ods_has_content(cell) || spans.across > 1 || spans.down > 1) {
            // Off the shown area, only how far the sheet goes counts.
            let shown = book.shows(row, column);
            let cell = if shown {
                Cell {
                    text: shortened(ods_cell_text(cell)),
                    number: matches!(
                        cell.attribute(namespace::OFFICE, "value-type"),
                        Some("float" | "percentage" | "currency" | "date" | "time")
                    ),
                    ..spans
                }
            } else {
                spans
            };
            if !cell.text.is_empty() || cell.across > 1 || cell.down > 1 {
                book.reaches(
                    row.saturating_add(repeat - 1).saturating_add(cell.down),
                    column
                        .saturating_add(across - 1)
                        .saturating_add(cell.across),
                );
            }
            if shown && (!cell.text.is_empty() || cell.across > 1 || cell.down > 1) {
                put_repeated(book, row, repeat, column, across, &cell);
            }
        }
        column = column.saturating_add(across);
    }
}

/// Puts `cell` at each of `repeat` rows from `row` and `across` columns
/// from `column` that is shown, while the budget allows.
fn put_repeated(
    book: &mut Book,
    row: usize,
    repeat: usize,
    column: usize,
    across: usize,
    cell: &Cell,
) {
    let rows = row..row.saturating_add(repeat).min(MAX_SHEET_ROWS);
    for each_row in rows {
        let columns = column..column.saturating_add(across).min(MAX_SHEET_COLUMNS);
        for each_column in columns {
            // Checked before the copy: nothing is copied that can't stay.
            if !book.room(cell.text.len()) {
                return;
            }
            book.put(each_row, each_column, cell.clone());
        }
    }
}

/// What the cell `cell` shows: its paragraphs, else its value.
fn ods_cell_text(cell: &Element) -> String {
    let mut text = String::new();
    for paragraph in cell
        .elements()
        .filter(|each| each.is(namespace::TEXT, "p") || each.is(namespace::TEXT, "h"))
    {
        if !text.is_empty() {
            text.push('\n');
        }
        ods_text(paragraph, &mut text, 0);
        if text.len() >= MAX_CELL_BYTES {
            break;
        }
    }
    if !text.is_empty() {
        return text;
    }
    let value = |local: &str| cell.attribute(namespace::OFFICE, local);
    match cell.attribute(namespace::OFFICE, "value-type") {
        Some("date") => value("date-value"),
        Some("time") => value("time-value"),
        Some("boolean") => value("boolean-value"),
        Some("string") => value("string-value"),
        _ => value("value"),
    }
    .unwrap_or_default()
    .to_owned()
}

/// The text of `element`, inside a cell's paragraph, added to `out`, up
/// to [`MAX_CELL_BYTES`].
fn ods_text(element: &Element, out: &mut String, depth: usize) {
    if depth > MAX_NESTING {
        return;
    }
    for child in &element.children {
        let room = MAX_CELL_BYTES.saturating_sub(out.len());
        if room == 0 {
            return;
        }
        match child {
            Node::Text(text) => push_some(out, text, room),
            Node::Element(inner) if inner.is(namespace::TEXT, "s") => {
                let spaces = count(inner, namespace::TEXT, "c", room);
                out.extend(std::iter::repeat_n(' ', spaces));
            }
            Node::Element(inner) if inner.is(namespace::TEXT, "tab") => out.push('\t'),
            Node::Element(inner) if inner.is(namespace::TEXT, "line-break") => out.push('\n'),
            // Notes and comments aren't the cell's text.
            Node::Element(inner)
                if inner.is(namespace::TEXT, "note")
                    || inner.is(namespace::OFFICE, "annotation") => {}
            Node::Element(inner) => ods_text(inner, out, depth + 1),
            _ => {}
        }
    }
}

/// Adds to `out` the start of `text`, up to `room` bytes.
fn push_some(out: &mut String, text: &str, room: usize) {
    let mut end = text.len().min(room);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    out.push_str(&text[..end]);
}

// --- Excel ---

/// The sheets of an Excel workbook, hidden ones left out. Each sheet's
/// part is read once, however many sheets name it.
fn read_xlsx(bytes: &[u8], limits: &Limits) -> Result<Book, OdfError> {
    let package = Package::read_zip(bytes, limits)?;
    let main = crate::ooxml::main_part(&package, "xl/workbook.xml", limits)?;
    let workbook = XmlDocument::from_bytes(
        package
            .get(&main.path)
            .ok_or(OdfError::MissingPart("workbook"))?,
        &main.path,
        limits,
    )?;
    if !is_in(&workbook.root, &S, "workbook") {
        return Err(OdfError::MissingPart("workbook"));
    }
    let shared = match package.get(&main.part_of("/sharedStrings", "sharedStrings.xml")) {
        Some(bytes) => {
            shared_strings(&XmlDocument::from_bytes(bytes, "shared strings", limits)?.root)
        }
        None => Vec::new(),
    };
    let formats = match package.get(&main.part_of("/styles", "styles.xml")) {
        Some(bytes) => cell_formats(&XmlDocument::from_bytes(bytes, "styles", limits)?.root),
        None => Vec::new(),
    };
    let date1904 = s_child(&workbook.root, "workbookPr")
        .and_then(|properties| plain(properties, "date1904"))
        .is_some_and(|value| matches!(value, "1" | "true"));
    let numbers = Numbers {
        shared,
        formats,
        date1904,
    };
    let mut book = Book::new(limits);
    let mut read = HashSet::new();
    let sheets = s_child(&workbook.root, "sheets")
        .into_iter()
        .flat_map(Element::elements)
        .filter(|each| is_in(each, &S, "sheet"))
        .filter(|sheet| !matches!(plain(sheet, "state"), Some("hidden" | "veryHidden")));
    for sheet in sheets {
        let Some(path) = attribute_in(sheet, &R, "id")
            .and_then(|id| main.relationships.get(id))
            .filter(|relationship| {
                !relationship.external && relationship.kind.ends_with("/worksheet")
            })
            .map(|relationship| relationship.target.clone())
        else {
            continue;
        };
        if !read.insert(path.clone()) {
            continue;
        }
        let Some(bytes) = package.get(&path) else {
            continue;
        };
        if !book.start_sheet(plain(sheet, "name").unwrap_or_default()) {
            break;
        }
        let part = XmlDocument::from_bytes(bytes, &path, limits)?;
        xlsx_sheet(&part.root, &numbers, &mut book);
    }
    Ok(book)
}

/// The first SpreadsheetML child `local` of `element`.
fn s_child<'a>(element: &'a Element, local: &str) -> Option<&'a Element> {
    element.elements().find(|child| is_in(child, &S, local))
}

/// What turns a workbook's values into text.
struct Numbers {
    /// The shared strings, by index.
    shared: Vec<String>,
    /// The number format of each cell format, by index, read once.
    formats: Vec<NumberFormat>,
    /// Dates count from 1904, not 1900.
    date1904: bool,
}

/// The text of each shared string (`sharedStrings.xml`).
fn shared_strings(root: &Element) -> Vec<String> {
    root.elements()
        .filter(|each| is_in(each, &S, "si"))
        .map(|item| {
            let mut text = String::new();
            rich_text(item, &mut text, 0);
            shortened(text)
        })
        .collect()
}

/// The text of the `t` elements in `element` (a string, rich text runs),
/// phonetic guides left out, added to `out` up to [`MAX_CELL_BYTES`].
fn rich_text(element: &Element, out: &mut String, depth: usize) {
    if depth > MAX_NESTING {
        return;
    }
    for child in element.elements() {
        let room = MAX_CELL_BYTES.saturating_sub(out.len());
        if room == 0 {
            return;
        }
        if is_in(child, &S, "t") {
            for node in &child.children {
                if let Node::Text(text) = node {
                    push_some(out, text, MAX_CELL_BYTES.saturating_sub(out.len()));
                }
            }
        } else if !is_in(child, &S, "rPh") {
            rich_text(child, out, depth + 1);
        }
    }
}

/// The number format of each cell format (`cellXfs`), by index.
fn cell_formats(root: &Element) -> Vec<NumberFormat> {
    let custom: HashMap<&str, &str> = s_child(root, "numFmts")
        .into_iter()
        .flat_map(Element::elements)
        .filter(|each| is_in(each, &S, "numFmt"))
        .filter_map(|format| Some((plain(format, "numFmtId")?, plain(format, "formatCode")?)))
        .collect();
    let mut read: HashMap<&str, NumberFormat> = HashMap::new();
    s_child(root, "cellXfs")
        .into_iter()
        .flat_map(Element::elements)
        .filter(|each| is_in(each, &S, "xf"))
        .map(|format| {
            let id = plain(format, "numFmtId").unwrap_or("0");
            read.entry(id)
                .or_insert_with(|| {
                    let code = custom
                        .get(id)
                        .copied()
                        .or_else(|| id.parse().ok().and_then(built_in_format))
                        .unwrap_or_default();
                    NumberFormat::read(code)
                })
                .clone()
        })
        .collect()
}

/// The number formats Excel has without writing them.
fn built_in_format(id: u32) -> Option<&'static str> {
    Some(match id {
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        9 => "0%",
        10 => "0.00%",
        11 | 48 => "0.00E+00",
        14 | 30 => "yyyy-mm-dd",
        15..=17 | 27..=29 | 31 | 34..=36 | 50..=58 => "yyyy-mm-dd",
        18 | 20 | 32 => "hh:mm",
        19 | 21 | 33 => "hh:mm:ss",
        22 => "yyyy-mm-dd hh:mm",
        37 | 38 => "#,##0;(#,##0)",
        39 | 40 => "#,##0.00;(#,##0.00)",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mm:ss.0",
        _ => return None,
    })
}

/// The cells of the worksheet `root`, put in the last sheet of `book`.
fn xlsx_sheet(root: &Element, numbers: &Numbers, book: &mut Book) {
    let hidden_columns = s_child(root, "cols")
        .into_iter()
        .flat_map(Element::elements)
        .filter(|each| is_in(each, &S, "col"))
        .filter(|column| {
            plain(column, "hidden").is_some_and(|value| matches!(value, "1" | "true"))
        });
    for range in hidden_columns {
        let side = |name: &str| {
            plain(range, name)
                .and_then(|number| number.parse::<usize>().ok())
                .and_then(|number| number.checked_sub(1))
        };
        if let (Some(first), Some(last)) = (side("min"), side("max")) {
            for column in first..=last.min(MAX_SHEET_COLUMNS) {
                book.hide_column(column);
            }
        }
    }
    let Some(data) = s_child(root, "sheetData") else {
        return;
    };
    let mut row: usize = 0;
    for line in data.elements().filter(|each| is_in(each, &S, "row")) {
        row = plain(line, "r")
            .and_then(|number| number.parse::<usize>().ok())
            .and_then(|number| number.checked_sub(1))
            .unwrap_or(row);
        let hidden = plain(line, "hidden").is_some_and(|value| matches!(value, "1" | "true"));
        let mut column: usize = 0;
        for cell in line.elements().filter(|each| is_in(each, &S, "c")) {
            if let Some(place) = plain(cell, "r").and_then(cell_place) {
                row = place.row;
                column = place.column;
            }
            let has_value = s_child(cell, "v").is_some() || s_child(cell, "is").is_some();
            if has_value && !hidden {
                if book.shows(row, column) {
                    let shown = xlsx_cell(cell, numbers);
                    if !shown.text.is_empty() {
                        book.reaches(row.saturating_add(1), column.saturating_add(1));
                        book.put(row, column, shown);
                    }
                } else {
                    // Off the shown area: only how far the sheet goes.
                    book.reaches(row.saturating_add(1), column.saturating_add(1));
                }
            }
            column = column.saturating_add(1);
        }
        row = row.saturating_add(1);
    }
    let merges = s_child(root, "mergeCells")
        .into_iter()
        .flat_map(Element::elements)
        .filter(|each| is_in(each, &S, "mergeCell"));
    for merge in merges {
        let Some((first, last)) = plain(merge, "ref").and_then(|range| range.split_once(':'))
        else {
            continue;
        };
        let (Some(first), Some(last)) = (cell_place(first), cell_place(last)) else {
            continue;
        };
        if last.row < first.row || last.column < first.column {
            continue;
        }
        book.reaches(last.row.saturating_add(1), last.column.saturating_add(1));
        if !book.shows(first.row, first.column) {
            continue;
        }
        let mut cell = book
            .sheets
            .last()
            .and_then(|sheet| sheet.cells.get(&first.row)?.get(&first.column))
            .cloned()
            .unwrap_or_default();
        cell.across = last.column - first.column + 1;
        cell.down = last.row - first.row + 1;
        book.put(first.row, first.column, cell);
    }
}

/// A cell's place in a sheet, from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Place {
    row: usize,
    column: usize,
}

/// The place of the cell `reference` (`B3`, `$B$3`).
fn cell_place(reference: &str) -> Option<Place> {
    let reference = reference.trim().replace('$', "");
    let split = reference.find(|c: char| c.is_ascii_digit())?;
    let (letters, digits) = reference.split_at(split);
    if letters.is_empty() || letters.len() > 3 {
        return None;
    }
    let mut column: usize = 0;
    for letter in letters.chars() {
        let value = letter.to_ascii_uppercase().to_digit(36)?.checked_sub(9)?;
        column = column * 26 + usize::try_from(value).ok()?;
    }
    let row = digits.parse::<usize>().ok()?.checked_sub(1)?;
    Some(Place {
        row,
        column: column.checked_sub(1)?,
    })
}

/// What the cell `c` shows.
fn xlsx_cell(cell: &Element, numbers: &Numbers) -> Cell {
    let value = s_child(cell, "v")
        .map(|value| {
            let mut text = String::new();
            for node in &value.children {
                if let Node::Text(piece) = node {
                    let room = MAX_CELL_BYTES.saturating_sub(text.len());
                    push_some(&mut text, piece, room);
                }
            }
            text
        })
        .unwrap_or_default();
    let (text, number) = match plain(cell, "t") {
        Some("s") => (
            value
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|index| numbers.shared.get(index))
                .cloned()
                .unwrap_or_default(),
            false,
        ),
        Some("inlineStr") => {
            let mut text = String::new();
            if let Some(inline) = s_child(cell, "is") {
                rich_text(inline, &mut text, 0);
            }
            (shortened(text), false)
        }
        Some("b") => (
            if value.trim() == "1" { "TRUE" } else { "FALSE" }.to_owned(),
            false,
        ),
        Some("e" | "str" | "d") => (shortened(value), false),
        _ => match value.trim().parse::<f64>() {
            Ok(number) if number.is_finite() => {
                let format = plain(cell, "s")
                    .and_then(|index| index.parse::<usize>().ok())
                    .and_then(|index| numbers.formats.get(index));
                let shown = match format {
                    Some(format) => format.show(number, numbers.date1904),
                    None => general(number),
                };
                (shown, true)
            }
            _ => (shortened(value), false),
        },
    };
    Cell {
        text,
        number,
        across: 1,
        down: 1,
    }
}

// --- Number formats ---

/// A number format, read once: its sections for positive numbers,
/// negative ones and zero (`;` apart, outside quotes).
#[derive(Debug, Clone, Default)]
struct NumberFormat {
    sections: Vec<Pattern>,
}

impl NumberFormat {
    /// The format `code`; General if it is empty or longer than
    /// [`MAX_FORMAT_CODE`].
    fn read(code: &str) -> Self {
        if code.is_empty() || code.chars().count() > MAX_FORMAT_CODE {
            return Self::default();
        }
        Self {
            sections: split_sections(code)
                .iter()
                .map(|section| Pattern::read(section))
                .collect(),
        }
    }

    /// `value` as this format shows it, as far as a preview needs:
    /// decimals rounded half away from zero, thousands, percentages,
    /// scientific notation, literal text and currency symbols, and dates
    /// and times (written `2024-03-01 14:30`). Anything else is written as
    /// General would.
    fn show(&self, value: f64, date1904: bool) -> String {
        let (pattern, value) = match self.sections.as_slice() {
            [] => return general(value),
            [only] => (only, value),
            [positive, negative] => {
                if value < 0.0 {
                    (negative, -value)
                } else {
                    (positive, value)
                }
            }
            [positive, negative, zero, ..] => {
                if value < 0.0 {
                    (negative, -value)
                } else if value == 0.0 {
                    (zero, value)
                } else {
                    (positive, value)
                }
            }
        };
        pattern.show(value, date1904)
    }
}

/// The sections of a number format (`;` apart), outside quotes; empty
/// ones kept, as they show nothing.
fn split_sections(code: &str) -> Vec<String> {
    let mut sections = Vec::new();
    let mut section = String::new();
    let mut quoted = false;
    let mut escaped = false;
    for c in code.chars() {
        if escaped {
            escaped = false;
        } else if c == '"' {
            quoted = !quoted;
        } else if c == '\\' && !quoted {
            escaped = true;
        } else if c == ';' && !quoted {
            sections.push(std::mem::take(&mut section));
            continue;
        }
        section.push(c);
    }
    sections.push(section);
    sections
}

/// What a section of a number format asks for.
#[derive(Debug, Clone, Default)]
struct Pattern {
    kind: PatternKind,
    /// Some digit placeholder (`0`, `#`, `?`).
    digits: bool,
    decimals: usize,
    thousands: bool,
    percent: bool,
    /// Commas after the last placeholder: each divides by 1000.
    scale: u8,
    /// Literal text before and after the number.
    prefix: String,
    suffix: String,
}

/// How a format shows its number.
#[derive(Debug, Clone, Copy, Default)]
enum PatternKind {
    /// With its decimals; only its text if it has no placeholders.
    #[default]
    Fixed,
    /// `1.23E+04`.
    Scientific,
    /// As General does: also text (`@`), fractions and placeholders with
    /// text between them, which a preview doesn't lay out.
    General,
    /// Nothing: an empty section.
    Nothing,
    /// As a date or time.
    Date(DateParts),
}

/// The parts of a date and time a format shows.
#[derive(Debug, Clone, Copy, Default)]
struct DateParts {
    date: bool,
    time: bool,
    seconds: bool,
    /// Time elapsed (`[h]`, `[mm]`, `[ss]`), its first unit not wrapping.
    elapsed: Option<Elapsed>,
}

/// The unit of elapsed time a format counts in whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Elapsed {
    Hours,
    Minutes,
    Seconds,
}

impl Pattern {
    /// The pattern of the format section `section`.
    fn read(section: &str) -> Self {
        let mut pattern = Self::default();
        if section.is_empty() {
            pattern.kind = PatternKind::Nothing;
            return pattern;
        }
        let mut literal = String::new();
        let mut letters = String::new();
        let mut elapsed = None;
        let mut chars = section.chars().peekable();
        let mut after_point = false;
        let mut commas: u8 = 0;
        // Text between placeholders, or a fraction: shown as General.
        let mut laid_out = false;
        while let Some(c) = chars.next() {
            match c {
                '"' => {
                    for quoted in chars.by_ref() {
                        if quoted == '"' {
                            break;
                        }
                        literal.push(quoted);
                    }
                }
                '\\' => literal.extend(chars.next()),
                // Room for a character, and filling: nothing shown.
                '_' | '*' => {
                    chars.next();
                }
                '[' => {
                    let mut inside = String::new();
                    for bracketed in chars.by_ref() {
                        if bracketed == ']' {
                            break;
                        }
                        inside.push(bracketed);
                    }
                    // A currency: `[$€-407]`; elapsed time: `[h]`;
                    // colours and conditions show nothing.
                    if let Some(currency) = inside.strip_prefix('$') {
                        literal.push_str(currency.split('-').next().unwrap_or_default());
                    } else if !inside.is_empty()
                        && inside
                            .chars()
                            .all(|c| matches!(c, 'h' | 'H' | 'm' | 'M' | 's' | 'S'))
                    {
                        let first = inside.chars().next().map(|c| c.to_ascii_lowercase());
                        elapsed = elapsed.or(match first {
                            Some('h') => Some(Elapsed::Hours),
                            Some('m') => Some(Elapsed::Minutes),
                            _ => Some(Elapsed::Seconds),
                        });
                        letters.push_str(&inside);
                    }
                }
                '0' | '#' | '?' => {
                    if pattern.digits && (!literal.is_empty() || commas > 0 && after_point) {
                        laid_out = true;
                    }
                    if commas > 0 && !after_point {
                        pattern.thousands = true;
                    }
                    commas = 0;
                    pattern.take_literal(&mut literal);
                    pattern.digits = true;
                    if after_point {
                        pattern.decimals += 1;
                    }
                }
                '.' if !after_point
                    && (pattern.digits
                        || chars
                            .peek()
                            .is_some_and(|next| matches!(next, '0' | '#' | '?'))) =>
                {
                    if pattern.digits && !literal.is_empty() {
                        laid_out = true;
                    }
                    pattern.take_literal(&mut literal);
                    after_point = true;
                }
                ',' if pattern.digits && literal.is_empty() => commas = commas.saturating_add(1),
                '/' if pattern.digits => laid_out = true,
                '%' => {
                    pattern.percent = true;
                    literal.push(c);
                }
                'E' | 'e'
                    if pattern.digits
                        && chars.peek().is_some_and(|next| matches!(next, '+' | '-')) =>
                {
                    pattern.kind = PatternKind::Scientific;
                    chars.next();
                    // The exponent's own placeholders.
                    while chars
                        .peek()
                        .is_some_and(|next| matches!(next, '0' | '#' | '?'))
                    {
                        chars.next();
                    }
                }
                '@' => pattern.kind = PatternKind::General,
                c if c.is_ascii_alphabetic() => letters.push(c),
                c => literal.push(c),
            }
        }
        pattern.scale = commas;
        pattern.decimals = pattern.decimals.min(MAX_DECIMALS);
        let lower = letters.to_ascii_lowercase();
        if lower.starts_with("general") || lower == "g" || laid_out {
            pattern.kind = PatternKind::General;
        } else if lower.contains(['y', 'd', 'h', 's', 'm']) {
            pattern.kind = PatternKind::Date(DateParts {
                date: lower.contains(['y', 'd'])
                    || (lower.contains('m') && !lower.contains(['h', 's'])),
                time: lower.contains(['h', 's']),
                seconds: lower.contains('s'),
                elapsed,
            });
        }
        if laid_out {
            // Its text belongs between digits General doesn't have.
            pattern.prefix.clear();
        } else if pattern.digits {
            pattern.suffix = literal;
        } else {
            pattern.prefix = literal;
        }
        pattern
    }

    /// Moves `literal` to the prefix, if no digit came yet.
    fn take_literal(&mut self, literal: &mut String) {
        if !self.digits {
            self.prefix.push_str(literal);
            literal.clear();
        }
    }

    /// `value` as this section shows it.
    fn show(&self, value: f64, date1904: bool) -> String {
        let mut scaled = if self.percent { value * 100.0 } else { value };
        for _ in 0..self.scale {
            scaled /= 1000.0;
        }
        let digits = match self.kind {
            PatternKind::Nothing => return String::new(),
            PatternKind::Date(parts) => {
                return date_time(value, parts, date1904).unwrap_or_else(|| general(value));
            }
            PatternKind::Fixed if !self.digits => String::new(),
            PatternKind::Fixed => fixed(scaled, self.decimals, self.thousands),
            PatternKind::Scientific => scientific(scaled, self.decimals),
            PatternKind::General => general(value),
        };
        format!("{}{digits}{}", self.prefix, self.suffix)
    }
}

/// `value` as General shows it: up to ten significant digits, without
/// trailing zeros; very large and small values in scientific notation.
fn general(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    let size = value.abs();
    if !(1e-9..1e11).contains(&size) {
        return trimmed_scientific(value);
    }
    let whole_digits = format!("{:.0}", size.trunc()).len();
    let decimals = if size < 1.0 {
        10
    } else {
        10usize.saturating_sub(whole_digits)
    };
    let shown = trim_zeros(rounded(size, decimals));
    if value < 0.0 && shown != "0" {
        format!("-{shown}")
    } else {
        shown
    }
}

/// `text` without the zeros ending its decimals, nor a lone point.
fn trim_zeros(text: String) -> String {
    if !text.contains('.') {
        return text;
    }
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// `value` in scientific notation, its decimals trimmed: `1.5E+12`.
fn trimmed_scientific(value: f64) -> String {
    let shown = scientific(value, 5);
    match shown.split_once('E') {
        Some((mantissa, exponent)) => format!("{}E{exponent}", trim_zeros(mantissa.to_owned())),
        None => shown,
    }
}

/// `value` in scientific notation with `decimals` decimals: `1.23E+04`.
fn scientific(value: f64, decimals: usize) -> String {
    let shown = format!("{value:.decimals$e}");
    let Some((mantissa, exponent)) = shown.split_once('e') else {
        return shown;
    };
    let (sign, digits) = match exponent.strip_prefix('-') {
        Some(digits) => ('-', digits),
        None => ('+', exponent),
    };
    format!("{mantissa}E{sign}{digits:0>2}")
}

/// `value` with `decimals` decimals, rounded half away from zero, its
/// thousands grouped if `thousands`.
fn fixed(value: f64, decimals: usize, thousands: bool) -> String {
    let shown = rounded(value.abs(), decimals);
    let (whole, fraction) = shown.split_once('.').unwrap_or((shown.as_str(), ""));
    let mut grouped = String::new();
    if thousands {
        for (index, digit) in whole.chars().enumerate() {
            if index > 0 && (whole.len() - index) % 3 == 0 {
                grouped.push(',');
            }
            grouped.push(digit);
        }
    } else {
        grouped.push_str(whole);
    }
    let negative = value < 0.0 && shown.chars().any(|c| matches!(c, '1'..='9'));
    let sign = if negative { "-" } else { "" };
    if fraction.is_empty() {
        format!("{sign}{grouped}")
    } else {
        format!("{sign}{grouped}.{fraction}")
    }
}

/// `size` (not negative) with `decimals` decimals, as Excel rounds: to
/// its 15 significant digits first, then half away from zero, worked on
/// the decimal digits so `2.675` gives `2.68`.
fn rounded(size: f64, decimals: usize) -> String {
    let written = format!("{size:.14e}");
    let Some((mantissa, exponent)) = written.split_once('e') else {
        return format!("{size:.decimals$}");
    };
    let Ok(exponent) = exponent.parse::<i64>() else {
        return format!("{size:.decimals$}");
    };
    let mut digits: Vec<u8> = mantissa
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|digit| digit - b'0')
        .collect();
    // Where the point goes in `digits`, zeros put before them if the
    // number is below 1.
    let mut point = match usize::try_from(exponent + 1) {
        Ok(point) => point,
        Err(_) => {
            let zeros = usize::try_from(-(exponent + 1)).unwrap_or(0);
            let mut padded = vec![0; zeros];
            padded.extend(digits);
            digits = padded;
            0
        }
    };
    let keep = point + decimals;
    if digits.len() <= keep {
        digits.resize(keep + 1, 0);
    }
    let up = digits[keep] >= 5;
    digits.truncate(keep);
    if up {
        let mut index = keep;
        loop {
            if index == 0 {
                digits.insert(0, 1);
                point += 1;
                break;
            }
            index -= 1;
            if digits[index] == 9 {
                digits[index] = 0;
            } else {
                digits[index] += 1;
                break;
            }
        }
    }
    let text = |digits: &[u8]| -> String {
        digits
            .iter()
            .map(|digit| char::from(b'0' + digit))
            .collect()
    };
    let whole = text(&digits[..point]);
    let whole = whole.trim_start_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    if decimals == 0 {
        whole.to_owned()
    } else {
        format!("{whole}.{}", text(&digits[point..]))
    }
}

/// The date and time of the serial number `value` (days since the start
/// of 1900, or of 1904), its `parts` written as ISO 8601 does.
fn date_time(value: f64, parts: DateParts, date1904: bool) -> Option<String> {
    // Seconds, rounded, from the epoch day.
    let seconds = whole((value * 86_400.0).round())?;
    if seconds < 0 {
        return None;
    }
    let minutes = seconds / 60;
    let hours = seconds / 3600;
    let time_text = match parts.elapsed {
        Some(Elapsed::Hours) if parts.seconds => {
            format!("{hours}:{:02}:{:02}", minutes % 60, seconds % 60)
        }
        Some(Elapsed::Hours) => format!("{hours}:{:02}", minutes % 60),
        Some(Elapsed::Minutes) => format!("{minutes}:{:02}", seconds % 60),
        Some(Elapsed::Seconds) => seconds.to_string(),
        None if parts.seconds => {
            format!("{:02}:{:02}:{:02}", hours % 24, minutes % 60, seconds % 60)
        }
        None => format!("{:02}:{:02}", hours % 24, minutes % 60),
    };
    if parts.elapsed.is_some() {
        return Some(time_text);
    }
    let mut days = seconds / 86_400;
    let date = if date1904 {
        civil(days_from_civil(1904, 1, 1) + days)
    } else if days == 60 {
        // Excel's 29 February 1900, which never was.
        CivilDate {
            year: 1900,
            month: 2,
            day: 29,
        }
    } else {
        if days > 60 {
            days -= 1;
        }
        civil(days_from_civil(1899, 12, 31) + days)
    };
    let date_text = format!("{:04}-{:02}-{:02}", date.year, date.month, date.day);
    Some(match (parts.date, parts.time) {
        (true, true) => format!("{date_text} {time_text}"),
        (false, true) => time_text,
        _ => date_text,
    })
}

/// `value`, a whole number, as an integer, if it is one that fits.
fn whole(value: f64) -> Option<i64> {
    // 2^53: past it, not every whole number is a distinct `f64`.
    const EXACT: f64 = 9_007_199_254_740_992.0;
    if value.fract() != 0.0 || value.abs() > EXACT {
        return None;
    }
    format!("{value:.0}").parse().ok()
}

/// A day of the proleptic Gregorian calendar.
struct CivilDate {
    year: i64,
    month: i64,
    day: i64,
}

/// The days from 1970-01-01 to `year`-`month`-`day`.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The day `days` after 1970-01-01.
fn civil(days: i64) -> CivilDate {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    CivilDate {
        year: year_of_era + era * 400 + i64::from(month <= 2),
        month,
        day,
    }
}

// --- HTML ---

/// The letters of column `column` (from 0): `A`, `Z`, `AA`.
fn column_letters(column: usize) -> String {
    let mut letters = Vec::new();
    let mut rest = column + 1;
    while rest > 0 {
        let digit = (rest - 1) % 26;
        letters.push(char::from(b'A' + u8::try_from(digit).unwrap_or(0)));
        rest = (rest - 1) / 26;
    }
    letters.iter().rev().collect()
}

/// `book` as HTML.
fn render(book: &Book) -> String {
    let mut out = String::from("<div class=\"sheet-book\">");
    if book.sheets.len() > 1 {
        out.push_str("<nav class=\"sheet-tabs\" aria-label=\"Sheets\">");
        for (index, sheet) in book.sheets.iter().enumerate() {
            out.push_str(&format!("<a href=\"#sheet-{}\">", index + 1));
            escape(&mut out, &sheet_name(sheet, index));
            out.push_str("</a>");
        }
        out.push_str("</nav>");
    }
    if book.sheets.is_empty() {
        out.push_str("<p class=\"sheet-note\">This file has no sheets to show.</p>");
    }
    let mut full = false;
    for (index, sheet) in book.sheets.iter().enumerate() {
        out.push_str(&format!(
            "<section class=\"sheet\" id=\"sheet-{}\"><h2 class=\"sheet-name\">",
            index + 1
        ));
        escape(&mut out, &sheet_name(sheet, index));
        out.push_str("</h2>");
        if full {
            out.push_str("<p class=\"sheet-note\">Too much to show here: download the file to see this sheet.</p></section>");
            continue;
        }
        full = render_sheet(&mut out, sheet);
        out.push_str("</section>");
    }
    if book.more_sheets {
        out.push_str(&format!(
            "<p class=\"sheet-note\">Only the first {MAX_SHEETS} sheets are shown: download the file to see them all.</p>"
        ));
    }
    if book.cut {
        out.push_str("<p class=\"sheet-note\">Some cells aren't shown: download the file to see them all.</p>");
    }
    out.push_str("</div>");
    out
}

/// The name of `sheet`, the `index`th, or one made up if it has none.
fn sheet_name(sheet: &Sheet, index: usize) -> String {
    if sheet.name.trim().is_empty() {
        format!("Sheet {}", index + 1)
    } else {
        sheet.name.clone()
    }
}

/// Adds `sheet` to `out` as a table; whether [`MAX_HTML`] was reached.
fn render_sheet(out: &mut String, sheet: &Sheet) -> bool {
    let rows = sheet.rows.min(MAX_SHEET_ROWS);
    let columns = sheet.columns.min(MAX_SHEET_COLUMNS);
    if rows == 0 || columns == 0 {
        out.push_str("<p class=\"sheet-note\">This sheet is empty.</p>");
        return false;
    }
    out.push_str("<div class=\"sheet-scroll\"><table class=\"sheet-grid\"><thead><tr><th class=\"sheet-corner\"></th>");
    for column in 0..columns {
        out.push_str("<th>");
        out.push_str(&column_letters(column));
        out.push_str("</th>");
    }
    out.push_str("</tr></thead><tbody>");
    // For each column, the first row a merged cell above leaves free.
    let mut covered_until = vec![0; columns];
    let mut full = false;
    for row in 0..rows {
        out.push_str(&format!("<tr><th>{}</th>", row + 1));
        let line = sheet.cells.get(&row);
        let mut column = 0;
        while column < columns {
            if covered_until[column] > row {
                column += 1;
                continue;
            }
            let Some(cell) = line.and_then(|line| line.get(&column)) else {
                out.push_str("<td></td>");
                column += 1;
                continue;
            };
            // A merge stops at the cells already covered beside it.
            let free = (column..columns)
                .take(cell.across)
                .take_while(|beside| covered_until[*beside] <= row)
                .count();
            let across = free.max(1);
            let down = cell.down.min(rows - row);
            for beside in &mut covered_until[column..column + across] {
                *beside = row + down;
            }
            out.push_str("<td");
            if cell.number {
                out.push_str(" class=\"number\"");
            }
            if across > 1 {
                out.push_str(&format!(" colspan=\"{across}\""));
            }
            if down > 1 {
                out.push_str(&format!(" rowspan=\"{down}\""));
            }
            out.push('>');
            for (index, line) in cell.text.split('\n').enumerate() {
                if index > 0 {
                    out.push_str("<br>");
                }
                escape(out, line);
            }
            out.push_str("</td>");
            column += across;
            // Checked after each cell: a row of long cells is large.
            if out.len() > MAX_HTML {
                full = true;
                break;
            }
        }
        out.push_str("</tr>");
        if full {
            break;
        }
    }
    out.push_str("</tbody></table></div>");
    if full {
        out.push_str(
            "<p class=\"sheet-note\">Too much to show here: download the file to see the rest.</p>",
        );
    } else if sheet.rows > rows || sheet.columns > columns {
        out.push_str(&format!(
            "<p class=\"sheet-note\">Only the first {MAX_SHEET_ROWS} rows and {MAX_SHEET_COLUMNS} columns are shown: download the file to see the rest.</p>"
        ));
    }
    full
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_shown_as_their_formats_say() {
        let cases = [
            (1234.5, "", "1234.5"),
            (1234.5, "General", "1234.5"),
            (0.1 + 0.2, "General", "0.3"),
            (-2.5, "General", "-2.5"),
            (1e12, "General", "1E+12"),
            (1234.567, "0.00", "1234.57"),
            (1_234_567.891, "#,##0.00", "1,234,567.89"),
            (-1234.0, "#,##0;(#,##0)", "(1,234)"),
            (0.256, "0.0%", "25.6%"),
            (12345.0, "0.00E+00", "1.23E+04"),
            (19.99, "[$€-407] #,##0.00", "€ 19.99"),
            (5.0, "0\" items\"", "5 items"),
            (45_352.0, "yyyy-mm-dd", "2024-03-01"),
            (45_352.0, "d-mmm-yy", "2024-03-01"),
            (45_352.604_166_666_7, "m/d/yy h:mm", "2024-03-01 14:30"),
            (0.5, "h:mm:ss", "12:00:00"),
            (60.0, "yyyy-mm-dd", "1900-02-29"),
            (61.0, "yyyy-mm-dd", "1900-03-01"),
            (1.0, "yyyy-mm-dd", "1900-01-01"),
            (-0.0001, "0.00", "0.00"),
            // Half away from zero, after 15 significant digits.
            (2.5, "0", "3"),
            (12.5, "#,##0", "13"),
            (0.125, "0.00", "0.13"),
            (-0.5, "0", "-1"),
            (2.675, "0.00", "2.68"),
            (999.996, "0.00", "1000.00"),
            (0.000_4, "0.000", "0.000"),
            // Sections: positive, negative, zero; empty ones show nothing.
            (-5.0, "0;;\"zero\"", ""),
            (0.0, "0;;\"zero\"", "zero"),
            (0.0, "0.00;-0.00;\"-\"", "-"),
            (5.0, ";;;", ""),
            (5.0, "\"n/a\"", "n/a"),
            // Elapsed time doesn't wrap.
            (1.5, "[h]:mm", "36:00"),
            (1.5, "[mm]:ss", "2160:00"),
            // What a preview doesn't lay out shows as General.
            (5_551_234.0, "000-0000", "5551234"),
            (1.5, "# ?/?", "1.5"),
            // A comma at the end divides by 1000.
            (1_234_567.0, "#,##0,", "1,235"),
            (1_234_567.0, "0.0,,\"M\"", "1.2M"),
        ];
        for (value, code, shown) in cases {
            assert_eq!(
                NumberFormat::read(code).show(value, false),
                shown,
                "{value} as {code}"
            );
        }
        assert_eq!(
            NumberFormat::read("yyyy-mm-dd").show(0.0, true),
            "1904-01-01"
        );
        let long = format!("0.{}", "0".repeat(1000));
        assert_eq!(
            NumberFormat::read(&long).show(1.0, false),
            "1",
            "too long: General"
        );
        let many = format!("0.{}", "0".repeat(200));
        assert_eq!(
            NumberFormat::read(&many).show(1.0, false),
            format!("1.{}", "0".repeat(MAX_DECIMALS)),
            "decimals stop at Excel's limit"
        );
    }

    #[test]
    fn cell_references_and_letters_agree() {
        for (reference, row, column, letters) in [
            ("A1", 0, 0, "A"),
            ("$Z$9", 8, 25, "Z"),
            ("AA10", 9, 26, "AA"),
            ("XFD1048576", 1_048_575, 16_383, "XFD"),
        ] {
            let place = cell_place(reference).expect("a reference");
            assert_eq!(place, Place { row, column }, "{reference}");
            assert_eq!(column_letters(column), letters, "{reference}");
        }
        for bad in ["", "1", "A", "A0", "ABCD1", "Ä1"] {
            assert_eq!(cell_place(bad), None, "{bad}");
        }
    }
}
