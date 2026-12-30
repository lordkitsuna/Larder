//! Documents saved as Markdown and as a web page (D-084).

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

/// A document whose `office:text` holds `body`.
fn with_body(body: &str) -> Editor {
    let content = format!(
        concat!(
            r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" "#,
            r#"xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" "#,
            r#"xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" "#,
            r#"office:version="1.3">"#,
            "<office:body><office:text>{}</office:text></office:body></office:document-content>"
        ),
        body
    );
    let mut package = larder_odf::Package::new("application/vnd.oasis.opendocument.text");
    package.set("content.xml", content.into_bytes());
    let bytes = package.write().expect("the package writes");
    Editor::open(&bytes, &Limits::default()).expect("the document opens")
}

fn markdown(editor: &Editor) -> String {
    editor.to_markdown().expect("within the limit")
}

fn fixture() -> Editor {
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/libreoffice-picture.odt"
    ))
    .expect("the fixture reads");
    Editor::open(&bytes, &Limits::default()).expect("it opens")
}

#[test]
fn markdown_carries_structure_and_emphasis() {
    let editor = document(vec![
        element("h2", &[], vec![text("Plan")]),
        element(
            "p",
            &[],
            vec![
                element("b", &[], vec![text("Bold")]),
                text(" and "),
                element("i", &[], vec![text("italic ")]),
                text("with a "),
                element(
                    "a",
                    &[("href", "https://example.com/a b")],
                    vec![text("link")],
                ),
                text("."),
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
        element("blockquote", &[], vec![text("Quoted")]),
        element("pre", &[], vec![text("let a = 1;\nlet b = 2;")]),
        element("p", &[], vec![text("1. not a list, *not* bold")]),
    ]);
    let markdown = markdown(&editor);
    assert_eq!(
        markdown,
        concat!(
            "## Plan\n\n",
            "**Bold** and *italic* with a [link](https://example.com/a%20b).\n\n",
            "1. one\n\n",
            "   - inner\n\n",
            "2. two\n\n",
            "> Quoted\n\n",
            "```\nlet a = 1;\nlet b = 2;\n```\n\n",
            "1\\. not a list, \\*not\\* bold\n",
        ),
        "{markdown}"
    );
}

#[test]
fn markdown_line_starts_never_read_as_marks() {
    let editor = document(vec![
        element(
            "p",
            &[("style", "white-space: pre-wrap")],
            vec![text("\tIndented")],
        ),
        element(
            "p",
            &[],
            vec![
                text("Shopping"),
                element("br", &[], vec![]),
                text("- milk"),
                element("br", &[], vec![]),
                text("---"),
            ],
        ),
        element("blockquote", &[], vec![text("2) quoted")]),
        element(
            "p",
            &[],
            vec![
                text("Look!"),
                element(
                    "a",
                    &[("href", "https://example.com/?a|b")],
                    vec![text("here")],
                ),
                text(" &copy; & co"),
            ],
        ),
    ]);
    let markdown = markdown(&editor);
    assert_eq!(
        markdown,
        concat!(
            "Indented\n\n",
            "Shopping\\\n\\- milk\\\n\\---\n\n",
            "> 2\\) quoted\n\n",
            "Look\\![here](https://example.com/?a%7Cb) \\&copy; & co\n",
        ),
        "{markdown}"
    );
}

#[test]
fn markdown_emphasis_falls_back_to_html_where_marks_would_not_read() {
    let editor = document(vec![element(
        "p",
        &[],
        vec![
            text("a"),
            element("b", &[], vec![text("(b)")]),
            text("c "),
            element("b", &[], vec![text("x")]),
            element("b", &[], vec![element("i", &[], vec![text("y")])]),
            text(" "),
            element(
                "b",
                &[],
                vec![text("two"), element("br", &[], vec![]), text("lines")],
            ),
        ],
    )]);
    let markdown = markdown(&editor);
    assert_eq!(
        markdown,
        "a<strong>(b)</strong>c **x**<strong><em>y</em></strong> <strong>two\\\nlines</strong>\n",
        "{markdown}"
    );
}

#[test]
fn markdown_list_items_keep_their_markers_and_indents() {
    let mut items: Vec<PasteNode> = (1..100)
        .map(|n| item(&format!("item {n}"), vec![]))
        .collect();
    items.push(item(
        "hundredth",
        vec![element("ul", &[], vec![item("under it", vec![])])],
    ));
    let markdown = markdown(&document(vec![element("ol", &[], items)]));
    assert!(markdown.starts_with("1. item 1\n\n"), "{markdown}");
    assert!(
        markdown.ends_with("100. hundredth\n\n     - under it\n"),
        "{markdown}"
    );
}

#[test]
fn markdown_items_that_start_with_a_list_or_hold_a_table() {
    let editor = with_body(concat!(
        "<text:list><text:list-header><text:p>Header</text:p></text:list-header>",
        "<text:list-item><text:list><text:list-item><text:p>deep at once</text:p>",
        "</text:list-item></text:list></text:list-item>",
        "<text:list-item><text:p>with a table</text:p><table:table><table:table-row>",
        "<table:table-cell><text:p>cell</text:p></table:table-cell></table:table-row>",
        "</table:table></text:list-item>",
        "<text:list-item><text:p></text:p></text:list-item></text:list>",
        "<text:p>After</text:p>",
    ));
    let markdown = markdown(&editor);
    assert_eq!(
        markdown,
        concat!(
            "Header\n\n",
            "- - deep at once\n\n",
            "- with a table\n\n",
            "  | cell |\n  | --- |\n\n",
            "After\n",
        ),
        "{markdown}"
    );
}

#[test]
fn markdown_tables_are_pipe_tables_when_plain() {
    let mut editor = Editor::blank();
    let caret = editor.insert_table(Selection::caret(Position::new(0, 0)), 2, 2);
    let _ = editor.insert_text(Selection::caret(caret), "a|b", None);
    let markdown = markdown(&editor);
    assert!(
        markdown.starts_with("| a\\|b |  |\n| --- | --- |\n|  |  |"),
        "{markdown}"
    );
}

#[test]
fn markdown_past_its_limit_is_refused() {
    let mut editor = Editor::blank();
    let words = "word ".repeat(larder_odf::MAX_MARKDOWN / 5 + 1);
    let _ = editor.insert_text(Selection::caret(Position::new(0, 0)), &words, None);
    assert_eq!(editor.to_markdown(), None);
}

#[test]
fn markdown_of_a_document_from_libreoffice() {
    assert_eq!(
        markdown(&fixture()),
        "Before the picture.\n\n\\[Picture\\]\n\nAfter the picture.\n"
    );
}

#[test]
fn web_pages_stand_alone_with_their_pictures() {
    let page = fixture().to_web_page("A <title>").expect("it fits");
    assert!(page.starts_with("<!DOCTYPE html>"), "{page}");
    assert!(page.contains("<title>A &lt;title&gt;</title>"), "{page}");
    assert!(
        page.contains(r#"src="data:image/png;base64,iVBORw0KGgo"#),
        "{page}"
    );
    assert!(!page.contains("data:image/larder-"), "{page}");
    assert!(page.contains("Before the picture."), "{page}");
}
