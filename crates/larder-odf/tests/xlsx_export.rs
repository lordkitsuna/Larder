//! Spreadsheets saved as Excel workbooks and as CSV (D-105).

use std::io::Read;

use larder_odf::CellRange;
use larder_odf::CellValue;
use larder_odf::Frozen;
use larder_odf::Limits;
use larder_odf::Package;
use larder_odf::SheetFormat;
use larder_odf::Span;
use larder_odf::Spreadsheet;
use larder_odf::spreadsheet_html;

/// The namespaces of an OpenDocument spreadsheet's content.
const ODS_NAMESPACES: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0""#;

/// A spreadsheet of the table `rows`, opened.
fn ods(rows: &str) -> Spreadsheet {
    let mut package = Package::new("application/vnd.oasis.opendocument.spreadsheet");
    package.set(
        "content.xml",
        format!(
            "<office:document-content {ODS_NAMESPACES}><office:body><office:spreadsheet><table:table table:name=\"Sheet1\">{rows}</table:table></office:spreadsheet></office:body></office:document-content>"
        )
        .into_bytes(),
    );
    let bytes = package.write().expect("it writes");
    Spreadsheet::open(&bytes, &Limits::default()).expect("it opens")
}

/// The fixture `name`, opened.
fn fixture(name: &str) -> Spreadsheet {
    let bytes = std::fs::read(format!("tests/fixtures/{name}")).expect("the fixture is there");
    Spreadsheet::open(&bytes, &Limits::default()).expect("it opens")
}

/// The workbook's parts, each checked to be well-formed XML, by name.
fn parts(bytes: &[u8]) -> Vec<(String, String)> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("a zip");
    let mut parts = Vec::new();
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).expect("an entry");
        let mut data = String::new();
        file.read_to_string(&mut data).expect("UTF-8 text");
        let name = file.name().expect("a UTF-8 name").into_owned();
        let mut reader = quick_xml::Reader::from_reader(data.as_bytes());
        let mut buffer = Vec::new();
        loop {
            match reader.read_event_into(&mut buffer) {
                Ok(quick_xml::events::Event::Eof) => break,
                Ok(_) => buffer.clear(),
                Err(error) => panic!("{name} is not well-formed: {error}"),
            }
        }
        parts.push((name, data));
    }
    parts
}

/// The part `name` of `parts`.
fn part<'p>(parts: &'p [(String, String)], name: &str) -> &'p str {
    parts
        .iter()
        .find(|(have, _)| have == name)
        .map(|(_, data)| data.as_str())
        .unwrap_or_else(|| panic!("no {name}"))
}

#[test]
fn a_spreadsheet_becomes_a_workbook_excel_files_read() {
    let budget = fixture("libreoffice-budget.ods");
    let bytes = budget.to_xlsx().expect("it is written");
    let parts = parts(&bytes);
    let names: Vec<&str> = parts.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names[0], "[Content_Types].xml",
        "the content types come first"
    );
    for name in [
        "_rels/.rels",
        "xl/workbook.xml",
        "xl/_rels/workbook.xml.rels",
        "xl/styles.xml",
        "xl/sharedStrings.xml",
        "xl/worksheets/sheet1.xml",
        "xl/worksheets/sheet2.xml",
    ] {
        assert!(names.contains(&name), "{name} in {names:?}");
    }
    let workbook = part(&parts, "xl/workbook.xml");
    assert!(workbook.contains("<sheet name=\"Budget\" sheetId=\"1\" r:id=\"rId1\"/>"));
    assert!(workbook.contains("<sheet name=\"Notes\" sheetId=\"2\" r:id=\"rId2\"/>"));
    // The total's formula in Excel's syntax, with its result.
    let sheet = part(&parts, "xl/worksheets/sheet1.xml");
    assert!(sheet.contains("<f>B2+B3</f><v>1247</v>"), "{sheet}");

    // Larder's own reader of Excel files reads it back as it was.
    let html = spreadsheet_html(&bytes, SheetFormat::Excel, &Limits::default())
        .expect("the workbook reads");
    let original = spreadsheet_html(
        &std::fs::read("tests/fixtures/libreoffice-budget.ods").expect("the fixture"),
        SheetFormat::OpenDocument,
        &Limits::default(),
    )
    .expect("the spreadsheet reads");
    for text in [
        "Paper",
        "Ink",
        "Total",
        "12.50",
        "1,234.50",
        "1,247.00",
        "2024-03-01",
        "25%",
    ] {
        assert!(original.contains(text), "the fixture shows {text}");
        assert!(html.contains(text), "the workbook shows {text}: {html}");
    }
}

#[test]
fn cells_keep_their_kinds_styles_merges_and_panes() {
    let mut book = Spreadsheet::new();
    book.set_cell(0, 0, 0, &CellValue::Text("a < b & \"c\"".to_owned()), None)
        .expect("text");
    book.set_cell(0, 0, 1, &CellValue::Boolean(true), None)
        .expect("a boolean");
    book.set_cell(
        0,
        0,
        2,
        &CellValue::Error("#DIV/0!".to_owned()),
        Some("of:=1/0"),
    )
    .expect("an error");
    book.set_cell(0, 1, 0, &CellValue::Date("2024-03-01".to_owned()), None)
        .expect("a date");
    book.set_cell(0, 1, 1, &CellValue::Text(String::new()), None)
        .expect("empty text");
    book.set_cell(
        0,
        2,
        0,
        &CellValue::Number(2.0),
        Some("of:=SUM([.A3:.A3];['Sheet 2'.B1])"),
    )
    .expect("a formula");
    book.add_sheet(1, "Sheet 2").expect("a second sheet");
    book.sheet_mut(0)
        .expect("the first sheet")
        .merge(CellRange {
            row: 4,
            column: 1,
            span: Span {
                rows: 2,
                columns: 3,
            },
        })
        .expect("a merge");
    book.set_frozen(
        0,
        Frozen {
            rows: 1,
            columns: 0,
        },
    )
    .expect("frozen");
    let bytes = book.to_xlsx().expect("it is written");
    let parts = parts(&bytes);
    let sheet = part(&parts, "xl/worksheets/sheet1.xml");
    let strings = part(&parts, "xl/sharedStrings.xml");
    assert!(
        strings.contains("<t xml:space=\"preserve\">a &lt; b &amp; &quot;c&quot;</t>"),
        "{strings}"
    );
    assert!(
        sheet.contains("<c r=\"A1\" t=\"s\"><v>0</v></c>"),
        "{sheet}"
    );
    assert!(
        sheet.contains("<c r=\"B1\" t=\"b\"><v>1</v></c>"),
        "{sheet}"
    );
    assert!(
        sheet.contains("<c r=\"C1\" t=\"e\"><f>1/0</f><v>#DIV/0!</v></c>"),
        "{sheet}"
    );
    // A date is a serial number, shown as a date.
    assert!(
        sheet.contains("<c r=\"A2\" s=\"1\"><v>45352</v></c>"),
        "{sheet}"
    );
    let styles = part(&parts, "xl/styles.xml");
    assert!(styles.contains("formatCode=\"yyyy\\-mm\\-dd\""), "{styles}");
    // Empty text is kept as text, not dropped.
    assert!(
        sheet.contains("<c r=\"B2\" t=\"s\"><v>1</v></c>"),
        "{sheet}"
    );
    assert!(
        sheet.contains("<f>SUM(A3:A3,&#39;Sheet 2&#39;!B1)</f><v>2</v>"),
        "{sheet}"
    );
    assert!(sheet.contains("<mergeCell ref=\"B5:D6\"/>"), "{sheet}");
    assert!(
        sheet.contains(
            "<pane ySplit=\"1\" topLeftCell=\"A2\" activePane=\"bottomLeft\" state=\"frozen\"/>"
        ),
        "{sheet}"
    );
}

#[test]
fn sheet_names_are_made_ones_excel_takes() {
    let mut book = Spreadsheet::new();
    book.rename_sheet(0, "A very long sheet name that Excel would refuse")
        .expect("renamed");
    book.add_sheet(1, "A very long sheet name that Excel would refuse too")
        .expect("added");
    let bytes = book.to_xlsx().expect("it is written");
    let parts = parts(&bytes);
    let workbook = part(&parts, "xl/workbook.xml");
    assert!(
        workbook.contains("name=\"A very long sheet name that Exc\""),
        "{workbook}"
    );
    assert!(
        workbook.contains("name=\"A very long sheet name that (1)\""),
        "{workbook}"
    );
}

#[test]
fn a_sheet_becomes_csv_as_it_is_shown() {
    let mut book = Spreadsheet::new();
    book.set_cell(0, 0, 0, &CellValue::Text("Name".to_owned()), None)
        .expect("a cell");
    book.set_cell(
        0,
        0,
        2,
        &CellValue::Text("Say \"hi\", then go".to_owned()),
        None,
    )
    .expect("a cell");
    book.set_cell(0, 2, 1, &CellValue::Number(1.5), None)
        .expect("a cell");
    assert_eq!(
        book.to_csv(0).as_deref(),
        Some("Name,,\"Say \"\"hi\"\", then go\"\r\n,,\r\n,1.5,\r\n")
    );
    assert_eq!(book.to_csv(1), None, "there is no second sheet");
    assert_eq!(Spreadsheet::new().to_csv(0).as_deref(), Some(""));

    let budget = fixture("libreoffice-budget.ods");
    let csv = budget.to_csv(0).expect("it is written");
    assert!(
        csv.starts_with("Item,Cost,Date,Share\r\nPaper,12.50,2024-03-01,25%\r\n"),
        "{csv}"
    );
}

#[test]
fn long_text_repeated_across_a_sheet_stops_at_the_limits() {
    // 100 KB of text in every column of a thousand rows: terabytes if
    // written out, refused as soon as the limit is passed.
    let text = "x".repeat(100_000);
    let book = ods(&format!(
        "<table:table-row table:number-rows-repeated=\"1000\"><table:table-cell table:number-columns-repeated=\"16384\" office:value-type=\"string\"><text:p>{text}</text:p></table:table-cell></table:table-row>"
    ));
    assert_eq!(book.to_csv(0), None);
    assert_eq!(book.to_xlsx(), None);
}

#[test]
fn merges_end_within_excel_sheets() {
    let book = ods(
        "<table:table-row><table:table-cell table:number-rows-spanned=\"4294967295\" office:value-type=\"string\"><text:p>tall</text:p></table:table-cell></table:table-row>",
    );
    let bytes = book.to_xlsx().expect("it is written");
    let parts = parts(&bytes);
    let sheet = part(&parts, "xl/worksheets/sheet1.xml");
    assert!(
        sheet.contains("<mergeCell ref=\"A1:A1048576\"/>"),
        "{sheet}"
    );
}

#[test]
fn csvs_are_named_for_their_sheet_when_there_are_several() {
    let mut book = Spreadsheet::new();
    assert_eq!(book.csv_name("Sums", 0).as_deref(), Some("Sums.csv"));
    assert_eq!(book.csv_name("Sums", 1), None);
    book.add_sheet(1, "Notes").expect("a sheet is added");
    assert_eq!(
        book.csv_name("Sums", 1).as_deref(),
        Some("Sums - Notes.csv")
    );
}
