//! References kept pointing at the same cells when rows, columns or
//! sheets change (D-102): `[.A5]` becomes `[.A7]` when two rows are
//! inserted above it, `#REF!` when its row is deleted; `[Old.A1]`
//! becomes `['New name'.A1]` when the sheet is renamed. As LibreOffice
//! does, `$` anchors don't keep a reference from moving.
//!
//! Works on the stored text, so what isn't changed is kept as written.

use crate::MAX_COLUMNS;
use crate::MAX_ROWS;
use crate::formula;
use crate::formula_text;
use crate::sheet::Bands;

/// Whether bands are inserted or deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shift {
    /// Inserted.
    Insert,
    /// Deleted.
    Delete,
}

/// What changed in the spreadsheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReferenceEdit<'a> {
    /// `count` rows or columns inserted before `at` in the sheet `sheet`.
    Insert {
        sheet: &'a str,
        bands: Bands,
        at: u32,
        count: u32,
    },
    /// `count` rows or columns from `at` deleted from the sheet `sheet`.
    Delete {
        sheet: &'a str,
        bands: Bands,
        at: u32,
        count: u32,
    },
    /// The sheet `old` is now called `new`.
    Rename { old: &'a str, new: &'a str },
    /// The sheet `sheet` is gone.
    Remove { sheet: &'a str },
}

/// What becomes of one reference.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Edited {
    /// It is as it was.
    Same,
    /// It is now this (inside its brackets).
    Changed(String),
    /// What it named is gone: `#REF!`.
    Gone,
}

/// `stored` (`of:=SUM([.A1:.A5])`), in a cell of the sheet `home`, after
/// `edit`. A formula of another namespace is kept as it is.
pub(crate) fn edited_formula(stored: &str, home: Option<&str>, edit: &ReferenceEdit) -> String {
    if !stored.starts_with("of:") {
        return stored.to_owned();
    }
    let mut out = String::with_capacity(stored.len());
    let mut rest = stored;
    while let Some(c) = rest.chars().next() {
        match c {
            '"' => {
                let end = formula_text::quoted_end(rest, '"').unwrap_or(rest.len());
                out.push_str(&rest[..end]);
                rest = &rest[end..];
            }
            '[' => match formula_text::closing_bracket(rest) {
                Some(end) => {
                    let inside = &rest[1..end];
                    match edited_reference(inside, home, edit) {
                        Edited::Same => out.push_str(&rest[..=end]),
                        Edited::Changed(text) => {
                            out.push('[');
                            out.push_str(&text);
                            out.push(']');
                        }
                        Edited::Gone => out.push_str("#REF!"),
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

/// `address`, a list of references parted by spaces without brackets
/// (`$Sheet1.$A$1:.$B$5`, as named ranges and print ranges hold them),
/// after `edit`: references to what is gone are left out. `None` if
/// every one is gone.
pub(crate) fn edited_address(
    address: &str,
    home: Option<&str>,
    edit: &ReferenceEdit,
) -> Option<String> {
    let mut kept = Vec::new();
    for item in formula_text::split_outside_quotes(address, ' ') {
        if item.is_empty() {
            continue;
        }
        match edited_reference(item, home, edit) {
            Edited::Same => kept.push(item.to_owned()),
            Edited::Changed(text) => kept.push(text),
            Edited::Gone => {}
        }
    }
    (!kept.is_empty()).then(|| kept.join(" "))
}

/// The sheet `address` (`$Sheet1.$A$1`) is on, if it names one.
pub(crate) fn address_sheet(address: &str) -> Option<String> {
    let first = formula_text::split_outside_quotes(address, ' ')
        .into_iter()
        .next()?;
    let first = formula_text::split_outside_quotes(first, ':')
        .into_iter()
        .next()?;
    part(first)?.sheet
}

/// Whether two sheet names are the same, as LibreOffice compares them.
pub(crate) fn same_sheet(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// One place of a reference, read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Part<'t> {
    /// Its sheet as written, `$` and quotes kept, `.` left out; empty
    /// for the sheet of the reference's first place (or the formula's).
    sheet_text: &'t str,
    /// The sheet's name, unquoted.
    sheet: Option<String>,
    /// Its column, from 0, and whether `$` anchors it.
    column: Option<(bool, u32)>,
    /// Its row, from 0, and whether `$` anchors it.
    row: Option<(bool, u32)>,
}

impl Part<'_> {
    /// The place written back, with `sheet_text` as its sheet.
    fn write(&self, sheet_text: &str) -> String {
        let mut out = String::from(sheet_text);
        out.push('.');
        if let Some((anchored, column)) = self.column {
            if anchored {
                out.push('$');
            }
            out.push_str(&formula::column_letters(column));
        }
        if let Some((anchored, row)) = self.row {
            if anchored {
                out.push('$');
            }
            out.push_str(&(u64::from(row) + 1).to_string());
        }
        out
    }

    /// Its place along `bands`.
    fn along(&self, bands: Bands) -> Option<u32> {
        match bands {
            Bands::Rows => self.row.map(|(_, row)| row),
            Bands::Columns => self.column.map(|(_, column)| column),
        }
    }

    /// Itself at `place` along `bands`.
    fn at(&self, bands: Bands, place: u32) -> Self {
        let mut moved = self.clone();
        match bands {
            Bands::Rows => moved.row = moved.row.map(|(anchored, _)| (anchored, place)),
            Bands::Columns => {
                moved.column = moved.column.map(|(anchored, _)| (anchored, place));
            }
        }
        moved
    }
}

/// `part` (`.A1`, `$Sheet2.$B$2`, `'My sheet'.A`, `.3`) read; `None` for
/// what Larder doesn't read (another file's sheet, an error).
fn part(part: &str) -> Option<Part<'_>> {
    let at = formula_text::last_separator(part)?;
    let (sheet_text, cell) = (&part[..at], &part[at + 1..]);
    let sheet = if sheet_text.is_empty() {
        None
    } else {
        let name = sheet_text.strip_prefix('$').unwrap_or(sheet_text);
        if name.starts_with('\'') {
            let end = formula_text::quoted_end(name, '\'')?;
            if end != name.len() {
                // `'file'#$Sheet1`: another file.
                return None;
            }
            Some(name[1..end - 1].replace("''", "'"))
        } else if name.contains('#') {
            return None;
        } else {
            Some(name.to_owned())
        }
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
        return None;
    }
    let column = if letters.is_empty() {
        None
    } else {
        let column = formula::column_number(letters).filter(|column| *column < MAX_COLUMNS)?;
        Some((column_anchored, column))
    };
    let row = if digits.is_empty() {
        None
    } else {
        let row = digits
            .parse::<u32>()
            .ok()
            .filter(|row| (1..=MAX_ROWS).contains(row))?;
        Some((row_anchored, row - 1))
    };
    Some(Part {
        sheet_text,
        sheet,
        column,
        row,
    })
}

/// The reference `inside` its brackets, in the sheet `home`, after
/// `edit`.
fn edited_reference(inside: &str, home: Option<&str>, edit: &ReferenceEdit) -> Edited {
    let texts = formula_text::split_outside_quotes(inside, ':');
    if texts.is_empty() || texts.len() > 2 {
        return Edited::Same;
    }
    let Some(parts) = texts
        .iter()
        .map(|text| part(text))
        .collect::<Option<Vec<_>>>()
    else {
        return Edited::Same;
    };
    // A place without a sheet is on the first place's, that one on the
    // formula's.
    let first_sheet = parts
        .first()
        .and_then(|first| first.sheet.as_deref())
        .or(home);
    let sheets: Vec<Option<&str>> = parts
        .iter()
        .map(|part| part.sheet.as_deref().or(first_sheet))
        .collect();
    match *edit {
        ReferenceEdit::Rename { old, new } => {
            let mut changed = false;
            let written: Vec<String> = parts
                .iter()
                .map(|part| match &part.sheet {
                    Some(name) if same_sheet(name, old) => {
                        changed = true;
                        let anchor = if part.sheet_text.starts_with('$') {
                            "$"
                        } else {
                            ""
                        };
                        let name = formula_text::sheet_for_file(&quoted(new))
                            .unwrap_or_else(|| quoted(new));
                        part.write(&format!("{anchor}{name}"))
                    }
                    _ => part.write(part.sheet_text),
                })
                .collect();
            if changed {
                Edited::Changed(written.join(":"))
            } else {
                Edited::Same
            }
        }
        ReferenceEdit::Remove { sheet } => {
            if sheets.iter().flatten().any(|name| same_sheet(name, sheet)) {
                Edited::Gone
            } else {
                Edited::Same
            }
        }
        ReferenceEdit::Insert {
            sheet,
            bands,
            at,
            count,
        }
        | ReferenceEdit::Delete {
            sheet,
            bands,
            at,
            count,
        } => {
            if !sheets
                .iter()
                .all(|name| name.is_some_and(|name| same_sheet(name, sheet)))
            {
                return Edited::Same;
            }
            let most = match bands {
                Bands::Rows => MAX_ROWS,
                Bands::Columns => MAX_COLUMNS,
            };
            let change = Change {
                at,
                count,
                most,
                shift: if matches!(edit, ReferenceEdit::Insert { .. }) {
                    Shift::Insert
                } else {
                    Shift::Delete
                },
            };
            shifted(&parts, bands, change)
        }
    }
}

/// `name` quoted as a sheet name typed: `'It''s'`.
fn quoted(name: &str) -> String {
    format!("'{}'", name.replace('\'', "''"))
}

/// Bands inserted or deleted, as places.
#[derive(Debug, Clone, Copy)]
struct Change {
    at: u32,
    count: u32,
    /// How many places the sheet has along them.
    most: u32,
    shift: Shift,
}

impl Change {
    /// Where `place` is after the change, `None` if it is gone.
    fn place(self, place: u32) -> Option<u32> {
        let at = u64::from(self.at);
        let count = u64::from(self.count);
        let place = u64::from(place);
        let moved = if self.shift == Shift::Insert {
            if place >= at { place + count } else { place }
        } else if place < at {
            place
        } else if place >= at + count {
            place - count
        } else {
            return None;
        };
        u32::try_from(moved).ok().filter(|moved| *moved < self.most)
    }

    /// Where the places `first` to `last` are after the change: they
    /// grow when bands are inserted inside them and shrink when some are
    /// deleted; `None` if all are gone.
    fn span(self, first: u32, last: u32) -> Option<(u32, u32)> {
        let at = u64::from(self.at);
        let count = u64::from(self.count);
        let (first, last) = (u64::from(first), u64::from(last));
        let (first, last) = if self.shift == Shift::Insert {
            let first = if first >= at { first + count } else { first };
            let last = if last >= at { last + count } else { last };
            (first, last.min(u64::from(self.most) - 1))
        } else {
            let end = at + count;
            if first >= at && last < end {
                return None;
            }
            let first = if first < at {
                first
            } else if first >= end {
                first - count
            } else {
                at
            };
            let last = if last < at {
                last
            } else if last >= end {
                last - count
            } else {
                at - 1
            };
            (first, last)
        };
        if first >= u64::from(self.most) || first > last {
            return None;
        }
        Some((u32::try_from(first).ok()?, u32::try_from(last).ok()?))
    }
}

/// `parts`, a reference all on the changed sheet, after `change` along
/// `bands`.
fn shifted(parts: &[Part<'_>], bands: Bands, change: Change) -> Edited {
    let written = |parts: &[Part<'_>]| {
        parts
            .iter()
            .map(|part| part.write(part.sheet_text))
            .collect::<Vec<_>>()
            .join(":")
    };
    match parts {
        [only] => match only.along(bands) {
            None => Edited::Same,
            Some(place) => match change.place(place) {
                None => Edited::Gone,
                Some(moved) if moved == place => Edited::Same,
                Some(moved) => Edited::Changed(written(&[only.at(bands, moved)])),
            },
        },
        [start, end] => match (start.along(bands), end.along(bands)) {
            (Some(a), Some(b)) => {
                let (first, last) = (a.min(b), a.max(b));
                match change.span(first, last) {
                    None => Edited::Gone,
                    Some((new_first, new_last)) if (new_first, new_last) == (first, last) => {
                        Edited::Same
                    }
                    Some((new_first, new_last)) => {
                        let (new_a, new_b) = if a <= b {
                            (new_first, new_last)
                        } else {
                            (new_last, new_first)
                        };
                        Edited::Changed(written(&[start.at(bands, new_a), end.at(bands, new_b)]))
                    }
                }
            }
            // Whole columns when rows change, and the like.
            _ => Edited::Same,
        },
        _ => Edited::Same,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(sheet: &str, insert: bool, at: u32, count: u32) -> ReferenceEdit<'_> {
        if insert {
            ReferenceEdit::Insert {
                sheet,
                bands: Bands::Rows,
                at,
                count,
            }
        } else {
            ReferenceEdit::Delete {
                sheet,
                bands: Bands::Rows,
                at,
                count,
            }
        }
    }

    #[test]
    fn inserted_rows_move_references_below() {
        let edit = rows("Sheet1", true, 2, 2);
        let home = Some("Sheet1");
        assert_eq!(
            edited_formula("of:=[.A2]+[.A3]", home, &edit),
            "of:=[.A2]+[.A5]"
        );
        assert_eq!(edited_formula("of:=[.$A$3]", home, &edit), "of:=[.$A$5]");
        // A range grows when rows go inside it, not after it.
        assert_eq!(
            edited_formula("of:=SUM([.A1:.A3])", home, &edit),
            "of:=SUM([.A1:.A5])"
        );
        assert_eq!(
            edited_formula("of:=SUM([.A1:.A2])", home, &edit),
            "of:=SUM([.A1:.A2])"
        );
        // Another sheet's references, and strings, stay.
        assert_eq!(
            edited_formula("of:=[.A3]", Some("Other"), &edit),
            "of:=[.A3]"
        );
        assert_eq!(
            edited_formula("of:=[Sheet1.A3]&\"[.A3]\"", Some("Other"), &edit),
            "of:=[Sheet1.A5]&\"[.A3]\""
        );
        // Whole columns don't move with rows.
        assert_eq!(
            edited_formula("of:=SUM([.A:.B])", home, &edit),
            "of:=SUM([.A:.B])"
        );
        // A range's second place is on its first one's sheet.
        assert_eq!(
            edited_formula("of:=SUM([Sheet1.A3:.B4])", Some("Other"), &edit),
            "of:=SUM([Sheet1.A5:.B6])"
        );
    }

    #[test]
    fn deleted_rows_shrink_ranges_and_end_references() {
        let edit = rows("Sheet1", false, 2, 2);
        let home = Some("Sheet1");
        assert_eq!(edited_formula("of:=[.A3]", home, &edit), "of:=#REF!");
        assert_eq!(
            edited_formula("of:=[.A5]+[.A2]", home, &edit),
            "of:=[.A3]+[.A2]"
        );
        assert_eq!(
            edited_formula("of:=SUM([.A1:.A10])", home, &edit),
            "of:=SUM([.A1:.A8])"
        );
        assert_eq!(
            edited_formula("of:=SUM([.A3:.A10])", home, &edit),
            "of:=SUM([.A3:.A8])"
        );
        assert_eq!(
            edited_formula("of:=SUM([.A1:.A4])", home, &edit),
            "of:=SUM([.A1:.A2])"
        );
        assert_eq!(
            edited_formula("of:=SUM([.A3:.B4])", home, &edit),
            "of:=SUM(#REF!)"
        );
        // Rows written backwards stay backwards.
        assert_eq!(
            edited_formula("of:=SUM([.A10:.A1])", home, &edit),
            "of:=SUM([.A8:.A1])"
        );
    }

    #[test]
    fn columns_move_as_rows_do() {
        let edit = ReferenceEdit::Insert {
            sheet: "Sheet1",
            bands: Bands::Columns,
            at: 1,
            count: 1,
        };
        assert_eq!(
            edited_formula("of:=[.B1]+[.A1]+SUM([.A:.C])", Some("Sheet1"), &edit),
            "of:=[.C1]+[.A1]+SUM([.A:.D])"
        );
        let edit = ReferenceEdit::Delete {
            sheet: "Sheet1",
            bands: Bands::Columns,
            at: 0,
            count: 1,
        };
        assert_eq!(
            edited_formula("of:=[.A1]+[.$C$1]", Some("Sheet1"), &edit),
            "of:=#REF!+[.$B$1]"
        );
    }

    #[test]
    fn insertions_past_the_end_end_references() {
        let edit = rows("Sheet1", true, 0, 1);
        let last = format!("of:=[.A{MAX_ROWS}]");
        assert_eq!(edited_formula(&last, Some("Sheet1"), &edit), "of:=#REF!");
        let range = format!("of:=SUM([.A1:.A{MAX_ROWS}])");
        assert_eq!(
            edited_formula(&range, Some("Sheet1"), &edit),
            format!("of:=SUM([.A2:.A{MAX_ROWS}])")
        );
    }

    #[test]
    fn renamed_sheets_are_named_again() {
        let edit = ReferenceEdit::Rename {
            old: "Data",
            new: "Year's data",
        };
        assert_eq!(
            edited_formula(
                "of:=[$Data.A1]+[data.B2:.C3]+[.A1]+[Other.A1]",
                Some("Data"),
                &edit
            ),
            "of:=[$'Year''s data'.A1]+['Year''s data'.B2:.C3]+[.A1]+[Other.A1]"
        );
        let edit = ReferenceEdit::Rename {
            old: "'Odd' one",
            new: "Plain",
        };
        assert_eq!(
            edited_formula("of:=['''Odd'' one'.A1]", None, &edit),
            "of:=[Plain.A1]"
        );
    }

    #[test]
    fn removed_sheets_leave_ref_errors() {
        let edit = ReferenceEdit::Remove { sheet: "Data" };
        assert_eq!(
            edited_formula("of:=[Data.A1]+[.A1]", Some("Main"), &edit),
            "of:=#REF!+[.A1]"
        );
        assert_eq!(
            edited_formula("of:=['file:///x.ods'#$Data.A1]", Some("Main"), &edit),
            "of:=['file:///x.ods'#$Data.A1]"
        );
    }

    #[test]
    fn addresses_lose_what_is_gone() {
        let edit = rows("Sheet1", false, 0, 1);
        assert_eq!(
            edited_address("$Sheet1.$A$1:.$B$1 $Sheet1.$A$3:.$B$4", None, &edit).as_deref(),
            Some("$Sheet1.$A$2:.$B$3")
        );
        assert_eq!(edited_address("$Sheet1.$A$1", None, &edit), None);
        assert_eq!(
            edited_address("$Other.$A$1", None, &edit).as_deref(),
            Some("$Other.$A$1")
        );
    }

    #[test]
    fn other_formulas_are_kept() {
        let edit = rows("Sheet1", true, 0, 1);
        assert_eq!(
            edited_formula("msoxl:=A1", Some("Sheet1"), &edit),
            "msoxl:=A1"
        );
        assert_eq!(
            edited_formula("of:=[.A1", Some("Sheet1"), &edit),
            "of:=[.A1"
        );
    }
}
