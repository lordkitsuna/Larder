//! Formatting written as automatic styles: the elements Larder adds to a
//! document's `office:automatic-styles`.

use std::sync::Arc;

use serde::Deserialize;
use serde::Serialize;

use crate::Align;
use crate::Attribute;
use crate::Borders;
use crate::CellFormat;
use crate::Element;
use crate::Node;
use crate::ParagraphProperties;
use crate::TextPosition;
use crate::TextProperties;
use crate::VerticalAlign;
use crate::namespace;

/// How many levels a list style describes; OpenDocument allows ten.
const LIST_LEVELS: u8 = 10;

/// The bullets of a bulleted list, by level, repeating.
const BULLETS: [&str; 3] = ["\u{2022}", "\u{25E6}", "\u{25AA}"];

/// The numbering of a numbered list, by level, repeating.
const NUMBER_FORMATS: [&str; 3] = ["1", "a", "i"];

/// The kind of marker a list style gives its items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
    let attributes = text_attributes(&builder, properties);
    let properties = builder.element(Space::Style, "text-properties", attributes);
    builder.style(name, "text", None, properties)
}

/// The attributes of `style:text-properties` setting `properties`.
fn text_attributes(builder: &Builder<'_>, properties: &TextProperties) -> Vec<Attribute> {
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
    attributes
}

/// The order the properties of a table cell, column or row style come in.
const PROPERTIES_ORDER: [&str; 5] = [
    "table-column-properties",
    "table-row-properties",
    "table-cell-properties",
    "paragraph-properties",
    "text-properties",
];

/// A style of `family` named `name`: a copy of `base`, an automatic
/// style, if given, else a new one over the common style `parent`.
fn style_from(
    builder: &Builder<'_>,
    name: &str,
    family: &str,
    base: Option<&Element>,
    parent: Option<&str>,
) -> Element {
    match base {
        Some(base) => {
            let mut style = base.clone();
            for attribute in &mut style.attributes {
                if attribute.is(namespace::STYLE, "name") {
                    name.clone_into(&mut attribute.value);
                }
            }
            style
        }
        None => {
            let mut attributes = vec![
                builder.attribute(Space::Style, "name", name),
                builder.attribute(Space::Style, "family", family),
            ];
            if let Some(parent) = parent {
                attributes.push(builder.attribute(Space::Style, "parent-style-name", parent));
            }
            builder.element(Space::Style, "style", attributes)
        }
    }
}

/// Sets `attributes` on the child `local` of `style` (a properties
/// element), added in its place if missing; each replaces the one of its
/// name there.
fn set_properties(
    builder: &Builder<'_>,
    style: &mut Element,
    local: &str,
    attributes: Vec<Attribute>,
) {
    if attributes.is_empty() {
        return;
    }
    let properties = properties_mut(builder, style, local);
    for attribute in attributes {
        let namespace = attribute.namespace.as_deref().unwrap_or_default();
        let name = attribute.local_name().to_owned();
        properties
            .attributes
            .retain(|old| !old.is(namespace, &name));
        properties.attributes.push(attribute);
    }
}

/// The child `local` of `style`, added where [`PROPERTIES_ORDER`] puts it
/// if missing.
fn properties_mut<'s>(
    builder: &Builder<'_>,
    style: &'s mut Element,
    local: &str,
) -> &'s mut Element {
    let rank = |name: &str| PROPERTIES_ORDER.iter().position(|known| *known == name);
    let position = style.children.iter().position(
        |child| matches!(child, Node::Element(element) if element.is(namespace::STYLE, local)),
    );
    let index = position.unwrap_or_else(|| {
        let after = style
            .children
            .iter()
            .position(|child| match child {
                Node::Element(element)
                    if element.namespace.as_deref() == Some(namespace::STYLE) =>
                {
                    rank(element.local_name()) > rank(local)
                }
                _ => false,
            })
            .unwrap_or(style.children.len());
        let empty = builder.element(Space::Style, local, Vec::new());
        style.children.insert(after, Node::Element(empty));
        after
    });
    match style.children.get_mut(index) {
        Some(Node::Element(element)) => element,
        // Just found or made.
        _ => unreachable!("properties at {index}"),
    }
}

/// A table cell style named `name` setting `format` over `base` (an
/// automatic cell style, copied) or the common style `parent`. What
/// `format` leaves `None` is as the base has it.
pub(crate) fn cell_style(
    prefixes: &Prefixes,
    name: &str,
    base: Option<&Element>,
    parent: Option<&str>,
    format: &CellFormat,
) -> Element {
    let builder = Builder { prefixes };
    let mut style = style_from(&builder, name, "table-cell", base, parent);
    if let Some(data_style) = &format.cell.data_style {
        style
            .attributes
            .retain(|old| !old.is(namespace::STYLE, "data-style-name"));
        style
            .attributes
            .push(builder.attribute(Space::Style, "data-style-name", data_style));
    }
    let cell = &format.cell;
    let mut attributes = Vec::new();
    if let Some(background) = &cell.background {
        attributes.push(builder.attribute(Space::Fo, "background-color", background));
    }
    if let Some(vertical) = cell.vertical {
        let vertical = match vertical {
            VerticalAlign::Top => "top",
            VerticalAlign::Middle => "middle",
            VerticalAlign::Bottom => "bottom",
        };
        attributes.push(builder.attribute(Space::Style, "vertical-align", vertical));
    }
    if let Some(wrap) = cell.wrap {
        let wrap = if wrap { "wrap" } else { "no-wrap" };
        attributes.push(builder.attribute(Space::Fo, "wrap-option", wrap));
    }
    if format.align.is_some() {
        attributes.push(builder.attribute(Space::Style, "text-align-source", "fix"));
    }
    set_properties(&builder, &mut style, "table-cell-properties", attributes);
    set_borders(&builder, &mut style, &cell.borders);
    let paragraph = ParagraphProperties {
        align: format.align,
        ..ParagraphProperties::default()
    };
    set_properties(
        &builder,
        &mut style,
        "paragraph-properties",
        paragraph_attributes(&builder, &paragraph),
    );
    set_properties(
        &builder,
        &mut style,
        "text-properties",
        text_attributes(&builder, &format.text),
    );
    // A font face named in the base would win over the family set.
    if format.text.font_family.is_some() {
        properties_mut(&builder, &mut style, "text-properties")
            .attributes
            .retain(|old| !old.is(namespace::STYLE, "font-name"));
    }
    style
}

/// Sets the sides `borders` gives on `style`'s cell properties: one
/// `fo:border` there for all four is split into sides first, and four
/// equal sides are written as one `fo:border`.
fn set_borders(builder: &Builder<'_>, style: &mut Element, borders: &Borders) {
    let wanted = [
        ("border-top", &borders.top),
        ("border-right", &borders.right),
        ("border-bottom", &borders.bottom),
        ("border-left", &borders.left),
    ];
    if wanted.iter().all(|(_, side)| side.is_none()) {
        return;
    }
    let properties = properties_mut(builder, style, "table-cell-properties");
    let all = properties
        .attribute(namespace::FO, "border")
        .map(str::to_owned);
    let mut sides: Vec<(&str, Option<String>)> = wanted
        .iter()
        .map(|(local, side)| {
            let had = properties
                .attribute(namespace::FO, local)
                .map(str::to_owned)
                .or_else(|| all.clone());
            (*local, side.as_ref().cloned().or(had))
        })
        .collect();
    properties.attributes.retain(|old| {
        !(old.is(namespace::FO, "border")
            || wanted.iter().any(|(local, _)| old.is(namespace::FO, local)))
    });
    let first = sides.first().and_then(|(_, side)| side.clone());
    if first.is_some() && sides.iter().all(|(_, side)| *side == first) {
        sides = vec![("border", first)];
    }
    for (local, side) in sides {
        if let Some(side) = side {
            properties
                .attributes
                .push(builder.attribute(Space::Fo, local, &side));
        }
    }
}

/// A column style named `name`, `width` wide, over `base` (an automatic
/// column style, copied) if given.
pub(crate) fn column_style(
    prefixes: &Prefixes,
    name: &str,
    base: Option<&Element>,
    width: &str,
) -> Element {
    let builder = Builder { prefixes };
    let mut style = style_from(&builder, name, "table-column", base, None);
    let mut attributes = vec![builder.attribute(Space::Style, "column-width", width)];
    if base.is_none() {
        attributes.insert(0, builder.attribute(Space::Fo, "break-before", "auto"));
    }
    set_properties(&builder, &mut style, "table-column-properties", attributes);
    style
}

/// A row style named `name` over `base` (an automatic row style, copied)
/// if given: `height` high, or fitting its contents if `None`.
pub(crate) fn row_style(
    prefixes: &Prefixes,
    name: &str,
    base: Option<&Element>,
    height: Option<&str>,
) -> Element {
    let builder = Builder { prefixes };
    let mut style = style_from(&builder, name, "table-row", base, None);
    let mut attributes = Vec::new();
    if base.is_none() {
        attributes.push(builder.attribute(Space::Fo, "break-before", "auto"));
    }
    if let Some(height) = height {
        attributes.push(builder.attribute(Space::Style, "row-height", height));
    }
    let fits = if height.is_some() { "false" } else { "true" };
    attributes.push(builder.attribute(Space::Style, "use-optimal-row-height", fits));
    set_properties(&builder, &mut style, "table-row-properties", attributes);
    style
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

/// What a style element says, its names aside, as a key: two styles
/// with equal keys are the same element with the same attributes in any
/// order and the same children and text (a data style's `number:text`).
/// `None` for a style holding comments or processing instructions,
/// which this doesn't compare.
pub(crate) fn style_key(element: &Element) -> Option<String> {
    let mut key = String::new();
    write_key(element, &mut key)?;
    Some(key)
}

fn write_key(element: &Element, key: &mut String) -> Option<()> {
    use std::fmt::Write as _;
    // Debug quoting keeps the parts apart, whatever they hold.
    // Writing to a String can't fail.
    let _ = write!(
        key,
        "({:?} {:?} {:?} [",
        element.namespace.as_deref(),
        element.local_name(),
        style_attributes(element)
    );
    for child in &element.children {
        match child {
            Node::Element(child) => write_key(child, key)?,
            Node::Text(text) => {
                // Writing to a String can't fail.
                let _ = write!(key, "{text:?}");
            }
            Node::Comment(_) | Node::ProcessingInstruction(_) => return None,
        }
    }
    key.push_str("])");
    Some(())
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
