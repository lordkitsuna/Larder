//! The words of office files for content search (D-092).

use larder_odf::Limits;
use larder_odf::OdfError;
use larder_odf::OfficeFormat;
use larder_odf::Package;
use larder_odf::office_text;

fn fixture(file: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/{file}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("the fixture is there")
}

fn words(file: &str, format: OfficeFormat) -> String {
    office_text(&fixture(file), format, 1 << 20, &Limits::default()).expect("the file reads")
}

/// The text of the LibreOffice text document, in both formats.
const DOCUMENT: &str = "Quarterly plan\n\
    This has bold, italic, underlined and struck text, red text, and a link.\n\
    Goals\nFirst point\nSecond point\nNested point\nStep one\nStep two\n\
    Centred paragraph with café and 日本語.\nItem\nCost\nPaper\n12\nInk\n30\nLast line.\n";

#[test]
fn documents_give_their_paragraphs() {
    assert_eq!(
        words("libreoffice-text.odt", OfficeFormat::OpenDocument),
        DOCUMENT
    );
    assert_eq!(words("libreoffice-text.docx", OfficeFormat::Word), DOCUMENT);
}

#[test]
fn spreadsheets_give_their_cells() {
    let ods = words("libreoffice-budget.ods", OfficeFormat::OpenDocument);
    for expected in ["Paper", "1,234.50", "Total", "café 日本語", "line two"] {
        assert!(ods.contains(expected), "{expected:?} in {ods:?}");
    }
    // Shared strings in their cells, cells apart, a line per row, and
    // each sheet's name.
    assert_eq!(
        words("libreoffice-budget.xlsx", OfficeFormat::Excel),
        "Budget\nItem\tCost\tDate\tShare\nPaper\t12.5\t45352\t0.25\n\
         Ink\t1234.5\t45353\t0.75\nTotal\t1247\nNotes\ncafé 日本語\nline one\nline two\n"
    );
}

#[test]
fn presentations_give_their_slides_in_order() {
    let expected = "Quarterly review\nPlans for the year\nGoals\nShip the editor\n\
        With tables\nCafé and 日本語\nItem\nCost\nPaper\n12\n";
    assert_eq!(
        words("libreoffice-deck.odp", OfficeFormat::OpenDocument),
        expected
    );
    assert_eq!(
        words("libreoffice-deck.pptx", OfficeFormat::PowerPoint),
        expected
    );
}

#[test]
fn text_stops_at_its_limit() {
    let text = office_text(
        &fixture("libreoffice-text.docx"),
        OfficeFormat::Word,
        20,
        &Limits::default(),
    )
    .expect("the file reads");
    assert_eq!(text, "Quarterly plan\nThis ");
    // Never inside a character.
    let text = office_text(
        &fixture("libreoffice-text.odt"),
        OfficeFormat::OpenDocument,
        DOCUMENT.find("日").expect("there") + 1,
        &Limits::default(),
    )
    .expect("the file reads");
    assert!(text.ends_with("café and "), "{text:?}");
}

/// A Word file of `document` (its `word/document.xml`), with no
/// relationships: the main part is found where Word puts it.
fn word_file(document: &str) -> Vec<u8> {
    let mut package = Package::new("application/zip");
    package.set("word/document.xml", document.as_bytes().to_vec());
    package.write().expect("the package writes")
}

/// An OpenDocument text whose `content.xml` is `body` inside its
/// `office:text`.
fn odt_of(body: &str) -> Vec<u8> {
    let content = format!(
        r#"<office:document-content
        xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
        xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
        xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
        xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0"
        xmlns:dc="http://purl.org/dc/elements/1.1/"><office:body><office:text>{body}"#
    );
    let mut package = Package::new("application/vnd.oasis.opendocument.text");
    package.set("content.xml", content.into_bytes());
    package.write().expect("the package writes")
}

#[test]
fn large_parts_are_read_as_far_as_the_limits() {
    // A small file whose part unpacks far past the limit: its start is
    // read, never more.
    let bytes = odt_of(&format!("<text:p>start</text:p>{}", " ".repeat(4 << 20)));
    assert!(bytes.len() < 1 << 16, "{} bytes", bytes.len());
    let tight = Limits {
        max_entry_size: 1 << 20,
        ..Limits::default()
    };
    assert_eq!(
        office_text(&bytes, OfficeFormat::OpenDocument, 1 << 20, &tight),
        Ok("start\n".to_owned())
    );
    // The total: the parts read before it keep their words.
    let header = r#"<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>header words</w:t></w:r></w:p></w:hdr>"#;
    let mut document = String::from(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>body words</w:t></w:r></w:p>"#,
    );
    document.push_str(&" ".repeat(4096));
    document.push_str("</w:body></w:document>");
    let bytes = zip_of(&[
        ("word/document.xml", &document),
        (
            "word/_rels/document.xml.rels",
            &rels(&[("rId1", "header", "header1.xml")]),
        ),
        ("word/header1.xml", header),
    ]);
    let all = office_text(&bytes, OfficeFormat::Word, 1 << 20, &Limits::default());
    assert_eq!(all, Ok("body words\nheader words\n".to_owned()));
    let total = Limits {
        max_total_size: 4096,
        ..Limits::default()
    };
    assert_eq!(
        office_text(&bytes, OfficeFormat::Word, 1 << 20, &total),
        Ok("body words\n".to_owned())
    );
    // Nothing read at all: refused.
    let none = Limits {
        max_total_size: 0,
        ..Limits::default()
    };
    assert_eq!(
        office_text(&bytes, OfficeFormat::Word, 1 << 20, &none),
        Err(OdfError::MissingPart("main part"))
    );
}

#[test]
fn zips_of_another_kind_are_refused() {
    let bytes = zip_of(&[("readme.txt", "words")]);
    for format in [
        OfficeFormat::Word,
        OfficeFormat::Excel,
        OfficeFormat::PowerPoint,
    ] {
        assert_eq!(
            office_text(&bytes, format, 1 << 20, &Limits::default()),
            Err(OdfError::MissingPart("main part")),
            "{format:?}"
        );
    }
    assert_eq!(
        office_text(
            &bytes,
            OfficeFormat::OpenDocument,
            1 << 20,
            &Limits::default()
        ),
        Err(OdfError::NotOpenDocument)
    );
}

/// A zip of `parts`, as an Office file is.
fn zip_of(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut package = Package::new("application/zip");
    for (path, xml) in parts {
        package.set(path, xml.as_bytes().to_vec());
    }
    package.write().expect("the package writes")
}

/// A relationships part: (id, type after `relationships/`, target).
fn rels(relationships: &[(&str, &str, &str)]) -> String {
    let mut xml = String::from(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for (id, kind, target) in relationships {
        xml.push_str(&format!(
            r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/>"#
        ));
    }
    xml.push_str("</Relationships>");
    xml
}

#[test]
fn a_slide_named_many_times_is_read_once() {
    let ids: String = (0..4_096)
        .map(|index| format!(r#"<p:sldId id="{}" r:id="rId1"/>"#, 256 + index))
        .collect();
    let presentation = format!(
        r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
        xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:sldIdLst>{ids}</p:sldIdLst></p:presentation>"#
    );
    // A large slide with no words, and words only at its end.
    let slide = format!(
        r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
        xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">{}<a:p><a:r><a:t>only once</a:t></a:r>
        <a:fld type="slidenum"><a:t>7</a:t></a:fld></a:p></p:sld>"#,
        "<a:x/>".repeat(1 << 20)
    );
    let notes = r#"<p:notes xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
        xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:p><a:r><a:t>speaker notes</a:t></a:r></a:p>
        <a:p><a:fld type="datetime1"><a:t>1 May</a:t></a:fld><a:fld type="other"><a:t>kept</a:t></a:fld></a:p></p:notes>"#;
    let bytes = zip_of(&[
        (
            "_rels/.rels",
            &rels(&[("rId1", "officeDocument", "ppt/presentation.xml")]),
        ),
        ("ppt/presentation.xml", &presentation),
        (
            "ppt/_rels/presentation.xml.rels",
            &rels(&[("rId1", "slide", "slides/slide1.xml")]),
        ),
        ("ppt/slides/slide1.xml", &slide),
        (
            "ppt/slides/_rels/slide1.xml.rels",
            &rels(&[("rId1", "notesSlide", "../notesSlides/notes1.xml")]),
        ),
        ("ppt/notesSlides/notes1.xml", notes),
    ]);
    let started = std::time::Instant::now();
    let text = office_text(
        &bytes,
        OfficeFormat::PowerPoint,
        1 << 20,
        &Limits::default(),
    );
    assert_eq!(text, Ok("only once\nspeaker notes\nkept\n".to_owned()));
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
}

#[test]
fn words_of_one_paragraph_stay_apart_from_another() {
    let bytes = odt_of(
        r#"<text:p>Hello<office:annotation><dc:creator>Someone</dc:creator><dc:date>2024-01-02</dc:date>
        <text:p>a remark</text:p></office:annotation> world<text:note><text:note-citation>1</text:note-citation>
        <text:note-body><text:p>a footnote</text:p></text:note-body></text:note></text:p>
        <text:p><draw:frame><svg:title>alt text</svg:title><draw:text-box><text:p>boxed</text:p></draw:text-box></draw:frame>after</text:p>"#,
    );
    let text = office_text(
        &bytes,
        OfficeFormat::OpenDocument,
        1 << 20,
        &Limits::default(),
    )
    .expect("the file reads");
    let words: Vec<&str> = text.split_whitespace().collect();
    assert_eq!(
        words,
        [
            "Hello", "a", "remark", "world", "a", "footnote", "boxed", "after"
        ],
        "{text:?}"
    );

    // Word: a text box inside a run is its own paragraph.
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
        <w:p><w:r><w:t>Before</w:t></w:r><w:r><w:txbxContent><w:p><w:r><w:t>boxed</w:t></w:r></w:p></w:txbxContent></w:r><w:r><w:t>after</w:t></w:r></w:p>
        </w:body></w:document>"#;
    let text = office_text(
        &word_file(document),
        OfficeFormat::Word,
        1 << 20,
        &Limits::default(),
    )
    .expect("the file reads");
    let words: Vec<&str> = text.split_whitespace().collect();
    assert_eq!(words, ["Before", "boxed", "after"], "{text:?}");
}

#[test]
fn workbooks_give_inline_strings_and_strict_names() {
    // ISO 29500 Strict names, an inline string, a phonetic reading left
    // out, a hidden sheet read, and a sheet named twice read once.
    let workbook = r#"<workbook xmlns="http://purl.oclc.org/ooxml/spreadsheetml/main"
        xmlns:r="http://purl.oclc.org/ooxml/officeDocument/relationships"
        xmlns:id="urn:another"><sheets>
        <sheet name="First" sheetId="1" id:id="wrong" r:id="rId1"/>
        <sheet name="Hidden" sheetId="2" state="hidden" r:id="rId2"/>
        <sheet name="Again" sheetId="3" r:id="rId1"/></sheets></workbook>"#;
    let shared = r#"<sst xmlns="http://purl.oclc.org/ooxml/spreadsheetml/main">
        <si><t>漢字</t><rPh><t>かんじ</t></rPh></si><si/><si><r><t>rich </t></r><r><t>text</t></r></si></sst>"#;
    let first = r#"<worksheet xmlns="http://purl.oclc.org/ooxml/spreadsheetml/main"><sheetData>
        <row><c t="s"><v>0</v></c><c t="s"><v>2</v></c><c t="s"><v>99</v></c></row>
        <row><c t="inlineStr"><is><t>inline</t></is></c><c><f>1+1</f><v>2</v></c></row></sheetData></worksheet>"#;
    let hidden = r#"<worksheet xmlns="http://purl.oclc.org/ooxml/spreadsheetml/main"><sheetData>
        <row><c t="str"><v>secret</v></c></row></sheetData></worksheet>"#;
    let strict =
        |kind: &str| format!("http://purl.oclc.org/ooxml/officeDocument/relationships/{kind}");
    let workbook_rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
        <Relationship Id="rId1" Type="{}" Target="worksheets/sheet1.xml"/>
        <Relationship Id="rId2" Type="{}" Target="worksheets/sheet2.xml"/>
        <Relationship Id="rId3" Type="{}" Target="sharedStrings.xml"/></Relationships>"#,
        strict("worksheet"),
        strict("worksheet"),
        strict("sharedStrings")
    );
    let package_rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
        <Relationship Id="rId1" Type="{}" Target="xl/workbook.xml"/></Relationships>"#,
        strict("officeDocument")
    );
    let bytes = zip_of(&[
        ("_rels/.rels", &package_rels),
        ("xl/workbook.xml", workbook),
        ("xl/_rels/workbook.xml.rels", &workbook_rels),
        ("xl/sharedStrings.xml", shared),
        ("xl/worksheets/sheet1.xml", first),
        ("xl/worksheets/sheet2.xml", hidden),
    ]);
    assert_eq!(
        office_text(&bytes, OfficeFormat::Excel, 1 << 20, &Limits::default()),
        Ok("First\n漢字\trich text\ninline\t2\nHidden\nsecret\n".to_owned())
    );
}

#[test]
fn files_that_are_not_zips_are_refused() {
    for format in [
        OfficeFormat::OpenDocument,
        OfficeFormat::Word,
        OfficeFormat::Excel,
        OfficeFormat::PowerPoint,
    ] {
        let result = office_text(b"plain words", format, 1 << 20, &Limits::default());
        assert!(
            matches!(result, Err(OdfError::Zip(_))),
            "{format:?}: {result:?}"
        );
    }
}

#[test]
fn deleted_and_duplicate_text_is_left_out() {
    let content = r#"<office:document-content
        xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
        xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:text>
        <text:tracked-changes><text:changed-region><text:deletion>
        <text:p>removed words</text:p></text:deletion></text:changed-region></text:tracked-changes>
        <text:p>kept<text:s/>words<text:tab/>here<text:line-break/>&amp; more</text:p>
        </office:text></office:body></office:document-content>"#;
    let mut package = Package::new("application/vnd.oasis.opendocument.text");
    package.set("content.xml", content.as_bytes().to_vec());
    let bytes = package.write().expect("the package writes");
    assert_eq!(
        office_text(
            &bytes,
            OfficeFormat::OpenDocument,
            1 << 20,
            &Limits::default()
        ),
        Ok("kept words\there\n& more\n".to_owned())
    );

    // Word: tab stops aren't tabs, deleted text and field codes aren't
    // words, and a fallback copy isn't read twice.
    let document = r#"<w:document
        xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
        xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><w:body>
        <w:p><w:pPr><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr>
        <w:r><w:t>one</w:t><w:tab/><w:t>two</w:t></w:r>
        <w:del><w:r><w:delText>gone</w:delText></w:r></w:del>
        <w:r><w:instrText>PAGE</w:instrText></w:r></w:p>
        <w:p><mc:AlternateContent><mc:Choice><w:r><w:t>boxed</w:t></w:r></mc:Choice>
        <mc:Fallback><w:r><w:t>boxed</w:t></w:r></mc:Fallback></mc:AlternateContent></w:p>
        </w:body></w:document>"#;
    assert_eq!(
        office_text(
            &word_file(document),
            OfficeFormat::Word,
            1 << 20,
            &Limits::default()
        ),
        Ok("one\ttwo\nboxed\n".to_owned())
    );
}

#[test]
fn malformed_parts_give_the_words_before_the_fault() {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
        <w:body><w:p><w:r><w:t>before</w:t></w:r></w:p><w:p><w:r><w:t>after</w:x><w:t>never</w:t>"#;
    assert_eq!(
        office_text(
            &word_file(document),
            OfficeFormat::Word,
            1 << 20,
            &Limits::default()
        ),
        Ok("before\nafter".to_owned())
    );
}

/// How long the words of a large Word file take (D-092): run with
/// `--ignored --nocapture`, in release.
#[test]
#[ignore = "a benchmark"]
fn bench_office_text() {
    let paragraph =
        "<w:p><w:r><w:t>Some words of a long report, again and again.</w:t></w:r></w:p>";
    let mut document = String::from(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>"#,
    );
    while document.len() < 30 << 20 {
        document.push_str(paragraph);
    }
    document.push_str("</w:body></w:document>");
    let bytes = word_file(&document);
    for max_text in [1 << 20, usize::MAX] {
        let started = std::time::Instant::now();
        let text = office_text(&bytes, OfficeFormat::Word, max_text, &Limits::default())
            .expect("the file reads");
        println!(
            "{} MiB of XML, {} zipped, {} bytes of text: {:.0} ms",
            document.len() >> 20,
            bytes.len(),
            text.len(),
            started.elapsed().as_secs_f64() * 1000.0
        );
    }
}
