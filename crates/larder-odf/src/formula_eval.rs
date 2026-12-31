//! Working formulas out (D-098): values, references and ranges against a
//! source of cells, the operators, and the functions, as LibreOffice
//! works them out.
//!
//! Empty cells are 0 or empty text; text is a number where it reads as
//! one, else `#VALUE!`; booleans are the numbers 1 and 0 everywhere, as
//! in LibreOffice (they count in ranges, compare as numbers and join
//! text as `1`). Ranges are read only as
//! far as their sheet is used, at most [`MAX_RANGE_CELLS`] cells. A
//! function this doesn't know makes the whole formula
//! [`Unsupported`], so the result the file saved is kept.

use std::cmp::Ordering;

use crate::CellRef;
use crate::CivilDate;
use crate::Expr;
use crate::Formula;
use crate::FormulaError;
use crate::RangeRef;
use crate::formula::BinaryOp;
use crate::numbers;

/// The most cells one range is read for.
pub const MAX_RANGE_CELLS: u64 = 1 << 22;

/// The longest text a formula makes, in bytes.
pub const MAX_FORMULA_TEXT: usize = 1 << 20;

/// A value a formula works with or gives.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// An empty cell, or an argument left out.
    Empty,
    /// A number: dates and times are days.
    Number(f64),
    /// Text.
    Text(String),
    /// `TRUE` or `FALSE`.
    Boolean(bool),
    /// An error.
    Error(FormulaError),
}

/// What a formula needs from the spreadsheet it is in.
pub trait CellSource {
    /// The value of the cell at `row` and `column` of the sheet `sheet`
    /// (`None`: the formula's own), worked out if it is a formula.
    /// `#REF!` for a sheet there isn't.
    fn value(&self, sheet: Option<&str>, row: u32, column: u32) -> Value;

    /// How many rows and columns of the sheet `sheet` are used; `None`
    /// for a sheet there isn't.
    fn used(&self, sheet: Option<&str>) -> Option<(u32, u32)>;

    /// Now, as a serial date and time (for `NOW` and `TODAY`).
    fn now(&self) -> f64;

    /// The day serial dates count from.
    fn null_date(&self) -> CivilDate {
        CivilDate {
            year: 1899,
            month: 12,
            day: 30,
        }
    }

    /// How text compares.
    fn settings(&self) -> CalcSettings {
        CalcSettings::default()
    }

    /// Takes `work` steps from the budget of what formulas may do (cells
    /// read, bytes of text copied, steps of matching): false once it is
    /// spent, and what is being worked out is then thrown away. Without
    /// one, there is no limit.
    fn charge(&self, work: u64) -> bool {
        let _ = work;
        true
    }
}

/// How a spreadsheet compares text: its `table:calculation-settings`,
/// whose defaults are OpenDocument's (LibreOffice writes its own).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalcSettings {
    /// Whether `=` and `<` tell capitals apart (`table:case-sensitive`).
    /// Criteria and lookups never do, as in LibreOffice.
    pub case: Case,
    /// What criteria and exact lookups read text as.
    pub patterns: Patterns,
    /// Whether criteria match whole cells, or any part
    /// (`table:search-criteria-must-apply-to-whole-cell`).
    pub whole_cell: WholeCell,
}

impl Default for CalcSettings {
    fn default() -> Self {
        Self {
            case: Case::Sensitive,
            patterns: Patterns::RegularExpressions,
            whole_cell: WholeCell::Whole,
        }
    }
}

/// Whether text compares with its case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Case {
    /// `a` and `A` differ.
    Sensitive,
    /// They are the same.
    Ignored,
}

/// What criteria's text is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Patterns {
    /// Plain text.
    Plain,
    /// `*`, `?` and `~` (`table:use-wildcards`).
    Wildcards,
    /// Regular expressions (`table:use-regular-expressions`): only those
    /// that are plain text are worked out; others keep their saved
    /// result.
    RegularExpressions,
}

/// Where criteria match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WholeCell {
    /// The whole cell.
    Whole,
    /// Any part of it.
    Part,
}

/// A formula using what this doesn't work out: its saved result stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsupported(pub String);

/// `formula` worked out in the cell at `row` and `column` of its sheet.
///
/// # Errors
/// [`Unsupported`]: a function this doesn't know.
pub fn evaluate(
    formula: &Formula,
    source: &dyn CellSource,
    row: u32,
    column: u32,
) -> Result<Value, Unsupported> {
    let context = Context {
        source,
        row,
        column,
        settings: source.settings(),
    };
    let value = context.scalar(&formula.expr)?;
    Ok(match value {
        // A formula showing an empty cell shows 0, as LibreOffice does.
        Value::Empty => Value::Number(0.0),
        Value::Number(n) if !n.is_finite() => Value::Error(FormulaError::Number),
        other => other,
    })
}

/// A value or a range, as an argument.
#[derive(Debug, Clone)]
enum Arg {
    Value(Value),
    Range(RangeRef),
}

/// Where a formula is worked out.
struct Context<'s> {
    source: &'s dyn CellSource,
    row: u32,
    column: u32,
    settings: CalcSettings,
}

type Outcome<T> = Result<T, Unsupported>;

impl Context<'_> {
    /// An argument: a reference, even to one cell, is a range, whose
    /// text SUM skips as LibreOffice's does.
    fn arg(&self, expr: &Expr) -> Outcome<Arg> {
        match range_of(expr) {
            Some(range) => Ok(Arg::Range(range)),
            None => Ok(Arg::Value(self.scalar(expr)?)),
        }
    }

    fn scalar(&self, expr: &Expr) -> Outcome<Value> {
        Ok(match expr {
            Expr::Number(n) => Value::Number(*n),
            Expr::Text(text) => Value::Text(text.clone()),
            Expr::Error(error) => Value::Error(*error),
            Expr::Missing => Value::Empty,
            Expr::Cell(cell) => self.cell(cell),
            Expr::Range(range) => self.intersect(range),
            Expr::Negate(inner) => match number(&self.scalar(inner)?) {
                Ok(n) => Value::Number(-n),
                Err(error) => Value::Error(error),
            },
            Expr::Percent(inner) => match number(&self.scalar(inner)?) {
                Ok(n) => Value::Number(n / 100.0),
                Err(error) => Value::Error(error),
            },
            Expr::Binary { op, left, right } => {
                let left = self.scalar(left)?;
                let right = self.scalar(right)?;
                binary(*op, &left, &right, self.settings.case)
            }
            Expr::Call { name, arguments } => self.call(name, arguments)?,
        })
    }

    fn cell(&self, cell: &CellRef) -> Value {
        self.source
            .value(cell.sheet.as_deref(), cell.row, cell.column)
    }

    /// A range where one value is wanted: the cell in the formula's row
    /// or column, as LibreOffice takes it.
    fn intersect(&self, range: &RangeRef) -> Value {
        let at = |row, column| self.source.value(range.sheet.as_deref(), row, column);
        if range.top == range.bottom && range.left == range.right {
            at(range.top, range.left)
        } else if range.left == range.right && (range.top..=range.bottom).contains(&self.row) {
            at(self.row, range.left)
        } else if range.top == range.bottom && (range.left..=range.right).contains(&self.column) {
            at(range.top, self.column)
        } else {
            Value::Error(FormulaError::Value)
        }
    }

    /// The cells of `range`, row by row, as far as its sheet is used.
    fn cells(&self, range: &RangeRef) -> Result<Grid, FormulaError> {
        let (rows, columns) = self
            .source
            .used(range.sheet.as_deref())
            .ok_or(FormulaError::Reference)?;
        let bottom = range.bottom.min(rows.saturating_sub(1));
        let right = range.right.min(columns.saturating_sub(1));
        let height = if rows == 0 || bottom < range.top {
            0
        } else {
            bottom - range.top + 1
        };
        let width = if columns == 0 || right < range.left {
            0
        } else {
            right - range.left + 1
        };
        if u64::from(height) * u64::from(width) > MAX_RANGE_CELLS {
            return Err(FormulaError::Value);
        }
        let mut values = Vec::new();
        for row in 0..height {
            for column in 0..width {
                if !self.source.charge(1) {
                    return Err(FormulaError::Value);
                }
                values.push(self.source.value(
                    range.sheet.as_deref(),
                    range.top + row,
                    range.left + column,
                ));
            }
        }
        Ok(Grid {
            values,
            width,
            full_height: range.bottom - range.top + 1,
            full_width: range.right - range.left + 1,
        })
    }

    /// Every value of `arguments`, ranges read cell by cell: each with
    /// whether it came from a range.
    fn values(&self, arguments: &[Expr]) -> Outcome<Result<Vec<(Value, bool)>, FormulaError>> {
        let mut values = Vec::new();
        for argument in arguments {
            match self.arg(argument)? {
                Arg::Value(value) => values.push((value, false)),
                Arg::Range(range) => match self.cells(&range) {
                    Ok(grid) => values.extend(grid.values.into_iter().map(|value| (value, true))),
                    Err(error) => return Ok(Err(error)),
                },
            }
        }
        Ok(Ok(values))
    }

    /// The numbers of `arguments` as SUM takes them: numbers and
    /// booleans (text and empty cells in ranges skipped); text given
    /// directly is `#VALUE!`, as in LibreOffice.
    fn numbers(&self, arguments: &[Expr]) -> Outcome<Result<Vec<f64>, FormulaError>> {
        let values = match self.values(arguments)? {
            Ok(values) => values,
            Err(error) => return Ok(Err(error)),
        };
        let mut numbers = Vec::new();
        for (value, in_range) in values {
            match (value, in_range) {
                (Value::Error(error), _) => return Ok(Err(error)),
                (Value::Number(n), _) => numbers.push(n),
                (Value::Boolean(yes), _) => numbers.push(if yes { 1.0 } else { 0.0 }),
                (Value::Text(_), false) => return Ok(Err(FormulaError::Value)),
                (Value::Text(_) | Value::Empty, _) => {}
            }
        }
        Ok(Ok(numbers))
    }

    /// Whether `criterion` matches `value`, its steps charged to the
    /// source's budget (spent, it matches nothing).
    fn test(&self, criterion: &Criterion, value: &Value) -> bool {
        self.source.charge(criterion.cost(value)) && criterion.matches(value)
    }

    /// The first of `values` `criterion` matches.
    fn find_exact(&self, values: &[Value], criterion: &Criterion) -> Option<usize> {
        values.iter().position(|value| self.test(criterion, value))
    }

    fn call(&self, name: &str, arguments: &[Expr]) -> Outcome<Value> {
        let count = arguments.len();
        let need = |min: usize, max: usize| (min..=max).contains(&count);
        let arg = |index: usize| -> Outcome<Value> {
            arguments
                .get(index)
                .map_or(Ok(Value::Empty), |argument| self.scalar(argument))
        };
        macro_rules! check {
            ($min:expr, $max:expr) => {
                if !need($min, $max) {
                    return Ok(Value::Error(FormulaError::Value));
                }
            };
        }
        macro_rules! try_value {
            ($result:expr) => {
                match $result {
                    Ok(value) => value,
                    Err(error) => return Ok(Value::Error(error)),
                }
            };
        }
        let value = match name {
            "TRUE" => Value::Boolean(true),
            "FALSE" => Value::Boolean(false),
            "PI" => Value::Number(std::f64::consts::PI),
            "NA" => Value::Error(FormulaError::NotAvailable),
            "SUM" => finite(try_value!(self.numbers(arguments)?).iter().sum()),
            "PRODUCT" => finite(try_value!(self.numbers(arguments)?).iter().product()),
            "AVERAGE" => {
                let numbers = try_value!(self.numbers(arguments)?);
                if numbers.is_empty() {
                    Value::Error(FormulaError::DivideByZero)
                } else {
                    finite(numbers.iter().sum::<f64>() / count_f64(numbers.len()))
                }
            }
            "MIN" | "MAX" => {
                let numbers = try_value!(self.numbers(arguments)?);
                let pick = if name == "MIN" { f64::min } else { f64::max };
                Value::Number(numbers.into_iter().reduce(pick).unwrap_or(0.0))
            }
            "COUNT" => {
                let values = try_value!(self.values(arguments)?);
                let counted = values
                    .iter()
                    .filter(|(value, in_range)| match value {
                        Value::Number(_) | Value::Boolean(_) => true,
                        Value::Text(_) if !in_range => number(value).is_ok(),
                        _ => false,
                    })
                    .count();
                Value::Number(count_f64(counted))
            }
            "COUNTA" => {
                let values = try_value!(self.values(arguments)?);
                let counted = values
                    .iter()
                    .filter(|(value, _)| !matches!(value, Value::Empty))
                    .count();
                Value::Number(count_f64(counted))
            }
            "IF" => {
                check!(1, 3);
                let condition = arg(0)?;
                let condition = try_value!(truth(&condition));
                let branch = if condition { 1 } else { 2 };
                match arguments.get(branch) {
                    Some(Expr::Missing) => Value::Number(0.0),
                    Some(expr) => self.scalar(expr)?,
                    None => Value::Boolean(condition),
                }
            }
            "IFERROR" | "IFNA" => {
                check!(2, 2);
                let value = arg(0)?;
                let caught = match &value {
                    Value::Error(FormulaError::NotAvailable) => true,
                    Value::Error(_) => name == "IFERROR",
                    _ => false,
                };
                if caught { arg(1)? } else { value }
            }
            "AND" | "OR" => {
                check!(1, 255);
                let values = try_value!(self.values(arguments)?);
                let mut truths = Vec::new();
                for (value, in_range) in values {
                    match (&value, in_range) {
                        (Value::Error(error), _) => return Ok(Value::Error(*error)),
                        (Value::Text(_) | Value::Empty, true) => {}
                        (Value::Empty, false) => {}
                        _ => truths.push(try_value!(truth(&value))),
                    }
                }
                if truths.is_empty() {
                    Value::Error(FormulaError::Value)
                } else if name == "AND" {
                    Value::Boolean(truths.iter().all(|t| *t))
                } else {
                    Value::Boolean(truths.iter().any(|t| *t))
                }
            }
            "NOT" => {
                check!(1, 1);
                Value::Boolean(!try_value!(truth(&arg(0)?)))
            }
            "ABS" | "INT" | "SQRT" => {
                check!(1, 1);
                let n = try_value!(number(&arg(0)?));
                match name {
                    "ABS" => Value::Number(n.abs()),
                    "INT" => Value::Number(n.floor()),
                    _ if n < 0.0 => Value::Error(FormulaError::Number),
                    _ => Value::Number(n.sqrt()),
                }
            }
            "ROUND" | "ROUNDUP" | "ROUNDDOWN" => {
                check!(1, 2);
                let n = try_value!(number(&arg(0)?));
                let places = if count > 1 {
                    try_value!(number(&arg(1)?)).trunc()
                } else {
                    0.0
                };
                let how = match name {
                    "ROUNDUP" => Rounding::Up,
                    "ROUNDDOWN" => Rounding::Down,
                    _ => Rounding::Nearest,
                };
                finite(round(n, places, how))
            }
            "MOD" => {
                check!(2, 2);
                let n = try_value!(number(&arg(0)?));
                let d = try_value!(number(&arg(1)?));
                if d == 0.0 {
                    Value::Error(FormulaError::DivideByZero)
                } else {
                    Value::Number(n - d * (n / d).floor())
                }
            }
            "POWER" => {
                check!(2, 2);
                binary(BinaryOp::Power, &arg(0)?, &arg(1)?, Case::Ignored)
            }
            "CONCATENATE" => {
                let values = try_value!(self.values(arguments)?);
                let mut out = String::new();
                for (value, _) in values {
                    out.push_str(&try_value!(text(&value)));
                    if out.len() > MAX_FORMULA_TEXT {
                        return Ok(Value::Error(FormulaError::Value));
                    }
                }
                Value::Text(out)
            }
            "LEN" => {
                check!(1, 1);
                Value::Number(count_f64(try_value!(text(&arg(0)?)).chars().count()))
            }
            "UPPER" | "LOWER" | "TRIM" => {
                check!(1, 1);
                let shown = try_value!(text(&arg(0)?));
                Value::Text(match name {
                    "UPPER" => shown.to_uppercase(),
                    "LOWER" => shown.to_lowercase(),
                    _ => shown
                        .split(' ')
                        .filter(|word| !word.is_empty())
                        .collect::<Vec<_>>()
                        .join(" "),
                })
            }
            "LEFT" | "RIGHT" => {
                check!(1, 2);
                let shown = try_value!(text(&arg(0)?));
                let n = if count > 1 {
                    try_value!(number(&arg(1)?))
                } else {
                    1.0
                };
                if n < 0.0 {
                    return Ok(Value::Error(FormulaError::Value));
                }
                let n = whole_count(n);
                let chars: Vec<char> = shown.chars().collect();
                let n = n.min(chars.len());
                Value::Text(if name == "LEFT" {
                    chars[..n].iter().collect()
                } else {
                    chars[chars.len() - n..].iter().collect()
                })
            }
            "MID" => {
                check!(3, 3);
                let shown = try_value!(text(&arg(0)?));
                let start = try_value!(number(&arg(1)?));
                let length = try_value!(number(&arg(2)?));
                if start < 1.0 || length < 0.0 {
                    return Ok(Value::Error(FormulaError::Value));
                }
                Value::Text(
                    shown
                        .chars()
                        .skip(whole_count(start).saturating_sub(1))
                        .take(whole_count(length))
                        .collect(),
                )
            }
            "ISBLANK" | "ISNUMBER" | "ISTEXT" | "ISERROR" | "ISNA" => {
                check!(1, 1);
                let value = arg(0)?;
                Value::Boolean(match name {
                    "ISBLANK" => matches!(value, Value::Empty),
                    "ISNUMBER" => matches!(value, Value::Number(_)),
                    "ISTEXT" => matches!(value, Value::Text(_)),
                    "ISERROR" => matches!(value, Value::Error(_)),
                    _ => matches!(value, Value::Error(FormulaError::NotAvailable)),
                })
            }
            "SUMIF" | "COUNTIF" => {
                check!(2, if name == "SUMIF" { 3 } else { 2 });
                let Some(range) = arguments.first().and_then(range_of) else {
                    return Ok(Value::Error(FormulaError::Value));
                };
                let range = &range;
                let criterion = Criterion::of(&arg(1)?, self.settings)?;
                let tested = try_value!(self.cells(range));
                let summed = match arguments.get(2).map(|sum| (sum, range_of(sum))) {
                    Some((_, Some(sum))) => {
                        // As big as the tested range, from the sum range's
                        // corner.
                        let shaped = RangeRef {
                            sheet: sum.sheet.clone(),
                            top: sum.top,
                            left: sum.left,
                            bottom: sum.top + (range.bottom - range.top),
                            right: sum.left + (range.right - range.left),
                        };
                        Some(try_value!(self.cells(&shaped)))
                    }
                    Some((_, None)) => return Ok(Value::Error(FormulaError::Value)),
                    None => None,
                };
                let mut total = 0.0;
                let mut counted = 0;
                for (index, value) in tested.values.iter().enumerate() {
                    if !self.test(&criterion, value) {
                        continue;
                    }
                    counted += 1;
                    let added = match &summed {
                        Some(grid) => grid.at_index_of(&tested, index),
                        None => Some(value.clone()),
                    };
                    match added {
                        Some(Value::Number(n)) => total += n,
                        Some(Value::Error(error)) => return Ok(Value::Error(error)),
                        _ => {}
                    }
                }
                // Empty cells past the used part match "" and "=".
                if name == "COUNTIF" && self.test(&criterion, &Value::Empty) {
                    let all = u64::from(tested.full_height) * u64::from(tested.full_width);
                    let read = u64::try_from(tested.values.len()).unwrap_or(u64::MAX);
                    counted += usize::try_from(all.saturating_sub(read)).unwrap_or(0);
                }
                if name == "SUMIF" {
                    Value::Number(total)
                } else {
                    Value::Number(count_f64(counted))
                }
            }
            "VLOOKUP" | "HLOOKUP" => {
                check!(3, 4);
                let lookup = arg(0)?;
                let Some(range) = arguments.get(1).and_then(range_of) else {
                    return Ok(Value::Error(FormulaError::Value));
                };
                let range = &range;
                let index = try_value!(number(&arg(2)?)).trunc();
                let sorted = if count > 3 {
                    try_value!(truth(&arg(3)?))
                } else {
                    true
                };
                let vertical = name == "VLOOKUP";
                let span = if vertical {
                    range.right - range.left + 1
                } else {
                    range.bottom - range.top + 1
                };
                if index < 1.0 {
                    return Ok(Value::Error(FormulaError::Value));
                }
                if index > f64::from(span) {
                    return Ok(Value::Error(FormulaError::IllegalArgument));
                }
                let offset = u32::try_from(whole_count(index).saturating_sub(1)).unwrap_or(0);
                let keys = if vertical {
                    RangeRef {
                        right: range.left,
                        ..range.clone()
                    }
                } else {
                    RangeRef {
                        bottom: range.top,
                        ..range.clone()
                    }
                };
                let keys = try_value!(self.cells(&keys));
                let found = if sorted {
                    find_sorted(&keys.values, &lookup, Order::Ascending)
                } else {
                    self.find_exact(&keys.values, &Criterion::exact(&lookup, self.settings)?)
                };
                match found.and_then(|at| u32::try_from(at).ok()) {
                    Some(at) => {
                        if vertical {
                            self.source.value(
                                range.sheet.as_deref(),
                                range.top + at,
                                range.left + offset,
                            )
                        } else {
                            self.source.value(
                                range.sheet.as_deref(),
                                range.top + offset,
                                range.left + at,
                            )
                        }
                    }
                    None => Value::Error(FormulaError::NotAvailable),
                }
            }
            "MATCH" => {
                check!(2, 3);
                let lookup = arg(0)?;
                let Some(range) = arguments.get(1).and_then(range_of) else {
                    return Ok(Value::Error(FormulaError::Value));
                };
                let range = &range;
                if range.top != range.bottom && range.left != range.right {
                    return Ok(Value::Error(FormulaError::NotAvailable));
                }
                let kind = if count > 2 {
                    try_value!(number(&arg(2)?))
                } else {
                    1.0
                };
                let values = try_value!(self.cells(range)).values;
                let found = if kind == 0.0 {
                    self.find_exact(&values, &Criterion::exact(&lookup, self.settings)?)
                } else if kind > 0.0 {
                    find_sorted(&values, &lookup, Order::Ascending)
                } else {
                    find_sorted(&values, &lookup, Order::Descending)
                };
                match found {
                    Some(at) => Value::Number(count_f64(at + 1)),
                    None => Value::Error(FormulaError::NotAvailable),
                }
            }
            "INDEX" => {
                check!(2, 3);
                let Some(range) = arguments.first().and_then(range_of) else {
                    return Ok(Value::Error(FormulaError::Value));
                };
                let range = &range;
                let first = try_value!(number(&arg(1)?)).trunc();
                let second = if count > 2 {
                    try_value!(number(&arg(2)?)).trunc()
                } else {
                    1.0
                };
                // One index into a single row counts across.
                let (row, column) = if count == 2 && range.top == range.bottom {
                    (1.0, first)
                } else {
                    (first, second)
                };
                let height = f64::from(range.bottom - range.top + 1);
                let width = f64::from(range.right - range.left + 1);
                if row < 1.0 || column < 1.0 {
                    // Whole rows or columns are arrays, not read here.
                    return Ok(Value::Error(FormulaError::Value));
                }
                if row > height || column > width {
                    return Ok(Value::Error(FormulaError::Reference));
                }
                let row = u32::try_from(whole_count(row).saturating_sub(1)).unwrap_or(0);
                let column = u32::try_from(whole_count(column).saturating_sub(1)).unwrap_or(0);
                self.source
                    .value(range.sheet.as_deref(), range.top + row, range.left + column)
            }
            "TODAY" => {
                check!(0, 0);
                Value::Number(self.source.now().floor())
            }
            "NOW" => {
                check!(0, 0);
                Value::Number(self.source.now())
            }
            "DATE" => {
                check!(3, 3);
                let year = try_value!(number(&arg(0)?)).trunc();
                let month = try_value!(number(&arg(1)?)).trunc();
                let day = try_value!(number(&arg(2)?)).trunc();
                match date_serial(year, month, day, self.source.null_date()) {
                    Some(serial) => Value::Number(serial),
                    None => Value::Error(FormulaError::Value),
                }
            }
            "YEAR" | "MONTH" | "DAY" => {
                check!(1, 1);
                let serial = try_value!(number(&arg(0)?));
                let Some(days) =
                    numbers::whole(serial.floor()).filter(|days| days.abs() < 4_000_000)
                else {
                    return Ok(Value::Error(FormulaError::Value));
                };
                let null = self.source.null_date();
                let date = numbers::civil(
                    numbers::days_from_civil(null.year, null.month, null.day) + days,
                );
                let part = match name {
                    "YEAR" => date.year,
                    "MONTH" => date.month,
                    _ => date.day,
                };
                Value::Number(i64_f64(part))
            }
            _ => return Err(Unsupported(format!("the function {name}"))),
        };
        Ok(value)
    }
}

/// The range `expr` refers to: a cell is a range of one.
pub(crate) fn range_of(expr: &Expr) -> Option<RangeRef> {
    match expr {
        Expr::Range(range) => Some(range.clone()),
        Expr::Cell(cell) => Some(RangeRef {
            sheet: cell.sheet.clone(),
            top: cell.row,
            left: cell.column,
            bottom: cell.row,
            right: cell.column,
        }),
        _ => None,
    }
}

/// The cells of a range read as far as their sheet is used.
#[derive(Debug, Clone)]
struct Grid {
    /// Row by row.
    values: Vec<Value>,
    width: u32,
    /// The range's own size, unused part included.
    full_height: u32,
    full_width: u32,
}

impl Grid {
    /// The value of this grid at the place `index` has in `other`, a
    /// grid of the same range's shape.
    fn at_index_of(&self, other: &Grid, index: usize) -> Option<Value> {
        let width = usize::try_from(other.width).ok()?.max(1);
        let (row, column) = (index / width, index % width);
        let own = usize::try_from(self.width).ok()?;
        if column >= own {
            return Some(Value::Empty);
        }
        Some(
            self.values
                .get(row * own + column)
                .cloned()
                .unwrap_or(Value::Empty),
        )
    }
}

/// `n` as a count (whole, not negative, at most a sheet's worth).
fn whole_count(n: f64) -> usize {
    numbers::whole(n.trunc().clamp(0.0, 1e9))
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0)
}

/// A count as a number, exact below 2^53.
fn count_f64(n: usize) -> f64 {
    let n = u64::try_from(n).unwrap_or(u64::MAX);
    let high = u32::try_from(n >> 32).unwrap_or(u32::MAX);
    let low = u32::try_from(n & 0xFFFF_FFFF).unwrap_or(0);
    f64::from(high) * 4_294_967_296.0 + f64::from(low)
}

/// A whole number as a number (dates' parts are small).
fn i64_f64(n: i64) -> f64 {
    i32::try_from(n).map_or(f64::NAN, f64::from)
}

/// `n`, or `#NUM!` past what a number holds: as soon as it happens, as
/// in LibreOffice, so no infinity or NaN goes on.
fn finite(n: f64) -> Value {
    if n.is_finite() {
        Value::Number(n)
    } else {
        Value::Error(FormulaError::Number)
    }
}

/// `value` as a number: empty is 0, booleans 1 and 0, text if it reads
/// as one.
pub fn number(value: &Value) -> Result<f64, FormulaError> {
    match value {
        Value::Empty => Ok(0.0),
        Value::Number(n) => Ok(*n),
        Value::Boolean(yes) => Ok(if *yes { 1.0 } else { 0.0 }),
        Value::Text(text) => text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && !text.trim().is_empty())
            .ok_or(FormulaError::Value),
        Value::Error(error) => Err(*error),
    }
}

/// `value` as text: numbers to 15 significant digits, as LibreOffice
/// writes them in text.
pub fn text(value: &Value) -> Result<String, FormulaError> {
    match value {
        Value::Empty => Ok(String::new()),
        Value::Text(text) => Ok(text.clone()),
        Value::Boolean(yes) => Ok((if *yes { "1" } else { "0" }).to_owned()),
        Value::Number(n) => Ok(number_text(*n)),
        Value::Error(error) => Err(*error),
    }
}

/// `n` as LibreOffice writes a number in text: 15 significant digits,
/// without trailing zeros; `1E-015` and `9.99999E+015` past 10^-15 and
/// 10^15 (10^15 itself, one digit, is written out), as LibreOffice 26.8
/// was seen to.
pub fn number_text(n: f64) -> String {
    if n == 0.0 || !n.is_finite() {
        return "0".to_owned();
    }
    let scientific = format!("{n:.14e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
    let digits = mantissa.chars().filter(char::is_ascii_digit).count();
    if exponent >= 16 || exponent <= -15 || (exponent == 15 && digits > 1) {
        let sign = if exponent < 0 { '-' } else { '+' };
        return format!("{mantissa}E{sign}{:03}", exponent.abs());
    }
    // Rounded to 15 digits, then written out in full.
    let rounded: f64 = scientific.parse().unwrap_or(n);
    let places = usize::try_from(14 - exponent).unwrap_or(0);
    let fixed = format!("{rounded:.places$}");
    if fixed.contains('.') {
        fixed.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        fixed
    }
}

/// `value` as a truth: numbers are true unless 0, text `TRUE`/`FALSE`.
fn truth(value: &Value) -> Result<bool, FormulaError> {
    match value {
        Value::Boolean(yes) => Ok(*yes),
        Value::Text(text) if text.eq_ignore_ascii_case("true") => Ok(true),
        Value::Text(text) if text.eq_ignore_ascii_case("false") => Ok(false),
        other => number(other).map(|n| n != 0.0),
    }
}

/// `left op right`, text compared with or without `case`.
fn binary(op: BinaryOp, left: &Value, right: &Value, case: Case) -> Value {
    if let Value::Error(error) = left {
        return Value::Error(*error);
    }
    if let Value::Error(error) = right {
        return Value::Error(*error);
    }
    let arithmetic = |apply: fn(f64, f64) -> Value| match (number(left), number(right)) {
        (Ok(a), Ok(b)) => apply(a, b),
        (Err(error), _) | (_, Err(error)) => Value::Error(error),
    };
    match op {
        BinaryOp::Add => arithmetic(|a, b| finite(a + b)),
        BinaryOp::Subtract => arithmetic(|a, b| finite(a - b)),
        BinaryOp::Multiply => arithmetic(|a, b| finite(a * b)),
        BinaryOp::Divide => arithmetic(|a, b| {
            if b == 0.0 {
                Value::Error(FormulaError::DivideByZero)
            } else {
                finite(a / b)
            }
        }),
        BinaryOp::Power => arithmetic(|a, b| {
            // 0^0 is 1, as in LibreOffice.
            let n = a.powf(b);
            if n.is_finite() {
                Value::Number(n)
            } else {
                Value::Error(FormulaError::Number)
            }
        }),
        BinaryOp::Concatenate => match (text(left), text(right)) {
            (Ok(a), Ok(b)) if a.len() + b.len() <= MAX_FORMULA_TEXT => Value::Text(a + &b),
            (Ok(_), Ok(_)) => Value::Error(FormulaError::Value),
            (Err(error), _) | (_, Err(error)) => Value::Error(error),
        },
        BinaryOp::Equal
        | BinaryOp::NotEqual
        | BinaryOp::Less
        | BinaryOp::LessOrEqual
        | BinaryOp::Greater
        | BinaryOp::GreaterOrEqual => {
            let order = compare(left, right, case);
            Value::Boolean(match op {
                BinaryOp::Equal => order.is_eq(),
                BinaryOp::NotEqual => order.is_ne(),
                BinaryOp::Less => order.is_lt(),
                BinaryOp::LessOrEqual => order.is_le(),
                BinaryOp::Greater => order.is_gt(),
                _ => order.is_ge(),
            })
        }
    }
}

/// How two values order: numbers before text before booleans, text by
/// `case`, an empty cell as 0 or as empty text.
fn compare(left: &Value, right: &Value, case: Case) -> Ordering {
    let rank = |value: &Value| match value {
        Value::Number(_) | Value::Boolean(_) | Value::Empty => 0,
        Value::Text(_) => 1,
        Value::Error(_) => 2,
    };
    let fold = |text: &str| text.to_lowercase();
    match (left, right) {
        (Value::Empty, Value::Text(text)) => "".cmp(text.as_str()),
        (Value::Text(text), Value::Empty) => text.as_str().cmp(""),
        (Value::Text(a), Value::Text(b)) => match fold(a).cmp(&fold(b)) {
            // Equal but for case: then lower first, as LibreOffice's
            // case-sensitive collation has it (`"a"<"A"`).
            Ordering::Equal if case == Case::Sensitive => b.cmp(a),
            order => order,
        },
        (
            Value::Number(_) | Value::Boolean(_) | Value::Empty,
            Value::Number(_) | Value::Boolean(_) | Value::Empty,
        ) => {
            let a = number(left).unwrap_or(0.0);
            let b = number(right).unwrap_or(0.0);
            a.partial_cmp(&b).unwrap_or(Ordering::Equal)
        }
        _ => rank(left).cmp(&rank(right)),
    }
}

/// Whether two values are of a kind lookups compare: numbers (booleans
/// among them) or text.
fn same_kind(a: &Value, b: &Value) -> bool {
    let numeric = |value: &Value| matches!(value, Value::Number(_) | Value::Boolean(_));
    (numeric(a) && numeric(b)) || matches!((a, b), (Value::Text(_), Value::Text(_)))
}

/// The order a sorted lookup expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Order {
    Ascending,
    Descending,
}

/// The last value not past `lookup` in sorted `values`: not greater for
/// ascending, not less for descending; values of other kinds skipped.
fn find_sorted(values: &[Value], lookup: &Value, order: Order) -> Option<usize> {
    let mut found = None;
    for (at, value) in values.iter().enumerate() {
        if !same_kind(value, lookup) {
            continue;
        }
        let order_here = compare(value, lookup, Case::Ignored);
        let within = match order {
            Order::Ascending => order_here.is_le(),
            Order::Descending => order_here.is_ge(),
        };
        if within {
            found = Some(at);
            if order_here.is_eq() {
                break;
            }
        } else {
            break;
        }
    }
    found
}

/// Which way `ROUND` and its kin go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rounding {
    /// `ROUND`: halves away from zero.
    Nearest,
    /// `ROUNDUP`: away from zero.
    Up,
    /// `ROUNDDOWN`: toward zero.
    Down,
}

/// `n` rounded `how` to `places` decimals (to tens for negative places).
/// Taken to 15 significant digits first, as LibreOffice does, so 2.675
/// (stored as 2.67499…) rounds to 2.68 and 0.9999999999 down to 0.
fn round(n: f64, places: f64, how: Rounding) -> f64 {
    let places = places.clamp(-308.0, 15.0);
    let scale = 10_f64.powf(places);
    let scaled = n * scale;
    if !scaled.is_finite() {
        return n;
    }
    let snapped: f64 = format!("{scaled:.14e}").parse().unwrap_or(scaled);
    let rounded = match how {
        Rounding::Up => {
            if snapped.fract() == 0.0 {
                snapped
            } else {
                snapped.trunc() + snapped.signum()
            }
        }
        Rounding::Down => snapped.trunc(),
        Rounding::Nearest => snapped.round(),
    };
    rounded / scale
}

/// The serial date of `year`, `month`, `day`, months and days past their
/// ends carried over, as `DATE` makes them; a year of two digits is
/// from 1930 to 2029, LibreOffice's default.
fn date_serial(year: f64, month: f64, day: f64, null_date: CivilDate) -> Option<f64> {
    let year = numbers::whole(year)?;
    let year = match year {
        0..30 => year + 2000,
        30..100 => year + 1900,
        _ => year,
    };
    let month = numbers::whole(month)?;
    let day = numbers::whole(day)?;
    if !(0..=9999).contains(&year) || month.abs() > 120_000 || day.abs() > 4_000_000 {
        return None;
    }
    let months = year * 12 + month - 1;
    let start = numbers::days_from_civil(months.div_euclid(12), months.rem_euclid(12) + 1, 1);
    let serial =
        start + day - 1 - numbers::days_from_civil(null_date.year, null_date.month, null_date.day);
    Some(i64_f64(serial))
}

/// A criterion of `SUMIF` and `COUNTIF`: `">5"`, `"<>x"`, `"a*"`, `3`.
#[derive(Debug, Clone)]
struct Criterion {
    compare: Compare,
    with: Value,
    /// Text to match, lowercased once: wildcards read, `*` around it for
    /// any part of a cell.
    pattern: Vec<(char, bool)>,
    /// The text a number was read from: `"7"` matches a text cell `7`.
    written: Option<String>,
}

/// How a criterion compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Compare {
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

impl Criterion {
    /// The criterion `value` (`">5"`), read as `settings` say.
    ///
    /// A regular expression that isn't plain text is [`Unsupported`].
    fn of(value: &Value, settings: CalcSettings) -> Result<Self, Unsupported> {
        let Value::Text(text) = value else {
            return Self::exact(value, settings);
        };
        let (compare, rest) = [
            ("<>", Compare::NotEqual),
            ("<=", Compare::LessOrEqual),
            (">=", Compare::GreaterOrEqual),
            ("<", Compare::Less),
            (">", Compare::Greater),
            ("=", Compare::Equal),
        ]
        .into_iter()
        .find_map(|(sign, compare)| text.strip_prefix(sign).map(|rest| (compare, rest)))
        .unwrap_or((Compare::Equal, text.as_str()));
        let with = match rest.trim().parse::<f64>() {
            Ok(n) if n.is_finite() && !rest.trim().is_empty() => Value::Number(n),
            _ if rest.is_empty() => Value::Empty,
            _ => Value::Text(rest.to_owned()),
        };
        let mut criterion = Self::checked(compare, with, settings)?;
        if matches!(criterion.with, Value::Number(_)) {
            criterion.written = Some(rest.trim().to_lowercase());
        }
        Ok(criterion)
    }

    /// Matching `value` itself, as exact lookups do.
    fn exact(value: &Value, settings: CalcSettings) -> Result<Self, Unsupported> {
        Self::checked(Compare::Equal, value.clone(), settings)
    }

    fn checked(compare: Compare, with: Value, settings: CalcSettings) -> Result<Self, Unsupported> {
        let mut patterns = settings.patterns;
        if patterns == Patterns::RegularExpressions {
            match &with {
                Value::Text(text) if text.contains(REGEX_SPECIAL) => {
                    return Err(Unsupported(format!("the regular expression {text:?}")));
                }
                // Plain text is the same either way.
                _ => patterns = Patterns::Plain,
            }
        }
        let pattern = match &with {
            Value::Text(text) => {
                let text = text.to_lowercase();
                let mut pattern = match patterns {
                    Patterns::Wildcards => wildcards(&text),
                    _ => text.chars().map(|c| (c, true)).collect(),
                };
                if settings.whole_cell == WholeCell::Part {
                    pattern.insert(0, ('*', false));
                    pattern.push(('*', false));
                }
                pattern
            }
            _ => Vec::new(),
        };
        Ok(Self {
            compare,
            with,
            pattern,
            written: None,
        })
    }

    /// The most steps matching `value` takes.
    fn cost(&self, value: &Value) -> u64 {
        let length = |n: usize| u64::try_from(n).unwrap_or(u64::MAX).saturating_add(1);
        match value {
            Value::Text(text) => length(self.pattern.len()).saturating_mul(length(text.len())),
            _ => 1,
        }
    }

    fn matches(&self, value: &Value) -> bool {
        match (&self.with, value) {
            // `=` and `""` match empty cells; `<>` those with something.
            (Value::Empty, value) => {
                let empty = matches!(value, Value::Empty) || *value == Value::Text(String::new());
                match self.compare {
                    Compare::Equal => empty,
                    Compare::NotEqual => !empty,
                    _ => false,
                }
            }
            (Value::Text(_), Value::Text(text))
                if matches!(self.compare, Compare::Equal | Compare::NotEqual) =>
            {
                let equal = wildcard(&self.pattern, &text.to_lowercase());
                (self.compare == Compare::Equal) == equal
            }
            (Value::Number(_), Value::Text(text)) if self.written.is_some() => {
                let equal = self.written.as_deref() == Some(text.trim().to_lowercase().as_str());
                match self.compare {
                    Compare::Equal => equal,
                    Compare::NotEqual => !equal,
                    _ => false,
                }
            }
            (with, value) => {
                if !same_kind(with, value) {
                    return self.compare == Compare::NotEqual;
                }
                let order = compare(value, with, Case::Ignored);
                match self.compare {
                    Compare::Equal => order.is_eq(),
                    Compare::NotEqual => order.is_ne(),
                    Compare::Less => order.is_lt(),
                    Compare::LessOrEqual => order.is_le(),
                    Compare::Greater => order.is_gt(),
                    Compare::GreaterOrEqual => order.is_ge(),
                }
            }
        }
    }
}

/// The characters that make a regular expression more than plain text.
const REGEX_SPECIAL: [char; 14] = [
    '.', '[', ']', '(', ')', '{', '}', '*', '+', '?', '|', '^', '$', '\\',
];

/// `pattern` read as wildcards: each character, and whether it stands
/// for itself (`~` makes the next one do so).
fn wildcards(pattern: &str) -> Vec<(char, bool)> {
    let mut out = Vec::new();
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '~' => out.push((chars.next().unwrap_or('~'), true)),
            other => out.push((other, false)),
        }
    }
    out
}

/// Whether `text` matches `pattern` ([`wildcards`]): `*` any run, `?` any
/// one. In steps, the product of their lengths at worst
/// ([`Criterion::cost`]).
fn wildcard(pattern: &[(char, bool)], text: &str) -> bool {
    let text: Vec<char> = text.chars().collect();
    // The classic two-pointer match with one star to go back to.
    let (mut p, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        match pattern.get(p) {
            Some(('*', false)) => {
                star = Some((p, t));
                p += 1;
            }
            Some((c, literal)) if (*c == '?' && !literal) || *c == text[t] => {
                p += 1;
                t += 1;
            }
            _ => match star {
                Some((star_p, star_t)) => {
                    p = star_p + 1;
                    t = star_t + 1;
                    star = Some((star_p, star_t + 1));
                }
                None => return false,
            },
        }
    }
    pattern[p..]
        .iter()
        .all(|(c, literal)| *c == '*' && !literal)
}
