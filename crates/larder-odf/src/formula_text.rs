//! Formulas as people type them, and as files store them (D-099):
//! `=SUM(A1:B2;Sheet2.C3)` in the formula bar is
//! `of:=SUM([.A1:.B2];[Sheet2.C3])` in the file.
//!
//! Both ways work on the text, so what a reference says (`$` anchors,
//! how a sheet's name is quoted) is kept as written; the stored form is
//! then checked by [`Formula::parse`].

use crate::Formula;
use crate::FormulaParseError;
use crate::MAX_COLUMNS;
use crate::MAX_FORMULA;
use crate::MAX_ROWS;
use crate::formula;

/// `stored` (`of:=SUM([.A1:.B2])`) as the formula bar shows it:
/// `=SUM(A1:B2)`. A formula of another namespace (`msoxl:=A1`) is
/// shown as it is stored.
pub fn formula_input(stored: &str) -> String {
    let Some(body) = stored.strip_prefix("of:") else {
        return stored.to_owned();
    };
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(c) = rest.chars().next() {
        match c {
            '"' => {
                let end = quoted_end(rest, '"').unwrap_or(rest.len());
                out.push_str(&rest[..end]);
                rest = &rest[end..];
            }
            '[' => match closing_bracket(rest) {
                Some(end) => {
                    out.push_str(&reference_input(&rest[1..end]));
                    rest = &rest[end + 1..];
                }
                None => {
                    out.push_str(rest);
                    rest = "";
                }
            },
            _ => {
                out.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    out
}

/// What is inside a stored reference's brackets, as typed: `.A1:.B2` is
/// `A1:B2`, `$Sheet2.A1` stays.
fn reference_input(inside: &str) -> String {
    split_outside_quotes(inside, ':')
        .iter()
        .map(|part| part.strip_prefix('.').unwrap_or(part).to_owned())
        .collect::<Vec<_>>()
        .join(":")
}

/// The formula typed as `input` (`=SUM(A1:B2)`; arguments apart by `;`
/// or `,`; sheets as `Sheet2.A1`, `'My sheet'.A1` or `Sheet2!A1`) as a
/// file stores it: `of:=SUM([.A1:.B2])`.
///
/// # Errors
/// Not starting with `=`, too long, or not a formula Larder reads.
pub fn formula_from_input(input: &str) -> Result<String, FormulaParseError> {
    let body = input
        .trim_start()
        .strip_prefix('=')
        .ok_or_else(|| FormulaParseError::Syntax("no = first".to_owned()))?;
    if body.len() > MAX_FORMULA {
        return Err(FormulaParseError::TooLarge);
    }
    // The result is at most twice as long as `body` (each reference
    // gains brackets and points); Formula::parse refuses it past
    // MAX_FORMULA.
    let mut out = String::from("of:=");
    let mut rest = body;
    while let Some(c) = rest.chars().next() {
        if c == '"' {
            let end = quoted_end(rest, '"')
                .ok_or_else(|| FormulaParseError::Syntax("unclosed text".to_owned()))?;
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        if c == ',' {
            out.push(';');
            rest = &rest[1..];
            continue;
        }
        if c.is_alphabetic() || matches!(c, '$' | '\'' | '_') || c.is_ascii_digit() {
            let (word, after) = split_word(rest);
            if word.is_empty() {
                out.push(c);
                rest = &rest[c.len_utf8()..];
                continue;
            }
            // A function's name, or a number: as it is.
            if after.trim_start().starts_with('(')
                || is_number_start(word) && !after.starts_with(':')
            {
                if is_number_start(word) {
                    let end = number_end(rest);
                    out.push_str(&rest[..end]);
                    rest = &rest[end..];
                } else {
                    // Names in capitals, as files write them.
                    out.push_str(&word.to_uppercase());
                    rest = after;
                }
                continue;
            }
            // A range: two places apart by `:`.
            if let Some(second_text) = after.strip_prefix(':') {
                let (second, after_second) = split_word(second_text);
                if let (Some(first), Some(second)) = (place(word), place(second))
                    && first.kind == second.kind
                {
                    out.push('[');
                    out.push_str(&first.stored());
                    out.push(':');
                    out.push_str(&second.stored());
                    out.push(']');
                    rest = after_second;
                    continue;
                }
            }
            match place(word) {
                Some(cell) if cell.kind == Kind::Cell => {
                    out.push('[');
                    out.push_str(&cell.stored());
                    out.push(']');
                }
                // A name: TRUE, FALSE, or one Formula::parse refuses; in
                // capitals, as files write them.
                _ => out.push_str(&word.to_uppercase()),
            }
            rest = after;
            continue;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    Formula::parse(&out)?;
    Ok(out)
}

/// Whether `word` starts a number rather than a reference: a digit or
/// point first, and not a row (`1:3` is checked by the caller).
fn is_number_start(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_digit() || c == '.')
}

/// Where the number at the start of `text` ends, exponent included.
fn number_end(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() && (bytes[at].is_ascii_digit() || bytes[at] == b'.') {
        at += 1;
    }
    if at < bytes.len() && matches!(bytes[at], b'e' | b'E') {
        let mut exponent = at + 1;
        if exponent < bytes.len() && matches!(bytes[exponent], b'+' | b'-') {
            exponent += 1;
        }
        if exponent < bytes.len() && bytes[exponent].is_ascii_digit() {
            while exponent < bytes.len() && bytes[exponent].is_ascii_digit() {
                exponent += 1;
            }
            at = exponent;
        }
    }
    at.max(1)
}

/// The word at the start of `text`: letters, digits, `_`, `.`, `!`, `$`
/// and quoted sheet names; and what follows it.
fn split_word(text: &str) -> (&str, &str) {
    let mut end = 0;
    let mut chars = text.char_indices().peekable();
    while let Some(&(at, c)) = chars.peek() {
        if c == '\'' {
            match quoted_end(&text[at..], '\'') {
                Some(length) => {
                    end = at + length;
                    while chars.peek().is_some_and(|(next, _)| *next < end) {
                        chars.next();
                    }
                    continue;
                }
                None => break,
            }
        }
        if c.is_alphanumeric() || matches!(c, '_' | '.' | '!' | '$') {
            end = at + c.len_utf8();
            chars.next();
        } else {
            break;
        }
    }
    (&text[..end], &text[end..])
}

/// What a place names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Cell,
    Column,
    Row,
}

/// A place typed in a formula: its sheet as written for a file (quoted
/// as needed, `$` kept) and the cell, column or row.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    sheet: Option<String>,
    cell: String,
    kind: Kind,
}

impl Place {
    /// As inside a stored reference's brackets: `.A1`, `Sheet2.A1`.
    fn stored(&self) -> String {
        match &self.sheet {
            Some(sheet) => format!("{sheet}.{}", self.cell),
            None => format!(".{}", self.cell),
        }
    }
}

/// `word` as a place, if it is one: `A1`, `$A$1`, `A`, `3`,
/// `Sheet2.A1`, `'My sheet'.A1`, `Sheet2!A1`.
fn place(word: &str) -> Option<Place> {
    let (sheet, cell) = match last_separator(word) {
        Some(at) => (Some(sheet_for_file(&word[..at])?), &word[at + 1..]),
        None => (None, word),
    };
    let (column_part, row_part) = {
        let unanchored = cell.strip_prefix('$').unwrap_or(cell);
        let letters = unanchored
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(unanchored.len());
        let anchor = cell.len() - unanchored.len();
        (&cell[..anchor + letters], &cell[anchor + letters..])
    };
    let letters = column_part.strip_prefix('$').unwrap_or(column_part);
    let digits = row_part.strip_prefix('$').unwrap_or(row_part);
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let column_ok =
        letters.is_empty() || formula::column_number(letters).is_some_and(|c| c < MAX_COLUMNS);
    let row_ok = digits.is_empty()
        || digits
            .parse::<u32>()
            .ok()
            .is_some_and(|row| (1..=MAX_ROWS).contains(&row));
    if !column_ok || !row_ok || (column_part.len() > letters.len() && letters.is_empty()) {
        return None;
    }
    let kind = match (letters.is_empty(), digits.is_empty()) {
        (false, false) => Kind::Cell,
        (false, true) => Kind::Column,
        (true, false) => Kind::Row,
        (true, true) => return None,
    };
    Some(Place {
        sheet,
        cell: cell.to_ascii_uppercase(),
        kind,
    })
}

/// Where the sheet name ends in `word`: its last `.` or `!` outside
/// quotes.
pub(crate) fn last_separator(word: &str) -> Option<usize> {
    let mut quoted = false;
    let mut found = None;
    for (at, c) in word.char_indices() {
        match c {
            '\'' => quoted = !quoted,
            '.' | '!' if !quoted => found = Some(at),
            _ => {}
        }
    }
    found
}

/// A sheet's name as typed (`$`, quotes) as a file writes it: quoted
/// unless it is letters, digits and `_` not starting with a digit.
pub(crate) fn sheet_for_file(typed: &str) -> Option<String> {
    let (anchor, name) = match typed.strip_prefix('$') {
        Some(name) => ("$", name),
        None => ("", typed),
    };
    let name = if name.starts_with('\'') {
        let end = quoted_end(name, '\'')?;
        if end != name.len() {
            return None;
        }
        name[1..end - 1].replace("''", "'")
    } else {
        name.to_owned()
    };
    if name.is_empty() {
        return None;
    }
    let plain = name.chars().all(|c| c.is_alphanumeric() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit());
    Some(if plain {
        format!("{anchor}{name}")
    } else {
        format!("{anchor}'{}'", name.replace('\'', "''"))
    })
}

/// How long the quoted text at the start of `text` is, closing quote
/// included (doubled quotes inside).
pub(crate) fn quoted_end(text: &str, quote: char) -> Option<usize> {
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        if c == quote {
            if chars.peek().is_some_and(|(_, next)| *next == quote) {
                chars.next();
            } else {
                return Some(at + 1);
            }
        }
    }
    None
}

/// Where the `]` closing the reference at the start of `text` is.
pub(crate) fn closing_bracket(text: &str) -> Option<usize> {
    let mut quoted = false;
    for (at, c) in text.char_indices().skip(1) {
        match c {
            '\'' => quoted = !quoted,
            ']' if !quoted => return Some(at),
            _ => {}
        }
    }
    None
}

/// `text` split at `separator` outside quotes.
pub(crate) fn split_outside_quotes(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut quoted = false;
    let mut start = 0;
    for (at, c) in text.char_indices() {
        if c == '\'' {
            quoted = !quoted;
        } else if c == separator && !quoted {
            parts.push(&text[start..at]);
            start = at + c.len_utf8();
        }
    }
    parts.push(&text[start..]);
    parts
}

/// `stored` (`of:=[.A1]+[$Sheet2.B$2]`) as copied `rows` down and
/// `columns` right: references not anchored by `$` move with it, as in
/// LibreOffice; one moved off the sheet becomes `#REF!`. A formula of
/// another namespace is kept as it is.
pub fn moved_formula(stored: &str, rows: i64, columns: i64) -> String {
    if !stored.starts_with("of:") || (rows, columns) == (0, 0) {
        return stored.to_owned();
    }
    let mut out = String::with_capacity(stored.len());
    let mut rest = stored;
    while let Some(c) = rest.chars().next() {
        match c {
            '"' => {
                let end = quoted_end(rest, '"').unwrap_or(rest.len());
                out.push_str(&rest[..end]);
                rest = &rest[end..];
            }
            '[' => match closing_bracket(rest) {
                Some(end) => {
                    let inside = &rest[1..end];
                    let moved: Option<Vec<String>> = split_outside_quotes(inside, ':')
                        .into_iter()
                        .map(|part| moved_place(part, rows, columns))
                        .collect();
                    match moved {
                        Some(parts) => {
                            out.push('[');
                            out.push_str(&parts.join(":"));
                            out.push(']');
                        }
                        None => out.push_str("#REF!"),
                    }
                    rest = &rest[end + 1..];
                }
                None => {
                    out.push_str(rest);
                    rest = "";
                }
            },
            _ => {
                out.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    out
}

/// One place of a stored reference (`.A1`, `$Sheet2.$B2`, `.A`, `.3`)
/// moved by `rows` and `columns`; `None` if it leaves the sheet. A
/// place Larder doesn't read is kept.
fn moved_place(part: &str, rows: i64, columns: i64) -> Option<String> {
    let (sheet, cell) = match last_separator(part) {
        Some(at) => (&part[..=at], &part[at + 1..]),
        None => ("", part),
    };
    let column_anchored = cell.starts_with('$');
    let unanchored = cell.strip_prefix('$').unwrap_or(cell);
    let letters_end = unanchored
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(unanchored.len());
    let (letters, row_part) = unanchored.split_at(letters_end);
    // A row alone (`$3`): its `$` anchors the row.
    let (column_anchored, row_part, row_anchored) = if letters.is_empty() {
        (false, unanchored, column_anchored)
    } else {
        (column_anchored, row_part, row_part.starts_with('$'))
    };
    let digits = row_part.strip_prefix('$').unwrap_or(row_part);
    if !digits.bytes().all(|b| b.is_ascii_digit()) || (letters.is_empty() && digits.is_empty()) {
        return Some(part.to_owned());
    }
    let mut out = String::from(sheet);
    if !letters.is_empty() {
        let Some(column) = formula::column_number(letters) else {
            return Some(part.to_owned());
        };
        let column = if column_anchored {
            i64::from(column)
        } else {
            i64::from(column) + columns
        };
        let column = u32::try_from(column).ok().filter(|c| *c < MAX_COLUMNS)?;
        if column_anchored {
            out.push('$');
        }
        out.push_str(&formula::column_letters(column));
    }
    if !digits.is_empty() {
        let Ok(row) = digits.parse::<i64>() else {
            return Some(part.to_owned());
        };
        let row = if row_anchored { row } else { row + rows };
        let row = u32::try_from(row)
            .ok()
            .filter(|r| (1..=MAX_ROWS).contains(r))?;
        if row_anchored {
            out.push('$');
        }
        out.push_str(&row.to_string());
    }
    Some(out)
}
