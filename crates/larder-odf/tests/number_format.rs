//! Number formats (D-097): OpenDocument's data styles read, values shown
//! as LibreOffice shows them, and new formats written.

use larder_odf::CellRange;
use larder_odf::CellValue;
use larder_odf::Compare;
use larder_odf::Condition;
use larder_odf::FormatMap;
use larder_odf::Limits;
use larder_odf::NumberFormat;
use larder_odf::SheetError;
use larder_odf::Span;
use larder_odf::Spreadsheet;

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

fn one(row: u32, column: u32) -> CellRange {
    CellRange {
        row,
        column,
        span: Span::ONE,
    }
}

/// Every cell of every sheet of `spreadsheet` whose format shows its
/// value: what Larder shows, and what the file says was shown.
fn shown_and_saved(spreadsheet: &Spreadsheet) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for (index, sheet) in spreadsheet.sheets().enumerate() {
        let used = sheet.used();
        for row in 0..used.rows {
            for column in 0..used.columns {
                let cell = sheet.cell(row, column);
                if let Some(shown) = spreadsheet.shown(index, row, column, &cell.value) {
                    pairs.push((shown, cell.text));
                }
            }
        }
    }
    pairs
}

#[test]
fn values_are_shown_as_libreoffice_shows_them() {
    let pairs = shown_and_saved(&fixture("libreoffice-formats.ods"));
    assert_eq!(pairs.len(), 41, "every value has a format: {pairs:?}");
    let wrong: Vec<&(String, String)> = pairs
        .iter()
        .filter(|(ours, theirs)| ours != theirs)
        .collect();
    assert!(wrong.is_empty(), "(Larder, LibreOffice): {wrong:?}");
}

#[test]
fn the_budget_shows_as_saved() {
    let pairs = shown_and_saved(&fixture("libreoffice-budget.ods"));
    assert!(pairs.len() >= 6, "{pairs:?}");
    for (ours, theirs) in &pairs {
        assert_eq!(ours, theirs);
    }
}

#[test]
fn setting_a_value_shows_it_in_its_format() {
    let mut spreadsheet = fixture("libreoffice-budget.ods");
    // B3 is in the column of two decimals, grouped.
    spreadsheet
        .set_cell(0, 2, 1, &CellValue::Number(1234.5), None)
        .expect("set");
    let reopened = reopened(&spreadsheet);
    assert_eq!(
        reopened.sheets().next().expect("a sheet").cell(2, 1).text,
        "1,234.50"
    );
}

#[test]
fn new_formats_are_written_shared_and_shown() {
    let mut spreadsheet = Spreadsheet::new();
    let formats = [
        (
            NumberFormat::number(2, true),
            CellValue::Number(9876.543),
            "9,876.54",
        ),
        (
            NumberFormat::percentage(1),
            CellValue::Percentage(0.256),
            "25.6%",
        ),
        (NumberFormat::currency("$"), CellValue::Number(5.0), "$5.00"),
        (
            NumberFormat::scientific(3),
            CellValue::Number(0.0123),
            "1.230E-02",
        ),
        (
            NumberFormat::iso_date(),
            CellValue::Date("2025-07-04".into()),
            "2025-07-04",
        ),
        (
            NumberFormat::time(),
            CellValue::Time("PT9H8M7S".into()),
            "09:08:07",
        ),
    ];
    for (row, (format, value, shown)) in (0..).zip(&formats) {
        spreadsheet
            .set_number_format(0, one(row, 0), format)
            .expect("the format is set");
        spreadsheet
            .set_cell(0, row, 0, value, None)
            .expect("the value is set");
        assert_eq!(spreadsheet.shown(0, row, 0, value).as_deref(), Some(*shown));
    }
    let first = spreadsheet
        .add_number_format(&NumberFormat::number(2, true))
        .expect("added");
    let again = spreadsheet
        .add_number_format(&NumberFormat::number(2, true))
        .expect("added");
    assert_eq!(first, again, "shared");
    let reopened = reopened(&spreadsheet);
    let sheet = reopened.sheets().next().expect("a sheet");
    for (row, (format, value, shown)) in (0..).zip(&formats) {
        assert_eq!(sheet.cell(row, 0).text, *shown);
        assert_eq!(reopened.number_format(0, row, 0), Some(format), "row {row}");
        assert_eq!(reopened.shown(0, row, 0, value).as_deref(), Some(*shown));
    }
}

#[test]
fn conditions_choose_a_section() {
    let mut spreadsheet = Spreadsheet::new();
    let positive = spreadsheet
        .add_number_format(&NumberFormat::number(0, false))
        .expect("added");
    let mut negative = NumberFormat::number(0, false);
    negative
        .parts
        .insert(0, larder_odf::FormatPart::Text("(".into()));
    negative
        .parts
        .push(larder_odf::FormatPart::Text(")".into()));
    negative.color = Some("#ff0000".into());
    negative.maps.push(FormatMap {
        condition: Condition {
            compare: Compare::GreaterOrEqual,
            with: 0.0,
        },
        style: positive,
    });
    spreadsheet
        .set_number_format(0, one(0, 0), &negative)
        .expect("set");
    let shown = |n: f64| spreadsheet.shown(0, 0, 0, &CellValue::Number(n));
    assert_eq!(shown(-3.0).as_deref(), Some("(3)"));
    assert_eq!(shown(3.0).as_deref(), Some("3"));
    // A condition naming no format is refused, and nothing is added.
    let mut dangling = NumberFormat::number(1, false);
    dangling.maps.push(FormatMap {
        condition: Condition {
            compare: Compare::Less,
            with: 0.0,
        },
        style: "Nowhere".into(),
    });
    let before = spreadsheet.to_bytes().expect("it writes");
    assert_eq!(
        spreadsheet.set_number_format(0, one(1, 0), &dangling),
        Err(SheetError::BadFormat)
    );
    assert_eq!(spreadsheet.to_bytes().expect("it writes"), before);
}

#[test]
fn bad_formats_and_places_are_refused_unchanged() {
    let mut spreadsheet = Spreadsheet::new();
    let before = spreadsheet.to_bytes().expect("it writes");
    let mut digits = NumberFormat::number(31, false);
    digits.parts.truncate(1);
    let mut text = NumberFormat::number(2, false);
    text.parts
        .push(larder_odf::FormatPart::Text("\u{1}".into()));
    let mut colour = NumberFormat::number(2, false);
    colour.color = Some("red".into());
    let mut language = NumberFormat::number(2, false);
    language.language = Some("de\"x".into());
    for format in [&digits, &text, &colour, &language] {
        assert_eq!(
            spreadsheet.set_number_format(0, one(0, 0), format),
            Err(SheetError::BadFormat),
            "{format:?}"
        );
    }
    assert_eq!(
        spreadsheet.set_number_format(
            0,
            CellRange {
                row: 0,
                column: 0,
                span: Span {
                    rows: 0,
                    columns: 1
                }
            },
            &NumberFormat::number(2, false)
        ),
        Err(SheetError::BadRange)
    );
    assert_eq!(
        spreadsheet.set_number_format(3, one(0, 0), &NumberFormat::number(2, false)),
        Err(SheetError::NoSuchSheet)
    );
    assert_eq!(
        spreadsheet.to_bytes().expect("it writes"),
        before,
        "nothing changed"
    );
}

#[test]
fn hostile_formats_stay_bounded() {
    // Formats that map to each other, and absurd digit counts.
    let body = "<office:automatic-styles>\
        <number:number-style style:name=\"A\"><number:number number:decimal-places=\"255\" \
        number:min-integer-digits=\"255\"/><style:map style:condition=\"value()&gt;=0\" style:apply-style-name=\"B\"/></number:number-style>\
        <number:number-style style:name=\"B\"><number:fraction number:min-denominator-digits=\"200\"/>\
        <style:map style:condition=\"value()&gt;=0\" style:apply-style-name=\"A\"/></number:number-style>\
        <style:style style:name=\"c\" style:family=\"table-cell\" style:data-style-name=\"A\"/>\
        </office:automatic-styles>";
    let mut package = larder_odf::Package::new("application/vnd.oasis.opendocument.spreadsheet");
    package.set(
        "content.xml",
        format!(
            "<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
             xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" \
             xmlns:number=\"urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0\" \
             xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\">{body}\
             <office:body><office:spreadsheet><table:table table:name=\"T\"><table:table-row>\
             <table:table-cell table:style-name=\"c\"/></table:table-row></table:table>\
             </office:spreadsheet></office:body></office:document-content>"
        )
        .into_bytes(),
    );
    let spreadsheet = Spreadsheet::open(&package.write().expect("it writes"), &Limits::default())
        .expect("it opens");
    for value in [1e300, -1e300, 0.5, f64::MIN_POSITIVE] {
        let shown = spreadsheet
            .shown(0, 0, 0, &CellValue::Number(value))
            .expect("shown");
        assert!(shown.len() <= 1024, "{} bytes for {value}", shown.len());
    }
}

/// A spreadsheet of one cell styled `c`, `automatic` its styles and
/// `settings` the calculation settings.
fn one_cell(automatic: &str, settings: &str) -> Spreadsheet {
    let mut package = larder_odf::Package::new("application/vnd.oasis.opendocument.spreadsheet");
    package.set(
        "content.xml",
        format!(
            "<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
             xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" \
             xmlns:number=\"urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0\" \
             xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\">\
             <office:automatic-styles>{automatic}</office:automatic-styles>\
             <office:body><office:spreadsheet>{settings}<table:table table:name=\"T\"><table:table-row>\
             <table:table-cell table:style-name=\"c\"/></table:table-row></table:table>\
             </office:spreadsheet></office:body></office:document-content>"
        )
        .into_bytes(),
    );
    Spreadsheet::open(&package.write().expect("it writes"), &Limits::default()).expect("it opens")
}

#[test]
fn conditions_that_stop_holding_end() {
    // A goes to B for 0 and up; B back to A only past 100, or nowhere.
    let spreadsheet = one_cell(
        "<number:number-style style:name=\"A\"><number:number number:decimal-places=\"1\" number:min-integer-digits=\"1\"/>\
         <style:map style:condition=\"value()&gt;=0\" style:apply-style-name=\"B\"/></number:number-style>\
         <number:number-style style:name=\"B\"><number:number number:decimal-places=\"2\" number:min-integer-digits=\"1\"/>\
         <style:map style:condition=\"value()&gt;100\" style:apply-style-name=\"A\"/>\
         <style:map style:condition=\"value()&gt;50\" style:apply-style-name=\"Nowhere\"/></number:number-style>\
         <style:style style:name=\"c\" style:family=\"table-cell\" style:data-style-name=\"A\"/>",
        "",
    );
    for value in [5.0, 75.0, 500.0, -5.0] {
        assert!(
            spreadsheet
                .shown(0, 0, 0, &CellValue::Number(value))
                .is_some(),
            "{value} shown"
        );
    }
    assert_eq!(
        spreadsheet
            .shown(0, 0, 0, &CellValue::Number(5.0))
            .as_deref(),
        Some("5.00")
    );
}

#[test]
fn text_keeps_its_value_under_a_text_format() {
    let mut spreadsheet = one_cell(
        "<number:text-style style:name=\"Note\"><number:text>Note: </number:text><number:text-content/></number:text-style>\
         <style:style style:name=\"c\" style:family=\"table-cell\" style:data-style-name=\"Note\"/>",
        "",
    );
    assert_eq!(
        spreadsheet
            .shown(0, 0, 0, &CellValue::Text("abc".into()))
            .as_deref(),
        Some("Note: abc")
    );
    let long = "x".repeat(2000);
    spreadsheet
        .set_cell(0, 0, 0, &CellValue::Text(long.clone()), None)
        .expect("set");
    let reopened = reopened(&spreadsheet);
    assert_eq!(
        reopened.sheets().next().expect("a sheet").cell(0, 0).value,
        CellValue::Text(long)
    );
}

#[test]
fn formats_with_text_are_shared() {
    let mut spreadsheet = Spreadsheet::new();
    for format in [
        NumberFormat::percentage(1),
        NumberFormat::iso_date(),
        NumberFormat::currency("€"),
    ] {
        let first = spreadsheet.add_number_format(&format).expect("added");
        let again = spreadsheet.add_number_format(&format).expect("added");
        assert_eq!(first, again, "{format:?}");
    }
}

#[test]
fn serial_dates_count_from_the_files_null_date() {
    let styles = "<number:date-style style:name=\"D\"><number:year number:style=\"long\"/><number:text>-</number:text>\
        <number:month number:style=\"long\"/><number:text>-</number:text><number:day number:style=\"long\"/></number:date-style>\
        <style:style style:name=\"c\" style:family=\"table-cell\" style:data-style-name=\"D\"/>";
    let shown = |spreadsheet: &Spreadsheet| spreadsheet.shown(0, 0, 0, &CellValue::Number(1.0));
    assert_eq!(shown(&one_cell(styles, "")).as_deref(), Some("1899-12-31"));
    let mac = one_cell(
        styles,
        "<table:calculation-settings><table:null-date table:date-value=\"1904-01-01\"/></table:calculation-settings>",
    );
    assert_eq!(shown(&mac).as_deref(), Some("1904-01-02"));
}

#[test]
fn a_time_rounded_to_midnight_is_the_next_day() {
    let spreadsheet = one_cell(
        "<number:date-style style:name=\"D\"><number:day number:style=\"long\"/><number:text> </number:text>\
         <number:hours number:style=\"long\"/><number:text>:</number:text><number:minutes number:style=\"long\"/>\
         <number:text>:</number:text><number:seconds number:style=\"long\"/></number:date-style>\
         <style:style style:name=\"c\" style:family=\"table-cell\" style:data-style-name=\"D\"/>",
        "",
    );
    assert_eq!(
        spreadsheet
            .shown(0, 0, 0, &CellValue::Date("2024-02-29T23:59:59.7".into()))
            .as_deref(),
        Some("01 00:00:00")
    );
}
