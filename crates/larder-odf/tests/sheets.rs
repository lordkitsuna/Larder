//! Spreadsheets shown as tables (D-089).

use std::io::Write;

use larder_odf::Limits;
use larder_odf::MAX_HTML;
use larder_odf::OdfError;
use larder_odf::Package;
use larder_odf::SheetFormat;
use larder_odf::spreadsheet_html;

/// The namespaces of an OpenDocument spreadsheet's content.
const ODS_NAMESPACES: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0""#;

/// An OpenDocument spreadsheet of `tables`.
fn ods(tables: &str) -> Vec<u8> {
    let mut package = Package::new("application/vnd.oasis.opendocument.spreadsheet");
    package.set(
        "content.xml",
        format!(
            "<office:document-content {ODS_NAMESPACES}><office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body></office:document-content>"
        )
        .into_bytes(),
    );
    package.write().expect("it writes")
}

/// An Excel workbook: `sheets` (in `workbook.xml`), each sheet's part,
/// shared strings and styles.
fn xlsx(workbook: &str, sheets: &[&str], shared: &str, styles: &str) -> Vec<u8> {
    const MAIN: &str = r#"xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
    const RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
    const TYPES: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let mut relationships: Vec<String> = (1..=sheets.len())
        .map(|index| {
            format!(r#"<Relationship Id="rId{index}" Type="{TYPES}/worksheet" Target="worksheets/sheet{index}.xml"/>"#)
        })
        .collect();
    relationships.push(format!(
        r#"<Relationship Id="rS" Type="{TYPES}/sharedStrings" Target="sharedStrings.xml"/>"#
    ));
    relationships.push(format!(
        r#"<Relationship Id="rT" Type="{TYPES}/styles" Target="styles.xml"/>"#
    ));
    let mut parts = vec![
        (
            "_rels/.rels".to_owned(),
            format!(
                r#"<Relationships xmlns="{RELATIONSHIPS}"><Relationship Id="rId1" Type="{TYPES}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
            ),
        ),
        (
            "xl/workbook.xml".to_owned(),
            format!("<workbook {MAIN}>{workbook}</workbook>"),
        ),
        (
            "xl/_rels/workbook.xml.rels".to_owned(),
            format!(
                r#"<Relationships xmlns="{RELATIONSHIPS}">{}</Relationships>"#,
                relationships.concat()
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
    ];
    for (index, sheet) in sheets.iter().enumerate() {
        parts.push((
            format!("xl/worksheets/sheet{}.xml", index + 1),
            format!("<worksheet {MAIN}>{sheet}</worksheet>"),
        ));
    }
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (path, text) in parts {
        writer
            .start_file(path, zip::write::SimpleFileOptions::default())
            .expect("an entry starts");
        writer.write_all(text.as_bytes()).expect("it is written");
    }
    writer.finish().expect("the zip ends").into_inner()
}

fn html(bytes: &[u8], format: SheetFormat) -> String {
    spreadsheet_html(bytes, format, &Limits::default()).expect("the spreadsheet reads")
}

/// What both LibreOffice files show, saved as `.ods` and as `.xlsx`.
fn check_budget(html: &str) {
    for shown in [
        r##"<a href="#sheet-1">Budget</a><a href="#sheet-2">Notes</a>"##,
        "<th>A</th><th>B</th><th>C</th><th>D</th>",
        "<tr><th>1</th><td>Item</td><td>Cost</td><td>Date</td><td>Share</td></tr>",
        r#"<td class="number">12.50</td><td class="number">2024-03-01</td><td class="number">25%</td>"#,
        r#"<td class="number">1,234.50</td>"#,
        r#"<td colspan="2">Total</td><td class="number">1,247.00</td><td></td>"#,
        "<td>café 日本語</td>",
        "<td>line one<br>line two</td>",
    ] {
        assert!(html.contains(shown), "{shown} is shown: {html}");
    }
}

#[test]
fn opendocument_spreadsheets_show_as_libreoffice_wrote_them() {
    check_budget(&html(
        include_bytes!("fixtures/libreoffice-budget.ods"),
        SheetFormat::OpenDocument,
    ));
}

#[test]
fn excel_workbooks_show_their_values_formatted() {
    check_budget(&html(
        include_bytes!("fixtures/libreoffice-budget.xlsx"),
        SheetFormat::Excel,
    ));
}

#[test]
fn file_names_say_the_format() {
    assert_eq!(
        SheetFormat::of_name("a.ODS"),
        Some(SheetFormat::OpenDocument)
    );
    assert_eq!(
        SheetFormat::of_name("a.ots"),
        Some(SheetFormat::OpenDocument)
    );
    assert_eq!(SheetFormat::of_name("a.xlsx"), Some(SheetFormat::Excel));
    assert_eq!(SheetFormat::of_name("a.xls"), None);
    assert_eq!(SheetFormat::of_name("xlsx"), None);
}

#[test]
fn what_is_shown_is_escaped() {
    let table = r#"<table:table table:name="&lt;b&gt;sheet"><table:table-row><table:table-cell office:value-type="string"><text:p>&lt;script&gt;alert(1)&lt;/script&gt; &amp; <text:s text:c="2"/>x</text:p></table:table-cell></table:table-row></table:table>"#;
    let shown = html(&ods(table), SheetFormat::OpenDocument);
    assert!(
        shown.contains("&lt;b&gt;sheet")
            && shown.contains("&lt;script&gt;alert(1)&lt;/script&gt; &amp;   x"),
        "{shown}"
    );
    assert!(
        !shown.contains("<script") && !shown.contains("<b>"),
        "{shown}"
    );
}

#[test]
fn repeated_rows_and_columns_are_counted_not_made() {
    // A million rows of 16,384 cells each, in a few hundred bytes.
    let table = r#"<table:table table:name="Big"><table:table-row table:number-rows-repeated="1048576"><table:table-cell table:number-columns-repeated="16384" office:value-type="float" office:value="1"><text:p>1</text:p></table:table-cell></table:table-row></table:table>"#;
    let started = std::time::Instant::now();
    let shown = html(&ods(table), SheetFormat::OpenDocument);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "quick: {:?}",
        started.elapsed()
    );
    assert!(shown.len() <= MAX_HTML + 4096, "{} bytes", shown.len());
    assert!(
        shown.contains("Only the first 1000 rows and 100 columns are shown"),
        "the rest is said to be cut"
    );
    assert!(shown.contains("<th>CV</th></tr>") && !shown.contains("<th>CW</th>"));
    assert_eq!(
        shown.matches("<tr>").count(),
        1001,
        "a header and 1000 rows"
    );
}

#[test]
fn all_cells_together_are_limited() {
    let table = |index: usize| {
        format!(
            r#"<table:table table:name="S{index}"><table:table-row table:number-rows-repeated="1000"><table:table-cell table:number-columns-repeated="100" office:value-type="string"><text:p>x</text:p></table:table-cell></table:table-row></table:table>"#
        )
    };
    let tables: String = (0..5).map(table).collect();
    let shown = html(&ods(&tables), SheetFormat::OpenDocument);
    assert!(shown.contains("Some cells aren't shown"), "cut");
    assert!(shown.len() <= MAX_HTML + 65_536, "{} bytes", shown.len());
}

#[test]
fn sheets_with_nothing_say_so() {
    let tables = r#"<table:table table:name="Empty"><table:table-row table:number-rows-repeated="1048576"><table:table-cell table:number-columns-repeated="1024"/></table:table-row></table:table>"#;
    let shown = html(&ods(tables), SheetFormat::OpenDocument);
    assert!(shown.contains("This sheet is empty."), "{shown}");
    let none = html(&ods(""), SheetFormat::OpenDocument);
    assert!(none.contains("This file has no sheets to show."), "{none}");
}

#[test]
fn excel_cells_of_every_kind() {
    let workbook = r#"<workbookPr date1904="1"/><sheets>
        <sheet name="Shown" sheetId="1" r:id="rId1"/>
        <sheet name="Hidden" sheetId="2" state="hidden" r:id="rId2"/></sheets>"#;
    let shared = r#"<si><t>shared</t></si><si><r><t>rich </t></r><r><t>text</t></r><rPh><t>ignored</t></rPh></si>"#;
    let styles = r#"<numFmts><numFmt numFmtId="200" formatCode="yyyy-mm-dd"/></numFmts>
        <cellXfs><xf numFmtId="0"/><xf numFmtId="200"/><xf numFmtId="10"/></cellXfs>"#;
    let shown_sheet = r#"<sheetData>
        <row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c><c r="C1" t="s"><v>99</v></c></row>
        <row r="2"><c t="inlineStr"><is><t>inline</t></is></c><c t="b"><v>1</v></c><c t="e"><v>#DIV/0!</v></c><c t="str"><f>A1</f><v>formula</v></c></row>
        <row r="4"><c r="B4" s="1"><v>0</v></c><c r="C4" s="2"><v>0.125</v></c><c r="D4"><v>3.5</v></c></row>
        </sheetData><mergeCells><mergeCell ref="A5:C6"/></mergeCells>"#;
    let hidden_sheet =
        r#"<sheetData><row r="1"><c t="inlineStr"><is><t>secret</t></is></c></row></sheetData>"#;
    let shown = html(
        &xlsx(workbook, &[shown_sheet, hidden_sheet], shared, styles),
        SheetFormat::Excel,
    );
    for cell in [
        "<td>shared</td><td>rich text</td><td></td>",
        "<td>inline</td><td>TRUE</td><td>#DIV/0!</td><td>formula</td>",
        "<tr><th>3</th><td></td><td></td><td></td><td></td></tr>",
        r#"<td class="number">1904-01-01</td><td class="number">12.50%</td><td class="number">3.5</td>"#,
        r#"<tr><th>5</th><td colspan="3" rowspan="2"></td><td></td></tr><tr><th>6</th><td></td></tr>"#,
    ] {
        assert!(shown.contains(cell), "{cell}: {shown}");
    }
    assert!(
        !shown.contains("secret") && !shown.contains("Hidden") && !shown.contains("ignored"),
        "{shown}"
    );
}

#[test]
fn what_is_not_a_spreadsheet_is_refused() {
    let limits = Limits::default();
    assert!(matches!(
        spreadsheet_html(b"not a zip", SheetFormat::Excel, &limits),
        Err(OdfError::Zip(_))
    ));
    assert!(matches!(
        spreadsheet_html(
            include_bytes!("fixtures/libreoffice-text.odt"),
            SheetFormat::OpenDocument,
            &limits
        ),
        Err(OdfError::MissingPart(_))
    ));
    assert!(matches!(
        spreadsheet_html(
            include_bytes!("fixtures/libreoffice-text.docx"),
            SheetFormat::Excel,
            &limits
        ),
        Err(OdfError::MissingPart(_))
    ));
    assert!(
        spreadsheet_html(
            include_bytes!("fixtures/libreoffice-budget.xlsx"),
            SheetFormat::OpenDocument,
            &limits
        )
        .is_err()
    );
}

/// A row of one cell, `cell`, repeated `rows` times.
fn ods_row(cell: &str, rows: usize) -> String {
    format!(r#"<table:table-row table:number-rows-repeated="{rows}">{cell}</table:table-row>"#)
}

#[test]
fn runs_of_spaces_stop_at_the_cell_limit() {
    let spaces = r#"<text:s text:c="2000"/>"#.repeat(100_000);
    let table = format!(
        r#"<table:table table:name="S">{}</table:table>"#,
        ods_row(
            &format!(
                r#"<table:table-cell office:value-type="string"><text:p>a{spaces}b</text:p></table:table-cell>"#
            ),
            1
        )
    );
    let started = std::time::Instant::now();
    let shown = html(&ods(&table), SheetFormat::OpenDocument);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    assert!(shown.len() < 20_000, "{} bytes", shown.len());
    assert!(shown.contains("…"), "the cell is cut");
}

#[test]
fn long_text_repeated_is_not_copied_past_the_limits() {
    let long = "語".repeat(2_000);
    let table = |index: usize| {
        format!(
            r#"<table:table table:name="S{index}">{}</table:table>"#,
            ods_row(
                &format!(
                    r#"<table:table-cell table:number-columns-repeated="100" office:value-type="string"><text:p>{long}</text:p></table:table-cell>"#
                ),
                1000
            )
        )
    };
    let tables: String = (0..256).map(table).collect();
    let started = std::time::Instant::now();
    let shown = html(&ods(&tables), SheetFormat::OpenDocument);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    assert!(shown.contains("Some cells aren't shown"), "cut");
    assert!(shown.len() <= MAX_HTML + 65_536, "{} bytes", shown.len());
}

#[test]
fn sheets_past_the_most_shown_are_noted() {
    let tables: String = (0..300)
        .map(|index| format!(r#"<table:table table:name="S{index}"/>"#))
        .collect();
    let shown = html(&ods(&tables), SheetFormat::OpenDocument);
    assert!(shown.contains(r##"href="#sheet-256""##) && !shown.contains("#sheet-257"));
    assert!(
        shown.contains("Only the first 256 sheets are shown"),
        "noted"
    );
}

#[test]
fn hidden_sheets_rows_and_columns_are_not_shown() {
    let tables = r#"
        <table:table table:name="Seen">
            <table:table-column/><table:table-column table:visibility="collapse"/><table:table-column/>
            <table:table-row><table:table-cell office:value-type="string"><text:p>a</text:p></table:table-cell><table:table-cell office:value-type="string"><text:p>hidden column</text:p></table:table-cell><table:table-cell office:value-type="string"><text:p>c</text:p></table:table-cell></table:table-row>
            <table:table-row table:visibility="filter"><table:table-cell office:value-type="string"><text:p>hidden row</text:p></table:table-cell></table:table-row>
            <table:table-row><table:table-cell office:value-type="string"><text:p>last</text:p></table:table-cell></table:table-row>
        </table:table>
        <table:table table:name="Secret" table:style-name="ta2"><table:table-row><table:table-cell office:value-type="string"><text:p>hidden sheet</text:p></table:table-cell></table:table-row></table:table>"#;
    let mut package = Package::new("application/vnd.oasis.opendocument.spreadsheet");
    package.set(
        "content.xml",
        format!(
            r#"<office:document-content {ODS_NAMESPACES} xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"><office:automatic-styles><style:style style:name="ta2" style:family="table"><style:table-properties table:display="false"/></style:style></office:automatic-styles><office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body></office:document-content>"#
        )
        .into_bytes(),
    );
    let shown = html(
        &package.write().expect("it writes"),
        SheetFormat::OpenDocument,
    );
    assert!(shown.contains("<td>a</td><td></td><td>c</td>"), "{shown}");
    assert!(shown.contains("<tr><th>3</th><td>last</td>"), "{shown}");
    for hidden in ["hidden column", "hidden row", "hidden sheet", "Secret"] {
        assert!(!shown.contains(hidden), "{hidden}: {shown}");
    }

    let sheet = r#"<cols><col min="2" max="2" hidden="1"/></cols><sheetData>
        <row r="1"><c r="A1" t="inlineStr"><is><t>a</t></is></c><c r="B1" t="inlineStr"><is><t>hidden column</t></is></c><c r="C1" t="inlineStr"><is><t>c</t></is></c></row>
        <row r="2" hidden="1"><c r="A2" t="inlineStr"><is><t>hidden row</t></is></c></row>
        <row r="3"><c r="A3" t="inlineStr"><is><t>last</t></is></c></row></sheetData>"#;
    let shown = html(
        &xlsx(
            r#"<sheets><sheet name="Seen" sheetId="1" r:id="rId1"/></sheets>"#,
            &[sheet],
            "",
            "",
        ),
        SheetFormat::Excel,
    );
    assert!(shown.contains("<td>a</td><td></td><td>c</td>"), "{shown}");
    assert!(!shown.contains("hidden"), "{shown}");
}

#[test]
fn rows_spanned_cover_the_cells_below() {
    let table = r#"<table:table table:name="S">
        <table:table-row><table:table-cell table:number-rows-spanned="2" office:value-type="string"><text:p>tall</text:p></table:table-cell><table:table-cell office:value-type="string"><text:p>b1</text:p></table:table-cell></table:table-row>
        <table:table-row><table:covered-table-cell/><table:table-cell office:value-type="string"><text:p>b2</text:p></table:table-cell></table:table-row>
        </table:table>"#;
    let shown = html(&ods(table), SheetFormat::OpenDocument);
    assert!(
        shown.contains(r#"<tr><th>1</th><td rowspan="2">tall</td><td>b1</td></tr><tr><th>2</th><td>b2</td></tr>"#),
        "{shown}"
    );
}

#[test]
fn excel_sheets_named_twice_are_read_once() {
    let mut workbook = String::from("<sheets>");
    for index in 0..300 {
        workbook.push_str(&format!(
            r#"<sheet name="S{index}" sheetId="{index}" r:id="rId1"/>"#
        ));
    }
    workbook.push_str("</sheets>");
    let sheet = r#"<sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>once</t></is></c></row></sheetData>"#;
    let shown = html(&xlsx(&workbook, &[sheet], "", ""), SheetFormat::Excel);
    assert_eq!(shown.matches("once").count(), 1, "{shown}");
    assert!(!shown.contains("sheet-tabs"), "one sheet: {shown}");
}

#[test]
fn excel_merges_that_overlap_cost_the_grid_only() {
    let merges: String = (0..100)
        .map(|index| {
            let column = |number: usize| {
                let mut letters = String::new();
                let mut rest = number + 1;
                while rest > 0 {
                    letters.insert(
                        0,
                        char::from(b'A' + u8::try_from((rest - 1) % 26).expect("a letter")),
                    );
                    rest = (rest - 1) / 26;
                }
                letters
            };
            format!(
                r#"<mergeCell ref="{}{}:CV1000"/>"#,
                column(99 - index),
                index + 1
            )
        })
        .collect();
    let sheet = format!("<sheetData/><mergeCells>{merges}</mergeCells>");
    let sheets: Vec<&str> = std::iter::repeat_n(sheet.as_str(), 256).collect();
    let mut workbook = String::from("<sheets>");
    for index in 1..=256 {
        workbook.push_str(&format!(
            r#"<sheet name="S{index}" sheetId="{index}" r:id="rId{index}"/>"#
        ));
    }
    workbook.push_str("</sheets>");
    let started = std::time::Instant::now();
    let shown = html(&xlsx(&workbook, &sheets, "", ""), SheetFormat::Excel);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    assert!(
        shown.contains(r#"<td colspan="1" rowspan="1000">"#) || shown.contains(r#"rowspan="1000""#)
    );
}

#[test]
fn excel_rows_out_of_order_or_far_away() {
    let sheet = r#"<sheetData>
        <row r="5"><c r="A5" t="inlineStr"><is><t>five</t></is></c></row>
        <row r="2"><c r="A2" t="inlineStr"><is><t>two</t></is></c></row>
        <row><c r="C3" t="inlineStr"><is><t>three</t></is></c></row>
        <row r="99999999"><c t="inlineStr"><is><t>far</t></is></c></row>
        </sheetData>"#;
    let shown = html(
        &xlsx(
            r#"<sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets>"#,
            &[sheet],
            "",
            "",
        ),
        SheetFormat::Excel,
    );
    for cell in [
        "<tr><th>2</th><td>two</td>",
        "<tr><th>3</th><td></td><td></td><td>three</td>",
        "<tr><th>5</th><td>five</td>",
        "Only the first 1000 rows",
    ] {
        assert!(shown.contains(cell), "{cell}: {shown}");
    }
    assert!(!shown.contains("far"), "{shown}");
}

#[test]
fn excel_values_are_escaped() {
    let shared = r#"<si><t>&lt;img src=x onerror=alert(1)&gt;</t></si>"#;
    let styles = r#"<numFmts><numFmt numFmtId="200" formatCode="&quot;&lt;b&gt;&quot;0"/></numFmts><cellXfs><xf numFmtId="0"/><xf numFmtId="200"/></cellXfs>"#;
    let sheet = r#"<sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" s="1"><v>7</v></c></row></sheetData>"#;
    let shown = html(
        &xlsx(
            r#"<sheets><sheet name="&lt;i&gt;x" sheetId="1" r:id="rId1"/><sheet name="two" sheetId="2" r:id="rId1"/></sheets>"#,
            &[sheet],
            shared,
            styles,
        ),
        SheetFormat::Excel,
    );
    assert!(
        shown.contains("&lt;img src=x onerror=alert(1)&gt;")
            && shown.contains("&lt;b&gt;7")
            && shown.contains("&lt;i&gt;x"),
        "{shown}"
    );
    assert!(
        !shown.contains("<img") && !shown.contains("<b>") && !shown.contains("<i>"),
        "{shown}"
    );
}
