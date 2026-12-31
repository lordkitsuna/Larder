//! Excel workbooks (`.xlsx`) read as spreadsheets Larder edits (D-106).
//!
//! Kept: every sheet's values with their kinds, formulas translated to
//! OpenFormula (shared formulas spread to their cells), the last results
//! Excel saved, cell styles (fonts, solid fills, borders, alignment,
//! wrapping, number formats), merges, column widths, row heights,
//! hidden rows and columns, and frozen panes. Not kept: charts,
//! pictures, comments, validations, conditional formatting, named
//! ranges, theme colours, and formulas OpenFormula can't hold as
//! written, which keep their values.

use std::collections::HashMap;
use std::sync::Arc;

use crate::Align;
use crate::Attribute;
use crate::CellFormat;
use crate::CellRange;
use crate::CellValue;
use crate::DataStyles;
use crate::Element;
use crate::FormatKind;
use crate::Frozen;
use crate::Limits;
use crate::MAX_CELL_TEXT;
use crate::MAX_COLUMNS;
use crate::MAX_ROWS;
use crate::Node;
use crate::NumberFormat;
use crate::OdfError;
use crate::Package;
use crate::Span;
use crate::Spreadsheet;
use crate::VerticalAlign;
use crate::XmlDocument;
use crate::data_style;
use crate::data_style::DataPrefixes;
use crate::element;
use crate::excel_format;
use crate::namespace;
use crate::numbers::CivilDate;
use crate::ooxml;
use crate::ooxml::attribute_in;
use crate::ooxml::is_in;
use crate::ooxml::plain;
use crate::sheet::CellWrite;
use crate::sheet::Grow;
use crate::sheets;
use crate::style_writer;
use crate::style_writer::Prefixes;

/// The most cells read, all sheets together.
pub const MAX_IMPORT_CELLS: usize = 1_000_000;

/// The most bytes of text and formulas read, all cells together: a
/// shared string or formula is counted for each cell holding it.
pub const MAX_IMPORT_TEXT: usize = 256 << 20;

/// The most sheets read.
const MAX_IMPORT_SHEETS: usize = 256;

/// The longest formula read, as Excel allows.
const MAX_FORMULA: usize = 8_192;

/// The most merges read of one sheet.
const MAX_IMPORT_MERGES: usize = 4_096;

/// Excel's day 0 for the 1900 date system, as counted past its leap day
/// that never was.
const NULL_DATE_1900: CivilDate = CivilDate {
    year: 1899,
    month: 12,
    day: 30,
};

/// Day 0 of the 1904 date system.
const NULL_DATE_1904: CivilDate = CivilDate {
    year: 1904,
    month: 1,
    day: 1,
};

/// The errors a formula may hold as values.
const ERRORS: [&str; 8] = [
    "#NULL!",
    "#DIV/0!",
    "#VALUE!",
    "#REF!",
    "#NAME?",
    "#NUM!",
    "#N/A",
    "#GETTING_DATA",
];

/// The `style` prefix of the blank spreadsheet's `content.xml`.
const STYLE: &str = "style";

/// Its `table` prefix.
const TABLE: &str = "table";

impl Spreadsheet {
    /// The Excel workbook `bytes` as a spreadsheet: see the module.
    ///
    /// # Errors
    /// Not a workbook, one past `limits` or [`MAX_IMPORT_CELLS`].
    pub fn from_xlsx(bytes: &[u8], limits: &Limits) -> Result<Self, OdfError> {
        let workbook = read_workbook(bytes, limits)?;
        let content = skeleton(&workbook, limits)?;
        let mut package = Package::read(&Spreadsheet::new().to_bytes()?, limits)?;
        package.set("content.xml", content.into_bytes());
        let mut spreadsheet = Spreadsheet::open(&package.write()?, limits)?;
        let data_styles = workbook.data_styles();
        for (index, sheet) in workbook.sheets.into_iter().enumerate() {
            let mut writes: Vec<CellWrite> = sheet
                .cells
                .into_iter()
                .map(|cell| {
                    let shown = match (&cell.data_style, &cell.value) {
                        (_, CellValue::Text(_) | CellValue::Error(_) | CellValue::Empty) => None,
                        (Some(name), value) => data_styles.show(name, value),
                        (None, _) => None,
                    };
                    CellWrite {
                        row: cell.row,
                        column: cell.column,
                        value: cell.value,
                        formula: cell.formula,
                        shown,
                        style: cell.style.map(Some),
                    }
                })
                .collect();
            let Some(target) = spreadsheet.sheet_mut(index) else {
                continue;
            };
            target.write_cells_typed(
                &mut writes,
                &|_, write| (write.value.clone(), write.shown.clone()),
                Grow::ToLast,
            );
            for merge in sheet.merges {
                // One a file can't hold, overlapping another, is left.
                let _ = target.merge(merge);
            }
            if sheet.frozen.rows > 0 || sheet.frozen.columns > 0 {
                // Past the sheet: left as it was.
                let _ = spreadsheet.set_frozen(index, sheet.frozen);
            }
        }
        Ok(spreadsheet)
    }
}

/// A workbook as read.
struct Workbook {
    sheets: Vec<ImportSheet>,
    /// The cell styles used: each `xf`'s name and format.
    cell_styles: Vec<(String, CellFormat)>,
    /// The data styles used: name and format.
    number_formats: Vec<(String, NumberFormat)>,
}

impl Workbook {
    /// The data styles, to show values with.
    fn data_styles(&self) -> DataStyles {
        let mut styles = DataStyles::default();
        for (name, format) in &self.number_formats {
            styles.insert(name, format.clone());
        }
        styles
    }
}

/// A sheet as read.
struct ImportSheet {
    name: String,
    cells: Vec<ImportCell>,
    /// Runs of columns: where, their width (a length), hidden, and their
    /// cells' style.
    columns: Vec<ColumnRun>,
    /// Rows with a height, hidden, or a style of their own.
    rows: Vec<RowInfo>,
    merges: Vec<CellRange>,
    frozen: Frozen,
}

/// A run of columns `<cols>` describes.
struct ColumnRun {
    first: u32,
    last: u32,
    width: Option<String>,
    hidden: bool,
    style: Option<String>,
}

/// A row of its own.
struct RowInfo {
    row: u32,
    height: Option<String>,
    hidden: bool,
    style: Option<String>,
}

/// A cell as read.
struct ImportCell {
    row: u32,
    column: u32,
    value: CellValue,
    formula: Option<String>,
    style: Option<String>,
    /// Its number format's data style, to show its value with.
    data_style: Option<String>,
}

/// The styles of a workbook: each `xf`'s format, made into cell styles
/// as cells use them.
struct Styles {
    formats: Vec<(CellFormat, Option<NumberFormat>)>,
    /// Each `xf` used, to its cell style's and data style's names.
    used: HashMap<usize, (Option<String>, Option<String>)>,
    cell_styles: Vec<(String, CellFormat)>,
    /// Data styles by their format, to share them.
    number_formats: Vec<(String, NumberFormat)>,
}

impl Styles {
    /// The cell style and data style of the `xf` `index`; `None` for
    /// one that sets nothing.
    fn style(&mut self, index: usize) -> (Option<String>, Option<String>) {
        if let Some(names) = self.used.get(&index) {
            return names.clone();
        }
        let Some((format, number)) = self.formats.get(index) else {
            return (None, None);
        };
        let data_style = number.as_ref().map(|number| {
            match self.number_formats.iter().find(|(_, have)| have == number) {
                Some((name, _)) => name.clone(),
                None => {
                    let name = format!("N{}", self.number_formats.len() + 1);
                    self.number_formats.push((name.clone(), number.clone()));
                    name
                }
            }
        });
        let mut format = format.clone();
        format.cell.data_style.clone_from(&data_style);
        let name = (format != CellFormat::default()).then(|| {
            let name = format!("ce{}", index + 1);
            self.cell_styles.push((name.clone(), format));
            name
        });
        self.used.insert(index, (name.clone(), data_style.clone()));
        (name, data_style)
    }

    /// The number format of the `xf` `index`.
    fn number_kind(&self, index: usize) -> Option<FormatKind> {
        self.formats
            .get(index)
            .and_then(|(_, number)| number.as_ref())
            .map(|number| number.kind)
    }
}

/// Reads the workbook `bytes`.
fn read_workbook(bytes: &[u8], limits: &Limits) -> Result<Workbook, OdfError> {
    let package = Package::read_zip(bytes, limits)?;
    let main = ooxml::main_part(&package, "xl/workbook.xml", limits)?;
    let workbook = XmlDocument::from_bytes(
        package
            .get(&main.path)
            .ok_or(OdfError::MissingPart("workbook"))?,
        &main.path,
        limits,
    )?;
    if !is_in(&workbook.root, &sheets::S, "workbook") {
        return Err(OdfError::MissingPart("workbook"));
    }
    let shared = match package.get(&main.part_of("/sharedStrings", "sharedStrings.xml")) {
        Some(bytes) => {
            shared_strings(&XmlDocument::from_bytes(bytes, "shared strings", limits)?.root)
        }
        None => Vec::new(),
    };
    let mut styles = match package.get(&main.part_of("/styles", "styles.xml")) {
        Some(bytes) => read_styles(&XmlDocument::from_bytes(bytes, "styles", limits)?.root),
        None => Styles {
            formats: Vec::new(),
            used: HashMap::new(),
            cell_styles: Vec::new(),
            number_formats: Vec::new(),
        },
    };
    let date1904 = child(&workbook.root, "workbookPr")
        .and_then(|properties| plain(properties, "date1904"))
        .is_some_and(|value| matches!(value, "1" | "true"));
    let null_date = if date1904 {
        NULL_DATE_1904
    } else {
        NULL_DATE_1900
    };
    // The sheets: their names as Excel has them, made names Larder
    // takes, and their parts.
    let mut listed: Vec<(String, String)> = Vec::new();
    for sheet in child(&workbook.root, "sheets")
        .into_iter()
        .flat_map(Element::elements)
        .filter(|each| is_in(each, &sheets::S, "sheet"))
    {
        let Some(path) = attribute_in(sheet, &ooxml::R, "id")
            .and_then(|id| main.relationships.get(id))
            .filter(|relationship| {
                !relationship.external && relationship.kind.ends_with("/worksheet")
            })
            .map(|relationship| relationship.target.clone())
        else {
            continue;
        };
        if listed.len() >= MAX_IMPORT_SHEETS {
            break;
        }
        listed.push((plain(sheet, "name").unwrap_or_default().to_owned(), path));
    }
    let excel_names: Vec<String> = listed.iter().map(|(name, _)| name.clone()).collect();
    let names = sheet_names(&excel_names);
    let mut read = Vec::new();
    let mut budget = Budget {
        cells: MAX_IMPORT_CELLS,
        text: MAX_IMPORT_TEXT,
    };
    for ((_, path), name) in listed.iter().zip(&names) {
        let Some(bytes) = package.get(path) else {
            continue;
        };
        let part = XmlDocument::from_bytes(bytes, path, limits)?;
        let context = SheetContext {
            shared: &shared,
            excel_names: &excel_names,
            names: &names,
            null_date,
        };
        let sheet = read_sheet(&part.root, name, &context, &mut styles, &mut budget)?;
        read.push(sheet);
    }
    if read.is_empty() {
        return Err(OdfError::MissingPart("worksheet"));
    }
    Ok(Workbook {
        sheets: read,
        cell_styles: styles.cell_styles,
        number_formats: styles.number_formats,
    })
}

/// The first SpreadsheetML child `local` of `element`.
fn child<'a>(element: &'a Element, local: &str) -> Option<&'a Element> {
    element
        .elements()
        .find(|each| is_in(each, &sheets::S, local))
}

/// The SpreadsheetML children `local` of `element`.
fn children<'a>(element: &'a Element, local: &'a str) -> impl Iterator<Item = &'a Element> {
    element
        .elements()
        .filter(move |each| is_in(each, &sheets::S, local))
}

/// The names the sheets `excel` get: what a spreadsheet takes, none
/// twice.
fn sheet_names(excel: &[String]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (index, name) in excel.iter().enumerate() {
        let kept: String = name
            .chars()
            .filter(|c| !matches!(c, '[' | ']' | '*' | '?' | ':' | '/' | '\\') && !c.is_control())
            .take(crate::MAX_SHEET_NAME)
            .collect();
        let mut name = if kept.trim().is_empty() {
            format!("Sheet{}", index + 1)
        } else {
            kept
        };
        let mut n = 2;
        while names
            .iter()
            .any(|taken| taken.to_lowercase() == name.to_lowercase())
        {
            name = format!("Sheet{}_{n}", index + 1);
            n += 1;
        }
        names.push(name);
    }
    names
}

/// The text of each shared string, at most [`MAX_CELL_TEXT`] bytes.
fn shared_strings(root: &Element) -> Vec<String> {
    children(root, "si")
        .map(|item| {
            let mut text = String::new();
            rich_text(item, &mut text, 0);
            text
        })
        .collect()
}

/// The text of the `t` elements in `element`, phonetic guides left out,
/// added to `out` up to [`MAX_CELL_TEXT`] bytes.
fn rich_text(element: &Element, out: &mut String, depth: usize) {
    if depth > 8 {
        return;
    }
    for each in element.elements() {
        if is_in(each, &sheets::S, "t") {
            for node in &each.children {
                if let Node::Text(text) = node {
                    let room = MAX_CELL_TEXT.saturating_sub(out.len());
                    let mut end = text.len().min(room);
                    while !text.is_char_boundary(end) {
                        end -= 1;
                    }
                    out.push_str(&text[..end]);
                }
            }
        } else if !is_in(each, &sheets::S, "rPh") {
            rich_text(each, out, depth + 1);
        }
    }
}

/// The text inside `element`.
fn text_of(element: &Element) -> String {
    element
        .children
        .iter()
        .filter_map(|node| match node {
            Node::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// The cell formats (`cellXfs`) of the styles part `root`.
fn read_styles(root: &Element) -> Styles {
    let custom: HashMap<&str, &str> = child(root, "numFmts")
        .into_iter()
        .flat_map(|formats| children(formats, "numFmt"))
        .filter_map(|format| Some((plain(format, "numFmtId")?, plain(format, "formatCode")?)))
        .collect();
    let fonts: Vec<&Element> = child(root, "fonts")
        .into_iter()
        .flat_map(|fonts| children(fonts, "font"))
        .collect();
    let fills: Vec<&Element> = child(root, "fills")
        .into_iter()
        .flat_map(|fills| children(fills, "fill"))
        .collect();
    let borders: Vec<&Element> = child(root, "borders")
        .into_iter()
        .flat_map(|borders| children(borders, "border"))
        .collect();
    let index = |format: &Element, local: &str| {
        plain(format, local)
            .and_then(|id| id.parse::<usize>().ok())
            .unwrap_or(0)
    };
    let mut numbers: HashMap<&str, Option<NumberFormat>> = HashMap::new();
    let formats = child(root, "cellXfs")
        .into_iter()
        .flat_map(|formats| children(formats, "xf"))
        .map(|xf| {
            let mut format = CellFormat::default();
            if let Some(font) = fonts.get(index(xf, "fontId")) {
                read_font(font, fonts.first().copied(), &mut format);
            }
            if let Some(fill) = fills.get(index(xf, "fillId")) {
                format.cell.background = solid_fill(fill);
            }
            if let Some(border) = borders.get(index(xf, "borderId")) {
                read_border(border, &mut format);
            }
            if let Some(alignment) = child(xf, "alignment") {
                read_alignment(alignment, &mut format);
            }
            let id = plain(xf, "numFmtId").unwrap_or("0");
            let number = numbers
                .entry(id)
                .or_insert_with(|| {
                    let code = custom
                        .get(id)
                        .copied()
                        .or_else(|| id.parse().ok().and_then(sheets::built_in_format))?;
                    excel_format::read(code)
                })
                .clone();
            (format, number)
        })
        .collect();
    Styles {
        formats,
        used: HashMap::new(),
        cell_styles: Vec::new(),
        number_formats: Vec::new(),
    }
}

/// The value of the child `local` of `element` (`<b val="0"/>`).
fn child_value<'a>(element: &'a Element, local: &str) -> Option<Option<&'a str>> {
    child(element, local).map(|each| plain(each, "val"))
}

/// Whether a switch like `<b/>` is on.
fn switched(element: &Element, local: &str) -> bool {
    child_value(element, local).is_some_and(|value| !matches!(value, Some("0" | "false" | "none")))
}

/// What `font` sets that the workbook's first font (`base`) doesn't.
fn read_font(font: &Element, base: Option<&Element>, format: &mut CellFormat) {
    let text = &mut format.text;
    for (local, setting) in [
        ("b", &mut text.bold),
        ("i", &mut text.italic),
        ("u", &mut text.underline),
        ("strike", &mut text.strikethrough),
    ] {
        if switched(font, local) {
            *setting = Some(true);
        }
    }
    let differs = |local: &str| {
        let value = child_value(font, local).flatten();
        let base_value = base.and_then(|base| child_value(base, local).flatten());
        value.filter(|value| Some(*value) != base_value)
    };
    text.font_size = differs("sz")
        .and_then(|size| size.parse::<f64>().ok())
        .filter(|size| size.is_finite() && (1.0..=409.0).contains(size))
        .map(|size| format!("{size}pt"));
    text.font_family = differs("name")
        .filter(|name| name.chars().all(crate::is_xml_char) && name.chars().count() <= 64)
        .map(str::to_owned);
    text.color = child(font, "color")
        .and_then(|color| plain(color, "rgb"))
        .and_then(rgb)
        .filter(|color| color != "#000000");
}

/// Excel's `FFRRGGBB` (or `RRGGBB`) as `#rrggbb`.
fn rgb(argb: &str) -> Option<String> {
    let hex = match argb.len() {
        8 => argb.get(2..)?,
        6 => argb,
        _ => return None,
    };
    hex.bytes()
        .all(|b| b.is_ascii_hexdigit())
        .then(|| format!("#{}", hex.to_ascii_lowercase()))
}

/// The colour of a solid `fill`.
fn solid_fill(fill: &Element) -> Option<String> {
    let pattern = child(fill, "patternFill")?;
    if plain(pattern, "patternType") != Some("solid") {
        return None;
    }
    child(pattern, "fgColor")
        .and_then(|color| plain(color, "rgb"))
        .and_then(rgb)
}

/// The sides of `border`.
fn read_border(border: &Element, format: &mut CellFormat) {
    let borders = &mut format.cell.borders;
    for (local, side) in [
        ("left", &mut borders.left),
        ("right", &mut borders.right),
        ("top", &mut borders.top),
        ("bottom", &mut borders.bottom),
    ] {
        let Some(element) = child(border, local) else {
            continue;
        };
        let (width, line) = match plain(element, "style") {
            Some("hair") => ("0.5pt", "solid"),
            Some("thin") => ("0.75pt", "solid"),
            Some("medium") => ("1.5pt", "solid"),
            Some("thick") => ("2.5pt", "solid"),
            Some("double") => ("2.25pt", "double"),
            Some("dashed" | "dashDot" | "dashDotDot") => ("0.75pt", "dashed"),
            Some("mediumDashed" | "mediumDashDot" | "mediumDashDotDot" | "slantDashDot") => {
                ("1.5pt", "dashed")
            }
            Some("dotted") => ("0.75pt", "dotted"),
            _ => continue,
        };
        let color = child(element, "color")
            .and_then(|color| plain(color, "rgb"))
            .and_then(rgb)
            .unwrap_or_else(|| "#000000".to_owned());
        *side = Some(format!("{width} {line} {color}"));
    }
}

/// What `alignment` sets.
fn read_alignment(alignment: &Element, format: &mut CellFormat) {
    format.align = match plain(alignment, "horizontal") {
        Some("left") => Some(Align::Start),
        Some("center" | "centerContinuous") => Some(Align::Center),
        Some("right") => Some(Align::End),
        Some("justify" | "distributed") => Some(Align::Justify),
        _ => None,
    };
    format.cell.vertical = match plain(alignment, "vertical") {
        Some("top") => Some(VerticalAlign::Top),
        Some("center" | "justify" | "distributed") => Some(VerticalAlign::Middle),
        _ => None,
    };
    if matches!(plain(alignment, "wrapText"), Some("1" | "true")) {
        format.cell.wrap = Some(true);
    }
}

/// What may still be read.
struct Budget {
    /// Cells.
    cells: usize,
    /// Bytes of text and formulas.
    text: usize,
}

/// What reading a sheet needs of its workbook.
struct SheetContext<'w> {
    shared: &'w [String],
    /// The sheets' names as Excel has them, and as they are made.
    excel_names: &'w [String],
    names: &'w [String],
    null_date: CivilDate,
}

/// The worksheet `root`, named `name`.
fn read_sheet(
    root: &Element,
    name: &str,
    context: &SheetContext<'_>,
    styles: &mut Styles,
    budget: &mut Budget,
) -> Result<ImportSheet, OdfError> {
    let mut sheet = ImportSheet {
        name: name.to_owned(),
        cells: Vec::new(),
        columns: Vec::new(),
        rows: Vec::new(),
        merges: Vec::new(),
        frozen: Frozen::default(),
    };
    for column in child(root, "cols")
        .into_iter()
        .flat_map(|columns| children(columns, "col"))
    {
        let number = |local| {
            plain(column, local)
                .and_then(|n| n.parse::<u32>().ok())
                .filter(|n| (1..=MAX_COLUMNS).contains(n))
        };
        let (Some(first), Some(last)) = (number("min"), number("max")) else {
            continue;
        };
        if last < first {
            continue;
        }
        let width = plain(column, "width")
            .and_then(|width| width.parse::<f64>().ok())
            .filter(|width| width.is_finite() && *width > 0.0 && *width <= 255.0)
            .map(|width| format!("{:.3}pt", width * 5.25));
        let hidden = matches!(plain(column, "hidden"), Some("1" | "true"));
        let style = plain(column, "style")
            .and_then(|style| style.parse::<usize>().ok())
            .and_then(|style| styles.style(style).0);
        sheet.columns.push(ColumnRun {
            first: first - 1,
            last: last - 1,
            width,
            hidden,
            style,
        });
    }
    let mut masters: HashMap<String, (String, u32, u32)> = HashMap::new();
    let mut next_row: u32 = 0;
    for row in child(root, "sheetData")
        .into_iter()
        .flat_map(|data| children(data, "row"))
    {
        let at = plain(row, "r")
            .and_then(|r| r.parse::<u32>().ok())
            .and_then(|r| r.checked_sub(1))
            .unwrap_or(next_row);
        if at >= MAX_ROWS {
            break;
        }
        next_row = at + 1;
        let height = plain(row, "ht")
            .filter(|_| matches!(plain(row, "customHeight"), Some("1" | "true")))
            .and_then(|height| height.parse::<f64>().ok())
            .filter(|height| height.is_finite() && *height > 0.0 && *height <= 409.0)
            .map(|height| format!("{height}pt"));
        let hidden = matches!(plain(row, "hidden"), Some("1" | "true"));
        let style = plain(row, "s")
            .filter(|_| matches!(plain(row, "customFormat"), Some("1" | "true")))
            .and_then(|style| style.parse::<usize>().ok())
            .and_then(|style| styles.style(style).0);
        if height.is_some() || hidden || style.is_some() {
            sheet.rows.push(RowInfo {
                row: at,
                height,
                hidden,
                style,
            });
        }
        let mut next_column: u32 = 0;
        for cell in children(row, "c") {
            // A reference that doesn't read: the cell is left out.
            let (cell_row, column) = match plain(cell, "r") {
                Some(reference) => match cell_place(reference) {
                    Some(place) => place,
                    None => continue,
                },
                None => (at, next_column),
            };
            if cell_row != at || column >= MAX_COLUMNS {
                continue;
            }
            next_column = column + 1;
            let Some(read) = read_cell(cell, cell_row, column, context, styles, &mut masters)
            else {
                continue;
            };
            budget.cells = budget
                .cells
                .checked_sub(1)
                .ok_or(OdfError::TooLarge("cells"))?;
            let text = match &read.value {
                CellValue::Text(text) | CellValue::Error(text) | CellValue::Date(text) => {
                    text.len()
                }
                _ => 0,
            } + read.formula.as_ref().map_or(0, String::len);
            budget.text = budget
                .text
                .checked_sub(text)
                .ok_or(OdfError::TooLarge("text"))?;
            sheet.cells.push(read);
        }
    }
    for merge in child(root, "mergeCells")
        .into_iter()
        .flat_map(|merges| children(merges, "mergeCell"))
        .take(MAX_IMPORT_MERGES)
    {
        let Some((first, last)) = plain(merge, "ref").and_then(|range| range.split_once(':'))
        else {
            continue;
        };
        if let (Some((top, left)), Some((bottom, right))) = (cell_place(first), cell_place(last))
            && bottom >= top
            && right >= left
            && (bottom > top || right > left)
        {
            sheet.merges.push(CellRange {
                row: top,
                column: left,
                span: Span {
                    rows: bottom - top + 1,
                    columns: right - left + 1,
                },
            });
        }
    }
    if let Some(pane) = child(root, "sheetViews")
        .and_then(|views| child(views, "sheetView"))
        .and_then(|view| child(view, "pane"))
        .filter(|pane| matches!(plain(pane, "state"), Some("frozen" | "frozenSplit")))
    {
        let split = |local| {
            plain(pane, local)
                .and_then(|n| n.parse::<f64>().ok())
                .filter(|n| n.is_finite() && *n >= 0.0 && *n < f64::from(MAX_ROWS))
                .and_then(|n| format!("{}", n.trunc()).parse::<u32>().ok())
                .unwrap_or(0)
        };
        sheet.frozen = Frozen {
            rows: split("ySplit"),
            columns: split("xSplit").min(MAX_COLUMNS - 1),
        };
    }
    Ok(sheet)
}

/// The row and column of the reference `A1`, from 0.
fn cell_place(reference: &str) -> Option<(u32, u32)> {
    let letters = reference
        .bytes()
        .take_while(u8::is_ascii_alphabetic)
        .count();
    let (column, row) = reference.split_at(letters);
    let column = column_number(column)?;
    let row = row.parse::<u32>().ok()?.checked_sub(1)?;
    (row < MAX_ROWS).then_some((row, column))
}

/// The column of the letters `AB`, from 0, if within a sheet.
fn column_number(letters: &str) -> Option<u32> {
    if letters.is_empty() || letters.len() > 3 {
        return None;
    }
    let mut number: u32 = 0;
    for byte in letters.bytes() {
        if !byte.is_ascii_alphabetic() {
            return None;
        }
        number = number * 26 + u32::from(byte.to_ascii_uppercase() - b'A') + 1;
    }
    (number <= MAX_COLUMNS).then(|| number - 1)
}

/// The cell `cell` at `row` and `column`; `None` if it holds nothing and
/// has no style.
fn read_cell(
    cell: &Element,
    row: u32,
    column: u32,
    context: &SheetContext<'_>,
    styles: &mut Styles,
    masters: &mut HashMap<String, (String, u32, u32)>,
) -> Option<ImportCell> {
    let xf = plain(cell, "s")
        .and_then(|style| style.parse::<usize>().ok())
        .unwrap_or(0);
    let (style, data_style) = styles.style(xf);
    let kind = styles.number_kind(xf);
    let raw = child(cell, "v").map(text_of);
    let value = match plain(cell, "t").unwrap_or("n") {
        "s" => raw
            .and_then(|index| index.trim().parse::<usize>().ok())
            .and_then(|index| context.shared.get(index))
            .map_or(CellValue::Empty, |text| CellValue::Text(text.clone())),
        "inlineStr" => {
            let mut text = String::new();
            if let Some(inline) = child(cell, "is") {
                rich_text(inline, &mut text, 0);
            }
            CellValue::Text(text)
        }
        "str" => CellValue::Text(cut(raw.unwrap_or_default())),
        "b" => CellValue::Boolean(raw.as_deref().map(str::trim) == Some("1")),
        "e" => CellValue::Error(cut(raw.unwrap_or_default())),
        // A date as ISO 8601 writes it, if it reads as one.
        "d" => raw.map_or(CellValue::Empty, |date| {
            let date = date.trim().trim_end_matches('Z');
            if data_style::date_serial(date, context.null_date).is_some() {
                CellValue::Date(date.to_owned())
            } else {
                CellValue::Text(cut(date.to_owned()))
            }
        }),
        _ => match raw.and_then(|number| number.trim().parse::<f64>().ok()) {
            Some(number) if number.is_finite() => typed_number(number, kind, context.null_date),
            _ => CellValue::Empty,
        },
    };
    let formula = child(cell, "f").and_then(|f| {
        let text = text_of(f);
        let shared = plain(f, "t") == Some("shared");
        let (excel, down, across) = match (shared, plain(f, "si")) {
            (true, Some(index)) if text.trim().is_empty() => {
                let (master, master_row, master_column) = masters.get(index)?;
                (
                    master.clone(),
                    i64::from(row) - i64::from(*master_row),
                    i64::from(column) - i64::from(*master_column),
                )
            }
            // A master past the longest formula isn't kept for others.
            (true, Some(index)) if text.len() <= MAX_FORMULA => {
                masters.insert(index.to_owned(), (text.clone(), row, column));
                (text, 0, 0)
            }
            _ => (text, 0, 0),
        };
        // An array over many cells, and data tables, keep their values.
        let many = plain(f, "ref").is_some_and(|range| range.contains(':'));
        match plain(f, "t") {
            Some("array") if many => return None,
            Some("dataTable") => return None,
            _ => {}
        }
        if excel.trim().is_empty() || excel.len() > MAX_FORMULA {
            return None;
        }
        open_formula(&excel, context.excel_names, context.names, down, across)
    });
    if value == CellValue::Empty && formula.is_none() && style.is_none() {
        return None;
    }
    Some(ImportCell {
        row,
        column,
        value,
        formula,
        style,
        data_style,
    })
}

/// `text`, at most [`MAX_CELL_TEXT`] bytes.
fn cut(mut text: String) -> String {
    if text.len() > MAX_CELL_TEXT {
        let mut end = MAX_CELL_TEXT;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

/// The number `number` as a value of the kind its format shows: a date,
/// a time, a percentage, else a number.
fn typed_number(number: f64, kind: Option<FormatKind>, null_date: CivilDate) -> CellValue {
    match kind {
        Some(FormatKind::Date) => data_style::serial_text(number, null_date)
            .map_or(CellValue::Number(number), CellValue::Date),
        Some(FormatKind::Time) => {
            duration(number).map_or(CellValue::Number(number), CellValue::Time)
        }
        Some(FormatKind::Percentage) => CellValue::Percentage(number),
        _ => CellValue::Number(number),
    }
}

/// `days` as a duration a cell writes, its seconds' decimals kept to
/// the millisecond: `PT00H01M02.5S`.
fn duration(days: f64) -> Option<String> {
    let millis = days * 86_400_000.0;
    if !millis.is_finite() || millis.abs() > 1e15 {
        return None;
    }
    let rounded = millis.round();
    let fraction = rounded.abs() % 1000.0;
    if fraction == 0.0 {
        return data_style::duration_text(days);
    }
    // The whole seconds of its size written, then the decimals and sign.
    let whole = (rounded.abs() / 1000.0).trunc() / 86_400.0;
    let text = data_style::duration_text(whole)?;
    let digits = format!(
        "{:03}",
        u16::try_from(crate::numbers::whole(fraction)?).ok()?
    );
    let decimals = digits.trim_end_matches('0');
    let sign = if rounded < 0.0 { "-" } else { "" };
    Some(format!("{sign}{}.{decimals}S", text.strip_suffix('S')?))
}

/// A reference's part: a cell, a whole column or a whole row, each
/// coordinate from 0 with whether it is absolute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Cell {
        column: (u32, bool),
        row: (u32, bool),
    },
    Column((u32, bool)),
    Row((u32, bool)),
}

/// The Excel formula `excel` (no `=`) in OpenFormula (`of:=...`), its
/// relative references moved `down` rows and `across` columns (a shared
/// formula's other cells), the sheets `excel_names` called `names`.
/// `None` for one OpenFormula can't hold as written: structured and
/// external references, references across sheets (`Sheet1:Sheet3!A1`),
/// dynamic arrays (`@`, `_xlws.`), or a reference moved off the sheet.
pub(crate) fn open_formula(
    excel: &str,
    excel_names: &[String],
    names: &[String],
    down: i64,
    across: i64,
) -> Option<String> {
    let chars: Vec<char> = excel.chars().collect();
    let mut out = String::from("of:=");
    let mut at = 0;
    let mut braces: usize = 0;
    let moved = Move { down, across };
    while let Some(&c) = chars.get(at) {
        match c {
            '"' => {
                out.push('"');
                at += 1;
                loop {
                    let next = *chars.get(at)?;
                    out.push(next);
                    at += 1;
                    if next == '"' {
                        if chars.get(at) == Some(&'"') {
                            out.push('"');
                            at += 1;
                        } else {
                            break;
                        }
                    }
                }
            }
            '\'' => {
                let mut name = String::new();
                at += 1;
                loop {
                    let next = *chars.get(at)?;
                    at += 1;
                    if next == '\'' {
                        if chars.get(at) == Some(&'\'') {
                            name.push('\'');
                            at += 1;
                        } else {
                            break;
                        }
                    } else {
                        name.push(next);
                    }
                }
                if chars.get(at) != Some(&'!') || out.ends_with(':') {
                    return None;
                }
                let (parts, next) = reference(&chars, at + 1)??;
                push_reference(&mut out, Some(&name), parts, excel_names, names, moved)?;
                at = next;
            }
            '{' => {
                braces += 1;
                out.push('{');
                at += 1;
            }
            '}' => {
                braces = braces.checked_sub(1)?;
                out.push('}');
                at += 1;
            }
            ',' => {
                out.push(';');
                at += 1;
            }
            ';' if braces > 0 => {
                out.push('|');
                at += 1;
            }
            '#' => {
                let rest: String = chars[at..].iter().take(16).collect();
                let error = ERRORS
                    .iter()
                    .find(|error| rest.to_ascii_uppercase().starts_with(**error))?;
                out.push_str(error);
                at += error.chars().count();
            }
            c if c.is_alphanumeric() || c == '_' || c == '$' => {
                let start = at;
                while chars
                    .get(at)
                    .is_some_and(|next| next.is_alphanumeric() || matches!(next, '_' | '.' | '$'))
                {
                    at += 1;
                }
                let word: String = chars[start..at].iter().collect();
                if chars.get(at) == Some(&'!') {
                    if out.ends_with(':') {
                        return None;
                    }
                    let (parts, next) = reference(&chars, at + 1)??;
                    push_reference(&mut out, Some(&word), parts, excel_names, names, moved)?;
                    at = next;
                    continue;
                }
                if chars.get(at) != Some(&'(') {
                    match reference(&chars, start) {
                        // Looks like one, but isn't whole.
                        None => return None,
                        Some(Some((parts, next))) if next >= at => {
                            push_reference(&mut out, None, parts, excel_names, names, moved)?;
                            at = next;
                            continue;
                        }
                        Some(_) => {}
                    }
                }
                let upper = word.to_ascii_uppercase();
                // Lambda parameters, spills and `@` have no OpenFormula.
                if upper.starts_with("_XLPM.") {
                    return None;
                }
                if chars.get(at) == Some(&'(') {
                    match upper.strip_prefix("_XLFN.") {
                        Some(name)
                            if name.starts_with("_XLWS.")
                                || matches!(name, "SINGLE" | "ANCHORARRAY" | "LAMBDA" | "LET") =>
                        {
                            return None;
                        }
                        // OpenFormula's own since ODF 1.2.
                        Some(name) if OPEN_FORMULA_NAMES.contains(&name) => out.push_str(name),
                        Some(name) => {
                            out.push_str("COM.MICROSOFT.");
                            out.push_str(name);
                        }
                        None => out.push_str(&word),
                    }
                } else if upper == "TRUE" || upper == "FALSE" {
                    out.push_str(&upper);
                    out.push_str("()");
                } else {
                    out.push_str(&word);
                }
            }
            '[' | '@' | ';' => return None,
            _ => {
                out.push(c);
                at += 1;
            }
        }
    }
    (braces == 0).then_some(out)
}

/// Functions Excel marks `_xlfn.` that OpenFormula has by their names.
const OPEN_FORMULA_NAMES: [&str; 16] = [
    "IFNA",
    "XOR",
    "DAYS",
    "ISOWEEKNUM",
    "SHEET",
    "SHEETS",
    "ARABIC",
    "BASE",
    "DECIMAL",
    "BITAND",
    "BITOR",
    "BITXOR",
    "BITLSHIFT",
    "BITRSHIFT",
    "COMBINA",
    "PERMUTATIONA",
];

/// How far a shared formula's references move.
#[derive(Debug, Clone, Copy)]
struct Move {
    down: i64,
    across: i64,
}

/// A reference found: its parts (a range's two), and where what follows
/// starts.
type Found = ((Part, Option<Part>), usize);

/// The reference starting at `at` in `chars`: its parts and where what
/// follows starts. `Some(None)` if there is none there; `None` if what
/// is there starts like one but isn't one.
fn reference(chars: &[char], at: usize) -> Option<Option<Found>> {
    let Some((first, next)) = part(chars, at) else {
        return Some(None);
    };
    let follows = |next: usize| {
        chars
            .get(next)
            .is_none_or(|c| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '(' | '!')))
    };
    if chars.get(next) == Some(&':') {
        let Some((second, end)) = part(chars, next + 1) else {
            // `A:A` needs its second half; `A1:` is no reference.
            return match first {
                Part::Cell { .. } => None,
                _ => Some(None),
            };
        };
        let same = matches!(
            (first, second),
            (Part::Cell { .. }, Part::Cell { .. })
                | (Part::Column(_), Part::Column(_))
                | (Part::Row(_), Part::Row(_))
        );
        if !same || !follows(end) {
            return None;
        }
        return Some(Some(((first, Some(second)), end)));
    }
    match first {
        Part::Cell { .. } if follows(next) => Some(Some(((first, None), next))),
        _ => Some(None),
    }
}

/// The part of a reference at `at`: `$A$1`, `A`, `1`.
fn part(chars: &[char], at: usize) -> Option<(Part, usize)> {
    let mut at = at;
    let column_absolute = chars.get(at) == Some(&'$');
    if column_absolute {
        at += 1;
    }
    let letters_start = at;
    while chars.get(at).is_some_and(char::is_ascii_alphabetic) {
        at += 1;
    }
    let letters: String = chars[letters_start..at].iter().collect();
    let row_absolute = chars.get(at) == Some(&'$');
    let digits_start = if row_absolute { at + 1 } else { at };
    let mut end = digits_start;
    while chars.get(end).is_some_and(char::is_ascii_digit) {
        end += 1;
    }
    let digits: String = chars[digits_start..end].iter().collect();
    let row = || {
        digits
            .parse::<u32>()
            .ok()
            .and_then(|row| row.checked_sub(1))
            .filter(|row| *row < MAX_ROWS)
    };
    match (letters.is_empty(), digits.is_empty()) {
        (false, false) => Some((
            Part::Cell {
                column: (column_number(&letters)?, column_absolute),
                row: (row()?, row_absolute),
            },
            end,
        )),
        (false, true) if !row_absolute => Some((
            Part::Column((column_number(&letters)?, column_absolute)),
            at,
        )),
        (true, false) if !(column_absolute && row_absolute) => {
            // `$1` writes its `$` where a column's would be.
            let absolute = column_absolute || row_absolute;
            Some((Part::Row((row()?, absolute)), end))
        }
        _ => None,
    }
}

/// Adds the reference `parts` (on the sheet `sheet`, as Excel names it)
/// to `out` in OpenFormula, moved by `moved`.
fn push_reference(
    out: &mut String,
    sheet: Option<&str>,
    parts: (Part, Option<Part>),
    excel_names: &[String],
    names: &[String],
    moved: Move,
) -> Option<()> {
    out.push('[');
    match sheet {
        Some(sheet) => {
            let at = excel_names
                .iter()
                .position(|have| have.to_lowercase() == sheet.to_lowercase())?;
            let name = names.get(at)?;
            out.push('$');
            if name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                out.push_str(name);
            } else {
                out.push('\'');
                out.push_str(&name.replace('\'', "''"));
                out.push('\'');
            }
            out.push('.');
        }
        None => out.push('.'),
    }
    push_part(out, parts.0, moved)?;
    if let Some(second) = parts.1 {
        out.push_str(":.");
        push_part(out, second, moved)?;
    }
    out.push(']');
    Some(())
}

/// Adds `part`, moved by `moved`, to `out`: `$A1`, `A`, `$3`.
fn push_part(out: &mut String, part: Part, moved: Move) -> Option<()> {
    let shift = |(at, absolute): (u32, bool), by: i64, most: u32| -> Option<u32> {
        if absolute {
            return Some(at);
        }
        let moved = i64::from(at).checked_add(by)?;
        u32::try_from(moved).ok().filter(|moved| *moved < most)
    };
    let dollar = |out: &mut String, absolute: bool| {
        if absolute {
            out.push('$');
        }
    };
    match part {
        Part::Cell { column, row } => {
            dollar(out, column.1);
            out.push_str(&crate::formula::column_letters(shift(
                column,
                moved.across,
                MAX_COLUMNS,
            )?));
            dollar(out, row.1);
            out.push_str(&(u64::from(shift(row, moved.down, MAX_ROWS)?) + 1).to_string());
        }
        Part::Column(column) => {
            dollar(out, column.1);
            out.push_str(&crate::formula::column_letters(shift(
                column,
                moved.across,
                MAX_COLUMNS,
            )?));
        }
        Part::Row(row) => {
            dollar(out, row.1);
            out.push_str(&(u64::from(shift(row, moved.down, MAX_ROWS)?) + 1).to_string());
        }
    }
    Some(())
}

/// `content.xml` for `workbook`: its styles, and each sheet's columns
/// and the rows of their own, its cells written later.
fn skeleton(workbook: &Workbook, limits: &Limits) -> Result<String, OdfError> {
    let mut content = XmlDocument::parse(crate::spreadsheet::BLANK_CONTENT, "content.xml", limits)?;
    let prefixes = Prefixes {
        style: STYLE.to_owned(),
        fo: "fo".to_owned(),
        text: "text".to_owned(),
        table: TABLE.to_owned(),
    };
    let data_prefixes = DataPrefixes {
        number: "number".to_owned(),
        style: STYLE.to_owned(),
        fo: "fo".to_owned(),
    };
    let mut automatic: Vec<Node> = Vec::new();
    for (name, format) in &workbook.number_formats {
        automatic.push(Node::Element(data_style::data_style_element(
            &data_prefixes,
            name,
            format,
        )));
    }
    for (name, format) in &workbook.cell_styles {
        automatic.push(Node::Element(style_writer::cell_style(
            &prefixes, name, None, None, format,
        )));
    }
    let mut column_styles: HashMap<String, String> = HashMap::new();
    let mut row_styles: HashMap<String, String> = HashMap::new();
    let mut tables: Vec<Node> = Vec::new();
    for sheet in &workbook.sheets {
        let mut table = new_element(TABLE, namespace::TABLE, "table");
        add_attribute(&mut table, TABLE, namespace::TABLE, "name", &sheet.name);
        // Columns, in order, gaps between them plain.
        let mut next: u32 = 0;
        let mut runs: Vec<&ColumnRun> = sheet.columns.iter().collect();
        runs.sort_by_key(|run| run.first);
        for run in runs {
            if run.first < next {
                continue;
            }
            if run.first > next {
                table
                    .children
                    .push(Node::Element(column(None, run.first - next, false, None)));
            }
            let style = run.width.as_ref().map(|width| {
                style_name(&mut column_styles, width, "co", |name| {
                    automatic.push(Node::Element(style_writer::column_style(
                        &prefixes, name, None, width,
                    )));
                })
            });
            table.children.push(Node::Element(column(
                style.as_deref(),
                run.last - run.first + 1,
                run.hidden,
                run.style.as_deref(),
            )));
            next = run.last + 1;
        }
        if table.children.is_empty() {
            table
                .children
                .push(Node::Element(column(None, 1, false, None)));
        }
        // Rows of their own, in order, gaps between them empty.
        let mut next: u32 = 0;
        let mut rows: Vec<&RowInfo> = sheet.rows.iter().collect();
        rows.sort_by_key(|row| row.row);
        for info in rows {
            if info.row < next {
                continue;
            }
            if info.row > next {
                table
                    .children
                    .push(Node::Element(row(None, info.row - next, false, None)));
            }
            let style = info.height.as_ref().map(|height| {
                style_name(&mut row_styles, height, "ro", |name| {
                    automatic.push(Node::Element(style_writer::row_style(
                        &prefixes,
                        name,
                        None,
                        Some(height),
                    )));
                })
            });
            table.children.push(Node::Element(row(
                style.as_deref(),
                1,
                info.hidden,
                info.style.as_deref(),
            )));
            next = info.row + 1;
        }
        if next == 0 {
            table
                .children
                .push(Node::Element(row(None, 1, false, None)));
        }
        tables.push(Node::Element(table));
    }
    let root = &mut content.root;
    for each in root.elements_mut() {
        if each.is(namespace::OFFICE, "automatic-styles") {
            each.children = std::mem::take(&mut automatic);
        }
        if each.is(namespace::OFFICE, "body") {
            for body in each.elements_mut() {
                if body.is(namespace::OFFICE, "spreadsheet") {
                    body.children
                        .retain(|node| !matches!(node, Node::Element(table) if table.is(namespace::TABLE, "table")));
                    body.children.append(&mut tables);
                }
            }
        }
    }
    content.to_xml()
}

/// The name of the style of `key` among `styles` (`co1`), made by
/// `make` if new.
fn style_name(
    styles: &mut HashMap<String, String>,
    key: &str,
    prefix: &str,
    make: impl FnOnce(&str),
) -> String {
    if let Some(name) = styles.get(key) {
        return name.clone();
    }
    let name = format!("{prefix}{}", styles.len() + 1);
    make(&name);
    styles.insert(key.to_owned(), name.clone());
    name
}

/// An element `local` in `uri`, written with `prefix`.
fn new_element(prefix: &str, uri: &str, local: &str) -> Element {
    Element {
        name: element::qualified(prefix, local),
        namespace: Some(Arc::from(uri)),
        attributes: Vec::new(),
        children: Vec::new(),
    }
}

/// Adds the attribute `local` in `uri`, written with `prefix`.
fn add_attribute(element: &mut Element, prefix: &str, uri: &str, local: &str, value: &str) {
    element.attributes.push(Attribute {
        name: element::qualified(prefix, local),
        namespace: Some(Arc::from(uri)),
        value: value.to_owned(),
    });
}

/// A `table:table-column` standing for `repeat` columns.
fn column(style: Option<&str>, repeat: u32, hidden: bool, cell_style: Option<&str>) -> Element {
    let mut column = new_element(TABLE, namespace::TABLE, "table-column");
    band_attributes(
        &mut column,
        style,
        repeat,
        hidden,
        "number-columns-repeated",
    );
    if let Some(cell_style) = cell_style {
        add_attribute(
            &mut column,
            TABLE,
            namespace::TABLE,
            "default-cell-style-name",
            cell_style,
        );
    }
    column
}

/// A `table:table-row` standing for `repeat` rows, holding one empty
/// cell.
fn row(style: Option<&str>, repeat: u32, hidden: bool, cell_style: Option<&str>) -> Element {
    let mut row = new_element(TABLE, namespace::TABLE, "table-row");
    band_attributes(&mut row, style, repeat, hidden, "number-rows-repeated");
    if let Some(cell_style) = cell_style {
        add_attribute(
            &mut row,
            TABLE,
            namespace::TABLE,
            "default-cell-style-name",
            cell_style,
        );
    }
    row.children.push(Node::Element(new_element(
        TABLE,
        namespace::TABLE,
        "table-cell",
    )));
    row
}

/// A row's or column's style, repeat and visibility.
fn band_attributes(
    band: &mut Element,
    style: Option<&str>,
    repeat: u32,
    hidden: bool,
    repeat_name: &str,
) {
    if let Some(style) = style {
        add_attribute(band, TABLE, namespace::TABLE, "style-name", style);
    }
    if repeat > 1 {
        add_attribute(
            band,
            TABLE,
            namespace::TABLE,
            repeat_name,
            &repeat.to_string(),
        );
    }
    if hidden {
        add_attribute(band, TABLE, namespace::TABLE, "visibility", "collapse");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Vec<String> {
        vec!["Sheet1".to_owned(), "My data".to_owned()]
    }

    fn formula(excel: &str) -> Option<String> {
        open_formula(excel, &names(), &names(), 0, 0)
    }

    #[test]
    fn formulas_become_open_formula() {
        let cases = [
            ("SUM(A1:B2,$C$3)", Some("of:=SUM([.A1:.B2];[.$C$3])")),
            ("'My data'!A1&\";x\"", Some("of:=[$'My data'.A1]&\";x\"")),
            ("Sheet1!A1:B2", Some("of:=[$Sheet1.A1:.B2]")),
            ("SUM(A:A)+SUM(3:5)", Some("of:=SUM([.A:.A])+SUM([.3:.5])")),
            ("IF(TRUE,1,0)", Some("of:=IF(TRUE();1;0)")),
            ("LOG10(100)", Some("of:=LOG10(100)")),
            (
                "_xlfn.CONCAT(\"a\",\"b\")",
                Some("of:=COM.MICROSOFT.CONCAT(\"a\";\"b\")"),
            ),
            ("SUM({1,2;3,4})", Some("of:=SUM({1;2|3;4})")),
            ("1.5E+3*Rate", Some("of:=1.5E+3*Rate")),
            ("#REF!+1", Some("of:=#REF!+1")),
            ("Table1[Col]", None),
            ("[1]Sheet1!A1", None),
            ("Sheet1:Sheet2!A1", None),
            ("Missing!A1", None),
            ("_xlfn._xlws.SORT(A1:A3)", None),
            ("@A1", None),
            ("SUM($1:$3)", Some("of:=SUM([.$1:.$3])")),
            ("Übersicht!A1", None),
            ("_xlfn.IFNA(A1,0)", Some("of:=IFNA([.A1];0)")),
            ("_xlfn.SINGLE(A1:A3)", None),
            ("_xlfn.LAMBDA(_xlpm.x,_xlpm.x+1)(2)", None),
            ("TAX2024*2", Some("of:=[.TAX2024]*2")),
            ("TAXES2024*2", Some("of:=TAXES2024*2")),
        ];
        for (excel, expected) in cases {
            assert_eq!(formula(excel).as_deref(), expected, "{excel}");
        }
    }

    #[test]
    fn shared_formulas_move_their_relative_references() {
        assert_eq!(
            open_formula("A1*$B$1+B$2", &names(), &names(), 2, 1).as_deref(),
            Some("of:=[.B3]*[.$B$1]+[.C$2]")
        );
        assert_eq!(open_formula("A1", &names(), &names(), -1, 0), None);
    }

    #[test]
    fn durations_keep_their_decimals() {
        assert_eq!(duration(62.5 / 86_400.0).as_deref(), Some("PT00H01M02.5S"));
        assert_eq!(duration(0.5).as_deref(), Some("PT12H00M00S"));
        assert_eq!(duration(f64::NAN), None);
        assert_eq!(duration(-0.5 / 86_400.0).as_deref(), Some("-PT00H00M00.5S"));
    }

    #[test]
    fn sheet_names_are_made_ones_a_spreadsheet_takes() {
        let names = sheet_names(&[
            "Data".to_owned(),
            "DATA".to_owned(),
            "a/b".to_owned(),
            "".to_owned(),
        ]);
        assert_eq!(names, ["Data", "Sheet2_2", "ab", "Sheet4"]);
    }
}
