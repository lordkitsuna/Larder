//! Documents saved as Word files (D-085).

use std::io::Read;

use larder_odf::Editor;
use larder_odf::Limits;
use larder_odf::PasteNode;
use larder_odf::Position;
use larder_odf::Selection;
use larder_odf::pasted_paragraphs;

fn element(name: &str, attributes: &[(&str, &str)], children: Vec<PasteNode>) -> PasteNode {
    PasteNode::Element {
        name: name.to_owned(),
        attributes: attributes
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
        children,
    }
}

fn text(text: &str) -> PasteNode {
    PasteNode::Text(text.to_owned())
}

fn item(words: &str, inner: Vec<PasteNode>) -> PasteNode {
    let mut children = vec![text(words)];
    children.extend(inner);
    element("li", &[], children)
}

/// A blank document holding what `body` pastes as.
fn document(body: Vec<PasteNode>) -> Editor {
    let mut editor = Editor::blank();
    let pasted = pasted_paragraphs(&element("body", &[], body));
    editor.insert_pasted(Selection::caret(Position::new(0, 0)), &pasted);
    editor
}

/// The Word file's parts, each checked to be well-formed XML (pictures
/// aside), by name.
fn parts(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("a zip");
    let mut parts = Vec::new();
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).expect("an entry");
        let mut data = Vec::new();
        file.read_to_end(&mut data).expect("it reads");
        let name = file.name().expect("a UTF-8 name").into_owned();
        if name.ends_with(".xml") || name.ends_with(".rels") {
            let mut reader = quick_xml::Reader::from_reader(data.as_slice());
            let mut buffer = Vec::new();
            loop {
                match reader.read_event_into(&mut buffer) {
                    Ok(quick_xml::events::Event::Eof) => break,
                    Ok(_) => buffer.clear(),
                    Err(error) => panic!("{name} is not well-formed: {error}"),
                }
            }
        }
        parts.push((name, data));
    }
    parts
}

fn part(parts: &[(String, Vec<u8>)], name: &str) -> String {
    let (_, data) = parts
        .iter()
        .find(|(found, _)| found == name)
        .unwrap_or_else(|| panic!("no {name}"));
    String::from_utf8(data.clone()).expect("UTF-8")
}

#[test]
fn word_files_carry_kinds_formatting_links_and_lists() {
    let editor = document(vec![
        element("h1", &[], vec![text("Plan & <aims>")]),
        element(
            "p",
            &[("style", "text-align: center; white-space: pre-wrap")],
            vec![
                element("b", &[], vec![text("Bold")]),
                text("\tand "),
                element(
                    "a",
                    &[("href", "https://example.com/?a=1&b=2")],
                    vec![text("a link")],
                ),
            ],
        ),
        element(
            "ol",
            &[],
            vec![
                item("one", vec![element("ul", &[], vec![item("inner", vec![])])]),
                item("two", vec![]),
            ],
        ),
        element("ul", &[], vec![item("another list", vec![])]),
    ]);
    let parts = parts(&editor.to_docx().expect("it fits"));
    let names: Vec<&str> = parts.iter().map(|(name, _)| name.as_str()).collect();
    for name in [
        "[Content_Types].xml",
        "_rels/.rels",
        "word/document.xml",
        "word/styles.xml",
        "word/numbering.xml",
        "word/_rels/document.xml.rels",
    ] {
        assert!(names.contains(&name), "{name} in {names:?}");
    }
    let document = part(&parts, "word/document.xml");
    for expected in [
        r#"<w:pStyle w:val="Heading1"/>"#,
        "Plan &amp; &lt;aims&gt;",
        r#"<w:jc w:val="center"/>"#,
        "<w:b/><w:bCs/>",
        "<w:tab/>",
        r#"<w:hyperlink r:id="rId3"><w:r><w:rPr><w:rStyle w:val="Hyperlink"/>"#,
        r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#,
        // The inner list has a style of its own, so a numbering of its own.
        r#"<w:numPr><w:ilvl w:val="1"/><w:numId w:val="2"/></w:numPr>"#,
        // Another list counts from 1 again.
        r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="3"/></w:numPr>"#,
        "<w:pgSz w:w=\"11906\" w:h=\"16838\"/>",
    ] {
        assert!(document.contains(expected), "{expected} in {document}");
    }
    assert!(!document.contains("=\"\""), "no empty values: {document}");
    let relationships = part(&parts, "word/_rels/document.xml.rels");
    assert!(
        relationships
            .contains(r#"Target="https://example.com/?a=1&amp;b=2" TargetMode="External""#),
        "{relationships}"
    );
    let numbering = part(&parts, "word/numbering.xml");
    assert!(
        numbering.contains(r#"<w:abstractNum w:abstractNumId="0">"#)
            && numbering
                .contains(r#"<w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/>"#),
        "{numbering}"
    );
}

#[test]
fn word_files_carry_tables_and_pictures() {
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/libreoffice-picture.odt"
    ))
    .expect("the fixture reads");
    let mut editor = Editor::open(&bytes, &Limits::default()).expect("it opens");
    let end = editor.paragraph_text(2).encode_utf16().count();
    let caret = editor.insert_table(Selection::caret(Position::new(2, end)), 2, 3);
    let _ = editor.insert_text(Selection::caret(caret), "cell", None);
    let parts = parts(&editor.to_docx().expect("it fits"));
    let picture = parts
        .iter()
        .find(|(name, _)| name == "word/media/image1.png")
        .expect("the picture is in the package");
    assert!(picture.1.starts_with(b"\x89PNG"), "a PNG");
    let document = part(&parts, "word/document.xml");
    for expected in [
        "<wp:extent cx=\"1523848\" cy=\"762152\"/>",
        "descr=\"A blue box\"",
        "<a:blip r:embed=\"rId3\"/>",
        "<w:tbl>",
        "<w:gridCol",
        ">cell</w:t>",
    ] {
        assert!(document.contains(expected), "{expected} in {document}");
    }
    assert_eq!(document.matches("<w:tc>").count(), 6, "{document}");
    let types = part(&parts, "[Content_Types].xml");
    assert!(
        types.contains(r#"<Default Extension="png" ContentType="image/png"/>"#),
        "{types}"
    );
}

/// A document whose `office:text` holds `body`, with `pictures` (path
/// and bytes) in its package.
fn with_body(body: &str, pictures: &[(&str, &[u8])]) -> Editor {
    let content = format!(
        concat!(
            r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" "#,
            r#"xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" "#,
            r#"xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" "#,
            r#"xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" "#,
            r#"xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" "#,
            r#"xmlns:xlink="http://www.w3.org/1999/xlink" office:version="1.3">"#,
            "<office:body><office:text>{}</office:text></office:body></office:document-content>"
        ),
        body
    );
    let mut package = larder_odf::Package::new("application/vnd.oasis.opendocument.text");
    package.set("content.xml", content.into_bytes());
    for (path, data) in pictures {
        package.set(path, data.to_vec());
    }
    let bytes = package.write().expect("the package writes");
    Editor::open(&bytes, &Limits::default()).expect("the document opens")
}

#[test]
fn word_tables_carry_spans_merges_and_header_rows() {
    let editor = with_body(
        concat!(
            "<table:table><table:table-header-rows><table:table-row>",
            r#"<table:table-cell table:number-columns-spanned="2"><text:p>wide</text:p></table:table-cell>"#,
            "<table:covered-table-cell><text:p>hidden</text:p></table:covered-table-cell>",
            "</table:table-row></table:table-header-rows>",
            r#"<table:table-row><table:table-cell table:number-rows-spanned="2"><text:p>tall</text:p></table:table-cell>"#,
            "<table:table-cell><text:p>b</text:p></table:table-cell></table:table-row>",
            "<table:table-row><table:covered-table-cell/>",
            "<table:table-cell><text:p>c</text:p></table:table-cell></table:table-row>",
            "</table:table>",
            r#"<text:h text:outline-level="2">After</text:h>"#,
        ),
        &[],
    );
    let parts = parts(&editor.to_docx().expect("it fits"));
    let document = part(&parts, "word/document.xml");
    for expected in [
        "<w:trPr><w:tblHeader/></w:trPr>",
        r#"<w:gridSpan w:val="2"/>"#,
        r#"<w:vMerge w:val="restart"/></w:tcPr>"#,
        "<w:vMerge/></w:tcPr><w:p/></w:tc>",
        // The hidden cell's paragraph still counts: the heading after
        // the table is known as one.
        r#"<w:pStyle w:val="Heading2"/>"#,
    ] {
        assert!(document.contains(expected), "{expected} in {document}");
    }
    assert!(
        !document.contains("hidden"),
        "covered text isn't shown: {document}"
    );
    assert_eq!(document.matches("<w:gridCol ").count(), 2, "{document}");
}

#[test]
fn word_pictures_are_stored_once_and_titles_escaped() {
    let png = larder_odf::Package::read_entry(
        &std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/libreoffice-picture.odt"
        ))
        .expect("the fixture reads"),
        &Limits::default(),
        "Pictures/100000000000002800000014E8C38C47.png",
    )
    .expect("it reads")
    .expect("it has the picture");
    let frame = concat!(
        r#"<draw:frame text:anchor-type="as-char" svg:width="1in" svg:height="0.5in">"#,
        r#"<draw:image xlink:href="Pictures/a.png"/><svg:title>A "box" &lt;&amp;&gt;</svg:title></draw:frame>"#,
    );
    let editor = with_body(
        &format!("<text:p>{frame} and {frame}</text:p>"),
        &[("Pictures/a.png", &png)],
    );
    let parts = parts(&editor.to_docx().expect("it fits"));
    let media: Vec<&str> = parts
        .iter()
        .map(|(name, _)| name.as_str())
        .filter(|name| name.starts_with("word/media/"))
        .collect();
    assert_eq!(media, ["word/media/image1.png"], "stored once");
    let document = part(&parts, "word/document.xml");
    assert_eq!(document.matches("<w:drawing>").count(), 2, "{document}");
    assert!(
        document.contains(r#"<wp:docPr id="2""#),
        "ids differ: {document}"
    );
    assert!(
        document.contains(r#"descr="A &quot;box&quot; &lt;&amp;&gt;""#),
        "{document}"
    );
    assert!(
        document.contains(r#"<wp:extent cx="914400" cy="457200"/>"#),
        "{document}"
    );
}

#[test]
fn word_sublists_each_count_from_one() {
    let editor = document(vec![element(
        "ol",
        &[],
        vec![
            item(
                "a",
                vec![element(
                    "ol",
                    &[],
                    vec![item("x", vec![]), item("y", vec![])],
                )],
            ),
            item("b", vec![element("ol", &[], vec![item("z", vec![])])]),
        ],
    )]);
    let parts = parts(&editor.to_docx().expect("it fits"));
    let document = part(&parts, "word/document.xml");
    let mut inner: Vec<&str> = document
        .split(r#"<w:ilvl w:val="1"/><w:numId w:val=""#)
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .collect();
    inner.dedup();
    assert_eq!(
        inner.len(),
        2,
        "x and y share one numbering, z another: {document}"
    );
    let numbering = part(&parts, "word/numbering.xml");
    assert!(
        numbering.contains(r#"<w:lvlOverride w:ilvl="1"><w:startOverride w:val="1"/>"#),
        "{numbering}"
    );
}
