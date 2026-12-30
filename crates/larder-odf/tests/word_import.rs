//! Word files read as documents (D-088).

use std::io::Write;

use larder_odf::Editor;
use larder_odf::Limits;
use larder_odf::OdfError;

/// The WordprocessingML namespace declarations a body needs.
const NAMESPACES: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;

/// A Word file of `parts` (path and text).
fn zip(parts: &[(&str, &str)]) -> Vec<u8> {
    let parts: Vec<Part<'_>> = parts
        .iter()
        .map(|(path, text)| Part {
            path,
            bytes: text.as_bytes(),
        })
        .collect();
    zip_parts(&parts)
}

/// A part of a zip.
struct Part<'a> {
    path: &'a str,
    bytes: &'a [u8],
}

/// A zip of `parts`.
fn zip_parts(parts: &[Part<'_>]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for part in parts {
        writer
            .start_file(part.path, zip::write::SimpleFileOptions::default())
            .expect("an entry starts");
        writer.write_all(part.bytes).expect("it is written");
    }
    writer.finish().expect("the zip ends").into_inner()
}

/// What a made-up Word file holds besides its body.
#[derive(Default)]
struct Extra<'a> {
    /// The main part's relationships.
    relationships: &'a str,
    /// The content of `styles.xml`.
    styles: &'a str,
    /// The content of `numbering.xml`.
    numbering: &'a str,
    /// Other parts.
    parts: Vec<Part<'a>>,
}

/// A Word file whose body is `body`, with `relationships` for the main
/// part and `styles`.
fn word(body: &str, relationships: &str, styles: &str) -> Vec<u8> {
    word_with(
        body,
        Extra {
            relationships,
            styles,
            ..Extra::default()
        },
    )
}

/// A Word file whose body is `body`, with `extra`.
fn word_with(body: &str, extra: Extra<'_>) -> Vec<u8> {
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><w:document {NAMESPACES}><w:body>{body}</w:body></w:document>"#
    );
    let relationships = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{}</Relationships>"#,
        extra.relationships
    );
    let styles = format!(r#"<w:styles {NAMESPACES}>{}</w:styles>"#, extra.styles);
    let numbering = format!(
        r#"<w:numbering {NAMESPACES}>{}</w:numbering>"#,
        extra.numbering
    );
    let mut parts = vec![
        Part {
            path: "word/document.xml",
            bytes: document.as_bytes(),
        },
        Part {
            path: "word/_rels/document.xml.rels",
            bytes: relationships.as_bytes(),
        },
        Part {
            path: "word/styles.xml",
            bytes: styles.as_bytes(),
        },
        Part {
            path: "word/numbering.xml",
            bytes: numbering.as_bytes(),
        },
    ];
    parts.extend(extra.parts);
    zip_parts(&parts)
}

/// The picture in the LibreOffice fixture: a 40 × 20 PNG.
fn png() -> Vec<u8> {
    larder_odf::Package::read_zip_entry(
        include_bytes!("fixtures/libreoffice-picture.docx"),
        &Limits::default(),
        "word/media/image1.png",
    )
    .expect("the fixture reads")
    .expect("it has the picture")
}

/// A run showing the picture of relationship `id`, 100 pixels square.
fn drawing(id: &str) -> String {
    format!(
        r#"<w:r><w:drawing><wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"><wp:extent cx="952500" cy="952500"/><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData><a:blip r:embed="{id}"/></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
    )
}

/// The `content.xml` of `editor`'s document.
fn content(editor: &Editor) -> String {
    editor.document().content().to_xml().expect("it writes")
}

fn import(bytes: &[u8]) -> Editor {
    Editor::from_docx(bytes, &Limits::default()).expect("the Word file reads")
}

fn markdown(bytes: &[u8]) -> String {
    import(bytes).to_markdown().expect("it converts")
}

#[test]
fn word_files_from_libreoffice_keep_what_the_editor_knows() {
    let editor = import(include_bytes!("fixtures/libreoffice-text.docx"));
    assert_eq!(
        editor.to_markdown().expect("it converts"),
        "# Quarterly plan\n\n\
         This has **bold**, *italic*, underlined and ~~struck~~ text, red text, and a \
         [link](https://example.com/).\n\n\
         ## Goals\n\n\
         - First point\n\n\
         - Second point\n\n  \
           - Nested point\n\n\
         1. Step one\n\n\
         2. Step two\n\n\
         Centred paragraph with café and 日本語.\n\n\
         | **Item** | **Cost** |\n| --- | --- |\n| Paper | 12 |\n| Ink | 30 |\n\n\
         Last line.\n"
    );
    let html = editor.html().expect("it shows");
    for kept in [
        "text-decoration-line:underline;",
        "color:#c00000;",
        "text-align:center;",
    ] {
        assert!(html.contains(kept), "{kept} is kept: {html}");
    }
    // A Word file is never saved over: the copy is a new document.
    assert!(editor.is_changed(), "an import is a new document");
}

#[test]
fn pictures_come_with_their_word_file() {
    let editor = import(include_bytes!("fixtures/libreoffice-picture.docx"));
    let document = editor.document();
    let pictures: Vec<&str> = document
        .package()
        .entries()
        .iter()
        .map(|entry| entry.path.as_str())
        .filter(|path| path.starts_with("Pictures/"))
        .collect();
    assert_eq!(pictures, ["Pictures/word/media/image1.png"], "stored once");
    // Its frame, at the size the Word file shows it (160 × 80 pixels,
    // its `wp:extent`), not the picture's own 40 × 20, with its title.
    let content = document.content().to_xml().expect("it writes");
    assert!(
        content.contains(r#"xlink:href="Pictures/word/media/image1.png""#)
            && content.contains(r#"svg:width="4.233cm""#)
            && content.contains(r#"svg:height="2.117cm""#)
            && content.contains("<svg:title>A blue box</svg:title>"),
        "the picture is framed: {content}"
    );
    let saved = editor.to_bytes().expect("it saves");
    let again = Editor::open(&saved, &Limits::default()).expect("the copy opens");
    assert_eq!(
        again.to_markdown(),
        editor.to_markdown(),
        "the copy reads the same"
    );
}

#[test]
fn word_files_larder_writes_read_back() {
    let original = Editor::open(
        include_bytes!("fixtures/libreoffice-text.odt"),
        &Limits::default(),
    )
    .expect("the document opens");
    let word = original.to_docx().expect("it converts");
    let back = import(&word);
    // Larder's Word files spell out each paragraph's formatting on its
    // text, so the formatting comes back as set by hand; the text, the
    // kinds, the lists and the table come back as they were.
    let texts = |editor: &Editor| {
        (0..editor.paragraph_count())
            .map(|index| editor.paragraph_text(index))
            .collect::<Vec<_>>()
    };
    assert_eq!(texts(&back), texts(&original));
    let markdown = back.to_markdown().expect("it converts");
    for kept in [
        "## **Goals**",
        "- Second point\n\n  - Nested point",
        "1. Step one",
        "| **Item** | **Cost** |",
    ] {
        assert!(markdown.contains(kept), "{kept:?} in {markdown}");
    }
}

#[test]
fn spans_and_joined_cells_are_kept() {
    let cell = |properties: &str, text: &str| {
        format!("<w:tc><w:tcPr>{properties}</w:tcPr><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>")
    };
    let body = format!(
        "<w:tbl><w:tblGrid><w:gridCol/><w:gridCol/><w:gridCol/></w:tblGrid>\
         <w:tr><w:trPr><w:tblHeader/></w:trPr>{}{}</w:tr>\
         <w:tr>{}{}{}</w:tr>\
         <w:tr>{}{}{}</w:tr></w:tbl>",
        cell(r#"<w:gridSpan w:val="2"/>"#, "wide"),
        cell("", "c"),
        cell(r#"<w:vMerge w:val="restart"/>"#, "tall"),
        cell("", "b"),
        cell("", "c2"),
        cell("<w:vMerge/>", ""),
        cell("", "b3"),
        cell("", "c3"),
    );
    let html = import(&word(&body, "", "")).html().expect("it shows");
    assert!(html.contains(r#"colspan="2""#), "the span is kept: {html}");
    assert!(html.contains(r#"rowspan="2""#), "the join is kept: {html}");
    assert!(html.contains("<thead>"), "the header row is kept: {html}");
    assert_eq!(html.matches("<td").count(), 7, "{html}");
}

#[test]
fn hidden_deleted_and_unsafe_things_go() {
    let body = r#"<w:p>
        <w:r><w:t xml:space="preserve">shown </w:t></w:r>
        <w:r><w:rPr><w:vanish/></w:rPr><w:t>hidden</w:t></w:r>
        <w:del><w:r><w:delText>deleted</w:delText></w:r></w:del>
        <w:ins><w:r><w:t>inserted</w:t></w:r></w:ins>
        <w:r><w:instrText>PAGE</w:instrText></w:r>
        <w:hyperlink r:id="rId1"><w:r><w:t xml:space="preserve"> click</w:t></w:r></w:hyperlink>
        <w:hyperlink r:id="rId2"><w:r><w:t xml:space="preserve"> safe</w:t></w:r></w:hyperlink>
    </w:p>"#;
    let relationships = r#"
        <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="javascript:alert(1)" TargetMode="External"/>
        <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.org/" TargetMode="External"/>"#;
    assert_eq!(
        markdown(&word(body, relationships, "")),
        "shown inserted click [safe](https://example.org/)\n"
    );
}

#[test]
fn styles_give_kinds_and_emphasis_and_loops_end() {
    let styles = r#"
        <w:style w:type="paragraph" w:styleId="Big"><w:name w:val="heading 2"/></w:style>
        <w:style w:type="paragraph" w:styleId="Mine"><w:name w:val="Mine"/><w:basedOn w:val="Big"/></w:style>
        <w:style w:type="paragraph" w:styleId="Loud"><w:name w:val="Loud"/><w:rPr><w:b/><w:sz w:val="77"/></w:rPr></w:style>
        <w:style w:type="paragraph" w:styleId="A"><w:name w:val="A"/><w:basedOn w:val="B"/></w:style>
        <w:style w:type="paragraph" w:styleId="B"><w:name w:val="B"/><w:basedOn w:val="A"/></w:style>
        <w:style w:type="character" w:styleId="Em"><w:name w:val="Emphasis"/><w:rPr><w:i/></w:rPr></w:style>"#;
    let paragraph = |style: &str, runs: &str| {
        format!(r#"<w:p><w:pPr><w:pStyle w:val="{style}"/></w:pPr>{runs}</w:p>"#)
    };
    let body = [
        paragraph("Mine", "<w:r><w:t>Based on a heading</w:t></w:r>"),
        paragraph("Loud", "<w:r><w:t>Bold by style</w:t></w:r>"),
        paragraph(
            "A",
            r#"<w:r><w:rPr><w:rStyle w:val="Em"/></w:rPr><w:t>looped</w:t></w:r>"#,
        ),
        r#"<w:p><w:pPr><w:outlineLvl w:val="0"/></w:pPr><w:r><w:t>Outline</w:t></w:r></w:p>"#
            .to_owned(),
    ]
    .concat();
    let editor = import(&word(&body, "", styles));
    assert_eq!(
        editor.to_markdown().expect("it converts"),
        "## Based on a heading\n\n**Bold by style**\n\n*looped*\n\n# Outline\n"
    );
    // The size came from a style: the new document's styles give it.
    assert!(
        !editor.html().expect("it shows").contains("38.5pt"),
        "style sizes are not copied"
    );
}

#[test]
fn strict_word_files_read_too() {
    let document = r#"<w:document xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main"><w:body><w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Strict</w:t></w:r></w:p></w:body></w:document>"#;
    let bytes = zip(&[("word/document.xml", document)]);
    assert_eq!(markdown(&bytes), "**Strict**\n");
}

#[test]
fn what_is_not_a_word_file_is_refused() {
    let limits = Limits::default();
    assert!(matches!(
        Editor::from_docx(b"not a zip", &limits),
        Err(OdfError::Zip(_))
    ));
    assert!(matches!(
        Editor::from_docx(&zip(&[("other.xml", "<a/>")]), &limits),
        Err(OdfError::MissingPart(_))
    ));
    let not_xml = zip(&[("word/document.xml", "<w:document")]);
    assert!(matches!(
        Editor::from_docx(&not_xml, &limits),
        Err(OdfError::Xml { .. })
    ));
}

#[test]
fn word_files_past_the_limits_are_refused() {
    let body = format!("<w:p><w:r><w:t>{}</w:t></w:r></w:p>", "x".repeat(500));
    let small = Limits {
        max_text: 200,
        ..Limits::default()
    };
    assert!(matches!(
        Editor::from_docx(&word(&body, "", ""), &small),
        Err(OdfError::TooLarge(_))
    ));
    let deep = format!(
        "{}<w:p/>{}",
        "<w:sdt><w:sdtContent>".repeat(300),
        "</w:sdtContent></w:sdt>".repeat(300)
    );
    assert!(matches!(
        Editor::from_docx(&word(&deep, "", ""), &Limits::default()),
        Err(OdfError::TooLarge(_) | OdfError::Xml { .. })
    ));
}

#[test]
fn pictures_that_cannot_be_shown_are_left_out() {
    let body = format!(
        "<w:p><w:r><w:t>before</w:t></w:r>{}{}{}</w:p>",
        drawing("rId1"),
        drawing("rId2"),
        drawing("rId9")
    );
    let relationships = r#"
        <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="https://example.org/far.png" TargetMode="External"/>
        <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../../outside.png"/>"#;
    let editor = import(&word(&body, relationships, ""));
    assert_eq!(editor.to_markdown().expect("it converts"), "before\n");
    assert!(
        !editor.html().expect("it shows").contains("<img"),
        "no picture"
    );
}

#[test]
fn pictures_with_any_name_are_found_again() {
    let picture = png();
    let relationships = r#"
        <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/Picture%201.png"/>
        <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/café.png"/>"#;
    let body = format!("<w:p>{}{}</w:p>", drawing("rId1"), drawing("rId2"));
    let editor = import(&word_with(
        &body,
        Extra {
            relationships,
            parts: vec![
                Part {
                    path: "word/media/Picture 1.png",
                    bytes: &picture,
                },
                Part {
                    path: "word/media/café.png",
                    bytes: &picture,
                },
            ],
            ..Extra::default()
        },
    ));
    let parts: Vec<String> = editor
        .document()
        .package()
        .entries()
        .iter()
        .map(|entry| entry.path.clone())
        .filter(|path| path.starts_with("Pictures/"))
        .collect();
    let sources: Vec<Option<String>> = parts
        .iter()
        .map(|part| larder_odf::office_picture_source(part))
        .collect();
    assert_eq!(
        sources,
        [
            Some("word/media/Picture 1.png".to_owned()),
            Some("word/media/café.png".to_owned())
        ],
        "each picture names its part in the Word file: {parts:?}"
    );
    assert_eq!(
        larder_odf::office_picture_source("Pictures/word/media/image1.png").as_deref(),
        Some("word/media/image1.png")
    );
    for nothing in [
        "content.xml",
        "Pictures/larder-word-zz.png",
        "Pictures/larder-word-abc.png",
    ] {
        assert_eq!(
            larder_odf::office_picture_source(nothing),
            None,
            "{nothing}"
        );
    }
}

#[test]
fn many_pictures_cost_like_text() {
    let picture = png();
    let relationships = r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/one.png"/>"#;
    let body = format!("<w:p>{}</w:p>", drawing("rId1").repeat(100));
    let bytes = word_with(
        &body,
        Extra {
            relationships,
            parts: vec![Part {
                path: "word/media/one.png",
                bytes: &picture,
            }],
            ..Extra::default()
        },
    );
    let small = Limits {
        max_text: 400,
        ..Limits::default()
    };
    assert!(matches!(
        Editor::from_docx(&bytes, &small),
        Err(OdfError::TooLarge(_))
    ));
    assert_eq!(
        content(&import(&bytes)).matches("<draw:frame").count(),
        100,
        "within the limits all are shown"
    );
}

#[test]
fn tables_too_wide_or_too_many_cells_are_refused() {
    let cells = |count: usize, properties: &str| {
        format!("<w:tc><w:tcPr>{properties}</w:tcPr></w:tc>").repeat(count)
    };
    let refused = |body: &str, limits: &Limits| {
        matches!(
            Editor::from_docx(&word(body, "", ""), limits),
            Err(OdfError::TooLarge(_))
        )
    };
    let limits = Limits::default();
    let wide = format!("<w:tbl><w:tr>{}</w:tr></w:tbl>", cells(65, ""));
    assert!(refused(&wide, &limits), "65 columns");
    let spanned = format!(
        "<w:tbl><w:tr>{}</w:tr></w:tbl>",
        cells(1000, r#"<w:gridSpan w:val="200"/>"#)
    );
    assert!(refused(&spanned, &limits), "spans past the widest");
    let gap = r#"<w:tbl><w:tr><w:trPr><w:gridBefore w:val="100000"/></w:trPr></w:tr></w:tbl>"#;
    assert!(refused(gap, &limits), "a gap past the widest");
    // Padding and covered cells cost too.
    let many = format!(
        "<w:tbl><w:tr>{}</w:tr>{}</w:tbl>",
        cells(64, ""),
        "<w:tr/>".repeat(1000)
    );
    let small = Limits {
        max_text: 100_000,
        ..Limits::default()
    };
    assert!(refused(&many, &small), "64 000 cells");
    let fits = format!("<w:tbl><w:tr>{}</w:tr><w:tr/></w:tbl>", cells(64, ""));
    assert_eq!(
        import(&word(&fits, "", ""))
            .html()
            .expect("it shows")
            .matches("<td")
            .count(),
        128,
        "the short row is filled out"
    );
}

#[test]
fn many_kinds_of_formatting_are_refused() {
    let run = |index: usize, text: &str| {
        format!(r#"<w:r><w:rPr><w:rFonts w:ascii="Font{index}"/></w:rPr>{text}</w:r>"#)
    };
    let shown: String = (0..2_001).map(|index| run(index, "<w:t>x</w:t>")).collect();
    assert!(matches!(
        Editor::from_docx(
            &word(&format!("<w:p>{shown}</w:p>"), "", ""),
            &Limits::default()
        ),
        Err(OdfError::TooLarge(_))
    ));
    // Runs that show nothing make no styles.
    let empty: String = (0..5_000).map(|index| run(index, "")).collect();
    assert_eq!(
        markdown(&word(
            &format!("<w:p>{empty}<w:r><w:t>x</w:t></w:r></w:p>"),
            "",
            ""
        )),
        "x\n"
    );
}

#[test]
fn runs_read_as_word_shows_them() {
    let styles = r#"<w:style w:type="paragraph" w:styleId="Loud"><w:name w:val="Loud"/><w:rPr><w:b/></w:rPr></w:style>"#;
    let body = r#"<w:p><w:pPr><w:pStyle w:val="Loud"/></w:pPr>
        <w:r><w:rPr><w:b w:val="0"/></w:rPr><w:t xml:space="preserve">plain </w:t></w:r>
        <w:r><w:fldChar w:fldCharType="begin"/></w:r>
        <w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r>
        <w:r><w:fldChar w:fldCharType="separate"/></w:r>
        <w:r><w:rPr><w:b w:val="false"/></w:rPr><w:t>7</w:t></w:r>
        <w:r><w:fldChar w:fldCharType="end"/></w:r>
        <w:r><w:rPr><w:b w:val="off"/></w:rPr><w:br w:type="page"/><w:t xml:space="preserve"> after</w:t></w:r>
        <mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">
            <mc:Choice Requires="wps"><w:r><w:t xml:space="preserve"> chosen</w:t></w:r></mc:Choice>
            <mc:Fallback><w:r><w:t xml:space="preserve"> fallback</w:t></w:r></mc:Fallback>
        </mc:AlternateContent>
        <w:hyperlink w:anchor="_Toc1"><w:r><w:rPr><w:b w:val="0"/></w:rPr><w:t xml:space="preserve"> inside</w:t></w:r></w:hyperlink>
    </w:p>"#;
    assert_eq!(
        markdown(&word(body, "", styles)),
        "plain 7 after **chosen** inside\n",
        "off turns the style's bold off; the field's result, not its code; \
         no page break; one choice; a link within the document keeps its text"
    );
}

#[test]
fn text_hidden_by_styles_goes() {
    let styles = r#"
        <w:style w:type="character" w:styleId="Secret"><w:name w:val="Secret"/><w:rPr><w:vanish/></w:rPr></w:style>
        <w:style w:type="paragraph" w:styleId="Hush"><w:name w:val="Hush"/><w:rPr><w:vanish/></w:rPr></w:style>"#;
    let body = r#"
        <w:p><w:r><w:t xml:space="preserve">seen </w:t></w:r><w:r><w:rPr><w:rStyle w:val="Secret"/></w:rPr><w:t>secret</w:t></w:r></w:p>
        <w:p><w:pPr><w:pStyle w:val="Hush"/></w:pPr><w:r><w:t>hushed</w:t></w:r><w:r><w:rPr><w:vanish w:val="0"/></w:rPr><w:t>shown</w:t></w:r></w:p>"#;
    assert_eq!(markdown(&word(body, "", styles)), "seen \n\nshown\n");
}

#[test]
fn outline_levels_give_headings_and_body_text() {
    let styles = r#"
        <w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/></w:style>
        <w:style w:type="paragraph" w:styleId="Deep"><w:name w:val="Deep"/><w:pPr><w:outlineLvl w:val="7"/></w:pPr></w:style>
        <w:style w:type="paragraph" w:styleId="Body"><w:name w:val="Body"/><w:basedOn w:val="Deep"/><w:pPr><w:outlineLvl w:val="9"/></w:pPr></w:style>"#;
    let body = r#"
        <w:p><w:pPr><w:pStyle w:val="Heading1"/><w:outlineLvl w:val="9"/></w:pPr><w:r><w:t>Not a heading</w:t></w:r></w:p>
        <w:p><w:pPr><w:pStyle w:val="Deep"/></w:pPr><w:r><w:t>Deep</w:t></w:r></w:p>
        <w:p><w:pPr><w:pStyle w:val="Body"/></w:pPr><w:r><w:t>Body</w:t></w:r></w:p>"#;
    assert_eq!(
        markdown(&word(body, "", styles)),
        "Not a heading\n\n###### Deep\n\nBody\n"
    );
}

#[test]
fn lists_follow_word_numbering() {
    let numbering = r#"
        <w:abstractNum w:abstractNumId="1"><w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/></w:lvl><w:lvl w:ilvl="1"><w:numFmt w:val="bullet"/></w:lvl></w:abstractNum>
        <w:abstractNum w:abstractNumId="2"><w:numStyleLink w:val="Numbers"/></w:abstractNum>
        <w:abstractNum w:abstractNumId="3"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/></w:lvl></w:abstractNum>
        <w:num w:numId="1"><w:abstractNumId w:val="1"/></w:num>
        <w:num w:numId="2"><w:abstractNumId w:val="2"/></w:num>
        <w:num w:numId="3"><w:abstractNumId w:val="1"/></w:num>
        <w:num w:numId="4"><w:abstractNumId w:val="3"/><w:lvlOverride w:ilvl="0"><w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/></w:lvl></w:lvlOverride></w:num>
        <w:num w:numId="5"><w:abstractNumId w:val="3"/></w:num>"#;
    let styles = r#"
        <w:style w:type="numbering" w:styleId="Numbers"><w:name w:val="Numbers"/><w:pPr><w:numPr><w:numId w:val="3"/></w:numPr></w:pPr></w:style>
        <w:style w:type="paragraph" w:styleId="Listed"><w:name w:val="Listed"/><w:pPr><w:numPr><w:numId w:val="5"/></w:numPr></w:pPr></w:style>
        <w:style w:type="paragraph" w:styleId="Unlisted"><w:name w:val="Unlisted"/><w:basedOn w:val="Listed"/><w:pPr><w:numPr><w:numId w:val="0"/></w:numPr></w:pPr></w:style>"#;
    let paragraph = |properties: &str, text: &str| {
        format!("<w:p><w:pPr>{properties}</w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>")
    };
    let list = |id: u8| format!(r#"<w:numPr><w:numId w:val="{id}"/></w:numPr>"#);
    let body = [
        paragraph(&list(1), "one"),
        paragraph("", "between"),
        paragraph(&list(1), "two"),
        paragraph(&list(2), "linked"),
        paragraph(&list(4), "overridden"),
        paragraph(r#"<w:pStyle w:val="Listed"/>"#, "styled"),
        paragraph(
            r#"<w:pStyle w:val="Listed"/><w:numPr><w:ilvl w:val="1"/></w:numPr>"#,
            "deeper",
        ),
        paragraph(r#"<w:pStyle w:val="Unlisted"/>"#, "unlisted"),
    ]
    .concat();
    let editor = import(&word_with(
        &body,
        Extra {
            styles,
            numbering,
            ..Extra::default()
        },
    ));
    assert_eq!(
        editor.to_markdown().expect("it converts"),
        "1. one\n\nbetween\n\n1. two\n\n1. linked\n\n1. overridden\n\n\
         - styled\n\n  - deeper\n\nunlisted\n"
    );
    // After "between", the list goes on counting.
    assert_eq!(
        content(&editor)
            .matches(r#"text:continue-numbering="true""#)
            .count(),
        1,
        "{}",
        content(&editor)
    );
}

#[test]
fn cells_joined_to_nothing_keep_their_content() {
    let cell = |properties: &str, text: &str| {
        format!("<w:tc><w:tcPr>{properties}</w:tcPr><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>")
    };
    let body = format!(
        "<w:tbl><w:tr><w:trPr><w:tblHeader/></w:trPr>{}{}</w:tr>\
         <w:tr>{}{}</w:tr>\
         <w:tr>{}{}</w:tr></w:tbl>",
        cell("<w:vMerge/>", "orphan"),
        cell(r#"<w:vMerge w:val="restart"/>"#, "head"),
        cell("", "a"),
        cell("<w:vMerge/>", "below the header"),
        cell(r#"<w:gridSpan w:val="2"/><w:vMerge/>"#, "wider"),
        cell("", "b"),
    );
    let html = import(&word(&body, "", "")).html().expect("it shows");
    assert!(!html.contains("rowspan"), "nothing joins: {html}");
    for kept in ["orphan", "below the header", "wider"] {
        assert!(html.contains(kept), "{kept} is kept: {html}");
    }
}
