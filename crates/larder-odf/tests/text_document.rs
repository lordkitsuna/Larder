//! A text document from LibreOffice, read as the editor will see it.

use std::sync::Arc;

use larder_odf::Align;
use larder_odf::Attribute;
use larder_odf::Block;
use larder_odf::Container;
use larder_odf::ContainerKind;
use larder_odf::Limits;
use larder_odf::ListKind;
use larder_odf::OdfError;
use larder_odf::Package;
use larder_odf::Paragraph;
use larder_odf::ParagraphProperties;
use larder_odf::Run;
use larder_odf::TextBudget;
use larder_odf::TextDocument;
use larder_odf::TextProperties;
use larder_odf::Wrapper;
use larder_odf::namespace;
use larder_odf::plain_text;
use larder_odf::read_runs;
use larder_odf::write_runs;

/// A fixture's bytes.
fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|error| panic!("{path} reads: {error}"))
}

fn sample() -> TextDocument {
    TextDocument::open(&fixture("libreoffice-text.odt"), &Limits::default())
        .expect("the document opens")
}

/// The runs of every paragraph of `document`.
fn all_runs(document: &TextDocument) -> Vec<Vec<Run>> {
    let mut budget = TextBudget::new(&Limits::default());
    document
        .paragraphs()
        .into_iter()
        .map(|paragraph| read_runs(paragraph, &mut budget).expect("the paragraph reads"))
        .collect()
}

/// The text of every paragraph of `document`.
fn all_text(document: &TextDocument) -> Vec<String> {
    all_runs(document)
        .iter()
        .map(|runs| plain_text(runs))
        .collect()
}

/// The sample with its `content.xml` replaced by `content`.
/// `document` as HTML.
fn render(document: &TextDocument) -> String {
    let blocks = document
        .blocks(&Limits::default())
        .expect("the blocks read");
    larder_odf::render_html(document, &blocks).expect("the HTML fits")
}

/// A text document whose body is `body`, with the namespaces bound.
fn with_body(body: &str) -> TextDocument {
    with_content(&format!(
        concat!(
            r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" "#,
            r#"xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" "#,
            r#"xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" "#,
            r#"xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" "#,
            r#"xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0">"#,
            "{}</office:document-content>"
        ),
        body
    ))
    .expect("the document opens")
}

fn with_content(content: &str) -> Result<TextDocument, OdfError> {
    let mut package = Package::read(&fixture("libreoffice-text.odt"), &Limits::default())
        .expect("the sample reads");
    package.set("content.xml", content.as_bytes().to_vec());
    TextDocument::open(
        &package.write().expect("the package writes"),
        &Limits::default(),
    )
}

/// A `content.xml` whose body is `body`.
fn content_with_body(body: &str) -> String {
    format!(
        concat!(
            r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" "#,
            r#"xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.3">"#,
            "<office:body><office:text>{}</office:text></office:body></office:document-content>"
        ),
        body
    )
}

/// A run's text with the formatting it shows.
#[derive(Debug)]
struct Shown {
    text: String,
    bold: bool,
    italic: bool,
    color: Option<String>,
}

#[test]
fn paragraphs_read_in_order_with_their_text() {
    assert_eq!(
        all_text(&sample()),
        [
            "Quarterly plan",
            "This has bold, italic, underlined and struck text, red text, and a link.",
            "Goals",
            "First point",
            "Second point",
            "Nested point",
            "Step one",
            "Step two",
            "Centred paragraph with café and 日本語.",
            "Item",
            "Cost",
            "Paper",
            "12",
            "Ink",
            "30",
            "Last line.",
        ],
        "every paragraph, through lists and tables"
    );
}

#[test]
fn formatting_resolves_through_the_styles() {
    let document = sample();
    let sheet = document.style_sheet();
    let paragraphs = document.paragraphs();
    let title = paragraphs.first().expect("a title");
    let title_text = sheet.paragraph_text(title.attribute(namespace::TEXT, "style-name"));
    assert_eq!(
        (title_text.bold, title_text.font_size.as_deref()),
        (Some(true), Some("24pt")),
        "the title is Heading 1"
    );
    let body = paragraphs.get(1).expect("a body paragraph");
    let base = sheet.paragraph_text(body.attribute(namespace::TEXT, "style-name"));
    let runs = read_runs(body, &mut TextBudget::new(&Limits::default())).expect("it reads");
    let mut shown = Vec::new();
    for run in &runs {
        let Run::Text { text, wrappers } = run else {
            continue;
        };
        let mut properties = base.clone();
        for wrapper in wrappers {
            if let Some(style) = wrapper.attribute(namespace::TEXT, "style-name") {
                properties = sheet.text(&properties, style);
            }
        }
        shown.push(Shown {
            text: text.clone(),
            bold: properties.bold == Some(true),
            italic: properties.italic == Some(true),
            color: properties.color,
        });
    }
    let find = |wanted: &str| {
        shown
            .iter()
            .find(|run| run.text == wanted)
            .unwrap_or_else(|| panic!("a run {wanted:?} in {shown:?}"))
    };
    assert!(
        find("bold").bold && !find("bold").italic,
        "bold is bold only"
    );
    assert!(find("italic").italic, "italic is italic");
    assert_eq!(
        find("red text").color.as_deref(),
        Some("#c00000"),
        "red is red"
    );
}

#[test]
fn rewriting_every_paragraph_changes_nothing_it_reads() {
    let mut document = sample();
    let before = all_runs(&document);
    let mut runs = before.clone().into_iter();
    document.for_each_paragraph_mut(|paragraph| {
        write_runs(paragraph, &runs.next().expect("as many paragraphs"));
    });
    let bytes = document.to_bytes().expect("the document writes");
    let reopened = TextDocument::open(&bytes, &Limits::default()).expect("it opens again");
    assert_eq!(
        all_runs(&reopened),
        before,
        "every paragraph reads the same"
    );
}

#[test]
fn only_the_bodys_own_paragraphs_are_walked() {
    let document = with_content(&content_with_body(concat!(
        "<text:tracked-changes><text:changed-region text:id=\"c\"><text:deletion>",
        "<text:p>deleted</text:p></text:deletion></text:changed-region></text:tracked-changes>",
        "<text:table-of-content><text:index-body><text:p>generated</text:p></text:index-body>",
        "</text:table-of-content>",
        "<text:section><text:list><text:list-item><text:p>kept</text:p></text:list-item>",
        "</text:list></text:section>",
    )))
    .expect("the document opens");
    assert_eq!(
        all_text(&document),
        ["kept"],
        "no deleted or generated text"
    );
}

#[test]
fn opening_refuses_what_isnt_a_text_document() {
    assert_eq!(
        TextDocument::open(&fixture("libreoffice-sheet.ods"), &Limits::default()).err(),
        Some(OdfError::NotOpenDocument),
        "a spreadsheet isn't a text document"
    );
    let limits = Limits {
        max_text: 100,
        ..Limits::default()
    };
    assert_eq!(
        TextDocument::open(&fixture("libreoffice-text.odt"), &limits).err(),
        Some(OdfError::TooLarge("too much text")),
        "the text budget holds on open"
    );
    assert!(
        matches!(with_content("<other/>"), Err(OdfError::Xml { .. })),
        "content.xml must be document content"
    );
    assert!(
        with_content(&content_with_body("<text:p>fine</text:p>")).is_ok(),
        "the same package with document content opens"
    );
}

#[test]
fn formatting_becomes_shared_automatic_styles() {
    let mut document = TextDocument::new();
    let bold = TextProperties {
        bold: Some(true),
        ..TextProperties::default()
    };
    let first = document.text_style(&bold);
    assert_eq!(
        document.text_style(&bold),
        first,
        "the same formatting, the same style"
    );
    let italic = TextProperties {
        italic: Some(true),
        ..TextProperties::default()
    };
    assert_ne!(
        document.text_style(&italic),
        first,
        "other formatting, another style"
    );
    let resolved = document
        .style_sheet()
        .text(&TextProperties::default(), &first);
    assert_eq!(resolved.bold, Some(true), "the sheet knows the new style");
    let centred = ParagraphProperties {
        align: Some(Align::Center),
        ..ParagraphProperties::default()
    };
    let paragraph = document.paragraph_style(Some("Heading_20_1"), &centred);
    let shown = document.style_sheet().paragraph(Some(&paragraph));
    let text = document.style_sheet().paragraph_text(Some(&paragraph));
    assert_eq!(
        (shown.align, text.bold, text.font_size.as_deref()),
        (Some(Align::Center), Some(true), Some("20pt")),
        "centred over Heading 1"
    );
    let bullets = document.list_style(ListKind::Bulleted);
    assert_eq!(
        document.list_style(ListKind::Bulleted),
        bullets,
        "list styles are shared too"
    );
    assert_ne!(
        document.list_style(ListKind::Numbered),
        bullets,
        "numbers differ from bullets"
    );
}

#[test]
fn new_names_avoid_every_existing_style() {
    let mut document = sample();
    let name = document.text_style(&TextProperties {
        color: Some("#123456".to_owned()),
        ..TextProperties::default()
    });
    let sheet = document.style_sheet();
    assert!(sheet.has("text", &name), "{name} is a text style now");
    let original = sample();
    assert!(
        !original.style_sheet().has("text", &name)
            && !original.style_sheet().has("paragraph", &name),
        "{name} wasn't taken before"
    );
}

#[test]
fn missing_prefixes_and_containers_are_added() {
    let mut document = with_content(concat!(
        r#"<o:document-content xmlns:o="urn:oasis:names:tc:opendocument:xmlns:office:1.0" "#,
        r#"xmlns:t="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:style="urn:other">"#,
        "<o:body><o:text><t:p>x</t:p></o:text></o:body></o:document-content>",
    ))
    .expect("the document opens");
    assert_eq!(
        document.prefix(namespace::TEXT, "text"),
        "t",
        "the bound prefix is used"
    );
    assert_eq!(
        document.prefix(namespace::STYLE, "style"),
        "style2",
        "a taken prefix isn't reused for another namespace"
    );
    let name = document.text_style(&TextProperties {
        underline: Some(true),
        ..TextProperties::default()
    });
    let bytes = document.to_bytes().expect("the document writes");
    let reopened = TextDocument::open(&bytes, &Limits::default()).expect("it opens again");
    let resolved = reopened
        .style_sheet()
        .text(&TextProperties::default(), &name);
    assert_eq!(
        resolved.underline,
        Some(true),
        "the style was written where it is read"
    );
}

#[test]
fn new_documents_take_blocks_and_round_trip() {
    let mut document = TextDocument::new();
    let limits = Limits::default();
    let bold = document.text_style(&TextProperties {
        bold: Some(true),
        ..TextProperties::default()
    });
    let text = document.prefix(namespace::TEXT, "text");
    let list_style = document.list_style(ListKind::Numbered);
    let span = Arc::new(Wrapper {
        name: format!("{text}:span"),
        namespace: Some(Arc::from(namespace::TEXT)),
        attributes: vec![Attribute {
            name: format!("{text}:style-name"),
            namespace: Some(Arc::from(namespace::TEXT)),
            value: bold,
        }],
    });
    let mut heading = Paragraph::new(&text, Some("Heading_20_1"));
    heading.set_heading_level(Some(1), &text);
    heading.set_runs(vec![Run::Text {
        text: "Plan".to_owned(),
        wrappers: Vec::new(),
    }]);
    let mut point = Paragraph::new(&text, None);
    point.set_runs(vec![
        Run::Text {
            text: "First ".to_owned(),
            wrappers: Vec::new(),
        },
        Run::Text {
            text: "bold".to_owned(),
            wrappers: vec![span],
        },
    ]);
    let mut item = Container::new(ContainerKind::ListItem, &text);
    item.children.push(Block::Paragraph(point));
    let mut list = Container::new(ContainerKind::List, &text);
    list.wrapper.attributes.push(Attribute {
        name: format!("{text}:style-name"),
        namespace: Some(Arc::from(namespace::TEXT)),
        value: list_style,
    });
    list.children.push(Block::Container(item));
    document.set_blocks(&[Block::Paragraph(heading), Block::Container(list)]);
    let bytes = document.to_bytes().expect("the document writes");
    let reopened = TextDocument::open(&bytes, &limits).expect("it opens");
    assert_eq!(
        all_text(&reopened),
        ["Plan", "First bold"],
        "both paragraphs"
    );
    assert_eq!(
        reopened.blocks(&limits).expect("the blocks read"),
        document.blocks(&limits).expect("the blocks read"),
        "the same blocks after a round trip"
    );
}

#[test]
fn paragraph_styles_over_automatic_ones_keep_what_those_set() {
    let mut document = TextDocument::new();
    let centred = document.paragraph_style(
        Some("Heading_20_1"),
        &ParagraphProperties {
            align: Some(Align::Center),
            ..ParagraphProperties::default()
        },
    );
    let indented = document.paragraph_style(
        Some(&centred),
        &ParagraphProperties {
            margin_left: Some("1in".to_owned()),
            ..ParagraphProperties::default()
        },
    );
    let shown = document.style_sheet().paragraph(Some(&indented));
    let text = document.style_sheet().paragraph_text(Some(&indented));
    assert_eq!(
        (shown.align, shown.margin_left.as_deref(), text.bold),
        (Some(Align::Center), Some("1in"), Some(true)),
        "centred, indented, still Heading 1"
    );
}

#[test]
fn unbound_prefixes_are_refused_on_save() {
    let mut document = TextDocument::new();
    document.set_blocks(&[Block::Paragraph(Paragraph::new("nowhere", None))]);
    assert!(
        matches!(document.to_bytes(), Err(OdfError::Unwritable(_))),
        "a prefix nothing declares isn't written"
    );
}

#[test]
fn new_names_avoid_the_automatic_styles_of_styles_xml() {
    let blank = TextDocument::new()
        .to_bytes()
        .expect("a blank document writes");
    let mut package = Package::read(&blank, &Limits::default()).expect("it reads");
    let styles = String::from_utf8(package.get("styles.xml").expect("styles.xml").to_vec())
        .expect("styles.xml is UTF-8")
        .replace(
            "<office:automatic-styles>",
            r#"<office:automatic-styles><style:style style:name="T1" style:family="text"/>"#,
        );
    package.set("styles.xml", styles.into_bytes());
    let mut document = TextDocument::open(&package.write().expect("it writes"), &Limits::default())
        .expect("it opens");
    let name = document.text_style(&TextProperties {
        bold: Some(true),
        ..TextProperties::default()
    });
    assert_ne!(name, "T1", "T1 is taken in styles.xml");
}

#[test]
fn documents_render_as_html() {
    let document = sample();
    let html = render(&document);
    for expected in [
        r#"<div class="odt-page" style="max-width:"#,
        // A paragraph styled Heading 1: a paragraph with the heading's look.
        "<p class=\"odt-p\" data-p=\"0\"",
        "font-size:24pt",
        "font-weight:bold",
        "color:#c00000",
        "<ul class=\"odt-list\">",
        "<ol class=\"odt-list\">",
        "<table class=\"odt-table\">",
        "Centred paragraph with café and 日本語.",
        "text-align:center",
        "<a href=\"https://",
    ] {
        assert!(html.contains(expected), "{expected} in {html}");
    }
}

#[test]
fn hostile_documents_render_harmlessly() {
    let document = with_content(concat!(
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" "#,
        r#"xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" "#,
        r#"xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" "#,
        r#"xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" "#,
        r#"xmlns:xlink="http://www.w3.org/1999/xlink">"#,
        r#"<office:automatic-styles><style:style style:name="X" style:family="text">"#,
        r#"<style:text-properties fo:color="red;background:url(https://evil.example/)" "#,
        r#"fo:font-size="1pt;position:fixed" fo:font-family="a';}*{display:none"/></style:style>"#,
        r#"</office:automatic-styles><office:body><office:text>"#,
        r#"<text:p><text:a xlink:href="javascript:alert(1)">click</text:a>"#,
        r#"<text:span text:style-name="X">&lt;script&gt;alert(1)&lt;/script&gt;"</text:span></text:p>"#,
        "</office:text></office:body></office:document-content>",
    ))
    .expect("the document opens");
    let html = render(&document);
    for refused in [
        "<script",
        "javascript:",
        "url(",
        "position:fixed",
        "display:none",
        "href",
    ] {
        assert!(!html.contains(refused), "no {refused} in {html}");
    }
    assert!(
        html.contains("&lt;script&gt;"),
        "the text shows, escaped: {html}"
    );
}

#[test]
fn headings_render_as_headings() {
    let mut document = TextDocument::new();
    let text = document.prefix(namespace::TEXT, "text");
    let mut heading = Paragraph::new(&text, Some("Heading_20_2"));
    heading.set_heading_level(Some(2), &text);
    heading.set_runs(vec![Run::Text {
        text: "Two".to_owned(),
        wrappers: Vec::new(),
    }]);
    document.set_blocks(&[
        Block::Paragraph(heading),
        Block::Paragraph(Paragraph::new(&text, None)),
    ]);
    let html = render(&document);
    assert!(html.contains("<h2 class=\"odt-p\" data-p=\"0\""), "{html}");
    assert!(
        html.contains("max-width:21cm"),
        "A4 from the blank document: {html}"
    );
    assert!(
        html.ends_with("<br class=\"odt-fill\"></p></div>"),
        "an empty paragraph keeps its line: {html}"
    );
}

#[test]
fn covered_cells_keep_paragraph_numbers() {
    let document = with_body(concat!(
        "<office:body><office:text><table:table><table:table-row>",
        r#"<table:table-cell table:number-columns-spanned="2"><text:p>A</text:p></table:table-cell>"#,
        "<table:covered-table-cell><text:p>hidden</text:p></table:covered-table-cell>",
        "</table:table-row></table:table><text:p>B</text:p></office:text></office:body>",
    ));
    assert_eq!(document.paragraphs().len(), 3);
    let html = render(&document);
    assert!(
        html.contains(r#"data-p="2""#) && html.ends_with(">B</p></div>"),
        "{html}"
    );
    assert!(!html.contains("hidden"), "{html}");
    assert!(html.contains(r#"<td colspan="2">"#), "{html}");
}

#[test]
fn blocks_out_of_place_are_wrapped_where_they_stand() {
    let document = with_body(concat!(
        "<office:body><office:text>",
        "<text:list><text:p>stray</text:p><text:list-item><text:p>item</text:p></text:list-item></text:list>",
        "<table:table><table:table-row><text:p>in row</text:p>",
        "<table:table-cell><text:p>cell</text:p></table:table-cell></table:table-row>",
        "<table:table-row-group><table:table-header-rows><table:table-row>",
        "<table:table-cell><text:p>head</text:p></table:table-cell>",
        "</table:table-row></table:table-header-rows></table:table-row-group>",
        "</table:table><text:list-item><text:p>loose</text:p></text:list-item>",
        "</office:text></office:body>",
    ));
    let html = render(&document);
    for expected in [
        r#"<ul class="odt-list"><li class="odt-list-header"><p class="odt-p" data-p="0""#,
        r#"<table class="odt-table"><tbody><tr><td><p class="odt-p" data-p="2""#,
        // A header group inside a group: its rows join the group.
        r#"<tbody><tr><td><p class="odt-p" data-p="4""#,
        // An item outside a list: no bare li.
        r#"</table><div><p class="odt-p" data-p="5""#,
    ] {
        assert!(html.contains(expected), "{expected} in {html}");
    }
    assert!(!html.contains("<thead>"), "no thead inside a tbody: {html}");
}

#[test]
fn spans_are_bounded_by_the_file_and_the_budget() {
    // A cell claims a thousand columns but has one covered cell after it.
    let claim = concat!(
        r#"<table:table-cell table:number-columns-spanned="1000" table:number-rows-spanned="1000">"#,
        "<text:p>x</text:p></table:table-cell><table:covered-table-cell/>",
    );
    let document = with_body(&format!(
        "<office:body><office:text><table:table><table:table-row>{claim}</table:table-row></table:table></office:text></office:body>"
    ));
    let html = render(&document);
    assert!(
        html.contains(r#"<td colspan="2" rowspan="1000">"#),
        "{html}"
    );
    // Past the budget, a table is shown without its spans.
    let row = claim.repeat(600);
    let document = with_body(&format!(
        "<office:body><office:text><table:table><table:table-row>{row}</table:table-row></table:table></office:text></office:body>"
    ));
    let html = render(&document);
    assert!(!html.contains("span="), "no spans past the budget");
}

#[test]
fn documents_past_the_html_limit_are_not_rendered() {
    let paragraph = format!("<text:p>{}</text:p>", "x".repeat(100_000));
    let document = with_body(&format!(
        "<office:body><office:text>{}</office:text></office:body>",
        paragraph.repeat(90)
    ));
    let blocks = document
        .blocks(&Limits::default())
        .expect("the blocks read");
    assert!(larder_odf::render_html(&document, &blocks).is_none());
}

#[test]
fn many_lists_render_quickly() {
    // Each list once looked through every list style.
    let count = 20_000;
    let styles: String = (0..count)
        .map(|index| format!(r#"<text:list-style style:name="S{index}"/>"#))
        .collect();
    let document = with_body(&format!(
        "<office:automatic-styles>{styles}</office:automatic-styles><office:body><office:text>{}</office:text></office:body>",
        r#"<text:list text:style-name="Z"/>"#.repeat(count)
    ));
    let started = std::time::Instant::now();
    render(&document);
    assert!(
        started.elapsed().as_secs() < 2,
        "took {:?}",
        started.elapsed()
    );
}

#[test]
fn large_list_styles_and_names_render_quickly() {
    // One style of many children, used by many lists; and a long style
    // name inherited by many blocks. Each was once read again per block.
    let style = format!(
        r#"<text:list-style style:name="L">{}</text:list-style>"#,
        "<text:list-level-style-bullet/>".repeat(100_000)
    );
    let name = "n".repeat(1_000_000);
    let document = with_body(&format!(
        concat!(
            "<office:automatic-styles>{}</office:automatic-styles><office:body><office:text>{}",
            r#"<text:list text:style-name="{}"><text:list-item>{}</text:list-item></text:list>"#,
            "</office:text></office:body>"
        ),
        style,
        r#"<text:list text:style-name="L"/>"#.repeat(10_000),
        name,
        "<!---->".repeat(20_000),
    ));
    let started = std::time::Instant::now();
    render(&document);
    assert!(
        started.elapsed().as_secs() < 2,
        "took {:?}",
        started.elapsed()
    );
}

#[test]
fn note_titles_and_escaped_text_stay_bounded() {
    let body = format!(
        concat!(
            "<office:body><office:text><text:p>cited",
            r#"<text:note text:note-class="footnote"><text:note-citation>1</text:note-citation>"#,
            "<text:note-body><text:p>{}</text:p></text:note-body></text:note></text:p>",
            "</office:text></office:body>"
        ),
        "q".repeat(100_000)
    );
    let html = render(&with_body(&body));
    assert!(
        html.len() < 10_000,
        "the note's title is cut short: {} bytes",
        html.len()
    );
    assert!(html.contains("q…\""), "and says so");
    // Under the limit unescaped, over it escaped: not rendered.
    let quotes = "&quot;".repeat(2_000_000);
    let document = with_body(&format!(
        "<office:body><office:text><text:p>{quotes}</text:p></office:text></office:body>"
    ));
    let blocks = document
        .blocks(&Limits::default())
        .expect("the blocks read");
    assert!(larder_odf::render_html(&document, &blocks).is_none());
}

#[test]
fn table_width_comes_from_the_style_or_its_parent() {
    // Parents are common styles, in styles.xml; tables use automatic ones.
    let common = r#"<style:style style:name="Wide" style:family="table"><style:table-properties table:align="margins"/></style:style>"#;
    let automatic = concat!(
        r#"<style:style style:name="Child" style:family="table" style:parent-style-name="Wide"><style:table-properties fo:margin-top="0cm"/></style:style>"#,
        r#"<style:style style:name="Narrow" style:family="table" style:parent-style-name="Wide"><style:table-properties table:align="left"/></style:style>"#,
    );
    let mut package = Package::read(&fixture("libreoffice-text.odt"), &Limits::default())
        .expect("the sample reads");
    let styles = String::from_utf8(package.get("styles.xml").expect("styles").to_vec())
        .expect("UTF-8")
        .replacen("<office:styles>", &format!("<office:styles>{common}"), 1);
    package.set("styles.xml", styles.into_bytes());
    let content = content_with_body("<text:p/>").replacen(
        "<office:body>",
        &format!(
            "<office:automatic-styles>{automatic}</office:automatic-styles><office:body>"
        ),
        1,
    ).replacen(
        "office:version",
        r#"xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" office:version"#,
        1,
    );
    package.set("content.xml", content.into_bytes());
    let document = TextDocument::open(
        &package.write().expect("the package writes"),
        &Limits::default(),
    )
    .expect("the document opens");
    let sheet = document.style_sheet();
    assert!(sheet.table_fills_width("Wide"));
    assert!(sheet.table_fills_width("Child"), "inherited");
    assert!(!sheet.table_fills_width("Narrow"));
}

#[test]
fn pictures_load_from_their_part_or_show_a_placeholder() {
    let bytes = fixture("libreoffice-picture.odt");
    let document = TextDocument::open(&bytes, &Limits::default()).expect("the document opens");
    let blocks = document
        .blocks(&Limits::default())
        .expect("its blocks read");
    let placeholder = larder_odf::render_html(&document, &blocks).expect("HTML");
    assert!(placeholder.contains("[Picture]"), "{placeholder}");
    assert!(!placeholder.contains("<img"), "{placeholder}");

    let links = larder_odf::PictureLinks {
        base: Some("/pictures?a=1&part=".to_owned()),
        local: std::collections::HashMap::new(),
    };
    let html = larder_odf::render_html_with(&document, &blocks, &links).expect("HTML");
    assert!(
        html.contains(
            r#"<img class="odt-picture" contenteditable="false" src="/pictures?a=1&amp;part=Pictures/100000000000002800000014E8C38C47.png" alt="A blue box" style="width:1.6665in;">"#
        ),
        "{html}"
    );

    // A picture not saved yet shows from where the page keeps it.
    let mut local = links;
    local.local.insert(
        "Pictures/100000000000002800000014E8C38C47.png".to_owned(),
        "blob:x".to_owned(),
    );
    let html = larder_odf::render_html_with(&document, &blocks, &local).expect("HTML");
    assert!(html.contains(r#"src="blob:x""#), "{html}");
}

#[test]
fn only_raster_pictures_inside_the_package_load() {
    let frame = |href: &str| {
        format!(
            r#"<office:body><office:text><text:p><draw:frame xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:xlink="http://www.w3.org/1999/xlink"><draw:image xlink:href="{href}"/></draw:frame></text:p></office:text></office:body>"#
        )
    };
    let links = larder_odf::PictureLinks {
        base: Some("/p?part=".to_owned()),
        local: std::collections::HashMap::new(),
    };
    for href in [
        "https://example.com/a.png",
        "../a.png",
        "Pictures/missing.png",
        "Pictures/a.svg",
        "Pictures/a b.png",
    ] {
        let document = with_body(&frame(href));
        let blocks = document.blocks(&Limits::default()).expect("blocks");
        let html = larder_odf::render_html_with(&document, &blocks, &links).expect("HTML");
        assert!(!html.contains("<img"), "{href}: {html}");
        assert!(html.contains("[Picture]"), "{href}: {html}");
    }
}

#[test]
fn picture_parts_and_types_are_checked() {
    use larder_odf::is_picture_part;
    use larder_odf::picture_type;

    assert!(is_picture_part("Pictures/a-1_b.PNG"));
    assert!(is_picture_part("media/image1.jpeg"));
    for bad in [
        "",
        "/Pictures/a.png",
        "Pictures/../content.png",
        "Pictures//a.png",
        "Pictures/a.png?x",
        "Pictures/a.svg",
        "Pictures/a",
        "content.xml",
    ] {
        assert!(!is_picture_part(bad), "{bad}");
    }
    assert_eq!(picture_type(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
    assert_eq!(picture_type(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
    assert_eq!(picture_type(b"GIF89a"), Some("image/gif"));
    assert_eq!(picture_type(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
    assert_eq!(picture_type(b"<svg xmlns="), None);
    assert_eq!(picture_type(b"<html>"), None);
}

#[test]
fn a_frame_shows_the_first_of_its_pictures_that_loads() {
    let png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut package = Package::read(&fixture("libreoffice-text.odt"), &Limits::default())
        .expect("the sample reads");
    package.set("Pictures/a.svg", b"<svg/>".to_vec());
    package.set("Pictures/a.png", png.clone());
    package.set("Pictures/page.png", png);
    let frame = |images: &str| format!(r#"<draw:frame svg:width="2cm">{images}</draw:frame>"#);
    let body = format!(
        r#"<text:p>{}</text:p>{}"#,
        frame(
            r#"<draw:image xlink:href="Pictures/a.svg"/><draw:image xlink:href="Pictures/a.png"/>"#
        ),
        // Anchored to the page, outside any paragraph.
        frame(r#"<draw:image xlink:href="Pictures/page.png"/>"#),
    );
    let content = content_with_body(&body).replacen(
        "office:version",
        r#"xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" office:version"#,
        1,
    );
    package.set("content.xml", content.into_bytes());
    let document = TextDocument::open(
        &package.write().expect("the package writes"),
        &Limits::default(),
    )
    .expect("the document opens");
    let blocks = document.blocks(&Limits::default()).expect("blocks");
    let links = larder_odf::PictureLinks {
        base: Some("/p?part=".to_owned()),
        local: std::collections::HashMap::from([(
            "Pictures/page.png".to_owned(),
            "javascript:no".to_owned(),
        )]),
    };
    let html = larder_odf::render_html_with(&document, &blocks, &links).expect("HTML");
    assert!(html.contains(r#"src="/p?part=Pictures/a.png""#), "{html}");
    assert!(!html.contains("a.svg"), "{html}");
    // Only blob: URLs stand in for a part.
    assert!(
        html.contains(r#"src="/p?part=Pictures/page.png""#),
        "{html}"
    );
    assert!(!html.contains("javascript"), "{html}");
}

#[test]
fn picture_sizes_are_read_from_their_headers() {
    use larder_odf::picture_size;

    let sized = |width, height| Some(larder_odf::PictureSize { width, height });

    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend(40_u32.to_be_bytes());
    png.extend(20_u32.to_be_bytes());
    assert_eq!(picture_size(&png), sized(40, 20));
    let mut gif = b"GIF89a".to_vec();
    gif.extend([3, 1, 2, 0]);
    assert_eq!(picture_size(&gif), sized(259, 2));
    let mut bmp = b"BM".to_vec();
    bmp.resize(18, 0);
    bmp.extend(7_i32.to_le_bytes());
    bmp.extend((-5_i32).to_le_bytes());
    assert_eq!(picture_size(&bmp), sized(7, 5), "rows top down");
    // A JPEG with an APP0 segment, then padding, then its frame.
    let mut jpeg = vec![
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0, 0, 0xff, 0xff, 0xc2, 0x00, 0x11, 8,
    ];
    jpeg.extend(300_u16.to_be_bytes());
    jpeg.extend(640_u16.to_be_bytes());
    assert_eq!(picture_size(&jpeg), sized(640, 300));
    assert_eq!(
        picture_size(&[0xff, 0xd8, 0xff, 0xda]),
        None,
        "data before a frame"
    );
    let webp = |kind: &[u8], body: &[u8]| {
        let mut bytes = b"RIFF\0\0\0\0WEBP".to_vec();
        bytes.extend(kind);
        bytes.extend([0; 4]);
        bytes.extend(body);
        bytes
    };
    assert_eq!(
        picture_size(&webp(b"VP8 ", &[0, 0, 0, 0x9d, 0x01, 0x2a, 100, 0, 50, 0])),
        sized(100, 50)
    );
    // Lossless: 14 bits each, less one.
    let bits: u32 = 99 | (49 << 14);
    let mut lossless = vec![0x2f];
    lossless.extend(bits.to_le_bytes());
    assert_eq!(picture_size(&webp(b"VP8L", &lossless)), sized(100, 50));
    assert_eq!(
        picture_size(&webp(b"VP8X", &[0, 0, 0, 0, 99, 0, 0, 49, 0, 0])),
        sized(100, 50)
    );
    assert_eq!(picture_size(b"\x89PNG\r\n\x1a\n"), None, "cut short");
}

#[test]
fn turned_and_unusual_picture_headers_are_read() {
    use larder_odf::picture_size;

    let sized = |width, height| Some(larder_odf::PictureSize { width, height });
    // An OS/2 BMP: a 12-byte header with 16-bit sides.
    let mut bmp = b"BM".to_vec();
    bmp.resize(14, 0);
    bmp.extend(12_u32.to_le_bytes());
    bmp.extend(7_u16.to_le_bytes());
    bmp.extend(5_u16.to_le_bytes());
    bmp.extend([1, 0, 24, 0]);
    assert_eq!(picture_size(&bmp), sized(7, 5));

    // A JPEG whose Exif orientation turns it: its sides swap.
    let jpeg = |exif: &[u8]| {
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xe1];
        let length = u16::try_from(exif.len() + 2).expect("short");
        bytes.extend(length.to_be_bytes());
        bytes.extend(exif);
        bytes.extend([0xff, 0xc0, 0x00, 0x11, 8]);
        bytes.extend(300_u16.to_be_bytes());
        bytes.extend(640_u16.to_be_bytes());
        bytes
    };
    let exif = |big: bool, orientation: u16| {
        let two = |value: u16| {
            if big {
                value.to_be_bytes()
            } else {
                value.to_le_bytes()
            }
        };
        let four = |value: u32| {
            if big {
                value.to_be_bytes()
            } else {
                value.to_le_bytes()
            }
        };
        let mut bytes = b"Exif\0\0".to_vec();
        bytes.extend(if big { b"MM" } else { b"II" });
        bytes.extend(two(42));
        bytes.extend(four(8));
        bytes.extend(two(1));
        bytes.extend(two(0x0112));
        bytes.extend(two(3));
        bytes.extend(four(1));
        bytes.extend(two(orientation));
        bytes.extend([0, 0]);
        bytes
    };
    assert_eq!(picture_size(&jpeg(&exif(false, 6))), sized(300, 640));
    assert_eq!(picture_size(&jpeg(&exif(true, 8))), sized(300, 640));
    assert_eq!(
        picture_size(&jpeg(&exif(true, 3))),
        sized(640, 300),
        "upside down"
    );
    assert_eq!(picture_size(&jpeg(b"Exif\0\0junk")), sized(640, 300));

    // Hostile or cut short: no size, and no panic.
    let whole = jpeg(&exif(false, 1));
    for end in 0..whole.len() {
        assert_eq!(picture_size(&whole[..end]), None, "cut at {end}");
    }
    let mut past_the_end = vec![0xff, 0xd8, 0xff, 0xe0, 0xff, 0xff];
    assert_eq!(picture_size(&past_the_end), None);
    past_the_end.extend([0xff; 64]);
    assert_eq!(picture_size(&past_the_end), None, "fill to the end");
    assert_eq!(
        picture_size(&[0xff, 0xd8, 0xff, 0xe0, 0, 0]),
        None,
        "an empty length"
    );
    assert_eq!(picture_size(b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\0\0"), None);
    assert_eq!(picture_size(b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2f"), None);
}
