//! The spreadsheet editor's model side (D-099): formulas as typed, what
//! typing makes of a cell, and the grid.

use larder_odf::CellValue;
use larder_odf::Formula;
use larder_odf::Limits;
use larder_odf::MAX_WINDOW_ROWS;
use larder_odf::Package;
use larder_odf::SheetError;
use larder_odf::Spreadsheet;
use larder_odf::cell_input;
use larder_odf::formula_from_input;
use larder_odf::formula_input;
use larder_odf::read_input;

fn fixture(name: &str) -> Spreadsheet {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    let bytes = std::fs::read(path).expect("the fixture is there");
    Spreadsheet::open(&bytes, &Limits::default()).expect("the spreadsheet opens")
}

fn reopened(spreadsheet: &Spreadsheet) -> Spreadsheet {
    Spreadsheet::open(
        &spreadsheet.to_bytes().expect("it writes"),
        &Limits::default(),
    )
    .expect("it opens")
}

/// Noon on 2024-03-01.
const NOW: f64 = 45_352.5;

#[test]
fn formulas_are_typed_as_libreoffice_shows_them() {
    let cases = [
        ("=SUM(A1:B2)", "of:=SUM([.A1:.B2])", "=SUM(A1:B2)"),
        (
            "=sum(a1, $B$2)",
            "of:=SUM([.A1]; [.$B$2])",
            "=SUM(A1; $B$2)",
        ),
        (
            "=Sheet2.A1+$Sheet2.$C$3",
            "of:=[Sheet2.A1]+[$Sheet2.$C$3]",
            "=Sheet2.A1+$Sheet2.$C$3",
        ),
        ("=Sheet2!A1", "of:=[Sheet2.A1]", "=Sheet2.A1"),
        (
            "='My ''best'' sheet'.A1*2",
            "of:=['My ''best'' sheet'.A1]*2",
            "='My ''best'' sheet'.A1*2",
        ),
        ("='Data'.B3:C4", "of:=[Data.B3:.C4]", "=Data.B3:C4"),
        ("=SUM(A:A;1:3)", "of:=SUM([.A:.A];[.1:.3])", "=SUM(A:A;1:3)"),
        (
            "=IF(A1>1,\"a,b\",2.5E3)",
            "of:=IF([.A1]>1;\"a,b\";2.5E3)",
            "=IF(A1>1;\"a,b\";2.5E3)",
        ),
        (
            "=LOG10(100)+TRUE()",
            "of:=LOG10(100)+TRUE()",
            "=LOG10(100)+TRUE()",
        ),
        (
            "=\"say \"\"hi\"\"\"&A1",
            "of:=\"say \"\"hi\"\"\"&[.A1]",
            "=\"say \"\"hi\"\"\"&A1",
        ),
        ("=-A1%", "of:=-[.A1]%", "=-A1%"),
        ("=true", "of:=TRUE", "=TRUE"),
    ];
    for (typed, stored, shown) in cases {
        assert_eq!(formula_from_input(typed).as_deref(), Ok(stored), "{typed}");
        assert_eq!(formula_input(stored), shown, "{stored}");
        assert_eq!(
            formula_from_input(shown).as_deref(),
            Ok(stored),
            "{shown} reads back"
        );
    }
    for bad in [
        "SUM(A1)", "=SUM(A1", "=A1:", "=XFE1", "=A0", "=\"open", "=FOO", "=A1:3",
    ] {
        assert!(formula_from_input(bad).is_err(), "{bad}");
    }
    // Another namespace is shown as stored.
    assert_eq!(formula_input("msoxl:=A1+1"), "msoxl:=A1+1");
}

#[test]
fn every_fixture_formula_reads_back_the_same() {
    let spreadsheet = fixture("libreoffice-formulas.ods");
    let mut count = 0;
    for sheet in spreadsheet.sheets() {
        let used = sheet.used();
        for row in 0..used.rows {
            for column in 0..used.columns {
                let Some(stored) = sheet.cell(row, column).formula else {
                    continue;
                };
                let typed = formula_input(&stored);
                let again = formula_from_input(&typed).expect("it reads back");
                assert_eq!(
                    Formula::parse(&again).map(|f| f.expr),
                    Formula::parse(&stored).map(|f| f.expr),
                    "{stored} shown as {typed}, read back as {again}"
                );
                count += 1;
            }
        }
    }
    assert_eq!(count, 134);
}

#[test]
fn typing_makes_values_as_libreoffice_does() {
    let cases = [
        ("", CellValue::Empty),
        ("42", CellValue::Number(42.0)),
        ("-1,234.5", CellValue::Number(-1234.5)),
        ("2e3", CellValue::Number(2000.0)),
        ("12.5%", CellValue::Percentage(0.125)),
        ("true", CellValue::Boolean(true)),
        ("FALSE", CellValue::Boolean(false)),
        ("2024-03-01", CellValue::Date("2024-03-01".into())),
        (
            "2024-02-29 14:30",
            CellValue::Date("2024-02-29T14:30:00".into()),
        ),
        ("14:30", CellValue::Time("PT14H30M00S".into())),
        ("36:15:05", CellValue::Time("PT36H15M05S".into())),
        ("'42", CellValue::Text("42".into())),
        ("hello", CellValue::Text("hello".into())),
        ("1,23", CellValue::Text("1,23".into())),
        ("2023-02-29", CellValue::Text("2023-02-29".into())),
        ("inf", CellValue::Text("inf".into())),
        ("NaN", CellValue::Text("NaN".into())),
        ("25:61", CellValue::Text("25:61".into())),
        ("=", CellValue::Text("=".into())),
        ("2024-+1-01", CellValue::Text("2024-+1-01".into())),
        (
            "2024-03-01T14:30:00Z",
            CellValue::Text("2024-03-01T14:30:00Z".into()),
        ),
    ];
    for (typed, value) in cases {
        let input = read_input(typed).expect("it reads");
        assert_eq!(input.value, value, "{typed:?}");
        assert_eq!(input.formula, None, "{typed:?}");
    }
    assert_eq!(read_input("=A1+").map(|_| ()), Err(SheetError::BadFormula));
    // A formula of another namespace isn't made text by editing it.
    assert_eq!(
        read_input("msoxl:=A2").map(|_| ()),
        Err(SheetError::BadFormula)
    );
}

#[test]
fn the_formula_bar_shows_what_types_back_the_same() {
    let values = [
        CellValue::Number(1234.5),
        CellValue::Number(1e-20),
        CellValue::Percentage(0.125),
        CellValue::Boolean(true),
        CellValue::Date("2024-03-01".into()),
        CellValue::Date("2024-03-01T14:30:05".into()),
        CellValue::Time("PT36H15M05S".into()),
        CellValue::Text("plain".into()),
        CellValue::Text("42".into()),
        CellValue::Text("TRUE".into()),
        CellValue::Text("'quoted".into()),
        CellValue::Text("=not a formula".into()),
    ];
    for value in values {
        let mut spreadsheet = Spreadsheet::new();
        spreadsheet.set_cell(0, 0, 0, &value, None).expect("set");
        let cell = spreadsheet.sheets().next().expect("a sheet").cell(0, 0);
        let typed = cell_input(&cell);
        let input = read_input(&typed).expect("it reads");
        assert_eq!(input.value, value, "{value:?} shown as {typed:?}");
    }
}

#[test]
fn entering_works_formulas_out_and_saves_them() {
    let mut spreadsheet = Spreadsheet::new();
    spreadsheet.enter(0, 0, 0, "2", NOW).expect("A1");
    spreadsheet.enter(0, 1, 0, "3", NOW).expect("A2");
    spreadsheet
        .enter(0, 2, 0, "=sum(A1:A2)*10", NOW)
        .expect("A3");
    let value =
        |spreadsheet: &Spreadsheet, row| spreadsheet.sheets().next().expect("a sheet").cell(row, 0);
    assert_eq!(value(&spreadsheet, 2).value, CellValue::Number(50.0));
    // Changing an input changes what uses it.
    spreadsheet.enter(0, 0, 0, "7", NOW).expect("A1 again");
    assert_eq!(value(&spreadsheet, 2).value, CellValue::Number(100.0));
    let saved = reopened(&spreadsheet);
    let cell = value(&saved, 2);
    assert_eq!(cell.value, CellValue::Number(100.0));
    assert_eq!(cell.formula.as_deref(), Some("of:=SUM([.A1:.A2])*10"));
    assert_eq!(cell.text, "100");
    assert_eq!(cell_input(&cell), "=SUM(A1:A2)*10");
    // A function Larder doesn't know: #NAME?, until LibreOffice works it
    // out (an error is written as its text, D-095).
    spreadsheet
        .enter(0, 3, 0, "=BESSELJ(1;0)", NOW)
        .expect("A4");
    assert_eq!(
        value(&spreadsheet, 3).value,
        CellValue::Text("#NAME?".into())
    );
    // A formula that doesn't read changes nothing.
    let before = spreadsheet.clone();
    assert_eq!(
        spreadsheet.enter(0, 4, 0, "=SUM(", NOW),
        Err(SheetError::BadFormula)
    );
    assert_eq!(spreadsheet, before);
    assert_eq!(
        spreadsheet.enter(7, 0, 0, "1", NOW),
        Err(SheetError::NoSuchSheet)
    );
}

#[test]
fn numbers_typed_into_formatted_cells_take_their_format() {
    // The formulas fixture's date cells (DATE results) use an ISO format.
    let mut spreadsheet = fixture("libreoffice-formulas.ods");
    let calc = spreadsheet.sheets().nth(1).expect("Calc");
    let row = (0..200)
        .find(|row| {
            calc.cell(*row, 0)
                .formula
                .is_some_and(|formula| formula.contains("DATE(2024;2;30)"))
        })
        .expect("the DATE row");
    spreadsheet.enter(1, row, 0, "45352", NOW).expect("typed");
    let cell = spreadsheet.sheets().nth(1).expect("Calc").cell(row, 0);
    assert_eq!(cell.value, CellValue::Date("2024-03-01".into()));
    assert_eq!(cell.text, "2024-03-01");
    assert_eq!(cell.formula, None);
}

/// A spreadsheet of one sheet whose rows are `rows`, with `styles` as
/// its automatic styles.
fn sheet_of(styles: &str, rows: &str) -> Spreadsheet {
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
             <office:body><office:spreadsheet><table:table table:name=\"T\">{rows}</table:table>\
             </office:spreadsheet></office:body></office:document-content>"
        )
        .into_bytes(),
    );
    Spreadsheet::open(&package.write().expect("it writes"), &Limits::default()).expect("it opens")
}

#[test]
fn the_grid_draws_a_window_with_its_formats() {
    let spreadsheet = sheet_of(
        "<style:style style:name=\"co1\" style:family=\"table-column\"><style:table-column-properties style:column-width=\"3cm\"/></style:style>\
         <style:style style:name=\"bold\" style:family=\"table-cell\"><style:table-cell-properties fo:background-color=\"#ffff00\"/>\
         <style:text-properties fo:font-weight=\"bold\"/></style:style>\
         <style:style style:name=\"evil\" style:family=\"table-cell\"><style:table-cell-properties fo:background-color=\"red;position:fixed\"/></style:style>",
        "<table:table-column table:style-name=\"co1\"/><table:table-column table:number-columns-repeated=\"2\"/>\
         <table:table-column table:visibility=\"collapse\"/>\
         <table:table-row><table:table-cell table:style-name=\"bold\" office:value-type=\"string\"><text:p>&lt;b&gt;&amp;</text:p></table:table-cell>\
         <table:table-cell table:number-columns-spanned=\"2\" table:number-rows-spanned=\"3\" office:value-type=\"float\" office:value=\"5\"><text:p>5</text:p></table:table-cell>\
         <table:covered-table-cell/><table:table-cell table:style-name=\"evil\" office:value-type=\"string\"><text:p>two<text:line-break/>lines</text:p></table:table-cell></table:table-row>\
         <table:table-row table:visibility=\"collapse\"><table:table-cell/><table:covered-table-cell table:number-columns-repeated=\"2\"/></table:table-row>",
    );
    let html = spreadsheet.grid_html(0, 0..2, 0..4).expect("a grid");
    assert!(html.contains("<col style=\"width:3cm;\">"), "{html}");
    assert!(html.contains("<th data-c=\"3\">D</th>"), "{html}");
    assert!(
        html.contains("<col style=\"visibility:collapse;\"></colgroup>"),
        "a hidden column: {html}"
    );
    assert!(
        html.contains("<td data-c=\"0\" style=\"font-weight:bold;background-color:#ffff00;\">&lt;b&gt;&amp;</td>"),
        "escaped, in its format: {html}"
    );
    // The merge is clipped to the two rows drawn, and covers its cells.
    assert!(
        html.contains(
            "<td data-c=\"1\" rowspan=\"2\" colspan=\"2\" style=\"text-align:right;\">5</td>"
        ),
        "{html}"
    );
    assert!(
        !html.contains("<td data-c=\"2\""),
        "covered cells aren't drawn: {html}"
    );
    assert!(html.contains(">two<br>lines</td>"), "{html}");
    assert!(
        !html.contains("position"),
        "a bad colour is left out: {html}"
    );
    assert!(
        html.contains("<tr data-r=\"1\" style=\"display:none;\">"),
        "{html}"
    );
    // A window starting inside the merge draws its covered cells empty.
    let html = spreadsheet.grid_html(0, 1..2, 2..3).expect("a grid");
    assert!(html.contains("<td data-c=\"2\"></td>"), "{html}");
    // A cell under a span that the file doesn't mark covered is drawn,
    // as the file has it.
    let loose = sheet_of(
        "",
        "<table:table-row><table:table-cell table:number-columns-spanned=\"2\" office:value-type=\"string\"><text:p>wide</text:p></table:table-cell>\
         <table:table-cell office:value-type=\"string\"><text:p>kept</text:p></table:table-cell></table:table-row>",
    );
    let html = loose.grid_html(0, 0..1, 0..3).expect("a grid");
    assert!(html.contains("<td data-c=\"1\">kept</td>"), "{html}");
    assert_eq!(spreadsheet.grid_html(0, 0..MAX_WINDOW_ROWS + 1, 0..1), None);
    assert_eq!(spreadsheet.grid_html(3, 0..1, 0..1), None);
}

#[test]
fn far_windows_of_huge_sheets_draw_quickly() {
    let spreadsheet = sheet_of(
        "",
        "<table:table-row table:number-rows-repeated=\"1048570\">\
         <table:table-cell table:number-columns-repeated=\"16384\" office:value-type=\"float\" office:value=\"1\"><text:p>1</text:p></table:table-cell></table:table-row>",
    );
    let started = std::time::Instant::now();
    let html = spreadsheet
        .grid_html(0, 1_048_000..1_048_100, 16_300..16_384)
        .expect("a grid");
    assert!(
        started.elapsed().as_secs() < 5,
        "took {:?}",
        started.elapsed()
    );
    assert!(html.contains("<th>1048100</th>"), "row numbers from 1");
    assert!(html.contains("<th data-c=\"16383\">XFD</th>"));
    assert_eq!(html.matches("<td").count(), 100 * 84);
}

#[test]
fn long_text_repeated_over_a_window_is_drawn_cut_short() {
    let long = "x".repeat(500_000);
    let spreadsheet = sheet_of(
        "",
        &format!(
            "<table:table-row table:number-rows-repeated=\"1000000\">\
             <table:table-cell table:number-columns-repeated=\"16384\" office:value-type=\"string\"><text:p>{long}</text:p></table:table-cell></table:table-row>"
        ),
    );
    let started = std::time::Instant::now();
    let html = spreadsheet.grid_html(0, 0..200, 0..40).expect("a grid");
    assert!(
        started.elapsed().as_secs() < 5,
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(html.matches("<td").count(), 200 * 40);
    assert!(html.len() < 4_000_000, "{} bytes", html.len());
    // The formula bar still has all of it.
    let cell = spreadsheet.sheets().next().expect("a sheet").cell(150, 30);
    assert_eq!(cell_input(&cell).len(), 500_000);
}
