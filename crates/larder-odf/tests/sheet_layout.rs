//! Rows, columns and sheets changed (D-102): cells and references move,
//! merges grow and shrink, runs stay runs; and sorting.

use larder_odf::Bands;
use larder_odf::CellRange;
use larder_odf::CellValue;
use larder_odf::Limits;
use larder_odf::MAX_MERGES_CHANGED;
use larder_odf::MAX_ROWS;
use larder_odf::Package;
use larder_odf::SheetError;
use larder_odf::SortOrder;
use larder_odf::Span;
use larder_odf::Spreadsheet;

/// Noon on 2024-03-01.
const NOW: f64 = 45_352.5;

fn range(row: u32, column: u32, rows: u32, columns: u32) -> CellRange {
    CellRange {
        row,
        column,
        span: Span { rows, columns },
    }
}

fn value_in(spreadsheet: &Spreadsheet, sheet: usize, row: u32, column: u32) -> CellValue {
    spreadsheet
        .sheets()
        .nth(sheet)
        .expect("a sheet")
        .cell(row, column)
        .value
}

fn value(spreadsheet: &Spreadsheet, row: u32, column: u32) -> CellValue {
    value_in(spreadsheet, 0, row, column)
}

fn formula_in(spreadsheet: &Spreadsheet, sheet: usize, row: u32, column: u32) -> Option<String> {
    spreadsheet
        .sheets()
        .nth(sheet)
        .expect("a sheet")
        .cell(row, column)
        .formula
}

fn formula(spreadsheet: &Spreadsheet, row: u32, column: u32) -> Option<String> {
    formula_in(spreadsheet, 0, row, column)
}

/// A new spreadsheet with `typed` entered, each `(row, column, text)`.
fn typed(cells: &[(u32, u32, &str)]) -> Spreadsheet {
    let mut spreadsheet = Spreadsheet::new();
    for (row, column, text) in cells {
        spreadsheet
            .enter(0, *row, *column, text, NOW)
            .expect("it is entered");
    }
    spreadsheet
}

/// A spreadsheet whose body (inside `office:spreadsheet`) is `body`.
fn opened(body: &str) -> Spreadsheet {
    let mut package = Package::new("application/vnd.oasis.opendocument.spreadsheet");
    package.set(
        "content.xml",
        format!(
            "<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
             xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" \
             xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\">\
             <office:body><office:spreadsheet>{body}</office:spreadsheet></office:body>\
             </office:document-content>"
        )
        .into_bytes(),
    );
    Spreadsheet::open(&package.write().expect("it writes"), &Limits::default()).expect("it opens")
}

/// `content.xml` of `spreadsheet` as written and opened again.
fn written(spreadsheet: &Spreadsheet) -> String {
    let again = Spreadsheet::open(
        &spreadsheet.to_bytes().expect("it writes"),
        &Limits::default(),
    )
    .expect("it opens");
    String::from_utf8(
        again
            .package()
            .get("content.xml")
            .expect("content")
            .to_vec(),
    )
    .expect("UTF-8")
}

/// How many rows the table's row elements stand for in `content`.
fn rows_written(content: &str) -> u64 {
    content
        .split("<table:table-row")
        .skip(1)
        .map(|row| {
            let tag = &row[..row.find('>').unwrap_or(row.len())];
            tag.split("table:number-rows-repeated=\"")
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .map_or(1, |n| n.parse::<u64>().expect("a count"))
        })
        .sum()
}

#[test]
fn inserted_rows_move_cells_and_references() {
    let mut spreadsheet = typed(&[
        (0, 0, "1"),
        (1, 0, "2"),
        (2, 0, "=SUM(A1:A2)"),
        (4, 1, "=A2*10"),
    ]);
    spreadsheet
        .insert_bands(0, Bands::Rows, 1, 2, NOW)
        .expect("inserted");
    assert_eq!(value(&spreadsheet, 0, 0), CellValue::Number(1.0));
    assert_eq!(value(&spreadsheet, 1, 0), CellValue::Empty);
    assert_eq!(value(&spreadsheet, 2, 0), CellValue::Empty);
    assert_eq!(value(&spreadsheet, 3, 0), CellValue::Number(2.0));
    assert_eq!(
        formula(&spreadsheet, 4, 0).as_deref(),
        Some("of:=SUM([.A1:.A4])")
    );
    assert_eq!(value(&spreadsheet, 4, 0), CellValue::Number(3.0));
    assert_eq!(formula(&spreadsheet, 6, 1).as_deref(), Some("of:=[.A4]*10"));
    assert_eq!(value(&spreadsheet, 6, 1), CellValue::Number(20.0));
}

#[test]
fn deleted_rows_shrink_ranges_and_end_references() {
    let mut spreadsheet = typed(&[
        (0, 0, "1"),
        (1, 0, "2"),
        (2, 0, "3"),
        (3, 0, "=SUM(A1:A3)"),
        (4, 0, "=A2"),
    ]);
    spreadsheet
        .delete_bands(0, Bands::Rows, 1, 1, NOW)
        .expect("deleted");
    assert_eq!(value(&spreadsheet, 1, 0), CellValue::Number(3.0));
    assert_eq!(
        formula(&spreadsheet, 2, 0).as_deref(),
        Some("of:=SUM([.A1:.A2])")
    );
    assert_eq!(value(&spreadsheet, 2, 0), CellValue::Number(4.0));
    assert_eq!(formula(&spreadsheet, 3, 0).as_deref(), Some("of:=#REF!"));
    // Errors are written as their text (D-095).
    assert_eq!(
        value(&spreadsheet, 3, 0),
        CellValue::Text("#REF!".to_owned())
    );
}

#[test]
fn columns_move_references_from_other_sheets_too() {
    let mut spreadsheet = typed(&[(0, 0, "5"), (0, 1, "7"), (0, 2, "=A1+B1")]);
    let data = spreadsheet.add_sheet(1, "Data").expect("added");
    spreadsheet
        .enter(data, 0, 0, "=Sheet1.B1*2", NOW)
        .expect("entered");
    spreadsheet
        .insert_bands(0, Bands::Columns, 1, 1, NOW)
        .expect("inserted");
    assert_eq!(value(&spreadsheet, 0, 2), CellValue::Number(7.0));
    assert_eq!(
        formula(&spreadsheet, 0, 3).as_deref(),
        Some("of:=[.A1]+[.C1]")
    );
    assert_eq!(
        formula_in(&spreadsheet, data, 0, 0).as_deref(),
        Some("of:=[Sheet1.C1]*2")
    );
    assert_eq!(value_in(&spreadsheet, data, 0, 0), CellValue::Number(14.0));
    spreadsheet
        .delete_bands(0, Bands::Columns, 0, 2, NOW)
        .expect("deleted");
    assert_eq!(value(&spreadsheet, 0, 0), CellValue::Number(7.0));
    assert_eq!(
        formula(&spreadsheet, 0, 1).as_deref(),
        Some("of:=#REF!+[.A1]")
    );
    assert_eq!(
        formula_in(&spreadsheet, data, 0, 0).as_deref(),
        Some("of:=[Sheet1.A1]*2")
    );
    // The other sheet didn't change shape.
    assert_eq!(value_in(&spreadsheet, data, 0, 0), CellValue::Number(14.0));
}

#[test]
fn merges_grow_and_shrink() {
    let mut spreadsheet = typed(&[(1, 0, "merged"), (1, 3, "x")]);
    spreadsheet
        .sheet_mut(0)
        .expect("a sheet")
        .merge(range(1, 0, 3, 2))
        .expect("merged");
    let merges = |spreadsheet: &Spreadsheet| spreadsheet.sheets().next().expect("a sheet").merges();
    // Inserting inside it: it grows, and the new row is covered.
    spreadsheet
        .insert_bands(0, Bands::Rows, 2, 1, NOW)
        .expect("inserted");
    assert_eq!(merges(&spreadsheet), vec![range(1, 0, 4, 2)]);
    let sheet = spreadsheet.sheets().next().expect("a sheet");
    assert!(sheet.cell(2, 1).covered && sheet.cell(2, 0).covered && !sheet.cell(2, 2).covered);
    // Inserting at its first row moves it.
    spreadsheet
        .insert_bands(0, Bands::Rows, 1, 1, NOW)
        .expect("inserted");
    assert_eq!(merges(&spreadsheet), vec![range(2, 0, 4, 2)]);
    // A column inside it.
    spreadsheet
        .insert_bands(0, Bands::Columns, 1, 2, NOW)
        .expect("inserted");
    assert_eq!(merges(&spreadsheet), vec![range(2, 0, 4, 4)]);
    assert_eq!(value(&spreadsheet, 2, 5), CellValue::Text("x".to_owned()));
    let sheet = spreadsheet.sheets().next().expect("a sheet");
    assert!((2..6).all(|row| (1..4).all(|column| sheet.cell(row, column).covered)));
    assert!(!sheet.cell(1, 1).covered && !sheet.cell(6, 1).covered);
    // Deleting through it from above: it shrinks.
    spreadsheet
        .delete_bands(0, Bands::Rows, 0, 3, NOW)
        .expect("deleted");
    assert_eq!(merges(&spreadsheet), vec![range(0, 0, 3, 4)]);
    // Deleting its first column: the next starts it.
    spreadsheet
        .delete_bands(0, Bands::Columns, 0, 1, NOW)
        .expect("deleted");
    assert_eq!(merges(&spreadsheet), vec![range(0, 0, 3, 3)]);
    // Deleting all of it.
    spreadsheet
        .delete_bands(0, Bands::Columns, 0, 3, NOW)
        .expect("deleted");
    assert_eq!(merges(&spreadsheet), Vec::new());
    // "x" was in the merge's first row, deleted with it.
    assert_eq!(value(&spreadsheet, 0, 0), CellValue::Empty);
}

#[test]
fn runs_stay_runs_and_the_sheet_keeps_its_size() {
    let mut spreadsheet = opened(&format!(
        "<table:table table:name=\"T\">\
         <table:table-column table:number-columns-repeated=\"1024\"/>\
         <table:table-row><table:table-cell office:value-type=\"float\" office:value=\"1\"><text:p>1</text:p></table:table-cell>\
         <table:table-cell table:number-columns-repeated=\"1023\"/></table:table-row>\
         <table:table-row table:number-rows-repeated=\"{}\"><table:table-cell table:number-columns-repeated=\"1024\"/></table:table-row>\
         </table:table>",
        MAX_ROWS - 1
    ));
    spreadsheet
        .insert_bands(0, Bands::Rows, 0, 3, NOW)
        .expect("inserted");
    spreadsheet
        .insert_bands(0, Bands::Rows, 500, 1000, NOW)
        .expect("inserted");
    spreadsheet
        .insert_bands(0, Bands::Columns, 0, 2, NOW)
        .expect("inserted");
    assert_eq!(value(&spreadsheet, 3, 2), CellValue::Number(1.0));
    let content = written(&spreadsheet);
    assert_eq!(rows_written(&content), u64::from(MAX_ROWS));
    assert!(
        content.matches("<table:table-row").count() < 10,
        "rows written one by one: {content}"
    );
    spreadsheet
        .delete_bands(0, Bands::Rows, 0, 600, NOW)
        .expect("deleted");
    assert_eq!(
        rows_written(&written(&spreadsheet)),
        u64::from(MAX_ROWS) - 600
    );
}

#[test]
fn nothing_is_pushed_off_the_sheet() {
    let mut spreadsheet = typed(&[(MAX_ROWS - 1, 0, "last")]);
    let before = spreadsheet.clone();
    assert_eq!(
        spreadsheet.insert_bands(0, Bands::Rows, 0, 1, NOW),
        Err(SheetError::NoRoom)
    );
    assert_eq!(spreadsheet, before);
    // Below the last cell there is room.
    assert_eq!(
        spreadsheet
            .insert_bands(0, Bands::Rows, MAX_ROWS - 1, 0, NOW)
            .map(|_| ()),
        Ok(())
    );
    assert_eq!(
        spreadsheet.insert_bands(0, Bands::Rows, MAX_ROWS, 1, NOW),
        Err(SheetError::BadRange)
    );
    assert_eq!(
        spreadsheet.insert_bands(3, Bands::Rows, 0, 1, NOW),
        Err(SheetError::NoSuchSheet)
    );
}

#[test]
fn named_and_print_ranges_follow() {
    let mut spreadsheet = opened(
        "<table:table table:name=\"T\" table:print-ranges=\"$T.$A$1:.$B$1 $T.$A$3:.$B$4\">\
         <table:table-row><table:table-cell/></table:table-row>\
         </table:table>\
         <table:named-expressions>\
         <table:named-range table:name=\"Totals\" table:base-cell-address=\"$T.$A$1\" table:cell-range-address=\"$T.$A$2:.$A$5\"/>\
         <table:named-expression table:name=\"Twice\" table:base-cell-address=\"$T.$A$1\" table:expression=\"of:[.$A$3]*2\"/>\
         </table:named-expressions>",
    );
    spreadsheet
        .delete_bands(0, Bands::Rows, 0, 1, NOW)
        .expect("deleted");
    let content = written(&spreadsheet);
    assert!(
        content.contains("table:print-ranges=\"$T.$A$2:.$B$3\""),
        "{content}"
    );
    assert!(
        content.contains("table:cell-range-address=\"$T.$A$1:.$A$4\""),
        "{content}"
    );
    // The base cell was deleted: it is left as it was.
    assert!(
        content.contains("table:base-cell-address=\"$T.$A$1\""),
        "{content}"
    );
    assert!(
        content.contains("table:expression=\"of:[.$A$2]*2\""),
        "{content}"
    );
}

#[test]
fn renamed_and_removed_sheets_change_references() {
    let mut spreadsheet = typed(&[(0, 0, "=Data.A1+1")]);
    let data = spreadsheet.add_sheet(1, "Data").expect("added");
    spreadsheet.enter(data, 0, 0, "4", NOW).expect("entered");
    spreadsheet.recalculate(NOW).expect("recalculated");
    assert_eq!(value(&spreadsheet, 0, 0), CellValue::Number(5.0));
    spreadsheet.rename_sheet(data, "My data").expect("renamed");
    assert_eq!(
        formula(&spreadsheet, 0, 0).as_deref(),
        Some("of:=['My data'.A1]+1")
    );
    spreadsheet.recalculate(NOW).expect("recalculated");
    assert_eq!(value(&spreadsheet, 0, 0), CellValue::Number(5.0));
    assert!(spreadsheet.remove_sheet(data));
    assert_eq!(formula(&spreadsheet, 0, 0).as_deref(), Some("of:=#REF!+1"));
    spreadsheet.recalculate(NOW).expect("recalculated");
    assert_eq!(
        value(&spreadsheet, 0, 0),
        CellValue::Text("#REF!".to_owned())
    );
}

#[test]
fn sorting_moves_whole_rows() {
    let mut spreadsheet = typed(&[
        (0, 0, "3"),
        (0, 1, "=A1*2"),
        (1, 0, "b"),
        (1, 1, "two"),
        (2, 0, "1"),
        (2, 1, "=A3*2"),
        (3, 1, "empty key"),
        (4, 0, "A"),
        (4, 1, "=$A$1"),
    ]);
    let all = range(0, 0, 5, 2);
    let keys = |spreadsheet: &Spreadsheet| -> Vec<CellValue> {
        (0..5).map(|row| value(spreadsheet, row, 0)).collect()
    };
    spreadsheet
        .sort_range(0, all, 0, SortOrder::Ascending, NOW)
        .expect("sorted");
    assert_eq!(
        keys(&spreadsheet),
        vec![
            CellValue::Number(1.0),
            CellValue::Number(3.0),
            CellValue::Text("A".to_owned()),
            CellValue::Text("b".to_owned()),
            CellValue::Empty,
        ]
    );
    // Formulas went with their rows, relative references moved.
    assert_eq!(formula(&spreadsheet, 0, 1).as_deref(), Some("of:=[.A1]*2"));
    assert_eq!(value(&spreadsheet, 0, 1), CellValue::Number(2.0));
    assert_eq!(value(&spreadsheet, 1, 1), CellValue::Number(6.0));
    assert_eq!(formula(&spreadsheet, 2, 1).as_deref(), Some("of:=[.$A$1]"));
    assert_eq!(
        value(&spreadsheet, 4, 1),
        CellValue::Text("empty key".to_owned())
    );
    spreadsheet
        .sort_range(0, all, 0, SortOrder::Descending, NOW)
        .expect("sorted");
    assert_eq!(
        keys(&spreadsheet),
        vec![
            CellValue::Text("b".to_owned()),
            CellValue::Text("A".to_owned()),
            CellValue::Number(3.0),
            CellValue::Number(1.0),
            CellValue::Empty,
        ]
    );
}

#[test]
fn sorting_refuses_merges_and_keys_outside() {
    let mut spreadsheet = typed(&[(0, 0, "2"), (1, 0, "1")]);
    assert_eq!(
        spreadsheet
            .sort_range(0, range(0, 0, 2, 1), 1, SortOrder::Ascending, NOW)
            .map(|_| ()),
        Err(SheetError::BadRange)
    );
    spreadsheet
        .sheet_mut(0)
        .expect("a sheet")
        .merge(range(1, 1, 2, 1))
        .expect("merged");
    assert_eq!(
        spreadsheet
            .sort_range(0, range(0, 0, 2, 2), 0, SortOrder::Ascending, NOW)
            .map(|_| ()),
        Err(SheetError::Merged)
    );
}

#[test]
fn validations_move_with_their_conditions() {
    let mut spreadsheet = opened(
        "<table:content-validations>\
         <table:content-validation table:name=\"val1\" table:base-cell-address=\"T.B3\" \
         table:condition=\"of:cell-content-is-in-list([.$D$1:.$D$5])\"/>\
         </table:content-validations>\
         <table:table table:name=\"T\"><table:table-row><table:table-cell/></table:table-row>\
         <table:table-row table:number-rows-repeated=\"9\"><table:table-cell/></table:table-row></table:table>",
    );
    spreadsheet
        .insert_bands(0, Bands::Rows, 0, 2, NOW)
        .expect("inserted");
    let content = written(&spreadsheet);
    assert!(
        content.contains("table:base-cell-address=\"T.B5\""),
        "{content}"
    );
    assert!(
        content.contains("table:condition=\"of:cell-content-is-in-list([.$D$3:.$D$7])\""),
        "{content}"
    );
}

#[test]
fn a_merge_started_again_keeps_its_look() {
    let mut spreadsheet = opened(
        "<table:table table:name=\"T\">\
         <table:table-row><table:table-cell table:style-name=\"ce1\" table:number-rows-spanned=\"3\" \
         office:value-type=\"string\"><text:p>top</text:p></table:table-cell></table:table-row>\
         <table:table-row table:number-rows-repeated=\"2\"><table:covered-table-cell/></table:table-row>\
         </table:table>",
    );
    spreadsheet
        .delete_bands(0, Bands::Rows, 0, 1, NOW)
        .expect("deleted");
    let sheet = spreadsheet.sheets().next().expect("a sheet");
    assert_eq!(sheet.merges(), vec![range(0, 0, 2, 1)]);
    assert_eq!(sheet.cell(0, 0).style.as_deref(), Some("ce1"));
}

#[test]
fn too_many_merges_changed_at_once_are_refused() {
    let merges = MAX_MERGES_CHANGED + 1;
    let cell = "<table:table-cell table:number-rows-spanned=\"2\"/>".repeat(merges);
    let covered = "<table:covered-table-cell/>".repeat(merges);
    let mut spreadsheet = opened(&format!(
        "<table:table table:name=\"T\"><table:table-row>{cell}</table:table-row>\
         <table:table-row>{covered}</table:table-row></table:table>"
    ));
    let before = spreadsheet.clone();
    assert_eq!(
        spreadsheet.insert_bands(0, Bands::Rows, 1, 1, NOW),
        Err(SheetError::TooLarge)
    );
    assert_eq!(
        spreadsheet.delete_bands(0, Bands::Rows, 0, 1, NOW),
        Err(SheetError::TooLarge)
    );
    assert_eq!(spreadsheet, before);
}

#[test]
fn the_only_sheet_is_not_deleted() {
    let mut spreadsheet = typed(&[(0, 0, "=Data.A1")]);
    assert_eq!(
        spreadsheet.delete_sheet(0, NOW),
        Err(SheetError::NoSuchSheet)
    );
    let data = spreadsheet.add_sheet(1, "Data").expect("added");
    spreadsheet.enter(data, 0, 0, "3", NOW).expect("entered");
    spreadsheet.recalculate(NOW).expect("recalculated");
    spreadsheet.delete_sheet(data, NOW).expect("deleted");
    assert_eq!(spreadsheet.sheets().count(), 1);
    assert_eq!(
        value(&spreadsheet, 0, 0),
        CellValue::Text("#REF!".to_owned())
    );
}
