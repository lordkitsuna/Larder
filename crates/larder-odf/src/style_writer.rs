//! Formatting written as automatic styles: the elements Larder adds to a
//! document's `office:automatic-styles`.

use std::sync::Arc;

use crate::Align;
use crate::Attribute;
use crate::Element;
use crate::Node;
use crate::ParagraphProperties;
use crate::TextPosition;
use crate::TextProperties;
use crate::namespace;

/// How many levels a list style describes; OpenDocument allows ten.
const LIST_LEVELS: u8 = 10;

/// The bullets of a bulleted list, by level, repeating.
const BULLETS: [&str; 3] = ["\u{2022}", "\u{25E6}", "\u{25AA}"];

/// The numbering of a numbered list, by level, repeating.
const NUMBER_FORMATS: [&str; 3] = ["1", "a", "i"];

/// The kind of marker a list style gives its items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ListKind {
    /// Bullets.
    Bulleted,
    /// Numbers.
    Numbered,
}

/// The prefixes `content.xml` binds to the namespaces styles use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Prefixes {
    pub(crate) style: String,
    pub(crate) fo: String,
    pub(crate) text: String,
    pub(crate) table: String,
}

/// The namespaces new styles are written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Space {
    Style,
    Fo,
    Text,
    Table,
}

impl Space {
    fn uri(self) -> &'static str {
        match self {
            Space::Style => namespace::STYLE,
            Space::Fo => namespace::FO,
            Space::Text => namespace::TEXT,
            Space::Table => namespace::TABLE,
        }
    }
}

/// Builds elements and attributes under one set of prefixes.
struct Builder<'p> {
    prefixes: &'p Prefixes,
}

impl Builder<'_> {
    fn element(&self, space: Space, local: &str, attributes: Vec<Attribute>) -> Element {
        Element {
            name: format!("{}:{local}", self.prefix(space)),
            namespace: Some(Arc::from(space.uri())),
            attributes,
            children: Vec::new(),
        }
    }

    fn attribute(&self, space: Space, local: &str, value: &str) -> Attribute {
        Attribute {
            name: format!("{}:{local}", self.prefix(space)),
            namespace: Some(Arc::from(space.uri())),
            value: value.to_owned(),
        }
    }

    fn prefix(&self, space: Space) -> &str {
        match space {
            Space::Style => &self.prefixes.style,
            Space::Fo => &self.prefixes.fo,
            Space::Text => &self.prefixes.text,
            Space::Table => &self.prefixes.table,
        }
    }

    /// A `style:style` named `name` of `family`, holding `properties`.
    fn style(
        &self,
        name: &str,
        family: &str,
        parent: Option<&str>,
        properties: Element,
    ) -> Element {
        let mut attributes = vec![
            self.attribute(Space::Style, "name", name),
            self.attribute(Space::Style, "family", family),
        ];
        if let Some(parent) = parent {
            attributes.push(self.attribute(Space::Style, "parent-style-name", parent));
        }
        let mut style = self.element(Space::Style, "style", attributes);
        style.children.push(Node::Element(properties));
        style
    }
}

/// A table style named `name`: as wide as the text area, as a word
/// processor's new table is.
pub(crate) fn table_style(prefixes: &Prefixes, name: &str) -> Element {
    let builder = Builder { prefixes };
    let properties = builder.element(
        Space::Style,
        "table-properties",
        vec![builder.attribute(Space::Table, "align", "margins")],
    );
    builder.style(name, "table", None, properties)
}

/// A table cell style named `name`: a thin black border and a little
/// padding, as a word processor's new table has.
pub(crate) fn table_cell_style(prefixes: &Prefixes, name: &str) -> Element {
    let builder = Builder { prefixes };
    let properties = builder.element(
        Space::Style,
        "table-cell-properties",
        vec![
            builder.attribute(Space::Fo, "padding", "0.1cm"),
            builder.attribute(Space::Fo, "border", "0.5pt solid #000000"),
        ],
    );
    builder.style(name, "table-cell", None, properties)
}

/// A text style named `name` setting `properties`. Bold, italic and size
/// are set for Asian and complex scripts too, as word processors do.
pub(crate) fn text_style(prefixes: &Prefixes, name: &str, properties: &TextProperties) -> Element {
    let builder = Builder { prefixes };
    let mut attributes = Vec::new();
    let mut set = |space: Space, local: &str, value: &str| {
        attributes.push(builder.attribute(space, local, value));
    };
    if let Some(bold) = properties.bold {
        let weight = if bold { "bold" } else { "normal" };
        set(Space::Fo, "font-weight", weight);
        set(Space::Style, "font-weight-asian", weight);
        set(Space::Style, "font-weight-complex", weight);
    }
    if let Some(italic) = properties.italic {
        let style = if italic { "italic" } else { "normal" };
        set(Space::Fo, "font-style", style);
        set(Space::Style, "font-style-asian", style);
        set(Space::Style, "font-style-complex", style);
    }
    if let Some(underline) = properties.underline {
        if underline {
            set(Space::Style, "text-underline-style", "solid");
            set(Space::Style, "text-underline-width", "auto");
            set(Space::Style, "text-underline-color", "font-color");
        } else {
            set(Space::Style, "text-underline-style", "none");
        }
    }
    if let Some(strikethrough) = properties.strikethrough {
        if strikethrough {
            set(Space::Style, "text-line-through-style", "solid");
            set(Space::Style, "text-line-through-type", "single");
        } else {
            set(Space::Style, "text-line-through-style", "none");
        }
    }
    if let Some(family) = properties.font_family.as_deref().and_then(quote_family) {
        set(Space::Fo, "font-family", &family);
    }
    if let Some(size) = &properties.font_size {
        set(Space::Fo, "font-size", size);
        set(Space::Style, "font-size-asian", size);
        set(Space::Style, "font-size-complex", size);
    }
    if let Some(color) = &properties.color {
        set(Space::Fo, "color", color);
    }
    if let Some(highlight) = &properties.highlight {
        set(Space::Fo, "background-color", highlight);
    }
    if let Some(position) = properties.position {
        let position = match position {
            TextPosition::Normal => "0% 100%",
            TextPosition::Super => "super 58%",
            TextPosition::Sub => "sub 58%",
        };
        set(Space::Style, "text-position", position);
    }
    let properties = builder.element(Space::Style, "text-properties", attributes);
    builder.style(name, "text", None, properties)
}

/// A paragraph style named `name`, over the common style `parent`, setting
/// `properties`.
pub(crate) fn paragraph_style(
    prefixes: &Prefixes,
    name: &str,
    parent: Option<&str>,
    properties: &ParagraphProperties,
) -> Element {
    let builder = Builder { prefixes };
    let attributes = paragraph_attributes(&builder, properties);
    let properties = builder.element(Space::Style, "paragraph-properties", attributes);
    builder.style(name, "paragraph", parent, properties)
}

/// A copy of `base`, an automatic paragraph style, named `name`, with
/// `properties` set over its own. Everything else it sets (text
/// properties, a list style, its common parent) stays.
pub(crate) fn paragraph_style_over(
    prefixes: &Prefixes,
    name: &str,
    base: &Element,
    properties: &ParagraphProperties,
) -> Element {
    let builder = Builder { prefixes };
    let mut style = base.clone();
    for attribute in &mut style.attributes {
        if attribute.is(namespace::STYLE, "name") {
            attribute.value = name.to_owned();
        }
    }
    let position = style.children.iter().position(|child| {
        matches!(child, Node::Element(element) if element.is(namespace::STYLE, "paragraph-properties"))
    });
    let index = position.unwrap_or_else(|| {
        let empty = builder.element(Space::Style, "paragraph-properties", Vec::new());
        style.children.push(Node::Element(empty));
        style.children.len() - 1
    });
    if let Some(Node::Element(existing)) = style.children.get_mut(index) {
        for attribute in paragraph_attributes(&builder, properties) {
            let namespace = attribute.namespace.as_deref().unwrap_or_default();
            let local = attribute.local_name().to_owned();
            existing.attributes.retain(|old| !old.is(namespace, &local));
            existing.attributes.push(attribute);
        }
    }
    style
}

/// The attributes of `style:paragraph-properties` setting `properties`.
fn paragraph_attributes(builder: &Builder<'_>, properties: &ParagraphProperties) -> Vec<Attribute> {
    let mut attributes = Vec::new();
    if let Some(align) = properties.align {
        let align = match align {
            Align::Start => "start",
            Align::End => "end",
            Align::Left => "left",
            Align::Right => "right",
            Align::Center => "center",
            Align::Justify => "justify",
        };
        attributes.push(builder.attribute(Space::Fo, "text-align", align));
    }
    let lengths = [
        ("margin-left", &properties.margin_left),
        ("margin-right", &properties.margin_right),
        ("margin-top", &properties.margin_top),
        ("margin-bottom", &properties.margin_bottom),
        ("text-indent", &properties.text_indent),
    ];
    for (local, value) in lengths {
        if let Some(value) = value {
            attributes.push(builder.attribute(Space::Fo, local, value));
        }
    }
    if let Some(page_break) = properties.page_break_before {
        let value = if page_break { "page" } else { "auto" };
        attributes.push(builder.attribute(Space::Fo, "break-before", value));
    }
    attributes
}

/// A list style named `name` of `kind`, for all ten levels, indented a
/// quarter inch a level.
pub(crate) fn list_style(prefixes: &Prefixes, name: &str, kind: ListKind) -> Element {
    let builder = Builder { prefixes };
    let mut style = builder.element(
        Space::Text,
        "list-style",
        vec![builder.attribute(Space::Style, "name", name)],
    );
    for level in 1..=LIST_LEVELS {
        let index = usize::from(level - 1) % BULLETS.len();
        let mut attributes = vec![builder.attribute(Space::Text, "level", &level.to_string())];
        let local = match kind {
            ListKind::Bulleted => {
                let bullet = BULLETS.get(index).copied().unwrap_or("\u{2022}");
                attributes.push(builder.attribute(Space::Text, "bullet-char", bullet));
                "list-level-style-bullet"
            }
            ListKind::Numbered => {
                let format = NUMBER_FORMATS.get(index).copied().unwrap_or("1");
                attributes.push(builder.attribute(Space::Style, "num-suffix", "."));
                attributes.push(builder.attribute(Space::Style, "num-format", format));
                "list-level-style-number"
            }
        };
        let mut level_style = builder.element(Space::Text, local, attributes);
        let indent = f64::from(level) * 0.25 + 0.25;
        let alignment = builder.element(
            Space::Style,
            "list-level-label-alignment",
            vec![
                builder.attribute(Space::Text, "label-followed-by", "listtab"),
                builder.attribute(
                    Space::Text,
                    "list-tab-stop-position",
                    &format!("{indent}in"),
                ),
                builder.attribute(Space::Fo, "text-indent", "-0.25in"),
                builder.attribute(Space::Fo, "margin-left", &format!("{indent}in")),
            ],
        );
        let mut level_properties = builder.element(
            Space::Style,
            "list-level-properties",
            vec![builder.attribute(
                Space::Text,
                "list-level-position-and-space-mode",
                "label-alignment",
            )],
        );
        level_properties.children.push(Node::Element(alignment));
        level_style.children.push(Node::Element(level_properties));
        style.children.push(Node::Element(level_style));
    }
    style
}

/// Whether two style elements say the same thing, their names aside:
/// the same element, the same attributes in any order, and the same
/// children.
pub(crate) fn same_style(a: &Element, b: &Element) -> bool {
    let (a_children, b_children) = (child_elements(a), child_elements(b));
    // Text or comments inside a style are something this can't compare.
    a.namespace == b.namespace
        && a.local_name() == b.local_name()
        && style_attributes(a) == style_attributes(b)
        && a_children.len() == a.children.len()
        && b_children.len() == b.children.len()
        && a_children.len() == b_children.len()
        && a_children
            .into_iter()
            .zip(b_children)
            .all(|(a, b)| same_style(a, b))
}

/// The attributes of `element` but its name, sorted.
fn style_attributes(element: &Element) -> Vec<(Option<&str>, &str, &str)> {
    let mut attributes: Vec<(Option<&str>, &str, &str)> = element
        .attributes
        .iter()
        .filter(|attribute| !attribute.is(namespace::STYLE, "name"))
        .map(|attribute| {
            (
                attribute.namespace.as_deref(),
                attribute.local_name(),
                attribute.value.as_str(),
            )
        })
        .collect();
    attributes.sort_unstable();
    attributes
}

fn child_elements(element: &Element) -> Vec<&Element> {
    element.elements().collect()
}

/// A font family as `fo:font-family` wants it: bare when it is a plain
/// identifier (a letter, then letters, digits and hyphens), quoted
/// otherwise; `None` for an empty name. A name holding both kinds of
/// quote loses its double quotes.
fn quote_family(family: &str) -> Option<String> {
    let family = family.trim();
    let mut chars = family.chars();
    let first = chars.next()?;
    let plain = first.is_alphabetic() && chars.all(|c| c.is_alphanumeric() || c == '-');
    let quoted = if plain {
        family.to_owned()
    } else if family.contains('\'') {
        format!("\"{}\"", family.replace('"', ""))
    } else {
        format!("'{family}'")
    };
    Some(quoted)
}
