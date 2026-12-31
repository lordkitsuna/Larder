//! An OpenDocument spreadsheet (`.ods`) opened for editing (D-095).

use std::collections::HashMap;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use crate::CalcSettings;
use crate::Case;
use crate::CellFormat;
use crate::CellRange;
use crate::CellValue;
use crate::DataStyles;
use crate::Element;
use crate::FormatKind;
use crate::Frozen;
use crate::Limits;
use crate::MANIFEST;
use crate::MAX_COLUMNS;
use crate::MAX_ROWS;
use crate::Node;
use crate::NumberFormat;
use crate::OdfError;
use crate::Package;
use crate::Patterns;
use crate::Recalculated;
use crate::RowHeight;
use crate::SheetError;
use crate::StyleSheet;
use crate::TextProperties;
use crate::Value;
use crate::WholeCell;
use crate::XmlDocument;
use crate::automatic_styles;
use crate::data_style;
use crate::data_style::DataPrefixes;
use crate::element;
use crate::is_xml_char;
use crate::namespace;
use crate::recalc;
use crate::reference_edit;
use crate::reference_edit::ReferenceEdit;
use crate::settings;
use crate::sheet::Bands;
use crate::sheet::CellWrite;
use crate::sheet::Grow;
use crate::sheet::Sheet;
use crate::sheet::SheetPrefixes;
use crate::style_writer;
use crate::style_writer::Prefixes;

/// Where the sheets are.
const CONTENT: &str = "content.xml";
/// Where the common styles are.
const STYLES: &str = "styles.xml";
/// Where the view settings are.
const SETTINGS: &str = "settings.xml";

/// The longest sheet name, in characters.
pub const MAX_SHEET_NAME: usize = 255;

/// The characters a sheet name can't have, as LibreOffice refuses them
/// (formulas name sheets).
const SHEET_NAME_FORBIDDEN: [char; 7] = ['[', ']', '*', '?', ':', '/', '\\'];

/// The most sheets a spreadsheet may have, as LibreOffice allows.
pub const MAX_SPREADSHEET_SHEETS: usize = 10_000;

/// The media types of spreadsheets and their templates.
const SPREADSHEET_MEDIA_TYPES: [&str; 2] = [
    "application/vnd.oasis.opendocument.spreadsheet",
    "application/vnd.oasis.opendocument.spreadsheet-template",
];

/// The parts of [`Spreadsheet::new`].
const BLANK_MANIFEST: &str = include_str!("blank_sheet/manifest.xml");
pub(crate) const BLANK_CONTENT: &str = include_str!("blank_sheet/content.xml");
const BLANK_STYLES: &str = include_str!("blank_sheet/styles.xml");
const BLANK_META: &str = include_str!("blank/meta.xml");

/// A spreadsheet: its sheets, read from `content.xml`, and everything
/// else in its package kept as it was.
#[derive(Debug, Clone, PartialEq)]
pub struct Spreadsheet {
    package: Package,
    /// `content.xml`, its `office:spreadsheet` emptied: the body's
    /// children live in `body` until the file is written.
    content: XmlDocument,
    body: Vec<BodyNode>,
    prefixes: Arc<SheetPrefixes>,
    /// `styles.xml`, read for the common styles; written back as it was.
    styles: Option<XmlDocument>,
    style_sheet: StyleSheet,
    data_styles: DataStyles,
    /// `settings.xml`, if there is one that reads.
    settings: Option<XmlDocument>,
    /// Whether `settings` changed, so it is written back.
    settings_changed: bool,
    /// The prefixes declared again inside the body or the automatic
    /// styles: not for what is written there.
    rebound: HashSet<String>,
    limits: Limits,
}

/// A child of `office:spreadsheet`.
#[derive(Debug, Clone, PartialEq)]
enum BodyNode {
    Sheet(Sheet),
    /// Anything else: calculation settings, named ranges, database
    /// ranges, whitespace.
    Other(Node),
}

impl Spreadsheet {
    /// A new spreadsheet of one empty sheet, "Sheet1".
    ///
    /// # Panics
    ///
    /// Never: the blank parts are fixed, and a test opens them.
    pub fn new() -> Self {
        let mut package = Package::new(SPREADSHEET_MEDIA_TYPES[0]);
        package.set(MANIFEST, BLANK_MANIFEST.as_bytes().to_vec());
        package.set(CONTENT, BLANK_CONTENT.as_bytes().to_vec());
        package.set("styles.xml", BLANK_STYLES.as_bytes().to_vec());
        package.set("meta.xml", BLANK_META.as_bytes().to_vec());
        let bytes = package.write().expect("the blank package writes");
        Self::open(&bytes, &Limits::default()).expect("the blank spreadsheet opens")
    }

    /// Opens the `.ods` or `.ots` file `bytes`.
    ///
    /// # Errors
    /// Not an OpenDocument spreadsheet, a damaged or protected one, or
    /// one past `limits`.
    pub fn open(bytes: &[u8], limits: &Limits) -> Result<Self, OdfError> {
        let package = Package::read(bytes, limits)?;
        if !package
            .media_type()
            .is_some_and(|media_type| SPREADSHEET_MEDIA_TYPES.contains(&media_type))
        {
            return Err(OdfError::NotOpenDocument);
        }
        let mut content = package
            .xml(CONTENT, limits)?
            .ok_or(OdfError::MissingPart("content.xml"))?;
        if !content.root.is(namespace::OFFICE, "document-content") {
            return Err(OdfError::Xml {
                part: CONTENT.to_owned(),
                reason: "the root isn't office:document-content".to_owned(),
            });
        }
        // Prefixes declared again from the body down can't be used for
        // what is written inside it.
        if spreadsheet_element(&content.root).is_none() {
            return Err(OdfError::MissingPart("spreadsheet body"));
        }
        let mut rebound = content
            .root
            .child(namespace::OFFICE, "body")
            .map(rebound_prefixes)
            .unwrap_or_default();
        if let Some(automatic) = content.root.child(namespace::OFFICE, "automatic-styles") {
            rebound.extend(
                automatic
                    .attributes
                    .iter()
                    .filter_map(|attribute| attribute.declared_prefix().map(str::to_owned)),
            );
        }
        let styles = package.xml(STYLES, limits)?;
        let style_sheet = StyleSheet::new(styles.as_ref(), &content);
        let data_styles = DataStyles::new(styles.as_ref(), &content);
        // Settings that don't read are left as they are, and replaced
        // only if the panes are changed.
        let settings = package.xml(SETTINGS, limits).ok().flatten();
        let prefixes = Arc::new(SheetPrefixes {
            office: element::bind_prefix(&mut content.root, &rebound, namespace::OFFICE, "office"),
            table: element::bind_prefix(&mut content.root, &rebound, namespace::TABLE, "table"),
            text: element::bind_prefix(&mut content.root, &rebound, namespace::TEXT, "text"),
        });
        let children = spreadsheet_element_mut(&mut content.root)
            .map(|body| std::mem::take(&mut body.children))
            .unwrap_or_default();
        let body: Vec<BodyNode> = children
            .into_iter()
            .map(|node| match node {
                Node::Element(element) if element.is(namespace::TABLE, "table") => {
                    BodyNode::Sheet(Sheet::new(element, Arc::clone(&prefixes)))
                }
                other => BodyNode::Other(other),
            })
            .collect();
        let spreadsheet = Self {
            package,
            content,
            body,
            prefixes,
            styles,
            style_sheet,
            data_styles,
            settings,
            settings_changed: false,
            rebound,
            limits: *limits,
        };
        match spreadsheet.sheets().count() {
            0 => return Err(OdfError::MissingPart("sheet")),
            count if count > MAX_SPREADSHEET_SHEETS => return Err(OdfError::TooLarge("sheets")),
            _ => {}
        }
        Ok(spreadsheet)
    }

    /// The spreadsheet as an `.ods` file (an `.ots` stays a template).
    ///
    /// # Errors
    /// [`OdfError::Unwritable`]: a `content.xml` that wouldn't read back.
    pub fn to_bytes(&self) -> Result<Vec<u8>, OdfError> {
        let mut content = self.content.clone();
        if let Some(body) = spreadsheet_element_mut(&mut content.root) {
            body.children = self
                .body
                .iter()
                .map(|node| match node {
                    BodyNode::Sheet(sheet) => Node::Element(sheet.clone().into_element()),
                    BodyNode::Other(node) => node.clone(),
                })
                .collect();
        }
        let xml = content.to_xml()?;
        XmlDocument::parse(&xml, CONTENT, &self.limits).map_err(|error| {
            OdfError::Unwritable(format!("content.xml wouldn't read back: {error}"))
        })?;
        let mut package = self.package.clone();
        package.set(CONTENT, xml.into_bytes());
        if self.settings_changed
            && let Some(settings) = &self.settings
        {
            // Listed in the manifest when it was added (`set_frozen`).
            package.set(SETTINGS, settings.to_xml()?.into_bytes());
        }
        package.write()
    }

    /// The sheets, in order.
    pub fn sheets(&self) -> impl Iterator<Item = &Sheet> {
        self.body.iter().filter_map(|node| match node {
            BodyNode::Sheet(sheet) => Some(sheet),
            BodyNode::Other(_) => None,
        })
    }

    /// The sheet at `index`, to change.
    pub fn sheet_mut(&mut self, index: usize) -> Option<&mut Sheet> {
        self.body
            .iter_mut()
            .filter_map(|node| match node {
                BodyNode::Sheet(sheet) => Some(sheet),
                BodyNode::Other(_) => None,
            })
            .nth(index)
    }

    /// Adds an empty sheet called `name` at `index` (at the end if past
    /// it), and returns where it is.
    ///
    /// # Errors
    /// A name another sheet has or that can't be one
    /// ([`SheetError::BadName`]); [`SheetError::TooLarge`] at
    /// [`MAX_SPREADSHEET_SHEETS`].
    pub fn add_sheet(&mut self, index: usize, name: &str) -> Result<usize, SheetError> {
        self.check_name(name, None)?;
        let count = self.sheets().count();
        if count >= MAX_SPREADSHEET_SHEETS {
            return Err(SheetError::TooLarge);
        }
        let index = index.min(count);
        let sheet = BodyNode::Sheet(Sheet::blank(name, Arc::clone(&self.prefixes)));
        // Before the sheet now at `index`, else after the last: a
        // spreadsheet always has one.
        let at = self
            .body_index(index)
            .or_else(|| {
                count
                    .checked_sub(1)
                    .and_then(|last| self.body_index(last))
                    .map(|last| last + 1)
            })
            .ok_or(SheetError::NoSuchSheet)?;
        self.body.insert(at, sheet);
        Ok(index)
    }

    /// Renames the sheet at `index`, its view settings and the
    /// references to it too (D-102).
    ///
    /// # Errors
    /// No such sheet; a name another sheet has or that can't be one.
    pub fn rename_sheet(&mut self, index: usize, name: &str) -> Result<(), SheetError> {
        self.check_name(name, Some(index))?;
        let sheet = self.sheet_mut(index).ok_or(SheetError::NoSuchSheet)?;
        let old = sheet.name().to_owned();
        self.edit_references(&ReferenceEdit::Rename {
            old: &old,
            new: name,
        });
        let sheet = self.sheet_mut(index).ok_or(SheetError::NoSuchSheet)?;
        sheet.set_name(name);
        if let Some(settings) = &mut self.settings {
            settings::rename_sheet(settings, &old, name);
            self.settings_changed = true;
        }
        Ok(())
    }

    /// Whether `name` can be the name of a sheet, the one at `except`
    /// aside: not empty, at most [`MAX_SHEET_NAME`] characters, none
    /// that LibreOffice or XML refuses, no other sheet's (as
    /// LibreOffice compares them, ignoring case).
    fn check_name(&self, name: &str, except: Option<usize>) -> Result<(), SheetError> {
        let bad = name.is_empty()
            || name.chars().count() > MAX_SHEET_NAME
            || name.starts_with('\'')
            || name.ends_with('\'')
            || name
                .chars()
                .any(|c| SHEET_NAME_FORBIDDEN.contains(&c) || c.is_control() || !is_xml_char(c));
        let taken = self.sheets().enumerate().any(|(at, sheet)| {
            Some(at) != except && sheet.name().to_lowercase() == name.to_lowercase()
        });
        if bad || taken {
            return Err(SheetError::BadName);
        }
        Ok(())
    }

    /// The formatting of the cell at `row` and `column` of the sheet
    /// `sheet`, by its style, its row's or its column's.
    pub fn cell_format(&self, sheet: usize, row: u32, column: u32) -> CellFormat {
        let style = self
            .sheets()
            .nth(sheet)
            .and_then(|sheet| sheet.cell_style(row, column));
        self.style_sheet.cell_format(style.as_deref())
    }

    /// Sets what `format` sets (its `Some` parts) on every cell of `range`
    /// in the sheet `sheet`, the rest of each cell's format kept: shared
    /// automatic styles, one for each style the cells had.
    ///
    /// # Errors
    /// No such sheet, a bad range, a format a file can't hold; too many
    /// differently styled runs at once ([`SheetError::TooLarge`]).
    pub fn format_cells(
        &mut self,
        sheet: usize,
        range: CellRange,
        format: &CellFormat,
    ) -> Result<(), SheetError> {
        if !valid_format(format) {
            return Err(SheetError::BadFormat);
        }
        let (sheet, mut restyler) = Restyler::new(self, sheet, "table-cell", "ce")?;
        let mut made: HashMap<Option<String>, String> = HashMap::new();
        sheet.restyle_cells(range, &mut |current| {
            let key = current.map(str::to_owned);
            if let Some(name) = made.get(&key) {
                return name.clone();
            }
            let parent = restyler.parent(current);
            let name = restyler.add(current, &|prefixes, name, base| {
                style_writer::cell_style(prefixes, name, base, parent.as_deref(), format)
            });
            made.insert(key, name.clone());
            name
        })
    }

    /// The format the cell style `style` gives, all of its parents and
    /// the defaults applied; the defaults alone for `None`.
    pub(crate) fn style_format(&self, style: Option<&str>) -> CellFormat {
        self.style_sheet.cell_format(style)
    }

    /// The format a new automatic cell style starts from: its parent's
    /// (`Default`, if the file has one), or the defaults.
    pub(crate) fn base_cell_format(&self) -> CellFormat {
        let parent = self
            .style_sheet
            .has("table-cell", "Default")
            .then_some("Default");
        self.style_sheet.cell_format(parent)
    }

    /// The cell style setting exactly `format` (its `Some` parts) over
    /// [`Spreadsheet::base_cell_format`]: an automatic one, made if no
    /// such style is there yet, or `Default` for a format that sets
    /// nothing. Named, so a row's or column's style doesn't show through.
    ///
    /// # Errors
    /// A format a file can't hold; a spreadsheet without sheets.
    pub(crate) fn exact_cell_style(&mut self, format: &CellFormat) -> Result<String, SheetError> {
        if *format == CellFormat::default() && self.style_sheet.has("table-cell", "Default") {
            return Ok("Default".to_owned());
        }
        if !valid_format(format) {
            return Err(SheetError::BadFormat);
        }
        let (_, mut restyler) = Restyler::new(self, 0, "table-cell", "ce")?;
        let parent = restyler.parent(None);
        let name = restyler.add(None, &|prefixes, name, base| {
            style_writer::cell_style(prefixes, name, base, parent.as_deref(), format)
        });
        Ok(name)
    }

    /// The number formats, by name.
    pub fn data_styles(&self) -> &DataStyles {
        &self.data_styles
    }

    /// The number format of the cell at `row` and `column` of the sheet
    /// `sheet`.
    pub fn number_format(&self, sheet: usize, row: u32, column: u32) -> Option<&NumberFormat> {
        let name = self.cell_format(sheet, row, column).cell.data_style?;
        self.data_styles.get(&name)
    }

    /// `value` as the cell at `row` and `column` of the sheet `sheet`
    /// shows it, by its number format; `None` if it has none that shows
    /// such a value.
    pub fn shown(&self, sheet: usize, row: u32, column: u32, value: &CellValue) -> Option<String> {
        let name = self.cell_format(sheet, row, column).cell.data_style?;
        self.data_styles.show(&name, value)
    }

    /// Sets the value and formula of the cell at `row` and `column` of the
    /// sheet `sheet`, its text shown as its number format shows the
    /// value (plainly without one).
    ///
    /// # Errors
    /// As [`Sheet::set_cell`], and no such sheet.
    pub fn set_cell(
        &mut self,
        sheet: usize,
        row: u32,
        column: u32,
        value: &CellValue,
        formula: Option<&str>,
    ) -> Result<(), SheetError> {
        // Text is the cell's value as well as what it shows: a format
        // dressing it up isn't written into it.
        let shown = match value {
            CellValue::Text(_) | CellValue::Error(_) => None,
            _ => self.shown(sheet, row, column, value),
        };
        sheet_in(&mut self.body, sheet)?.set_cell_shown(
            row,
            column,
            value,
            formula,
            shown.as_deref(),
        )
    }

    /// Works out every formula again, each after those it refers to
    /// (D-098), and writes the results that changed, shown in their
    /// cells' formats. `now` is now as a serial date, for `NOW` and
    /// `TODAY`. Formulas in a cycle, or waiting on one, give `Err:522`;
    /// those this doesn't read or work out keep their saved results.
    ///
    /// # Errors
    /// [`SheetError::TooLarge`]: more than [`crate::MAX_FORMULA_CELLS`]
    /// formulas or [`crate::MAX_DEPENDENCIES`] references between them;
    /// nothing changes.
    pub fn recalculate(&mut self, now: f64) -> Result<Recalculated, SheetError> {
        let null_date = self.data_styles.null_date();
        let settings = self.calculation_settings();
        let sheets: Vec<&Sheet> = self.sheets().collect();
        let (outcomes, done) = recalc::recalculate(&sheets, null_date, settings, now)
            .map_err(|_| SheetError::TooLarge)?;
        let mut writes: Vec<Vec<CellWrite>> = self.sheets().map(|_| Vec::new()).collect();
        for outcome in outcomes {
            let format = self
                .style_sheet
                .cell_format(outcome.style.as_deref())
                .cell
                .data_style;
            let value = self.cell_value(&outcome, format.as_deref());
            // Text is shown as it is; other values as their format shows
            // them, or plainly.
            let shown = match &value {
                CellValue::Text(_) | CellValue::Error(_) => None,
                _ => format
                    .as_deref()
                    .and_then(|name| self.data_styles.show(name, &value)),
            };
            // An error is written as its text (D-095), so reads back as
            // text: the same error.
            let unchanged = value == outcome.saved
                || matches!((&value, &outcome.saved),
                    (CellValue::Error(error), CellValue::Text(text)) if error == text);
            if unchanged && shown.as_ref().is_none_or(|shown| *shown == outcome.text) {
                continue;
            }
            if let Some(sheet) = writes.get_mut(outcome.sheet) {
                sheet.push(CellWrite {
                    row: outcome.row,
                    column: outcome.column,
                    value,
                    formula: Some(outcome.formula),
                    shown,
                    style: None,
                });
            }
        }
        let mut sheets = self.body.iter_mut().filter_map(|node| match node {
            BodyNode::Sheet(sheet) => Some(sheet),
            BodyNode::Other(_) => None,
        });
        for mut sheet_writes in writes {
            if let Some(sheet) = sheets.next()
                && !sheet_writes.is_empty()
            {
                sheet.write_cells(&mut sheet_writes);
            }
        }
        Ok(done)
    }

    /// How formulas compare text: `table:calculation-settings`, with
    /// OpenDocument's defaults.
    pub fn calculation_settings(&self) -> CalcSettings {
        let mut settings = CalcSettings::default();
        let Some(element) = self.body.iter().find_map(|node| match node {
            BodyNode::Other(Node::Element(element))
                if element.is(namespace::TABLE, "calculation-settings") =>
            {
                Some(element)
            }
            _ => None,
        }) else {
            return settings;
        };
        let flag = |local| {
            element
                .attribute(namespace::TABLE, local)
                .map(|value| value.trim() == "true")
        };
        if flag("case-sensitive") == Some(false) {
            settings.case = Case::Ignored;
        }
        // Wildcards win when a file asks for both, as in LibreOffice.
        settings.patterns = match (flag("use-wildcards"), flag("use-regular-expressions")) {
            (Some(true), _) => Patterns::Wildcards,
            (_, Some(false)) => Patterns::Plain,
            _ => Patterns::RegularExpressions,
        };
        if flag("search-criteria-must-apply-to-whole-cell") == Some(false) {
            settings.whole_cell = WholeCell::Part;
        }
        settings
    }

    /// A formula's result as its cell holds it: numbers as the cell's
    /// number format takes them (a date, a duration, a percentage, an
    /// amount), errors as their text.
    fn cell_value(&self, outcome: &recalc::Outcome, format: Option<&str>) -> CellValue {
        self.typed_value(&outcome.value, format, &outcome.saved)
    }

    /// `value` as a cell whose data style is `format` holds it, `saved`
    /// the value it had (for its currency).
    pub(crate) fn typed_value(
        &self,
        value: &Value,
        format: Option<&str>,
        saved: &CellValue,
    ) -> CellValue {
        typed_in(&self.data_styles, value, format, saved)
    }

    /// Writes `writes` into the sheet `sheet` in one pass, each value
    /// shown in its cell's format; with [`Retype::Numbers`], a number
    /// becomes a date, time, percentage or currency if its cell's
    /// format is one.
    ///
    /// # Errors
    /// No such sheet; a value, formula or style a file can't hold
    /// (nothing is written).
    pub(crate) fn write_typed(
        &mut self,
        sheet: usize,
        writes: &mut [CellWrite],
        retype: Retype,
    ) -> Result<(), SheetError> {
        if !writes.iter().all(CellWrite::allowed) {
            return Err(SheetError::BadText);
        }
        let styles = &self.style_sheet;
        let data_styles = &self.data_styles;
        let typed = |style: Option<&str>, write: &CellWrite| {
            let format = styles.cell_format(style).cell.data_style;
            let value = match (&write.value, retype) {
                (CellValue::Number(n), Retype::Numbers) => typed_in(
                    data_styles,
                    &Value::Number(*n),
                    format.as_deref(),
                    &CellValue::Empty,
                ),
                (value, _) => value.clone(),
            };
            // Text is the cell's value as well as what it shows.
            let shown = match value {
                CellValue::Text(_) | CellValue::Error(_) => None,
                _ => format.and_then(|name| data_styles.show(&name, &value)),
            };
            (value, shown)
        };
        sheet_in(&mut self.body, sheet)?.write_cells_typed(writes, &typed, Grow::ToLast);
        Ok(())
    }
}

/// Whether [`Spreadsheet::write_typed`] makes numbers what their cells'
/// formats say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Retype {
    /// As typed: a number in a date cell is a date.
    Numbers,
    /// Values as given.
    Kept,
}

/// `value` as a cell whose data style is `format` holds it (of
/// `data_styles`), `saved` the value it had (for its currency).
fn typed_in(
    data_styles: &DataStyles,
    value: &Value,
    format: Option<&str>,
    saved: &CellValue,
) -> CellValue {
    let kind = format
        .and_then(|name| data_styles.get(name))
        .map(|format| format.kind);
    let null_date = data_styles.null_date();
    match value {
        Value::Empty => CellValue::Number(0.0),
        Value::Number(n) => match kind {
            Some(FormatKind::Date) => data_style::serial_text(*n, null_date)
                .map_or(CellValue::Number(*n), CellValue::Date),
            Some(FormatKind::Time) => {
                data_style::duration_text(*n).map_or(CellValue::Number(*n), CellValue::Time)
            }
            Some(FormatKind::Percentage) => CellValue::Percentage(*n),
            Some(FormatKind::Currency) => CellValue::Currency {
                amount: *n,
                currency: match saved {
                    CellValue::Currency { currency, .. } => currency.clone(),
                    _ => String::new(),
                },
            },
            _ => CellValue::Number(*n),
        },
        Value::Text(text) => CellValue::Text(text.clone()),
        Value::Boolean(yes) => CellValue::Boolean(*yes),
        Value::Error(error) => CellValue::Error(error.text().to_owned()),
    }
}

impl Spreadsheet {
    /// The style sheet the cells' formats are read from.
    pub(crate) fn style_sheet(&self) -> &StyleSheet {
        &self.style_sheet
    }

    /// The name of a data style showing `format`: an equal one the file
    /// has, or a new automatic one.
    ///
    /// # Errors
    /// [`SheetError::BadFormat`]: digits past bounds, text XML can't
    /// hold, a colour or language that isn't one, a condition naming a
    /// format the file hasn't.
    pub fn add_number_format(&mut self, format: &NumberFormat) -> Result<String, SheetError> {
        Ok(self.add_number_format_new(format)?.0)
    }

    /// As [`Spreadsheet::add_number_format`], and whether it is new.
    fn add_number_format_new(
        &mut self,
        format: &NumberFormat,
    ) -> Result<(String, bool), SheetError> {
        let data_styles = &self.data_styles;
        if !format.writable(&|name| data_styles.get(name).is_some()) {
            return Err(SheetError::BadFormat);
        }
        let mut bind = |uri, preferred| {
            element::bind_prefix(&mut self.content.root, &self.rebound, uri, preferred)
        };
        let prefixes = DataPrefixes {
            number: bind(namespace::NUMBER, "number"),
            style: bind(namespace::STYLE, "style"),
            fo: bind(namespace::FO, "fo"),
        };
        let (name, added) = automatic_styles::find_or_add(
            &mut self.content.root,
            self.styles.as_ref(),
            &self.prefixes.office,
            "N",
            |name| data_style::data_style_element(&prefixes, name, format),
        );
        if added.is_some() {
            self.data_styles.insert(&name, format.clone());
        }
        Ok((name, added.is_some()))
    }

    /// Gives every cell of `range` in the sheet `sheet` the number format
    /// `format`, the rest of their formats kept. Their text isn't shown
    /// again: what they show changes when their values are set, or when
    /// the program opening the file shows them.
    ///
    /// # Errors
    /// As [`Spreadsheet::add_number_format`] and
    /// [`Spreadsheet::format_cells`]; on an error nothing changes.
    pub fn set_number_format(
        &mut self,
        sheet: usize,
        range: CellRange,
        format: &NumberFormat,
    ) -> Result<(), SheetError> {
        // Checked first, so a refused range adds no format.
        if self.sheets().nth(sheet).is_none() {
            return Err(SheetError::NoSuchSheet);
        }
        let before = self.content.root.clone();
        let data_styles = self.data_styles.clone();
        let (name, _) = self.add_number_format_new(format)?;
        let mut cell_format = CellFormat::default();
        cell_format.cell.data_style = Some(name);
        let done = self.format_cells(sheet, range, &cell_format);
        if done.is_err() {
            // The format just added goes again, and any prefix bound.
            self.content.root = before;
            self.data_styles = data_styles;
        }
        done
    }

    /// The width of the column `column` of the sheet `sheet`, as written.
    pub fn column_width(&self, sheet: usize, column: u32) -> Option<String> {
        let style = self.sheets().nth(sheet)?.column(column).style;
        self.style_sheet.column_width(style.as_deref())
    }

    /// The height of the row `row` of the sheet `sheet`.
    pub fn row_height(&self, sheet: usize, row: u32) -> RowHeight {
        let style = self
            .sheets()
            .nth(sheet)
            .and_then(|sheet| sheet.row(row).style);
        self.style_sheet.row_height(style.as_deref())
    }

    /// Makes the columns `columns` of the sheet `sheet` `width` wide (a
    /// length: `2.5cm`).
    ///
    /// # Errors
    /// No such sheet or columns, or a width that isn't a length.
    pub fn set_column_width(
        &mut self,
        sheet: usize,
        columns: Range<u32>,
        width: &str,
    ) -> Result<(), SheetError> {
        if !is_length(width) {
            return Err(SheetError::BadFormat);
        }
        self.restyle_bands(
            sheet,
            Bands::Columns,
            columns,
            "co",
            &|prefixes, name, base| style_writer::column_style(prefixes, name, base, width),
        )
    }

    /// Makes the rows `rows` of the sheet `sheet` `height` high (a
    /// length), or fit their contents for `None`.
    ///
    /// # Errors
    /// No such sheet or rows, or a height that isn't a length.
    pub fn set_row_height(
        &mut self,
        sheet: usize,
        rows: Range<u32>,
        height: Option<&str>,
    ) -> Result<(), SheetError> {
        if !height.is_none_or(is_length) {
            return Err(SheetError::BadFormat);
        }
        self.restyle_bands(sheet, Bands::Rows, rows, "ro", &|prefixes, name, base| {
            style_writer::row_style(prefixes, name, base, height)
        })
    }

    /// Gives `places` of `bands` in the sheet `sheet` the automatic style
    /// `build` makes over each one's style, named `letter` and a number.
    fn restyle_bands(
        &mut self,
        sheet: usize,
        bands: Bands,
        places: Range<u32>,
        letter: &str,
        build: &dyn Fn(&Prefixes, &str, Option<&Element>) -> Element,
    ) -> Result<(), SheetError> {
        let family = match bands {
            Bands::Rows => "table-row",
            Bands::Columns => "table-column",
        };
        let (sheet, mut restyler) = Restyler::new(self, sheet, family, letter)?;
        let mut made: HashMap<Option<String>, String> = HashMap::new();
        sheet.restyle_bands(bands, places, &mut |current| {
            let key = current.map(str::to_owned);
            if let Some(name) = made.get(&key) {
                return name.clone();
            }
            let name = restyler.add(current, build);
            made.insert(key, name.clone());
            name
        })
    }

    /// The rows and columns of the sheet `sheet` frozen in view.
    pub fn frozen(&self, sheet: usize) -> Frozen {
        match (&self.settings, self.sheets().nth(sheet)) {
            (Some(settings), Some(sheet)) => settings::frozen(settings, sheet.name()),
            _ => Frozen::default(),
        }
    }

    /// Freezes `frozen` rows and columns of the sheet `sheet`; none for
    /// 0. A `settings.xml` that didn't read is replaced.
    ///
    /// # Errors
    /// No such sheet; all the rows or columns of a sheet.
    pub fn set_frozen(&mut self, sheet: usize, frozen: Frozen) -> Result<(), SheetError> {
        if frozen.rows >= MAX_ROWS || frozen.columns >= MAX_COLUMNS {
            return Err(SheetError::BadRange);
        }
        let name = self
            .sheets()
            .nth(sheet)
            .ok_or(SheetError::NoSuchSheet)?
            .name()
            .to_owned();
        let limits = self.limits;
        // A part the file doesn't have is listed in its manifest now, so
        // a manifest that can't list it refuses this, not every write.
        if self.package.get(SETTINGS).is_none() {
            self.package
                .set_listed(
                    SETTINGS,
                    settings::BLANK_SETTINGS.as_bytes().to_vec(),
                    "text/xml",
                    &limits,
                )
                .map_err(|_| SheetError::Unlistable)?;
        }
        let settings = self.settings.get_or_insert_with(|| {
            // Fixed and well-formed: a test writes it.
            XmlDocument::parse(settings::BLANK_SETTINGS, SETTINGS, &limits)
                .unwrap_or_else(|_| unreachable!("the blank settings parse"))
        });
        settings::set_frozen(settings, &name, frozen);
        self.settings_changed = true;
        Ok(())
    }

    /// Removes the sheet at `index`, unless it is the only one: a
    /// spreadsheet has at least one. References to it become `#REF!`
    /// (D-102); [`Spreadsheet::recalculate`] works their formulas out
    /// again. Whether one was removed.
    #[must_use]
    pub fn remove_sheet(&mut self, index: usize) -> bool {
        if self.sheets().count() <= 1 {
            return false;
        }
        let Some(at) = self.body_index(index) else {
            return false;
        };
        let name = self
            .sheets()
            .nth(index)
            .map(|sheet| sheet.name().to_owned())
            .unwrap_or_default();
        self.body.remove(at);
        self.edit_references(&ReferenceEdit::Remove { sheet: &name });
        true
    }

    /// Changes every reference in the spreadsheet for `edit`: in cells'
    /// formulas, named ranges and expressions, database ranges and print
    /// ranges.
    pub(crate) fn edit_references(&mut self, edit: &ReferenceEdit) {
        for node in &mut self.body {
            match node {
                BodyNode::Sheet(sheet) => {
                    let name = sheet.name().to_owned();
                    edit_element(sheet.element_mut(), Some(&name), edit);
                }
                BodyNode::Other(Node::Element(element)) => edit_element(element, None, edit),
                BodyNode::Other(_) => {}
            }
        }
    }

    /// Moves the sheet at `from` to `to`. Whether both are sheets.
    #[must_use]
    pub fn move_sheet(&mut self, from: usize, to: usize) -> bool {
        let count = self.sheets().count();
        if from >= count || to >= count {
            return false;
        }
        if from == to {
            return true;
        }
        let Some(at) = self.body_index(from) else {
            return false;
        };
        let sheet = self.body.remove(at);
        // Before the sheet now at `to`, else after the last left (there
        // is one: count is at least 2 here).
        let Some(at) = self.body_index(to).or_else(|| {
            count
                .checked_sub(2)
                .and_then(|last| self.body_index(last))
                .map(|last| last + 1)
        }) else {
            // Never: back where it was.
            self.body.insert(at, sheet);
            return false;
        };
        self.body.insert(at, sheet);
        true
    }

    /// The package, `content.xml` as it was opened.
    pub fn package(&self) -> &Package {
        &self.package
    }

    /// Where the sheet `index` is in `body`.
    fn body_index(&self, index: usize) -> Option<usize> {
        self.body
            .iter()
            .enumerate()
            .filter(|(_, node)| matches!(node, BodyNode::Sheet(_)))
            .nth(index)
            .map(|(at, _)| at)
    }
}

impl Default for Spreadsheet {
    fn default() -> Self {
        Self::new()
    }
}

/// Makes the automatic styles of one change to a spreadsheet's cells,
/// rows or columns: each a copy of the style it replaces with something
/// set over it.
struct Restyler<'s> {
    content: &'s mut XmlDocument,
    styles: Option<&'s XmlDocument>,
    style_sheet: &'s mut StyleSheet,
    rebound: &'s HashSet<String>,
    office: String,
    family: &'static str,
    letter: &'s str,
    /// Bound when the first style is made, so a refused change binds
    /// nothing.
    prefixes: Option<Prefixes>,
    adder: Option<automatic_styles::Adder>,
    /// The automatic styles of the family by name, read once.
    automatic: HashMap<String, Element>,
}

impl<'s> Restyler<'s> {
    /// The sheet `sheet` of `spreadsheet` and a restyler of `family`
    /// styles named `letter` and a number.
    fn new(
        spreadsheet: &'s mut Spreadsheet,
        sheet: usize,
        family: &'static str,
        letter: &'s str,
    ) -> Result<(&'s mut Sheet, Self), SheetError> {
        let Spreadsheet {
            body,
            content,
            styles,
            style_sheet,
            rebound,
            prefixes,
            ..
        } = spreadsheet;
        let sheet = sheet_in(body, sheet)?;
        let mut automatic = HashMap::new();
        if let Some(container) = content.root.child(namespace::OFFICE, "automatic-styles") {
            for style in container.elements() {
                if style.is(namespace::STYLE, "style")
                    && style.attribute(namespace::STYLE, "family") == Some(family)
                    && let Some(name) = style.attribute(namespace::STYLE, "name")
                {
                    // The first of a name, as a search would find.
                    automatic
                        .entry(name.to_owned())
                        .or_insert_with(|| style.clone());
                }
            }
        }
        let restyler = Self {
            automatic,
            content,
            styles: styles.as_ref(),
            style_sheet,
            rebound,
            office: prefixes.office.clone(),
            family,
            letter,
            prefixes: None,
            adder: None,
        };
        Ok((sheet, restyler))
    }

    /// The common style a new style over `current` names as its parent:
    /// none if `current` is automatic (it is copied), else `current` if
    /// it is a style of the family, else `Default` if there is one.
    fn parent(&self, current: Option<&str>) -> Option<String> {
        if current.is_some_and(|name| self.automatic.contains_key(name)) {
            return None;
        }
        current
            .filter(|name| self.style_sheet.has(self.family, name))
            .or_else(|| {
                self.style_sheet
                    .has(self.family, "Default")
                    .then_some("Default")
            })
            .map(str::to_owned)
    }

    /// The name of the style `build` makes over `current` (the style the
    /// cell, row or column has): over a copy of it if it is automatic or
    /// common, else over nothing.
    fn add(
        &mut self,
        current: Option<&str>,
        build: &dyn Fn(&Prefixes, &str, Option<&Element>) -> Element,
    ) -> String {
        let root = &mut self.content.root;
        let prefixes = self.prefixes.get_or_insert_with(|| {
            let mut bind =
                |uri, preferred| element::bind_prefix(root, self.rebound, uri, preferred);
            Prefixes {
                style: bind(namespace::STYLE, "style"),
                fo: bind(namespace::FO, "fo"),
                text: bind(namespace::TEXT, "text"),
                table: bind(namespace::TABLE, "table"),
            }
        });
        let base = current.and_then(|name| {
            self.automatic
                .get(name)
                .or_else(|| {
                    // A common cell style is a parent instead (see
                    // `format_cells`); a common row or column style is
                    // copied.
                    (self.family != "table-cell")
                        .then(|| {
                            self.styles.and_then(|styles| {
                                automatic_styles::common_style(styles, self.family, name)
                            })
                        })
                        .flatten()
                })
                .cloned()
        });
        let styles = self.styles;
        let adder = self
            .adder
            .get_or_insert_with(|| automatic_styles::Adder::new(root, styles));
        let (name, added) = adder.add(root, &self.office, self.letter, |name| {
            build(prefixes, name, base.as_ref())
        });
        if let Some(style) = added {
            self.style_sheet.add_automatic(&style);
            self.automatic.entry(name.clone()).or_insert(style);
        }
        name
    }
}

/// The sheet `index` among `body`.
fn sheet_in(body: &mut [BodyNode], index: usize) -> Result<&mut Sheet, SheetError> {
    body.iter_mut()
        .filter_map(|node| match node {
            BodyNode::Sheet(sheet) => Some(sheet),
            BodyNode::Other(_) => None,
        })
        .nth(index)
        .ok_or(SheetError::NoSuchSheet)
}

/// Whether a file can hold `format`: lengths, colours, borders and names
/// as OpenDocument writes them.
fn valid_format(format: &CellFormat) -> bool {
    let text: &TextProperties = &format.text;
    let name = |name: &str| {
        !name.is_empty()
            && name.chars().count() <= 256
            && name.chars().all(|c| is_xml_char(c) && !c.is_control())
    };
    text.font_family.as_deref().is_none_or(name)
        && text
            .font_size
            .as_deref()
            .is_none_or(|size| is_length(size) || is_percentage(size))
        && text.color.as_deref().is_none_or(is_colour)
        && text
            .highlight
            .as_deref()
            .is_none_or(|colour| colour == "transparent" || is_colour(colour))
        && format
            .cell
            .background
            .as_deref()
            .is_none_or(|colour| colour == "transparent" || is_colour(colour))
        && [
            &format.cell.borders.top,
            &format.cell.borders.right,
            &format.cell.borders.bottom,
            &format.cell.borders.left,
        ]
        .into_iter()
        .all(|side| side.as_deref().is_none_or(is_border))
        && format
            .cell
            .data_style
            .as_deref()
            .is_none_or(|data_style| name(data_style) && !data_style.contains(char::is_whitespace))
}

/// A length as OpenDocument writes one: a number, not negative, and a
/// unit (`2.5cm`, `0.178in`, `10pt`).
fn is_length(length: &str) -> bool {
    ["cm", "mm", "in", "pt", "pc", "px"].iter().any(|unit| {
        length.strip_suffix(unit).is_some_and(|number| {
            !number.is_empty()
                && number.chars().all(|c| c.is_ascii_digit() || c == '.')
                && number
                    .parse::<f64>()
                    .is_ok_and(|n| n.is_finite() && n <= 10_000.0)
        })
    })
}

/// A percentage, `120%`.
fn is_percentage(text: &str) -> bool {
    text.strip_suffix('%').is_some_and(|number| {
        !number.is_empty()
            && number.chars().all(|c| c.is_ascii_digit() || c == '.')
            && number.parse::<f64>().is_ok()
    })
}

/// `#rrggbb`.
fn is_colour(colour: &str) -> bool {
    colour.len() == 7
        && colour.starts_with('#')
        && colour.chars().skip(1).all(|c| c.is_ascii_hexdigit())
}

/// A border as OpenDocument writes one: `none`, or a width, a line style
/// and a colour.
fn is_border(border: &str) -> bool {
    const STYLES: [&str; 8] = [
        "solid", "dotted", "dashed", "double", "groove", "ridge", "inset", "outset",
    ];
    let parts: Vec<&str> = border.split_whitespace().collect();
    match parts.as_slice() {
        ["none" | "hidden"] => true,
        [width, style, colour] => is_length(width) && STYLES.contains(style) && is_colour(colour),
        _ => false,
    }
}

/// `office:body/office:spreadsheet` of `root`.
fn spreadsheet_element(root: &Element) -> Option<&Element> {
    root.child(namespace::OFFICE, "body")?
        .child(namespace::OFFICE, "spreadsheet")
}

/// The same, to change.
fn spreadsheet_element_mut(root: &mut Element) -> Option<&mut Element> {
    let body = root
        .elements_mut()
        .find(|element| element.is(namespace::OFFICE, "body"))?;
    body.elements_mut()
        .find(|element| element.is(namespace::OFFICE, "spreadsheet"))
}

/// The prefixes declared anywhere inside `element`, itself included.
fn rebound_prefixes(element: &Element) -> HashSet<String> {
    let mut prefixes = HashSet::new();
    let mut stack = vec![element];
    while let Some(element) = stack.pop() {
        for attribute in &element.attributes {
            if let Some(prefix) = attribute.declared_prefix() {
                prefixes.insert(prefix.to_owned());
            }
        }
        stack.extend(element.elements());
    }
    prefixes
}

/// Changes the references in `element` and what is inside it, on the
/// sheet `home` (for references naming none), for `edit`.
fn edit_element(element: &mut Element, home: Option<&str>, edit: &ReferenceEdit) {
    // A named range's or expression's references without a sheet are on
    // its base cell's.
    let based = element
        .attribute(namespace::TABLE, "base-cell-address")
        .and_then(reference_edit::address_sheet);
    let home = based.as_deref().or(home);
    let mut print_ranges_gone = false;
    for attribute in &mut element.attributes {
        if attribute.namespace.as_deref() != Some(namespace::TABLE) {
            continue;
        }
        match element::local_part(&attribute.name) {
            // A validation's condition, as its base cell, moves.
            "formula" | "expression" | "condition" => {
                attribute.value = reference_edit::edited_formula(&attribute.value, home, edit);
            }
            local @ ("cell-range-address"
            | "base-cell-address"
            | "target-range-address"
            | "print-ranges") => {
                match reference_edit::edited_address(&attribute.value, home, edit) {
                    Some(address) => attribute.value = address,
                    // None left to print: the whole sheet prints.
                    None if local == "print-ranges" => print_ranges_gone = true,
                    // A named or database range all gone is left as it
                    // was (D-102).
                    None => {}
                }
            }
            _ => {}
        }
    }
    if print_ranges_gone {
        element
            .attributes
            .retain(|attribute| !attribute.is(namespace::TABLE, "print-ranges"));
    }
    for child in &mut element.children {
        if let Node::Element(child) = child {
            edit_element(child, home, edit);
        }
    }
}
