//! A text document as HTML: one continuous page at the document's width
//! and margins (the owner's choice, D-076).
//!
//! The document is hostile input, so nothing from it reaches the HTML
//! unchecked: text and attribute values are escaped; CSS values must be
//! plain lengths, `#rrggbb` colours or font names of ordinary characters;
//! links must be `http`, `https` or `mailto`. Anything else is left out.
//! The work is bounded too: the HTML stops at [`MAX_HTML`] bytes, and
//! table spans at [`MAX_SPAN_AREA`] grid cells, so a small hostile file
//! can't make a huge page or one that hangs the browser.

use std::collections::HashMap;
use std::rc::Rc;

use crate::Block;
use crate::Container;
use crate::ContainerKind;
use crate::Element;
use crate::ListKind;
use crate::Node;
use crate::Paragraph;
use crate::ParagraphProperties;
use crate::Run;
use crate::StyleSheet;
use crate::TextDocument;
use crate::TextPosition;
use crate::TextProperties;
use crate::list_markers;
use crate::namespace;

/// The largest HTML [`render_html`] makes. A document that would need more
/// isn't rendered.
pub const MAX_HTML: usize = 8 << 20;

/// The most columns or rows one table cell spans here.
const MAX_SPAN: u64 = 1_000;

/// The most grid cells all spanning table cells may cover together, over
/// the whole document. Tables past it are shown without their spans: each
/// cell then takes one place, as many as there are cells in the file.
pub const MAX_SPAN_AREA: u64 = 1_000_000;

/// Where the page loads a document's pictures from (D-081). Without a
/// base, pictures show as a placeholder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PictureLinks {
    /// The URL a picture's part name is appended to (its characters are
    /// URL-safe as [`is_picture_part`] admits them).
    pub base: Option<String>,
    /// Pictures not saved yet: part name to URL (a `blob:` URL in the
    /// browser).
    pub local: HashMap<String, String>,
}

/// The extensions of the picture types a page shows, with their types.
const PICTURE_TYPES: [(&str, &str); 6] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("bmp", "image/bmp"),
];

/// Whether `part` names a picture a page may show from inside a package:
/// a relative path of letters, digits, `.`, `_`, `-` and `/`, without
/// `..`, ending in a raster picture's extension. (Drawings such as SVG,
/// WMF and EMF are left out: they show as a placeholder.)
#[must_use]
pub fn is_picture_part(part: &str) -> bool {
    let plain = part
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'));
    let extension = part
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase());
    plain
        && !part.is_empty()
        && part.len() <= 255
        && !part.starts_with('/')
        && !part
            .split('/')
            .any(|piece| piece.is_empty() || piece == "..")
        && extension
            .is_some_and(|extension| PICTURE_TYPES.iter().any(|(known, _)| *known == extension))
}

/// The media type of a raster picture from its first bytes, whatever its
/// name says: PNG, JPEG, GIF, WebP or BMP. `None` for anything else.
#[must_use]
pub fn picture_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.len() >= 14 && bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else {
        None
    }
}

/// [`render_html`], with pictures loaded from `pictures`.
pub fn render_html_with(
    document: &TextDocument,
    blocks: &[Block],
    pictures: &PictureLinks,
) -> Option<String> {
    render_with(Renderer::new(document, pictures), document, blocks)
}

/// `blocks` of `document` (its body, perhaps edited) as HTML, or `None` if
/// that would be larger than [`MAX_HTML`]. Pictures show as a placeholder
/// ([`render_html_with`] loads them).
///
/// Each paragraph carries `data-p`, its index in reading order (the order
/// of [`TextDocument::paragraphs`]), for the editor to find it by.
pub fn render_html(document: &TextDocument, blocks: &[Block]) -> Option<String> {
    let none = PictureLinks::default();
    render_with(Renderer::new(document, &none), document, blocks)
}

fn render_with(
    mut renderer: Renderer<'_>,
    document: &TextDocument,
    blocks: &[Block],
) -> Option<String> {
    let layout = document.page_layout();
    let mut style = Css::default();
    style.length("max-width", &layout.width);
    for (property, value) in [
        ("padding-top", &layout.margin_top),
        ("padding-bottom", &layout.margin_bottom),
        ("padding-left", &layout.margin_left),
        ("padding-right", &layout.margin_right),
    ] {
        style.length(property, value);
    }
    renderer.out.push_str("<div class=\"odt-page\"");
    renderer.style_attribute(&style);
    renderer.out.push('>');
    renderer.blocks(blocks, &Context::default());
    renderer.out.push_str("</div>");
    (!renderer.full()).then_some(renderer.out)
}

/// `paragraph` alone as HTML, numbered `index`: what [`render_html`] writes
/// for it there, for the editor to put in place of the old one.
pub fn render_paragraph(
    document: &TextDocument,
    paragraph: &Paragraph,
    index: usize,
    pictures: &PictureLinks,
) -> String {
    let mut renderer = Renderer::new(document, pictures);
    renderer.paragraphs = index;
    renderer.paragraph(paragraph);
    renderer.out
}

/// How many places an object takes in a paragraph's offsets: one if it
/// shows, none if it shows nothing (a bookmark, an empty field).
pub(crate) fn object_shows(node: &Node) -> bool {
    object_html(&mut String::new(), node, None)
}

/// Where a block is written, and the list around it.
#[derive(Debug, Clone, Default)]
struct Context {
    place: Place,
    /// The list style in force.
    list_style: Option<Rc<str>>,
    /// How deep in lists, from 1 in the outermost.
    list_level: usize,
    /// Whether table cells keep their spans.
    spans: bool,
}

/// What HTML may stand where a block goes. A block that can't stand there
/// is wrapped in what can (a stray paragraph in a list in an `li`, in a
/// table row in a `td`), so the browser never moves it elsewhere.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Place {
    /// Paragraphs and other blocks: the page, a section, a cell, an item.
    #[default]
    Flow,
    /// Inside `ul` or `ol`: only `li`.
    List,
    /// Inside `thead` or `tbody`: only `tr`.
    Rows,
    /// Inside `tr`: only `td`.
    Row,
}

impl Context {
    fn at(&self, place: Place) -> Self {
        Self {
            place,
            ..self.clone()
        }
    }
}

struct Renderer<'d> {
    document: &'d TextDocument,
    pictures: &'d PictureLinks,
    /// What marks each level of each list style, worked out once, at the
    /// first list.
    list_markers: Option<HashMap<&'d str, [Option<ListKind>; 10]>>,
    /// Whether something didn't fit in [`MAX_HTML`].
    too_large: bool,
    sheet: &'d StyleSheet,
    out: String,
    /// Paragraphs met so far, written or not.
    paragraphs: usize,
    /// What remains of [`MAX_SPAN_AREA`].
    span_area: u64,
}

impl<'d> Renderer<'d> {
    fn new(document: &'d TextDocument, pictures: &'d PictureLinks) -> Self {
        Self {
            document,
            pictures,
            list_markers: None,
            too_large: false,
            sheet: document.style_sheet(),
            out: String::new(),
            paragraphs: 0,
            span_area: MAX_SPAN_AREA,
        }
    }

    /// Whether the HTML is already too large; then nothing more is written.
    fn full(&self) -> bool {
        self.too_large || self.out.len() > MAX_HTML
    }

    /// Whether `length` more bytes still fit; if not, the HTML is too
    /// large and nothing more is written.
    fn fits(&mut self, length: usize) -> bool {
        self.too_large |= self.out.len().saturating_add(length) > MAX_HTML;
        !self.too_large
    }

    fn blocks(&mut self, blocks: &[Block], context: &Context) {
        match context.place {
            Place::Row => self.row(blocks, context),
            Place::Flow | Place::List | Place::Rows => {
                for block in blocks {
                    self.block(block, context);
                }
            }
        }
    }

    fn block(&mut self, block: &Block, context: &Context) {
        if self.full() {
            return;
        }
        let kind = match block {
            Block::Container(container) => Some(container.kind),
            Block::Paragraph(_) | Block::Other(_) => None,
        };
        let (open, close) = match (context.place, kind) {
            (Place::Flow, _)
            | (Place::List, Some(ContainerKind::ListItem | ContainerKind::ListHeader))
            | (
                Place::Rows,
                Some(
                    ContainerKind::TableRow
                    | ContainerKind::TableHeaderRows
                    | ContainerKind::TableRows
                    | ContainerKind::TableRowGroup,
                ),
            ) => ("", ""),
            (Place::List, _) => ("<li class=\"odt-list-header\">", "</li>"),
            (Place::Rows, _) => ("<tr><td>", "</td></tr>"),
            // Rows lay out their own cells.
            (Place::Row, _) => ("<td>", "</td>"),
        };
        if !open.is_empty() && !shows_anything(block) {
            // Column declarations and the like, between rows: nothing to
            // wrap.
            self.paragraphs += count_paragraphs(std::slice::from_ref(block));
            return;
        }
        self.out.push_str(open);
        let inner = if open.is_empty() {
            context.clone()
        } else {
            context.at(Place::Flow)
        };
        match block {
            Block::Paragraph(paragraph) => self.paragraph(paragraph),
            Block::Container(container) => self.container(container, &inner),
            Block::Other(node) => self.other(node),
        }
        self.out.push_str(close);
    }

    fn paragraph(&mut self, paragraph: &Paragraph) {
        let index = self.paragraphs;
        self.paragraphs += 1;
        let style = paragraph.style();
        let properties = self.sheet.paragraph(style);
        let text = self.sheet.paragraph_text(style);
        let tag = match paragraph.heading_level() {
            Some(level) => ["h1", "h2", "h3", "h4", "h5", "h6"]
                .get(usize::from(level).saturating_sub(1))
                .copied()
                .unwrap_or("h6"),
            None => "p",
        };
        let mut css = Css::default();
        paragraph_css(&mut css, &properties);
        text_css(&mut css, &text);
        self.out.push('<');
        self.out.push_str(tag);
        self.out.push_str(" class=\"odt-p");
        if properties.page_break_before == Some(true) {
            self.out.push_str(" odt-page-break");
        }
        self.out.push_str("\" data-p=\"");
        self.out.push_str(&index.to_string());
        self.out.push('"');
        self.style_attribute(&css);
        self.out.push('>');
        let mut empty = true;
        for run in paragraph.runs() {
            if self.full() {
                break;
            }
            empty &= self.run(run);
        }
        let ends_in_break = paragraph.runs().iter().rev().find_map(|run| match run {
            Run::Text { text, .. } if !text.is_empty() => Some(text.ends_with('\n')),
            Run::Object { node, .. } if object_shows(node) => Some(false),
            Run::Text { .. } | Run::Object { .. } => None,
        });
        if empty || ends_in_break == Some(true) {
            // An empty paragraph keeps its line, and so does a line break
            // at the end. Not text: the editor counts it as nothing.
            self.out.push_str("<br class=\"odt-fill\">");
        }
        self.out.push_str("</");
        self.out.push_str(tag);
        self.out.push('>');
    }

    /// Writes `run`; whether it showed nothing.
    fn run(&mut self, run: &Run) -> bool {
        // Escaping only makes text longer: no need to escape what can't
        // fit unescaped.
        if let Run::Text { text, .. } = run
            && !self.fits(text.len())
        {
            return false;
        }
        let mut properties = TextProperties::default();
        let mut link = None;
        for wrapper in run.wrappers() {
            if let Some(style) = wrapper.attribute(namespace::TEXT, "style-name") {
                properties = self.sheet.text(&properties, style);
            }
            if wrapper.is(namespace::TEXT, "a") {
                link = wrapper
                    .attribute(namespace::XLINK, "href")
                    .and_then(safe_link);
            }
        }
        let mut shown = String::new();
        let empty = match run {
            Run::Text { text, .. } => {
                text_html(&mut shown, text);
                text.is_empty()
            }
            Run::Object { node, .. } => {
                let pictures = Pictures {
                    document: self.document,
                    links: self.pictures,
                };
                !object_html(&mut shown, node, Some(&pictures))
            }
        };
        if empty {
            return true;
        }
        if !self.fits(shown.len()) {
            return false;
        }
        if let Some(href) = link {
            self.out.push_str("<a href=\"");
            escape(&mut self.out, href);
            self.out
                .push_str("\" rel=\"noopener noreferrer nofollow\">");
        }
        let mut css = Css::default();
        text_css(&mut css, &properties);
        if css.is_empty() {
            self.out.push_str(&shown);
        } else {
            self.out.push_str("<span");
            self.style_attribute(&css);
            self.out.push('>');
            self.out.push_str(&shown);
            self.out.push_str("</span>");
        }
        if link.is_some() {
            self.out.push_str("</a>");
        }
        false
    }

    /// Writes `container`, which can stand at `context`'s place (or has
    /// been wrapped so it can).
    fn container(&mut self, container: &Container, context: &Context) {
        let flow = context.at(Place::Flow);
        match (container.kind, context.place) {
            (ContainerKind::List, _) => self.list(container, context),
            (ContainerKind::ListItem, Place::List) => {
                self.wrapped("<li>", &container.children, &flow, "</li>");
            }
            (ContainerKind::ListHeader, Place::List) => self.wrapped(
                "<li class=\"odt-list-header\">",
                &container.children,
                &flow,
                "</li>",
            ),
            (ContainerKind::Section, _) => self.wrapped(
                "<section class=\"odt-section\">",
                &container.children,
                &flow,
                "</section>",
            ),
            (ContainerKind::Table, _) => self.table(container),
            (ContainerKind::TableRow, Place::Rows) => {
                let row = context.at(Place::Row);
                self.wrapped("<tr>", &container.children, &row, "</tr>");
            }
            // A group in a group: its rows join the outer one.
            (
                ContainerKind::TableHeaderRows
                | ContainerKind::TableRows
                | ContainerKind::TableRowGroup,
                Place::Rows,
            ) => self.blocks(&container.children, context),
            // Covered cells only mean something in a row, where `row`
            // skips them; anything else out of its place shows its
            // contents plainly.
            _ => self.wrapped("<div>", &container.children, &flow, "</div>"),
        }
    }

    fn list(&mut self, container: &Container, context: &Context) {
        let inner = Context {
            place: Place::List,
            list_style: container
                .wrapper
                .attribute(namespace::TEXT, "style-name")
                // Its own name costs what the file spent on it; an
                // inherited one is shared, not copied.
                .map(Rc::from)
                .or_else(|| context.list_style.clone()),
            list_level: context.list_level + 1,
            spans: context.spans,
        };
        let document = self.document;
        let markers = self.list_markers.get_or_insert_with(|| {
            document
                .list_styles()
                .into_iter()
                .map(|(name, style)| (name, list_markers(style)))
                .collect()
        });
        let marker = inner
            .list_style
            .as_deref()
            .and_then(|style| markers.get(style))
            .and_then(|markers| *markers.get(inner.list_level.checked_sub(1)?)?);
        let tag = if marker == Some(ListKind::Numbered) {
            "ol"
        } else {
            "ul"
        };
        self.out.push('<');
        self.out.push_str(tag);
        self.out.push_str(" class=\"odt-list\">");
        self.blocks(&container.children, &inner);
        self.out.push_str("</");
        self.out.push_str(tag);
        self.out.push('>');
    }

    /// A table: `thead` and `tbody` groups as written, and an unnamed
    /// `tbody` around rows standing directly in it, as the browser would
    /// add one.
    fn table(&mut self, container: &Container) {
        let area = span_area(&container.children);
        let spans = area <= self.span_area;
        if spans {
            self.span_area -= area;
        }
        let inner = Context {
            place: Place::Rows,
            list_style: None,
            list_level: 0,
            spans,
        };
        let fills_width = container
            .wrapper
            .attribute(namespace::TABLE, "style-name")
            .is_some_and(|name| self.document.style_sheet().table_fills_width(name));
        self.out.push_str(if fills_width {
            "<table class=\"odt-table odt-wide\">"
        } else {
            "<table class=\"odt-table\">"
        });
        let mut in_body = false;
        for child in &container.children {
            let group = match child {
                Block::Container(group) => match group.kind {
                    ContainerKind::TableHeaderRows => Some(("<thead>", "</thead>", group)),
                    ContainerKind::TableRows | ContainerKind::TableRowGroup => {
                        Some(("<tbody>", "</tbody>", group))
                    }
                    _ => None,
                },
                Block::Paragraph(_) | Block::Other(_) => None,
            };
            match group {
                Some((open, close, group)) => {
                    if in_body {
                        self.out.push_str("</tbody>");
                        in_body = false;
                    }
                    self.wrapped(open, &group.children, &inner, close);
                }
                None => {
                    if !in_body && shows_anything(child) {
                        self.out.push_str("<tbody>");
                        in_body = true;
                    }
                    self.block(child, &inner);
                }
            }
        }
        if in_body {
            self.out.push_str("</tbody>");
        }
        self.out.push_str("</table>");
    }

    /// The cells of a row. A cell's column span counts only the covered
    /// cells really after it, so a file can't claim a grid it doesn't
    /// hold.
    fn row(&mut self, blocks: &[Block], context: &Context) {
        let flow = context.at(Place::Flow);
        for (index, block) in blocks.iter().enumerate() {
            if self.full() {
                return;
            }
            match block {
                Block::Container(cell) if cell.kind == ContainerKind::TableCell => {
                    let mut open = String::from("<td");
                    if context.spans {
                        let (columns, rows) = spans(cell, &blocks[index + 1..]);
                        if columns > 1 {
                            open.push_str(&format!(" colspan=\"{columns}\""));
                        }
                        if rows > 1 {
                            open.push_str(&format!(" rowspan=\"{rows}\""));
                        }
                    }
                    open.push('>');
                    self.wrapped(&open, &cell.children, &flow, "</td>");
                }
                // Hidden under a neighbour's span, but its paragraphs keep
                // their numbers.
                Block::Container(cell) if cell.kind == ContainerKind::CoveredTableCell => {
                    self.paragraphs += count_paragraphs(&cell.children);
                }
                _ => self.block(block, context),
            }
        }
    }

    fn wrapped(&mut self, open: &str, blocks: &[Block], context: &Context, close: &str) {
        self.out.push_str(open);
        self.blocks(blocks, context);
        self.out.push_str(close);
    }

    /// A block the editor can't edit: shown read-only, by its text, unless
    /// it shows nothing at all.
    fn other(&mut self, node: &Node) {
        // A picture anchored to the page, outside any paragraph.
        if let Node::Element(frame) = node
            && frame.is(namespace::DRAW, "frame")
        {
            let pictures = Pictures {
                document: self.document,
                links: self.pictures,
            };
            if let Some(url) = pictures.url(frame) {
                let mut shown = String::new();
                picture_html(&mut shown, frame, &url);
                if self.fits(shown.len()) {
                    self.out
                        .push_str("<div class=\"odt-other\" contenteditable=\"false\">");
                    self.out.push_str(&shown);
                    self.out.push_str("</div>");
                }
                return;
            }
        }
        let Some(text) = other_text(node) else {
            return;
        };
        if !self.fits(text.len()) {
            return;
        }
        let mut shown = String::new();
        text_html(&mut shown, &text);
        if !self.fits(shown.len()) {
            return;
        }
        self.out
            .push_str("<div class=\"odt-other\" contenteditable=\"false\">");
        self.out.push_str(&shown);
        self.out.push_str("</div>");
    }

    fn style_attribute(&mut self, css: &Css) {
        if css.is_empty() {
            return;
        }
        self.out.push_str(" style=\"");
        escape(&mut self.out, &css.0);
        self.out.push('"');
    }
}

/// The text a block outside the editor's reach shows, if any.
fn other_text(node: &Node) -> Option<String> {
    let Node::Element(element) = node else {
        return None;
    };
    if is_hidden_block(element) {
        return None;
    }
    if element.is(namespace::DRAW, "frame") {
        return Some("[Picture]".to_owned());
    }
    let mut text = String::new();
    text_content(element, &mut text);
    (!text.trim().is_empty()).then_some(text)
}

/// Whether `block` writes anything.
fn shows_anything(block: &Block) -> bool {
    match block {
        Block::Paragraph(_) | Block::Container(_) => true,
        Block::Other(node) => other_text(node).is_some(),
    }
}

/// The paragraphs in `blocks`, as [`TextDocument::paragraphs`] counts
/// them.
fn count_paragraphs(blocks: &[Block]) -> usize {
    blocks
        .iter()
        .map(|block| match block {
            Block::Paragraph(_) => 1,
            Block::Container(container) => count_paragraphs(&container.children),
            Block::Other(_) => 0,
        })
        .sum()
}

/// The columns and rows `cell` spans: as it says, at most [`MAX_SPAN`],
/// and no more columns than the covered cells in `after` that follow it.
fn spans(cell: &Container, after: &[Block]) -> (u64, u64) {
    let said = |local| {
        cell.wrapper
            .attribute(namespace::TABLE, local)
            .and_then(|value| value.parse::<u64>().ok())
            .map_or(1, |span| span.clamp(1, MAX_SPAN))
    };
    let covered = after
        .iter()
        .take_while(|block| {
            matches!(block, Block::Container(next) if next.kind == ContainerKind::CoveredTableCell)
        })
        .count();
    let covered = u64::try_from(covered).unwrap_or(u64::MAX);
    (
        said("number-columns-spanned").min(covered + 1),
        said("number-rows-spanned"),
    )
}

/// The grid cells the spanning cells of a table's rows cover, not counting
/// tables inside them (they are counted when they are written).
fn span_area(blocks: &[Block]) -> u64 {
    let mut area = 0u64;
    for block in blocks {
        let Block::Container(container) = block else {
            continue;
        };
        match container.kind {
            ContainerKind::TableRow => {
                for (index, cell) in container.children.iter().enumerate() {
                    if let Block::Container(cell) = cell
                        && cell.kind == ContainerKind::TableCell
                    {
                        let (columns, rows) = spans(cell, &container.children[index + 1..]);
                        if columns > 1 || rows > 1 {
                            area = area.saturating_add(columns * rows);
                        }
                    }
                }
            }
            ContainerKind::TableHeaderRows
            | ContainerKind::TableRows
            | ContainerKind::TableRowGroup => {
                area = area.saturating_add(span_area(&container.children));
            }
            _ => {}
        }
    }
    area
}

/// CSS declarations, each value checked as it is added.
#[derive(Debug, Default)]
struct Css(String);

impl Css {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Adds `property: value`, where `value` is already known to be safe.
    fn push(&mut self, property: &str, value: &str) {
        self.0.push_str(property);
        self.0.push(':');
        self.0.push_str(value);
        self.0.push(';');
    }

    /// A length of at least zero.
    fn length(&mut self, property: &str, value: &str) {
        if is_length(value) && !value.starts_with('-') {
            self.push(property, value);
        }
    }

    /// A length that may be below zero: side margins and indents, which
    /// pull text into the page margin. The page clips what they pull
    /// further (`.odt-document` in the style sheet).
    fn signed_length(&mut self, property: &str, value: &str) {
        if is_length(value) {
            self.push(property, value);
        }
    }

    fn color(&mut self, property: &str, value: &str) {
        if is_color(value) {
            self.push(property, value);
        }
    }
}

fn paragraph_css(css: &mut Css, properties: &ParagraphProperties) {
    if let Some(align) = properties.align {
        use crate::Align;
        let align = match align {
            Align::Start => "start",
            Align::End => "end",
            Align::Left => "left",
            Align::Right => "right",
            Align::Center => "center",
            Align::Justify => "justify",
        };
        css.push("text-align", align);
    }
    let signed = [
        ("margin-left", &properties.margin_left),
        ("margin-right", &properties.margin_right),
        ("text-indent", &properties.text_indent),
    ];
    for (property, value) in signed {
        if let Some(value) = value {
            css.signed_length(property, value);
        }
    }
    for (property, value) in [
        ("margin-top", &properties.margin_top),
        ("margin-bottom", &properties.margin_bottom),
    ] {
        if let Some(value) = value {
            css.length(property, value);
        }
    }
}

fn text_css(css: &mut Css, properties: &TextProperties) {
    if let Some(bold) = properties.bold {
        css.push("font-weight", if bold { "bold" } else { "normal" });
    }
    if let Some(italic) = properties.italic {
        css.push("font-style", if italic { "italic" } else { "normal" });
    }
    let lines: Vec<&str> = [
        (properties.underline == Some(true)).then_some("underline"),
        (properties.strikethrough == Some(true)).then_some("line-through"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !lines.is_empty() {
        css.push("text-decoration-line", &lines.join(" "));
    }
    if let Some(families) = properties.font_family.as_deref().and_then(font_list) {
        css.push("font-family", &families);
    }
    if let Some(size) = &properties.font_size {
        css.length("font-size", size);
    }
    if let Some(color) = &properties.color {
        css.color("color", color);
    }
    if let Some(highlight) = &properties.highlight {
        css.color("background-color", highlight);
    }
    match properties.position {
        Some(TextPosition::Super) => {
            css.push("vertical-align", "super");
            css.push("font-size", "58%");
        }
        Some(TextPosition::Sub) => {
            css.push("vertical-align", "sub");
            css.push("font-size", "58%");
        }
        Some(TextPosition::Normal) | None => {}
    }
}

/// The most characters of a note shown in its citation's hover title.
const MAX_NOTE_TITLE: usize = 500;

/// What a picture is loaded from.
struct Pictures<'d> {
    document: &'d TextDocument,
    links: &'d PictureLinks,
}

impl Pictures<'_> {
    /// The URL of the picture `frame` shows, if the page may load it: a
    /// part of the package that `is_picture_part` admits.
    /// A frame may hold several pictures, the same one in other formats
    /// (LibreOffice writes an SVG then a PNG): the first that loads is
    /// shown.
    fn url(&self, frame: &Element) -> Option<String> {
        frame
            .elements()
            .filter(|child| child.is(namespace::DRAW, "image"))
            .filter_map(|image| image.attribute(namespace::XLINK, "href"))
            .find_map(|part| self.part_url(part))
    }

    fn part_url(&self, part: &str) -> Option<String> {
        if !is_picture_part(part) {
            return None;
        }
        // Only the editor's own URLs for pictures not saved yet.
        if let Some(local) = self.links.local.get(part)
            && local.starts_with("blob:")
        {
            return Some(local.clone());
        }
        self.document.package().get(part)?;
        Some(format!("{}{part}", self.links.base.as_deref()?))
    }
}

/// Writes the picture `frame` shows, loaded from `url`.
fn picture_html(out: &mut String, frame: &Element, url: &str) {
    out.push_str("<img class=\"odt-picture\" contenteditable=\"false\" src=\"");
    escape(out, url);
    out.push_str("\" alt=\"");
    let mut title = String::new();
    if let Some(element) = frame.child(namespace::SVG, "title") {
        text_content(element, &mut title);
    }
    let title = title.trim();
    // A hint, as a note's title is: its start is enough.
    let end = title
        .char_indices()
        .nth(MAX_NOTE_TITLE)
        .map_or(title.len(), |(index, _)| index);
    escape(out, &title[..end]);
    out.push('"');
    let mut style = Css::default();
    if let Some(width) = frame.attribute(namespace::SVG, "width") {
        style.length("width", width);
    }
    if !style.is_empty() {
        out.push_str(" style=\"");
        escape(out, &style.0);
        out.push('"');
    }
    out.push('>');
}

/// Writes a shown object; whether it showed anything. Pictures load from
/// `pictures` if given, else show as a placeholder.
fn object_html(out: &mut String, node: &Node, pictures: Option<&Pictures<'_>>) -> bool {
    let Node::Element(element) = node else {
        return false;
    };
    if element.is(namespace::TEXT, "note") {
        let mut citation = String::new();
        if let Some(cited) = element.child(namespace::TEXT, "note-citation") {
            text_content(cited, &mut citation);
        }
        let mut body = String::new();
        if let Some(note) = element.child(namespace::TEXT, "note-body") {
            text_content(note, &mut body);
        }
        out.push_str("<sup class=\"odt-note\" contenteditable=\"false\" title=\"");
        // A hint on hover, not the note itself: its start is enough.
        let body = body.trim();
        let end = body
            .char_indices()
            .nth(MAX_NOTE_TITLE)
            .map_or(body.len(), |(index, _)| index);
        escape(out, &body[..end]);
        if end < body.len() {
            out.push('…');
        }
        out.push_str("\">");
        text_html(out, &citation);
        out.push_str("</sup>");
        return true;
    }
    if element.is(namespace::DRAW, "frame") {
        match pictures.and_then(|pictures| pictures.url(element)) {
            Some(url) => picture_html(out, element, &url),
            None => out
                .push_str("<span class=\"odt-object\" contenteditable=\"false\">[Picture]</span>"),
        }
        return true;
    }
    if is_mark(element) || element.is(namespace::OFFICE, "annotation") {
        return false;
    }
    // A field and the like: its text as it was last shown.
    let mut text = String::new();
    text_content(element, &mut text);
    if text.is_empty() {
        return false;
    }
    out.push_str("<span class=\"odt-field\" contenteditable=\"false\">");
    text_html(out, &text);
    out.push_str("</span>");
    true
}

/// Marks and the like, which show nothing.
fn is_mark(element: &Element) -> bool {
    let text = element.namespace.as_deref() == Some(namespace::TEXT);
    let local = element.local_name();
    (text
        && (local.starts_with("bookmark")
            || local.starts_with("reference-mark")
            || local.starts_with("change")
            || local.ends_with("-mark")
            || local.ends_with("-mark-start")
            || local.ends_with("-mark-end")
            || local == "soft-page-break"))
        || element.is(namespace::OFFICE, "annotation-end")
}

/// Blocks with nothing to show: declarations, tracked changes, page
/// breaks LibreOffice marks.
fn is_hidden_block(element: &Element) -> bool {
    let text = element.namespace.as_deref() == Some(namespace::TEXT);
    let local = element.local_name();
    (text
        && matches!(
            local,
            "tracked-changes"
                | "sequence-decls"
                | "variable-decls"
                | "user-field-decls"
                | "dde-connection-decls"
                | "alphabetical-index-auto-mark-file"
                | "soft-page-break"
        ))
        || element.namespace.as_deref() == Some(namespace::TABLE)
        || element.is(namespace::OFFICE, "forms")
}

/// The text inside `element`, all of it.
fn text_content(element: &Element, out: &mut String) {
    for child in &element.children {
        match child {
            Node::Text(text) => out.push_str(text),
            Node::Element(child) => match (child.namespace.as_deref(), child.local_name()) {
                (Some(namespace::TEXT), "s") => out.push(' '),
                (Some(namespace::TEXT), "tab") => out.push('\t'),
                (Some(namespace::TEXT), "line-break" | "p" | "h") => {
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    text_content(child, out);
                }
                _ => text_content(child, out),
            },
            Node::Comment(_) | Node::ProcessingInstruction(_) => {}
        }
    }
}

/// Text with its line breaks as `<br>`.
fn text_html(out: &mut String, text: &str) {
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push_str("<br>");
        }
        escape(out, line);
    }
}

/// Escapes `text` for HTML text or a double-quoted attribute.
fn escape(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
}

/// Whether `href` is a link a document may hold: http, https or mailto
/// (D-076). The editor checks links with it before setting them.
#[must_use]
pub fn is_safe_link(href: &str) -> bool {
    safe_link(href).is_some()
}

/// `href` if it is an `http`, `https` or `mailto` link.
fn safe_link(href: &str) -> Option<&str> {
    let href = href.trim();
    let scheme = href.split_once(':')?.0.to_ascii_lowercase();
    matches!(scheme.as_str(), "http" | "https" | "mailto").then_some(href)
}

/// A number and a unit CSS and OpenDocument share, or a percentage.
/// At most [`MAX_LENGTH`] of its unit across.
fn is_length(value: &str) -> bool {
    let units = ["pt", "pc", "in", "cm", "mm", "px", "em", "%"];
    let Some(number) = units.iter().find_map(|unit| value.strip_suffix(unit)) else {
        return value == "0";
    };
    let digits = number.strip_prefix('-').unwrap_or(number);
    !digits.is_empty()
        && digits.len() <= 16
        && digits.chars().all(|c| c.is_ascii_digit() || c == '.')
        && digits.chars().filter(|&c| c == '.').count() <= 1
        && digits.chars().any(|c| c.is_ascii_digit())
        && digits
            .parse::<f64>()
            .is_ok_and(|number| number <= MAX_LENGTH)
}

/// The largest length number kept: room for any real page, margin or font
/// size in any unit, but not for a value that throws text far off it.
const MAX_LENGTH: f64 = 1_000.0;

/// `#rrggbb`, or `transparent`.
fn is_color(value: &str) -> bool {
    value == "transparent"
        || (value.len() == 7
            && value.starts_with('#')
            && value.chars().skip(1).all(|c| c.is_ascii_hexdigit()))
}

/// `families` (`'Liberation Serif', serif`) for CSS: each name checked
/// and quoted, generic families as keywords. `None` if any name is unsafe.
fn font_list(families: &str) -> Option<String> {
    const GENERIC: [&str; 6] = [
        "serif",
        "sans-serif",
        "monospace",
        "cursive",
        "fantasy",
        "system-ui",
    ];
    let mut list = Vec::new();
    for family in families.split(',').take(10) {
        let family = family.trim();
        let unquoted = ['\'', '"']
            .iter()
            .find_map(|quote| family.strip_prefix(*quote)?.strip_suffix(*quote))
            .unwrap_or(family);
        if !is_font_name(unquoted) {
            return None;
        }
        if GENERIC.contains(&unquoted) && unquoted == family {
            list.push(unquoted.to_owned());
        } else {
            list.push(format!("'{unquoted}'"));
        }
    }
    Some(list.join(","))
}

/// A font name of letters, digits, spaces, hyphens and underscores.
fn is_font_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_safe_values_reach_the_html() {
        assert!(is_length("12pt") && is_length("-0.25in") && is_length("130%") && is_length("0"));
        for hostile in [
            "12pt;color:red",
            "url(x)",
            "1e3pt",
            "pt",
            "1.2.3cm",
            "expression(1)",
        ] {
            assert!(!is_length(hostile), "{hostile} is not a length");
        }
        assert!(is_color("#c00000") && is_color("transparent"));
        assert!(
            !is_color("red;x") && !is_color("#c0000g"),
            "colours are #rrggbb"
        );
        assert!(is_font_name("Liberation Serif"));
        assert!(!is_font_name("x';}body{"), "font names are plain");
        assert_eq!(
            font_list("'Liberation Serif', serif").as_deref(),
            Some("'Liberation Serif',serif")
        );
        assert_eq!(font_list("Arial, 'x;}'"), None, "every name is checked");
        assert!(
            !is_length("1001in") && is_length("1000pt"),
            "lengths stay near the page"
        );
        let mut css = Css::default();
        css.length("margin-top", "-5in");
        css.signed_length("text-indent", "-0.5in");
        assert_eq!(
            css.0, "text-indent:-0.5in;",
            "only indents and side margins go below zero"
        );
        assert_eq!(
            safe_link(" https://example.com/ "),
            Some("https://example.com/")
        );
        for hostile in [
            "javascript:alert(1)",
            "JAVASCRIPT:x",
            "data:text/html,x",
            "/relative",
            "vbscript:x",
        ] {
            assert_eq!(safe_link(hostile), None, "{hostile} is refused");
        }
        let mut out = String::new();
        escape(&mut out, r#"<script>"&'"#);
        assert_eq!(out, "&lt;script&gt;&quot;&amp;&#39;", "escaped");
    }
}
