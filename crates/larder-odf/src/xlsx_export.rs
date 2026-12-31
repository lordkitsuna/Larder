//! Spreadsheets saved as Excel workbooks, `.xlsx`, and sheets as CSV
//! (D-105). The workbook is SpreadsheetML written by Larder: values,
//! formulas (in Excel's syntax, with the results last worked out), cell
//! styles (fonts, fills, borders, alignment, number formats), merges,
//! column widths, row heights, hidden rows and columns, and frozen panes.
//!
//! Writing to a `String` can't fail: the results of `write!` are dropped.

use std::collections::HashMap;
use std::fmt::Write;
use std::ops::Range;

use crate::Align;
use crate::Band;
use crate::Cell;
use crate::CellFormat;
use crate::CellValue;
use crate::FormatKind;
use crate::FormatPart;
use crate::MAX_COLUMNS;
use crate::MAX_ROWS;
use crate::NumberFormat;
use crate::Sheet;
use crate::Span;
use crate::Spreadsheet;
use crate::VerticalAlign;
use crate::data_style;
use crate::data_style::Compare;
use crate::data_style::Denominator;
use crate::formula;
use crate::formula_text;
use crate::html;
use crate::is_xml_char;
use crate::numbers::CivilDate;
use crate::package::ZipPart;
use crate::style_sheet::points;

/// The most a workbook's XML parts hold together.
pub const MAX_XLSX_XML: usize = 128 << 20;

/// The most bytes of CSV one sheet makes.
pub const MAX_CSV: usize = 64 << 20;

/// The most characters Excel keeps in a cell.
const MAX_EXCEL_TEXT: usize = 32_767;

/// The most characters of a sheet's name in Excel.
const MAX_EXCEL_SHEET_NAME: usize = 31;

/// The first number of a number format a workbook defines itself.
const FIRST_CUSTOM_FORMAT: usize = 164;

/// The day Excel's serial numbers count from, as LibreOffice's do.
const EXCEL_NULL_DATE: CivilDate = CivilDate {
    year: 1899,
    month: 12,
    day: 30,
};

/// The errors Excel knows.
const EXCEL_ERRORS: [&str; 7] = [
    "#NULL!", "#DIV/0!", "#VALUE!", "#REF!", "#NAME?", "#NUM!", "#N/A",
];

impl Spreadsheet {
    /// The spreadsheet as an Excel workbook. `None` if its XML would be
    /// larger than [`MAX_XLSX_XML`].
    pub fn to_xlsx(&self) -> Option<Vec<u8>> {
        self.xlsx_within(MAX_XLSX_XML)
    }

    /// As [`Spreadsheet::to_xlsx`], within `limit` bytes of XML.
    fn xlsx_within(&self, limit: usize) -> Option<Vec<u8>> {
        let mut book = Book::new(self, limit);
        let names = excel_sheet_names(self);
        let mut sheets = Vec::new();
        for (index, sheet) in self.sheets().enumerate() {
            let xml = book.sheet_xml(index, sheet, &names)?;
            book.written = book.written.saturating_add(xml.len());
            sheets.push(xml);
        }
        let styles = book.styles_xml();
        let strings = book.strings_xml();
        let workbook = workbook_xml(&names);
        let relationships = workbook_relationships(names.len());
        let content_types = content_types(names.len());
        let package_relationships = PACKAGE_RELATIONSHIPS.to_owned();
        let total = sheets.iter().map(String::len).sum::<usize>()
            + styles.len()
            + strings.len()
            + workbook.len()
            + relationships.len()
            + content_types.len();
        if total > limit {
            return None;
        }
        let sheet_paths: Vec<String> = (1..=sheets.len())
            .map(|n| format!("xl/worksheets/sheet{n}.xml"))
            .collect();
        let mut parts = vec![
            ZipPart {
                path: "[Content_Types].xml",
                data: content_types.as_bytes(),
            },
            ZipPart {
                path: "_rels/.rels",
                data: package_relationships.as_bytes(),
            },
            ZipPart {
                path: "xl/workbook.xml",
                data: workbook.as_bytes(),
            },
            ZipPart {
                path: "xl/_rels/workbook.xml.rels",
                data: relationships.as_bytes(),
            },
            ZipPart {
                path: "xl/styles.xml",
                data: styles.as_bytes(),
            },
            ZipPart {
                path: "xl/sharedStrings.xml",
                data: strings.as_bytes(),
            },
        ];
        for (path, xml) in sheet_paths.iter().zip(&sheets) {
            parts.push(ZipPart {
                path,
                data: xml.as_bytes(),
            });
        }
        crate::package::zip_parts(&parts).ok()
    }

    /// The name of the CSV of sheet `sheet`, for a file named `stem`:
    /// "stem.csv", or "stem - sheet.csv" for one sheet of several (its
    /// name without slashes or control characters). `None` for no such
    /// sheet.
    #[must_use]
    pub fn csv_name(&self, stem: &str, sheet: usize) -> Option<String> {
        let name = self.sheets().nth(sheet)?.name();
        if self.sheets().nth(1).is_none() {
            return Some(format!("{stem}.csv"));
        }
        let name: String = name
            .chars()
            .filter(|c| !matches!(c, '/' | '\\') && !c.is_control())
            .collect();
        Some(format!("{stem} - {name}.csv"))
    }

    /// The sheet `sheet` as CSV (RFC 4180): each cell's text as shown,
    /// up to the last row and column holding something. `None` for no
    /// such sheet, or past [`MAX_CSV`].
    pub fn to_csv(&self, sheet: usize) -> Option<String> {
        csv_within(self.sheets().nth(sheet)?, MAX_CSV)
    }
}

/// `sheet` as CSV, within `limit` bytes.
fn csv_within(sheet: &Sheet, limit: usize) -> Option<String> {
    let used = sheet.used();
    let mut out = String::new();
    let mut next_row: u32 = 0;
    let mut over = false;
    sheet.for_each_row_run(&mut |rows, _, cells| {
        if over || rows.start >= used.rows {
            return;
        }
        // Fields before `column` are written; each but the first
        // follows a comma.
        let mut line = String::new();
        let mut column: u32 = 0;
        for (columns, cell) in &cells {
            for at in columns.start..columns.end.min(used.columns) {
                while column < at {
                    if column > 0 {
                        line.push(',');
                    }
                    column += 1;
                }
                if at > 0 {
                    line.push(',');
                }
                if !cell.covered {
                    push_csv_field(&mut line, &cell.text);
                }
                column = at + 1;
                // A long text repeated across many columns stops here.
                if out.len().saturating_add(line.len()) > limit {
                    over = true;
                    return;
                }
            }
        }
        while column < used.columns {
            if column > 0 {
                line.push(',');
            }
            column += 1;
        }
        let blank = ",".repeat(usize::try_from(used.columns.saturating_sub(1)).unwrap_or(0));
        for row in rows.start..rows.end.min(used.rows) {
            while next_row < row {
                out.push_str(&blank);
                out.push_str("\r\n");
                next_row += 1;
                if out.len() > limit {
                    over = true;
                    return;
                }
            }
            out.push_str(&line);
            out.push_str("\r\n");
            next_row = row + 1;
            if out.len() > limit {
                over = true;
                return;
            }
        }
    });
    (!over).then_some(out)
}

/// Adds `text` to `line` as a CSV field, quoted if it must be.
fn push_csv_field(line: &mut String, text: &str) {
    if text.contains([',', '"', '\n', '\r']) {
        line.push('"');
        line.push_str(&text.replace('"', "\"\""));
        line.push('"');
    } else {
        line.push_str(text);
    }
}

/// The names the workbook gives the sheets: Excel's 31 characters at
/// most, none twice (ignoring case).
fn excel_sheet_names(spreadsheet: &Spreadsheet) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (index, sheet) in spreadsheet.sheets().enumerate() {
        let cut: String = sheet
            .name()
            .chars()
            .filter(|c| !matches!(c, '[' | ']' | ':' | '*' | '?' | '/' | '\\'))
            .take(MAX_EXCEL_SHEET_NAME)
            .collect();
        let mut name = if cut.trim().is_empty() {
            format!("Sheet{}", index + 1)
        } else {
            cut
        };
        let mut n = 1;
        while names
            .iter()
            .any(|taken| taken.to_lowercase() == name.to_lowercase())
        {
            let suffix = format!(" ({n})");
            let room = MAX_EXCEL_SHEET_NAME - suffix.chars().count();
            name = name.chars().take(room).collect::<String>() + &suffix;
            n += 1;
        }
        names.push(name);
    }
    names
}

/// The workbook being written: its styles and strings, collected as the
/// sheets are.
struct Book<'s> {
    /// What is written.
    spreadsheet: &'s Spreadsheet,
    /// The most bytes of XML in all.
    limit: usize,
    /// Bytes of the sheets written so far.
    written: usize,
    /// Each cell style (by name), with the format used if it has none
    /// Excel can write, to its `xf`.
    xf_of: HashMap<(Option<String>, Option<&'static str>), usize>,
    /// The `<xf>` elements of `cellXfs`, in order.
    xfs: Vec<String>,
    /// The `<font>` elements, in order.
    fonts: Vec<String>,
    /// The `<fill>` elements, in order; the first two are Excel's own.
    fills: Vec<String>,
    /// The `<border>` elements, in order; the first is none.
    borders: Vec<String>,
    /// Format codes past the built-in ones, in order.
    formats: Vec<String>,
    /// The shared strings, in order, and where each is.
    strings: Vec<String>,
    string_at: HashMap<String, usize>,
    /// The bytes of the shared strings.
    string_bytes: usize,
}

impl<'s> Book<'s> {
    /// A workbook of `spreadsheet`, within `limit` bytes of XML.
    fn new(spreadsheet: &'s Spreadsheet, limit: usize) -> Self {
        let mut book = Self {
            spreadsheet,
            limit,
            written: 0,
            xf_of: HashMap::new(),
            xfs: Vec::new(),
            fonts: Vec::new(),
            fills: vec![
                "<fill><patternFill patternType=\"none\"/></fill>".to_owned(),
                "<fill><patternFill patternType=\"gray125\"/></fill>".to_owned(),
            ],
            borders: vec!["<border><left/><right/><top/><bottom/><diagonal/></border>".to_owned()],
            formats: Vec::new(),
            strings: Vec::new(),
            string_at: HashMap::new(),
            string_bytes: 0,
        };
        // The default cell style is xf 0.
        book.xf(None, None);
        book
    }

    /// The `xf` of the cell style `style`, added if new; `fallback` is
    /// the format code if the style has none Excel can write.
    fn xf(&mut self, style: Option<&str>, fallback: Option<&'static str>) -> usize {
        let key = (style.map(str::to_owned), fallback);
        if let Some(xf) = self.xf_of.get(&key) {
            return *xf;
        }
        let format = self.spreadsheet.style_sheet().cell_format(style);
        let font = index_of(&mut self.fonts, font_xml(&format));
        let fill = match format.cell.background.as_deref().and_then(argb) {
            Some(color) => index_of(
                &mut self.fills,
                format!(
                    "<fill><patternFill patternType=\"solid\"><fgColor rgb=\"{color}\"/><bgColor indexed=\"64\"/></patternFill></fill>"
                ),
            ),
            None => 0,
        };
        let border = index_of(&mut self.borders, border_xml(&format));
        let number = format
            .cell
            .data_style
            .as_deref()
            .and_then(|name| self.spreadsheet.data_styles().get(name))
            .and_then(|number| excel_code(number, self.spreadsheet.data_styles()))
            .or_else(|| fallback.map(str::to_owned))
            .map_or(0, |code| {
                FIRST_CUSTOM_FORMAT + index_of(&mut self.formats, code)
            });
        let alignment = alignment_xml(&format);
        let mut xf = format!(
            "<xf numFmtId=\"{number}\" fontId=\"{font}\" fillId=\"{fill}\" borderId=\"{border}\" xfId=\"0\""
        );
        for (used, attribute) in [
            (number != 0, "applyNumberFormat"),
            (font != 0, "applyFont"),
            (fill != 0, "applyFill"),
            (border != 0, "applyBorder"),
            (!alignment.is_empty(), "applyAlignment"),
        ] {
            if used {
                // Writing to a String can't fail.
                let _ = write!(xf, " {attribute}=\"1\"");
            }
        }
        if alignment.is_empty() {
            xf.push_str("/>");
        } else {
            let _ = write!(xf, ">{alignment}</xf>");
        }
        let index = index_of(&mut self.xfs, xf);
        self.xf_of.insert(key, index);
        index
    }

    /// The worksheet XML of `sheet`, the `index`th; `None` past the limit.
    fn sheet_xml(&mut self, index: usize, sheet: &Sheet, names: &[String]) -> Option<String> {
        let used = sheet.used();
        let styles = self.spreadsheet.style_sheet();
        let column_styles = sheet.column_cell_styles();
        let column_style = |column: u32| {
            column_styles
                .iter()
                .find(|(columns, _)| columns.contains(&column))
                .and_then(|(_, style)| style.clone())
        };
        let originals: Vec<&str> = self.spreadsheet.sheets().map(Sheet::name).collect();
        let mut rows_xml = String::new();
        let mut merges: Vec<String> = Vec::new();
        let mut over = false;
        let limit = self.limit;
        sheet.for_each_row_run(
            &mut |rows: Range<u32>, band: Band, cells: Vec<(Range<u32>, Cell)>| {
                if over || rows.start >= used.rows {
                    return;
                }
                let height = styles.row_height(band.style.as_deref());
                let custom_height = height
                    .height
                    .as_deref()
                    .filter(|_| height.fits_contents != Some(true))
                    .and_then(points)
                    .filter(|height| height.is_finite() && *height > 0.0 && *height <= 409.0);
                // Each run of cells once, for each row and column it
                // repeats over.
                let mut cells_xml: Vec<(Range<u32>, String)> = Vec::new();
                for (columns, cell) in &cells {
                    if cell.covered {
                        continue;
                    }
                    let style = cell
                        .style
                        .clone()
                        .or_else(|| band.cell_style.clone())
                        .or_else(|| column_style(columns.start));
                    let holds = cell.value != CellValue::Empty || cell.formula.is_some();
                    if !holds && style.is_none() && cell.span == Span::ONE {
                        continue;
                    }
                    let xf = self.xf(style.as_deref(), fallback_code(&cell.value));
                    if !holds && xf == 0 && cell.span == Span::ONE {
                        continue;
                    }
                    let columns = columns.start..columns.end.min(used.columns.max(1));
                    if !columns.is_empty() {
                        cells_xml.push((columns, self.cell_body(cell, xf, names, &originals)));
                    }
                }
                if cells_xml.is_empty() && custom_height.is_none() && !band.hidden {
                    return;
                }
                for row in rows.start..rows.end.min(used.rows) {
                    let _ = write!(rows_xml, "<row r=\"{}\"", u64::from(row) + 1);
                    if let Some(height) = custom_height {
                        let _ = write!(rows_xml, " ht=\"{height:.2}\" customHeight=\"1\"");
                    }
                    if band.hidden {
                        rows_xml.push_str(" hidden=\"1\"");
                    }
                    rows_xml.push('>');
                    for (columns, body) in &cells_xml {
                        for column in columns.clone() {
                            let _ = write!(
                                rows_xml,
                                "<c r=\"{}{}\"{body}",
                                formula::column_letters(column),
                                u64::from(row) + 1
                            );
                            if rows_xml.len() + self.string_bytes + self.written > limit {
                                over = true;
                                return;
                            }
                        }
                    }
                    rows_xml.push_str("</row>");
                }
                for (columns, cell) in &cells {
                    if cell.covered || cell.span == Span::ONE {
                        continue;
                    }
                    // A merge repeated steps over itself: merges never
                    // overlap, which Excel would repair.
                    let rows_step = usize::try_from(cell.span.rows).unwrap_or(usize::MAX);
                    let columns_step = usize::try_from(cell.span.columns).unwrap_or(usize::MAX);
                    for row in (rows.start..rows.end.min(used.rows)).step_by(rows_step) {
                        for column in columns.clone().step_by(columns_step) {
                            merges.push(format!(
                                "{}{}:{}{}",
                                formula::column_letters(column),
                                u64::from(row) + 1,
                                formula::column_letters(
                                    column
                                        .saturating_add(cell.span.columns - 1)
                                        .min(MAX_COLUMNS - 1)
                                ),
                                u64::from(row.saturating_add(cell.span.rows - 1).min(MAX_ROWS - 1))
                                    + 1
                            ));
                            if merges.len() > crate::MAX_MERGES_LISTED {
                                over = true;
                                return;
                            }
                        }
                    }
                }
            },
        );
        if over {
            return None;
        }
        let mut out = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
             <worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
             xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">",
        );
        out.push_str(&sheet_view(self.spreadsheet, index));
        out.push_str("<sheetFormatPr defaultRowHeight=\"12.8\"/>");
        out.push_str(&self.columns_xml(sheet));
        out.push_str("<sheetData>");
        out.push_str(&rows_xml);
        out.push_str("</sheetData>");
        if !merges.is_empty() {
            let _ = write!(out, "<mergeCells count=\"{}\">", merges.len());
            for merge in &merges {
                let _ = write!(out, "<mergeCell ref=\"{merge}\"/>");
            }
            out.push_str("</mergeCells>");
        }
        out.push_str("</worksheet>");
        Some(out)
    }

    /// The `<cols>` of `sheet`: widths, hidden columns and column styles.
    fn columns_xml(&mut self, sheet: &Sheet) -> String {
        let styles = self.spreadsheet.style_sheet();
        let mut out = String::new();
        for (columns, band) in sheet.column_runs() {
            let width = styles
                .column_width(band.style.as_deref())
                .as_deref()
                .and_then(points)
                .filter(|width| width.is_finite() && *width > 0.0)
                .map(|width| (width * 96.0 / 72.0 / 7.0).min(255.0));
            let xf = band
                .cell_style
                .as_deref()
                .map_or(0, |style| self.xf(Some(style), None));
            if width.is_none() && xf == 0 && !band.hidden {
                continue;
            }
            let _ = write!(
                out,
                "<col min=\"{}\" max=\"{}\"",
                u64::from(columns.start) + 1,
                u64::from(columns.end)
            );
            if let Some(width) = width {
                let _ = write!(out, " width=\"{width:.2}\" customWidth=\"1\"");
            }
            if xf != 0 {
                let _ = write!(out, " style=\"{xf}\"");
            }
            if band.hidden {
                out.push_str(" hidden=\"1\"");
            }
            out.push_str("/>");
        }
        if out.is_empty() {
            out
        } else {
            format!("<cols>{out}</cols>")
        }
    }

    /// `xl/styles.xml`.
    fn styles_xml(&self) -> String {
        let mut out = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
             <styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">",
        );
        if !self.formats.is_empty() {
            let _ = write!(out, "<numFmts count=\"{}\">", self.formats.len());
            for (at, code) in self.formats.iter().enumerate() {
                out.push_str("<numFmt numFmtId=\"");
                let _ = write!(out, "{}", FIRST_CUSTOM_FORMAT + at);
                out.push_str("\" formatCode=\"");
                html::escape(&mut out, code);
                out.push_str("\"/>");
            }
            out.push_str("</numFmts>");
        }
        for (tag, items) in [
            ("fonts", &self.fonts),
            ("fills", &self.fills),
            ("borders", &self.borders),
        ] {
            let _ = write!(out, "<{tag} count=\"{}\">", items.len());
            for item in items {
                out.push_str(item);
            }
            let _ = write!(out, "</{tag}>");
        }
        out.push_str(
            "<cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>",
        );
        let _ = write!(out, "<cellXfs count=\"{}\">", self.xfs.len());
        for xf in &self.xfs {
            out.push_str(xf);
        }
        out.push_str("</cellXfs><cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>");
        out
    }
}

/// The format code a value of `value`'s kind is shown with when its
/// style has none Excel can write: dates and times, which would else
/// show as numbers.
fn fallback_code(value: &CellValue) -> Option<&'static str> {
    match value {
        CellValue::Date(date) if date.contains('T') => Some("yyyy\\-mm\\-dd\\ hh:mm:ss"),
        CellValue::Date(_) => Some("yyyy\\-mm\\-dd"),
        CellValue::Time(_) => Some("[h]:mm:ss"),
        _ => None,
    }
}

/// Where `item` is in `items`, added at the end if new.
fn index_of(items: &mut Vec<String>, item: String) -> usize {
    match items.iter().position(|have| *have == item) {
        Some(at) => at,
        None => {
            items.push(item);
            items.len() - 1
        }
    }
}

impl Book<'_> {
    /// Where `text` is among the shared strings, added if new. Only
    /// characters XML allows, at most Excel's [`MAX_EXCEL_TEXT`].
    fn string(&mut self, text: &str) -> usize {
        let kept: String = text
            .chars()
            .filter(|c| is_xml_char(*c))
            .take(MAX_EXCEL_TEXT)
            .collect();
        if let Some(at) = self.string_at.get(&kept) {
            return *at;
        }
        self.string_bytes = self
            .string_bytes
            .saturating_add(kept.len().saturating_mul(6).saturating_add(32));
        self.strings.push(kept.clone());
        self.string_at.insert(kept, self.strings.len() - 1);
        self.strings.len() - 1
    }

    /// `xl/sharedStrings.xml`.
    fn strings_xml(&self) -> String {
        let mut out = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
             <sst xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"",
        );
        let _ = write!(
            out,
            " count=\"{0}\" uniqueCount=\"{0}\">",
            self.strings.len()
        );
        for text in &self.strings {
            out.push_str("<si><t xml:space=\"preserve\">");
            html::escape(&mut out, text);
            out.push_str("</t></si>");
        }
        out.push_str("</sst>");
        out
    }

    /// A cell's attributes past its reference and its content, closed:
    /// ` s="2" t="b"><v>1</v></c>`. Its formula in Excel's syntax, with the
    /// sheet names `names` for the spreadsheet's `originals`.
    fn cell_body(
        &mut self,
        cell: &Cell,
        xf: usize,
        names: &[String],
        originals: &[&str],
    ) -> String {
        let mut out = String::new();
        if xf != 0 {
            let _ = write!(out, " s=\"{xf}\"");
        }
        let formula = cell
            .formula
            .as_deref()
            .and_then(|stored| excel_formula(stored, names, originals));
        let text = |out: &mut String, text: &str| {
            let kept: String = text
                .chars()
                .filter(|c| is_xml_char(*c))
                .take(MAX_EXCEL_TEXT)
                .collect();
            html::escape(out, &kept);
        };
        let number = match &cell.value {
            CellValue::Number(n) | CellValue::Percentage(n) => Some(*n),
            CellValue::Currency { amount, .. } => Some(*amount),
            CellValue::Date(date) => data_style::date_serial(date, EXCEL_NULL_DATE),
            CellValue::Time(time) => data_style::duration_days(time),
            _ => None,
        }
        .filter(|n| n.is_finite());
        let formula_xml = |out: &mut String| {
            if let Some(formula) = &formula {
                out.push_str("<f>");
                html::escape(out, formula);
                out.push_str("</f>");
            }
        };
        match (&cell.value, number) {
            (_, Some(n)) => {
                out.push('>');
                formula_xml(&mut out);
                let _ = write!(out, "<v>{n}</v>");
            }
            (CellValue::Boolean(b), _) => {
                out.push_str(" t=\"b\">");
                formula_xml(&mut out);
                let _ = write!(out, "<v>{}</v>", u8::from(*b));
            }
            // Errors are kept as text (D-095): a formula's is Excel's error.
            (CellValue::Error(error), _) | (CellValue::Text(error), _)
                if EXCEL_ERRORS.contains(&error.as_str())
                    && (formula.is_some() || matches!(cell.value, CellValue::Error(_))) =>
            {
                out.push_str(" t=\"e\">");
                formula_xml(&mut out);
                let _ = write!(out, "<v>{error}</v>");
            }
            (CellValue::Empty, _) if formula.is_none() => {
                out.push_str("/>");
                return out;
            }
            (CellValue::Empty, _) => {
                out.push('>');
                formula_xml(&mut out);
            }
            // Text, and values written as text.
            (value, None) => {
                let shown = match value {
                    CellValue::Text(text)
                    | CellValue::Error(text)
                    | CellValue::Date(text)
                    | CellValue::Time(text) => text.as_str(),
                    _ => cell.text.as_str(),
                };
                if formula.is_some() {
                    out.push_str(" t=\"str\">");
                    formula_xml(&mut out);
                    out.push_str("<v>");
                    text(&mut out, shown);
                    out.push_str("</v>");
                } else {
                    let at = self.string(shown);
                    let _ = write!(out, " t=\"s\"><v>{at}</v>");
                }
            }
        }
        out.push_str("</c>");
        out
    }
}

/// `stored` (`of:=SUM([.A1:.B2];[Sheet2.C3])`) in Excel's syntax
/// (`SUM(A1:B2,'Sheet2'!C3)`), the spreadsheet's sheets `originals`
/// named as `names` has them. `None` for a formula Excel can't hold as
/// written: another namespace, a range across sheets, one to another
/// file or a missing sheet, a union or intersection of references, an
/// array constant, another program's function.
fn excel_formula(stored: &str, names: &[String], originals: &[&str]) -> Option<String> {
    let body = stored.strip_prefix("of:")?;
    let body = body.strip_prefix('=').unwrap_or(body);
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(c) = rest.chars().next() {
        match c {
            '"' => {
                let end = formula_text::quoted_end(rest, '"')?;
                out.push_str(&rest[..end]);
                rest = &rest[end..];
            }
            '[' => {
                let end = formula_text::closing_bracket(rest)?;
                out.push_str(&excel_reference(&rest[1..end], names, originals)?);
                rest = &rest[end + 1..];
            }
            ';' => {
                out.push(',');
                rest = &rest[1..];
            }
            // Unions (`~`) and intersections (`!`) mean other things in
            // Excel's syntax, and array constants (`{1;2|3}`) are written
            // otherwise.
            '~' | '!' | '{' => return None,
            // An error, `#REF!`, as it is.
            '#' => {
                let error = EXCEL_ERRORS
                    .iter()
                    .find(|error| rest.starts_with(**error))?;
                out.push_str(error);
                rest = &rest[error.len()..];
            }
            // A function or a name: Excel's newer functions are stored
            // as `COM.MICROSOFT.NAME`, written `_xlfn.NAME`.
            c if c.is_ascii_alphabetic() => {
                let end = rest
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
                    .unwrap_or(rest.len());
                let word = &rest[..end];
                let upper = word.to_ascii_uppercase();
                if let Some(name) = upper.strip_prefix("COM.MICROSOFT.") {
                    out.push_str("_xlfn.");
                    out.push_str(name);
                } else if upper.starts_with("ORG.") || upper.starts_with("COM.") {
                    return None;
                } else {
                    out.push_str(word);
                }
                rest = &rest[end..];
            }
            _ => {
                out.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    Some(out)
}

/// A stored reference's inside (`.A1:.B2`, `$'My sheet'.$A$1`) in
/// Excel's syntax: a sheet of `originals` named as `names` has it, in
/// quotes, so that no name is read as a cell.
fn excel_reference(inside: &str, names: &[String], originals: &[&str]) -> Option<String> {
    let parts = formula_text::split_outside_quotes(inside, ':');
    if parts.is_empty() || parts.len() > 2 {
        return None;
    }
    let mut sheet: Option<String> = None;
    let mut cells = Vec::new();
    for (at, part) in parts.iter().enumerate() {
        let dot = formula_text::last_separator(part)?;
        let (sheet_text, cell) = (&part[..dot], &part[dot + 1..]);
        if cell.starts_with('#') || cell.is_empty() {
            return None;
        }
        if !sheet_text.is_empty() {
            let name = sheet_text.strip_prefix('$').unwrap_or(sheet_text);
            let name = if name.starts_with('\'') {
                let end = formula_text::quoted_end(name, '\'')?;
                if end != name.len() {
                    return None;
                }
                name[1..end - 1].replace("''", "'")
            } else {
                if name.contains('#') {
                    return None;
                }
                name.to_owned()
            };
            match (&sheet, at) {
                (None, 0) => sheet = Some(name),
                (Some(first), _) if first.to_lowercase() == name.to_lowercase() => {}
                // A range across sheets.
                _ => return None,
            }
        }
        cells.push(cell.to_ascii_uppercase());
    }
    let mut out = String::new();
    if let Some(sheet) = sheet {
        // A sheet the workbook doesn't have: the cell keeps its value.
        let at = originals
            .iter()
            .position(|have| have.to_lowercase() == sheet.to_lowercase())?;
        let _ = write!(out, "'{}'!", names.get(at)?.replace('\'', "''"));
    }
    out.push_str(&cells.join(":"));
    Some(out)
}

/// `#rrggbb` as Excel's `FFRRGGBB`; `None` for anything else.
fn argb(color: &str) -> Option<String> {
    let hex = color.strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("FF{}", hex.to_ascii_uppercase()))
}

/// The `<font>` of `format`.
fn font_xml(format: &CellFormat) -> String {
    let text = &format.text;
    let mut out = String::from("<font>");
    for (on, tag) in [
        (text.bold, "<b/>"),
        (text.italic, "<i/>"),
        (text.strikethrough, "<strike/>"),
        (text.underline, "<u/>"),
    ] {
        if on == Some(true) {
            out.push_str(tag);
        }
    }
    let size = text
        .font_size
        .as_deref()
        .and_then(points)
        .filter(|size| size.is_finite() && (1.0..=409.0).contains(size))
        .unwrap_or(10.0);
    let _ = write!(out, "<sz val=\"{size}\"/>");
    if let Some(color) = text.color.as_deref().and_then(argb) {
        let _ = write!(out, "<color rgb=\"{color}\"/>");
    }
    out.push_str("<name val=\"");
    let family: String = text
        .font_family
        .as_deref()
        .unwrap_or("Liberation Sans")
        .chars()
        .filter(|c| is_xml_char(*c))
        .take(31)
        .collect();
    html::escape(&mut out, &family);
    out.push_str("\"/></font>");
    out
}

/// The `<border>` of `format`.
fn border_xml(format: &CellFormat) -> String {
    let borders = &format.cell.borders;
    let mut out = String::from("<border>");
    for (tag, side) in [
        ("left", &borders.left),
        ("right", &borders.right),
        ("top", &borders.top),
        ("bottom", &borders.bottom),
    ] {
        match side.as_deref().and_then(excel_border) {
            Some((style, color)) => {
                let _ = write!(
                    out,
                    "<{tag} style=\"{style}\"><color rgb=\"{color}\"/></{tag}>"
                );
            }
            None => {
                let _ = write!(out, "<{tag}/>");
            }
        }
    }
    out.push_str("<diagonal/></border>");
    out
}

/// A border as a file writes it (`0.75pt solid #000000`) as Excel's
/// style and colour; `None` for none.
fn excel_border(border: &str) -> Option<(&'static str, String)> {
    let mut width = None;
    let mut line = "solid";
    let mut color = "FF000000".to_owned();
    for word in border.split_whitespace() {
        if let Some(rgb) = argb(word) {
            color = rgb;
        } else if let Some(points) = points(word) {
            width = Some(points);
        } else {
            line = match word {
                "none" | "hidden" => return None,
                "double" => "double",
                "dashed" => "dashed",
                "dotted" => "dotted",
                _ => line,
            };
        }
    }
    let width = width.unwrap_or(0.75);
    if width <= 0.0 {
        return None;
    }
    let style = match line {
        "double" => "double",
        "dashed" if width > 1.0 => "mediumDashed",
        "dashed" => "dashed",
        "dotted" => "dotted",
        _ if width > 1.8 => "thick",
        _ if width > 0.8 => "medium",
        _ => "thin",
    };
    Some((style, color))
}

/// The `<alignment>` of `format`, empty if it has none.
fn alignment_xml(format: &CellFormat) -> String {
    let horizontal = match format.align {
        Some(Align::Left | Align::Start) => Some("left"),
        Some(Align::Center) => Some("center"),
        Some(Align::Right | Align::End) => Some("right"),
        Some(Align::Justify) => Some("justify"),
        None => None,
    };
    let vertical = match format.cell.vertical {
        Some(VerticalAlign::Top) => Some("top"),
        Some(VerticalAlign::Middle) => Some("center"),
        Some(VerticalAlign::Bottom) => Some("bottom"),
        None => None,
    };
    let wrap = format.cell.wrap == Some(true);
    if horizontal.is_none() && vertical.is_none() && !wrap {
        return String::new();
    }
    let mut out = String::from("<alignment");
    if let Some(horizontal) = horizontal {
        let _ = write!(out, " horizontal=\"{horizontal}\"");
    }
    if let Some(vertical) = vertical {
        let _ = write!(out, " vertical=\"{vertical}\"");
    }
    if wrap {
        out.push_str(" wrapText=\"1\"");
    }
    out.push_str("/>");
    out
}

/// `format` as an Excel format code, with the formats its conditions
/// apply as sections, found in `styles`; `None` for General, or a format
/// Excel can't write (eras, quarters, weeks of the year).
fn excel_code(format: &NumberFormat, styles: &crate::DataStyles) -> Option<String> {
    let main = excel_section(format)?;
    let sections: Vec<(&data_style::Condition, String)> = format
        .maps
        .iter()
        .filter_map(|map| {
            let mapped = styles.get(&map.style)?;
            Some((&map.condition, excel_section(mapped)?))
        })
        .collect();
    let is = |condition: &data_style::Condition, compare: Compare| {
        condition.compare == compare && condition.with == 0.0
    };
    Some(match sections.as_slice() {
        [] => main,
        // Excel's own sections: positive; negative (its sign dropped);
        // zero.
        [(when, positive)] if is(when, Compare::GreaterOrEqual) => format!("{positive};{main}"),
        [(first, positive), (second, negative)]
            if is(first, Compare::Greater) && is(second, Compare::Less) =>
        {
            format!("{positive};{negative};{main}")
        }
        // Two conditions at most, then the rest.
        conditional => {
            let mut out = String::new();
            for (condition, code) in conditional.iter().take(2) {
                let operator = match condition.compare {
                    Compare::Less => "<",
                    Compare::LessOrEqual => "<=",
                    Compare::Greater => ">",
                    Compare::GreaterOrEqual => ">=",
                    Compare::Equal => "=",
                    Compare::NotEqual => "<>",
                };
                let _ = write!(out, "[{operator}{}]{code};", condition.with);
            }
            out.push_str(&main);
            out
        }
    })
}

/// One section of an Excel format code: `format`'s colour and parts.
fn excel_section(format: &NumberFormat) -> Option<String> {
    let mut out = String::new();
    for part in &format.parts {
        match part {
            // In a percentage, its sign is Excel's too, scaling by 100;
            // the rest is quoted.
            FormatPart::Text(text) => {
                let percent = if format.kind == FormatKind::Percentage {
                    '%'
                } else {
                    '"'
                };
                for (at, piece) in text.replace('"', "").split(percent).enumerate() {
                    if at > 0 {
                        out.push('%');
                    }
                    if !piece.is_empty() {
                        out.push('"');
                        out.push_str(piece);
                        out.push('"');
                    }
                }
            }
            FormatPart::Number(number) => {
                let decimals = number.decimals?;
                let integer = if number.grouping {
                    format!("#,##{}", "0".repeat(usize::from(number.min_integer.max(1))))
                } else if number.min_integer == 0 {
                    "#".to_owned()
                } else {
                    "0".repeat(usize::from(number.min_integer))
                };
                out.push_str(&integer);
                if decimals > 0 {
                    out.push('.');
                    let fixed = number.min_decimals.min(decimals);
                    out.push_str(&"0".repeat(usize::from(fixed)));
                    out.push_str(&"#".repeat(usize::from(decimals - fixed)));
                }
                let mut factor = number.display_factor;
                while factor >= 1000.0 {
                    out.push(',');
                    factor /= 1000.0;
                }
            }
            FormatPart::Scientific {
                decimals,
                min_integer,
                min_exponent,
            } => {
                out.push_str(&"0".repeat(usize::from((*min_integer).max(1))));
                if *decimals > 0 {
                    out.push('.');
                    out.push_str(&"0".repeat(usize::from(*decimals)));
                }
                out.push_str("E+");
                out.push_str(&"0".repeat(usize::from((*min_exponent).max(1))));
            }
            FormatPart::Fraction {
                min_integer,
                min_numerator,
                denominator,
            } => {
                // The whole part, shown when not 0 as `#`.
                if *min_integer == 0 {
                    out.push_str("# ");
                } else {
                    out.push_str(&"0".repeat(usize::from(*min_integer)));
                    out.push(' ');
                }
                out.push_str(&"?".repeat(usize::from((*min_numerator).max(1))));
                out.push('/');
                match denominator {
                    Denominator::Fixed(n) => {
                        let _ = write!(out, "{n}");
                    }
                    Denominator::Digits(digits) => {
                        out.push_str(&"?".repeat(usize::from((*digits).max(1))));
                    }
                    Denominator::Most(most) => {
                        let digits = most.to_string().len();
                        out.push_str(&"?".repeat(digits));
                    }
                }
            }
            FormatPart::Currency(symbol) => {
                out.push('"');
                out.push_str(&symbol.replace('"', ""));
                out.push('"');
            }
            FormatPart::Day { long } => out.push_str(if *long { "dd" } else { "d" }),
            FormatPart::Month { long, textual } => out.push_str(match (textual, long) {
                (true, true) => "mmmm",
                (true, false) => "mmm",
                (false, true) => "mm",
                (false, false) => "m",
            }),
            FormatPart::Year { long } => out.push_str(if *long { "yyyy" } else { "yy" }),
            FormatPart::DayOfWeek { long } => out.push_str(if *long { "dddd" } else { "ddd" }),
            FormatPart::Hours { long } => {
                let hours = if *long { "hh" } else { "h" };
                if format.wrap_hours {
                    out.push_str(hours);
                } else {
                    let _ = write!(out, "[{hours}]");
                }
            }
            FormatPart::Minutes { long } => out.push_str(if *long { "mm" } else { "m" }),
            FormatPart::Seconds { long, decimals } => {
                out.push_str(if *long { "ss" } else { "s" });
                if *decimals > 0 {
                    out.push('.');
                    out.push_str(&"0".repeat(usize::from(*decimals)));
                }
            }
            FormatPart::AmPm => out.push_str("AM/PM"),
            FormatPart::TextContent => out.push('@'),
            FormatPart::Boolean => out.push_str("\"TRUE\";\"TRUE\";\"FALSE\""),
            FormatPart::Era | FormatPart::Quarter { .. } | FormatPart::WeekOfYear => return None,
        }
    }
    if format.kind == FormatKind::Percentage && !out.contains('%') {
        out.push('%');
    }
    let color = format.color.as_deref().and_then(excel_color);
    match (out.is_empty(), color) {
        (true, None) => None,
        (true, Some(color)) => Some(format!("{color}General")),
        (false, color) => Some(format!("{}{out}", color.unwrap_or(""))),
    }
}

/// One of Excel's named colours for `#rrggbb`; `None` for others.
fn excel_color(color: &str) -> Option<&'static str> {
    match color.to_ascii_lowercase().as_str() {
        "#000000" => Some("[Black]"),
        "#ffffff" => Some("[White]"),
        "#ff0000" => Some("[Red]"),
        "#00ff00" => Some("[Green]"),
        "#0000ff" => Some("[Blue]"),
        "#ffff00" => Some("[Yellow]"),
        "#ff00ff" => Some("[Magenta]"),
        "#00ffff" => Some("[Cyan]"),
        _ => None,
    }
}

/// The `<sheetViews>` of the sheet at `index`: the first one selected,
/// its frozen rows and columns.
fn sheet_view(spreadsheet: &Spreadsheet, index: usize) -> String {
    let frozen = spreadsheet.frozen(index);
    let selected = if index == 0 { " tabSelected=\"1\"" } else { "" };
    if frozen.rows == 0 && frozen.columns == 0 {
        return format!("<sheetViews><sheetView{selected} workbookViewId=\"0\"/></sheetViews>");
    }
    let mut pane = String::from("<pane");
    if frozen.columns > 0 {
        let _ = write!(pane, " xSplit=\"{}\"", frozen.columns);
    }
    if frozen.rows > 0 {
        let _ = write!(pane, " ySplit=\"{}\"", frozen.rows);
    }
    let corner = format!(
        "{}{}",
        formula::column_letters(frozen.columns),
        u64::from(frozen.rows) + 1
    );
    let active = match (frozen.rows > 0, frozen.columns > 0) {
        (true, true) => "bottomRight",
        (true, false) => "bottomLeft",
        _ => "topRight",
    };
    let _ = write!(
        pane,
        " topLeftCell=\"{corner}\" activePane=\"{active}\" state=\"frozen\"/>"
    );
    format!("<sheetViews><sheetView{selected} workbookViewId=\"0\">{pane}</sheetView></sheetViews>")
}

/// `xl/workbook.xml`, its sheets named `names`.
fn workbook_xml(names: &[String]) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
         <bookViews><workbookView/></bookViews><sheets>",
    );
    for (at, name) in names.iter().enumerate() {
        out.push_str("<sheet name=\"");
        let kept: String = name.chars().filter(|c| is_xml_char(*c)).collect();
        html::escape(&mut out, &kept);
        let _ = write!(out, "\" sheetId=\"{}\" r:id=\"rId{}\"/>", at + 1, at + 1);
    }
    out.push_str("</sheets><calcPr fullCalcOnLoad=\"1\"/></workbook>");
    out
}

/// `xl/_rels/workbook.xml.rels` for `sheets` sheets and the styles.
fn workbook_relationships(sheets: usize) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
    );
    for n in 1..=sheets {
        let _ = write!(
            out,
            "<Relationship Id=\"rId{n}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{n}.xml\"/>"
        );
    }
    let _ = write!(
        out,
        "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>\
         <Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings\" Target=\"sharedStrings.xml\"/></Relationships>",
        sheets + 1,
        sheets + 2
    );
    out
}

/// `[Content_Types].xml` for `sheets` sheets.
fn content_types(sheets: usize) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
         <Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\
         <Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>\
         <Override PartName=\"/xl/sharedStrings.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml\"/>",
    );
    for n in 1..=sheets {
        let _ = write!(
            out,
            "<Override PartName=\"/xl/worksheets/sheet{n}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"
        );
    }
    out.push_str("</Types>");
    out
}

/// `_rels/.rels`.
const PACKAGE_RELATIONSHIPS: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>\
</Relationships>";

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Vec<String> {
        vec!["Sheet1".to_owned(), "My data".to_owned()]
    }

    /// The spreadsheet's names of [`names`]'s sheets.
    const ORIGINALS: [&str; 2] = ["Sheet1", "My data"];

    #[test]
    fn formulas_are_written_as_excel_writes_them() {
        let cases = [
            ("of:=SUM([.A1:.B2];[.$C$3])", Some("SUM(A1:B2,$C$3)")),
            ("of:=['My data'.A1]&\";[x]\"", Some("'My data'!A1&\";[x]\"")),
            ("of:=[$Sheet1.A1:.B2]", Some("'Sheet1'!A1:B2")),
            (
                "of:=COM.MICROSOFT.CONCAT(\"a\";\"b\")",
                Some("_xlfn.CONCAT(\"a\",\"b\")"),
            ),
            ("of:=ORG.OPENOFFICE.WEEKS(1;2;0)", None),
            ("of:=SUM([.A1]~[.B2])", None),
            ("of:=SUM({1;2|3;4})", None),
            ("of:=[Missing.A1]", None),
            ("of:=SUM([.A:.A])+SUM([.3:.5])", Some("SUM(A:A)+SUM(3:5)")),
            ("of:=[Sheet1.A1:'My data'.B2]", None),
            ("of:=['file:///x.ods'#$Sheet1.A1]", None),
            ("msoxl:=A1", None),
            ("of:=#REF!+1", Some("#REF!+1")),
        ];
        for (stored, expected) in cases {
            assert_eq!(
                excel_formula(stored, &names(), &ORIGINALS).as_deref(),
                expected,
                "{stored}"
            );
        }
    }

    #[test]
    fn number_formats_become_format_codes() {
        let styles = crate::DataStyles::default();
        let code = |format: &NumberFormat| excel_code(format, &styles);
        assert_eq!(code(&NumberFormat::general()), None);
        assert_eq!(
            code(&NumberFormat::number(2, true)).as_deref(),
            Some("#,##0.00")
        );
        assert_eq!(code(&NumberFormat::number(0, false)).as_deref(), Some("0"));
        assert_eq!(code(&NumberFormat::percentage(1)).as_deref(), Some("0.0%"));
        assert_eq!(
            code(&NumberFormat::scientific(2)).as_deref(),
            Some("0.00E+00")
        );
        assert_eq!(
            code(&NumberFormat::iso_date()).as_deref(),
            Some("yyyy\"-\"mm\"-\"dd")
        );
        assert_eq!(
            code(&NumberFormat::time()).as_deref(),
            Some("hh\":\"mm\":\"ss")
        );
        assert_eq!(
            code(&NumberFormat::currency("€")).as_deref(),
            Some("\"€\"#,##0.00")
        );
    }

    #[test]
    fn borders_become_excel_lines() {
        assert_eq!(
            excel_border("0.75pt solid #000000"),
            Some(("thin", "FF000000".to_owned()))
        );
        assert_eq!(
            excel_border("2.5pt solid #ff0000"),
            Some(("thick", "FFFF0000".to_owned()))
        );
        assert_eq!(
            excel_border("1.1pt double #000000").map(|(style, _)| style),
            Some("double")
        );
        assert_eq!(excel_border("none"), None);
    }

    #[test]
    fn workbooks_and_csv_past_their_limits_are_refused() {
        let mut book = Spreadsheet::new();
        for row in 0..100 {
            book.set_cell(
                0,
                row,
                0,
                &crate::CellValue::Text(format!("row {row}")),
                None,
            )
            .expect("a cell");
        }
        assert!(book.xlsx_within(1 << 20).is_some());
        assert_eq!(book.xlsx_within(2_000), None);
        let sheet = book.sheets().next().expect("a sheet");
        assert!(csv_within(sheet, 1 << 20).is_some());
        assert_eq!(csv_within(sheet, 100), None);
    }

    #[test]
    fn csv_fields_are_quoted_as_they_must_be() {
        let mut line = String::new();
        push_csv_field(&mut line, "a,b \"c\"\nd");
        assert_eq!(line, "\"a,b \"\"c\"\"\nd\"");
    }
}
