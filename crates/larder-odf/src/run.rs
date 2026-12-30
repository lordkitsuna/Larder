//! A paragraph's content as runs of text the editor can change.
//!
//! OpenDocument spells a paragraph's text with XML whitespace rules of its
//! own (each checked against LibreOffice, and kept as a test):
//! - a run of whitespace characters (space, tab, newline) is one space, even
//!   across span boundaries, and whitespace at the start of a paragraph is
//!   dropped;
//! - more spaces are `text:s`, tabs are `text:tab` and line breaks are
//!   `text:line-break`; a space just after any of these is kept;
//! - marks (bookmarks, reference, change and index marks, empty spans)
//!   don't end a run of whitespace; anything else does, fields, notes,
//!   frames, annotations and soft page breaks included.
//!
//! [`read_runs`] turns that into plain characters (`' '`, `'\t'`, `'\n'`)
//! with the spans and links around them; [`write_runs`] spells runs back
//! so they read the same.

use std::sync::Arc;

use crate::Attribute;
use crate::Element;
use crate::Limits;
use crate::Node;
use crate::OdfError;
use crate::element::find_attribute;
use crate::element::local_part;
use crate::element::prefix_part;
use crate::element::qualified;
use crate::is_xml_char;
use crate::namespace;

/// What a run costs from a [`TextBudget`], besides its characters and
/// spans: roughly its size in memory over that of a character.
const RUN_COST: usize = 8;

/// A piece of a paragraph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Run {
    /// Characters, with tabs as `'\t'` and line breaks as `'\n'`.
    Text {
        /// The characters.
        text: String,
        /// The spans and links around the text, outermost first.
        wrappers: Vec<Arc<Wrapper>>,
    },
    /// Anything else, kept whole: a picture, a note, a field, a bookmark, a
    /// comment, an empty span.
    Object {
        /// The element or other node.
        node: Node,
        /// The spans and links around it, outermost first.
        wrappers: Vec<Arc<Wrapper>>,
    },
}

/// A span or link around text: the element without its children.
///
/// A wrapper keeps the namespace declarations written on it, so a run
/// moved out of it may need them declared elsewhere (14.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wrapper {
    /// The qualified name as written, `text:span`.
    pub name: String,
    /// The element's namespace.
    pub namespace: Option<Arc<str>>,
    /// Its attributes, the style name or link target among them.
    pub attributes: Vec<Attribute>,
}

/// How much more text reading may build, shared by the paragraphs of one
/// document ([`Limits::max_text`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextBudget {
    left: usize,
}

impl Run {
    /// The spans and links around this run.
    pub fn wrappers(&self) -> &[Arc<Wrapper>] {
        match self {
            Run::Text { wrappers, .. } | Run::Object { wrappers, .. } => wrappers,
        }
    }
}

impl Wrapper {
    /// The wrapper of `element`, which loses its children.
    pub fn from_element(element: &Element) -> Self {
        Self {
            name: element.name.clone(),
            namespace: element.namespace.clone(),
            attributes: element.attributes.clone(),
        }
    }

    /// Whether this is `local` in `namespace`.
    pub fn is(&self, namespace: &str, local: &str) -> bool {
        self.namespace.as_deref() == Some(namespace) && local_part(&self.name) == local
    }

    /// The value of the attribute `local` in `namespace`.
    pub fn attribute(&self, namespace: &str, local: &str) -> Option<&str> {
        find_attribute(&self.attributes, namespace, local)
    }
}

impl TextBudget {
    /// The budget of one document under `limits`.
    pub fn new(limits: &Limits) -> Self {
        Self {
            left: limits.max_text,
        }
    }

    fn spend(&mut self, cost: usize) -> Result<(), OdfError> {
        self.left = self
            .left
            .checked_sub(cost)
            .ok_or(OdfError::TooLarge("too much text"))?;
        Ok(())
    }
}

/// The runs of `paragraph` (a `text:p` or `text:h`), with neighbours that
/// have the same wrappers joined, paid for from `budget`.
pub fn read_runs(paragraph: &Element, budget: &mut TextBudget) -> Result<Vec<Run>, OdfError> {
    let mut reader = Reader {
        runs: Vec::new(),
        wrappers: Vec::new(),
        // The start of a paragraph drops whitespace as a space before would.
        space_before: true,
        joinable: false,
        budget,
    };
    reader.children(&paragraph.children)?;
    Ok(reader.runs)
}

/// Replaces the content of `paragraph` with `runs`, spelled so that
/// [`read_runs`] gives back [`normalize`]`(runs)`. The whitespace elements
/// take the paragraph's own prefix, which names the text namespace.
pub fn write_runs(paragraph: &mut Element, runs: &[Run]) {
    let mut writer = Writer {
        prefix: prefix_part(&paragraph.name).to_owned(),
        namespace: paragraph.namespace.clone(),
        space_before: true,
    };
    paragraph.children = writer.nodes(&normalize(runs), 0);
}

/// `runs` as [`read_runs`] would give them: a carriage return (with the
/// newline after it) becomes a line break, characters XML forbids are
/// dropped, empty text goes, and neighbouring text with the same wrappers
/// is joined.
pub fn normalize(runs: &[Run]) -> Vec<Run> {
    let mut normal: Vec<Run> = Vec::with_capacity(runs.len());
    for run in runs {
        let Run::Text { text, wrappers } = run else {
            normal.push(run.clone());
            continue;
        };
        let text = clean_text(text);
        if text.is_empty() {
            continue;
        }
        if let Some(Run::Text {
            text: last,
            wrappers: last_wrappers,
        }) = normal.last_mut()
            && last_wrappers == wrappers
        {
            last.push_str(&text);
            continue;
        }
        normal.push(Run::Text {
            text,
            wrappers: wrappers.clone(),
        });
    }
    normal
}

/// `text` as a run holds it: carriage returns (with a newline after them)
/// as line breaks, characters XML forbids left out.
pub(crate) fn clean_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|&c| is_xml_char(c))
        .collect()
}

/// The text of `runs`, objects left out.
pub fn plain_text(runs: &[Run]) -> String {
    let mut text = String::new();
    for run in runs {
        if let Run::Text { text: piece, .. } = run {
            text.push_str(piece);
        }
    }
    text
}

/// Whether `node` leaves the whitespace around it alone, as LibreOffice
/// reads it: a mark, a comment or an empty span.
fn is_mark(node: &Node) -> bool {
    let Node::Element(element) = node else {
        return true;
    };
    match element.namespace.as_deref() {
        Some(namespace::TEXT) => {
            matches!(
                element.local_name(),
                "bookmark"
                    | "bookmark-start"
                    | "bookmark-end"
                    | "reference-mark"
                    | "reference-mark-start"
                    | "reference-mark-end"
                    | "change"
                    | "change-start"
                    | "change-end"
                    | "toc-mark"
                    | "toc-mark-start"
                    | "toc-mark-end"
                    | "alphabetical-index-mark"
                    | "alphabetical-index-mark-start"
                    | "alphabetical-index-mark-end"
                    | "user-index-mark"
                    | "user-index-mark-start"
                    | "user-index-mark-end"
            ) || (is_wrapper(element) && element.children.is_empty())
        }
        Some(namespace::OFFICE) => element.local_name() == "annotation-end",
        _ => false,
    }
}

/// Whether `element` is a span or link, which runs see through.
fn is_wrapper(element: &Element) -> bool {
    element.is(namespace::TEXT, "span") || element.is(namespace::TEXT, "a")
}

struct Reader<'b> {
    runs: Vec<Run>,
    wrappers: Vec<Arc<Wrapper>>,
    /// Whether the last character was a collapsible space (or the
    /// paragraph is just starting).
    space_before: bool,
    /// Whether the next character may join the last run: nothing has
    /// opened or closed a wrapper, or come between, since it was made.
    joinable: bool,
    budget: &'b mut TextBudget,
}

impl Reader<'_> {
    fn children(&mut self, children: &[Node]) -> Result<(), OdfError> {
        for child in children {
            match child {
                Node::Text(text) => {
                    for c in text.chars() {
                        if matches!(c, ' ' | '\t' | '\n' | '\r') {
                            if !self.space_before {
                                self.push_char(' ')?;
                                self.space_before = true;
                            }
                        } else {
                            self.push_char(c)?;
                            self.space_before = false;
                        }
                    }
                }
                Node::Element(element) => self.element(element)?,
                other => self.push_object(other.clone())?,
            }
        }
        Ok(())
    }

    fn element(&mut self, element: &Element) -> Result<(), OdfError> {
        if element.namespace.as_deref() == Some(namespace::TEXT) {
            let literal = match element.local_name() {
                "s" => Some(' '),
                "tab" => Some('\t'),
                "line-break" => Some('\n'),
                _ => None,
            };
            if let Some(c) = literal {
                let count = if c == ' ' {
                    element
                        .attribute(namespace::TEXT, "c")
                        .and_then(|count| count.parse::<usize>().ok())
                        .unwrap_or(1)
                        .max(1)
                } else {
                    1
                };
                // Paid for at once, so a hostile count fails before it
                // costs anything.
                self.budget.spend(count)?;
                for _ in 0..count {
                    self.push_paid_char(c)?;
                }
                self.space_before = false;
                return Ok(());
            }
        }
        if is_wrapper(element) {
            let before = self.runs.len();
            self.wrappers.push(Arc::new(Wrapper::from_element(element)));
            self.joinable = false;
            self.children(&element.children)?;
            self.wrappers.pop();
            self.joinable = false;
            if self.runs.len() == before {
                // Empty, or only whitespace that collapsed: kept as a mark.
                let mut empty = element.clone();
                empty.children.clear();
                self.push_object(Node::Element(empty))?;
            }
            return Ok(());
        }
        self.push_object(Node::Element(element.clone()))
    }

    fn push_char(&mut self, c: char) -> Result<(), OdfError> {
        self.budget.spend(1)?;
        self.push_paid_char(c)
    }

    fn push_paid_char(&mut self, c: char) -> Result<(), OdfError> {
        if self.joinable
            && let Some(Run::Text { text, .. }) = self.runs.last_mut()
        {
            text.push(c);
            return Ok(());
        }
        self.budget.spend(RUN_COST + self.wrappers.len())?;
        self.runs.push(Run::Text {
            text: c.to_string(),
            wrappers: self.wrappers.clone(),
        });
        self.joinable = true;
        Ok(())
    }

    fn push_object(&mut self, node: Node) -> Result<(), OdfError> {
        self.budget.spend(RUN_COST + self.wrappers.len())?;
        if !is_mark(&node) {
            self.space_before = false;
        }
        self.runs.push(Run::Object {
            node,
            wrappers: self.wrappers.clone(),
        });
        self.joinable = false;
        Ok(())
    }
}

struct Writer {
    /// The paragraph's prefix, `""` for the default namespace.
    prefix: String,
    namespace: Option<Arc<str>>,
    space_before: bool,
}

impl Writer {
    /// The nodes for `runs`, all of which have the same first `depth`
    /// wrappers.
    fn nodes(&mut self, runs: &[Run], depth: usize) -> Vec<Node> {
        let mut nodes = Vec::new();
        let mut index = 0;
        while let Some(run) = runs.get(index) {
            match run.wrappers().get(depth) {
                Some(wrapper) => {
                    // The neighbours sharing this wrapper go inside it.
                    let mut end = index + 1;
                    while runs
                        .get(end)
                        .is_some_and(|next| next.wrappers().get(depth) == Some(wrapper))
                    {
                        end += 1;
                    }
                    let inner = runs.get(index..end).unwrap_or_default();
                    let children = self.nodes(inner, depth + 1);
                    nodes.push(Node::Element(Element {
                        name: wrapper.name.clone(),
                        namespace: wrapper.namespace.clone(),
                        attributes: wrapper.attributes.clone(),
                        children,
                    }));
                    index = end;
                }
                None => {
                    match run {
                        Run::Text { text, .. } => self.text(&mut nodes, text),
                        Run::Object { node, .. } => {
                            if !is_mark(node) {
                                self.space_before = false;
                            }
                            nodes.push(node.clone());
                        }
                    }
                    index += 1;
                }
            }
        }
        nodes
    }

    fn text(&mut self, nodes: &mut Vec<Node>, text: &str) {
        let mut spaces = 0;
        for c in text.chars() {
            if c == ' ' {
                spaces += 1;
                continue;
            }
            self.spaces(nodes, &mut spaces);
            match c {
                '\t' => nodes.push(self.element("tab", None)),
                '\n' => nodes.push(self.element("line-break", None)),
                _ => push_text(nodes, c),
            }
            self.space_before = false;
        }
        self.spaces(nodes, &mut spaces);
    }

    /// Writes `count` spaces: the first as a character where it wouldn't
    /// collapse, the rest as one `text:s`.
    fn spaces(&mut self, nodes: &mut Vec<Node>, count: &mut usize) {
        if *count == 0 {
            return;
        }
        let mut left = *count;
        if !self.space_before {
            push_text(nodes, ' ');
            self.space_before = true;
            left -= 1;
        }
        if left > 0 {
            if self.prefix.is_empty() {
                // `text:c` would need a prefix; in the default namespace
                // each space is its own element.
                for _ in 0..left {
                    nodes.push(self.element("s", None));
                }
            } else {
                let attribute = (left > 1).then(|| left.to_string());
                nodes.push(self.element("s", attribute));
            }
            self.space_before = false;
        }
        *count = 0;
    }

    /// `text:s`, `text:tab` or `text:line-break`, with `text:c` for `s`.
    fn element(&self, local: &str, count: Option<String>) -> Node {
        let attributes = count
            .map(|count| Attribute {
                name: qualified(&self.prefix, "c"),
                namespace: self.namespace.clone(),
                value: count,
            })
            .into_iter()
            .collect();
        Node::Element(Element {
            name: qualified(&self.prefix, local),
            namespace: self.namespace.clone(),
            attributes,
            children: Vec::new(),
        })
    }
}

fn push_text(nodes: &mut Vec<Node>, c: char) {
    if let Some(Node::Text(text)) = nodes.last_mut() {
        text.push(c);
    } else {
        nodes.push(Node::Text(c.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::XmlDocument;

    /// The paragraphs of a body, as LibreOffice reads them.
    fn paragraphs(body: &str) -> Vec<Element> {
        let text = format!(
            concat!(
                r#"<office:text xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" "#,
                r#"xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" "#,
                r#"xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0">{}</office:text>"#
            ),
            body
        );
        let document =
            XmlDocument::parse(&text, "content.xml", &Limits::default()).expect("the body reads");
        document.root.elements().cloned().collect()
    }

    fn runs(paragraph: &Element) -> Vec<Run> {
        read_runs(paragraph, &mut TextBudget::new(&Limits::default())).expect("the runs read")
    }

    fn text(text: &str, wrappers: &[&Arc<Wrapper>]) -> Run {
        Run::Text {
            text: text.to_owned(),
            wrappers: wrappers.iter().map(|wrapper| Arc::clone(wrapper)).collect(),
        }
    }

    fn span(style: &str) -> Arc<Wrapper> {
        Arc::new(Wrapper {
            name: "text:span".to_owned(),
            namespace: Some(Arc::from(namespace::TEXT)),
            attributes: vec![Attribute {
                name: "text:style-name".to_owned(),
                namespace: Some(Arc::from(namespace::TEXT)),
                value: style.to_owned(),
            }],
        })
    }

    #[test]
    fn whitespace_reads_as_libreoffice_shows_it() {
        // Each paragraph beside LibreOffice's own text export of it.
        let cases = [
            (
                "<text:p>[  lead   mid <text:span> span</text:span>  trail  ]</text:p>",
                "[ lead mid span trail ]",
            ),
            ("<text:p>   leading</text:p>", "leading"),
            ("<text:p>trailing   </text:p>", "trailing "),
            (
                "<text:p>a<text:s text:c=\"3\"/>b<text:tab/>c<text:line-break/>d</text:p>",
                "a   b\tc\nd",
            ),
            ("<text:p>e <text:span> f</text:span></text:p>", "e f"),
            ("<text:p>g<text:span> </text:span> h</text:p>", "g h"),
            ("<text:p>tab\tand\nnewline</text:p>", "tab and newline"),
            ("<text:p>[x<text:s/> y]</text:p>", "[x  y]"),
            ("<text:p>[x <text:s/>y]</text:p>", "[x  y]"),
            ("<text:p><text:s/>z]</text:p>", " z]"),
            ("<text:p>[x<text:tab/> y]</text:p>", "[x\t y]"),
            ("<text:p>[x<text:line-break/> y]</text:p>", "[x\n y]"),
            (
                "<text:p>[x<text:bookmark text:name=\"b\"/> y]</text:p>",
                "[x y]",
            ),
            (
                "<text:p>[x <text:bookmark text:name=\"c\"/> y]</text:p>",
                "[x y]",
            ),
            ("<text:p>[a <text:span></text:span> b]</text:p>", "[a b]"),
            (
                "<text:p>[a <text:reference-mark text:name=\"r\"/> b]</text:p>",
                "[a b]",
            ),
            (
                "<text:p>[a <text:change-start text:change-id=\"c\"/> b]</text:p>",
                "[a b]",
            ),
            (
                "<text:p>[a <text:toc-mark text:string-value=\"t\"/> b]</text:p>",
                "[a b]",
            ),
            // Content, shown or not, ends the run of whitespace: LibreOffice
            // shows two spaces around each (the field's text left out here).
            (
                "<text:p>[a <text:page-number>1</text:page-number> b]</text:p>",
                "[a  b]",
            ),
            ("<text:p>[a <text:soft-page-break/> b]</text:p>", "[a  b]"),
            ("<text:p>[a <draw:frame/> b]</text:p>", "[a  b]"),
            ("<text:p>[a <office:annotation/> b]</text:p>", "[a  b]"),
        ];
        for (body, shown) in cases {
            let paragraph = paragraphs(body).remove(0);
            assert_eq!(plain_text(&runs(&paragraph)), shown, "{body}");
        }
    }

    #[test]
    fn runs_write_back_to_the_same_runs() {
        let bodies = [
            "<text:p>  many    spaces  and <text:span text:style-name=\"T1\">bold  <text:a xlink:href=\"https://example.com/\" xmlns:xlink=\"http://www.w3.org/1999/xlink\">linked</text:a></text:span> end </text:p>",
            "<text:p>a<text:s text:c=\"4\"/>b<text:tab/><text:tab/> c<text:line-break/> d</text:p>",
            "<text:p><text:s/><text:s/>lead<text:bookmark text:name=\"m\"/>  mark<!-- note --></text:p>",
            "<text:h text:outline-level=\"1\">Title <text:span text:style-name=\"T2\"> </text:span> here</text:h>",
            "<text:p>a <text:page-number>1</text:page-number> b <draw:frame/>  c</text:p>",
            "<text:p>a<text:span text:style-name=\"T\"></text:span>b <text:a> </text:a></text:p>",
        ];
        for body in bodies {
            let original = paragraphs(body).remove(0);
            let read = runs(&original);
            let mut written = original.clone();
            write_runs(&mut written, &read);
            assert_eq!(runs(&written), read, "{body}");
            assert_eq!(
                written.attributes, original.attributes,
                "the paragraph keeps its attributes"
            );
        }
        let empty = paragraphs("<text:p>a<text:span text:style-name=\"T\"></text:span>b</text:p>")
            .remove(0);
        assert_eq!(runs(&empty).len(), 3, "an empty span is kept, as a mark");
    }

    #[test]
    fn edited_runs_read_back_normalized() {
        let bold = span("T1");
        let edited = [
            vec![
                text("  two leading,  two inside, tab\tbreak\n end  ", &[]),
                text(" spanned ", &[&bold]),
            ],
            vec![text("a", &[]), text("", &[&bold]), text("b", &[])],
            vec![text("windows\r\nand old mac\rline\u{7}s", &[])],
            vec![text(&format!("a{}b", " ".repeat(10_002)), &[])],
        ];
        for runs_in in edited {
            let mut paragraph = paragraphs("<text:p/>").remove(0);
            write_runs(&mut paragraph, &runs_in);
            assert_eq!(runs(&paragraph), normalize(&runs_in), "{runs_in:?}");
        }
        assert_eq!(
            normalize(&[text("a\r\nb\rc\u{0}", &[])]),
            [text("a\nb\nc", &[])],
            "returns become line breaks; forbidden characters go"
        );
    }

    #[test]
    fn text_is_paid_for() {
        let limits = Limits {
            max_text: 1_000,
            ..Limits::default()
        };
        let mut budget = TextBudget::new(&limits);
        let hostile = paragraphs("<text:p>a<text:s text:c=\"999999999999\"/>b</text:p>").remove(0);
        assert_eq!(
            read_runs(&hostile, &mut budget),
            Err(OdfError::TooLarge("too much text")),
            "one text:s can't stand for more than the budget"
        );
        let mut budget = TextBudget::new(&limits);
        let small = paragraphs("<text:p>a<text:s text:c=\"400\"/>b</text:p>").remove(0);
        assert!(read_runs(&small, &mut budget).is_ok(), "the first fits");
        assert!(read_runs(&small, &mut budget).is_ok(), "the second fits");
        assert!(
            read_runs(&small, &mut budget).is_err(),
            "the budget is shared by a document's paragraphs"
        );
        let spans = format!(
            "<text:p>{}</text:p>",
            "<text:span><text:bookmark/></text:span>".repeat(200)
        );
        let mut budget = TextBudget::new(&limits);
        assert!(
            read_runs(&paragraphs(&spans).remove(0), &mut budget).is_err(),
            "runs and their spans are paid for, not only characters"
        );
    }
}
