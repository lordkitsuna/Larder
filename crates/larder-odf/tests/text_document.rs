//! A text document from LibreOffice, read as the editor will see it.

use larder_odf::Limits;
use larder_odf::OdfError;
use larder_odf::Package;
use larder_odf::Run;
use larder_odf::TextBudget;
use larder_odf::TextDocument;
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
