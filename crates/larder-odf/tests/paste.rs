//! Formatted paste: HTML cleaned into paragraphs (D-083).

use larder_odf::Align;
use larder_odf::Editor;
use larder_odf::ListKind;
use larder_odf::ParagraphKind;
use larder_odf::PasteNode;
use larder_odf::PastedParagraph;
use larder_odf::Position;
use larder_odf::Selection;
use larder_odf::TextPosition;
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

fn listed(kind: ListKind, level: usize) -> Option<larder_odf::PastedList> {
    Some(larder_odf::PastedList { kind, level })
}

fn body(children: Vec<PasteNode>) -> PasteNode {
    element("body", &[], children)
}

/// Each paragraph's text.
fn texts(paragraphs: &[PastedParagraph]) -> Vec<String> {
    paragraphs
        .iter()
        .map(|paragraph| paragraph.runs.iter().map(|run| run.text.as_str()).collect())
        .collect()
}

#[test]
fn paragraphs_headings_and_white_space() {
    let pasted = pasted_paragraphs(&body(vec![
        text("\n  "),
        element("h2", &[], vec![text("  A   title ")]),
        element(
            "p",
            &[("style", "text-align: center")],
            vec![
                text("one\n two"),
                element("br", &[], vec![]),
                text("  three  "),
            ],
        ),
        element("p", &[], vec![]),
        element("pre", &[], vec![text("a  b\n  c")]),
        element("script", &[], vec![text("alert(1)")]),
        element("style", &[], vec![text("p { color: red }")]),
        element("div", &[], vec![text("last")]),
    ]));
    assert_eq!(
        texts(&pasted),
        ["A title", "one two\nthree", "", "a  b\n  c", "last"]
    );
    assert_eq!(pasted[0].kind, ParagraphKind::Heading(2));
    assert_eq!(pasted[1].align, Some(Align::Center));
    assert_eq!(pasted[3].kind, ParagraphKind::Code);
}

#[test]
fn formatting_comes_from_tags_and_styles() {
    // Google Docs wraps everything in a bold element that its style makes
    // normal.
    let pasted = pasted_paragraphs(&body(vec![element(
        "b",
        &[
            ("style", "font-weight:normal;"),
            ("id", "docs-internal-guid-1"),
        ],
        vec![element(
            "p",
            &[],
            vec![
                element(
                    "span",
                    &[(
                        "style",
                        "font-weight:700;color:rgb(255, 0, 0);font-size:16px;font-family:'Open Sans',sans-serif",
                    )],
                    vec![text("Bold")],
                ),
                element(
                    "span",
                    &[("style", "background-color:transparent")],
                    vec![text(" plain ")],
                ),
                element("i", &[], vec![element("u", &[], vec![text("both")])]),
                element("sup", &[], vec![text("2")]),
                element(
                    "span",
                    &[("style", "color: windowtext; background: #ff0")],
                    vec![text("lit")],
                ),
            ],
        )],
    )]));
    let runs = &pasted[0].runs;
    assert_eq!(runs[0].text, "Bold");
    assert_eq!(runs[0].format.bold, Some(true));
    assert_eq!(runs[0].format.color.as_deref(), Some("#ff0000"));
    assert_eq!(runs[0].format.font_size.as_deref(), Some("12pt"));
    assert_eq!(runs[0].format.font_family.as_deref(), Some("Open Sans"));
    assert_eq!(runs[1].text, " plain ");
    assert_eq!(runs[1].format.bold, Some(false), "the wrapper's style wins");
    assert_eq!(runs[1].format.highlight, None);
    assert_eq!(
        (runs[2].format.italic, runs[2].format.underline),
        (Some(true), Some(true))
    );
    assert_eq!(runs[3].format.position, Some(TextPosition::Super));
    assert_eq!(runs[4].format.color, None);
    assert_eq!(runs[4].format.highlight.as_deref(), Some("#ffff00"));
}

#[test]
fn only_safe_links_are_kept() {
    let pasted = pasted_paragraphs(&body(vec![element(
        "p",
        &[],
        vec![
            element(
                "a",
                &[("href", " https://example.com/a ")],
                vec![text("good")],
            ),
            text(" "),
            element("a", &[("href", "javascript:alert(1)")], vec![text("bad")]),
        ],
    )]));
    let runs = &pasted[0].runs;
    assert_eq!(runs[0].link.as_deref(), Some("https://example.com/a"));
    assert_eq!(
        runs.last().map(|run| (run.text.as_str(), run.link.clone())),
        Some((" bad", None))
    );
}

#[test]
fn lists_nest_and_words_lists_are_read() {
    let item = |words: &str, inner: Vec<PasteNode>| {
        let mut children = vec![text(words)];
        children.extend(inner);
        element("li", &[], children)
    };
    let pasted = pasted_paragraphs(&body(vec![
        element(
            "ol",
            &[],
            vec![item(
                "one",
                vec![element("ul", &[], vec![item("inner", vec![])])],
            )],
        ),
        element(
            "p",
            &[
                ("class", "MsoListParagraph"),
                ("style", "mso-list:l0 level2 lfo1"),
            ],
            vec![
                element("span", &[("style", "mso-list:Ignore")], vec![text("·  ")]),
                text("Word item"),
            ],
        ),
    ]));
    assert_eq!(texts(&pasted), ["one", "inner", "Word item"]);
    assert_eq!(pasted[0].list, listed(ListKind::Numbered, 1));
    assert_eq!(pasted[1].list, listed(ListKind::Bulleted, 2));
    assert_eq!(pasted[2].list, listed(ListKind::Bulleted, 2));
}

#[test]
fn deep_or_huge_pastes_are_cut() {
    let mut node = text("deep");
    for _ in 0..5_000 {
        node = element("span", &[], vec![node]);
    }
    let pasted = pasted_paragraphs(&body(vec![element("p", &[], vec![text("top"), node])]));
    assert_eq!(texts(&pasted), ["top"], "past the depth, nothing");

    let many: Vec<PasteNode> = (0..20_000)
        .map(|_| element("p", &[], vec![text("x")]))
        .collect();
    assert_eq!(
        pasted_paragraphs(&body(many)).len(),
        larder_odf::MAX_PASTED_PARAGRAPHS
    );
}

#[test]
fn pasted_paragraphs_go_in_as_one_step() {
    let mut editor = Editor::blank();
    editor.insert_text(Selection::caret(Position::new(0, 0)), "abcd", None);
    editor.break_undo();
    let pasted = pasted_paragraphs(&body(vec![
        element("h1", &[], vec![element("b", &[], vec![text("Head")])]),
        element("ul", &[], vec![element("li", &[], vec![text("item")])]),
        element(
            "p",
            &[],
            vec![element(
                "a",
                &[("href", "https://example.com")],
                vec![text("link")],
            )],
        ),
    ]));
    let caret = editor.insert_pasted(Selection::caret(Position::new(0, 2)), &pasted);
    let texts: Vec<String> = (0..editor.paragraph_count())
        .map(|index| editor.paragraph_text(index))
        .collect();
    assert_eq!(texts, ["abHead", "item", "linkcd"]);
    assert_eq!(caret, Position::new(2, 4));
    let at = |paragraph, offset| Selection::caret(Position::new(paragraph, offset));
    assert_eq!(
        editor.paragraph_kind(at(0, 0)),
        Some(ParagraphKind::Normal),
        "the first joins the paragraph there"
    );
    assert_eq!(
        editor
            .format_at(Selection {
                anchor: Position::new(0, 2),
                focus: Position::new(0, 6),
            })
            .bold,
        Some(true)
    );
    assert_eq!(editor.list_at(at(1, 0)), Some(ListKind::Bulleted));
    assert_eq!(
        editor
            .link_at(Selection {
                anchor: Position::new(2, 0),
                focus: Position::new(2, 4),
            })
            .as_deref(),
        Some("https://example.com")
    );
    editor.undo(Selection::caret(caret)).expect("one step");
    assert_eq!(editor.paragraph_count(), 1);
    assert_eq!(editor.paragraph_text(0), "abcd");
}

#[test]
fn a_paste_into_an_empty_paragraph_shapes_it() {
    let mut editor = Editor::blank();
    let pasted = pasted_paragraphs(&body(vec![element("h3", &[], vec![text("Title")])]));
    editor.insert_pasted(Selection::caret(Position::new(0, 0)), &pasted);
    assert_eq!(
        editor.paragraph_kind(Selection::caret(Position::new(0, 0))),
        Some(ParagraphKind::Heading(3))
    );
}

#[test]
fn breaks_and_white_space_as_browsers_show_them() {
    let br = || element("br", &[], vec![]);
    let pasted = pasted_paragraphs(&body(vec![
        element("p", &[], vec![br()]),
        element("p", &[], vec![text("b"), br()]),
        element("p", &[], vec![text("c"), br(), br()]),
        element(
            "p",
            &[],
            vec![element("br", &[("class", "odt-fill")], vec![])],
        ),
        element("pre", &[], vec![text("code\n")]),
        element(
            "p",
            &[],
            vec![element(
                "span",
                &[("style", "white-space:pre-wrap")],
                vec![text("a\t  b")],
            )],
        ),
        element(
            "pre",
            &[("style", "background-color:#1e1e1e")],
            vec![text("dark")],
        ),
    ]));
    assert_eq!(
        texts(&pasted),
        ["", "b", "c\n", "", "code", "a\t  b", "dark"]
    );
    assert_eq!(
        pasted[6].runs[0].format.highlight, None,
        "a block's background"
    );
}

#[test]
fn colours_that_show_nothing_are_dropped() {
    let pasted = pasted_paragraphs(&body(vec![element(
        "p",
        &[],
        vec![element(
            "span",
            &[("style", "background-color: rgb(255 0 0 / 0%); color: #0a0")],
            vec![text("x")],
        )],
    )]));
    assert_eq!(pasted[0].runs[0].format.highlight, None);
    assert_eq!(pasted[0].runs[0].format.color.as_deref(), Some("#00aa00"));
}

#[test]
fn text_past_the_limit_is_left_out() {
    let long = "x".repeat(larder_odf::MAX_PASTED_BYTES + 10);
    let pasted = pasted_paragraphs(&body(vec![
        element("p", &[], vec![text(&long)]),
        element("p", &[], vec![text("after")]),
    ]));
    assert_eq!(texts(&pasted), ["x".repeat(larder_odf::MAX_PASTED_BYTES)]);
    let breaks: Vec<PasteNode> = (0..20_000)
        .flat_map(|_| [text("y"), element("br", &[], vec![])])
        .collect();
    let pasted = pasted_paragraphs(&body(vec![element("p", &[], breaks)]));
    assert!(pasted[0].runs[0].text.matches('\n').count() <= larder_odf::MAX_PASTED_PARAGRAPHS);
}

/// The text, list kind and level of each paragraph of `editor`.
fn listing(editor: &Editor) -> Vec<(String, Option<ListKind>)> {
    (0..editor.paragraph_count())
        .map(|index| {
            let here = Selection::caret(Position::new(index, 0));
            (editor.paragraph_text(index), editor.list_at(here))
        })
        .collect()
}

fn item(words: &str, inner: Vec<PasteNode>) -> PasteNode {
    let mut children = vec![text(words)];
    children.extend(inner);
    element("li", &[], children)
}

#[test]
fn pasted_lists_end_and_nest_where_they_did() {
    let mut editor = Editor::blank();
    let pasted = pasted_paragraphs(&body(vec![
        element(
            "ol",
            &[],
            vec![
                item("one", vec![element("ul", &[], vec![item("inner", vec![])])]),
                item("two", vec![]),
            ],
        ),
        element("p", &[], vec![text("after")]),
    ]));
    editor.insert_pasted(Selection::caret(Position::new(0, 0)), &pasted);
    assert_eq!(
        listing(&editor),
        [
            ("one".to_owned(), Some(ListKind::Numbered)),
            ("inner".to_owned(), Some(ListKind::Bulleted)),
            ("two".to_owned(), Some(ListKind::Numbered)),
            ("after".to_owned(), None),
        ]
    );
    let saved = editor.to_bytes().expect("it saves");
    let again = Editor::open(&saved, &larder_odf::Limits::default()).expect("it opens");
    assert_eq!(listing(&again), listing(&editor));
    // "inner" is nested in "one": two lists deep.
    let content = String::from_utf8(
        larder_odf::Package::read(&saved, &larder_odf::Limits::default())
            .expect("reads")
            .get("content.xml")
            .expect("content")
            .to_vec(),
    )
    .expect("UTF-8");
    let inner = content.find("inner").expect("inner is there");
    let opened = content[..inner].matches("<text:list ").count()
        + content[..inner].matches("<text:list>").count();
    let closed = content[..inner].matches("</text:list>").count();
    assert_eq!(opened - closed, 2, "{content}");
}

#[test]
fn a_list_pasted_into_another_kind_leaves_it_be() {
    let mut editor = Editor::blank();
    let here = Selection::caret(Position::new(0, 0));
    editor.insert_text(here, "mine", None);
    editor.toggle_list(here, ListKind::Bulleted);
    let at = editor.split(Selection::caret(Position::new(0, 4)));
    let pasted = pasted_paragraphs(&body(vec![element(
        "ol",
        &[],
        vec![item("n1", vec![]), item("n2", vec![])],
    )]));
    editor.insert_pasted(Selection::caret(at), &pasted);
    assert_eq!(
        listing(&editor),
        [
            ("mine".to_owned(), Some(ListKind::Bulleted)),
            ("n1".to_owned(), Some(ListKind::Numbered)),
            ("n2".to_owned(), Some(ListKind::Numbered)),
        ]
    );
}

#[test]
fn plain_paragraphs_pasted_into_a_list_stay_in_it() {
    let mut editor = Editor::blank();
    let here = Selection::caret(Position::new(0, 0));
    editor.insert_text(here, "item", None);
    editor.toggle_list(here, ListKind::Bulleted);
    let pasted = pasted_paragraphs(&body(vec![
        element("p", &[], vec![text("a")]),
        element("p", &[], vec![text("b")]),
    ]));
    editor.insert_pasted(Selection::caret(Position::new(0, 4)), &pasted);
    assert_eq!(
        listing(&editor),
        [
            ("itema".to_owned(), Some(ListKind::Bulleted)),
            ("b".to_owned(), Some(ListKind::Bulleted)),
        ]
    );
}

#[test]
fn each_pasted_run_keeps_only_its_own_formatting() {
    let mut editor = Editor::blank();
    let pasted = pasted_paragraphs(&body(vec![element(
        "p",
        &[],
        vec![
            element("b", &[], vec![text("Bold")]),
            text(" plain "),
            element("a", &[("href", "https://example.com")], vec![text("link")]),
            text(" after"),
        ],
    )]));
    editor.insert_pasted(Selection::caret(Position::new(0, 0)), &pasted);
    let range = |from, to| Selection {
        anchor: Position::new(0, from),
        focus: Position::new(0, to),
    };
    assert_eq!(editor.paragraph_text(0), "Bold plain link after");
    assert_eq!(editor.format_at(range(0, 4)).bold, Some(true));
    assert_ne!(
        editor.format_at(range(5, 10)).bold,
        Some(true),
        "not the run before's"
    );
    assert_eq!(editor.link_at(range(16, 21)), None, "not the link before");
}

#[test]
fn alignment_ends_with_the_paragraph_that_had_it() {
    let mut editor = Editor::blank();
    let pasted = pasted_paragraphs(&body(vec![
        element("p", &[], vec![text("Plain first")]),
        element(
            "p",
            &[("style", "text-align: center")],
            vec![text("Centred")],
        ),
        element("p", &[], vec![text("Plain after")]),
        element("ul", &[], vec![element("li", &[], vec![text("A list")])]),
    ]));
    editor.insert_pasted(Selection::caret(Position::new(0, 0)), &pasted);
    let align = |index| editor.align_at(Selection::caret(Position::new(index, 0)));
    assert_eq!(align(1), Some(Align::Center));
    for index in [0, 2, 3] {
        assert!(
            matches!(align(index), None | Some(Align::Start)),
            "paragraph {index}: {:?}",
            align(index)
        );
    }
}

#[test]
fn pasted_paragraphs_keep_the_alignment_where_they_go() {
    let mut editor = Editor::blank();
    let start = Selection::caret(Position::new(0, 0));
    editor.set_align(start, Align::Right);
    let pasted = pasted_paragraphs(&body(vec![
        element("p", &[], vec![text("First")]),
        element(
            "p",
            &[("style", "text-align: center")],
            vec![text("Centred")],
        ),
        element("p", &[], vec![text("After it")]),
    ]));
    editor.insert_pasted(start, &pasted);
    let align = |index| editor.align_at(Selection::caret(Position::new(index, 0)));
    assert_eq!(align(0), Some(Align::Right), "where it went");
    assert_eq!(align(1), Some(Align::Center));
    assert_eq!(align(2), Some(Align::Right), "back to where it went");
}
