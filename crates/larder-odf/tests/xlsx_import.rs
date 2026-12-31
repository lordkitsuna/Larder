//! Excel workbooks read as spreadsheets Larder edits (D-106).

use std::io::Write;

use larder_odf::Align;
use larder_odf::CellFormat;
use larder_odf::CellRange;
use larder_odf::CellValue;
use larder_odf::Frozen;
use larder_odf::Limits;
use larder_odf::NumberFormat;
use larder_odf::OdfError;
use larder_odf::Span;
use larder_odf::Spreadsheet;
use larder_odf::VerticalAlign;

/// An Excel workbook of the one sheet `sheet`, with `shared` strings and
/// `styles`.
fn xlsx(sheet: &str, shared: &str, styles: &str) -> Vec<u8> {
    const MAIN: &str = r#"xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
    const RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
    const TYPES: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let parts = [
        (
            "_rels/.rels".to_owned(),
            format!(
                r#"<Relationships xmlns="{RELATIONSHIPS}"><Relationship Id="rId1" Type="{TYPES}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
            ),
        ),
        (
            "xl/workbook.xml".to_owned(),
            format!(
                r#"<workbook {MAIN}><sheets><sheet name="Data" sheetId="1" r:id="rId1"/></sheets></workbook>"#
            ),
        ),
        (
            "xl/_rels/workbook.xml.rels".to_owned(),
            format!(
                r#"<Relationships xmlns="{RELATIONSHIPS}"><Relationship Id="rId1" Type="{TYPES}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rS" Type="{TYPES}/sharedStrings" Target="sharedStrings.xml"/><Relationship Id="rT" Type="{TYPES}/styles" Target="styles.xml"/></Relationships>"#
            ),
        ),
        (
            "xl/sharedStrings.xml".to_owned(),
            format!("<sst {MAIN}>{shared}</sst>"),
        ),
        (
            "xl/styles.xml".to_owned(),
            format!("<styleSheet {MAIN}>{styles}</styleSheet>"),
        ),
        (
            "xl/worksheets/sheet1.xml".to_owned(),
            format!("<worksheet {MAIN}>{sheet}</worksheet>"),
        ),
    ];
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (path, text) in parts {
        writer
            .start_file(path, zip::write::SimpleFileOptions::default())
            .expect("an entry starts");
        writer.write_all(text.as_bytes()).expect("it is written");
    }
    writer.finish().expect("the zip ends").into_inner()
}

/// The text, value and formula of the cell at `row`, `column` of the
/// first sheet.
fn cell(book: &Spreadsheet, row: u32, column: u32) -> (String, CellValue, Option<String>) {
    let cell = book.sheets().next().expect("a sheet").cell(row, column);
    (cell.text, cell.value, cell.formula)
}

#[test]
fn a_workbook_libreoffice_saved_reads_as_it_shows() {
    let bytes = std::fs::read("tests/fixtures/libreoffice-budget.xlsx").expect("the fixture");
    let book = Spreadsheet::from_xlsx(&bytes, &Limits::default()).expect("it reads");
    let names: Vec<&str> = book.sheets().map(larder_odf::Sheet::name).collect();
    assert_eq!(names, ["Budget", "Notes"]);
    assert_eq!(cell(&book, 0, 0).1, CellValue::Text("Item".to_owned()));
    assert_eq!(
        cell(&book, 1, 1),
        ("12.50".to_owned(), CellValue::Number(12.5), None)
    );
    assert_eq!(cell(&book, 2, 1).0, "1,234.50");
    assert_eq!(
        cell(&book, 1, 2),
        (
            "2024-03-01".to_owned(),
            CellValue::Date("2024-03-01".to_owned()),
            None
        )
    );
    assert_eq!(
        cell(&book, 1, 3),
        ("25%".to_owned(), CellValue::Percentage(0.25), None)
    );
    // Beside "Total", merged over two columns.
    assert_eq!(
        cell(&book, 3, 2),
        (
            "1,247.00".to_owned(),
            CellValue::Number(1247.0),
            Some("of:=[.B2]+[.B3]".to_owned())
        )
    );
    let notes = book.sheets().nth(1).expect("the second sheet");
    assert_eq!(notes.cell(1, 0).text, "line one\nline two");
    // It saves, and opens again the same.
    let again = Spreadsheet::open(&book.to_bytes().expect("it saves"), &Limits::default())
        .expect("it opens");
    assert_eq!(cell(&again, 3, 2), cell(&book, 3, 2));
    assert_eq!(
        book.sheets().next().expect("a sheet").merges(),
        [CellRange {
            row: 3,
            column: 0,
            span: Span {
                rows: 1,
                columns: 2,
            },
        }]
    );
}

#[test]
fn formats_merges_sizes_and_panes_come_back_from_excel() {
    let mut book = Spreadsheet::new();
    book.set_cell(0, 0, 0, &CellValue::Text("Head".to_owned()), None)
        .expect("a cell");
    let mut format = CellFormat::default();
    format.text.bold = Some(true);
    format.text.italic = Some(true);
    format.text.color = Some("#ff0000".to_owned());
    format.text.font_size = Some("14pt".to_owned());
    format.cell.background = Some("#ffff00".to_owned());
    format.cell.borders.bottom = Some("0.75pt solid #000000".to_owned());
    format.cell.vertical = Some(VerticalAlign::Middle);
    format.cell.wrap = Some(true);
    format.align = Some(Align::Center);
    let head = CellRange {
        row: 0,
        column: 0,
        span: Span {
            rows: 1,
            columns: 1,
        },
    };
    book.format_range(0, head, &format).expect("formatted");
    book.set_cell(0, 1, 0, &CellValue::Number(1234.5), None)
        .expect("a cell");
    let number = CellRange {
        row: 1,
        column: 0,
        span: Span {
            rows: 1,
            columns: 1,
        },
    };
    book.number_format_range(0, number, &NumberFormat::number(2, true), 0.0)
        .expect("a number format");
    book.sheet_mut(0)
        .expect("the sheet")
        .merge(CellRange {
            row: 3,
            column: 1,
            span: Span {
                rows: 2,
                columns: 2,
            },
        })
        .expect("a merge");
    book.set_frozen(
        0,
        Frozen {
            rows: 1,
            columns: 1,
        },
    )
    .expect("frozen");
    book.set_column_width(0, 0..1, "105pt").expect("a width");
    book.set_row_height(0, 2..3, Some("30pt"))
        .expect("a height");

    let back = Spreadsheet::from_xlsx(&book.to_xlsx().expect("written"), &Limits::default())
        .expect("it reads");
    let read = back.cell_format(0, 0, 0);
    assert_eq!(read.text.bold, Some(true));
    assert_eq!(read.text.italic, Some(true));
    assert_eq!(read.text.color.as_deref(), Some("#ff0000"));
    assert_eq!(read.text.font_size.as_deref(), Some("14pt"));
    assert_eq!(read.cell.background.as_deref(), Some("#ffff00"));
    assert_eq!(
        read.cell.borders.bottom.as_deref(),
        Some("0.75pt solid #000000")
    );
    assert_eq!(read.cell.vertical, Some(VerticalAlign::Middle));
    assert_eq!(read.cell.wrap, Some(true));
    assert_eq!(read.align, Some(Align::Center));
    assert_eq!(cell(&back, 1, 0).0, "1,234.50");
    assert_eq!(
        back.sheets().next().expect("a sheet").merges(),
        [CellRange {
            row: 3,
            column: 1,
            span: Span {
                rows: 2,
                columns: 2,
            },
        }]
    );
    assert_eq!(
        back.frozen(0),
        Frozen {
            rows: 1,
            columns: 1
        }
    );
    assert_eq!(back.column_width(0, 0).as_deref(), Some("105.000pt"));
    assert_eq!(back.row_height(0, 2).height.as_deref(), Some("30pt"));
}

#[test]
fn shared_formulas_reach_every_cell_and_strange_ones_keep_their_values() {
    let sheet = r#"<sheetData>
        <row r="1"><c r="A1"><v>1</v></c><c r="B1"><f t="shared" ref="B1:B3" si="0">A1*2</f><v>2</v></c></row>
        <row r="2"><c r="A2"><v>2</v></c><c r="B2"><f t="shared" si="0"/><v>4</v></c></row>
        <row r="3"><c r="A3"><v>3</v></c><c r="B3"><f t="shared" si="0"/><v>6</v></c>
            <c r="C3" t="str"><f>Table1[Col]</f><v>kept</v></c>
            <c r="D3" t="e"><f>1/0</f><v>#DIV/0!</v></c>
            <c r="E3" t="s"><v>0</v></c>
            <c r="F3" t="b"><v>1</v></c></row>
        </sheetData>"#;
    let bytes = xlsx(sheet, "<si><t>words</t></si>", "");
    let book = Spreadsheet::from_xlsx(&bytes, &Limits::default()).expect("it reads");
    assert_eq!(cell(&book, 1, 1).2.as_deref(), Some("of:=[.A2]*2"));
    assert_eq!(
        cell(&book, 2, 1),
        (
            "6".to_owned(),
            CellValue::Number(6.0),
            Some("of:=[.A3]*2".to_owned())
        )
    );
    assert_eq!(
        cell(&book, 2, 2),
        ("kept".to_owned(), CellValue::Text("kept".to_owned()), None)
    );
    assert_eq!(cell(&book, 2, 3).0, "#DIV/0!");
    assert_eq!(cell(&book, 2, 3).2.as_deref(), Some("of:=1/0"));
    assert_eq!(cell(&book, 2, 4).1, CellValue::Text("words".to_owned()));
    assert_eq!(cell(&book, 2, 5).1, CellValue::Boolean(true));
}

#[test]
fn what_is_no_workbook_is_refused() {
    assert!(Spreadsheet::from_xlsx(b"not a zip", &Limits::default()).is_err());
    let odt = std::fs::read("tests/fixtures/libreoffice-text.odt").expect("the fixture");
    assert!(matches!(
        Spreadsheet::from_xlsx(&odt, &Limits::default()),
        Err(OdfError::MissingPart(_) | OdfError::Zip(_))
    ));
}

#[test]
fn a_long_shared_string_in_many_cells_stops_at_the_text_budget() {
    // 1 MiB once, in 300 cells: past the 256 MiB read in all.
    let text = "x".repeat(1 << 20);
    let cells: String = (1..=300)
        .map(|row| format!(r#"<row r="{row}"><c r="A{row}" t="s"><v>0</v></c></row>"#))
        .collect();
    let bytes = xlsx(
        &format!("<sheetData>{cells}</sheetData>"),
        &format!("<si><t>{text}</t></si>"),
        "",
    );
    assert!(matches!(
        Spreadsheet::from_xlsx(&bytes, &Limits::default()),
        Err(OdfError::TooLarge("text"))
    ));
}

#[test]
fn odd_colours_and_references_are_left_out() {
    let styles = r#"<fonts count="2"><font><sz val="11"/></font><font><color rgb="aéééx"/></font></fonts>
        <cellXfs count="2"><xf fontId="0"/><xf fontId="1"/></cellXfs>"#;
    let sheet = r#"<sheetData><row r="1"><c r="A1" s="1"><v>1</v></c><c r="??"><v>2</v></c><c><v>3</v></c></row></sheetData>"#;
    let book =
        Spreadsheet::from_xlsx(&xlsx(sheet, "", styles), &Limits::default()).expect("it reads");
    assert_eq!(book.cell_format(0, 0, 0).text.color, None);
    // The cell without a reference follows the last one read.
    assert_eq!(cell(&book, 0, 1).1, CellValue::Number(3.0));
    assert_eq!(cell(&book, 0, 2).1, CellValue::Empty);
}
