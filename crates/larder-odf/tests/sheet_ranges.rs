//! Range changes (D-100): references moved, copy and paste, text from
//! other programs, fill and clear.

use larder_odf::CellRange;
use larder_odf::CellValue;
use larder_odf::Clip;
use larder_odf::Fill;
use larder_odf::Limits;
use larder_odf::MAX_CLIP_TEXT;
use larder_odf::MAX_RANGE_EDIT_CELLS;
use larder_odf::Package;
use larder_odf::SheetError;
use larder_odf::Span;
use larder_odf::Spreadsheet;
use larder_odf::moved_formula;
use larder_odf::read_tsv;

/// Noon on 2024-03-01.
const NOW: f64 = 45_352.5;

fn range(row: u32, column: u32, rows: u32, columns: u32) -> CellRange {
    CellRange {
        row,
        column,
        span: Span { rows, columns },
    }
}

fn value(spreadsheet: &Spreadsheet, row: u32, column: u32) -> CellValue {
    spreadsheet
        .sheets()
        .next()
        .expect("a sheet")
        .cell(row, column)
        .value
}

fn formula(spreadsheet: &Spreadsheet, row: u32, column: u32) -> Option<String> {
    spreadsheet
        .sheets()
        .next()
        .expect("a sheet")
        .cell(row, column)
        .formula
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

#[test]
fn references_move_as_libreoffice_moves_them() {
    let cases = [
        (
            "of:=[.A1]+[.$B$2]+[.$C3]+[.D$4]",
            1,
            1,
            "of:=[.B2]+[.$B$2]+[.$C4]+[.E$4]",
        ),
        ("of:=SUM([.A1:.B2])", 2, 0, "of:=SUM([.A3:.B4])"),
        (
            "of:=SUM([.A:.A];[.3:.$5])",
            1,
            2,
            "of:=SUM([.C:.C];[.4:.$5])",
        ),
        (
            "of:=['My sheet'.A1]+[$Sheet2.$A$1]",
            3,
            0,
            "of:=['My sheet'.A4]+[$Sheet2.$A$1]",
        ),
        ("of:=[.A1]&\"[.A1]\"", 1, 0, "of:=[.A2]&\"[.A1]\""),
        // Off the sheet.
        ("of:=[.A1]+1", -1, 0, "of:=#REF!+1"),
        ("of:=SUM([.A1:.B2])", 0, -1, "of:=SUM(#REF!)"),
        ("of:=[.XFD1]", 0, 1, "of:=#REF!"),
        // Not moved.
        ("of:=[.A1]", 0, 0, "of:=[.A1]"),
        ("msoxl:=A1", 1, 1, "msoxl:=A1"),
    ];
    for (stored, rows, columns, moved) in cases {
        assert_eq!(
            moved_formula(stored, rows, columns),
            moved,
            "{stored} by {rows}, {columns}"
        );
    }
}

#[test]
fn tab_separated_text_reads_as_other_programs_write_it() {
    assert_eq!(
        read_tsv("a\tb\n\"x\ty\"\t\"say \"\"hi\"\"\"\n\"two\nlines\"\t\n"),
        [
            vec!["a", "b"],
            vec!["x\ty", "say \"hi\""],
            vec!["two\nlines", ""],
        ]
    );
    assert_eq!(
        read_tsv("1\t2\r\n3\t4\r\n"),
        [vec!["1", "2"], vec!["3", "4"]]
    );
    assert_eq!(read_tsv("one"), [vec!["one"]]);
    // No text, no rows: pasting it changes nothing.
    assert!(read_tsv("").is_empty());
    assert_eq!(read_tsv("\t"), [vec!["", ""]]);
    // It stops one field past the most a paste takes.
    let huge = "1\t".repeat(30_000);
    let fields: usize = read_tsv(&huge).iter().map(Vec::len).sum();
    assert_eq!(fields, 20_001);
    // A quote inside a field, not at its start, is kept.
    assert_eq!(read_tsv("5\" nail"), [vec!["5\" nail"]]);
}

#[test]
fn copied_ranges_read_back_as_text_and_html() {
    let spreadsheet = typed(&[
        (0, 0, "plain"),
        (0, 1, "tab\there"),
        (1, 0, "say \"hi\""),
        (1, 1, "<b>&"),
    ]);
    let clip = spreadsheet
        .copy_range(0, range(0, 0, 2, 2))
        .expect("a clip");
    let text = clip.text();
    assert_eq!(
        read_tsv(&text),
        [vec!["plain", "tab\there"], vec!["say \"hi\"", "<b>&"]]
    );
    assert_eq!(
        clip.html(),
        "<table><tr><td>plain</td><td>tab\there</td></tr><tr><td>say &quot;hi&quot;</td><td>&lt;b&gt;&amp;</td></tr></table>"
    );
    assert_eq!(
        spreadsheet.copy_range(0, range(0, 0, 200, 101)),
        Err(SheetError::TooLarge),
        "too large"
    );
    assert_eq!(
        spreadsheet.copy_range(1, range(0, 0, 1, 1)),
        Err(SheetError::NoSuchSheet),
        "no such sheet"
    );
}

#[test]
fn pasting_moves_formulas_and_works_them_out() {
    let mut spreadsheet = typed(&[(0, 0, "1"), (1, 0, "2"), (2, 0, "3"), (0, 1, "=A1*10")]);
    let clip = spreadsheet
        .copy_range(0, range(0, 1, 1, 1))
        .expect("a clip");
    let pasted = spreadsheet
        .paste(0, 1, 1, &clip, NOW)
        .expect("pasted")
        .range;
    assert_eq!(pasted, range(1, 1, 1, 1));
    assert_eq!(formula(&spreadsheet, 1, 1).as_deref(), Some("of:=[.A2]*10"));
    assert_eq!(value(&spreadsheet, 1, 1), CellValue::Number(20.0));
    // Pasted elsewhere, its reference moves; left of column A: #REF!.
    let clip = spreadsheet
        .copy_range(0, range(1, 1, 1, 1))
        .expect("a clip");
    spreadsheet.paste(0, 0, 3, &clip, NOW).expect("pasted");
    assert_eq!(formula(&spreadsheet, 0, 3).as_deref(), Some("of:=[.C1]*10"));
    spreadsheet.paste(0, 0, 0, &clip, NOW).expect("pasted");
    assert_eq!(formula(&spreadsheet, 0, 0).as_deref(), Some("of:=#REF!*10"));
    assert_eq!(value(&spreadsheet, 0, 0), CellValue::Text("#REF!".into()));
    // Saved and opened again.
    let bytes = spreadsheet.to_bytes().expect("it writes");
    let again = Spreadsheet::open(&bytes, &Limits::default()).expect("it opens");
    assert_eq!(value(&again, 1, 1), CellValue::Number(20.0));
}

#[test]
fn text_from_other_programs_is_read_as_typed() {
    let mut spreadsheet = typed(&[(0, 0, "4")]);
    let rows = read_tsv("1\t=A1+1\thello\n12%\t2024-03-01\t=SUM(\n");
    let pasted = spreadsheet
        .paste_text(0, 1, 0, &rows, NOW)
        .expect("pasted")
        .range;
    assert_eq!(pasted, range(1, 0, 2, 3));
    assert_eq!(value(&spreadsheet, 1, 0), CellValue::Number(1.0));
    assert_eq!(
        value(&spreadsheet, 1, 1),
        CellValue::Number(5.0),
        "=A1+1 as typed, not moved"
    );
    assert_eq!(value(&spreadsheet, 1, 2), CellValue::Text("hello".into()));
    assert_eq!(value(&spreadsheet, 2, 0), CellValue::Percentage(0.12));
    assert_eq!(
        value(&spreadsheet, 2, 1),
        CellValue::Date("2024-03-01".into())
    );
    assert_eq!(value(&spreadsheet, 2, 2), CellValue::Text("=SUM(".into()));
    // Pasted at the sheet's edge, cut there.
    let pasted = spreadsheet
        .paste_text(0, 3, 16_383, &read_tsv("a\tb\tc"), NOW)
        .expect("pasted")
        .range;
    assert_eq!(pasted, range(3, 16_383, 1, 1));
}

#[test]
fn fills_copy_the_first_row_or_column_on() {
    let mut spreadsheet = typed(&[
        (0, 0, "1"),
        (1, 0, "2"),
        (2, 0, "3"),
        (3, 0, "4"),
        (0, 1, "=A1*10"),
        (0, 2, "$"),
    ]);
    spreadsheet
        .fill(0, range(0, 1, 4, 2), Fill::Down, NOW)
        .expect("filled");
    assert_eq!(value(&spreadsheet, 3, 1), CellValue::Number(40.0));
    assert_eq!(formula(&spreadsheet, 3, 1).as_deref(), Some("of:=[.A4]*10"));
    assert_eq!(value(&spreadsheet, 3, 2), CellValue::Text("$".into()));
    spreadsheet
        .fill(0, range(0, 0, 1, 4), Fill::Right, NOW)
        .expect("filled");
    assert_eq!(value(&spreadsheet, 0, 3), CellValue::Number(1.0));
    assert_eq!(formula(&spreadsheet, 0, 3), None);
}

#[test]
fn clearing_empties_cells_and_what_uses_them_follows() {
    let mut spreadsheet = typed(&[(0, 0, "1"), (1, 0, "2"), (2, 0, "=SUM(A1:A2)")]);
    spreadsheet
        .clear_range(0, range(0, 0, 2, 1), NOW)
        .expect("cleared");
    assert_eq!(value(&spreadsheet, 0, 0), CellValue::Empty);
    assert_eq!(value(&spreadsheet, 2, 0), CellValue::Number(0.0));
    // A whole empty column costs nothing to clear, but more than the
    // limit doesn't clear.
    spreadsheet
        .clear_range(0, range(0, 5, 20_000, 1), NOW)
        .expect("cleared");
    assert_eq!(
        spreadsheet.clear_range(0, range(0, 0, 1_048_576, 16_384), NOW),
        Err(SheetError::TooLarge)
    );
}

#[test]
fn range_changes_past_their_limits_change_nothing() {
    let mut spreadsheet = typed(&[(0, 0, "1")]);
    let before = spreadsheet.clone();
    let rows = vec![vec!["1".to_owned(); 1_000]; 21];
    assert_eq!(
        spreadsheet.paste_text(0, 0, 0, &rows, NOW).map(|_| ()),
        Err(SheetError::TooLarge)
    );
    assert_eq!(
        spreadsheet
            .fill(0, range(0, 0, 20_001, 1), Fill::Down, NOW)
            .map(|_| ()),
        Err(SheetError::TooLarge)
    );
    let clip = Clip {
        row: 0,
        column: 0,
        cells: vec![vec![
            spreadsheet.sheets().next().expect("a sheet").cell(0, 0),
        ]],
    };
    assert_eq!(
        spreadsheet.paste(3, 0, 0, &clip, NOW).map(|_| ()),
        Err(SheetError::NoSuchSheet)
    );
    assert_eq!(spreadsheet, before);
}

#[test]
fn the_largest_paste_is_quick() {
    let mut spreadsheet = Spreadsheet::new();
    let cells = usize::try_from(MAX_RANGE_EDIT_CELLS).expect("small");
    let rows: Vec<Vec<String>> = (0..cells).map(|n| vec![n.to_string()]).collect();
    let started = std::time::Instant::now();
    spreadsheet.paste_text(0, 0, 0, &rows, NOW).expect("pasted");
    assert!(
        started.elapsed().as_secs() < 10,
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(value(&spreadsheet, 19_999, 0), CellValue::Number(19_999.0));
}

// The test below copies 300 KB repeated over 200 cells: past the limit.
const _: () = assert!(
    300_000 * 200 > MAX_CLIP_TEXT,
    "the copy must be over the limit"
);

#[test]
fn long_text_repeated_over_a_range_is_not_copied() {
    // 300 KB repeated over 200 cells: more text than a clip holds.
    let long = "x".repeat(300_000);
    let mut package = Package::new("application/vnd.oasis.opendocument.spreadsheet");
    package.set(
        "content.xml",
        format!(
            "<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
             xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" \
             xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\">\
             <office:body><office:spreadsheet><table:table table:name=\"T\">\
             <table:table-row table:number-rows-repeated=\"1000\"><table:table-cell table:number-columns-repeated=\"20\" \
             office:value-type=\"string\"><text:p>{long}</text:p></table:table-cell></table:table-row>\
             </table:table></office:spreadsheet></office:body></office:document-content>"
        )
        .into_bytes(),
    );
    let spreadsheet = Spreadsheet::open(&package.write().expect("it writes"), &Limits::default())
        .expect("it opens");
    assert_eq!(
        spreadsheet.copy_range(0, range(0, 0, 10, 20)),
        Err(SheetError::TooMuchText)
    );
    let clip = spreadsheet
        .copy_range(0, range(0, 0, 2, 20))
        .expect("a clip");
    assert_eq!(clip.cells[1][19].text.len(), 300_000, "whole");
}

#[test]
fn long_text_repeated_across_columns_is_refused_before_it_is_copied() {
    // 1 MB in one cell repeated over 16,384 columns: refused at once,
    // not after 16 GB of copies.
    let long = "y".repeat(1_000_000);
    let mut package = Package::new("application/vnd.oasis.opendocument.spreadsheet");
    package.set(
        "content.xml",
        format!(
            "<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
             xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" \
             xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\">\
             <office:body><office:spreadsheet><table:table table:name=\"T\">\
             <table:table-row><table:table-cell table:number-columns-repeated=\"16384\" \
             office:value-type=\"string\"><text:p>{long}</text:p></table:table-cell></table:table-row>\
             </table:table></office:spreadsheet></office:body></office:document-content>"
        )
        .into_bytes(),
    );
    let spreadsheet = Spreadsheet::open(&package.write().expect("it writes"), &Limits::default())
        .expect("it opens");
    let started = std::time::Instant::now();
    assert_eq!(
        spreadsheet.copy_range(0, range(0, 0, 1, 16_384)),
        Err(SheetError::TooMuchText)
    );
    assert!(
        started.elapsed().as_secs() < 2,
        "took {:?}",
        started.elapsed()
    );
}

#[test]
fn changes_that_write_nothing_say_so() {
    let mut spreadsheet = typed(&[(0, 0, "1")]);
    let before = spreadsheet.clone();
    let done = spreadsheet
        .paste_text(0, 0, 0, &read_tsv(""), NOW)
        .expect("nothing pasted");
    assert_eq!(done.cells, 0);
    let done = spreadsheet
        .fill(0, range(0, 0, 1, 1), Fill::Down, NOW)
        .expect("nothing filled");
    assert_eq!(done.cells, 0);
    let done = spreadsheet
        .clear_range(0, range(5, 5, 100, 100), NOW)
        .expect("nothing cleared");
    assert_eq!(done.cells, 0);
    assert_eq!(spreadsheet, before);
}

#[test]
fn recalculating_keeps_the_sheet_layout() {
    // Stale results at Z1 and A1000: recalculating writes them where
    // they are, and adds no rows, columns or cells.
    let mut package = Package::new("application/vnd.oasis.opendocument.spreadsheet");
    package.set(
        "content.xml",
        b"<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
          xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" \
          xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\">\
          <office:body><office:spreadsheet><table:table table:name=\"T\">\
          <table:table-column table:number-columns-repeated=\"26\"/>\
          <table:table-row><table:table-cell table:number-columns-repeated=\"25\"/>\
          <table:table-cell table:formula=\"of:=1+1\" office:value-type=\"float\" office:value=\"0\"><text:p>0</text:p></table:table-cell></table:table-row>\
          <table:table-row table:number-rows-repeated=\"998\"><table:table-cell/></table:table-row>\
          <table:table-row><table:table-cell table:formula=\"of:=2+2\" office:value-type=\"float\" office:value=\"0\"><text:p>0</text:p></table:table-cell></table:table-row>\
          </table:table></office:spreadsheet></office:body></office:document-content>"
            .to_vec(),
    );
    let mut spreadsheet =
        Spreadsheet::open(&package.write().expect("it writes"), &Limits::default())
            .expect("it opens");
    spreadsheet.recalculate(NOW).expect("recalculated");
    assert_eq!(value(&spreadsheet, 0, 25), CellValue::Number(2.0));
    assert_eq!(value(&spreadsheet, 999, 0), CellValue::Number(4.0));
    let content = String::from_utf8(
        Spreadsheet::open(
            &spreadsheet.to_bytes().expect("it writes"),
            &Limits::default(),
        )
        .expect("it opens")
        .package()
        .get("content.xml")
        .expect("content")
        .to_vec(),
    )
    .expect("UTF-8");
    assert_eq!(content.matches("<table:table-cell").count(), 4, "{content}");
    assert_eq!(content.matches("<table:table-row").count(), 3, "{content}");
}

#[test]
fn more_references_move_as_libreoffice_moves_them() {
    let cases = [
        ("of:=['a.b!c]d'.A1]", 1, 0, "of:=['a.b!c]d'.A2]"),
        ("of:=['it''s'.$A1]", 0, 1, "of:=['it''s'.$A1]"),
        ("of:=SUM([$S1.A1:$S2.B2])", 1, 1, "of:=SUM([$S1.B2:$S2.C3])"),
        ("of:=SUM([.3:.4])", 0, 5, "of:=SUM([.3:.4])"),
        ("of:=[.#REF!]+[.A1]", 1, 0, "of:=[.#REF!]+[.A2]"),
    ];
    for (stored, rows, columns, moved) in cases {
        assert_eq!(
            moved_formula(stored, rows, columns),
            moved,
            "{stored} by {rows}, {columns}"
        );
    }
}
