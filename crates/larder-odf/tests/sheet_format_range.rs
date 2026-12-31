//! Formatting ranges from the editor's toolbar (D-103): number formats
//! show their cells again, changes are whole, and the grid draws borders
//! and vertical alignment.

use larder_odf::Borders;
use larder_odf::CellFormat;
use larder_odf::CellRange;
use larder_odf::Limits;
use larder_odf::MAX_RANGE_EDIT_CELLS;
use larder_odf::NumberFormat;
use larder_odf::Package;
use larder_odf::SheetError;
use larder_odf::Span;
use larder_odf::Spreadsheet;
use larder_odf::VerticalAlign;

/// Noon on 2024-03-01.
const NOW: f64 = 45_352.5;

fn range(row: u32, column: u32, rows: u32, columns: u32) -> CellRange {
    CellRange {
        row,
        column,
        span: Span { rows, columns },
    }
}

fn shown(spreadsheet: &Spreadsheet, row: u32, column: u32) -> String {
    spreadsheet
        .sheets()
        .next()
        .expect("a sheet")
        .cell(row, column)
        .text
}

/// A spreadsheet whose content is `styles` and the body `body`.
fn opened(styles: &str, body: &str) -> Spreadsheet {
    let mut package = Package::new("application/vnd.oasis.opendocument.spreadsheet");
    package.set(
        "content.xml",
        format!(
            "<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
             xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" \
             xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\" \
             xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" \
             xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\">\
             <office:automatic-styles>{styles}</office:automatic-styles>\
             <office:body><office:spreadsheet>{body}</office:spreadsheet></office:body>\
             </office:document-content>"
        )
        .into_bytes(),
    );
    Spreadsheet::open(&package.write().expect("it writes"), &Limits::default()).expect("it opens")
}

#[test]
fn number_formats_show_their_cells_again() {
    let mut spreadsheet = Spreadsheet::new();
    spreadsheet.enter(0, 0, 0, "1234.5", NOW).expect("entered");
    spreadsheet.enter(0, 1, 0, "words", NOW).expect("entered");
    spreadsheet.enter(0, 2, 0, "=A1*2", NOW).expect("entered");
    let all = range(0, 0, 3, 1);
    let change = spreadsheet
        .number_format_range(0, all, &NumberFormat::number(2, true), NOW)
        .expect("formatted");
    assert_eq!(change.cells, 2);
    assert_eq!(shown(&spreadsheet, 0, 0), "1,234.50");
    assert_eq!(shown(&spreadsheet, 1, 0), "words");
    assert_eq!(shown(&spreadsheet, 2, 0), "2,469.00");
    assert_eq!(
        spreadsheet
            .sheets()
            .next()
            .expect("a sheet")
            .cell(2, 0)
            .formula
            .as_deref(),
        Some("of:=[.A1]*2")
    );
    spreadsheet
        .number_format_range(0, all, &NumberFormat::percentage(0), NOW)
        .expect("formatted");
    assert_eq!(shown(&spreadsheet, 0, 0), "123450%");
    spreadsheet
        .number_format_range(0, all, &NumberFormat::general(), NOW)
        .expect("formatted");
    assert_eq!(shown(&spreadsheet, 0, 0), "1234.5");
    // A range of empty cells changes its format: still a change.
    let change = spreadsheet
        .number_format_range(0, range(5, 5, 2, 2), &NumberFormat::percentage(1), NOW)
        .expect("formatted");
    assert_eq!(change.cells, 1);
}

#[test]
fn too_many_cells_to_show_again_change_nothing() {
    // Two rows of half the limit and one more: past it.
    let cells = MAX_RANGE_EDIT_CELLS / 2 + 1;
    let mut spreadsheet = opened(
        "",
        &format!(
            "<table:table table:name=\"T\"><table:table-row table:number-rows-repeated=\"2\">\
             <table:table-cell office:value-type=\"float\" office:value=\"1\" \
             table:number-columns-repeated=\"{cells}\"><text:p>1</text:p></table:table-cell>\
             </table:table-row></table:table>"
        ),
    );
    let before = spreadsheet.clone();
    assert_eq!(
        spreadsheet
            .number_format_range(
                0,
                range(0, 0, 2, 16_384),
                &NumberFormat::number(2, false),
                NOW
            )
            .map(|_| ()),
        Err(SheetError::TooLarge)
    );
    assert_eq!(spreadsheet, before);
}

#[test]
fn a_refused_format_changes_nothing() {
    let mut spreadsheet = Spreadsheet::new();
    spreadsheet.enter(0, 0, 0, "1", NOW).expect("entered");
    let before = spreadsheet.clone();
    let mut format = CellFormat::default();
    format.cell.background = Some("red; x".to_owned());
    assert_eq!(
        spreadsheet.format_range(0, range(0, 0, 1, 1), &format),
        Err(SheetError::BadFormat)
    );
    assert_eq!(spreadsheet, before);
}

#[test]
fn the_grid_draws_borders_and_vertical_alignment() {
    let mut spreadsheet = Spreadsheet::new();
    spreadsheet.enter(0, 0, 0, "1", NOW).expect("entered");
    let line = "0.75pt solid #000000".to_owned();
    let mut format = CellFormat::default();
    format.cell.borders = Borders {
        top: Some(line.clone()),
        right: Some(line.clone()),
        bottom: Some(line.clone()),
        left: Some(line),
    };
    format.cell.vertical = Some(VerticalAlign::Top);
    spreadsheet
        .format_range(0, range(0, 0, 1, 1), &format)
        .expect("formatted");
    let html = spreadsheet.grid_html(0, 0..2, 0..2).expect("drawn");
    for side in ["top", "right", "bottom", "left"] {
        assert!(
            html.contains(&format!("border-{side}:0.75pt solid #000000")),
            "{html}"
        );
    }
    assert!(html.contains("vertical-align:top"), "{html}");
}

#[test]
fn borders_that_are_not_borders_are_not_drawn() {
    let spreadsheet = opened(
        "<style:style style:name=\"ce1\" style:family=\"table-cell\">\
         <style:table-cell-properties fo:border-top=\"1pt solid #000000;background:url(x)\" \
         fo:border-bottom=\"1pt solid #000000\"/></style:style>",
        "<table:table table:name=\"T\"><table:table-row>\
         <table:table-cell table:style-name=\"ce1\"/></table:table-row></table:table>",
    );
    let html = spreadsheet.grid_html(0, 0..1, 0..1).expect("drawn");
    assert!(!html.contains("url("), "{html}");
    assert!(!html.contains("border-top"), "{html}");
    assert!(html.contains("border-bottom:1pt solid #000000"), "{html}");
}

#[test]
fn dates_given_a_number_format_show_their_number() {
    let mut spreadsheet = Spreadsheet::new();
    spreadsheet
        .enter(0, 0, 0, "2024-03-01", NOW)
        .expect("entered");
    spreadsheet
        .number_format_range(0, range(0, 0, 1, 1), &NumberFormat::number(2, false), NOW)
        .expect("formatted");
    assert_eq!(shown(&spreadsheet, 0, 0), "45352.00");
    assert_eq!(
        spreadsheet
            .sheets()
            .next()
            .expect("a sheet")
            .cell(0, 0)
            .value,
        larder_odf::CellValue::Number(45_352.0)
    );
}

#[test]
fn walls_are_not_drawn_as_borders() {
    let spreadsheet = opened(
        "<style:style style:name=\"ce1\" style:family=\"table-cell\">\
         <style:table-cell-properties fo:border-top=\"99999pt solid #000000\" \
         fo:border-bottom=\"2pt solid #000000\"/></style:style>",
        "<table:table table:name=\"T\"><table:table-row>\
         <table:table-cell table:style-name=\"ce1\"/></table:table-row></table:table>",
    );
    let html = spreadsheet.grid_html(0, 0..1, 0..1).expect("drawn");
    assert!(!html.contains("border-top"), "{html}");
    assert!(html.contains("border-bottom:2pt solid #000000"), "{html}");
}
