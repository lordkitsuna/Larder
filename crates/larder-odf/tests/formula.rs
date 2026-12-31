//! Formulas (D-098): OpenFormula read, worked out as LibreOffice works it
//! out, and recalculated in dependency order.

use larder_odf::CellRef;
use larder_odf::CellValue;
use larder_odf::Expr;
use larder_odf::Formula;
use larder_odf::FormulaError;
use larder_odf::FormulaParseError;
use larder_odf::Limits;
use larder_odf::MAX_COLUMNS;
use larder_odf::MAX_ROWS;
use larder_odf::Package;
use larder_odf::RangeRef;
use larder_odf::Recalculated;
use larder_odf::SheetError;
use larder_odf::Spreadsheet;
use larder_odf::column_letters;
use larder_odf::column_number;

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

/// Noon on 2024-03-01, as a serial date.
const NOW: f64 = 45_352.5;

/// The formula cells of the sheet `sheet`: place, formula and value.
fn formula_cells(spreadsheet: &Spreadsheet, sheet: usize) -> Vec<(u32, u32, String, CellValue)> {
    let sheet = spreadsheet.sheets().nth(sheet).expect("the sheet");
    let used = sheet.used();
    let mut cells = Vec::new();
    for row in 0..used.rows {
        for column in 0..used.columns {
            let cell = sheet.cell(row, column);
            if let Some(formula) = cell.formula {
                cells.push((row, column, formula, cell.value));
            }
        }
    }
    cells
}

/// Whether Larder's `ours` is LibreOffice's `theirs`: booleans are its
/// numbers 1 and 0, an empty text result is a cell without a value, an
/// error read back is its text, and numbers agree to 15 digits.
fn same(ours: &CellValue, theirs: &CellValue) -> bool {
    let number = |value: &CellValue| match value {
        CellValue::Number(n) => Some(*n),
        CellValue::Boolean(yes) => Some(if *yes { 1.0 } else { 0.0 }),
        _ => None,
    };
    match (ours, theirs) {
        (CellValue::Text(text), CellValue::Empty) => text.is_empty(),
        // Larder writes errors as their text (D-095).
        (CellValue::Text(text), CellValue::Error(error)) => text == error,
        _ => match (number(ours), number(theirs)) {
            (Some(a), Some(b)) => (a - b).abs() <= 1e-14 * a.abs().max(1.0),
            _ => ours == theirs,
        },
    }
}

#[test]
fn formulas_work_out_as_libreoffice_does() {
    let saved = fixture("libreoffice-formulas.ods");
    let theirs = formula_cells(&saved, 1);
    assert_eq!(theirs.len(), 134, "the fixture's formulas");
    // Every result wiped, then worked out again.
    let mut spreadsheet = saved;
    for (row, column, formula, _) in &theirs {
        spreadsheet
            .set_cell(1, *row, *column, &CellValue::Empty, Some(formula))
            .expect("wiped");
    }
    let done = spreadsheet.recalculate(NOW).expect("recalculated");
    assert_eq!(
        done,
        Recalculated {
            computed: 130,
            kept: 1,
            circular: 3,
        }
    );
    let spreadsheet = reopened(&spreadsheet);
    let ours = formula_cells(&spreadsheet, 1);
    let wrong: Vec<String> = theirs
        .iter()
        .zip(&ours)
        .filter(|((_, _, formula, _), _)| !formula.contains("BESSELJ"))
        .filter(|((_, _, _, theirs), (_, _, _, ours))| !same(ours, theirs))
        .map(|((row, _, formula, theirs), (_, _, _, ours))| {
            format!(
                "row {}: {formula}: LibreOffice {theirs:?}, Larder {ours:?}",
                row + 1
            )
        })
        .collect();
    assert!(
        wrong.is_empty(),
        "{} differ:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

#[test]
fn results_are_written_in_their_cells_formats() {
    let mut spreadsheet = fixture("libreoffice-formulas.ods");
    let calc = formula_cells(&spreadsheet, 1);
    let (row, column, formula, _) = calc
        .iter()
        .find(|(_, _, formula, _)| formula.contains("DATE(2024;2;30)"))
        .expect("the DATE formula")
        .clone();
    spreadsheet
        .set_cell(1, row, column, &CellValue::Number(0.0), Some(&formula))
        .expect("wiped");
    spreadsheet.recalculate(NOW).expect("recalculated");
    let cell = spreadsheet.sheets().nth(1).expect("Calc").cell(row, column);
    assert_eq!(cell.value, CellValue::Date("2024-03-01".into()));
    assert_eq!(cell.text, "2024-03-01");
}

#[test]
fn unknown_functions_keep_their_saved_results() {
    let mut spreadsheet = fixture("libreoffice-formulas.ods");
    let before = formula_cells(&spreadsheet, 1);
    let done = spreadsheet.recalculate(NOW).expect("recalculated");
    assert_eq!(done.kept, 1, "BESSELJ is kept: {done:?}");
    let after = formula_cells(&spreadsheet, 1);
    let bessel = |cells: &[(u32, u32, String, CellValue)]| {
        cells
            .iter()
            .find(|(_, _, formula, _)| formula.contains("BESSELJ"))
            .map(|(_, _, _, value)| value.clone())
    };
    assert_eq!(bessel(&after), bessel(&before));
    assert!(
        matches!(bessel(&after), Some(CellValue::Number(n)) if (n - 0.765_197_686_557_967).abs() < 1e-12),
        "{:?}",
        bessel(&after)
    );
    // Nothing LibreOffice worked out changes either.
    let changed: Vec<_> = before
        .iter()
        .zip(&after)
        .filter(|(a, b)| !same(&b.3, &a.3))
        .collect();
    assert!(changed.is_empty(), "{changed:?}");
}

/// A spreadsheet of one sheet, `T`, whose body begins with `settings`
/// and whose rows are `rows`.
fn sheet_of(settings: &str, rows: &str) -> Spreadsheet {
    let mut package = Package::new("application/vnd.oasis.opendocument.spreadsheet");
    package.set(
        "content.xml",
        format!(
            "<office:document-content xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
             xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" \
             xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\">\
             <office:body><office:spreadsheet>{settings}<table:table table:name=\"T\">{rows}</table:table>\
             </office:spreadsheet></office:body></office:document-content>"
        )
        .into_bytes(),
    );
    Spreadsheet::open(&package.write().expect("it writes"), &Limits::default()).expect("it opens")
}

fn text_cell(text: &str) -> String {
    format!(
        "<table:table-cell office:value-type=\"string\"><text:p>{text}</text:p></table:table-cell>"
    )
}

fn formula_cell(formula: &str) -> String {
    format!(
        "<table:table-cell table:formula=\"{}\" office:value-type=\"float\" office:value=\"-1\"><text:p>-1</text:p></table:table-cell>",
        formula
            .replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    )
}

fn value(spreadsheet: &Spreadsheet, row: u32, column: u32) -> CellValue {
    spreadsheet
        .sheets()
        .next()
        .expect("a sheet")
        .cell(row, column)
        .value
}

#[test]
fn files_without_settings_compare_as_opendocument_says() {
    // LibreOffice, given no settings: regular expressions, `=` telling
    // capitals apart, criteria never.
    let formulas = [
        "of:=COUNTIF([.A1:.A3];\"a*\")",
        "of:=IF(\"a\"=\"A\";1;0)",
        "of:=COUNTIF([.A1:.A3];\"APPLE\")",
        "of:=COUNTIF([.A1:.A3];\"pp\")",
        "of:=COUNTIF([.A1:.A3];\"a.*\")",
    ];
    let texts = ["apple", "a.x", "banana", "x", "y"];
    let rows: String = formulas
        .iter()
        .zip(texts)
        .map(|(formula, text)| {
            format!(
                "<table:table-row>{}{}</table:table-row>",
                text_cell(text),
                formula_cell(formula)
            )
        })
        .collect();
    let mut spreadsheet = sheet_of("", &rows);
    let done = spreadsheet.recalculate(NOW).expect("recalculated");
    assert_eq!(
        done.kept, 2,
        "the two regular expressions keep their results: {done:?}"
    );
    // LibreOffice: 0, 0, 1, 0 and 2; the patterns kept as saved.
    let got: Vec<CellValue> = (0..5).map(|row| value(&spreadsheet, row, 1)).collect();
    assert_eq!(
        got,
        [
            CellValue::Number(-1.0),
            CellValue::Number(0.0),
            CellValue::Number(1.0),
            CellValue::Number(0.0),
            CellValue::Number(-1.0),
        ]
    );
    // Asked for case-insensitive wildcards, as LibreOffice writes them.
    let mut spreadsheet = sheet_of(
        "<table:calculation-settings table:case-sensitive=\"false\" table:use-wildcards=\"true\"/>",
        &rows,
    );
    spreadsheet.recalculate(NOW).expect("recalculated");
    let got: Vec<CellValue> = (0..5).map(|row| value(&spreadsheet, row, 1)).collect();
    // LibreOffice: 2, 1, 1, 0 and 1.
    assert_eq!(
        got,
        [2.0, 1.0, 1.0, 0.0, 1.0].map(CellValue::Number).to_vec()
    );
}

#[test]
fn new_spreadsheets_use_wildcards_as_libreoffice_does() {
    let mut spreadsheet = Spreadsheet::new();
    spreadsheet
        .set_cell(0, 0, 0, &CellValue::Text("apple".into()), None)
        .expect("set");
    spreadsheet
        .set_cell(
            0,
            0,
            1,
            &CellValue::Empty,
            Some("of:=COUNTIF([.A1];\"A*\")+(\"a\"=\"A\")"),
        )
        .expect("set");
    let done = spreadsheet.recalculate(NOW).expect("recalculated");
    assert_eq!(done.computed, 1, "{done:?}");
    assert_eq!(value(&reopened(&spreadsheet), 0, 1), CellValue::Number(2.0));
}

#[test]
fn long_chains_are_worked_out_in_order() {
    // A1 = A2 + 1, A2 = A3 + 1, …: each refers to the one below, the
    // order the file has them in reversed.
    let rows: usize = 20_000;
    let mut xml = String::new();
    for row in 1..rows {
        xml.push_str(&format!(
            "<table:table-row>{}</table:table-row>",
            formula_cell(&format!("of:=[.A{}]+1", row + 1))
        ));
    }
    xml.push_str("<table:table-row><table:table-cell office:value-type=\"float\" office:value=\"0\"/></table:table-row>");
    let mut spreadsheet = sheet_of("", &xml);
    let done = spreadsheet.recalculate(NOW).expect("recalculated");
    assert_eq!(done.computed, rows - 1);
    let top = u32::try_from(rows - 1).expect("small");
    assert_eq!(value(&spreadsheet, 0, 0), CellValue::Number(f64::from(top)));
}

#[test]
fn whole_columns_and_rows_read_only_what_is_used() {
    let rows = format!(
        "<table:table-row>{}{}{}</table:table-row>\
         <table:table-row table:number-rows-repeated=\"1048570\"><table:table-cell table:number-columns-repeated=\"3\"/></table:table-row>\
         <table:table-row>{}</table:table-row>",
        "<table:table-cell office:value-type=\"float\" office:value=\"2\"/>",
        formula_cell("of:=SUM([.A:.A])+COUNTA([.2:.1048576])"),
        formula_cell("of:=COUNTIF([.A2:.XFD1048576];\"\")"),
        "<table:table-cell office:value-type=\"float\" office:value=\"40\"/>",
    );
    let mut spreadsheet = sheet_of("", &rows);
    let started = std::time::Instant::now();
    spreadsheet.recalculate(NOW).expect("recalculated");
    assert!(
        started.elapsed().as_secs() < 10,
        "took {:?}",
        started.elapsed()
    );
    // 2 and 40, and one cell holding something below the first row.
    assert_eq!(value(&spreadsheet, 0, 1), CellValue::Number(43.0));
    let all = f64::from(MAX_ROWS - 1) * f64::from(MAX_COLUMNS);
    assert_eq!(value(&spreadsheet, 0, 2), CellValue::Number(all - 1.0));
}

#[test]
fn cycles_give_err_522_to_formulas_on_them() {
    // LibreOffice: Err:522 on A1, B1 and D1; C1 takes the branch it
    // needs; E1 reads the error.
    let rows = format!(
        "<table:table-row>{}{}{}{}{}</table:table-row>",
        formula_cell("of:=[.B1]"),
        formula_cell("of:=[.A1]"),
        formula_cell("of:=IF(1;2;[.A1])"),
        formula_cell("of:=[.D1]+1"),
        formula_cell("of:=ISERROR([.A1])+[.C1]"),
    );
    let mut spreadsheet = sheet_of("", &rows);
    let done = spreadsheet.recalculate(NOW).expect("recalculated");
    assert_eq!(done.circular, 3, "{done:?}");
    assert_eq!(done.computed, 2, "{done:?}");
    let circular = CellValue::Text("Err:522".into());
    assert_eq!(value(&spreadsheet, 0, 0), circular);
    assert_eq!(value(&spreadsheet, 0, 1), circular);
    assert_eq!(value(&spreadsheet, 0, 2), CellValue::Number(2.0));
    assert_eq!(value(&spreadsheet, 0, 3), circular);
    assert_eq!(value(&spreadsheet, 0, 4), CellValue::Number(3.0));
}

#[test]
fn formulas_past_the_limit_change_nothing() {
    let rows = format!(
        "<table:table-row table:number-rows-repeated=\"300000\">{}</table:table-row>",
        formula_cell("of:=1+1")
    );
    let mut spreadsheet = sheet_of("", &rows);
    let before = spreadsheet.clone();
    assert_eq!(spreadsheet.recalculate(NOW), Err(SheetError::TooLarge));
    assert_eq!(spreadsheet, before);
}

#[test]
fn hostile_formulas_stay_bounded() {
    let deep = format!("of:={}1{}", "(".repeat(5000), ")".repeat(5000));
    assert_eq!(Formula::parse(&deep), Err(FormulaParseError::TooLarge));
    let long = format!("of:={}", "1+".repeat(40_000));
    assert_eq!(Formula::parse(&long), Err(FormulaParseError::TooLarge));
    let signs = format!("of:={}1", "-".repeat(5000));
    assert_eq!(Formula::parse(&signs), Err(FormulaParseError::TooLarge));
    // Text past a megabyte is #VALUE!; a pattern of many stars ends.
    let rows = format!(
        "<table:table-row>{}{}</table:table-row><table:table-row>{}{}</table:table-row>",
        text_cell(&"x".repeat(200_000)),
        formula_cell("of:=[.A1]&[.A1]&[.A1]&[.A1]&[.A1]&[.A1]"),
        text_cell(&"x".repeat(1000)),
        formula_cell(&format!(
            "of:=COUNTIF([.A2];\"{}b\")+LEN([.B1]&\"\")",
            "*x".repeat(400)
        )),
    );
    let mut spreadsheet = sheet_of(
        "<table:calculation-settings table:use-wildcards=\"true\"/>",
        &rows,
    );
    let started = std::time::Instant::now();
    spreadsheet.recalculate(NOW).expect("recalculated");
    assert!(
        started.elapsed().as_secs() < 5,
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(value(&spreadsheet, 0, 1), CellValue::Text("#VALUE!".into()));
    assert_eq!(value(&spreadsheet, 1, 1), CellValue::Text("#VALUE!".into()));
}

#[test]
fn references_read_as_written() {
    let parse = |text: &str| Formula::parse(text).map(|formula| formula.expr);
    let cell = |sheet: Option<&str>, row, column| {
        Expr::Cell(CellRef {
            sheet: sheet.map(str::to_owned),
            row,
            column,
        })
    };
    assert_eq!(parse("of:=[.B3]"), Ok(cell(None, 2, 1)));
    assert_eq!(
        parse("of:=[$'My ''best'' sheet'.$C$1]"),
        Ok(cell(Some("My 'best' sheet"), 0, 2))
    );
    assert_eq!(parse("of:=[Data.AA10]"), Ok(cell(Some("Data"), 9, 26)));
    assert_eq!(
        parse("of:=[.C3:.A1]"),
        Ok(Expr::Range(RangeRef {
            sheet: None,
            top: 0,
            left: 0,
            bottom: 2,
            right: 2,
        }))
    );
    assert_eq!(
        parse("of:=[.B:.B]"),
        Ok(Expr::Range(RangeRef {
            sheet: None,
            top: 0,
            left: 1,
            bottom: MAX_ROWS - 1,
            right: 1,
        }))
    );
    assert_eq!(
        parse("of:=[.2:.3]"),
        Ok(Expr::Range(RangeRef {
            sheet: None,
            top: 1,
            left: 0,
            bottom: 2,
            right: MAX_COLUMNS - 1,
        }))
    );
    assert_eq!(
        parse("of:=[.#REF!]"),
        Ok(Expr::Error(FormulaError::Reference))
    );
    // Not read: another program's formulas, another file, a union.
    assert!(matches!(
        parse("msoxl:=A1"),
        Err(FormulaParseError::Unsupported(_))
    ));
    assert!(matches!(
        parse("of:=['file:///x.ods'#$Sheet1.A1]"),
        Err(FormulaParseError::Unsupported(_))
    ));
    assert!(matches!(
        parse("of:=[.A1]~[.B1]"),
        Err(FormulaParseError::Unsupported(_))
    ));
    assert!(matches!(
        parse("of:=[.XFE1]"),
        Err(FormulaParseError::Syntax(_))
    ));
    assert!(matches!(parse("of:=1+"), Err(FormulaParseError::Syntax(_))));
    assert!(matches!(
        parse("of:=SUM(1;2"),
        Err(FormulaParseError::Syntax(_))
    ));
    assert!(matches!(
        parse("of:=\"open"),
        Err(FormulaParseError::Syntax(_))
    ));
    // An `=` alone is OpenFormula.
    assert_eq!(parse("=1"), Ok(Expr::Number(1.0)));
}

#[test]
fn column_letters_and_numbers_agree() {
    for (letters, number) in [
        ("A", 0),
        ("Z", 25),
        ("AA", 26),
        ("AZ", 51),
        ("ZZ", 701),
        ("XFD", 16_383),
    ] {
        assert_eq!(column_number(letters), Some(number), "{letters}");
        assert_eq!(column_letters(number), letters, "{number}");
    }
    assert_eq!(column_number("XFE"), None);
    assert_eq!(column_number("AAAAAAAAAAAA"), None);
    assert_eq!(column_number("A1"), None);
}

#[test]
fn now_and_today_take_the_time_given() {
    let rows = format!(
        "<table:table-row>{}{}</table:table-row>",
        formula_cell("of:=NOW()"),
        formula_cell("of:=TODAY()")
    );
    let mut spreadsheet = sheet_of("", &rows);
    spreadsheet.recalculate(NOW).expect("recalculated");
    assert_eq!(value(&spreadsheet, 0, 0), CellValue::Number(NOW));
    assert_eq!(value(&spreadsheet, 0, 1), CellValue::Number(45_352.0));
}

#[test]
fn results_are_written_through_groups_and_repeated_rows() {
    // Formulas in a row group, in a run of three repeated rows, and after
    // the group: each cell written once, the runs cut where needed.
    let rows = format!(
        "<table:table-row-group><table:table-row>{a}</table:table-row>\
         <table:table-row table:number-rows-repeated=\"3\">{b}</table:table-row></table:table-row-group>\
         <table:table-row>{c}{d}</table:table-row>",
        a = formula_cell("of:=[.A5]*10"),
        b = formula_cell("of:=1+1"),
        c = formula_cell("of:=SUM([.A2:.A4])"),
        d = formula_cell("of:=[.A1]+[.A5]"),
    );
    let mut spreadsheet = sheet_of("", &rows);
    let done = spreadsheet.recalculate(NOW).expect("recalculated");
    assert_eq!(done.computed, 6, "{done:?}");
    let spreadsheet = reopened(&spreadsheet);
    let got: Vec<CellValue> = [(0, 0), (1, 0), (2, 0), (3, 0), (4, 0), (4, 1)]
        .iter()
        .map(|(row, column)| value(&spreadsheet, *row, *column))
        .collect();
    assert_eq!(
        got,
        [60.0, 2.0, 2.0, 2.0, 6.0, 66.0]
            .map(CellValue::Number)
            .to_vec()
    );
    let sheet = spreadsheet.sheets().next().expect("a sheet");
    assert_eq!(sheet.cell(2, 0).formula.as_deref(), Some("of:=1+1"));
    assert_eq!(sheet.used().rows, 5);
}

/// The values of column B after recalculating a sheet whose rows hold
/// `formulas` in column B (column A empty), in a file without settings.
fn worked_out(formulas: &[&str]) -> Vec<CellValue> {
    let rows: String = formulas
        .iter()
        .map(|formula| {
            format!(
                "<table:table-row><table:table-cell/>{}</table:table-row>",
                formula_cell(formula)
            )
        })
        .collect();
    let mut spreadsheet = sheet_of("", &rows);
    spreadsheet.recalculate(NOW).expect("recalculated");
    let rows = u32::try_from(formulas.len()).expect("few");
    (0..rows).map(|row| value(&spreadsheet, row, 1)).collect()
}

#[test]
fn edge_cases_match_libreoffice() {
    // Each answer is LibreOffice 26.8's, given a file without settings.
    let cases: [(&str, CellValue); 21] = [
        ("of:=\"apple\"<\"Banana\"", CellValue::Boolean(true)),
        ("of:=\"a\"<\"A\"", CellValue::Boolean(true)),
        ("of:=\"A\"<\"a\"", CellValue::Boolean(false)),
        ("of:=\"B\"<\"a\"", CellValue::Boolean(false)),
        ("of:=ROUNDDOWN(0.9999999999;0)", CellValue::Number(0.0)),
        ("of:=ROUNDUP(1.0000000001;0)", CellValue::Number(2.0)),
        ("of:=ROUND(2.4999999999;0)", CellValue::Number(2.0)),
        ("of:=IF(1E308*10>0;1;0)", CellValue::Text("#NUM!".into())),
        (
            "of:=INDEX([.A1:.B2];1E308*10-1E308*10)",
            CellValue::Text("#NUM!".into()),
        ),
        ("of:=SUM(1E308;1E308)", CellValue::Text("#NUM!".into())),
        (
            "of:=MID(\"abc\";1E308*10-1E308*10;1)",
            CellValue::Text("#NUM!".into()),
        ),
        ("of:=1E-20&\"\"", CellValue::Text("1E-020".into())),
        ("of:=1E-15&\"\"", CellValue::Text("1E-015".into())),
        (
            "of:=1.5E-12&\"\"",
            CellValue::Text("0.0000000000015".into()),
        ),
        ("of:=-1.5E-7&\"\"", CellValue::Text("-0.00000015".into())),
        ("of:=1E15&\"\"", CellValue::Text("1000000000000000".into())),
        (
            "of:=9.99999E15&\"\"",
            CellValue::Text("9.99999E+015".into()),
        ),
        (
            "of:=2^60&\"\"",
            CellValue::Text("1.15292150460685E+018".into()),
        ),
        (
            "of:=1/7*1E-9&\"\"",
            CellValue::Text("0.000000000142857142857143".into()),
        ),
        (
            "of:=123456.7890123456&\"\"",
            CellValue::Text("123456.789012346".into()),
        ),
        ("of:=LEN(1E-20)", CellValue::Number(6.0)),
    ];
    let formulas: Vec<&str> = cases.iter().map(|(formula, _)| *formula).collect();
    let got = worked_out(&formulas);
    let wrong: Vec<String> = cases
        .iter()
        .zip(&got)
        .filter(|((_, want), got)| want != *got)
        .map(|((formula, want), got)| format!("{formula}: LibreOffice {want:?}, Larder {got:?}"))
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn sumif_waits_for_the_whole_sum_range() {
    // C1 sums B1:B3 through the corner B1; B2 and B3 are formulas after
    // it in the file, worked out first.
    let rows = format!(
        "<table:table-row>{one}{five}{sumif}</table:table-row>\
         <table:table-row>{one}{b2}</table:table-row>\
         <table:table-row>{one}{b3}</table:table-row>",
        one = "<table:table-cell office:value-type=\"float\" office:value=\"1\"/>",
        five = "<table:table-cell office:value-type=\"float\" office:value=\"5\"/>",
        sumif = formula_cell("of:=SUMIF([.A1:.A3];\">0\";[.B1])"),
        b2 = formula_cell("of:=1+1"),
        b3 = formula_cell("of:=2+2"),
    );
    let mut spreadsheet = sheet_of("", &rows);
    spreadsheet.recalculate(NOW).expect("recalculated");
    assert_eq!(value(&spreadsheet, 0, 2), CellValue::Number(11.0));
}

#[test]
fn repeated_cells_cannot_make_a_recalculation_huge() {
    // 64 KiB of text in four columns of a million rows: reading them all
    // would copy 256 GiB.
    let text = "x".repeat(64 << 10);
    let rows = format!(
        "<table:table-row>{}</table:table-row>\
         <table:table-row table:number-rows-repeated=\"1048575\">\
         <table:table-cell table:number-columns-repeated=\"4\" office:value-type=\"string\"><text:p>{text}</text:p></table:table-cell></table:table-row>",
        formula_cell("of:=COUNTA([.A2:.D1048576])"),
    );
    let mut spreadsheet = sheet_of("", &rows);
    let before = spreadsheet.clone();
    let started = std::time::Instant::now();
    assert_eq!(spreadsheet.recalculate(NOW), Err(SheetError::TooLarge));
    assert!(
        started.elapsed().as_secs() < 10,
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(spreadsheet, before);
    // A pattern of 30,000 characters against 100,000 is 3·10⁹ steps.
    let rows = format!(
        "<table:table-row>{}{}</table:table-row>",
        text_cell(&"a".repeat(100_000)),
        formula_cell(&format!("of:=COUNTIF([.A1];\"*{}b\")", "a".repeat(30_000))),
    );
    let mut spreadsheet = sheet_of(
        "<table:calculation-settings table:use-wildcards=\"true\"/>",
        &rows,
    );
    let started = std::time::Instant::now();
    assert_eq!(spreadsheet.recalculate(NOW), Err(SheetError::TooLarge));
    assert!(
        started.elapsed().as_secs() < 10,
        "took {:?}",
        started.elapsed()
    );
}

#[test]
fn long_operator_chains_are_bounded_and_deep_formulas_fit_a_small_stack() {
    for chain in [
        format!("of:=1{}", "%".repeat(30_000)),
        format!("of:=1{}", "+1".repeat(30_000)),
    ] {
        assert_eq!(
            Formula::parse(&chain),
            Err(FormulaParseError::TooLarge),
            "{}",
            &chain[..10]
        );
    }
    // As deep as allowed (each IF a call and an argument: 31 nest 63
    // deep, one more would keep its saved result), worked out on a 1 MiB
    // stack, about WebAssembly's.
    let nested = format!("of:={}1{}", "IF(1;".repeat(31), ";0)".repeat(31));
    let chain = format!("of:=1{}", "+1".repeat(240));
    let worker = std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || worked_out(&[nested.as_str(), chain.as_str()]))
        .expect("a thread");
    let got = worker.join().expect("it fits the stack");
    assert_eq!(got, [CellValue::Number(1.0), CellValue::Number(241.0)]);
}

#[test]
fn many_results_in_a_group_or_a_row_are_written_quickly() {
    // 60,000 formulas in one row group, and 16,000 across one row.
    let formula = formula_cell("of:=1+1");
    let group: String = (0..60_000)
        .map(|_| format!("<table:table-row>{formula}</table:table-row>"))
        .collect();
    let wide: String = (0..16_000).map(|_| formula.clone()).collect();
    let rows = format!(
        "<table:table-row-group>{group}</table:table-row-group><table:table-row>{wide}</table:table-row>"
    );
    let mut spreadsheet = sheet_of("", &rows);
    let started = std::time::Instant::now();
    let done = spreadsheet.recalculate(NOW).expect("recalculated");
    assert!(
        started.elapsed().as_secs() < 20,
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(done.computed, 76_000);
    assert_eq!(value(&spreadsheet, 59_999, 0), CellValue::Number(2.0));
    assert_eq!(value(&spreadsheet, 60_000, 15_999), CellValue::Number(2.0));
}

#[test]
fn odd_references_are_refused() {
    assert!(matches!(
        Formula::parse("of:=[.A+5]"),
        Err(FormulaParseError::Syntax(_))
    ));
    assert_eq!(column_letters(u32::MAX), "MWLQKWV");
}
