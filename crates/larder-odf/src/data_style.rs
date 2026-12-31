//! Number formats: OpenDocument's data styles (D-097), read, shown and
//! written.
//!
//! A data style (`number:number-style`, `number:date-style` and their
//! kin) says how a cell's value is shown: digits, grouping, decimals, a
//! currency symbol, the parts of a date. Conditions (`style:map`) send a
//! value to another style, which is how a format shows negatives in red
//! or zero apart. Decimal and grouping marks follow the style's
//! language; month and day names are English.

use std::collections::HashMap;
use std::sync::Arc;

use crate::Attribute;
use crate::CellValue;
use crate::Element;
use crate::Node;
use crate::XmlDocument;
use crate::element;
use crate::is_xml_char;
use crate::namespace;
use crate::numbers;
use crate::numbers::CivilDate;
use serde::Deserialize;
use serde::Serialize;

/// The most parts a data style has that are read; the rest are left out.
pub const MAX_FORMAT_PARTS: usize = 64;

/// The most conditions a data style has that are read.
pub const MAX_FORMAT_MAPS: usize = 8;

/// How many conditions are followed from one style to the next.
const MAX_MAP_DEPTH: usize = 4;

/// The most digits a part writes or pads to.
const MAX_DIGITS: u8 = 30;

/// The longest text a value is shown as.
const MAX_SHOWN: usize = 1024;

/// The day LibreOffice counts serial dates from (its default null date).
const NULL_DATE: (i64, i64, i64) = (1899, 12, 30);

/// What a data style formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FormatKind {
    /// `number:number-style`.
    Number,
    /// `number:percentage-style`: the value times 100.
    Percentage,
    /// `number:currency-style`.
    Currency,
    /// `number:date-style`.
    Date,
    /// `number:time-style`.
    Time,
    /// `number:boolean-style`.
    Boolean,
    /// `number:text-style`.
    Text,
}

impl FormatKind {
    const ALL: [Self; 7] = [
        Self::Number,
        Self::Percentage,
        Self::Currency,
        Self::Date,
        Self::Time,
        Self::Boolean,
        Self::Text,
    ];

    fn local_name(self) -> &'static str {
        match self {
            Self::Number => "number-style",
            Self::Percentage => "percentage-style",
            Self::Currency => "currency-style",
            Self::Date => "date-style",
            Self::Time => "time-style",
            Self::Boolean => "boolean-style",
            Self::Text => "text-style",
        }
    }
}

/// A number format.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NumberFormat {
    /// What it formats.
    pub kind: FormatKind,
    /// What it shows, in order.
    pub parts: Vec<FormatPart>,
    /// The colour it shows text in, `#rrggbb`.
    pub color: Option<String>,
    /// Conditions sending a value to another format, in order.
    pub maps: Vec<FormatMap>,
    /// The language and country its marks follow: `de`, `DE`.
    pub language: Option<String>,
    /// The country, with the language.
    pub country: Option<String>,
    /// A time format: hours past a day wrap round (`true`, the default)
    /// or count on.
    pub wrap_hours: bool,
}

/// One part of a number format.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FormatPart {
    /// Text shown as it is.
    Text(String),
    /// A number in fixed notation.
    Number(NumberPart),
    /// A number in scientific notation: `1.23E+04`.
    Scientific {
        /// Decimals of the mantissa.
        decimals: u8,
        /// Digits before the point, at least.
        min_integer: u8,
        /// Digits of the exponent, at least.
        min_exponent: u8,
    },
    /// A number as a fraction: `1 1/4`.
    Fraction {
        /// Digits of the whole part, at least; 0 shows none if it is 0.
        min_integer: u8,
        /// Digits of the numerator, at least.
        min_numerator: u8,
        /// The denominator: a fixed one, or at most so many digits.
        denominator: Denominator,
    },
    /// A currency's symbol: `€`.
    Currency(String),
    /// The day of the month; two digits if long.
    Day {
        /// Two digits.
        long: bool,
    },
    /// The month.
    Month {
        /// Two digits, or the full name if textual.
        long: bool,
        /// Its name, not its number.
        textual: bool,
    },
    /// The year: four digits if long, else two.
    Year {
        /// Four digits.
        long: bool,
    },
    /// The day of the week's name, in full if long.
    DayOfWeek {
        /// The full name.
        long: bool,
    },
    /// The era, `AD`.
    Era,
    /// The quarter: `Q1`, or `1st quarter` if long.
    Quarter {
        /// In words.
        long: bool,
    },
    /// The week of the year, as ISO 8601 counts.
    WeekOfYear,
    /// Hours; two digits if long.
    Hours {
        /// Two digits.
        long: bool,
    },
    /// Minutes; two digits if long.
    Minutes {
        /// Two digits.
        long: bool,
    },
    /// Seconds; two digits if long, with decimals.
    Seconds {
        /// Two digits.
        long: bool,
        /// Decimals of the second.
        decimals: u8,
    },
    /// `AM` or `PM`; the hours are then of a 12-hour clock.
    AmPm,
    /// `TRUE` or `FALSE`.
    Boolean,
    /// The cell's text, in a text format.
    TextContent,
}

/// A number in fixed notation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NumberPart {
    /// Decimals shown at most; `None` shows the number as General does.
    pub decimals: Option<u8>,
    /// Decimals shown at least: zeros past them are dropped.
    pub min_decimals: u8,
    /// Digits before the point, at least.
    pub min_integer: u8,
    /// Thousands grouped.
    pub grouping: bool,
    /// The value is divided by this first (1000 shows thousands).
    pub display_factor: f64,
}

/// A fraction's denominator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Denominator {
    /// Always this one: `/4`.
    Fixed(u32),
    /// The nearest fraction with at most this many digits below.
    Digits(u8),
    /// The nearest fraction with a denominator of at most this.
    Most(u32),
}

/// A condition of a number format.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormatMap {
    /// When it applies.
    pub condition: Condition,
    /// The data style it applies, by name.
    pub style: String,
}

/// `value() >= 0` and the like.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Condition {
    /// The comparison.
    pub compare: Compare,
    /// What the value is compared with.
    pub with: f64,
}

/// A comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Compare {
    /// `<`
    Less,
    /// `<=`
    LessOrEqual,
    /// `>`
    Greater,
    /// `>=`
    GreaterOrEqual,
    /// `=`
    Equal,
    /// `!=`
    NotEqual,
}

impl Condition {
    /// Reads `value()>=0`; spaces allowed.
    fn parse(text: &str) -> Option<Self> {
        let rest: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        let rest = rest.strip_prefix("value()")?;
        let (compare, number) = [
            ("<=", Compare::LessOrEqual),
            (">=", Compare::GreaterOrEqual),
            ("!=", Compare::NotEqual),
            ("<", Compare::Less),
            (">", Compare::Greater),
            ("=", Compare::Equal),
        ]
        .into_iter()
        .find_map(|(sign, compare)| rest.strip_prefix(sign).map(|number| (compare, number)))?;
        let with = number.parse::<f64>().ok().filter(|n| n.is_finite())?;
        Some(Self { compare, with })
    }

    fn holds(self, value: f64) -> bool {
        match self.compare {
            Compare::Less => value < self.with,
            Compare::LessOrEqual => value <= self.with,
            Compare::Greater => value > self.with,
            Compare::GreaterOrEqual => value >= self.with,
            Compare::Equal => value == self.with,
            Compare::NotEqual => value != self.with,
        }
    }

    fn written(self) -> String {
        let sign = match self.compare {
            Compare::Less => "<",
            Compare::LessOrEqual => "<=",
            Compare::Greater => ">",
            Compare::GreaterOrEqual => ">=",
            Compare::Equal => "=",
            Compare::NotEqual => "!=",
        };
        format!("value(){sign}{}", self.with)
    }
}

impl NumberFormat {
    fn of(kind: FormatKind, parts: Vec<FormatPart>) -> Self {
        Self {
            kind,
            parts,
            color: None,
            maps: Vec::new(),
            language: None,
            country: None,
            wrap_hours: true,
        }
    }

    /// As General shows numbers: as many decimals as they need, up to
    /// what fits.
    pub fn general() -> Self {
        Self::of(
            FormatKind::Number,
            vec![FormatPart::Number(NumberPart {
                decimals: None,
                min_decimals: 0,
                min_integer: 1,
                grouping: false,
                display_factor: 1.0,
            })],
        )
    }

    /// `decimals` decimals, thousands grouped if `grouping`: `1,234.50`.
    pub fn number(decimals: u8, grouping: bool) -> Self {
        Self::of(
            FormatKind::Number,
            vec![FormatPart::Number(NumberPart {
                decimals: Some(decimals),
                min_decimals: decimals,
                min_integer: 1,
                grouping,
                display_factor: 1.0,
            })],
        )
    }

    /// A percentage with `decimals` decimals: `12.5%`.
    pub fn percentage(decimals: u8) -> Self {
        let mut format = Self::number(decimals, false);
        format.kind = FormatKind::Percentage;
        format.parts.push(FormatPart::Text("%".to_owned()));
        format
    }

    /// An amount with two decimals, grouped, after `symbol`: `€1,234.50`.
    pub fn currency(symbol: &str) -> Self {
        let mut format = Self::number(2, true);
        format.kind = FormatKind::Currency;
        format
            .parts
            .insert(0, FormatPart::Currency(symbol.to_owned()));
        format
    }

    /// Scientific notation with `decimals` decimals: `1.23E+04`.
    pub fn scientific(decimals: u8) -> Self {
        Self::of(
            FormatKind::Number,
            vec![FormatPart::Scientific {
                decimals,
                min_integer: 1,
                min_exponent: 2,
            }],
        )
    }

    /// A date as ISO 8601 writes it: `2024-03-01`.
    pub fn iso_date() -> Self {
        Self::of(
            FormatKind::Date,
            vec![
                FormatPart::Year { long: true },
                FormatPart::Text("-".to_owned()),
                FormatPart::Month {
                    long: true,
                    textual: false,
                },
                FormatPart::Text("-".to_owned()),
                FormatPart::Day { long: true },
            ],
        )
    }

    /// A time of day: `14:30:00`.
    pub fn time() -> Self {
        Self::of(
            FormatKind::Time,
            vec![
                FormatPart::Hours { long: true },
                FormatPart::Text(":".to_owned()),
                FormatPart::Minutes { long: true },
                FormatPart::Text(":".to_owned()),
                FormatPart::Seconds {
                    long: true,
                    decimals: 0,
                },
            ],
        )
    }

    /// Whether a file can hold the format: text XML can hold, digits
    /// within bounds, colours `#rrggbb`, and maps only to formats
    /// `known` says exist.
    pub(crate) fn writable(&self, known: &dyn Fn(&str) -> bool) -> bool {
        let text = |text: &str| text.chars().all(is_xml_char) && text.len() <= MAX_SHOWN;
        let digits = |n: u8| n <= MAX_DIGITS;
        let parts = self.parts.len() <= MAX_FORMAT_PARTS
            && self.parts.iter().all(|part| match part {
                FormatPart::Text(shown) | FormatPart::Currency(shown) => text(shown),
                FormatPart::Number(number) => {
                    number.decimals.is_none_or(digits)
                        && digits(number.min_decimals)
                        && digits(number.min_integer)
                        && number.display_factor.is_finite()
                        && number.display_factor > 0.0
                }
                FormatPart::Scientific {
                    decimals,
                    min_integer,
                    min_exponent,
                } => digits(*decimals) && digits(*min_integer) && *min_exponent <= 5,
                FormatPart::Fraction {
                    min_integer,
                    min_numerator,
                    denominator,
                } => {
                    digits(*min_integer)
                        && *min_numerator <= 9
                        && match denominator {
                            Denominator::Fixed(n) | Denominator::Most(n) => {
                                (1..=999_999_999).contains(n)
                            }
                            Denominator::Digits(n) => (1..=9).contains(n),
                        }
                }
                FormatPart::Seconds { decimals, .. } => *decimals <= 9,
                _ => true,
            });
        let code = |code: &Option<String>| {
            code.as_deref().is_none_or(|code| {
                !code.is_empty()
                    && code.len() <= 8
                    && code.chars().all(|c| c.is_ascii_alphanumeric())
            })
        };
        let colour = self.color.as_deref().is_none_or(|colour| {
            colour.len() == 7
                && colour.starts_with('#')
                && colour.chars().skip(1).all(|c| c.is_ascii_hexdigit())
        });
        parts
            && colour
            && code(&self.language)
            && code(&self.country)
            && self.maps.len() <= MAX_FORMAT_MAPS
            && self
                .maps
                .iter()
                .all(|map| map.condition.with.is_finite() && known(&map.style))
    }
}

/// The data styles of a spreadsheet by name: the automatic ones of
/// `content.xml` before the common ones of `styles.xml`.
#[derive(Debug, Clone, PartialEq)]
pub struct DataStyles {
    formats: HashMap<String, NumberFormat>,
    /// The day serial dates count from: the file's `table:null-date`,
    /// else 1899-12-30.
    null_date: CivilDate,
}

impl Default for DataStyles {
    fn default() -> Self {
        let (year, month, day) = NULL_DATE;
        Self {
            formats: HashMap::new(),
            null_date: CivilDate { year, month, day },
        }
    }
}

impl DataStyles {
    /// The data styles of `styles` and `content`.
    pub fn new(styles: Option<&XmlDocument>, content: &XmlDocument) -> Self {
        let mut formats = HashMap::new();
        let containers = [
            styles.and_then(|styles| styles.root.child(namespace::OFFICE, "styles")),
            content.root.child(namespace::OFFICE, "automatic-styles"),
        ];
        for container in containers.into_iter().flatten() {
            for element in container.elements() {
                if let (Some(name), Some(format)) = (
                    element.attribute(namespace::STYLE, "name"),
                    read_format(element),
                ) {
                    formats.insert(name.to_owned(), format);
                }
            }
        }
        let mut data_styles = Self {
            formats,
            ..Self::default()
        };
        // `table:calculation-settings/table:null-date`, as a date.
        let null_date = content
            .root
            .child(namespace::OFFICE, "body")
            .and_then(|body| body.child(namespace::OFFICE, "spreadsheet"))
            .and_then(|sheets| sheets.child(namespace::TABLE, "calculation-settings"))
            .and_then(|settings| settings.child(namespace::TABLE, "null-date"))
            .and_then(|null| null.attribute(namespace::TABLE, "date-value"))
            .and_then(Moment::of_date)
            .and_then(|moment| moment.date);
        if let Some(null_date) = null_date {
            data_styles.null_date = null_date;
        }
        data_styles
    }

    /// The data style `name`.
    pub fn get(&self, name: &str) -> Option<&NumberFormat> {
        self.formats.get(name)
    }

    /// Adds `format` as `name`, just written.
    pub(crate) fn insert(&mut self, name: &str, format: NumberFormat) {
        self.formats.insert(name.to_owned(), format);
    }

    /// The day serial dates count from.
    pub(crate) fn null_date(&self) -> CivilDate {
        self.null_date
    }

    /// `value` as the data style `name` shows it, or `None` if there is
    /// no such style or it can't show such a value.
    pub fn show(&self, name: &str, value: &CellValue) -> Option<String> {
        let format = self.get(name)?;
        let shown = self.show_with(format, value)?;
        Some(shown.chars().take(MAX_SHOWN).collect())
    }

    /// `value` shown by `format`, or the section its conditions choose:
    /// followed in a loop, [`MAX_MAP_DEPTH`] deep at most, so formats
    /// naming each other end.
    fn show_with(&self, format: &NumberFormat, value: &CellValue) -> Option<String> {
        let number = match value {
            CellValue::Number(n) | CellValue::Percentage(n) => Some(*n),
            CellValue::Currency { amount, .. } => Some(*amount),
            CellValue::Boolean(yes) => Some(if *yes { 1.0 } else { 0.0 }),
            _ => None,
        };
        let mut current = format;
        let mut chosen = false;
        if let Some(number) = number {
            for _ in 0..MAX_MAP_DEPTH {
                let next = current.maps.iter().find_map(|map| {
                    if !map.condition.holds(number) {
                        return None;
                    }
                    self.get(&map.style)
                });
                match next {
                    Some(target) => {
                        current = target;
                        chosen = true;
                    }
                    None => break,
                }
            }
        }
        // A format of sections writes its own signs: LibreOffice shows a
        // value without its sign in any of them (-5 under `[>1000]` shows
        // as 5).
        let sign = if chosen || !current.maps.is_empty() {
            Sign::Absolute
        } else {
            Sign::Signed
        };
        self.show_section(current, value, sign)
    }

    fn show_section(&self, format: &NumberFormat, value: &CellValue, sign: Sign) -> Option<String> {
        let marks = Marks::of(format.language.as_deref());
        match (format.kind, value) {
            (FormatKind::Boolean, CellValue::Boolean(yes)) => {
                Some(join(format, |part| match part {
                    FormatPart::Boolean => Some((if *yes { "TRUE" } else { "FALSE" }).to_owned()),
                    _ => None,
                }))
            }
            (FormatKind::Text, CellValue::Text(text)) => Some(join(format, |part| match part {
                FormatPart::TextContent => Some(text.clone()),
                _ => None,
            })),
            (FormatKind::Date | FormatKind::Time, CellValue::Date(date)) => {
                let moment = Moment::of_date(date)?;
                Some(show_moment(format, &moment))
            }
            (FormatKind::Date | FormatKind::Time, CellValue::Time(time)) => {
                let moment = Moment::of_duration(time)?;
                Some(show_moment(format, &moment))
            }
            (FormatKind::Date | FormatKind::Time, _) => {
                let serial = match value {
                    CellValue::Number(n) | CellValue::Percentage(n) => *n,
                    CellValue::Currency { amount, .. } => *amount,
                    _ => return None,
                };
                let moment = if format.kind == FormatKind::Time {
                    // A time format shows a number as a duration of days.
                    Moment::of_days(serial)?
                } else {
                    Moment::of_serial(serial, self.null_date)?
                };
                Some(show_moment(format, &moment))
            }
            (FormatKind::Number | FormatKind::Percentage | FormatKind::Currency, _) => {
                let mut number = match value {
                    CellValue::Number(n) | CellValue::Percentage(n) => *n,
                    CellValue::Currency { amount, .. } => *amount,
                    CellValue::Boolean(yes) => f64::from(u8::from(*yes)),
                    _ => return None,
                };
                if format.kind == FormatKind::Percentage {
                    number *= 100.0;
                }
                if sign == Sign::Absolute {
                    number = number.abs();
                }
                Some(join(format, |part| show_number_part(part, number, marks)))
            }
            _ => None,
        }
    }
}

/// Whether a number is shown with its minus sign.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sign {
    Signed,
    /// Without: its section writes a sign if it wants one.
    Absolute,
}

/// The parts of `format` shown, `show` giving what isn't plain text.
fn join(format: &NumberFormat, mut show: impl FnMut(&FormatPart) -> Option<String>) -> String {
    let mut out = String::new();
    for part in &format.parts {
        match part {
            FormatPart::Text(text) | FormatPart::Currency(text) => out.push_str(text),
            other => {
                if let Some(shown) = show(other) {
                    out.push_str(&shown);
                }
            }
        }
        if out.len() > MAX_SHOWN {
            break;
        }
    }
    out
}

/// The decimal point and the thousands mark of a language.
#[derive(Debug, Clone, Copy)]
struct Marks {
    point: char,
    group: char,
}

impl Marks {
    fn of(language: Option<&str>) -> Self {
        match language.unwrap_or_default() {
            "de" | "es" | "it" | "nl" | "pt" | "da" | "tr" | "id" | "el" | "ro" | "hr" | "sl"
            | "sr" => Self {
                point: ',',
                group: '.',
            },
            "fr" => Self {
                point: ',',
                group: '\u{202F}',
            },
            "ru" | "pl" | "sv" | "fi" | "cs" | "sk" | "nb" | "nn" | "uk" | "hu" | "bg" | "lt"
            | "lv" | "et" => Self {
                point: ',',
                group: '\u{A0}',
            },
            _ => Self {
                point: '.',
                group: ',',
            },
        }
    }

    /// `shown` (written with `.` and `,`) in these marks.
    fn apply(self, shown: &str) -> String {
        shown
            .chars()
            .map(|c| match c {
                '.' => self.point,
                ',' => self.group,
                other => other,
            })
            .collect()
    }
}

/// A number part of a format, shown for `number`.
fn show_number_part(part: &FormatPart, number: f64, marks: Marks) -> Option<String> {
    match part {
        FormatPart::Number(part) => {
            let scaled = number / part.display_factor;
            let shown = match part.decimals {
                None => numbers::general(scaled),
                Some(decimals) => {
                    let decimals = usize::from(decimals.min(MAX_DIGITS));
                    let fixed = numbers::fixed(scaled, decimals, part.grouping);
                    trim_decimals(&fixed, usize::from(part.min_decimals))
                }
            };
            Some(marks.apply(&pad_integer(
                &shown,
                usize::from(part.min_integer.min(MAX_DIGITS)),
            )))
        }
        FormatPart::Scientific {
            decimals,
            min_exponent,
            ..
        } => {
            let shown = numbers::scientific(number, usize::from((*decimals).min(MAX_DIGITS)));
            let shown = match shown.split_once('E') {
                Some((mantissa, exponent)) => {
                    let (sign, digits) = exponent.split_at(1);
                    let digits = digits.trim_start_matches('0');
                    let width = usize::from((*min_exponent).min(5));
                    format!("{mantissa}E{sign}{digits:0>width$}")
                }
                None => shown,
            };
            Some(marks.apply(&shown))
        }
        FormatPart::Fraction {
            min_integer,
            min_numerator,
            denominator,
        } => Some(fraction(number, *min_integer, *min_numerator, *denominator)),
        FormatPart::Boolean => Some((if number != 0.0 { "TRUE" } else { "FALSE" }).to_owned()),
        _ => None,
    }
}

/// `fixed`, its decimals past `min` dropped where they are zeros.
fn trim_decimals(fixed: &str, min: usize) -> String {
    let Some((whole, decimals)) = fixed.split_once('.') else {
        return fixed.to_owned();
    };
    let kept = decimals.trim_end_matches('0');
    let kept = if kept.len() < min {
        decimals.get(..min).unwrap_or(decimals)
    } else {
        kept
    };
    if kept.is_empty() {
        whole.to_owned()
    } else {
        format!("{whole}.{kept}")
    }
}

/// `shown` with zeros before its digits up to `min` digits before the
/// point; with none, `0.5` shows as `.5`.
fn pad_integer(shown: &str, min: usize) -> String {
    let (sign, rest) = match shown.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", shown),
    };
    // Scientific or other notations aren't padded.
    if rest.contains(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',')) {
        return shown.to_owned();
    }
    let (whole, fraction) = match rest.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (rest, None),
    };
    let digits = whole.chars().filter(char::is_ascii_digit).count();
    let whole = if min == 0 && whole == "0" && fraction.is_some() {
        String::new()
    } else if digits < min {
        format!("{}{whole}", "0".repeat(min - digits))
    } else {
        whole.to_owned()
    };
    match fraction {
        Some(fraction) => format!("{sign}{whole}.{fraction}"),
        None => format!("{sign}{whole}"),
    }
}

/// `number` as a fraction: a whole part (if any, or at least
/// `min_integer` digits), then the nearest fraction with `denominator`.
fn fraction(number: f64, min_integer: u8, min_numerator: u8, denominator: Denominator) -> String {
    let negative = number < 0.0;
    let size = number.abs();
    let whole = size.trunc();
    let part = size - whole;
    let (mut numerator, below) = match denominator {
        Denominator::Fixed(below) => (
            numbers::whole((part * f64::from(below)).round()).unwrap_or(0),
            i64::from(below),
        ),
        Denominator::Digits(digits) => {
            let most = 10_i64.pow(u32::from(digits.clamp(1, 9))) - 1;
            nearest_fraction(part, most)
        }
        Denominator::Most(most) => nearest_fraction(part, i64::from(most.max(1))),
    };
    let mut whole = numbers::whole(whole).unwrap_or(0);
    if numerator == below {
        whole += 1;
        numerator = 0;
    }
    let sign = if negative && (whole != 0 || numerator != 0) {
        "-"
    } else {
        ""
    };
    let width = usize::from(min_numerator.min(9));
    let fraction = format!("{numerator:>width$}/{below}");
    if whole == 0 && min_integer == 0 {
        if numerator == 0 {
            return "0".to_owned();
        }
        // LibreOffice keeps the space the whole part would take.
        return format!("{sign} {fraction}");
    }
    if numerator == 0 {
        return format!("{sign}{whole}");
    }
    format!("{sign}{whole} {fraction}")
}

/// The fraction nearest `part` (from 0 to 1) whose denominator is at
/// most `most`: the continued fraction's convergents, and the best
/// semiconvergent where the next one would be too large.
fn nearest_fraction(part: f64, most: i64) -> (i64, i64) {
    let (mut p0, mut q0, mut p1, mut q1) = (0_i64, 1_i64, 1_i64, 0_i64);
    let mut rest = part;
    // Each term at least doubles the denominator after the first two:
    // 64 terms are past any `i64`.
    for _ in 0..64 {
        let Some(term) = numbers::whole(rest.floor()) else {
            break;
        };
        let next = term
            .checked_mul(q1)
            .and_then(|n| n.checked_add(q0))
            .filter(|q| *q <= most);
        let Some(q2) = next else {
            // The largest semiconvergent within `most`, or the last
            // convergent, whichever is nearer.
            let k = if q1 == 0 { 0 } else { (most - q0) / q1 };
            let semi = (p0 + k * p1, q0 + k * q1);
            let distance = |(n, d): (i64, i64)| ratio(n, d).map_or(f64::MAX, |r| (r - part).abs());
            return if q1 > 0 && distance((p1, q1)) <= distance(semi) {
                (p1, q1)
            } else {
                semi
            };
        };
        let Some(p2) = term.checked_mul(p1).and_then(|n| n.checked_add(p0)) else {
            break;
        };
        (p0, q0, p1, q1) = (p1, q1, p2, q2);
        let fraction = rest - rest.floor();
        if fraction < 1e-12 {
            break;
        }
        rest = 1.0 / fraction;
    }
    if q1 == 0 { (0, 1) } else { (p1, q1) }
}

/// `n / d`, for numbers small enough to be exact.
fn ratio(n: i64, d: i64) -> Option<f64> {
    let n = i32::try_from(n).ok()?;
    let d = i32::try_from(d).ok()?;
    Some(f64::from(n) / f64::from(d))
}

/// A date and time, or a duration, to show.
#[derive(Debug, Clone)]
struct Moment {
    date: Option<CivilDate>,
    /// Seconds into the day, or of the duration.
    seconds: f64,
    /// Whether it is a duration (hours may pass 24).
    duration: bool,
}

/// The date or date and time `text` (`2024-03-01T14:30:00`) as a serial
/// date from `null_date`.
pub(crate) fn date_serial(text: &str, null_date: CivilDate) -> Option<f64> {
    let moment = Moment::of_date(text)?;
    let date = moment.date?;
    let days = numbers::days_from_civil(date.year, date.month, date.day)
        - numbers::days_from_civil(null_date.year, null_date.month, null_date.day);
    let days = i32::try_from(days).ok()?;
    Some(f64::from(days) + moment.seconds / 86_400.0)
}

/// The duration `text` (`PT14H30M00S`) in days.
pub(crate) fn duration_days(text: &str) -> Option<f64> {
    Some(Moment::of_duration(text)?.seconds / 86_400.0)
}

/// The serial date `serial` from `null_date` as a cell writes it:
/// `2024-03-01`, or `2024-03-01T14:30:00` with a time, to the second.
pub(crate) fn serial_text(serial: f64, null_date: CivilDate) -> Option<String> {
    let moment = Moment::of_serial(serial, null_date)?;
    let date = moment.date?;
    let mut seconds = numbers::whole(moment.seconds.round())?;
    let mut date = date;
    if seconds >= 86_400 {
        date = numbers::civil(numbers::days_from_civil(date.year, date.month, date.day) + 1);
        seconds -= 86_400;
    }
    let day = format!("{:04}-{:02}-{:02}", date.year, date.month, date.day);
    Some(if seconds == 0 {
        day
    } else {
        format!(
            "{day}T{:02}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    })
}

/// `days` as a duration a cell writes: `PT36H15M00S`, `-PT1H00M00S`.
pub(crate) fn duration_text(days: f64) -> Option<String> {
    let moment = Moment::of_days(days)?;
    let seconds = numbers::whole(moment.seconds.abs().round())?;
    let sign = if moment.seconds < 0.0 && seconds > 0 {
        "-"
    } else {
        ""
    };
    Some(format!(
        "{sign}PT{:02}H{:02}M{:02}S",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    ))
}

impl Moment {
    /// `2024-03-01` or `2024-03-01T14:30:00.5`.
    fn of_date(text: &str) -> Option<Self> {
        let (date, time) = text.split_once('T').unwrap_or((text, ""));
        let mut fields = date.splitn(3, '-');
        let year = fields.next()?.parse::<i64>().ok()?;
        let month = fields.next()?.parse::<i64>().ok()?;
        let day = fields.next()?.get(..2)?.parse::<i64>().ok()?;
        if !(1..=12).contains(&month) || !(1..=31).contains(&day) || !(-9999..=9999).contains(&year)
        {
            return None;
        }
        let mut seconds = 0.0;
        if !time.is_empty() {
            let time = time.trim_end_matches('Z');
            let mut fields = time.splitn(3, ':');
            let hours = fields.next()?.parse::<u8>().ok()?;
            let minutes = fields.next().unwrap_or("0").parse::<u8>().ok()?;
            let secs = fields.next().unwrap_or("0").parse::<f64>().ok()?;
            if hours > 24 || minutes > 59 || !(0.0..61.0).contains(&secs) {
                return None;
            }
            seconds = f64::from(hours) * 3600.0 + f64::from(minutes) * 60.0 + secs;
        }
        Some(Self {
            date: Some(CivilDate { year, month, day }),
            seconds,
            duration: false,
        })
    }

    /// `PT14H30M00S`, `P1DT2H`, `-PT1H`.
    fn of_duration(text: &str) -> Option<Self> {
        let (negative, text) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let text = text.strip_prefix('P')?;
        let (days, time) = text.split_once('T').unwrap_or((text, ""));
        let mut seconds = 0.0;
        if let Some(days) = days.strip_suffix('D') {
            seconds += days.parse::<f64>().ok()? * 86_400.0;
        } else if !days.is_empty() {
            return None;
        }
        let mut number = String::new();
        for c in time.chars() {
            let unit = match c {
                'H' => 3600.0,
                'M' => 60.0,
                'S' => 1.0,
                _ => {
                    number.push(c);
                    continue;
                }
            };
            seconds += number.parse::<f64>().ok()? * unit;
            number.clear();
        }
        if !number.is_empty() || !seconds.is_finite() || seconds.abs() > 1e12 {
            return None;
        }
        Some(Self {
            date: None,
            seconds: if negative { -seconds } else { seconds },
            duration: true,
        })
    }

    /// A duration of `days` days.
    fn of_days(days: f64) -> Option<Self> {
        if !days.is_finite() || days.abs() > 1e7 {
            return None;
        }
        Some(Self {
            date: None,
            seconds: days * 86_400.0,
            duration: true,
        })
    }

    /// A serial date: days from the null date, the fraction the time.
    fn of_serial(serial: f64, null_date: CivilDate) -> Option<Self> {
        if !serial.is_finite() || serial.abs() > 3e6 {
            return None;
        }
        let days = serial.floor();
        let start = numbers::days_from_civil(null_date.year, null_date.month, null_date.day);
        let date = numbers::civil(start + numbers::whole(days)?);
        Some(Self {
            date: Some(date),
            seconds: (serial - days) * 86_400.0,
            duration: false,
        })
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// `moment` as the date or time `format` shows it.
fn show_moment(format: &NumberFormat, moment: &Moment) -> String {
    let twelve = format.parts.contains(&FormatPart::AmPm);
    let negative = moment.seconds < 0.0;
    let size = moment.seconds.abs();
    let decimals = format
        .parts
        .iter()
        .find_map(|part| match part {
            FormatPart::Seconds { decimals, .. } => Some(*decimals),
            _ => None,
        })
        .unwrap_or(0)
        .min(9);
    // Rounded to what is shown, so 59.9 seconds shows as a minute.
    let scale = 10_f64.powi(i32::from(decimals));
    let size = (size * scale).round() / scale;
    let mut whole = numbers::whole(size.floor()).unwrap_or(0);
    let fraction = size - size.floor();
    // A time rounded up to midnight is the next day's.
    let mut date = moment.date;
    if let Some(day) = date
        && whole >= 86_400
    {
        date = Some(numbers::civil(
            numbers::days_from_civil(day.year, day.month, day.day) + whole / 86_400,
        ));
        whole %= 86_400;
    }
    let marks = Marks::of(format.language.as_deref());
    let total_hours = whole / 3600;
    // A time of day wraps at 24; a duration unless the format counts
    // hours on (`[HH]`).
    let hours = if moment.date.is_some() || format.wrap_hours {
        total_hours % 24
    } else {
        total_hours
    };
    let clock = if twelve {
        match hours % 12 {
            0 => 12,
            other => other,
        }
    } else {
        hours
    };
    let date = date.as_ref();
    let pad = |n: i64, long: bool| {
        if long {
            format!("{n:02}")
        } else {
            n.to_string()
        }
    };
    let mut out = String::new();
    if negative && moment.duration {
        out.push('-');
    }
    for part in &format.parts {
        let shown = match part {
            FormatPart::Text(text) | FormatPart::Currency(text) => text.clone(),
            FormatPart::Day { long } => date.map(|date| pad(date.day, *long)).unwrap_or_default(),
            FormatPart::Month { long, textual } => date
                .map(|date| {
                    let name = usize::try_from(date.month - 1)
                        .ok()
                        .and_then(|index| MONTHS.get(index))
                        .copied()
                        .unwrap_or_default();
                    match (textual, long) {
                        (true, true) => name.to_owned(),
                        (true, false) => name.chars().take(3).collect(),
                        (false, long) => pad(date.month, *long),
                    }
                })
                .unwrap_or_default(),
            FormatPart::Year { long } => date
                .map(|date| {
                    if *long {
                        format!("{:04}", date.year)
                    } else {
                        format!("{:02}", date.year.rem_euclid(100))
                    }
                })
                .unwrap_or_default(),
            FormatPart::DayOfWeek { long } => date
                .map(|date| {
                    let days = numbers::days_from_civil(date.year, date.month, date.day);
                    let name = usize::try_from((days + 4).rem_euclid(7))
                        .ok()
                        .and_then(|index| DAYS.get(index))
                        .copied()
                        .unwrap_or_default();
                    if *long {
                        name.to_owned()
                    } else {
                        name.chars().take(3).collect()
                    }
                })
                .unwrap_or_default(),
            FormatPart::Era => date
                .map(|date| (if date.year > 0 { "AD" } else { "BC" }).to_owned())
                .unwrap_or_default(),
            FormatPart::Quarter { long } => date
                .map(|date| {
                    let quarter = (date.month - 1) / 3 + 1;
                    if *long {
                        let ordinal = ["1st", "2nd", "3rd", "4th"]
                            .get(usize::try_from(quarter - 1).unwrap_or(0))
                            .copied()
                            .unwrap_or("1st");
                        format!("{ordinal} quarter")
                    } else {
                        format!("Q{quarter}")
                    }
                })
                .unwrap_or_default(),
            FormatPart::WeekOfYear => date
                .map(|date| {
                    if iso_weeks(format) {
                        iso_week(date)
                    } else {
                        us_week(date)
                    }
                    .to_string()
                })
                .unwrap_or_default(),
            FormatPart::Hours { long } => pad(clock, *long),
            FormatPart::Minutes { long } => pad((whole / 60) % 60, *long),
            FormatPart::Seconds { long, decimals } => {
                let mut seconds = pad(whole % 60, *long);
                if *decimals > 0 {
                    let digits = usize::from((*decimals).min(9));
                    let shown = format!("{fraction:.digits$}");
                    seconds.push(marks.point);
                    seconds.push_str(shown.get(2..).unwrap_or_default());
                }
                seconds
            }
            FormatPart::AmPm => (if hours < 12 { "AM" } else { "PM" }).to_owned(),
            _ => String::new(),
        };
        out.push_str(&shown);
        if out.len() > MAX_SHOWN {
            break;
        }
    }
    out
}

/// Whether `format` counts weeks as ISO 8601 does (Europe), not as the
/// United States do, LibreOffice's default.
fn iso_weeks(format: &NumberFormat) -> bool {
    let european = Marks::of(format.language.as_deref()).point == ',';
    european || format.country.as_deref() == Some("GB")
}

/// The week of `date` as the United States count: week 1 holds
/// 1 January, and weeks start on Sunday.
fn us_week(date: &CivilDate) -> i64 {
    let days = numbers::days_from_civil(date.year, date.month, date.day);
    let first = numbers::days_from_civil(date.year, 1, 1);
    // Sunday 0.
    let first_weekday = (first + 4).rem_euclid(7);
    // The last days of December may be in next year's first week.
    let next = numbers::days_from_civil(date.year + 1, 1, 1);
    if days >= next - (next + 4).rem_euclid(7) {
        return 1;
    }
    (days - first + first_weekday) / 7 + 1
}

/// The ISO 8601 week of `date`.
fn iso_week(date: &CivilDate) -> i64 {
    let days = numbers::days_from_civil(date.year, date.month, date.day);
    // Monday 0.
    let weekday = (days + 3).rem_euclid(7);
    let thursday = days - weekday + 3;
    let year = numbers::civil(thursday).year;
    let first = numbers::days_from_civil(year, 1, 1);
    (thursday - first) / 7 + 1
}

/// `element` as a number format, if it is a data style.
fn read_format(element: &Element) -> Option<NumberFormat> {
    if element.namespace.as_deref() != Some(namespace::NUMBER) {
        return None;
    }
    let kind = FormatKind::ALL
        .into_iter()
        .find(|kind| element.local_name() == kind.local_name())?;
    let number_attribute = |element: &Element, local| {
        element
            .attribute(namespace::NUMBER, local)
            .map(str::to_owned)
    };
    let mut format = NumberFormat::of(kind, Vec::new());
    format.language = number_attribute(element, "language");
    format.country = number_attribute(element, "country");
    format.wrap_hours =
        element.attribute(namespace::NUMBER, "truncate-on-overflow") != Some("false");
    for child in element.elements() {
        if child.is(namespace::STYLE, "text-properties") {
            format.color = child.attribute(namespace::FO, "color").map(str::to_owned);
            continue;
        }
        if child.is(namespace::STYLE, "map") {
            if format.maps.len() < MAX_FORMAT_MAPS
                && let (Some(condition), Some(style)) = (
                    child
                        .attribute(namespace::STYLE, "condition")
                        .and_then(Condition::parse),
                    child.attribute(namespace::STYLE, "apply-style-name"),
                )
            {
                format.maps.push(FormatMap {
                    condition,
                    style: style.to_owned(),
                });
            }
            continue;
        }
        if format.parts.len() >= MAX_FORMAT_PARTS {
            continue;
        }
        if let Some(part) = read_part(child) {
            format.parts.push(part);
        }
    }
    Some(format)
}

/// A part of a data style.
fn read_part(element: &Element) -> Option<FormatPart> {
    if element.namespace.as_deref() != Some(namespace::NUMBER) {
        return None;
    }
    let attribute = |local| element.attribute(namespace::NUMBER, local);
    let digits = |local, default: u8| {
        attribute(local)
            .and_then(|value| value.trim().parse::<u8>().ok())
            .map_or(default, |n| n.min(MAX_DIGITS))
    };
    let long = attribute("style") == Some("long");
    Some(match element.local_name() {
        "text" => FormatPart::Text(text_of(element)),
        "currency-symbol" => FormatPart::Currency(text_of(element)),
        "number" => FormatPart::Number(NumberPart {
            decimals: attribute("decimal-places")
                .and_then(|value| value.trim().parse::<u8>().ok())
                .map(|n| n.min(MAX_DIGITS)),
            min_decimals: attribute("min-decimal-places")
                .and_then(|value| value.trim().parse::<u8>().ok())
                .map_or_else(|| digits("decimal-places", 0), |n| n.min(MAX_DIGITS)),
            min_integer: digits("min-integer-digits", 0),
            grouping: attribute("grouping") == Some("true"),
            display_factor: attribute("display-factor")
                .and_then(|value| value.trim().parse::<f64>().ok())
                .filter(|n| n.is_finite() && *n > 0.0)
                .unwrap_or(1.0),
        }),
        "scientific-number" => FormatPart::Scientific {
            decimals: digits("decimal-places", 0),
            min_integer: digits("min-integer-digits", 1),
            min_exponent: digits("min-exponent-digits", 2).min(5),
        },
        "fraction" => FormatPart::Fraction {
            min_integer: digits("min-integer-digits", 0),
            min_numerator: digits("min-numerator-digits", 1).min(9),
            denominator: match attribute("denominator-value")
                .and_then(|value| value.trim().parse::<u32>().ok())
                .filter(|n| *n > 0)
            {
                Some(fixed) => Denominator::Fixed(fixed),
                None => match attribute("max-denominator-value")
                    .and_then(|value| value.trim().parse::<u32>().ok())
                    .filter(|n| (1..=999_999_999).contains(n))
                {
                    Some(most) => Denominator::Most(most),
                    None => Denominator::Digits(digits("min-denominator-digits", 1).clamp(1, 9)),
                },
            },
        },
        "day" => FormatPart::Day { long },
        "month" => FormatPart::Month {
            long,
            textual: attribute("textual") == Some("true"),
        },
        "year" => FormatPart::Year { long },
        "day-of-week" => FormatPart::DayOfWeek { long },
        "era" => FormatPart::Era,
        "quarter" => FormatPart::Quarter { long },
        "week-of-year" => FormatPart::WeekOfYear,
        "hours" => FormatPart::Hours { long },
        "minutes" => FormatPart::Minutes { long },
        "seconds" => FormatPart::Seconds {
            long,
            decimals: digits("decimal-places", 0).min(9),
        },
        "am-pm" => FormatPart::AmPm,
        "boolean" => FormatPart::Boolean,
        "text-content" => FormatPart::TextContent,
        _ => return None,
    })
}

/// The text of `element`, `text:s` as a space.
fn text_of(element: &Element) -> String {
    let mut text = String::new();
    for node in &element.children {
        match node {
            Node::Text(chunk) => text.push_str(chunk),
            Node::Element(child) if child.is(namespace::TEXT, "s") => text.push(' '),
            _ => {}
        }
        if text.len() > MAX_SHOWN {
            break;
        }
    }
    text
}

/// The prefixes a data style is written with.
pub(crate) struct DataPrefixes {
    pub(crate) number: String,
    pub(crate) style: String,
    pub(crate) fo: String,
}

/// `format` as a data style element named `name`.
pub(crate) fn data_style_element(
    prefixes: &DataPrefixes,
    name: &str,
    format: &NumberFormat,
) -> Element {
    let attribute = |prefix: &str, uri: &str, local: &str, value: &str| Attribute {
        name: element::qualified(prefix, local),
        namespace: Some(Arc::from(uri)),
        value: value.to_owned(),
    };
    let number =
        |local: &str, value: &str| attribute(&prefixes.number, namespace::NUMBER, local, value);
    let new = |prefix: &str, uri: &str, local: &str, attributes: Vec<Attribute>| Element {
        name: element::qualified(prefix, local),
        namespace: Some(Arc::from(uri)),
        attributes,
        children: Vec::new(),
    };
    let part = |local: &str, attributes: Vec<Attribute>| {
        new(&prefixes.number, namespace::NUMBER, local, attributes)
    };
    let style_attribute =
        |local: &str, value: &str| attribute(&prefixes.style, namespace::STYLE, local, value);
    let long = |long: bool| vec![number("style", if long { "long" } else { "short" })];
    let mut attributes = vec![style_attribute("name", name)];
    if let Some(language) = &format.language {
        attributes.push(number("language", language));
    }
    if let Some(country) = &format.country {
        attributes.push(number("country", country));
    }
    if format.kind == FormatKind::Time && !format.wrap_hours {
        attributes.push(number("truncate-on-overflow", "false"));
    }
    let mut style = part(format.kind.local_name(), attributes);
    if let Some(color) = &format.color {
        style.children.push(Node::Element(new(
            &prefixes.style,
            namespace::STYLE,
            "text-properties",
            vec![attribute(&prefixes.fo, namespace::FO, "color", color)],
        )));
    }
    for format_part in &format.parts {
        let element = match format_part {
            FormatPart::Text(text) | FormatPart::Currency(text) => {
                let local = match format_part {
                    FormatPart::Currency(_) => "currency-symbol",
                    _ => "text",
                };
                let mut element = part(local, Vec::new());
                element.children.push(Node::Text(text.clone()));
                element
            }
            FormatPart::Number(number_part) => {
                let mut attributes = Vec::new();
                if let Some(decimals) = number_part.decimals {
                    attributes.push(number("decimal-places", &decimals.to_string()));
                    attributes.push(number(
                        "min-decimal-places",
                        &number_part.min_decimals.to_string(),
                    ));
                }
                attributes.push(number(
                    "min-integer-digits",
                    &number_part.min_integer.to_string(),
                ));
                if number_part.grouping {
                    attributes.push(number("grouping", "true"));
                }
                if number_part.display_factor != 1.0 {
                    attributes.push(number(
                        "display-factor",
                        &number_part.display_factor.to_string(),
                    ));
                }
                part("number", attributes)
            }
            FormatPart::Scientific {
                decimals,
                min_integer,
                min_exponent,
            } => part(
                "scientific-number",
                vec![
                    number("decimal-places", &decimals.to_string()),
                    number("min-integer-digits", &min_integer.to_string()),
                    number("min-exponent-digits", &min_exponent.to_string()),
                ],
            ),
            FormatPart::Fraction {
                min_integer,
                min_numerator,
                denominator,
            } => {
                let mut attributes = vec![
                    number("min-integer-digits", &min_integer.to_string()),
                    number("min-numerator-digits", &min_numerator.to_string()),
                ];
                match denominator {
                    Denominator::Fixed(below) => {
                        attributes.push(number("denominator-value", &below.to_string()));
                        attributes.push(number(
                            "min-denominator-digits",
                            &below.to_string().len().to_string(),
                        ));
                    }
                    Denominator::Digits(digits) => {
                        attributes.push(number("min-denominator-digits", &digits.to_string()));
                    }
                    Denominator::Most(most) => {
                        attributes.push(number(
                            "min-denominator-digits",
                            &most.to_string().len().to_string(),
                        ));
                        attributes.push(number("max-denominator-value", &most.to_string()));
                    }
                }
                part("fraction", attributes)
            }
            FormatPart::Day { long: is_long } => part("day", long(*is_long)),
            FormatPart::Month {
                long: is_long,
                textual,
            } => {
                let mut attributes = long(*is_long);
                if *textual {
                    attributes.push(number("textual", "true"));
                }
                part("month", attributes)
            }
            FormatPart::Year { long: is_long } => part("year", long(*is_long)),
            FormatPart::DayOfWeek { long: is_long } => part("day-of-week", long(*is_long)),
            FormatPart::Era => part("era", Vec::new()),
            FormatPart::Quarter { long: is_long } => part("quarter", long(*is_long)),
            FormatPart::WeekOfYear => part("week-of-year", Vec::new()),
            FormatPart::Hours { long: is_long } => part("hours", long(*is_long)),
            FormatPart::Minutes { long: is_long } => part("minutes", long(*is_long)),
            FormatPart::Seconds {
                long: is_long,
                decimals,
            } => {
                let mut attributes = long(*is_long);
                if *decimals > 0 {
                    attributes.push(number("decimal-places", &decimals.to_string()));
                }
                part("seconds", attributes)
            }
            FormatPart::AmPm => part("am-pm", Vec::new()),
            FormatPart::Boolean => part("boolean", Vec::new()),
            FormatPart::TextContent => part("text-content", Vec::new()),
        };
        style.children.push(Node::Element(element));
    }
    for map in &format.maps {
        style.children.push(Node::Element(new(
            &prefixes.style,
            namespace::STYLE,
            "map",
            vec![
                style_attribute("condition", &map.condition.written()),
                style_attribute("apply-style-name", &map.style),
            ],
        )));
    }
    style
}
