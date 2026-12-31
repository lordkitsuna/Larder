//! Spreadsheets opened for editing (D-095): reading cells through
//! repeated runs, changing them, and writing back what wasn't changed as
//! it was.

use larder_odf::Cell;
use larder_odf::CellRange;
use larder_odf::CellValue;
use larder_odf::Limits;
use larder_odf::MAX_COLUMNS;
use larder_odf::MAX_ROWS;
use larder_odf::Package;
use larder_odf::SheetError;
use larder_odf::Span;
use larder_odf::Spreadsheet;
use larder_odf::XmlDocument;

const NAMESPACES: &str = "xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
    xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" \
    xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\" \
    xmlns:calcext=\"urn:org:documentfoundation:names:experimental:calc:xmlns:calcext:1.0\"";

/// An `.ods` file whose `office:spreadsheet` holds `body`.
fn ods(body: &str) -> Vec<u8> {
    let mut package = Package::new("application/vnd.oasis.opendocument.spreadsheet");
    package.set(
        "content.xml",
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <office:document-content {NAMESPACES} office:version=\"1.3\">\
             <office:body><office:spreadsheet>{body}</office:spreadsheet></office:body>\
             </office:document-content>"
        )
        .into_bytes(),
    );
    package.write().expect("the package writes")
}

fn open(bytes: &[u8]) -> Spreadsheet {
    Spreadsheet::open(bytes, &Limits::default()).expect("the spreadsheet opens")
}

/// The spreadsheet written and opened again.
fn reopened(spreadsheet: &Spreadsheet) -> Spreadsheet {
    open(&spreadsheet.to_bytes().expect("the spreadsheet writes"))
}

/// `content.xml` of `bytes`, parsed.
fn content(bytes: &[u8]) -> XmlDocument {
    Package::read(bytes, &Limits::default())
        .expect("the package reads")
        .xml("content.xml", &Limits::default())
        .expect("content.xml reads")
        .expect("content.xml is there")
}

fn fixture() -> Vec<u8> {
    std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/libreoffice-sheet.ods"
    ))
    .expect("the fixture is there")
}

fn text(text: &str) -> CellValue {
    CellValue::Text(text.to_owned())
}

#[test]
fn a_new_spreadsheet_has_one_empty_sheet() {
    let spreadsheet = Spreadsheet::new();
    let names: Vec<&str> = spreadsheet.sheets().map(|sheet| sheet.name()).collect();
    assert_eq!(names, ["Sheet1"]);
    let sheet = spreadsheet.sheets().next().expect("one sheet");
    assert_eq!(
        sheet.used(),
        Span {
            rows: 0,
            columns: 0
        }
    );
    assert_eq!(sheet.cell(0, 0), Cell::empty());
    assert_eq!(
        reopened(&spreadsheet),
        spreadsheet,
        "written back as it was"
    );
}

#[test]
fn libreoffice_cells_are_read() {
    let spreadsheet = open(&fixture());
    let sheet = spreadsheet.sheets().next().expect("one sheet");
    assert_eq!(sheet.name(), "sheet");
    assert_eq!(
        sheet.used(),
        Span {
            rows: 3,
            columns: 2
        }
    );
    assert_eq!(sheet.cell(0, 1).value, text("b"));
    assert_eq!(sheet.cell(1, 0).value, CellValue::Number(1.0));
    let sum = sheet.cell(2, 0);
    assert_eq!(sum.value, CellValue::Number(3.0));
    assert_eq!(sum.formula.as_deref(), Some("of:=[.A2]+[.B2]"));
    assert_eq!(sum.text, "3");
    assert_eq!(sheet.cell(7, 9), Cell::empty(), "past the end");
}

#[test]
fn unchanged_files_write_back_their_content() {
    let original = fixture();
    let written = open(&original).to_bytes().expect("it writes");
    assert_eq!(content(&written), content(&original));
    // The other parts too, byte for byte.
    let before = Package::read(&original, &Limits::default()).expect("it reads");
    let after = Package::read(&written, &Limits::default()).expect("it reads");
    for entry in before.entries() {
        if entry.path != "content.xml" {
            assert_eq!(
                after.get(&entry.path),
                Some(entry.data.as_slice()),
                "{} kept",
                entry.path
            );
        }
    }
}

#[test]
fn value_types_are_read() {
    let spreadsheet = open(&ods("<table:table table:name=\"T\"><table:table-row>\
         <table:table-cell office:value-type=\"percentage\" office:value=\"0.25\"><text:p>25%</text:p></table:table-cell>\
         <table:table-cell office:value-type=\"currency\" office:currency=\"EUR\" office:value=\"9.5\"><text:p>9,50 €</text:p></table:table-cell>\
         <table:table-cell office:value-type=\"date\" office:date-value=\"2024-03-01\"><text:p>01/03/24</text:p></table:table-cell>\
         <table:table-cell office:value-type=\"time\" office:time-value=\"PT14H30M00S\"><text:p>14:30</text:p></table:table-cell>\
         <table:table-cell office:value-type=\"boolean\" office:boolean-value=\"true\"><text:p>TRUE</text:p></table:table-cell>\
         <table:table-cell office:value-type=\"string\" calcext:value-type=\"error\" table:formula=\"of:=1/0\"><text:p>#DIV/0!</text:p></table:table-cell>\
         <table:table-cell office:value-type=\"string\"><text:p>two</text:p><text:p>lines<text:s text:c=\"3\"/>and<text:tab/>tab</text:p></table:table-cell>\
         <table:table-cell office:value-type=\"float\" office:value=\"oops\"><text:p>oops</text:p></table:table-cell>\
         <table:table-cell><text:p>no type</text:p></table:table-cell>\
         </table:table-row></table:table>"));
    let sheet = spreadsheet.sheets().next().expect("one sheet");
    let values: Vec<CellValue> = (0..9).map(|column| sheet.cell(0, column).value).collect();
    assert_eq!(
        values,
        [
            CellValue::Percentage(0.25),
            CellValue::Currency {
                amount: 9.5,
                currency: "EUR".to_owned()
            },
            CellValue::Date("2024-03-01".to_owned()),
            CellValue::Time("PT14H30M00S".to_owned()),
            CellValue::Boolean(true),
            CellValue::Error("#DIV/0!".to_owned()),
            text("two\nlines   and\ttab"),
            text("oops"),
            text("no type"),
        ]
    );
}

#[test]
fn repeated_runs_are_split_only_where_changed() {
    // A billion rows of two billion cells: one element each.
    let bytes = ods("<table:table table:name=\"Big\">\
         <table:table-column table:number-columns-repeated=\"16384\"/>\
         <table:table-row table:number-rows-repeated=\"1000000000\">\
         <table:table-cell table:number-columns-repeated=\"2000000000\"/></table:table-row>\
         </table:table>");
    let mut spreadsheet = open(&bytes);
    let sheet = spreadsheet.sheet_mut(0).expect("one sheet");
    assert_eq!(
        sheet.used(),
        Span {
            rows: 0,
            columns: 0
        }
    );
    sheet
        .set_cell(5, 7, &text("here"), None)
        .expect("the cell is set");
    assert_eq!(
        sheet.used(),
        Span {
            rows: 6,
            columns: 8
        }
    );
    let written = spreadsheet.to_bytes().expect("it writes");
    assert!(written.len() < 4096, "{} bytes", written.len());
    let xml = content(&written).to_xml().expect("it writes");
    for run in [
        "table:number-rows-repeated=\"5\"",
        "table:number-rows-repeated=\"999999994\"",
        "table:number-columns-repeated=\"7\"",
        "table:number-columns-repeated=\"1999999992\"",
    ] {
        assert!(xml.contains(run), "{run} in {xml}");
    }
    let sheet = reopened(&spreadsheet);
    let sheet = sheet.sheets().next().expect("one sheet");
    assert_eq!(sheet.cell(5, 7).value, text("here"));
    assert_eq!(sheet.cell(5, 8), Cell::empty());
    assert_eq!(sheet.cell(4, 7), Cell::empty());
}

#[test]
fn cells_past_the_end_are_added() {
    let mut spreadsheet = Spreadsheet::new();
    let sheet = spreadsheet.sheet_mut(0).expect("one sheet");
    sheet
        .set_cell(10, 3, &CellValue::Number(4.5), Some("of:=9/2"))
        .expect("the cell is set");
    sheet
        .set_cell(2, 1, &text("a\nb"), None)
        .expect("the cell is set");
    assert_eq!(
        sheet.used(),
        Span {
            rows: 11,
            columns: 4
        }
    );
    let reopened = reopened(&spreadsheet);
    let sheet = reopened.sheets().next().expect("one sheet");
    let cell = sheet.cell(10, 3);
    assert_eq!(
        (cell.value, cell.formula.as_deref(), cell.text.as_str()),
        (CellValue::Number(4.5), Some("of:=9/2"), "4.5")
    );
    assert_eq!(sheet.cell(2, 1).value, text("a\nb"));
    assert_eq!(sheet.cell(9, 3), Cell::empty());
    let xml = content(&spreadsheet.to_bytes().expect("it writes"))
        .to_xml()
        .expect("it writes");
    assert!(
        xml.contains("<table:table-column table:number-columns-repeated=\"3\"/>"),
        "columns declared up to the cell: {xml}"
    );
}

#[test]
fn changing_a_cell_keeps_its_style_and_note() {
    let mut spreadsheet = open(&ods(
        "<table:table table:name=\"T\"><table:table-column/><table:table-row>\
         <table:table-cell table:style-name=\"ce1\" office:value-type=\"float\" office:value=\"1\" \
         calcext:value-type=\"float\"><office:annotation><text:p>a note</text:p></office:annotation>\
         <text:p>1</text:p></table:table-cell></table:table-row></table:table>",
    ));
    let sheet = spreadsheet.sheet_mut(0).expect("one sheet");
    sheet
        .set_cell(0, 0, &CellValue::Boolean(false), None)
        .expect("the cell is set");
    let cell = sheet.cell(0, 0);
    assert_eq!(cell.value, CellValue::Boolean(false));
    assert_eq!(cell.text, "FALSE", "the note isn't the text");
    assert_eq!(cell.style.as_deref(), Some("ce1"));
    let xml = content(&spreadsheet.to_bytes().expect("it writes"))
        .to_xml()
        .expect("it writes");
    assert!(xml.contains("a note"), "{xml}");
    assert!(
        !xml.contains("calcext:value-type"),
        "stale type gone: {xml}"
    );
    let sheet = spreadsheet.sheet_mut(0).expect("one sheet");
    sheet.set_style(0, 0, None).expect("the style is set");
    sheet
        .set_cell(0, 0, &CellValue::Empty, None)
        .expect("the cell is set");
    let cell = sheet.cell(0, 0);
    assert_eq!((cell.style, cell.value), (None, CellValue::Empty));
}

#[test]
fn rows_in_groups_and_headers_count_in_order() {
    let spreadsheet = open(&ods("<table:table table:name=\"T\">\
         <table:table-column-group><table:table-column table:number-columns-repeated=\"2\"/></table:table-column-group>\
         <table:table-header-rows><table:table-row><table:table-cell office:value-type=\"string\"><text:p>head</text:p></table:table-cell></table:table-row></table:table-header-rows>\
         <table:table-row-group><table:table-row-group>\
         <table:table-row table:number-rows-repeated=\"2\"><table:table-cell/></table:table-row>\
         </table:table-row-group></table:table-row-group>\
         <table:table-row><table:table-cell/><table:table-cell office:value-type=\"string\"><text:p>after</text:p></table:table-cell></table:table-row>\
         </table:table>"));
    let sheet = spreadsheet.sheets().next().expect("one sheet");
    assert_eq!(sheet.cell(0, 0).value, text("head"));
    assert_eq!(sheet.cell(3, 1).value, text("after"));
    assert_eq!(
        sheet.used(),
        Span {
            rows: 4,
            columns: 2
        }
    );

    let mut spreadsheet = spreadsheet;
    let sheet = spreadsheet.sheet_mut(0).expect("one sheet");
    sheet
        .set_cell(2, 0, &text("inside"), None)
        .expect("the cell is set");
    let xml = content(&spreadsheet.to_bytes().expect("it writes"))
        .to_xml()
        .expect("it writes");
    let group = xml
        .find("<table:table-row-group><table:table-row-group>")
        .expect("the groups are kept");
    let inside = xml.find("inside").expect("the text is written");
    let end = xml
        .find("</table:table-row-group></table:table-row-group>")
        .expect("closed");
    assert!(
        group < inside && inside < end,
        "set inside its group: {xml}"
    );
}

#[test]
fn merges_cover_cells_and_come_undone() {
    let mut spreadsheet = Spreadsheet::new();
    let sheet = spreadsheet.sheet_mut(0).expect("one sheet");
    sheet
        .set_cell(2, 2, &text("kept"), None)
        .expect("the cell is set");
    let range = CellRange {
        row: 1,
        column: 1,
        span: Span {
            rows: 2,
            columns: 3,
        },
    };
    sheet.merge(range).expect("the cells merge");
    assert_eq!(sheet.merges(), [range]);
    assert_eq!(sheet.cell(1, 1).span, range.span);
    let covered = sheet.cell(2, 2);
    assert!(covered.covered, "{covered:?}");
    assert_eq!(
        covered.value,
        text("kept"),
        "a covered cell keeps its value"
    );
    for refused in [
        CellRange {
            row: 2,
            column: 3,
            span: Span {
                rows: 2,
                columns: 1,
            },
        },
        CellRange {
            row: 0,
            column: 0,
            span: Span::ONE,
        },
        CellRange {
            row: MAX_ROWS - 1,
            column: 0,
            span: Span {
                rows: 2,
                columns: 1,
            },
        },
        CellRange {
            row: 20,
            column: 0,
            span: Span {
                rows: 0,
                columns: 3,
            },
        },
    ] {
        assert_eq!(
            sheet.merge(refused),
            Err(SheetError::BadMerge),
            "{refused:?}"
        );
    }
    let reopened = reopened(&spreadsheet);
    assert_eq!(
        reopened.sheets().next().expect("one sheet").merges(),
        [range]
    );

    let sheet = spreadsheet.sheet_mut(0).expect("one sheet");
    sheet.unmerge(1, 1);
    assert_eq!(sheet.merges(), []);
    assert_eq!(sheet.cell(1, 1).span, Span::ONE);
    let cell = sheet.cell(2, 2);
    assert_eq!((cell.covered, cell.value), (false, text("kept")));
}

#[test]
fn bad_changes_are_refused() {
    let mut spreadsheet = Spreadsheet::new();
    let sheet = spreadsheet.sheet_mut(0).expect("one sheet");
    assert_eq!(
        sheet.set_cell(MAX_ROWS, 0, &text("x"), None),
        Err(SheetError::OutOfRange {
            row: MAX_ROWS,
            column: 0
        })
    );
    assert_eq!(
        sheet.set_cell(0, MAX_COLUMNS, &text("x"), None),
        Err(SheetError::OutOfRange {
            row: 0,
            column: MAX_COLUMNS
        })
    );
    assert_eq!(
        sheet.set_cell(0, 0, &text("bell \u{7}"), None),
        Err(SheetError::BadText)
    );
    assert_eq!(
        sheet.set_cell(0, 0, &text("x"), Some("of:=\u{0}")),
        Err(SheetError::BadText)
    );
    assert_eq!(
        sheet.set_style(0, 0, Some("\u{1}")),
        Err(SheetError::BadText)
    );
    assert_eq!(sheet.set_name("\u{2}"), Err(SheetError::BadText));
    for number in [f64::NAN, f64::INFINITY] {
        assert_eq!(
            sheet.set_cell(0, 0, &CellValue::Number(number), None),
            Err(SheetError::NotFinite)
        );
    }
    assert_eq!(
        sheet.used(),
        Span {
            rows: 0,
            columns: 0
        },
        "nothing changed"
    );
}

#[test]
fn sheets_are_added_moved_renamed_and_removed() {
    let mut spreadsheet = open(&ods(
        "<table:calculation-settings/><table:table table:name=\"One\"><table:table-row><table:table-cell/></table:table-row></table:table>\
         <table:named-expressions/>",
    ));
    assert_eq!(spreadsheet.add_sheet(5, "Two"), Some(1));
    assert_eq!(spreadsheet.add_sheet(0, "Zero"), Some(0));
    let names = |spreadsheet: &Spreadsheet| -> Vec<String> {
        spreadsheet
            .sheets()
            .map(|sheet| sheet.name().to_owned())
            .collect()
    };
    assert_eq!(names(&spreadsheet), ["Zero", "One", "Two"]);
    assert!(spreadsheet.move_sheet(0, 2), "moved");
    assert_eq!(names(&spreadsheet), ["One", "Two", "Zero"]);
    assert!(!spreadsheet.move_sheet(0, 3), "no place 3");
    spreadsheet
        .sheet_mut(1)
        .expect("a second sheet")
        .set_name("Deux")
        .expect("a name XML can hold");
    assert!(spreadsheet.remove_sheet(0), "removed");
    assert_eq!(names(&spreadsheet), ["Deux", "Zero"]);
    let xml = content(&spreadsheet.to_bytes().expect("it writes"))
        .to_xml()
        .expect("it writes");
    let settings = xml.find("calculation-settings").expect("kept");
    let first = xml.find("Deux").expect("written");
    let named = xml.find("named-expressions").expect("kept");
    let last = xml.find("Zero").expect("written");
    assert!(
        settings < first && last < named,
        "sheets stay in their place: {xml}"
    );
    assert!(spreadsheet.remove_sheet(1), "removed");
    assert!(!spreadsheet.remove_sheet(0), "the last sheet stays");
}

#[test]
fn deep_groups_and_other_prefixes() {
    // Row groups 200 deep, and the table namespace under another prefix.
    let mut body = String::from("<t:table t:name=\"Deep\">");
    for _ in 0..200 {
        body.push_str("<t:table-row-group>");
    }
    body.push_str("<t:table-row><t:table-cell/></t:table-row>");
    for _ in 0..200 {
        body.push_str("</t:table-row-group>");
    }
    body.push_str("</t:table>");
    let mut package = Package::new("application/vnd.oasis.opendocument.spreadsheet");
    package.set(
        "content.xml",
        format!(
            "<office:document-content {NAMESPACES} \
             xmlns:t=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\">\
             <office:body><office:spreadsheet>{body}</office:spreadsheet></office:body>\
             </office:document-content>"
        )
        .into_bytes(),
    );
    let mut spreadsheet = open(&package.write().expect("it writes"));
    let sheet = spreadsheet.sheet_mut(0).expect("one sheet");
    assert_eq!(sheet.name(), "Deep");
    sheet
        .set_cell(0, 0, &CellValue::Number(1.0), None)
        .expect("the cell is set");
    assert_eq!(
        reopened(&spreadsheet)
            .sheets()
            .next()
            .expect("one sheet")
            .cell(0, 0)
            .value,
        CellValue::Number(1.0)
    );
}

#[test]
fn huge_counts_neither_overflow_nor_shift_cells() {
    let max = u64::MAX;
    let spreadsheet = open(&ods(&format!(
        "<table:table table:name=\"T\"><table:table-row><table:table-cell/></table:table-row>\
         <table:table-row table:number-rows-repeated=\"{max}\"><table:table-cell table:number-columns-repeated=\"{max}\"/></table:table-row>\
         <table:table-row table:number-rows-repeated=\"{max}\"><table:table-cell office:value-type=\"string\"><text:p>far</text:p></table:table-cell></table:table-row>\
         </table:table>"
    )));
    let sheet = spreadsheet.sheets().next().expect("one sheet");
    assert_eq!(sheet.cell(1, 0), Cell::empty());
    assert_eq!(sheet.cell(MAX_ROWS - 1, MAX_COLUMNS - 1), Cell::empty());
    assert_eq!(
        sheet.used(),
        Span {
            rows: MAX_ROWS,
            columns: 1
        },
        "the far row, past the sheet, counts to its end"
    );
}

#[test]
fn merges_of_whole_columns_change_runs_not_cells() {
    let mut spreadsheet = Spreadsheet::new();
    let sheet = spreadsheet.sheet_mut(0).expect("one sheet");
    let column = CellRange {
        row: 0,
        column: 2,
        span: Span {
            rows: MAX_ROWS,
            columns: 2,
        },
    };
    let started = std::time::Instant::now();
    sheet.merge(column).expect("the cells merge");
    assert_eq!(sheet.merges(), [column]);
    assert!(
        sheet.cell(MAX_ROWS - 1, 3).covered,
        "the last cell is covered"
    );
    assert!(!sheet.cell(5, 1).covered, "the column before isn't");
    sheet.unmerge(0, 2);
    assert_eq!(sheet.merges(), []);
    assert!(!sheet.cell(MAX_ROWS - 1, 3).covered, "uncovered");
    assert!(
        started.elapsed().as_secs() < 2,
        "took {:?}",
        started.elapsed()
    );
    let written = spreadsheet.to_bytes().expect("it writes");
    assert!(written.len() < 4096, "{} bytes", written.len());
}

#[test]
fn repeated_merges_from_a_file_are_listed_within_limits() {
    // 2^34 merges in a few bytes: listed up to the limit, quickly.
    let mut spreadsheet = open(&ods("<table:table table:name=\"T\">\
         <table:table-row table:number-rows-repeated=\"1048576\">\
         <table:table-cell table:number-columns-spanned=\"2\" table:number-columns-repeated=\"16384\"/>\
         </table:table-row></table:table>"));
    let sheet = spreadsheet.sheet_mut(0).expect("one sheet");
    assert_eq!(sheet.merges().len(), larder_odf::MAX_MERGES_LISTED);
    let range = CellRange {
        row: 3,
        column: 3,
        span: Span {
            rows: 1,
            columns: 2,
        },
    };
    assert_eq!(sheet.merge(range), Err(SheetError::BadMerge), "over them");

    // A file's merge as large as the sheet comes undone at once.
    let mut spreadsheet = open(&ods("<table:table table:name=\"T\"><table:table-row>\
         <table:table-cell table:number-rows-spanned=\"1048576\" table:number-columns-spanned=\"16384\"/>\
         <table:covered-table-cell table:number-columns-repeated=\"16383\"/></table:table-row>\
         <table:table-row table:number-rows-repeated=\"1048575\"><table:covered-table-cell table:number-columns-repeated=\"16384\"/></table:table-row>\
         </table:table>"));
    let sheet = spreadsheet.sheet_mut(0).expect("one sheet");
    let started = std::time::Instant::now();
    sheet.unmerge(0, 0);
    assert!(
        started.elapsed().as_secs() < 2,
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(sheet.merges(), []);
    assert!(!sheet.cell(70_000, 9_000).covered, "uncovered");
}

#[test]
fn a_covered_cell_without_its_merge_can_start_one() {
    let mut spreadsheet = open(&ods("<table:table table:name=\"T\"><table:table-row>\
         <table:covered-table-cell/><table:table-cell/></table:table-row></table:table>"));
    let sheet = spreadsheet.sheet_mut(0).expect("one sheet");
    let range = CellRange {
        row: 0,
        column: 0,
        span: Span {
            rows: 1,
            columns: 2,
        },
    };
    sheet.merge(range).expect("the cells merge");
    assert_eq!(sheet.merges(), [range]);
}

#[test]
fn a_default_namespace_keeps_its_counts() {
    let mut package = Package::new("application/vnd.oasis.opendocument.spreadsheet");
    package.set(
        "content.xml",
        format!(
            "<office:document-content {NAMESPACES}><office:body><office:spreadsheet>\
             <table xmlns=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" table:name=\"D\">\
             <table-column/><table-row table:number-rows-repeated=\"1000\"><table-cell/></table-row>\
             <table-row><table-cell office:value-type=\"string\"><text:p>last</text:p></table-cell></table-row>\
             </table></office:spreadsheet></office:body></office:document-content>"
        )
        .into_bytes(),
    );
    let mut spreadsheet = open(&package.write().expect("it writes"));
    spreadsheet
        .sheet_mut(0)
        .expect("one sheet")
        .set_cell(5, 0, &text("five"), None)
        .expect("the cell is set");
    let reopened = reopened(&spreadsheet);
    let sheet = reopened.sheets().next().expect("one sheet");
    assert_eq!(sheet.cell(5, 0).value, text("five"));
    assert_eq!(sheet.cell(1000, 0).value, text("last"), "no rows lost");
}

#[test]
fn a_prefix_bound_again_inside_the_body_is_not_used() {
    let mut package = Package::new("application/vnd.oasis.opendocument.spreadsheet");
    package.set(
        "content.xml",
        format!(
            "<office:document-content {NAMESPACES}><office:body xmlns:table=\"urn:example:other\">\
             <office:spreadsheet xmlns:t=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\">\
             <t:table t:name=\"P\"><t:table-row t:number-rows-repeated=\"3\"><t:table-cell/></t:table-row></t:table>\
             </office:spreadsheet></office:body></office:document-content>"
        )
        .into_bytes(),
    );
    let mut spreadsheet = open(&package.write().expect("it writes"));
    let sheet = spreadsheet.sheet_mut(0).expect("one sheet");
    sheet
        .set_cell(1, 0, &text("split"), None)
        .expect("the cell is set");
    sheet
        .set_cell(6, 4, &text("added"), None)
        .expect("the cell is set");
    let reopened = reopened(&spreadsheet);
    let sheet = reopened.sheets().next().expect("one sheet");
    assert_eq!(sheet.cell(1, 0).value, text("split"));
    assert_eq!(sheet.cell(6, 4).value, text("added"));
    assert_eq!(
        sheet.used(),
        Span {
            rows: 7,
            columns: 5
        }
    );
}

#[test]
fn sheet_lists_at_their_edges() {
    let mut spreadsheet = Spreadsheet::new();
    assert!(spreadsheet.move_sheet(0, 0), "a sheet to its own place");
    assert!(!spreadsheet.move_sheet(0, 1), "no second sheet");
    assert_eq!(spreadsheet.add_sheet(9, "B"), Some(1));
    assert!(spreadsheet.move_sheet(1, 0), "moved forward");
    let names: Vec<&str> = spreadsheet.sheets().map(|sheet| sheet.name()).collect();
    assert_eq!(names, ["B", "Sheet1"]);
    // A spreadsheet without sheets isn't one.
    assert_eq!(
        Spreadsheet::open(&ods("<table:named-expressions/>"), &Limits::default()),
        Err(larder_odf::OdfError::MissingPart("sheet"))
    );
}

#[test]
fn spaces_tabs_and_errors_are_written_to_last() {
    let mut spreadsheet = Spreadsheet::new();
    let sheet = spreadsheet.sheet_mut(0).expect("one sheet");
    let spaced = " a   b\tc ";
    sheet
        .set_cell(0, 0, &text(spaced), None)
        .expect("the cell is set");
    sheet
        .set_cell(0, 1, &CellValue::Error("#N/A".to_owned()), Some("of:=NA()"))
        .expect("the cell is set");
    let xml = content(&spreadsheet.to_bytes().expect("it writes"))
        .to_xml()
        .expect("it writes");
    assert!(
        xml.contains("<text:p><text:s/>a <text:s text:c=\"2\"/>b<text:tab/>c<text:s/></text:p>"),
        "white space kept as OpenDocument keeps it: {xml}"
    );
    let reopened = reopened(&spreadsheet);
    let sheet = reopened.sheets().next().expect("one sheet");
    assert_eq!(sheet.cell(0, 0).value, text(spaced));
    let error = sheet.cell(0, 1);
    assert_eq!(
        (error.value, error.formula.as_deref()),
        (text("#N/A"), Some("of:=NA()")),
        "an error is written as its text, computed again on opening"
    );
}

#[test]
fn numbers_a_file_cannot_mean_read_as_text() {
    let spreadsheet = open(&ods("<table:table table:name=\"T\"><table:table-row>\
         <table:table-cell office:value-type=\"float\" office:value=\"NaN\"><text:p>?</text:p></table:table-cell>\
         <table:table-cell office:value-type=\"float\" office:value=\"inf\"><text:p>!</text:p></table:table-cell>\
         </table:table-row></table:table>"));
    let sheet = spreadsheet.sheets().next().expect("one sheet");
    assert_eq!(sheet.cell(0, 0).value, text("?"));
    assert_eq!(sheet.cell(0, 1).value, text("!"));
}
