//! Spreadsheet formatting (D-096): cell styles read through rows and
//! columns and set as shared automatic styles, column widths, row
//! heights and frozen panes.

use larder_odf::Align;
use larder_odf::CellFormat;
use larder_odf::CellRange;
use larder_odf::CellValue;
use larder_odf::Frozen;
use larder_odf::Limits;
use larder_odf::MAX_ROWS;
use larder_odf::Package;
use larder_odf::SheetError;
use larder_odf::Span;
use larder_odf::Spreadsheet;
use larder_odf::VerticalAlign;

const NAMESPACES: &str = "xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
    xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" \
    xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\" \
    xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" \
    xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\"";

/// An `.ods` file of `automatic` styles and the sheets `body`.
fn ods(automatic: &str, body: &str) -> Vec<u8> {
    let mut package = Package::new("application/vnd.oasis.opendocument.spreadsheet");
    package.set(
        "content.xml",
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <office:document-content {NAMESPACES} office:version=\"1.3\">\
             <office:automatic-styles>{automatic}</office:automatic-styles>\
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

fn reopened(spreadsheet: &Spreadsheet) -> Spreadsheet {
    open(&spreadsheet.to_bytes().expect("the spreadsheet writes"))
}

/// The part `path` of `spreadsheet` written, as text.
fn part(spreadsheet: &Spreadsheet, path: &str) -> String {
    let bytes = spreadsheet.to_bytes().expect("it writes");
    let package = Package::read(&bytes, &Limits::default()).expect("it reads");
    String::from_utf8(package.get(path).expect("the part is there").to_vec()).expect("UTF-8")
}

fn budget() -> Spreadsheet {
    open(
        &std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/libreoffice-budget.ods"
        ))
        .expect("the fixture is there"),
    )
}

fn bold() -> CellFormat {
    let mut format = CellFormat::default();
    format.text.bold = Some(true);
    format
}

fn range(row: u32, column: u32, rows: u32, columns: u32) -> CellRange {
    CellRange {
        row,
        column,
        span: Span { rows, columns },
    }
}

#[test]
fn libreoffice_formats_are_read_through_columns() {
    let spreadsheet = budget();
    // B2 has no style of its own: its column's default gives its number
    // format. The header above names "Default" to have none.
    let cost = spreadsheet.cell_format(0, 1, 1);
    assert_eq!(cost.cell.data_style.as_deref(), Some("N4"));
    assert_eq!(
        spreadsheet.cell_format(0, 1, 2).cell.data_style.as_deref(),
        Some("N49")
    );
    assert_eq!(spreadsheet.cell_format(0, 0, 1).cell.data_style, None);
    assert_eq!(spreadsheet.column_width(0, 3).as_deref(), Some("0.889in"));
    let height = spreadsheet.row_height(0, 0);
    assert_eq!(
        (height.height.as_deref(), height.fits_contents),
        (Some("0.178in"), Some(true))
    );
}

#[test]
fn formatting_keeps_each_cells_number_format() {
    let mut spreadsheet = budget();
    spreadsheet
        .format_cells(0, range(1, 0, 2, 3), &bold())
        .expect("the cells are formatted");
    for column in 0..3 {
        assert_eq!(
            spreadsheet.cell_format(0, 2, column).text.bold,
            Some(true),
            "column {column}"
        );
    }
    let spreadsheet = reopened(&spreadsheet);
    let formats: Vec<Option<String>> = (0..4)
        .map(|column| spreadsheet.cell_format(0, 1, column).cell.data_style)
        .collect();
    assert_eq!(
        formats,
        [
            None,
            Some("N4".into()),
            Some("N49".into()),
            Some("N10".into())
        ]
    );
    assert_eq!(
        spreadsheet.cell_format(0, 1, 3).text.bold,
        None,
        "D2 unchanged"
    );
    assert_eq!(
        spreadsheet.cell_format(0, 0, 0).text.bold,
        None,
        "A1 unchanged"
    );
    // One new style for each style the cells had: Default, ce7, ce8.
    let cell_styles = |spreadsheet: &Spreadsheet| {
        part(spreadsheet, "content.xml")
            .matches("style:family=\"table-cell\"")
            .count()
    };
    assert_eq!(cell_styles(&spreadsheet), cell_styles(&budget()) + 3);
}

#[test]
fn whole_columns_are_formatted_as_runs() {
    let mut spreadsheet = Spreadsheet::new();
    let mut format = CellFormat::default();
    format.cell.background = Some("#ffcc00".to_owned());
    let started = std::time::Instant::now();
    spreadsheet
        .format_cells(0, range(0, 2, MAX_ROWS, 1), &format)
        .expect("the column is formatted");
    assert!(
        started.elapsed().as_secs() < 2,
        "took {:?}",
        started.elapsed()
    );
    let background = |spreadsheet: &Spreadsheet, row, column| {
        spreadsheet.cell_format(0, row, column).cell.background
    };
    let reopened = reopened(&spreadsheet);
    assert_eq!(
        background(&reopened, MAX_ROWS - 1, 2).as_deref(),
        Some("#ffcc00")
    );
    assert_eq!(background(&reopened, 7, 1), None);
    assert_eq!(background(&reopened, 7, 3), None);
    let bytes = spreadsheet.to_bytes().expect("it writes");
    assert!(bytes.len() < 4096, "{} bytes", bytes.len());
}

#[test]
fn the_same_format_twice_adds_no_style() {
    let mut spreadsheet = Spreadsheet::new();
    spreadsheet
        .format_cells(0, range(0, 0, 1, 1), &bold())
        .expect("formatted");
    let once = part(&spreadsheet, "content.xml");
    spreadsheet
        .format_cells(0, range(3, 3, 2, 2), &bold())
        .expect("formatted");
    spreadsheet
        .format_cells(0, range(0, 0, 1, 1), &bold())
        .expect("formatted");
    let twice = part(&spreadsheet, "content.xml");
    let styles = |xml: &str| xml.matches("style:family=\"table-cell\"").count();
    assert_eq!(styles(&once), 1, "{once}");
    assert_eq!(styles(&twice), 1, "shared, not added again: {twice}");
}

#[test]
fn every_property_is_written_and_read_back() {
    let mut spreadsheet = Spreadsheet::new();
    let mut format = CellFormat::default();
    format.text.italic = Some(true);
    format.text.font_family = Some("Liberation Mono".to_owned());
    format.text.font_size = Some("14pt".to_owned());
    format.text.color = Some("#336699".to_owned());
    format.align = Some(Align::Center);
    format.cell.vertical = Some(VerticalAlign::Middle);
    format.cell.wrap = Some(true);
    format.cell.borders.top = Some("0.75pt solid #000000".to_owned());
    format.cell.borders.right = Some("0.75pt solid #000000".to_owned());
    format.cell.borders.bottom = Some("0.75pt solid #000000".to_owned());
    format.cell.borders.left = Some("0.75pt solid #000000".to_owned());
    spreadsheet
        .format_cells(0, range(1, 1, 1, 1), &format)
        .expect("formatted");
    let content = part(&spreadsheet, "content.xml");
    assert!(
        content.contains("fo:border=\"0.75pt solid #000000\""),
        "one border: {content}"
    );
    assert!(
        content.contains("style:text-align-source=\"fix\""),
        "{content}"
    );
    let reopened = reopened(&spreadsheet);
    let read = reopened.cell_format(0, 1, 1);
    assert_eq!(read.text.italic, Some(true));
    assert_eq!(read.text.font_family.as_deref(), Some("Liberation Mono"));
    assert_eq!(read.text.font_size.as_deref(), Some("14pt"));
    assert_eq!(read.text.color.as_deref(), Some("#336699"));
    assert_eq!(read.align, Some(Align::Center));
    assert_eq!(read.cell.vertical, Some(VerticalAlign::Middle));
    assert_eq!(read.cell.wrap, Some(true));
    assert_eq!(
        read.cell.borders.left.as_deref(),
        Some("0.75pt solid #000000")
    );

    // One side changed: the others kept, written side by side.
    let mut thick = CellFormat::default();
    thick.cell.borders.bottom = Some("2pt double #ff0000".to_owned());
    let mut spreadsheet = reopened;
    spreadsheet
        .format_cells(0, range(1, 1, 1, 1), &thick)
        .expect("formatted");
    let read = reopened_format(&spreadsheet, 1, 1);
    assert_eq!(
        read.cell.borders.bottom.as_deref(),
        Some("2pt double #ff0000")
    );
    assert_eq!(
        read.cell.borders.top.as_deref(),
        Some("0.75pt solid #000000")
    );
    assert_eq!(read.text.italic, Some(true), "the rest kept");
}

fn reopened_format(spreadsheet: &Spreadsheet, row: u32, column: u32) -> CellFormat {
    reopened(spreadsheet).cell_format(0, row, column)
}

#[test]
fn alignment_by_value_type_is_none() {
    let spreadsheet = open(&ods(
        "<style:style style:name=\"ce1\" style:family=\"table-cell\">\
         <style:table-cell-properties style:text-align-source=\"value-type\"/>\
         <style:paragraph-properties fo:text-align=\"center\"/></style:style>",
        "<table:table table:name=\"T\"><table:table-row>\
         <table:table-cell table:style-name=\"ce1\"/></table:table-row></table:table>",
    ));
    assert_eq!(spreadsheet.cell_format(0, 0, 0).align, None);
}

#[test]
fn row_defaults_come_before_column_defaults() {
    let spreadsheet = open(&ods(
        "<style:style style:name=\"r\" style:family=\"table-cell\"><style:text-properties fo:color=\"#ff0000\"/></style:style>\
         <style:style style:name=\"c\" style:family=\"table-cell\"><style:text-properties fo:color=\"#00ff00\"/></style:style>",
        "<table:table table:name=\"T\"><table:table-column table:default-cell-style-name=\"c\"/>\
         <table:table-row table:default-cell-style-name=\"r\"><table:table-cell/></table:table-row>\
         <table:table-row><table:table-cell/></table:table-row></table:table>",
    ));
    let colour = |row| spreadsheet.cell_format(0, row, 0).text.color;
    assert_eq!(colour(0).as_deref(), Some("#ff0000"));
    assert_eq!(colour(1).as_deref(), Some("#00ff00"));
}

#[test]
fn bad_formats_and_places_are_refused() {
    let mut spreadsheet = Spreadsheet::new();
    let before = part(&spreadsheet, "content.xml");
    let mut refused = Vec::new();
    let mut colour = CellFormat::default();
    colour.text.color = Some("red".to_owned());
    refused.push(colour);
    let mut size = CellFormat::default();
    size.text.font_size = Some("big".to_owned());
    refused.push(size);
    let mut border = CellFormat::default();
    border.cell.borders.top = Some("thick".to_owned());
    refused.push(border);
    let mut background = CellFormat::default();
    background.cell.background = Some("#12345".to_owned());
    refused.push(background);
    let mut font = CellFormat::default();
    font.text.font_family = Some("\u{1}".to_owned());
    refused.push(font);
    for format in &refused {
        assert_eq!(
            spreadsheet.format_cells(0, range(0, 0, 1, 1), format),
            Err(SheetError::BadFormat),
            "{format:?}"
        );
    }
    assert_eq!(
        spreadsheet.format_cells(1, range(0, 0, 1, 1), &bold()),
        Err(SheetError::NoSuchSheet)
    );
    assert_eq!(
        spreadsheet.format_cells(0, range(0, 0, 0, 1), &bold()),
        Err(SheetError::BadRange)
    );
    assert_eq!(
        spreadsheet.format_cells(0, range(MAX_ROWS - 1, 0, 2, 1), &bold()),
        Err(SheetError::BadRange)
    );
    for width in ["-1cm", "1", "cm", "1e3cm", "99999cm"] {
        assert_eq!(
            spreadsheet.set_column_width(0, 0..1, width),
            Err(SheetError::BadFormat),
            "{width}"
        );
    }
    assert_eq!(
        spreadsheet.set_row_height(0, 3..3, Some("1cm")),
        Err(SheetError::BadRange)
    );
    assert_eq!(
        spreadsheet.set_frozen(
            0,
            Frozen {
                rows: MAX_ROWS,
                columns: 0
            }
        ),
        Err(SheetError::BadRange)
    );
    assert_eq!(part(&spreadsheet, "content.xml"), before, "nothing changed");
}

#[test]
fn too_many_differently_styled_runs_are_refused_unchanged() {
    // 2,000 rows of their own over 2,000 columns of their own default.
    let mut body = String::from("<table:table table:name=\"T\">");
    for n in 0..2000 {
        body.push_str(&format!(
            "<table:table-column table:default-cell-style-name=\"s{n}\"/>"
        ));
    }
    for n in 0..2000 {
        body.push_str(&format!(
            "<table:table-row><table:table-cell table:number-columns-repeated=\"2000\" \
             office:value-type=\"float\" office:value=\"{n}\"/></table:table-row>"
        ));
    }
    body.push_str("</table:table>");
    let mut spreadsheet = open(&ods("", &body));
    let before = part(&spreadsheet, "content.xml");
    let started = std::time::Instant::now();
    assert_eq!(
        spreadsheet.format_cells(0, range(0, 0, 2000, 2000), &bold()),
        Err(SheetError::TooLarge)
    );
    assert!(
        started.elapsed().as_secs() < 2,
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(part(&spreadsheet, "content.xml"), before, "nothing changed");
    // A part of it is fine.
    spreadsheet
        .format_cells(0, range(0, 0, 100, 100), &bold())
        .expect("formatted");
    assert_eq!(spreadsheet.cell_format(0, 99, 99).text.bold, Some(true));
}

#[test]
fn column_widths_and_row_heights_are_set() {
    let mut spreadsheet = budget();
    spreadsheet
        .set_column_width(0, 1..3, "3cm")
        .expect("the width is set");
    spreadsheet
        .set_column_width(0, 6..8, "1in")
        .expect("columns past the end too");
    spreadsheet
        .set_row_height(0, 1..2, Some("1cm"))
        .expect("the height is set");
    spreadsheet
        .set_row_height(0, 4..5, None)
        .expect("the height is set");
    let spreadsheet = reopened(&spreadsheet);
    let widths: Vec<Option<String>> = (0..8)
        .map(|column| spreadsheet.column_width(0, column))
        .collect();
    let co1 = Some("0.889in".to_owned());
    assert_eq!(
        widths,
        [
            co1.clone(),
            Some("3cm".into()),
            Some("3cm".into()),
            co1,
            None,
            None,
            Some("1in".into()),
            Some("1in".into())
        ]
    );
    let height = spreadsheet.row_height(0, 1);
    assert_eq!(
        (height.height.as_deref(), height.fits_contents),
        (Some("1cm"), Some(false))
    );
    assert_eq!(spreadsheet.row_height(0, 4).fits_contents, Some(true));
    // The copied column style keeps what co1 set besides its width.
    let content = part(&spreadsheet, "content.xml");
    assert!(
        content
            .matches("fo:break-before=\"auto\" style:column-width=\"3cm\"")
            .count()
            == 1,
        "{content}"
    );
    // The column defaults are untouched: B2 keeps its number format.
    assert_eq!(
        spreadsheet.cell_format(0, 1, 1).cell.data_style.as_deref(),
        Some("N4")
    );
}

#[test]
fn frozen_panes_follow_their_sheet() {
    let mut spreadsheet = Spreadsheet::new();
    assert_eq!(spreadsheet.frozen(0), Frozen::default());
    let panes = Frozen {
        rows: 1,
        columns: 2,
    };
    spreadsheet.set_frozen(0, panes).expect("frozen");
    let mut spreadsheet = reopened(&spreadsheet);
    assert_eq!(spreadsheet.frozen(0), panes);
    let manifest = part(&spreadsheet, "META-INF/manifest.xml");
    assert!(manifest.contains("settings.xml"), "listed: {manifest}");
    spreadsheet.rename_sheet(0, "Renamed").expect("renamed");
    let mut spreadsheet = reopened(&spreadsheet);
    assert_eq!(spreadsheet.frozen(0), panes, "kept under the new name");
    spreadsheet
        .set_frozen(0, Frozen::default())
        .expect("unfrozen");
    assert_eq!(reopened(&spreadsheet).frozen(0), Frozen::default());

    // LibreOffice's own settings are kept round what is added.
    let mut spreadsheet = budget();
    spreadsheet
        .set_frozen(
            0,
            Frozen {
                rows: 1,
                columns: 0,
            },
        )
        .expect("frozen");
    let settings = part(&spreadsheet, "settings.xml");
    assert!(settings.contains("AutoCalculate"), "{settings}");
    assert!(settings.contains("VisibleAreaWidth"), "{settings}");
    assert_eq!(
        reopened(&spreadsheet).frozen(0),
        Frozen {
            rows: 1,
            columns: 0
        }
    );
}

#[test]
fn unchanged_settings_are_written_as_they_were() {
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/libreoffice-budget.ods"
    ))
    .expect("the fixture is there");
    let original = Package::read(&bytes, &Limits::default()).expect("it reads");
    let mut spreadsheet = budget();
    spreadsheet
        .format_cells(0, range(0, 0, 1, 1), &bold())
        .expect("formatted");
    assert_eq!(
        part(&spreadsheet, "settings.xml").as_bytes(),
        original.get("settings.xml").expect("it has settings")
    );
    assert_eq!(
        part(&spreadsheet, "styles.xml").as_bytes(),
        original.get("styles.xml").expect("it has styles")
    );
}

#[test]
fn sheet_names_are_checked() {
    let mut spreadsheet = Spreadsheet::new();
    for bad in ["", "sheet1", "a/b", "[x]", "'quoted'", "what?", "tab\t"] {
        assert_eq!(
            spreadsheet.add_sheet(1, bad),
            Err(SheetError::BadName),
            "{bad:?}"
        );
    }
    assert_eq!(
        spreadsheet.add_sheet(1, &"x".repeat(256)),
        Err(SheetError::BadName)
    );
    assert_eq!(spreadsheet.add_sheet(1, "Two"), Ok(1));
    assert_eq!(
        spreadsheet.rename_sheet(1, "SHEET1"),
        Err(SheetError::BadName)
    );
    assert_eq!(
        spreadsheet.rename_sheet(1, "two"),
        Ok(()),
        "its own name, in other case"
    );
    assert_eq!(
        spreadsheet.rename_sheet(2, "Three"),
        Err(SheetError::NoSuchSheet)
    );
}

#[test]
fn merges_cover_short_rows_too() {
    // Row 1 of the new sheet has one cell; the merge reaches past it.
    let mut spreadsheet = Spreadsheet::new();
    let sheet = spreadsheet.sheet_mut(0).expect("one sheet");
    sheet.merge(range(0, 0, 2, 3)).expect("merged");
    for (row, column) in [(0, 1), (0, 2), (1, 0), (1, 2)] {
        assert!(sheet.cell(row, column).covered, "({row}, {column}) covered");
    }
    sheet
        .set_cell(0, 0, &CellValue::Number(1.0), None)
        .expect("set");
    let reopened = reopened(&spreadsheet);
    assert!(
        reopened
            .sheets()
            .next()
            .expect("a sheet")
            .cell(0, 2)
            .covered
    );
}

/// An `.ods` file as [`ods`], with `common` styles in `styles.xml`.
fn ods_with_styles(common: &str, automatic: &str, body: &str) -> Vec<u8> {
    let mut package = Package::read(&ods(automatic, body), &Limits::default()).expect("it reads");
    package.set(
        "styles.xml",
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <office:document-styles {NAMESPACES} office:version=\"1.3\">\
             <office:styles>{common}</office:styles></office:document-styles>"
        )
        .into_bytes(),
    );
    package.write().expect("it writes")
}

#[test]
fn columns_past_the_declared_ones_have_no_default() {
    let mut spreadsheet = open(&ods(
        "<style:style style:name=\"red\" style:family=\"table-cell\">\
         <style:table-cell-properties fo:background-color=\"#ff0000\"/></style:style>",
        "<table:table table:name=\"T\"><table:table-column table:default-cell-style-name=\"red\"/>\
         <table:table-row><table:table-cell/></table:table-row></table:table>",
    ));
    spreadsheet
        .format_cells(0, range(0, 0, 1, 3), &bold())
        .expect("formatted");
    let spreadsheet = reopened(&spreadsheet);
    let read = |column| spreadsheet.cell_format(0, 0, column);
    assert_eq!(read(0).cell.background.as_deref(), Some("#ff0000"));
    for column in [1, 2] {
        assert_eq!(
            read(column).cell.background,
            None,
            "column {column} not red"
        );
        assert_eq!(read(column).text.bold, Some(true), "column {column} bold");
    }
}

#[test]
fn cutting_large_cells_many_times_is_refused() {
    // One cell of a megabyte of text, across columns of their own
    // default: each cut would copy the megabyte.
    let mut body = String::from("<table:table table:name=\"T\">");
    for n in 0..1000 {
        body.push_str(&format!(
            "<table:table-column table:default-cell-style-name=\"s{n}\"/>"
        ));
    }
    body.push_str(&format!(
        "<table:table-row><table:table-cell table:number-columns-repeated=\"1000\" \
         office:value-type=\"string\"><text:p>{}</text:p></table:table-cell></table:table-row></table:table>",
        "x".repeat(1 << 20)
    ));
    let mut spreadsheet = open(&ods("", &body));
    let started = std::time::Instant::now();
    assert_eq!(
        spreadsheet.format_cells(0, range(0, 0, 1, 1000), &bold()),
        Err(SheetError::TooLarge)
    );
    assert!(
        started.elapsed().as_secs() < 2,
        "took {:?}",
        started.elapsed()
    );
}

#[test]
fn many_distinct_styles_are_formatted_quickly() {
    let mut automatic = String::new();
    let mut cells = String::new();
    for n in 0..16_384 {
        automatic.push_str(&format!(
            "<style:style style:name=\"c{n}\" style:family=\"table-cell\">\
             <style:text-properties fo:font-size=\"{}pt\"/></style:style>",
            n % 500 + 1
        ));
        cells.push_str(&format!("<table:table-cell table:style-name=\"c{n}\"/>"));
    }
    let mut spreadsheet = open(&ods(
        &automatic,
        &format!(
            "<table:table table:name=\"T\"><table:table-column table:number-columns-repeated=\"16384\"/>\
             <table:table-row>{}</table:table-row></table:table>",
            cells
        ),
    ));
    let started = std::time::Instant::now();
    spreadsheet
        .format_cells(0, range(0, 0, 1, 16_384), &bold())
        .expect("formatted");
    assert!(
        started.elapsed().as_secs() < 5,
        "took {:?}",
        started.elapsed()
    );
    let read = spreadsheet.cell_format(0, 0, 16_000);
    assert_eq!(
        (read.text.bold, read.text.font_size.as_deref()),
        (Some(true), Some("1pt"))
    );
}

#[test]
fn a_new_font_replaces_a_named_font_face() {
    let mut package = Package::read(
        &ods(
            "<style:style style:name=\"ce1\" style:family=\"table-cell\">\
             <style:text-properties style:font-name=\"Sans\"/></style:style>",
            "<table:table table:name=\"T\"><table:table-row>\
             <table:table-cell table:style-name=\"ce1\"/></table:table-row></table:table>",
        ),
        &Limits::default(),
    )
    .expect("it reads");
    // The font face is declared where LibreOffice declares it.
    let content = String::from_utf8(package.get("content.xml").expect("content").to_vec())
        .expect("UTF-8")
        .replace(
            "<office:automatic-styles>",
            "<office:font-face-decls><style:font-face style:name=\"Sans\" \
             xmlns:svg=\"urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0\" \
             svg:font-family=\"Liberation Sans\"/></office:font-face-decls><office:automatic-styles>",
        );
    package.set("content.xml", content.into_bytes());
    let mut spreadsheet = open(&package.write().expect("it writes"));
    assert_eq!(
        spreadsheet.cell_format(0, 0, 0).text.font_family.as_deref(),
        Some("Liberation Sans")
    );
    let mut mono = CellFormat::default();
    mono.text.font_family = Some("Liberation Mono".to_owned());
    spreadsheet
        .format_cells(0, range(0, 0, 1, 1), &mono)
        .expect("formatted");
    assert_eq!(
        reopened(&spreadsheet)
            .cell_format(0, 0, 0)
            .text
            .font_family
            .as_deref(),
        Some("Liberation Mono")
    );
}

#[test]
fn alignment_by_value_type_overrides_a_parent() {
    let spreadsheet = open(&ods_with_styles(
        "<style:style style:name=\"Centred\" style:family=\"table-cell\">\
         <style:table-cell-properties style:text-align-source=\"fix\"/>\
         <style:paragraph-properties fo:text-align=\"center\"/></style:style>",
        "<style:style style:name=\"ce1\" style:family=\"table-cell\" style:parent-style-name=\"Centred\">\
         <style:table-cell-properties style:text-align-source=\"value-type\"/></style:style>",
        "<table:table table:name=\"T\"><table:table-row>\
         <table:table-cell table:style-name=\"ce1\"/><table:table-cell table:style-name=\"Centred\"/>\
         </table:table-row></table:table>",
    ));
    assert_eq!(spreadsheet.cell_format(0, 0, 0).align, None);
    assert_eq!(spreadsheet.cell_format(0, 0, 1).align, Some(Align::Center));
}

#[test]
fn a_refused_change_declares_nothing() {
    // A root binding no style or fo prefix.
    let mut package = Package::new("application/vnd.oasis.opendocument.spreadsheet");
    package.set(
        "content.xml",
        b"<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
          xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\"><office:body><office:spreadsheet>\
          <table:table table:name=\"T\"><table:table-row><table:table-cell/></table:table-row></table:table>\
          </office:spreadsheet></office:body></office:document-content>"
            .to_vec(),
    );
    let mut spreadsheet = open(&package.write().expect("it writes"));
    let before = part(&spreadsheet, "content.xml");
    assert_eq!(
        spreadsheet.format_cells(0, range(0, 0, 0, 1), &bold()),
        Err(SheetError::BadRange)
    );
    assert_eq!(
        spreadsheet.set_column_width(0, std::ops::Range { start: 4, end: 2 }, "1cm"),
        Err(SheetError::BadRange)
    );
    assert_eq!(
        part(&spreadsheet, "content.xml"),
        before,
        "nothing declared"
    );
    spreadsheet
        .format_cells(0, range(0, 0, 1, 1), &bold())
        .expect("formatted");
    assert_eq!(
        reopened(&spreadsheet).cell_format(0, 0, 0).text.bold,
        Some(true)
    );
}

#[test]
fn a_merge_past_the_sheet_comes_undone_within_it() {
    let mut spreadsheet = open(&ods(
        "",
        "<table:table table:name=\"T\"><table:table-row>\
         <table:table-cell table:number-rows-spanned=\"3\" table:number-columns-spanned=\"4000000000\"/>\
         </table:table-row><table:table-row table:number-rows-repeated=\"2\"><table:covered-table-cell/></table:table-row>\
         </table:table>",
    ));
    let sheet = spreadsheet.sheet_mut(0).expect("one sheet");
    sheet.unmerge(0, 0);
    assert!(!sheet.cell(1, 0).covered, "uncovered");
    let content = part(&spreadsheet, "content.xml");
    assert!(!content.contains("4000000000"), "{content}");
    assert!(
        !content.contains("39999"),
        "no run past the sheet: {content}"
    );
}

#[test]
fn styles_that_cant_be_parents_are_not_named_parents() {
    let mut spreadsheet = open(&ods(
        "<style:style style:name=\"ro1\" style:family=\"table-row\"/>",
        "<table:table table:name=\"T\"><table:table-row>\
         <table:table-cell table:style-name=\"missing\"/><table:table-cell table:style-name=\"ro1\"/>\
         </table:table-row></table:table>",
    ));
    spreadsheet
        .format_cells(0, range(0, 0, 1, 2), &bold())
        .expect("formatted");
    let content = part(&spreadsheet, "content.xml");
    assert!(!content.contains("parent-style-name"), "{content}");
    assert_eq!(
        reopened(&spreadsheet).cell_format(0, 0, 1).text.bold,
        Some(true)
    );
}

#[test]
fn a_common_column_style_is_copied() {
    let mut spreadsheet = open(&ods_with_styles(
        "<style:style style:name=\"Wide\" style:family=\"table-column\">\
         <style:table-column-properties fo:break-before=\"page\" style:column-width=\"5cm\"/></style:style>",
        "",
        "<table:table table:name=\"T\"><table:table-column table:style-name=\"Wide\"/>\
         <table:table-row><table:table-cell/></table:table-row></table:table>",
    ));
    spreadsheet.set_column_width(0, 0..1, "2cm").expect("set");
    let content = part(&spreadsheet, "content.xml");
    assert!(
        content.contains("fo:break-before=\"page\" style:column-width=\"2cm\""),
        "{content}"
    );
}

#[test]
fn renaming_moves_the_active_sheet_and_drops_stale_views() {
    let mut package = Package::read(
        &ods(
            "",
            "<table:table table:name=\"A\"><table:table-row><table:table-cell/></table:table-row></table:table>",
        ),
        &Limits::default(),
    )
    .expect("it reads");
    let entry = |name: &str, rows: u32| {
        format!(
            "<config:config-item-map-entry config:name=\"{name}\">\
             <config:config-item config:name=\"VerticalSplitMode\" config:type=\"short\">2</config:config-item>\
             <config:config-item config:name=\"VerticalSplitPosition\" config:type=\"int\">{rows}</config:config-item>\
             </config:config-item-map-entry>"
        )
    };
    package.set(
        "settings.xml",
        format!(
            "<office:document-settings xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
             xmlns:config=\"urn:oasis:names:tc:opendocument:xmlns:config:1.0\"><office:settings>\
             <config:config-item-set config:name=\"ooo:view-settings\">\
             <config:config-item-map-indexed config:name=\"Views\"><config:config-item-map-entry>\
             <config:config-item-map-named config:name=\"Tables\">{}{}</config:config-item-map-named>\
             <config:config-item config:name=\"ActiveTable\" config:type=\"string\">A</config:config-item>\
             </config:config-item-map-entry></config:config-item-map-indexed></config:config-item-set>\
             </office:settings></office:document-settings>",
            entry("A", 2),
            entry("B", 7)
        )
        .into_bytes(),
    );
    let mut spreadsheet = open(&package.write().expect("it writes"));
    assert_eq!(
        spreadsheet.frozen(0),
        Frozen {
            rows: 2,
            columns: 0
        }
    );
    spreadsheet.rename_sheet(0, "B").expect("renamed");
    let settings = part(&spreadsheet, "settings.xml");
    assert_eq!(
        settings.matches("config:name=\"B\"").count(),
        1,
        "{settings}"
    );
    assert!(
        settings.contains("string\">B</config:config-item>"),
        "active: {settings}"
    );
    assert_eq!(
        reopened(&spreadsheet).frozen(0),
        Frozen {
            rows: 2,
            columns: 0
        }
    );
}

#[test]
fn a_manifest_that_cant_list_settings_refuses_freezing() {
    let mut package = Package::read(
        &ods("", "<table:table table:name=\"A\"/>"),
        &Limits::default(),
    )
    .expect("it reads");
    package.set(
        "META-INF/manifest.xml",
        b"<manifest xmlns=\"urn:oasis:names:tc:opendocument:xmlns:manifest:1.0\">\
          <file-entry full-path=\"/\" media-type=\"application/vnd.oasis.opendocument.spreadsheet\"/>\
          </manifest>"
            .to_vec(),
    );
    let mut spreadsheet = open(&package.write().expect("it writes"));
    assert_eq!(
        spreadsheet.set_frozen(
            0,
            Frozen {
                rows: 1,
                columns: 0
            }
        ),
        Err(SheetError::Unlistable)
    );
    spreadsheet.to_bytes().expect("it still writes");
}
