//! The editor's operations, each checked in the file it saves.

use larder_odf::Align;
use larder_odf::ChangeKind;
use larder_odf::Editor;
use larder_odf::Limits;
use larder_odf::ListKind;
use larder_odf::ParagraphKind;
use larder_odf::Position;
use larder_odf::Selection;
use larder_odf::TableChange;
use larder_odf::TextProperties;

fn at(paragraph: usize, offset: usize) -> Selection {
    Selection::caret(Position::new(paragraph, offset))
}

fn range(from: (usize, usize), to: (usize, usize)) -> Selection {
    Selection {
        anchor: Position::new(from.0, from.1),
        focus: Position::new(to.0, to.1),
    }
}

/// Every paragraph's text.
fn texts(editor: &Editor) -> Vec<String> {
    (0..editor.paragraph_count())
        .map(|index| editor.paragraph_text(index))
        .collect()
}

/// `editor` saved and opened again.
fn reopened(editor: &Editor) -> Editor {
    let bytes = editor.to_bytes().expect("the document saves");
    Editor::open(&bytes, &Limits::default()).expect("the saved document opens")
}

/// A blank document holding `lines`, one paragraph each.
fn with_lines(lines: &[&str]) -> Editor {
    let mut editor = Editor::blank();
    let mut caret = Position::new(0, 0);
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            caret = editor.split(Selection::caret(caret));
        }
        caret = editor.insert_text(Selection::caret(caret), line, None);
    }
    editor.break_undo();
    editor
}

fn bold(properties: &TextProperties) -> Option<bool> {
    properties.bold
}

fn set_bold(properties: &mut TextProperties, on: bool) {
    properties.bold = Some(on);
}

#[test]
fn typing_and_enter_make_paragraphs_that_save() {
    let editor = with_lines(&["First line", "Second", ""]);
    assert_eq!(texts(&editor), ["First line", "Second", ""]);
    assert!(editor.is_changed());
    assert_eq!(texts(&reopened(&editor)), ["First line", "Second", ""]);
}

#[test]
fn enter_splits_and_backspace_joins() {
    let mut editor = with_lines(&["HelloWorld"]);
    let caret = editor.split(at(0, 5));
    assert_eq!(caret, Position::new(1, 0));
    assert_eq!(texts(&editor), ["Hello", "World"]);
    // Backspace at the start of the second paragraph joins them.
    let joined = editor.delete(editor.before(caret), ChangeKind::Deleting);
    assert_eq!(joined, Position::new(0, 5));
    assert_eq!(texts(&editor), ["HelloWorld"]);
    // Delete at the end of the last paragraph does nothing.
    let end = editor.delete(editor.after(at(0, 10).focus), ChangeKind::Deleting);
    assert_eq!(end, Position::new(0, 10));
    assert_eq!(texts(&reopened(&editor)), ["HelloWorld"]);
}

#[test]
fn deleting_across_paragraphs_joins_the_ends() {
    let mut editor = with_lines(&["one two", "three", "four five"]);
    let caret = editor.delete(range((2, 5), (0, 4)), ChangeKind::Other);
    assert_eq!(caret, Position::new(0, 4));
    assert_eq!(texts(&reopened(&editor)), ["one five"]);
}

#[test]
fn characters_outside_the_bmp_go_whole() {
    let mut editor = with_lines(&["a😀b"]);
    assert_eq!(editor.paragraph_len(0), 4, "the emoji takes two units");
    let caret = editor.delete(editor.before(Position::new(0, 3)), ChangeKind::Deleting);
    assert_eq!(caret, Position::new(0, 1));
    assert_eq!(texts(&editor), ["ab"]);
    // A position inside the pair moves out of it.
    let mut editor = with_lines(&["😀"]);
    let caret = editor.insert_text(at(0, 1), "x", None);
    assert_eq!(texts(&editor), ["x😀"]);
    assert_eq!(caret, Position::new(0, 1));
}

#[test]
fn bold_toggles_over_a_selection_and_typing_follows_it() {
    let mut editor = with_lines(&["plain bold plain"]);
    let words = range((0, 6), (0, 10));
    let change = editor.toggle(words, bold, set_bold);
    assert_eq!(change.bold, Some(true));
    assert_eq!(editor.format_at(words).bold, Some(true));
    assert_ne!(editor.format_at(at(0, 3)).bold, Some(true));
    // Typing at the end of the bold word is bold too.
    let caret = editor.insert_text(at(0, 10), "er", None);
    assert_eq!(editor.format_at(Selection::caret(caret)).bold, Some(true));
    let saved = reopened(&editor);
    assert_eq!(texts(&saved), ["plain bolder plain"]);
    assert_eq!(saved.format_at(range((0, 6), (0, 12))).bold, Some(true));
    let html = saved.html().expect("the HTML fits");
    assert!(html.contains("font-weight:bold"), "{html}");
    // All of it bold: the toggle takes it off.
    let mut saved = saved;
    saved.toggle(range((0, 6), (0, 12)), bold, set_bold);
    assert_ne!(saved.format_at(range((0, 6), (0, 12))).bold, Some(true));
}

#[test]
fn a_format_chosen_at_the_caret_applies_to_what_is_typed() {
    let mut editor = with_lines(&["ab"]);
    let italic = TextProperties {
        italic: Some(true),
        ..TextProperties::default()
    };
    let caret = editor.insert_text(at(0, 1), "XY", Some(&italic));
    assert_eq!(caret, Position::new(0, 3));
    let saved = reopened(&editor);
    assert_eq!(saved.format_at(range((0, 1), (0, 3))).italic, Some(true));
    assert_ne!(saved.format_at(range((0, 3), (0, 4))).italic, Some(true));
}

#[test]
fn clearing_formatting_keeps_links() {
    let mut editor = with_lines(&["see the site"]);
    let site = range((0, 8), (0, 12));
    editor.set_link(site, Some("https://example.com/"));
    editor.format(
        site,
        &TextProperties {
            color: Some("#c00000".to_owned()),
            ..TextProperties::default()
        },
    );
    editor.clear_format(range((0, 0), (0, 12)));
    let saved = reopened(&editor);
    assert_eq!(saved.link_at(site).as_deref(), Some("https://example.com/"));
    assert_eq!(saved.format_at(site).color, None);
    // Typing after a link doesn't extend it.
    let mut saved = saved;
    let caret = saved.insert_text(at(0, 12), "!", None);
    assert_eq!(saved.link_at(Selection::caret(caret)), None);
    saved.set_link(site, None);
    assert_eq!(reopened(&saved).link_at(site), None);
}

#[test]
fn paragraph_styles_and_alignment() {
    let mut editor = with_lines(&["Title", "Body"]);
    editor.set_paragraph_kind(at(0, 0), ParagraphKind::Heading(2));
    editor.set_align(at(1, 0), Align::Center);
    let saved = reopened(&editor);
    assert_eq!(
        saved.paragraph_kind(at(0, 0)),
        Some(ParagraphKind::Heading(2))
    );
    assert_eq!(saved.align_at(at(1, 0)), Some(Align::Center));
    let html = saved.html().expect("the HTML fits");
    assert!(html.contains("<h2 "), "{html}");
    assert!(html.contains("text-align:center"), "{html}");
    // Enter at the end of a heading starts body text.
    let mut saved = saved;
    let caret = saved.split(at(0, 5));
    assert_eq!(
        saved.paragraph_kind(Selection::caret(caret)),
        Some(ParagraphKind::Normal)
    );
    saved.set_paragraph_kind(at(0, 0), ParagraphKind::Quote);
    assert_eq!(saved.paragraph_kind(at(0, 0)), Some(ParagraphKind::Quote));
}

#[test]
fn lists_go_on_change_kind_and_come_off() {
    let mut editor = with_lines(&["intro", "one", "two", "outro"]);
    let items = range((1, 0), (2, 0));
    editor.toggle_list(items, ListKind::Bulleted);
    assert_eq!(editor.list_at(items), Some(ListKind::Bulleted));
    assert_eq!(editor.list_at(at(0, 0)), None);
    let html = editor.html().expect("the HTML fits");
    assert_eq!(
        html.matches("<ul class=\"odt-list\">").count(),
        1,
        "one list: {html}"
    );
    assert_eq!(html.matches("<li>").count(), 2, "{html}");
    editor.toggle_list(items, ListKind::Numbered);
    let saved = reopened(&editor);
    assert_eq!(saved.list_at(items), Some(ListKind::Numbered));
    assert_eq!(texts(&saved), ["intro", "one", "two", "outro"]);
    let mut saved = saved;
    saved.toggle_list(items, ListKind::Numbered);
    assert_eq!(saved.list_at(items), None);
    assert_eq!(texts(&reopened(&saved)), ["intro", "one", "two", "outro"]);
    assert!(!saved.html().expect("the HTML fits").contains("odt-list"));
}

#[test]
fn list_items_indent_outdent_and_enter_continues_or_leaves() {
    let mut editor = with_lines(&["one", "two"]);
    editor.toggle_list(range((0, 0), (1, 0)), ListKind::Bulleted);
    editor.indent(at(1, 0));
    let html = editor.html().expect("the HTML fits");
    assert!(html.contains("<li><p"), "{html}");
    assert_eq!(html.matches("<ul").count(), 2, "nested: {html}");
    editor.outdent(at(1, 0));
    assert_eq!(editor.html().expect("fits").matches("<ul").count(), 1);
    // Enter at the end of an item makes a new item; Enter in that empty
    // item leaves the list.
    let caret = editor.split(at(1, 3));
    assert_eq!(
        editor.list_at(Selection::caret(caret)),
        Some(ListKind::Bulleted)
    );
    assert_eq!(editor.html().expect("fits").matches("<li>").count(), 3);
    let caret = editor.split(Selection::caret(caret));
    assert_eq!(editor.list_at(Selection::caret(caret)), None);
    assert_eq!(texts(&reopened(&editor)), ["one", "two", ""]);
}

#[test]
fn deleting_across_table_cells_keeps_the_table() {
    let content = concat!(
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" "#,
        r#"xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" "#,
        r#"xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" office:version="1.3">"#,
        "<office:body><office:text><text:p>before</text:p><table:table><table:table-row>",
        "<table:table-cell><text:p>a1</text:p></table:table-cell>",
        "<table:table-cell><text:p>b1</text:p></table:table-cell>",
        "</table:table-row></table:table><text:p>after</text:p></office:text></office:body>",
        "</office:document-content>"
    );
    let mut package = larder_odf::Package::new("application/vnd.oasis.opendocument.text");
    package.set("content.xml", content.as_bytes().to_vec());
    let bytes = package.write().expect("the package writes");
    let mut editor = Editor::open(&bytes, &Limits::default()).expect("the document opens");
    assert_eq!(texts(&editor), ["before", "a1", "b1", "after"]);
    editor.delete(range((0, 3), (3, 2)), ChangeKind::Other);
    let saved = reopened(&editor);
    assert_eq!(
        texts(&saved),
        ["bef", "", "", "ter"],
        "the cells stay, emptied"
    );
    assert!(saved.html().expect("fits").contains("<td>"));
    // Within a cell, text joins as anywhere.
    let mut saved = saved;
    let caret = saved.insert_text(at(1, 0), "x", None);
    assert_eq!(caret, Position::new(1, 1));
}

#[test]
fn typing_undoes_as_one_step_and_redoes() {
    let mut editor = with_lines(&["base"]);
    let mut caret = Position::new(0, 4);
    for c in [" ", "w", "o", "r", "d"] {
        caret = editor.insert_text(Selection::caret(caret), c, None);
    }
    editor.break_undo();
    editor.split(Selection::caret(caret));
    assert_eq!(texts(&editor), ["base word", ""]);
    let now = at(1, 0);
    let back = editor.undo(now).expect("the split undoes");
    assert_eq!(back, Selection::caret(Position::new(0, 9)));
    assert_eq!(texts(&editor), ["base word"]);
    editor.undo(back).expect("the typing undoes");
    assert_eq!(texts(&editor), ["base"], "the typing went as one step");
    editor.redo(at(0, 4)).expect("it redoes");
    assert_eq!(texts(&editor), ["base word"]);
    assert_eq!(
        editor.history(),
        larder_odf::History {
            undo: true,
            redo: true
        }
    );
}

#[test]
fn rendered_paragraphs_match_the_whole_page() {
    let mut editor = with_lines(&["one", "two"]);
    editor.toggle(range((1, 0), (1, 3)), bold, set_bold);
    let page = editor.html().expect("fits");
    let paragraph = editor.paragraph_html(1).expect("there is a paragraph 1");
    assert!(page.contains(&paragraph), "{paragraph} in {page}");
    assert!(paragraph.starts_with("<p class=\"odt-p\" data-p=\"1\""));
}

/// A document whose `office:text` holds `body`.
fn with_body(body: &str) -> Editor {
    let content = format!(
        concat!(
            r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" "#,
            r#"xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" "#,
            r#"xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" "#,
            r#"xmlns:xml="http://www.w3.org/XML/1998/namespace" office:version="1.3">"#,
            "<office:body><office:text>{}</office:text></office:body></office:document-content>"
        ),
        body
    );
    let mut package = larder_odf::Package::new("application/vnd.oasis.opendocument.text");
    package.set("content.xml", content.into_bytes());
    let bytes = package.write().expect("the package writes");
    Editor::open(&bytes, &Limits::default()).expect("the document opens")
}

/// The saved `content.xml`.
fn saved_content(editor: &Editor) -> String {
    let bytes = editor.to_bytes().expect("the document saves");
    let package =
        larder_odf::Package::read(&bytes, &Limits::default()).expect("the saved package reads");
    String::from_utf8(
        package
            .get("content.xml")
            .expect("there is content")
            .to_vec(),
    )
    .expect("content is UTF-8")
}

/// Whether every list holds only items, and none is empty.
fn lists_are_valid(blocks: &[larder_odf::Block]) -> bool {
    use larder_odf::Block;
    use larder_odf::ContainerKind;
    blocks.iter().all(|block| match block {
        Block::Container(container) => {
            let items_only = container.kind != ContainerKind::List
                || (!container.children.is_empty()
                    && container.children.iter().all(|child| {
                        matches!(child, Block::Container(item)
                            if matches!(item.kind, ContainerKind::ListItem | ContainerKind::ListHeader))
                    }));
            items_only && lists_are_valid(&container.children)
        }
        Block::Paragraph(_) | Block::Other(_) => true,
    })
}

#[test]
fn deleting_keeps_the_marks_at_its_ends() {
    let mut editor = with_body(r#"<text:p>ab<text:bookmark text:name="m"/>c</text:p>"#);
    let caret = editor.delete(editor.before(Position::new(0, 2)), ChangeKind::Deleting);
    assert_eq!(caret, Position::new(0, 1));
    assert!(saved_content(&editor).contains(r#"<text:bookmark text:name="m"/>"#));
    // A heading's bookmark at its start survives joining it to the
    // paragraph before.
    let mut editor = with_body(concat!(
        "<text:p>one</text:p>",
        r#"<text:h text:outline-level="1"><text:bookmark-start text:name="__RefHeading__1"/>two"#,
        r#"<text:bookmark-end text:name="__RefHeading__1"/></text:h>"#,
    ));
    editor.delete(editor.before(Position::new(1, 0)), ChangeKind::Deleting);
    let content = saved_content(&editor);
    assert!(content.contains("bookmark-start"), "{content}");
    assert_eq!(texts(&editor), ["onetwo"]);
}

#[test]
fn outdenting_keeps_lists_valid_and_the_reading_order() {
    let mut editor = with_body(concat!(
        "<text:list><text:list-item><text:p>a</text:p><text:list>",
        "<text:list-item><text:p>b</text:p></text:list-item>",
        "<text:list-item><text:p>c</text:p></text:list-item>",
        "</text:list><text:p>a-more</text:p></text:list-item></text:list>",
    ));
    editor.outdent(at(1, 0));
    assert!(
        lists_are_valid(editor.blocks()),
        "{}",
        saved_content(&editor)
    );
    assert_eq!(texts(&editor), ["a", "b", "c", "a-more"]);
    let saved = reopened(&editor);
    assert_eq!(texts(&saved), ["a", "b", "c", "a-more"]);
}

#[test]
fn an_item_outside_a_list_doesnt_hang_the_toggle() {
    let mut editor =
        with_body("<text:list-item><text:list><text:p>x</text:p></text:list></text:list-item>");
    editor.toggle_list(at(0, 0), ListKind::Bulleted);
    assert_eq!(texts(&reopened(&editor)), ["x"]);
}

#[test]
fn items_of_several_paragraphs_move_one_level() {
    let body = concat!(
        "<text:list><text:list-item><text:p>a</text:p><text:list>",
        "<text:list-item><text:p>x</text:p></text:list-item></text:list></text:list-item>",
        "<text:list-item><text:p>b1</text:p><text:p>b2</text:p></text:list-item></text:list>",
    );
    let mut editor = with_body(body);
    editor.indent(range((2, 0), (3, 0)));
    let html = editor.html().expect("fits");
    assert_eq!(
        html.matches("<ul").count(),
        2,
        "two levels, not three: {html}"
    );
    let mut editor = with_body(concat!(
        "<text:list><text:list-item><text:p>a</text:p><text:list>",
        "<text:list-item><text:p>b1</text:p><text:p>b2</text:p></text:list-item>",
        "</text:list></text:list-item></text:list>",
    ));
    editor.outdent(range((1, 0), (2, 0)));
    assert_eq!(
        editor.list_at(at(1, 0)),
        Some(ListKind::Bulleted),
        "still in the list"
    );
    assert!(lists_are_valid(editor.blocks()));
}

#[test]
fn split_lists_keep_ids_unique_and_count_on() {
    let mut editor = with_body(concat!(
        r#"<text:list xml:id="list1"><text:list-item><text:p>a</text:p></text:list-item>"#,
        "<text:list-item><text:p>b</text:p></text:list-item>",
        "<text:list-item><text:p>c</text:p></text:list-item></text:list>",
    ));
    let kind = editor.list_at(at(1, 0)).expect("b is in a list");
    editor.toggle_list(at(1, 0), kind);
    let content = saved_content(&editor);
    assert_eq!(content.matches(r#"xml:id="list1""#).count(), 1, "{content}");
    assert!(
        content.contains(r#"text:continue-numbering="true""#),
        "{content}"
    );
    assert_eq!(texts(&editor), ["a", "b", "c"]);
}

#[test]
fn only_the_paragraph_leaves_its_item() {
    let mut editor = with_body(concat!(
        "<text:list><text:list-item><text:p>a</text:p><text:p/></text:list-item>",
        "<text:list-item><text:p>b</text:p></text:list-item></text:list>",
    ));
    // Enter in the empty paragraph: it leaves the list, "a" stays.
    editor.split(at(1, 0));
    assert!(editor.list_at(at(0, 0)).is_some(), "a stays in the list");
    assert_eq!(editor.list_at(at(1, 0)), None);
    assert!(lists_are_valid(editor.blocks()));
    let mut editor = with_body(
        "<text:list><text:list-item><text:p>a</text:p><text:p>a2</text:p></text:list-item></text:list>",
    );
    let kind = editor.list_at(at(1, 0)).expect("in a list");
    editor.toggle_list(at(1, 0), kind);
    assert!(editor.list_at(at(0, 0)).is_some(), "a stays in the list");
    assert_eq!(editor.list_at(at(1, 0)), None);
}

#[test]
fn spans_declaring_namespaces_still_save_once_formatted() {
    let mut editor = with_body(
        r#"<text:p><text:span xmlns:foo="urn:x" text:style-name="T"><foo:bar>z</foo:bar>x</text:span></text:p>"#,
    );
    editor.toggle(range((0, 0), (0, 1)), bold, set_bold);
    editor.clear_format(range((0, 0), (0, 1)));
    assert!(saved_content(&editor).contains("urn:x"));
}

#[test]
fn split_headings_and_numbered_paragraphs_stay_valid() {
    let mut editor = with_body(concat!(
        r#"<text:h text:outline-level="1" text:restart-numbering="true" text:start-value="5">Head</text:h>"#,
        r#"<text:numbered-paragraph><text:p>num</text:p></text:numbered-paragraph>"#,
    ));
    editor.split(at(0, 2));
    let content = saved_content(&editor);
    assert_eq!(content.matches("restart-numbering").count(), 1, "{content}");
    editor.split(at(2, 3));
    let content = saved_content(&editor);
    assert_eq!(
        content.matches("<text:numbered-paragraph").count(),
        2,
        "{content}"
    );
}

#[test]
fn deleting_out_of_a_cell_removes_what_follows_the_table() {
    let mut editor = with_body(concat!(
        "<table:table><table:table-row><table:table-cell><text:p>a1</text:p></table:table-cell>",
        "</table:table-row></table:table><text:p>p1</text:p><text:p>p2</text:p><text:p>p3</text:p>",
    ));
    editor.delete(range((0, 1), (3, 1)), ChangeKind::Other);
    assert_eq!(texts(&editor), ["a", "3"]);
    // Backspace at the start of a cell does nothing, and leaves no undo
    // step.
    let mut editor = reopened(&editor);
    let caret = editor.delete(editor.before(Position::new(0, 0)), ChangeKind::Deleting);
    assert_eq!(caret, Position::new(0, 0));
    assert!(!editor.history().undo);
    assert!(!editor.is_changed());
}

#[test]
fn a_new_style_keeps_the_alignment() {
    let mut editor = with_lines(&["Title"]);
    editor.set_align(at(0, 0), Align::Center);
    editor.set_paragraph_kind(at(0, 0), ParagraphKind::Heading(1));
    let saved = reopened(&editor);
    assert_eq!(saved.align_at(at(0, 0)), Some(Align::Center));
    assert_eq!(
        saved.paragraph_kind(at(0, 0)),
        Some(ParagraphKind::Heading(1))
    );
}

#[test]
fn edits_past_the_limits_are_refused_on_save() {
    let small = Limits {
        max_text: 64,
        ..Limits::default()
    };
    let bytes = with_lines(&["short"]).to_bytes().expect("it saves");
    let mut editor = Editor::open(&bytes, &small).expect("it opens");
    editor.insert_text(at(0, 0), &"x".repeat(200), None);
    assert!(editor.to_bytes().is_err(), "it wouldn't open again");
}

#[test]
fn typing_beside_a_mark_keeps_one() {
    let mut editor = with_body(concat!(
        r#"<text:h text:outline-level="1"><text:bookmark-start text:name="R1"/>Head"#,
        r#"<text:bookmark-end text:name="R1"/></text:h>"#,
    ));
    let at = editor.insert_text(at(0, 0), "A ", None);
    editor.insert_text(
        Selection::caret(Position::new(0, editor.paragraph_len(0))),
        "!",
        None,
    );
    editor.split(Selection::caret(at));
    let content = saved_content(&editor);
    assert_eq!(content.matches("bookmark-start").count(), 1, "{content}");
    assert_eq!(content.matches("bookmark-end").count(), 1, "{content}");
    assert_eq!(texts(&editor), ["A ", "Head!"]);
}

#[test]
fn turning_a_list_off_takes_out_only_the_paragraph() {
    let mut editor = with_body(concat!(
        "<text:list><text:list-item><text:p>a</text:p><text:list>",
        "<text:list-item><text:p>b</text:p></text:list-item>",
        "<text:list-item><text:p>c</text:p></text:list-item>",
        "</text:list><text:p>a-more</text:p></text:list-item></text:list>",
    ));
    let kind = editor.list_at(at(1, 0)).expect("b is in a list");
    editor.toggle_list(at(1, 0), kind);
    assert!(lists_are_valid(editor.blocks()));
    assert_eq!(texts(&editor), ["a", "b", "c", "a-more"]);
    assert_eq!(editor.list_at(at(1, 0)), None, "b left the list");
    assert!(editor.list_at(at(2, 0)).is_some(), "c is still listed");
    assert!(
        editor.list_at(at(3, 0)).is_some(),
        "a-more is still in the list"
    );
    let html = editor.html().expect("fits");
    let c = html.find(">c<").expect("c is shown");
    let opened = html[..c].matches("<ul").count() - html[..c].matches("</ul>").count();
    assert_eq!(opened, 2, "c is still two levels deep: {html}");
    assert_eq!(texts(&reopened(&editor)), ["a", "b", "c", "a-more"]);
}

#[test]
fn split_numbered_paragraphs_dont_repeat_their_start() {
    let mut editor = with_body(
        r#"<text:numbered-paragraph text:start-value="5"><text:p>num</text:p></text:numbered-paragraph>"#,
    );
    editor.split(at(0, 3));
    let content = saved_content(&editor);
    assert_eq!(content.matches("start-value").count(), 1, "{content}");
}

#[test]
fn a_pasted_text_is_one_undo_step() {
    // Reopened, so building it left no undo steps.
    let mut editor = reopened(&with_lines(&["ab"]));
    let caret = editor.insert_lines(at(0, 1), "one\ntwo\nthree");
    assert_eq!(texts(&editor), ["aone", "two", "threeb"]);
    assert_eq!(caret, Position::new(2, 5));
    editor.undo(Selection::caret(caret));
    assert_eq!(texts(&editor), ["ab"]);
    assert!(!editor.history().undo);
}

#[test]
fn leaving_a_list_keeps_what_it_declares() {
    let body = concat!(
        r#"<text:list xmlns:foo="urn:foo"><text:list-item><text:p foo:a="1">a</text:p>"#,
        "</text:list-item></text:list>",
    );
    let mut editor = with_body(body);
    let kind = editor.list_at(at(0, 0)).expect("a is in a list");
    editor.toggle_list(at(0, 0), kind);
    assert!(saved_content(&editor).contains("urn:foo"));
    let mut editor = with_body(concat!(
        "<text:list><text:list-item><text:p>a</text:p>",
        r#"<text:list xmlns:foo="urn:foo"><text:list-item><text:p foo:a="1">b</text:p>"#,
        "</text:list-item></text:list></text:list-item></text:list>",
    ));
    editor.outdent(at(1, 0));
    assert!(saved_content(&editor).contains("urn:foo"));
}

#[test]
fn blank_lines_pasted_into_a_list_stay() {
    let mut editor = with_body("<text:list><text:list-item><text:p/></text:list-item></text:list>");
    editor.insert_lines(at(0, 0), "a\n\nb");
    assert_eq!(texts(&editor), ["a", "", "b"]);
    assert!(editor.list_at(at(2, 0)).is_some(), "b is still in the list");
}

/// The table's rows, each row its cells' texts, as the saved document
/// reopens.
fn table_texts(editor: &Editor) -> Vec<Vec<String>> {
    use larder_odf::Block;
    use larder_odf::ContainerKind;
    fn find(blocks: &[Block]) -> Option<&larder_odf::Container> {
        blocks.iter().find_map(|block| match block {
            Block::Container(container) if container.kind == ContainerKind::Table => {
                Some(container)
            }
            Block::Container(container) => find(&container.children),
            Block::Paragraph(_) | Block::Other(_) => None,
        })
    }
    fn text(blocks: &[Block]) -> String {
        blocks
            .iter()
            .filter_map(|block| match block {
                Block::Paragraph(paragraph) => Some(
                    paragraph
                        .runs()
                        .iter()
                        .filter_map(|run| match run {
                            larder_odf::Run::Text { text, .. } => Some(text.as_str()),
                            larder_odf::Run::Object { .. } => None,
                        })
                        .collect::<String>(),
                ),
                Block::Container(_) | Block::Other(_) => None,
            })
            .collect()
    }
    let saved = reopened(editor);
    let Some(table) = find(saved.blocks()) else {
        return Vec::new();
    };
    table
        .children
        .iter()
        .filter_map(|row| match row {
            Block::Container(row) if row.kind == ContainerKind::TableRow => Some(
                row.children
                    .iter()
                    .map(|cell| match cell {
                        Block::Container(cell) => text(&cell.children),
                        Block::Paragraph(_) | Block::Other(_) => String::new(),
                    })
                    .collect(),
            ),
            _ => None,
        })
        .collect()
}

#[test]
fn new_tables_are_typed_into_and_reshaped() {
    let mut editor = with_lines(&["Before"]);
    let caret = editor.insert_table(at(0, 6), 2, 2);
    assert!(editor.in_table(Selection::caret(caret)));
    let caret = editor.insert_text(Selection::caret(caret), "a1", None);
    assert_eq!(table_texts(&editor), [["a1", ""], ["", ""]]);
    let content = saved_content(&editor);
    assert!(
        content.contains(r#"table:number-columns-repeated="2""#),
        "{content}"
    );
    assert!(
        content.contains("0.5pt solid #000000"),
        "cells have borders: {content}"
    );
    let html = editor.html().expect("fits");
    assert!(
        html.contains("odt-table odt-wide"),
        "full width, as LibreOffice shows it: {html}"
    );
    assert_eq!(
        texts(&editor).last().map(String::as_str),
        Some(""),
        "a paragraph after it"
    );

    let below = editor
        .change_table(Selection::caret(caret), TableChange::RowBelow)
        .expect("a row is added");
    editor.insert_text(Selection::caret(below), "b1", None);
    let right = editor
        .change_table(Selection::caret(below), TableChange::ColumnRight)
        .expect("a column is added");
    editor.insert_text(Selection::caret(right), "b2", None);
    assert_eq!(
        table_texts(&editor),
        [["a1", "", ""], ["b1", "b2", ""], ["", "", ""]]
    );
    assert!(saved_content(&editor).contains(r#"table:number-columns-repeated="3""#));

    let left = editor
        .change_table(Selection::caret(right), TableChange::RemoveColumn)
        .expect("a column goes");
    editor
        .change_table(Selection::caret(left), TableChange::RemoveRow)
        .expect("a row goes");
    assert_eq!(table_texts(&editor), [["a1", ""], ["", ""]]);
    editor.undo(Selection::caret(left));
    assert_eq!(table_texts(&editor), [["a1", ""], ["b1", ""], ["", ""]]);
}

#[test]
fn the_last_row_takes_the_table_with_it() {
    let mut editor = with_lines(&["Before"]);
    let caret = editor.insert_table(at(0, 0), 1, 3);
    let after = editor
        .change_table(Selection::caret(caret), TableChange::RemoveRow)
        .expect("the table goes");
    assert!(table_texts(&editor).is_empty());
    assert!(!editor.in_table(Selection::caret(after)));
    assert_eq!(texts(&editor), ["Before", ""]);
}

#[test]
fn tables_go_after_lists_not_in_them() {
    let mut editor = with_body(concat!(
        "<text:list><text:list-item><text:p>one</text:p></text:list-item></text:list>",
        "<text:p>after</text:p>",
    ));
    editor.insert_table(at(0, 3), 1, 1);
    assert!(lists_are_valid(editor.blocks()));
    let content = saved_content(&editor);
    let list_end = content.find("</text:list>").expect("the list is there");
    let table = content.find("<table:table ").expect("the table is there");
    assert!(table > list_end, "{content}");
}

#[test]
fn merged_cells_keep_their_table_shape() {
    let mut editor = with_body(concat!(
        "<table:table><table:table-column table:number-columns-repeated=\"2\"/>",
        "<table:table-row><table:table-cell table:number-columns-spanned=\"2\"><text:p>wide</text:p>",
        "</table:table-cell><table:covered-table-cell/></table:table-row>",
        "<table:table-row><table:table-cell><text:p>a</text:p></table:table-cell>",
        "<table:table-cell><text:p>b</text:p></table:table-cell></table:table-row></table:table>",
    ));
    assert!(editor.in_table(at(1, 0)));
    assert_eq!(editor.change_table(at(1, 0), TableChange::RowBelow), None);
    assert_eq!(editor.change_table(at(1, 0), TableChange::ColumnLeft), None);
    assert!(!editor.history().undo, "nothing was recorded");
    assert!(
        editor
            .change_table(at(1, 0), TableChange::RemoveTable)
            .is_some()
    );
    assert_eq!(texts(&editor), [""]);
}

#[test]
fn deleting_the_only_table_leaves_somewhere_to_type() {
    let mut editor = with_body(concat!(
        "<text:sequence-decls/>",
        "<table:table><table:table-column/><table:table-row><table:table-cell>",
        "<text:p>x</text:p></table:table-cell></table:table-row></table:table>",
    ));
    let caret = editor
        .change_table(at(0, 0), TableChange::RemoveTable)
        .expect("the table goes");
    editor.insert_text(Selection::caret(caret), "typed", None);
    assert_eq!(texts(&editor), ["typed"]);
}

#[test]
fn row_groups_left_without_rows_go() {
    let row = "<table:table-row><table:table-cell><text:p>a</text:p></table:table-cell></table:table-row>";
    let mut editor = with_body(&format!(
        "<table:table><table:table-column/><table:table-header-rows><text:soft-page-break/>{row}\
         </table:table-header-rows>{row}</table:table>"
    ));
    editor
        .change_table(at(0, 0), TableChange::RemoveRow)
        .expect("the row goes");
    let content = saved_content(&editor);
    assert!(!content.contains("table-header-rows"), "{content}");
}

#[test]
fn a_table_alone_in_a_section_leaves_the_section() {
    let mut editor = with_body(concat!(
        r#"<text:p>before</text:p><text:section text:name="Kept"><table:table><table:table-column/>"#,
        "<table:table-row><table:table-cell><text:p>x</text:p></table:table-cell></table:table-row>",
        "</table:table></text:section>",
    ));
    editor
        .change_table(at(1, 0), TableChange::RemoveTable)
        .expect("the table goes");
    let content = saved_content(&editor);
    assert!(content.contains(r#"text:name="Kept""#), "{content}");
    assert_eq!(texts(&editor), ["before", ""]);
}

#[test]
fn a_table_before_another_gets_a_paragraph_between() {
    let mut editor = with_body(concat!(
        "<text:p>before</text:p><table:table><table:table-column/><table:table-row>",
        "<table:table-cell><text:p>x</text:p></table:table-cell></table:table-row></table:table>",
    ));
    editor.insert_table(at(0, 6), 1, 1);
    // before, the new table's cell, a paragraph to type in, the old cell.
    assert_eq!(texts(&editor), ["before", "", "", "x"]);
}

#[test]
fn a_shown_picture_is_still_one_place() {
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/libreoffice-picture.odt"
    ))
    .expect("the fixture reads");
    let mut editor = Editor::open(&bytes, &larder_odf::Limits::default()).expect("it opens");
    editor.set_picture_links(larder_odf::PictureLinks {
        base: Some("/p?part=".to_owned()),
        local: std::collections::HashMap::new(),
    });
    assert_eq!(editor.paragraph_text(1), "\u{fffc}");
    editor.insert_text(Selection::caret(Position::new(1, 1)), " after", None);
    assert_eq!(editor.paragraph_text(1), "\u{fffc} after");
    let html = editor.paragraph_html(1).expect("the paragraph");
    assert!(html.contains(r#"<img class="odt-picture""#), "{html}");
    assert!(
        html.contains("> after</span></p>") || html.contains("> after</p>"),
        "{html}"
    );
}

/// The 40 × 20 PNG of the picture fixture, and the same claiming to be
/// `width` pixels wide (only its header is read for its size).
fn png(width: u32) -> Vec<u8> {
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/libreoffice-picture.odt"
    ))
    .expect("the fixture reads");
    let mut png = larder_odf::Package::read_entry(
        &bytes,
        &Limits::default(),
        "Pictures/100000000000002800000014E8C38C47.png",
    )
    .expect("it reads")
    .expect("the picture is there");
    png[16..20].copy_from_slice(&width.to_be_bytes());
    png
}

#[test]
fn pictures_go_in_the_package_and_the_text() {
    let mut editor = Editor::blank();
    editor.insert_text(at(0, 0), "ab", None);
    let larder_odf::InsertedPicture { caret, part } = editor
        .insert_picture(at(0, 1), png(40), "A <box>")
        .expect("the picture goes in");
    assert_eq!(caret, Position::new(0, 2));
    assert_eq!(part, "Pictures/larder-1.png");
    assert_eq!(editor.paragraph_text(0), "a\u{fffc}b");
    // Until saved, the page shows it from where it keeps it.
    editor.show_local_picture(&part, "blob:here");
    let html = editor.paragraph_html(0).expect("the paragraph");
    assert!(
        html.contains(r#"src="blob:here" alt="A &lt;box&gt;""#),
        "{html}"
    );

    let bytes = editor.to_bytes().expect("it saves");
    let package = larder_odf::Package::read(&bytes, &Limits::default()).expect("it reads");
    assert_eq!(package.get(&part), Some(png(40).as_slice()));
    let manifest =
        String::from_utf8(package.get("META-INF/manifest.xml").unwrap().to_vec()).unwrap();
    assert!(
        manifest.contains(
            r#"manifest:full-path="Pictures/larder-1.png" manifest:media-type="image/png""#
        ),
        "{manifest}"
    );
    let content = saved_content(&editor);
    // 40 pixels at 96 to the inch: 1.058 cm.
    assert!(
        content.contains(r#"svg:width="1.058cm" svg:height="0.529cm""#),
        "{content}"
    );
    assert!(
        content.contains(r#"text:anchor-type="as-char""#),
        "{content}"
    );
    let again = reopened(&editor);
    assert_eq!(again.paragraph_text(0), "a\u{fffc}b");

    // A second one gets the next name, in the part and the frame.
    let larder_odf::InsertedPicture { part: second, .. } = editor
        .insert_picture(at(0, 0), png(40), "")
        .expect("another goes in");
    assert_eq!(second, "Pictures/larder-2.png");
    let content = saved_content(&editor);
    assert!(content.contains(r#"draw:name="Image1""#) && content.contains(r#"draw:name="Image2""#));
}

#[test]
fn wide_pictures_fit_the_text_area() {
    let mut editor = Editor::blank();
    editor
        .insert_picture(at(0, 0), png(4000), "")
        .expect("the picture goes in");
    let content = saved_content(&editor);
    // A4 (21 cm) less two 2 cm margins, and the height in proportion.
    assert!(
        content.contains(r#"svg:width="17.000cm" svg:height="0.085cm""#),
        "{content}"
    );
}

#[test]
fn pictures_taken_back_leave_the_package() {
    let mut editor = Editor::blank();
    let larder_odf::InsertedPicture { part, .. } = editor
        .insert_picture(at(0, 0), png(40), "")
        .expect("the picture goes in");
    editor.undo(at(0, 1)).expect("undone");
    let bytes = editor.to_bytes().expect("it saves");
    let package = larder_odf::Package::read(&bytes, &Limits::default()).expect("it reads");
    assert_eq!(package.get(&part), None);
    let manifest =
        String::from_utf8(package.get("META-INF/manifest.xml").unwrap().to_vec()).unwrap();
    assert!(!manifest.contains("larder-1"), "{manifest}");
    // Redone, it is saved again.
    editor.redo(at(0, 0)).expect("redone");
    let bytes = editor.to_bytes().expect("it saves");
    let package = larder_odf::Package::read(&bytes, &Limits::default()).expect("it reads");
    assert!(package.get(&part).is_some());
}

#[test]
fn only_readable_pictures_go_in() {
    use larder_odf::PictureRefused;
    let mut editor = Editor::blank();
    assert_eq!(
        editor.insert_picture(at(0, 0), b"<svg/>".to_vec(), ""),
        Err(PictureRefused::NotAPicture)
    );
    assert_eq!(
        editor.insert_picture(at(0, 0), png(0), ""),
        Err(PictureRefused::NotAPicture),
        "no size"
    );
    let mut huge = png(40);
    huge.resize(larder_odf::MAX_PICTURE_BYTES + 1, 0);
    assert_eq!(
        editor.insert_picture(at(0, 0), huge, ""),
        Err(PictureRefused::TooLarge)
    );
    assert_eq!(editor.undo(at(0, 0)), None, "nothing to undo");
}

/// The test PNG, padded with zeros to `size` bytes (only its header is
/// read).
fn png_of(size: usize) -> Vec<u8> {
    let mut picture = png(40);
    picture.resize(size, 0);
    picture
}

#[test]
fn pictures_stop_where_the_document_would_be_too_large() {
    let mut editor = Editor::blank();
    let nine = 9 << 20;
    for _ in 0..3 {
        editor
            .insert_picture(at(0, 0), png_of(nine), "")
            .expect("it fits");
    }
    assert_eq!(
        editor.insert_picture(at(0, 0), png_of(nine), ""),
        Err(larder_odf::PictureRefused::DocumentFull)
    );
    let bytes = editor.to_bytes().expect("what fits saves");
    assert!(bytes.len() <= larder_odf::MAX_DOCUMENT_BYTES);
    Editor::open(&bytes, &Limits::default()).expect("and opens again");
}

#[test]
fn pictures_nothing_can_bring_back_are_let_go() {
    let mut editor = Editor::blank();
    let nine = 9 << 20;
    // Each undone picture is replaced by the next, so only the last one
    // undone (redo) and the one inserted count.
    for _ in 0..3 {
        editor
            .insert_picture(at(0, 0), png_of(nine), "")
            .expect("it fits");
        editor.undo(at(0, 1)).expect("undone");
    }
    editor
        .insert_picture(at(0, 0), png_of(nine), "")
        .expect("the parts out of reach no longer count");
}

#[test]
fn a_manifest_without_a_prefix_takes_no_picture() {
    let manifest = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<manifest xmlns="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">"#,
        r#"<file-entry full-path="/" media-type="application/vnd.oasis.opendocument.text"/>"#,
        "</manifest>",
    );
    let blank = Editor::blank().to_bytes().expect("saves");
    let mut package = larder_odf::Package::read(&blank, &Limits::default()).expect("reads");
    package.set("META-INF/manifest.xml", manifest.as_bytes().to_vec());
    let mut editor =
        Editor::open(&package.write().expect("writes"), &Limits::default()).expect("it opens");
    assert_eq!(
        editor.insert_picture(at(0, 0), png(40), ""),
        Err(larder_odf::PictureRefused::Unwritable)
    );
    assert_eq!(editor.paragraph_text(0), "");
}

#[test]
fn tall_pictures_fit_the_text_area_too() {
    let mut picture = png(40);
    picture[20..24].copy_from_slice(&100_000_u32.to_be_bytes());
    let mut editor = Editor::blank();
    editor
        .insert_picture(at(0, 0), picture, "")
        .expect("the picture goes in");
    let content = saved_content(&editor);
    // A4 (29.7 cm) less two 2 cm margins.
    assert!(
        content.contains(r#"svg:width="0.010cm" svg:height="25.700cm""#),
        "{content}"
    );
}
