//! What the reader needs of a font: how its strings split into character
//! codes, the text of each code and how far each moves the pen.

use hayro_cmap::BfString;
use hayro_cmap::CMap;
use hayro_cmap::CMapName;
use hayro_syntax::object::Array;
use hayro_syntax::object::Dict;
use hayro_syntax::object::Name;
use hayro_syntax::object::Number;
use hayro_syntax::object::Object;
use hayro_syntax::object::Stream;

use crate::encoding::BaseEncoding;
use crate::encoding::CodeTable;
use crate::encoding::glyph_text;

/// The width of a glyph whose font gives none, in thousandths of the
/// font size: about an average letter's.
const DEFAULT_WIDTH: f64 = 500.0;

/// The most code ranges read from a CMap: real ones have a handful, and
/// each code is looked up in all of them.
const MAX_CODE_RANGES: usize = 64;

/// The most widths read from a CID font's `W` array.
const MAX_WIDTH_RANGES: usize = 1 << 16;

/// One character code of a string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Code {
    /// Its value, the bytes read big-endian.
    pub(crate) value: u32,
    /// How many bytes it took.
    pub(crate) length: usize,
}

/// A font as the reader uses it.
#[derive(Debug)]
pub(crate) struct Font {
    codes: CodeSpace,
    to_unicode: Option<CMap>,
    /// A simple font's text of each code, without `ToUnicode`.
    table: Option<CodeTable>,
    /// A CID font's map from codes to CIDs, when not the identity.
    cids: Option<CMap>,
    widths: Widths,
    /// Glyph space to text space: a thousandth, or a Type 3 font's own.
    scale: f64,
}

/// How a font's strings split into codes.
#[derive(Debug)]
enum CodeSpace {
    OneByte,
    TwoBytes,
    Ranges(Vec<CodeRange>),
}

/// A range of codes of one length.
#[derive(Debug, Clone, Copy)]
struct CodeRange {
    length: usize,
    low: u32,
    high: u32,
}

/// Glyph widths in glyph space.
#[derive(Debug)]
enum Widths {
    Simple {
        first: u32,
        widths: Vec<f64>,
        missing: f64,
    },
    Cid {
        default: f64,
        /// Sorted by their first CID.
        ranges: Vec<WidthRange>,
    },
}

/// CIDs `first..=last` of width `width`.
#[derive(Debug, Clone, Copy)]
struct WidthRange {
    first: u32,
    last: u32,
    width: f64,
}

/// Decodes a stream within the reader's limits.
pub(crate) type Decode<'d> = dyn FnMut(&Stream<'_>) -> Option<Vec<u8>> + 'd;

impl Font {
    /// The font used before any is chosen, or when one can't be found.
    pub(crate) fn fallback() -> Self {
        Self {
            codes: CodeSpace::OneByte,
            to_unicode: None,
            table: Some(BaseEncoding::Standard.table()),
            cids: None,
            widths: Widths::Simple {
                first: 0,
                widths: Vec::new(),
                missing: DEFAULT_WIDTH,
            },
            scale: 0.001,
        }
    }

    /// Reads the font `dict`, its streams through `decode`.
    pub(crate) fn read(dict: &Dict<'_>, decode: &mut Decode<'_>) -> Self {
        let to_unicode = dict
            .get::<Stream<'_>>(b"ToUnicode")
            .and_then(|stream| decode(&stream))
            .and_then(|data| CMap::parse(&data, |_: CMapName<'_>| None::<&[u8]>));
        if dict.get::<Name<'_>>(b"Subtype").as_deref() == Some(b"Type0") {
            Self::composite(dict, to_unicode, decode)
        } else {
            Self::simple(dict, to_unicode)
        }
    }

    /// A Type 0 font: codes of one to four bytes, through CIDs.
    fn composite(dict: &Dict<'_>, to_unicode: Option<CMap>, decode: &mut Decode<'_>) -> Self {
        let mut cids = None;
        let codes = if let Some(stream) = dict.get::<Stream<'_>>(b"Encoding") {
            cids = decode(&stream)
                .and_then(|data| CMap::parse(&data, |_: CMapName<'_>| None::<&[u8]>));
            cids.as_ref().map_or(CodeSpace::TwoBytes, code_space)
        } else {
            match dict.get::<Name<'_>>(b"Encoding").as_deref() {
                Some(b"Identity-H" | b"Identity-V") | None => CodeSpace::TwoBytes,
                // A predefined CMap, not built in: its code lengths as the
                // ToUnicode map has them, CIDs taken as the codes.
                Some(_) => to_unicode.as_ref().map_or(CodeSpace::TwoBytes, code_space),
            }
        };
        let descendant = dict
            .get::<Array<'_>>(b"DescendantFonts")
            .and_then(|fonts| fonts.iter::<Dict<'_>>().next())
            .unwrap_or_default();
        let default = number(&descendant, b"DW").unwrap_or(1000.0);
        let ranges = descendant
            .get::<Array<'_>>(b"W")
            .map(|widths| cid_widths(&widths))
            .unwrap_or_default();
        Self {
            codes,
            to_unicode,
            table: None,
            cids,
            widths: Widths::Cid { default, ranges },
            scale: 0.001,
        }
    }

    /// A Type 1, TrueType or Type 3 font: codes of one byte.
    fn simple(dict: &Dict<'_>, to_unicode: Option<CMap>) -> Self {
        let symbolic = dict
            .get::<Name<'_>>(b"BaseFont")
            .is_some_and(|name| contains(&name, b"Symbol") || contains(&name, b"Dingbats"));
        let base = |named: Option<Name<'_>>| {
            named
                .and_then(|name| BaseEncoding::named(&name))
                .unwrap_or(if symbolic {
                    BaseEncoding::Empty
                } else {
                    BaseEncoding::Standard
                })
        };
        let table = if let Some(encoding) = dict.get::<Dict<'_>>(b"Encoding") {
            let mut table = base(encoding.get::<Name<'_>>(b"BaseEncoding")).table();
            if let Some(differences) = encoding.get::<Array<'_>>(b"Differences") {
                apply_differences(&mut table, &differences);
            }
            table
        } else {
            base(dict.get::<Name<'_>>(b"Encoding")).table()
        };
        let first = dict.get::<u32>(b"FirstChar").unwrap_or(0);
        let widths = dict
            .get::<Array<'_>>(b"Widths")
            .map(|widths| {
                widths
                    .iter::<Number>()
                    .take(256)
                    .map(|width| width.as_f64())
                    .collect()
            })
            .unwrap_or_default();
        let missing = dict
            .get::<Dict<'_>>(b"FontDescriptor")
            .and_then(|descriptor| number(&descriptor, b"MissingWidth"))
            .filter(|width| *width > 0.0)
            .unwrap_or(DEFAULT_WIDTH);
        let scale = dict
            .get::<Array<'_>>(b"FontMatrix")
            .and_then(|matrix| matrix.iter::<Number>().next())
            .map_or(0.001, |a| a.as_f64());
        Self {
            codes: CodeSpace::OneByte,
            to_unicode,
            table: Some(table),
            cids: None,
            widths: Widths::Simple {
                first,
                widths,
                missing,
            },
            scale,
        }
    }

    /// The codes of `bytes`.
    pub(crate) fn codes<'b>(&'b self, bytes: &'b [u8]) -> impl Iterator<Item = Code> + 'b {
        let mut at = 0;
        std::iter::from_fn(move || {
            let rest = bytes.get(at..).filter(|rest| !rest.is_empty())?;
            let code = self.next_code(rest);
            at += code.length;
            Some(code)
        })
    }

    /// The first code of `bytes`, which aren't empty.
    fn next_code(&self, bytes: &[u8]) -> Code {
        let read = |length: usize| Code {
            value: bytes
                .iter()
                .take(length)
                .fold(0, |value, byte| (value << 8) | u32::from(*byte)),
            length: length.min(bytes.len()),
        };
        match &self.codes {
            CodeSpace::OneByte => read(1),
            CodeSpace::TwoBytes => read(2),
            CodeSpace::Ranges(ranges) => {
                for length in 1..=bytes.len().min(4) {
                    let code = read(length);
                    if ranges.iter().any(|range| {
                        range.length == length && (range.low..=range.high).contains(&code.value)
                    }) {
                        return code;
                    }
                }
                // No range has it: as long as the shortest codes.
                read(ranges.iter().map(|range| range.length).min().unwrap_or(1))
            }
        }
    }

    /// Adds the text of `code` to `text`.
    pub(crate) fn text(&self, code: Code, text: &mut String) {
        if let Some(found) = self
            .to_unicode
            .as_ref()
            .and_then(|map| map.lookup_bf_string(code.value))
        {
            match found {
                BfString::Char(c) => text.push(c),
                BfString::String(found) => text.push_str(&found),
            }
        } else if let Some(table) = &self.table
            && let Ok(at) = usize::try_from(code.value)
            && let Some(Some(found)) = table.get(at)
        {
            text.push_str(found);
        }
    }

    /// How far `code` moves the pen, in text space for a font size of one.
    pub(crate) fn width(&self, code: Code) -> f64 {
        let width = match &self.widths {
            Widths::Simple {
                first,
                widths,
                missing,
            } => code
                .value
                .checked_sub(*first)
                .and_then(|at| usize::try_from(at).ok())
                .and_then(|at| widths.get(at).copied())
                .unwrap_or(*missing),
            Widths::Cid { default, ranges } => {
                let length = u8::try_from(code.length).unwrap_or(4);
                let cid = self
                    .cids
                    .as_ref()
                    .map_or(Some(code.value), |map| {
                        map.lookup_cid_code(code.value, length)
                    })
                    .unwrap_or(0);
                let at = ranges.partition_point(|range| range.first <= cid);
                at.checked_sub(1)
                    .and_then(|at| ranges.get(at))
                    .filter(|range| cid <= range.last)
                    .map_or(*default, |range| range.width)
            }
        };
        width * self.scale
    }
}

/// The code ranges of `map`, or two-byte codes if it has none.
fn code_space(map: &CMap) -> CodeSpace {
    let ranges: Vec<CodeRange> = map
        .codespace_ranges()
        .iter()
        .map(|range| CodeRange {
            length: usize::from(range.byte_len()),
            low: range.low(),
            high: range.high(),
        })
        .filter(|range| (1..=4).contains(&range.length))
        .take(MAX_CODE_RANGES)
        .collect();
    if ranges.is_empty() {
        CodeSpace::TwoBytes
    } else {
        CodeSpace::Ranges(ranges)
    }
}

/// Applies an encoding's `Differences`: a code, then the names of it and
/// the codes after it.
fn apply_differences(table: &mut CodeTable, differences: &Array<'_>) {
    let mut code: Option<usize> = None;
    for item in differences.iter::<Object<'_>>() {
        match item {
            Object::Number(number) => code = usize::try_from(number.as_i64()).ok(),
            Object::Name(name) => {
                if let Some(at) = code
                    && let Some(slot) = table.get_mut(at)
                {
                    *slot = glyph_text(&name).map(String::into_boxed_str);
                }
                code = code.and_then(|at| at.checked_add(1));
            }
            _ => {}
        }
    }
}

/// A CID font's `W` array: `c [w1 w2 ...]` or `first last w`.
fn cid_widths(widths: &Array<'_>) -> Vec<WidthRange> {
    let mut ranges = Vec::new();
    let mut items = widths.iter::<Object<'_>>();
    while ranges.len() < MAX_WIDTH_RANGES {
        let Some(Object::Number(first)) = items.next() else {
            break;
        };
        let Ok(first) = u32::try_from(first.as_i64()) else {
            break;
        };
        match items.next() {
            Some(Object::Array(list)) => {
                for (cid, width) in (first..=u32::MAX).zip(list.iter::<Number>()) {
                    if ranges.len() == MAX_WIDTH_RANGES {
                        break;
                    }
                    ranges.push(WidthRange {
                        first: cid,
                        last: cid,
                        width: width.as_f64(),
                    });
                }
            }
            Some(Object::Number(last)) => {
                let Some(Object::Number(width)) = items.next() else {
                    break;
                };
                let Ok(last) = u32::try_from(last.as_i64()) else {
                    break;
                };
                ranges.push(WidthRange {
                    first,
                    last,
                    width: width.as_f64(),
                });
            }
            _ => break,
        }
    }
    ranges.sort_by_key(|range| range.first);
    ranges
}

/// The number `key` of `dict`.
fn number(dict: &Dict<'_>, key: &[u8]) -> Option<f64> {
    dict.get::<Number>(key).map(|number| number.as_f64())
}

/// Whether `name` contains `part`.
fn contains(name: &[u8], part: &[u8]) -> bool {
    name.windows(part.len()).any(|window| window == part)
}
