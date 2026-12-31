//! The spreadsheet editor's model side (D-099): a window of a sheet as
//! an HTML grid, what the formula bar shows for a cell, and what typing
//! into a cell makes of it.

use std::collections::HashSet;
use std::ops::Range;

use crate::Align;
use crate::Cell;
use crate::CellValue;
use crate::MAX_COLUMNS;
use crate::MAX_HTML;
use crate::MAX_ROWS;
use crate::Recalculated;
use crate::SheetError;
use crate::Span;
use crate::Spreadsheet;
use crate::Value;
use crate::VerticalAlign;
use crate::data_style;
use crate::formula_eval;
use crate::formula_text;
use crate::html;
use crate::html::Css;

/// The most rows a window draws.
pub const MAX_WINDOW_ROWS: u32 = 500;

/// The most columns a window draws.
pub const MAX_WINDOW_COLUMNS: u32 = 100;

/// What typing into a cell makes of it.
#[derive(Debug, Clone, PartialEq)]
pub struct CellInput {
    /// Its value: for a formula, none until it is worked out.
    pub value: CellValue,
    /// Its formula as a file stores it: `of:=SUM([.A1:.B2])`.
    pub formula: Option<String>,
}

/// What `text`, typed into a cell, makes of it: `=…` a formula; `'…`
/// text as it is; a number (`1234.5`, `1,234.5`, `-2e3`), a percentage
/// (`12.5%`), `TRUE` or `FALSE`, a date (`2024-03-01`, with a time
/// `2024-03-01 14:30`) or a time (`14:30`, `36:15:00`); else text.
///
/// # Errors
/// A formula Larder doesn't read, or one of another namespace
/// (`msoxl:=…`) ([`SheetError::BadFormula`]).
pub fn read_input(text: &str) -> Result<CellInput, SheetError> {
    let plain = |value| {
        Ok(CellInput {
            value,
            formula: None,
        })
    };
    if text.is_empty() {
        return plain(CellValue::Empty);
    }
    if let Some(rest) = text.strip_prefix('\'') {
        return plain(CellValue::Text(rest.to_owned()));
    }
    // A formula of another namespace (`msoxl:=A1`), shown as stored:
    // Larder works out only OpenFormula, so it isn't written as text.
    if let Some((namespace, _)) = text.split_once(":=")
        && namespace.starts_with(|c: char| c.is_ascii_alphabetic())
        && namespace.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return Err(SheetError::BadFormula);
    }
    if text.starts_with('=') && text.len() > 1 {
        let formula = formula_text::formula_from_input(text).map_err(|_| SheetError::BadFormula)?;
        return Ok(CellInput {
            value: CellValue::Empty,
            formula: Some(formula),
        });
    }
    let trimmed = text.trim();
    if trimmed.eq_ignore_ascii_case("true") || trimmed.eq_ignore_ascii_case("false") {
        return plain(CellValue::Boolean(trimmed.eq_ignore_ascii_case("true")));
    }
    if let Some(number) = trimmed.strip_suffix('%').and_then(read_number) {
        return plain(CellValue::Percentage(number / 100.0));
    }
    if let Some(number) = read_number(trimmed) {
        return plain(CellValue::Number(number));
    }
    if let Some(date) = read_date(trimmed) {
        return plain(CellValue::Date(date));
    }
    if let Some(time) = read_time(trimmed) {
        return plain(CellValue::Time(time));
    }
    plain(CellValue::Text(text.to_owned()))
}

/// `text` as a number: digits with a point, a sign, an exponent, and
/// commas between groups of three.
fn read_number(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty()
        || !text.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    let unsigned = text.trim_start_matches(['+', '-']);
    let whole = unsigned.split(['.', 'e', 'E']).next().unwrap_or_default();
    let plain = if whole.contains(',') {
        let groups: Vec<&str> = whole.split(',').collect();
        let grouped = groups
            .first()
            .is_some_and(|first| (1..=3).contains(&first.len()))
            && groups.iter().skip(1).all(|group| group.len() == 3);
        if !grouped {
            return None;
        }
        text.replacen(whole, &whole.replace(',', ""), 1)
    } else {
        text.to_owned()
    };
    plain
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && !plain.contains(['i', 'n', 'I', 'N']))
}

/// `2024-03-01` or `2024-03-01 14:30[:05]`, as a file writes it.
fn read_date(text: &str) -> Option<String> {
    let (day, time) = match text.split_once([' ', 'T']) {
        Some((day, time)) => (day, Some(time.trim())),
        None => (text, None),
    };
    let fields: Vec<&str> = day.split('-').collect();
    let [year, month, date] = fields.as_slice() else {
        return None;
    };
    if year.len() != 4 || !(1..=2).contains(&month.len()) || !(1..=2).contains(&date.len()) {
        return None;
    }
    if ![year, month, date]
        .iter()
        .all(|field| field.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let (year, month, date): (i64, i64, i64) =
        (year.parse().ok()?, month.parse().ok()?, date.parse().ok()?);
    let days_in_month = days_in_month_of(year, month)?;
    if !(1..=days_in_month).contains(&date) {
        return None;
    }
    let day = format!("{year:04}-{month:02}-{date:02}");
    match time {
        None => Some(day),
        Some(time) => {
            let (hours, minutes, seconds) = read_clock(time)?;
            (hours < 24).then(|| format!("{day}T{hours:02}:{minutes:02}:{seconds:02}"))
        }
    }
}

/// The days in `month` of `year`, if it is a month.
fn days_in_month_of(year: i64, month: i64) -> Option<i64> {
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    Some(match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    })
}

/// `14:30` or `36:15:05`: hours, minutes and seconds.
fn read_clock(text: &str) -> Option<(u32, u32, u32)> {
    let fields: Vec<&str> = text.split(':').collect();
    let (hours, minutes, seconds) = match fields.as_slice() {
        [hours, minutes] => (*hours, *minutes, "0"),
        [hours, minutes, seconds] => (*hours, *minutes, *seconds),
        _ => return None,
    };
    let digits = |field: &str, most: usize| {
        (!field.is_empty() && field.len() <= most && field.bytes().all(|b| b.is_ascii_digit()))
            .then(|| field.parse::<u32>().ok())
            .flatten()
    };
    let (hours, minutes, seconds) = (digits(hours, 4)?, digits(minutes, 2)?, digits(seconds, 2)?);
    (minutes < 60 && seconds < 60).then_some((hours, minutes, seconds))
}

/// `14:30` as a file writes a time: `PT14H30M00S`.
fn read_time(text: &str) -> Option<String> {
    let (hours, minutes, seconds) = read_clock(text)?;
    Some(format!("PT{hours:02}H{minutes:02}M{seconds:02}S"))
}

/// What the formula bar shows for `cell`: its formula as typed, else
/// its value in a form [`read_input`] reads back the same.
pub fn cell_input(cell: &Cell) -> String {
    if let Some(formula) = &cell.formula {
        return formula_text::formula_input(formula);
    }
    match &cell.value {
        CellValue::Empty => String::new(),
        CellValue::Number(n) => formula_eval::number_text(*n),
        CellValue::Percentage(n) => format!("{}%", formula_eval::number_text(n * 100.0)),
        CellValue::Currency { amount, .. } => formula_eval::number_text(*amount),
        CellValue::Date(date) => {
            let shown = date.replacen('T', " ", 1);
            shown.split('.').next().unwrap_or_default().to_owned()
        }
        CellValue::Time(time) => data_style::duration_days(time)
            .map(|days| clock_text(days * 86_400.0))
            .unwrap_or_else(|| time.clone()),
        CellValue::Boolean(yes) => (if *yes { "TRUE" } else { "FALSE" }).to_owned(),
        CellValue::Text(text) => {
            // Text that would read as something else is marked as text.
            let reads_back =
                read_input(text).is_ok_and(|input| input.value == CellValue::Text(text.clone()));
            if reads_back && !text.starts_with('\'') {
                text.clone()
            } else {
                format!("'{text}")
            }
        }
        CellValue::Error(text) => text.clone(),
    }
}

/// `seconds` as `36:15:05`.
fn clock_text(seconds: f64) -> String {
    let whole = crate::numbers::whole(seconds.round()).unwrap_or(0);
    let sign = if whole < 0 { "-" } else { "" };
    let whole = whole.abs();
    format!(
        "{sign}{:02}:{:02}:{:02}",
        whole / 3600,
        whole / 60 % 60,
        whole % 60
    )
}

impl Spreadsheet {
    /// Sets the cell at `row` and `column` of the sheet `sheet` to what
    /// `text` typed there makes of it ([`read_input`]), and works the
    /// formulas out again; `now` as for [`Spreadsheet::recalculate`]. A
    /// number in a cell formatted as a date, time, percentage or
    /// currency becomes one; a formula using a function Larder doesn't
    /// know shows `#NAME?`.
    ///
    /// # Errors
    /// A formula Larder doesn't read, a place or value a file can't
    /// hold, no such sheet, or too many formulas to work out; nothing
    /// changes.
    pub fn enter(
        &mut self,
        sheet: usize,
        row: u32,
        column: u32,
        text: &str,
        now: f64,
    ) -> Result<Recalculated, SheetError> {
        let input = read_input(text)?;
        let before = self.clone();
        let format = self.cell_format(sheet, row, column).cell.data_style;
        let saved = self
            .sheets()
            .nth(sheet)
            .ok_or(SheetError::NoSuchSheet)?
            .cell(row, column)
            .value;
        let value = match &input.value {
            CellValue::Number(n) => self.typed_value(&Value::Number(*n), format.as_deref(), &saved),
            other => other.clone(),
        };
        let result = self
            .set_cell(sheet, row, column, &value, input.formula.as_deref())
            .and_then(|()| self.recalculate(now));
        let done = match result {
            Ok(done) => done,
            Err(error) => {
                *self = before;
                return Err(error);
            }
        };
        // A new formula Larder can't work out has no saved result.
        if let Some(formula) = &input.formula {
            let cell = self
                .sheets()
                .nth(sheet)
                .map(|sheet| sheet.cell(row, column).value);
            if cell == Some(CellValue::Empty) {
                // Writing an error can't fail: it is short and plain.
                let _ = self.set_cell(
                    sheet,
                    row,
                    column,
                    &CellValue::Error("#NAME?".to_owned()),
                    Some(formula),
                );
            }
        }
        Ok(done)
    }

    /// The rows `rows` and columns `columns` of the sheet `sheet` as an
    /// HTML table: column letters, row numbers, and each cell's shown
    /// text in its format (`data-r` and `data-c` its place), merges
    /// clipped to the window. At most [`MAX_WINDOW_ROWS`] by
    /// [`MAX_WINDOW_COLUMNS`] and [`MAX_HTML`]; `None` for no such sheet
    /// or a window past those.
    pub fn grid_html(&self, sheet: usize, rows: Range<u32>, columns: Range<u32>) -> Option<String> {
        let rows = rows.start.min(MAX_ROWS)..rows.end.min(MAX_ROWS);
        let columns = columns.start.min(MAX_COLUMNS)..columns.end.min(MAX_COLUMNS);
        if rows.end.saturating_sub(rows.start) > MAX_WINDOW_ROWS
            || columns.end.saturating_sub(columns.start) > MAX_WINDOW_COLUMNS
        {
            return None;
        }
        let grid = self.sheets().nth(sheet)?;
        let window = grid.window(rows.clone(), columns.clone());
        let styles = self.style_sheet();
        let mut out = String::new();
        // Writing to a String can't fail.
        out.push_str(&format!("<table class=\"sheet-grid\" data-sheet=\"{sheet}\" data-top=\"{}\" data-left=\"{}\"><colgroup><col class=\"sheet-heads\">",
            rows.start, columns.start
        ));
        for column in columns.clone() {
            let band = grid.column(column);
            let mut css = Css::default();
            if let Some(width) = self.column_width(sheet, column) {
                css.length("width", &width);
            }
            if band.hidden {
                css.push("visibility", "collapse");
            }
            out.push_str("<col");
            push_style(&mut out, &css);
            out.push('>');
        }
        out.push_str("</colgroup><thead><tr><th class=\"sheet-corner\"></th>");
        for column in columns.clone() {
            out.push_str(&format!(
                "<th data-c=\"{column}\">{}</th>",
                crate::formula::column_letters(column)
            ));
        }
        out.push_str("</tr></thead><tbody>");
        // Cells a span drawn in the window covers.
        let mut covered: HashSet<(u32, u32)> = HashSet::new();
        for (row, line) in rows.clone().zip(&window) {
            let mut css = Css::default();
            if line.band.hidden {
                css.push("display", "none");
            }
            let height = styles.row_height(line.band.style.as_deref());
            if height.fits_contents != Some(true)
                && let Some(height) = &height.height
            {
                css.length("height", height);
            }
            out.push_str(&format!("<tr data-r=\"{row}\""));
            push_style(&mut out, &css);
            out.push_str(&format!("><th>{}</th>", u64::from(row) + 1));
            for (column, (cell, style)) in columns.clone().zip(&line.cells) {
                // A covered cell under a span drawn here; one whose span
                // starts before the window is drawn empty, and a cell the
                // file doesn't mark covered is drawn as it says.
                if cell.covered && covered.contains(&(row, column)) {
                    continue;
                }
                let format = styles.cell_format(style.as_deref());
                let mut css = Css::default();
                html::text_css(&mut css, &format.text);
                if let Some(background) = &format.cell.background {
                    css.color("background-color", background);
                }
                let borders = &format.cell.borders;
                for (side, border) in [
                    ("border-top", &borders.top),
                    ("border-right", &borders.right),
                    ("border-bottom", &borders.bottom),
                    ("border-left", &borders.left),
                ] {
                    if let Some(border) = border.as_deref().filter(|border| border_css(border)) {
                        css.push(side, border);
                    }
                }
                match format.cell.vertical {
                    Some(VerticalAlign::Top) => css.push("vertical-align", "top"),
                    Some(VerticalAlign::Middle) => css.push("vertical-align", "middle"),
                    Some(VerticalAlign::Bottom) => css.push("vertical-align", "bottom"),
                    None => {}
                }
                let align = match format.align {
                    Some(Align::Center) => "center",
                    Some(Align::Right | Align::End) => "right",
                    Some(Align::Justify) => "justify",
                    Some(Align::Left | Align::Start) => "left",
                    None => match cell.value {
                        CellValue::Number(_)
                        | CellValue::Percentage(_)
                        | CellValue::Currency { .. }
                        | CellValue::Date(_)
                        | CellValue::Time(_) => "right",
                        CellValue::Boolean(_) | CellValue::Error(_) => "center",
                        CellValue::Empty | CellValue::Text(_) => "left",
                    },
                };
                if align != "left" {
                    css.push("text-align", align);
                }
                if format.cell.wrap == Some(true) {
                    css.push("white-space", "pre-wrap");
                }
                out.push_str(&format!("<td data-c=\"{column}\""));
                if !cell.covered && cell.span != Span::ONE {
                    let down = cell.span.rows.min(rows.end - row).max(1);
                    let across = cell.span.columns.min(columns.end - column).max(1);
                    if down > 1 {
                        out.push_str(&format!(" rowspan=\"{down}\""));
                    }
                    if across > 1 {
                        out.push_str(&format!(" colspan=\"{across}\""));
                    }
                    for r in row..row + down {
                        for c in column..column + across {
                            if (r, c) != (row, column) {
                                covered.insert((r, c));
                            }
                        }
                    }
                }
                if cell.formula.is_some() {
                    out.push_str(" class=\"formula\"");
                }
                push_style(&mut out, &css);
                out.push('>');
                let shown: String = cell
                    .text
                    .chars()
                    .take(crate::sheet::MAX_WINDOW_TEXT)
                    .collect();
                for (at, line) in shown.split('\n').enumerate() {
                    if at > 0 {
                        out.push_str("<br>");
                    }
                    html::escape(&mut out, line);
                }
                out.push_str("</td>");
                if out.len() > MAX_HTML {
                    return None;
                }
            }
            out.push_str("</tr>");
        }
        out.push_str("</tbody></table>");
        Some(out)
    }
}

/// Whether `border`, as a file writes it (`0.06pt solid #000000`), can
/// go into CSS as it is: a width (at most 100), a style and a colour,
/// nothing else.
fn border_css(border: &str) -> bool {
    // A width past 100 (of any unit) would draw a wall, not a line.
    let width = border
        .split(' ')
        .next()
        .map(|width| width.trim_end_matches(|c: char| c.is_ascii_alphabetic()))
        .and_then(|number| number.parse::<f64>().ok());
    let sane_width = width.is_none_or(|width| width.is_finite() && (0.0..=100.0).contains(&width));
    !border.is_empty()
        && border.len() <= 64
        && sane_width
        && border
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '#' | ' ' | '-'))
}

/// ` style="…"` if `css` says anything.
fn push_style(out: &mut String, css: &Css) {
    if !css.is_empty() {
        out.push_str(" style=\"");
        html::escape(out, &css.0);
        out.push('"');
    }
}
