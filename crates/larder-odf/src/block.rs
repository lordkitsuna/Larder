//! The body of a text document as blocks: paragraphs, the lists, sections
//! and tables around them, and everything else kept whole.

use std::sync::Arc;

use crate::Attribute;
use crate::Element;
use crate::Node;
use crate::OdfError;
use crate::Run;
use crate::TextBudget;
use crate::Wrapper;
use crate::element::prefix_part;
use crate::element::qualified;
use crate::namespace;
use crate::read_runs;
use crate::write_runs;

/// The highest outline level a heading may have here. OpenDocument sets
/// none; ten is what LibreOffice offers.
pub const MAX_HEADING_LEVEL: u8 = 10;

/// The attributes of `text:h` that `text:p` may not have.
const HEADING_ONLY: [&str; 4] = [
    "outline-level",
    "restart-numbering",
    "start-value",
    "is-list-header",
];

/// One block of a document's body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// A paragraph or heading.
    Paragraph(Paragraph),
    /// A list, list item, section or table part, holding more blocks.
    Container(Container),
    /// Anything else (a frame, an index, tracked changes, whitespace),
    /// written back as it was read.
    Other(Node),
}

/// A paragraph (`text:p`) or heading (`text:h`).
///
/// Until its runs are changed, it writes back its XML exactly as read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paragraph {
    /// The element as read, children included.
    element: Element,
    runs: Vec<Run>,
    edited: bool,
}

/// A list, list item, section or part of a table, around more blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    /// What it is.
    pub kind: ContainerKind,
    /// The element without its children: its name, namespace and
    /// attributes (a list's style, a cell's span).
    pub wrapper: Wrapper,
    /// The blocks inside it.
    pub children: Vec<Block>,
}

/// The containers blocks are found in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerKind {
    /// `text:list`.
    List,
    /// `text:list-item`.
    ListItem,
    /// `text:list-header`, a list item without a number or bullet.
    ListHeader,
    /// `text:numbered-paragraph`.
    NumberedParagraph,
    /// `text:section`.
    Section,
    /// `table:table`.
    Table,
    /// `table:table-header-rows`, rows repeated on each page.
    TableHeaderRows,
    /// `table:table-rows`.
    TableRows,
    /// `table:table-row-group`.
    TableRowGroup,
    /// `table:table-row`.
    TableRow,
    /// `table:table-cell`.
    TableCell,
    /// `table:covered-table-cell`, a cell hidden by a neighbour's span.
    CoveredTableCell,
}

impl ContainerKind {
    /// Every kind.
    const ALL: [Self; 12] = [
        Self::List,
        Self::ListItem,
        Self::ListHeader,
        Self::NumberedParagraph,
        Self::Section,
        Self::Table,
        Self::TableHeaderRows,
        Self::TableRows,
        Self::TableRowGroup,
        Self::TableRow,
        Self::TableCell,
        Self::CoveredTableCell,
    ];

    /// The kind of container `element` is, if it is one.
    pub fn from_element(element: &Element) -> Option<Self> {
        let namespace = element.namespace.as_deref()?;
        let local = element.local_name();
        Self::ALL
            .into_iter()
            .find(|kind| kind.name() == (namespace, local))
    }

    /// The namespace and local name of this kind's element.
    pub fn name(self) -> (&'static str, &'static str) {
        match self {
            Self::List => (namespace::TEXT, "list"),
            Self::ListItem => (namespace::TEXT, "list-item"),
            Self::ListHeader => (namespace::TEXT, "list-header"),
            Self::NumberedParagraph => (namespace::TEXT, "numbered-paragraph"),
            Self::Section => (namespace::TEXT, "section"),
            Self::Table => (namespace::TABLE, "table"),
            Self::TableHeaderRows => (namespace::TABLE, "table-header-rows"),
            Self::TableRows => (namespace::TABLE, "table-rows"),
            Self::TableRowGroup => (namespace::TABLE, "table-row-group"),
            Self::TableRow => (namespace::TABLE, "table-row"),
            Self::TableCell => (namespace::TABLE, "table-cell"),
            Self::CoveredTableCell => (namespace::TABLE, "covered-table-cell"),
        }
    }
}

impl Paragraph {
    /// An empty paragraph, `text:p` with `text`, a prefix bound to the text
    /// namespace ([`TextDocument::prefix`](crate::TextDocument::prefix)),
    /// styled `style`.
    ///
    /// # Panics
    ///
    /// If `text` is empty: no declaration would bind the element.
    pub fn new(text: &str, style: Option<&str>) -> Self {
        assert!(!text.is_empty(), "a paragraph needs a bound prefix");
        let mut paragraph = Self {
            element: Element {
                name: qualified(text, "p"),
                namespace: Some(Arc::from(namespace::TEXT)),
                attributes: Vec::new(),
                children: Vec::new(),
            },
            runs: Vec::new(),
            edited: false,
        };
        paragraph.set_style(style, text);
        paragraph
    }

    /// The paragraph `element`, its runs paid for from `budget`.
    pub fn from_element(element: &Element, budget: &mut TextBudget) -> Result<Self, OdfError> {
        Ok(Self {
            runs: read_runs(element, budget)?,
            element: element.clone(),
            edited: false,
        })
    }

    /// The runs of text and objects in the paragraph.
    pub fn runs(&self) -> &[Run] {
        &self.runs
    }

    /// Replaces the runs; the paragraph is then written from them.
    pub fn set_runs(&mut self, runs: Vec<Run>) {
        self.runs = runs;
        self.edited = true;
    }

    /// The paragraph style's name (`text:style-name`).
    pub fn style(&self) -> Option<&str> {
        self.element.attribute(namespace::TEXT, "style-name")
    }

    /// Sets or clears the paragraph style. `text` is a prefix bound to the
    /// text namespace, for the attribute if it is new.
    pub fn set_style(&mut self, style: Option<&str>, text: &str) {
        set_attribute(
            &mut self.element,
            "style-name",
            style.map(str::to_owned),
            text,
        );
    }

    /// The heading level, for a heading: 1 when a heading gives none.
    pub fn heading_level(&self) -> Option<u8> {
        if !self.element.is(namespace::TEXT, "h") {
            return None;
        }
        let level = self
            .element
            .attribute(namespace::TEXT, "outline-level")
            .and_then(|level| level.parse::<u8>().ok())
            .unwrap_or(1);
        Some(level.clamp(1, MAX_HEADING_LEVEL))
    }

    /// Makes the paragraph a heading of `level` (capped at
    /// [`MAX_HEADING_LEVEL`]), or a plain paragraph for `None`. `text` is a
    /// prefix bound to the text namespace, for the level if it is new.
    /// Its runs and other attributes stay, but those only a heading may
    /// have go when it becomes a paragraph.
    pub fn set_heading_level(&mut self, level: Option<u8>, text: &str) {
        // The element keeps its own prefix, which binds it already.
        let prefix = prefix_part(&self.element.name).to_owned();
        match level {
            Some(level) => {
                let level = level.clamp(1, MAX_HEADING_LEVEL);
                self.element.name = qualified(&prefix, "h");
                let level = Some(level.to_string());
                set_attribute(&mut self.element, "outline-level", level, text);
            }
            None if self.heading_level().is_some() => {
                self.element.name = qualified(&prefix, "p");
                for local in HEADING_ONLY {
                    set_attribute(&mut self.element, local, None, text);
                }
                self.element.children.retain(|child| !is_number(child));
                self.runs.retain(|run| match run {
                    Run::Object { node, .. } => !is_number(node),
                    Run::Text { .. } => true,
                });
            }
            None => {}
        }
    }

    /// An empty paragraph like this one, for the text after a split: the
    /// same element, style and attributes, but no ids (`xml:id`,
    /// `text:id`), which must stay unique, and no numbering restart.
    #[must_use]
    pub fn sibling(&self) -> Self {
        let mut element = Element {
            children: Vec::new(),
            ..self.element.clone()
        };
        // Ids stay unique; a heading's numbering restarts once.
        element.attributes.retain(|attribute| {
            !attribute.is(namespace::XML, "id")
                && !attribute.is(namespace::TEXT, "id")
                && !HEADING_ONLY[1..]
                    .iter()
                    .any(|local| attribute.is(namespace::TEXT, local))
        });
        Self {
            element,
            runs: Vec::new(),
            edited: true,
        }
    }

    /// The element to write: as read, unless the runs changed.
    pub fn to_element(&self) -> Element {
        let mut element = self.element.clone();
        if self.edited {
            write_runs(&mut element, &self.runs);
        }
        element
    }
}

impl Container {
    /// A container of `kind` with no attributes, named with `prefix`: one
    /// bound to the text namespace for lists and sections, to the table
    /// namespace for table parts.
    ///
    /// # Panics
    ///
    /// If `prefix` is empty: no declaration would bind the element.
    pub fn new(kind: ContainerKind, prefix: &str) -> Self {
        assert!(!prefix.is_empty(), "a container needs a bound prefix");
        let (namespace, local) = kind.name();
        Self {
            kind,
            wrapper: Wrapper {
                name: qualified(prefix, local),
                namespace: Some(Arc::from(namespace)),
                attributes: Vec::new(),
            },
            children: Vec::new(),
        }
    }
}

/// The blocks of `body` (`office:text`, or any container), their runs paid
/// for from `budget`.
pub fn read_blocks(body: &Element, budget: &mut TextBudget) -> Result<Vec<Block>, OdfError> {
    let mut blocks = Vec::with_capacity(body.children.len());
    for child in &body.children {
        let block = match child {
            Node::Element(element) if is_paragraph(element) => {
                Block::Paragraph(Paragraph::from_element(element, budget)?)
            }
            Node::Element(element) => match ContainerKind::from_element(element) {
                Some(kind) => Block::Container(Container {
                    kind,
                    wrapper: Wrapper::from_element(element),
                    children: read_blocks(element, budget)?,
                }),
                None => Block::Other(child.clone()),
            },
            other => Block::Other(other.clone()),
        };
        blocks.push(block);
    }
    Ok(blocks)
}

/// Replaces the content of `body` with `blocks`.
pub fn write_blocks(body: &mut Element, blocks: &[Block]) {
    body.children = blocks.iter().map(block_node).collect();
}

/// Whether `element` is a paragraph or a heading.
pub fn is_paragraph(element: &Element) -> bool {
    element.is(namespace::TEXT, "p") || element.is(namespace::TEXT, "h")
}

fn block_node(block: &Block) -> Node {
    match block {
        Block::Paragraph(paragraph) => Node::Element(paragraph.to_element()),
        Block::Container(container) => Node::Element(Element {
            name: container.wrapper.name.clone(),
            namespace: container.wrapper.namespace.clone(),
            attributes: container.wrapper.attributes.clone(),
            children: container.children.iter().map(block_node).collect(),
        }),
        Block::Other(node) => node.clone(),
    }
}

/// Sets (or, for `None`, removes) the attribute `local` of the text
/// namespace on `element`; a new one is named with `text`, a prefix bound
/// to it. An element in the default namespace can't lend its own: an
/// attribute without a prefix is in no namespace.
fn set_attribute(element: &mut Element, local: &str, value: Option<String>, text: &str) {
    set_text_attribute(&mut element.attributes, local, value, text);
}

/// Sets or clears the `text:` attribute `local` among `attributes`; `text`
/// is a prefix bound to the text namespace, for the attribute if it is new.
pub(crate) fn set_text_attribute(
    attributes: &mut Vec<Attribute>,
    local: &str,
    value: Option<String>,
    text: &str,
) {
    let position = attributes
        .iter()
        .position(|attribute| attribute.is(namespace::TEXT, local));
    match (position, value) {
        (Some(index), Some(value)) => {
            if let Some(attribute) = attributes.get_mut(index) {
                attribute.value = value;
            }
        }
        (Some(index), None) => {
            attributes.remove(index);
        }
        (None, Some(value)) => attributes.push(Attribute {
            name: qualified(text, local),
            namespace: Some(Arc::from(namespace::TEXT)),
            value,
        }),
        (None, None) => {}
    }
}

/// Whether `node` is a heading's `text:number`.
fn is_number(node: &Node) -> bool {
    matches!(node, Node::Element(element) if element.is(namespace::TEXT, "number"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Limits;
    use crate::XmlDocument;
    use crate::plain_text;

    const BODY: &str = concat!(
        r#"<office:text xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" "#,
        r#"xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" "#,
        r#"xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0">"#,
        r#"<text:h text:style-name="Heading_20_1" text:outline-level="1">Title</text:h>"#,
        "\n",
        r#"<text:list text:style-name="L1"><text:list-item><text:p>one   spaced</text:p>"#,
        r#"<text:list><text:list-item><text:p>nested</text:p></text:list-item></text:list>"#,
        r#"</text:list-item></text:list>"#,
        r#"<table:table table:name="T"><table:table-column table:number-columns-repeated="2"/>"#,
        r#"<table:table-row><table:table-cell table:number-columns-spanned="2"><text:p>cell</text:p>"#,
        r#"</table:table-cell><table:covered-table-cell/></table:table-row></table:table>"#,
        r#"<text:table-of-content><text:index-body><text:p>index</text:p></text:index-body></text:table-of-content>"#,
        r#"</office:text>"#,
    );

    fn body() -> Element {
        XmlDocument::parse(BODY, "content.xml", &Limits::default())
            .expect("the body reads")
            .root
    }

    fn blocks() -> Vec<Block> {
        read_blocks(&body(), &mut TextBudget::new(&Limits::default())).expect("the blocks read")
    }

    #[test]
    fn blocks_follow_the_structure() {
        let blocks = blocks();
        let kinds: Vec<&str> = blocks
            .iter()
            .map(|block| match block {
                Block::Paragraph(_) => "paragraph",
                Block::Container(container) if container.kind == ContainerKind::List => "list",
                Block::Container(container) if container.kind == ContainerKind::Table => "table",
                Block::Container(_) => "container",
                Block::Other(_) => "other",
            })
            .collect();
        assert_eq!(
            kinds,
            ["paragraph", "other", "list", "table", "other"],
            "the whitespace and the index are kept whole"
        );
        let Some(Block::Paragraph(title)) = blocks.first() else {
            panic!("a title first");
        };
        assert_eq!(
            (
                title.heading_level(),
                title.style(),
                plain_text(title.runs())
            ),
            (Some(1), Some("Heading_20_1"), "Title".to_owned()),
            "the heading"
        );
        let Some(Block::Container(table)) = blocks.get(3) else {
            panic!("a table");
        };
        assert!(
            matches!(table.children.first(), Some(Block::Other(_))),
            "the column definition is kept whole"
        );
    }

    #[test]
    fn untouched_blocks_write_back_exactly() {
        let original = body();
        let mut written = original.clone();
        write_blocks(&mut written, &blocks());
        assert_eq!(written, original, "the same tree");
    }

    #[test]
    fn edited_paragraphs_are_rebuilt_and_keep_their_attributes() {
        let mut blocks = blocks();
        let Some(Block::Paragraph(title)) = blocks.first_mut() else {
            panic!("a title first");
        };
        title.set_runs(vec![Run::Text {
            text: "New  title".to_owned(),
            wrappers: Vec::new(),
        }]);
        title.set_heading_level(Some(2), "text");
        let mut written = body();
        write_blocks(&mut written, &blocks);
        let again = read_blocks(&written, &mut TextBudget::new(&Limits::default()))
            .expect("the blocks read again");
        let Some(Block::Paragraph(title)) = again.first() else {
            panic!("a title first");
        };
        assert_eq!(
            (
                title.heading_level(),
                title.style(),
                plain_text(title.runs())
            ),
            (Some(2), Some("Heading_20_1"), "New  title".to_owned()),
            "text, level and style"
        );
        assert_eq!(again.get(2), blocks.get(2), "the list is untouched");
    }

    #[test]
    fn headings_become_paragraphs_and_back() {
        let mut paragraph = Paragraph::new("text", Some("Standard"));
        assert_eq!(
            paragraph.heading_level(),
            None,
            "a new paragraph isn't a heading"
        );
        paragraph.set_heading_level(Some(200), "text");
        assert_eq!(
            paragraph.heading_level(),
            Some(MAX_HEADING_LEVEL),
            "levels are capped"
        );
        paragraph.set_heading_level(None, "text");
        let element = paragraph.to_element();
        assert_eq!(
            (element.name.as_str(), element.attributes.len()),
            ("text:p", 1),
            "back to text:p with only its style"
        );
        paragraph.set_style(None, "text");
        assert_eq!(paragraph.style(), None, "the style can be cleared");
    }

    #[test]
    fn new_attributes_take_a_bound_prefix() {
        let body = XmlDocument::parse(
            concat!(
                r#"<o:text xmlns:o="urn:oasis:names:tc:opendocument:xmlns:office:1.0" "#,
                r#"xmlns:t="urn:oasis:names:tc:opendocument:xmlns:text:1.0">"#,
                r#"<p xmlns="urn:oasis:names:tc:opendocument:xmlns:text:1.0">x  y</p>"#,
                r#"<t:h t:outline-level="2" t:restart-numbering="true"><t:number>1.</t:number>y</t:h>"#,
                "</o:text>",
            ),
            "content.xml",
            &Limits::default(),
        )
        .expect("the body reads")
        .root;
        let mut blocks =
            read_blocks(&body, &mut TextBudget::new(&Limits::default())).expect("the blocks read");
        for block in &mut blocks {
            if let Block::Paragraph(paragraph) = block {
                paragraph.set_style(Some("Standard"), "t");
            }
        }
        if let Some(Block::Paragraph(plain)) = blocks.first_mut() {
            plain.set_heading_level(Some(3), "t");
            plain.set_runs(vec![Run::Text {
                text: "x   y".to_owned(),
                wrappers: Vec::new(),
            }]);
        }
        if let Some(Block::Paragraph(heading)) = blocks.get_mut(1) {
            heading.set_heading_level(None, "t");
        }
        let mut written = body;
        write_blocks(&mut written, &blocks);
        let text = XmlDocument {
            declaration: false,
            prolog: Vec::new(),
            root: written,
            epilog: Vec::new(),
        }
        .to_xml()
        .expect("the body writes");
        for leftover in [" style-name=", " c=", "restart-numbering", "t:number"] {
            assert!(!text.contains(leftover), "no {leftover} in {text}");
        }
        let again = XmlDocument::parse(&text, "content.xml", &Limits::default()).expect("it reads");
        let again = read_blocks(&again.root, &mut TextBudget::new(&Limits::default()))
            .expect("the blocks read again");
        let mut shown = Vec::new();
        for block in &again {
            if let Block::Paragraph(paragraph) = block {
                shown.push((
                    paragraph.heading_level(),
                    paragraph.style(),
                    plain_text(paragraph.runs()),
                ));
            }
        }
        assert_eq!(
            shown,
            [
                (Some(3), Some("Standard"), "x   y".to_owned()),
                (None, Some("Standard"), "y".to_owned()),
            ],
            "levels, styles and spaces read back"
        );
    }
}
