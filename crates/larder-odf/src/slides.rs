//! Presentations shown as slides (14.4, D-090): OpenDocument
//! presentations (`.odp`, `.otp`) and PowerPoint files (`.pptx`) read for
//! their page, each slide drawn at its shape with its text, pictures and
//! tables where the file puts them.
//!
//! Only a preview: text keeps its paragraphs, bullets, alignment, bold,
//! italic, underline and size; raster pictures load from the file; tables
//! keep their cells. Shapes' fills and lines, themes, backgrounds,
//! animations, notes, charts and other drawings aren't shown, nor hidden
//! slides. The file comes from a user: it is read within the [`Limits`],
//! and what is shown stops at [`MAX_SLIDES`] slides, [`MAX_SHAPES`]
//! shapes, [`Limits::max_text`] of text and [`MAX_HTML`] of HTML, with a
//! note saying so.

use std::collections::HashMap;
use std::collections::HashSet;

use crate::Element;
use crate::Limits;
use crate::MAX_HTML;
use crate::Node;
use crate::OdfError;
use crate::PictureLinks;
use crate::html::escape;
use crate::namespace;
use crate::ooxml::A;
use crate::ooxml::R;
use crate::ooxml::Relationship;
use crate::ooxml::alternative;
use crate::ooxml::attribute_in;
use crate::ooxml::is_in;
use crate::ooxml::plain;
use crate::package::Package;
use crate::xml_document::XmlDocument;

/// The most slides shown.
pub const MAX_SLIDES: usize = 300;

/// The most shapes shown, all slides together.
pub const MAX_SHAPES: usize = 20_000;

/// The most bytes of text one shape shows, its paragraphs and runs
/// counted at [`ITEM_COST`] each.
const MAX_SHAPE_TEXT: usize = 20_000;

/// What a paragraph, a run or a table cell costs of a shape's text, for
/// the markup it needs.
const ITEM_COST: usize = 16;

/// The most rows and columns of a table shown.
const MAX_TABLE_SIDE: usize = 100;

/// How deep groups and text are followed.
const MAX_NESTING: usize = 16;

/// The most characters of a picture's description kept.
const MAX_TITLE: usize = 2_000;

/// Points in an EMU, PowerPoint's unit (914,400 to the inch).
const POINTS_PER_EMU: f64 = 1.0 / 12_700.0;

/// PresentationML, as PowerPoint writes it and as ISO 29500 Strict names
/// it.
const P: [&str; 2] = [
    "http://schemas.openxmlformats.org/presentationml/2006/main",
    "http://purl.oclc.org/ooxml/presentationml/main",
];

/// The kind of presentation file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlideFormat {
    /// `.odp`, `.otp`.
    OpenDocument,
    /// `.pptx`.
    PowerPoint,
}

impl SlideFormat {
    /// The kind of presentation a file called `name` is, if it is one.
    #[must_use]
    pub fn of_name(name: &str) -> Option<Self> {
        let (_, extension) = name.rsplit_once('.')?;
        match extension.to_ascii_lowercase().as_str() {
            "odp" | "otp" => Some(Self::OpenDocument),
            "pptx" => Some(Self::PowerPoint),
            _ => None,
        }
    }
}

/// The presentation `bytes`, of `format`, as HTML: each slide, its
/// pictures loaded from `pictures`. Every value in it is escaped.
///
/// # Errors
/// A file that isn't a presentation of `format`, a protected one, and one
/// past `limits`.
pub fn slides_html(
    bytes: &[u8],
    format: SlideFormat,
    limits: &Limits,
    pictures: &PictureLinks,
) -> Result<String, OdfError> {
    let deck = match format {
        SlideFormat::OpenDocument => read_odp(bytes, limits)?,
        SlideFormat::PowerPoint => read_pptx(bytes, limits)?,
    };
    Ok(render(&deck, pictures))
}

/// The slides read.
#[derive(Debug)]
struct Deck {
    /// The slides' size, in points.
    size: Size,
    slides: Vec<Slide>,
    /// Shapes may still be kept ([`MAX_SHAPES`]).
    shapes_left: usize,
    /// Text that may still be kept ([`Limits::max_text`]).
    text_left: usize,
    /// Content was left out for a limit.
    cut: bool,
    /// Slides were left out for [`MAX_SLIDES`].
    more_slides: bool,
}

/// A width and height, in points.
#[derive(Debug, Clone, Copy)]
struct Size {
    width: f64,
    height: f64,
}

/// A slide read.
#[derive(Debug, Default)]
struct Slide {
    shapes: Vec<Shape>,
}

/// A place on a slide, in points from its top left corner.
#[derive(Debug, Clone, Copy, Default)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// A point, or a pair of sides, in a group's own units.
#[derive(Debug, Clone, Copy)]
struct Pair {
    x: f64,
    y: f64,
}

/// A shape shown.
#[derive(Debug)]
struct Shape {
    place: Rect,
    content: Content,
    /// Some of its content was left out for a limit.
    cut: bool,
}

/// What a shape shows.
#[derive(Debug)]
enum Content {
    Text(TextBox),
    /// A raster picture, by its part (`None` for one that can't be
    /// shown), and what it shows.
    Picture {
        part: Option<String>,
        title: String,
    },
    /// A table's rows of cells.
    Table(Vec<Vec<TableCell>>),
}

/// Text in a shape.
#[derive(Debug, Default)]
struct TextBox {
    paragraphs: Vec<TextParagraph>,
    /// The size of text that sets none, in points.
    size: f64,
    /// Where the text sits in the shape, top to bottom.
    anchor: Anchor,
}

/// Where text sits in its shape.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Anchor {
    #[default]
    Top,
    Middle,
    Bottom,
}

/// A paragraph of text.
#[derive(Debug, Default)]
struct TextParagraph {
    runs: Vec<TextRun>,
    /// `left`, `center`, `right` or `justify`, as CSS writes them.
    align: Option<&'static str>,
    /// The bullet before it, if any.
    bullet: Option<String>,
    /// How far in it is: 0 for the first level.
    level: usize,
}

impl TextParagraph {
    /// Whether it shows no text.
    fn is_empty(&self) -> bool {
        self.runs.iter().all(|run| run.text.trim().is_empty())
    }
}

/// A run of text with one look.
#[derive(Debug, Clone, Default)]
struct TextRun {
    text: String,
    look: Look,
}

/// How text looks, as far as the preview shows it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Look {
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    /// In points.
    size: Option<f64>,
}

impl Look {
    /// This look, what it leaves unset taken from `under`.
    fn over(self, under: Self) -> Self {
        Self {
            bold: self.bold.or(under.bold),
            italic: self.italic.or(under.italic),
            underline: self.underline.or(under.underline),
            size: self.size.or(under.size),
        }
    }
}

/// A cell of a table.
#[derive(Debug, Default)]
struct TableCell {
    paragraphs: Vec<TextParagraph>,
    across: usize,
    down: usize,
}

/// The text a shape may still show, and whether some was left out.
#[derive(Debug)]
struct Room {
    left: usize,
    cut: bool,
}

impl Room {
    /// A shape's: [`MAX_SHAPE_TEXT`].
    fn shape() -> Self {
        Self {
            left: MAX_SHAPE_TEXT,
            cut: false,
        }
    }

    /// Takes `bytes`; `false`, noted, if there aren't that many left.
    fn take(&mut self, bytes: usize) -> bool {
        if bytes > self.left {
            self.left = 0;
            self.cut = true;
            return false;
        }
        self.left -= bytes;
        true
    }

    /// Whether a part `depth` deep may be read; if not, notes the cut.
    fn within(&mut self, depth: usize) -> bool {
        if depth > MAX_NESTING {
            self.cut = true;
            return false;
        }
        true
    }
}

impl Deck {
    /// No slides yet, of `size`, within `limits`.
    fn new(size: Size, limits: &Limits) -> Self {
        Self {
            size,
            slides: Vec::new(),
            shapes_left: MAX_SHAPES,
            text_left: limits.max_text,
            cut: false,
            more_slides: false,
        }
    }

    /// Starts a slide; `false` past [`MAX_SLIDES`], noted.
    fn start_slide(&mut self) -> bool {
        if self.slides.len() == MAX_SLIDES {
            self.more_slides = true;
            return false;
        }
        self.slides.push(Slide::default());
        true
    }

    /// Whether another shape may be kept; if not, notes the cut.
    fn room_for_shape(&mut self) -> bool {
        if self.shapes_left == 0 {
            self.cut = true;
            return false;
        }
        true
    }

    /// Whether a group `depth` deep may be read; if not, notes the cut.
    fn within(&mut self, depth: usize) -> bool {
        if depth > MAX_NESTING {
            self.cut = true;
            return false;
        }
        true
    }

    /// Adds `shape` to the last slide, its text taken from the budget.
    /// Once the text is spent, no more shapes are read.
    fn add(&mut self, shape: Shape) {
        if !self.room_for_shape() {
            return;
        }
        let text = shape_text_size(&shape.content);
        if text > self.text_left {
            self.cut = true;
            self.text_left = 0;
            self.shapes_left = 0;
            return;
        }
        self.text_left -= text;
        self.shapes_left -= 1;
        self.cut |= shape.cut;
        if let Some(slide) = self.slides.last_mut() {
            slide.shapes.push(shape);
        }
    }
}

/// The bytes of text `content` shows, each paragraph, run and cell
/// counted at [`ITEM_COST`].
fn shape_text_size(content: &Content) -> usize {
    let paragraphs = |paragraphs: &[TextParagraph]| -> usize {
        paragraphs
            .iter()
            .map(|paragraph| {
                ITEM_COST
                    + paragraph
                        .runs
                        .iter()
                        .map(|run| ITEM_COST + run.text.len())
                        .sum::<usize>()
            })
            .sum()
    };
    match content {
        Content::Text(text) => paragraphs(&text.paragraphs),
        Content::Picture { title, .. } => ITEM_COST + title.len(),
        Content::Table(rows) => rows
            .iter()
            .flatten()
            .map(|cell| ITEM_COST + paragraphs(&cell.paragraphs))
            .sum(),
    }
}

/// Adds `text` to `runs` with `look`, within `room`, joining it to the
/// last run if that looks the same.
fn push_text(runs: &mut Vec<TextRun>, text: &str, look: Look, room: &mut Room) {
    if text.is_empty() {
        return;
    }
    let joins = runs.last().is_some_and(|last| last.look == look);
    let cost = if joins { 0 } else { ITEM_COST };
    if room.left <= cost {
        room.take(cost + 1);
        return;
    }
    let mut end = text.len().min(room.left - cost);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    if end < text.len() {
        room.cut = true;
    }
    if end == 0 {
        return;
    }
    room.left -= cost + end;
    let text = &text[..end];
    match runs.last_mut() {
        Some(last) if joins => last.text.push_str(text),
        _ => runs.push(TextRun {
            text: text.to_owned(),
            look,
        }),
    }
}

/// A length in OpenDocument's units (`2.5cm`, `1in`, `12pt`), in points.
fn length_points(text: &str) -> Option<f64> {
    let text = text.trim();
    let split = text.find(|c: char| c.is_ascii_alphabetic() || c == '%')?;
    let (number, unit) = text.split_at(split);
    let number = number
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())?;
    let points_per_unit = match unit {
        "pt" => 1.0,
        "in" => 72.0,
        "cm" => 72.0 / 2.54,
        "mm" => 72.0 / 25.4,
        "pc" => 12.0,
        "px" => 0.75,
        _ => return None,
    };
    Some(number * points_per_unit)
}

// --- OpenDocument ---

/// The style families the preview reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Text,
    Paragraph,
    Graphic,
    Presentation,
}

impl Family {
    /// The family `style:family` names, if the preview reads it.
    fn of_name(name: &str) -> Option<Self> {
        match name {
            "text" => Some(Self::Text),
            "paragraph" => Some(Self::Paragraph),
            "graphic" => Some(Self::Graphic),
            "presentation" => Some(Self::Presentation),
            _ => None,
        }
    }
}

/// The look and alignment OpenDocument styles give, by family and name.
#[derive(Debug, Default)]
struct OdfStyles {
    text: HashMap<String, OdfStyle>,
    paragraph: HashMap<String, OdfStyle>,
    graphic: HashMap<String, OdfStyle>,
    presentation: HashMap<String, OdfStyle>,
    /// Drawing-page styles that hide their slide.
    hidden_pages: HashSet<String>,
}

/// What an OpenDocument style sets that the preview shows.
#[derive(Debug, Default)]
struct OdfStyle {
    parent: Option<String>,
    look: Look,
    align: Option<&'static str>,
    anchor: Option<Anchor>,
}

impl OdfStyles {
    /// The styles of `family`.
    fn family(&self, family: Family) -> &HashMap<String, OdfStyle> {
        match family {
            Family::Text => &self.text,
            Family::Paragraph => &self.paragraph,
            Family::Graphic => &self.graphic,
            Family::Presentation => &self.presentation,
        }
    }

    /// Adds the styles inside `container` (`office:styles`,
    /// `office:automatic-styles`); a later one replaces an earlier one
    /// of its name.
    fn read(&mut self, container: &Element) {
        for style in container
            .elements()
            .filter(|each| each.is(namespace::STYLE, "style"))
        {
            let (Some(family), Some(name)) = (
                style.attribute(namespace::STYLE, "family"),
                style.attribute(namespace::STYLE, "name"),
            ) else {
                continue;
            };
            if family == "drawing-page" {
                let hidden = style
                    .child(namespace::STYLE, "drawing-page-properties")
                    .and_then(|properties| {
                        properties.attribute(namespace::PRESENTATION, "visibility")
                    })
                    == Some("hidden");
                if hidden {
                    self.hidden_pages.insert(name.to_owned());
                } else {
                    self.hidden_pages.remove(name);
                }
                continue;
            }
            let Some(family) = Family::of_name(family) else {
                continue;
            };
            let look = style
                .child(namespace::STYLE, "text-properties")
                .map(odf_look)
                .unwrap_or_default();
            let align = style
                .child(namespace::STYLE, "paragraph-properties")
                .and_then(|properties| properties.attribute(namespace::FO, "text-align"))
                .and_then(css_align);
            let anchor = style
                .child(namespace::STYLE, "graphic-properties")
                .and_then(|properties| {
                    properties.attribute(namespace::DRAW, "textarea-vertical-align")
                })
                .map(|align| match align {
                    "middle" => Anchor::Middle,
                    "bottom" => Anchor::Bottom,
                    _ => Anchor::Top,
                });
            let read = OdfStyle {
                parent: style
                    .attribute(namespace::STYLE, "parent-style-name")
                    .map(str::to_owned),
                look,
                align,
                anchor,
            };
            let styles = match family {
                Family::Text => &mut self.text,
                Family::Paragraph => &mut self.paragraph,
                Family::Graphic => &mut self.graphic,
                Family::Presentation => &mut self.presentation,
            };
            styles.insert(name.to_owned(), read);
        }
    }

    /// Calls `each` on the style `name` of `family` and those it is
    /// based on, nearest first, at most [`MAX_NESTING`], until it gives
    /// `false`.
    fn walk(&self, family: Family, name: Option<&str>, mut each: impl FnMut(&OdfStyle) -> bool) {
        let styles = self.family(family);
        let mut next = name;
        for _ in 0..MAX_NESTING {
            let Some(style) = next.and_then(|name| styles.get(name)) else {
                return;
            };
            if !each(style) {
                return;
            }
            next = style.parent.as_deref();
        }
    }

    /// The look the style `name` of `family` gives.
    fn look(&self, family: Family, name: Option<&str>) -> Look {
        let mut look = Look::default();
        self.walk(family, name, |style| {
            look = look.over(style.look);
            true
        });
        look
    }

    /// The alignment the style `name` of `family` gives.
    fn align(&self, family: Family, name: Option<&str>) -> Option<&'static str> {
        let mut found = None;
        self.walk(family, name, |style| {
            found = style.align;
            found.is_none()
        });
        found
    }

    /// Where the style `name` of `family` puts its text.
    fn anchor(&self, family: Family, name: Option<&str>) -> Option<Anchor> {
        let mut found = None;
        self.walk(family, name, |style| {
            found = style.anchor;
            found.is_none()
        });
        found
    }
}

/// The look `style:text-properties` sets.
fn odf_look(properties: &Element) -> Look {
    Look {
        bold: properties
            .attribute(namespace::FO, "font-weight")
            .map(|weight| matches!(weight, "bold" | "600" | "700" | "800" | "900")),
        italic: properties
            .attribute(namespace::FO, "font-style")
            .map(|style| matches!(style, "italic" | "oblique")),
        underline: properties
            .attribute(namespace::STYLE, "text-underline-style")
            .map(|style| style != "none"),
        size: properties
            .attribute(namespace::FO, "font-size")
            .and_then(length_points)
            .filter(|size| *size > 0.0),
    }
}

/// An alignment (`fo:text-align`, or PowerPoint's `algn`) as CSS writes
/// it.
fn css_align(align: &str) -> Option<&'static str> {
    match align {
        "start" | "left" | "l" => Some("left"),
        "center" | "ctr" => Some("center"),
        "end" | "right" | "r" => Some("right"),
        "justify" | "just" | "dist" | "justLow" | "thaiDist" => Some("justify"),
        _ => None,
    }
}

/// The entries of `package` by path, so each is found at once.
fn entry_index(package: &Package) -> HashMap<&str, &[u8]> {
    package
        .entries()
        .iter()
        .map(|entry| (entry.path.as_str(), entry.data.as_slice()))
        .collect()
}

/// The slides of an OpenDocument presentation, hidden ones left out.
fn read_odp(bytes: &[u8], limits: &Limits) -> Result<Deck, OdfError> {
    let package = Package::read(bytes, limits)?;
    let content = package
        .xml("content.xml", limits)?
        .ok_or(OdfError::MissingPart("content.xml"))?;
    let presentation = content
        .root
        .child(namespace::OFFICE, "body")
        .and_then(|body| body.child(namespace::OFFICE, "presentation"))
        .ok_or(OdfError::MissingPart("presentation"))?;
    let styles_part = package.xml("styles.xml", limits)?;
    let mut styles = OdfStyles::default();
    if let Some(part) = &styles_part {
        for local in ["styles", "automatic-styles"] {
            if let Some(container) = part.root.child(namespace::OFFICE, local) {
                styles.read(container);
            }
        }
    }
    if let Some(container) = content.root.child(namespace::OFFICE, "automatic-styles") {
        styles.read(container);
    }
    let pages: Vec<&Element> = presentation
        .elements()
        .filter(|each| each.is(namespace::DRAW, "page"))
        .collect();
    let size = styles_part
        .as_ref()
        .and_then(|part| {
            odp_page_size(
                &part.root,
                pages
                    .first()
                    .and_then(|page| page.attribute(namespace::DRAW, "master-page-name")),
            )
        })
        // LibreOffice's own: 28 cm by 15.75 cm.
        .unwrap_or(Size {
            width: 28.0 * 72.0 / 2.54,
            height: 15.75 * 72.0 / 2.54,
        });
    let reader = OdpReader {
        entries: entry_index(&package),
        styles: &styles,
    };
    let mut deck = Deck::new(size, limits);
    for page in pages {
        let hidden = page
            .attribute(namespace::DRAW, "style-name")
            .is_some_and(|style| styles.hidden_pages.contains(style));
        if hidden {
            continue;
        }
        if !deck.start_slide() {
            break;
        }
        reader.shapes(page, &mut deck, 0);
    }
    Ok(deck)
}

/// The size of the slides: the page layout of the master page
/// `master` (else the first master page) in `styles.xml`.
fn odp_page_size(root: &Element, master: Option<&str>) -> Option<Size> {
    let masters = root.child(namespace::OFFICE, "master-styles")?;
    let pages: Vec<&Element> = masters
        .elements()
        .filter(|each| each.is(namespace::STYLE, "master-page"))
        .collect();
    let page = pages
        .iter()
        .find(|page| master.is_some() && page.attribute(namespace::STYLE, "name") == master)
        .or_else(|| pages.first())?;
    let layout_name = page.attribute(namespace::STYLE, "page-layout-name")?;
    let properties = root
        .child(namespace::OFFICE, "automatic-styles")?
        .elements()
        .find(|each| {
            each.is(namespace::STYLE, "page-layout")
                && each.attribute(namespace::STYLE, "name") == Some(layout_name)
        })?
        .child(namespace::STYLE, "page-layout-properties")?;
    let side = |local: &str| {
        properties
            .attribute(namespace::FO, local)
            .and_then(length_points)
            .filter(|side| *side > 0.0)
    };
    Some(Size {
        width: side("page-width")?,
        height: side("page-height")?,
    })
}

/// Reads the shapes of OpenDocument slides.
struct OdpReader<'a> {
    entries: HashMap<&'a str, &'a [u8]>,
    styles: &'a OdfStyles,
}

/// Where paragraphs are in a list, and the look they start from.
#[derive(Debug, Clone, Copy)]
struct ListLevel {
    base: Look,
    /// 0 for the margin.
    level: usize,
    bulleted: bool,
}

impl OdpReader<'_> {
    /// The shapes inside `parent` (a slide, a group), added to the last
    /// slide.
    fn shapes(&self, parent: &Element, deck: &mut Deck, depth: usize) {
        if !deck.within(depth) {
            return;
        }
        for child in parent.elements() {
            if !deck.room_for_shape() {
                return;
            }
            if child.is(namespace::DRAW, "g") {
                self.shapes(child, deck, depth + 1);
            } else if child.is(namespace::DRAW, "frame") {
                if let Some(shape) = self.frame(child) {
                    deck.add(shape);
                }
            } else if [
                "custom-shape",
                "rect",
                "ellipse",
                "polygon",
                "path",
                "caption",
            ]
            .iter()
            .any(|local| child.is(namespace::DRAW, local))
                && let Some(place) = odp_place(child)
            {
                let mut room = Room::shape();
                let text = self.text_box(child, child, &mut room);
                if !text.paragraphs.is_empty() {
                    deck.add(Shape {
                        place,
                        content: Content::Text(text),
                        cut: room.cut,
                    });
                }
            }
        }
    }

    /// What the frame `frame` shows: text, a picture or a table.
    fn frame(&self, frame: &Element) -> Option<Shape> {
        // An empty placeholder ("Click to add Title") shows nothing.
        if frame.attribute(namespace::PRESENTATION, "placeholder") == Some("true") {
            return None;
        }
        let place = odp_place(frame)?;
        let mut room = Room::shape();
        if let Some(text_box) = frame.child(namespace::DRAW, "text-box") {
            let text = self.text_box(frame, text_box, &mut room);
            return (!text.paragraphs.is_empty()).then_some(Shape {
                place,
                content: Content::Text(text),
                cut: room.cut,
            });
        }
        if let Some(table) = frame.child(namespace::TABLE, "table") {
            let rows = self.table(table, &mut room);
            return Some(Shape {
                place,
                content: Content::Table(rows),
                cut: room.cut,
            });
        }
        let images: Vec<&Element> = frame
            .elements()
            .filter(|each| each.is(namespace::DRAW, "image"))
            .collect();
        if images.is_empty() {
            return None;
        }
        let title = frame
            .child(namespace::SVG, "title")
            .or_else(|| frame.child(namespace::SVG, "desc"))
            .map(|title| shortened(&element_text(title)))
            .unwrap_or_default();
        // The first picture of the frame Larder can show; others are
        // other formats of the same.
        let part = images.iter().find_map(|image| {
            let href = image.attribute(namespace::XLINK, "href")?;
            let href = href.strip_prefix("./").unwrap_or(href);
            let bytes = self.entries.get(href)?;
            (crate::is_picture_part(href) && crate::picture_type(bytes).is_some())
                .then(|| href.to_owned())
        });
        Some(Shape {
            place,
            content: Content::Picture { part, title },
            cut: false,
        })
    }

    /// The text of `holder` (a text box, a shape), the frame `frame`
    /// giving its defaults. A box of empty paragraphs has none.
    fn text_box(&self, frame: &Element, holder: &Element, room: &mut Room) -> TextBox {
        let class = frame.attribute(namespace::PRESENTATION, "class");
        let (family, name) = match frame.attribute(namespace::PRESENTATION, "style-name") {
            Some(name) => (Family::Presentation, Some(name)),
            None => (
                Family::Graphic,
                frame.attribute(namespace::DRAW, "style-name"),
            ),
        };
        let base = self.styles.look(family, name);
        let size = base.size.unwrap_or(match class {
            Some("title") => 40.0,
            Some("subtitle" | "outline") => 28.0,
            _ => 18.0,
        });
        let anchor = self
            .styles
            .anchor(family, name)
            .unwrap_or(if class == Some("title") {
                Anchor::Middle
            } else {
                Anchor::Top
            });
        let level = ListLevel {
            base,
            level: 0,
            bulleted: class == Some("outline"),
        };
        let mut paragraphs = Vec::new();
        self.paragraphs(holder, level, &mut paragraphs, room, 0);
        if paragraphs.iter().all(TextParagraph::is_empty) {
            paragraphs.clear();
        }
        TextBox {
            paragraphs,
            size,
            anchor,
        }
    }

    /// The paragraphs inside `parent` (a text box, a list, an item), at
    /// `level`, added to `out` within `room`.
    fn paragraphs(
        &self,
        parent: &Element,
        level: ListLevel,
        out: &mut Vec<TextParagraph>,
        room: &mut Room,
        depth: usize,
    ) {
        if !room.within(depth) {
            return;
        }
        for child in parent.elements() {
            if room.left == 0 {
                room.cut = true;
                return;
            }
            if child.is(namespace::TEXT, "p") || child.is(namespace::TEXT, "h") {
                if !room.take(ITEM_COST) {
                    return;
                }
                let style = child.attribute(namespace::TEXT, "style-name");
                let look = self.styles.look(Family::Paragraph, style).over(level.base);
                let mut runs = Vec::new();
                self.runs(child, look, &mut runs, room, 0);
                let mut paragraph = TextParagraph {
                    runs,
                    align: self.styles.align(Family::Paragraph, style),
                    bullet: None,
                    level: level.level,
                };
                // An empty line has no bullet.
                if level.bulleted && !paragraph.is_empty() {
                    paragraph.bullet = Some("•".to_owned());
                }
                out.push(paragraph);
            } else if child.is(namespace::TEXT, "list") {
                // A list in a list goes one level in; the first starts at
                // the margin.
                let inner = ListLevel {
                    level: if level.bulleted && depth > 0 {
                        level.level + 1
                    } else {
                        level.level
                    },
                    bulleted: true,
                    ..level
                };
                self.paragraphs(child, inner, out, room, depth + 1);
            } else if child.is(namespace::TEXT, "list-item") {
                self.paragraphs(child, level, out, room, depth + 1);
            } else if child.is(namespace::TEXT, "list-header") {
                // A list header is an item without a bullet.
                let unbulleted = ListLevel {
                    bulleted: false,
                    ..level
                };
                self.paragraphs(child, unbulleted, out, room, depth + 1);
            }
        }
    }

    /// The runs of text inside `element` with `look`, added to `runs`.
    fn runs(
        &self,
        element: &Element,
        look: Look,
        runs: &mut Vec<TextRun>,
        room: &mut Room,
        depth: usize,
    ) {
        if !room.within(depth) {
            return;
        }
        for child in &element.children {
            if room.left == 0 {
                room.cut = true;
                return;
            }
            match child {
                // OpenDocument collapses white space; `text:s` keeps it.
                Node::Text(text) => push_text(runs, &collapsed(text), look, room),
                Node::Element(inner) if inner.is(namespace::TEXT, "s") => {
                    let spaces = inner
                        .attribute(namespace::TEXT, "c")
                        .and_then(|count| count.parse::<usize>().ok())
                        .unwrap_or(1)
                        .clamp(1, room.left.max(1));
                    push_text(runs, &" ".repeat(spaces), look, room);
                }
                Node::Element(inner) if inner.is(namespace::TEXT, "tab") => {
                    push_text(runs, "\t", look, room);
                }
                Node::Element(inner) if inner.is(namespace::TEXT, "line-break") => {
                    push_text(runs, "\n", look, room);
                }
                Node::Element(inner)
                    if inner.is(namespace::TEXT, "note")
                        || inner.is(namespace::OFFICE, "annotation") => {}
                Node::Element(inner) if inner.is(namespace::TEXT, "span") => {
                    let style = inner.attribute(namespace::TEXT, "style-name");
                    let inner_look = self.styles.look(Family::Text, style).over(look);
                    self.runs(inner, inner_look, runs, room, depth + 1);
                }
                Node::Element(inner) => self.runs(inner, look, runs, room, depth + 1),
                _ => {}
            }
        }
    }

    /// The cells of the table `table`, within `room`.
    fn table(&self, table: &Element, room: &mut Room) -> Vec<Vec<TableCell>> {
        let mut rows = Vec::new();
        let all_rows = table.elements().flat_map(|child| {
            if child.is(namespace::TABLE, "table-header-rows")
                || child.is(namespace::TABLE, "table-rows")
            {
                child.elements().collect::<Vec<_>>()
            } else {
                vec![child]
            }
        });
        for row in all_rows.filter(|each| each.is(namespace::TABLE, "table-row")) {
            if rows.len() == MAX_TABLE_SIDE {
                room.cut = true;
                break;
            }
            let mut cells = Vec::new();
            for cell in row
                .elements()
                .filter(|each| each.is(namespace::TABLE, "table-cell"))
            {
                if cells.len() == MAX_TABLE_SIDE {
                    room.cut = true;
                    break;
                }
                if !room.take(ITEM_COST) {
                    break;
                }
                let count = |local: &str| {
                    cell.attribute(namespace::TABLE, local)
                        .and_then(|value| value.parse::<usize>().ok())
                        .unwrap_or(1)
                        .clamp(1, MAX_TABLE_SIDE)
                };
                let level = ListLevel {
                    base: Look::default(),
                    level: 0,
                    bulleted: false,
                };
                let mut paragraphs = Vec::new();
                self.paragraphs(cell, level, &mut paragraphs, room, 0);
                cells.push(TableCell {
                    paragraphs,
                    across: count("number-columns-spanned"),
                    down: count("number-rows-spanned"),
                });
            }
            rows.push(cells);
        }
        rows
    }
}

/// `text` with each run of white space one space, as OpenDocument reads
/// it.
fn collapsed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for character in text.chars() {
        if matches!(character, ' ' | '\t' | '\n' | '\r') {
            if !space {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(character);
            space = false;
        }
    }
    out
}

/// Where the OpenDocument shape `shape` is: `svg:x` and `svg:y`, else
/// the move in its `draw:transform` (its turn isn't shown).
fn odp_place(shape: &Element) -> Option<Rect> {
    let side = |local: &str| {
        shape
            .attribute(namespace::SVG, local)
            .and_then(length_points)
    };
    let moved = shape
        .attribute(namespace::DRAW, "transform")
        .and_then(translation);
    Some(Rect {
        x: side("x").or(moved.map(|pair| pair.x)).unwrap_or(0.0),
        y: side("y").or(moved.map(|pair| pair.y)).unwrap_or(0.0),
        width: side("width")?,
        height: side("height")?,
    })
}

/// The `translate(x y)` of a `draw:transform`, in points.
fn translation(transform: &str) -> Option<Pair> {
    let (_, rest) = transform.split_once("translate")?;
    let inside = rest.trim_start().strip_prefix('(')?;
    let (inside, _) = inside.split_once(')')?;
    let mut parts = inside
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|part| !part.is_empty());
    let x = length_points(parts.next()?)?;
    let y = parts.next().and_then(length_points).unwrap_or(0.0);
    Some(Pair { x, y })
}

/// The text of `element` and everything in it, up to
/// [`MAX_SHAPE_TEXT`].
fn element_text(element: &Element) -> String {
    let mut text = String::new();
    collect_text(element, &mut text, 0);
    text
}

/// Adds the text inside `element` to `out`, up to [`MAX_SHAPE_TEXT`].
fn collect_text(element: &Element, out: &mut String, depth: usize) {
    if depth > MAX_NESTING {
        return;
    }
    for child in &element.children {
        if out.len() >= MAX_SHAPE_TEXT {
            return;
        }
        match child {
            Node::Text(text) => {
                let mut end = text.len().min(MAX_SHAPE_TEXT - out.len());
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                out.push_str(&text[..end]);
            }
            Node::Element(inner) => collect_text(inner, out, depth + 1),
            _ => {}
        }
    }
}

/// `text` cut to [`MAX_TITLE`] characters.
fn shortened(text: &str) -> String {
    text.chars().take(MAX_TITLE).collect()
}

// --- PowerPoint ---

/// The slides of a PowerPoint file, hidden ones left out.
fn read_pptx(bytes: &[u8], limits: &Limits) -> Result<Deck, OdfError> {
    let package = Package::read_zip(bytes, limits)?;
    let main = crate::ooxml::main_part(&package, "ppt/presentation.xml", limits)?;
    let presentation = XmlDocument::from_bytes(
        package
            .get(&main.path)
            .ok_or(OdfError::MissingPart("presentation"))?,
        &main.path,
        limits,
    )?;
    if !is_in(&presentation.root, &P, "presentation") {
        return Err(OdfError::MissingPart("presentation"));
    }
    let size = p_child(&presentation.root, "sldSz")
        .and_then(|size| {
            let side = |name: &str| emu(plain(size, name)?).filter(|side| *side > 0.0);
            Some(Size {
                width: side("cx")?,
                height: side("cy")?,
            })
        })
        .unwrap_or(Size {
            width: 720.0,
            height: 540.0,
        });
    let mut reader = PptxReader {
        package: &package,
        entries: entry_index(&package),
        limits,
        placeholders: HashMap::new(),
        masters: HashMap::new(),
    };
    let mut deck = Deck::new(size, limits);
    let slides = p_child(&presentation.root, "sldIdLst")
        .into_iter()
        .flat_map(Element::elements)
        .filter(|each| is_in(each, &P, "sldId"));
    let mut read = HashSet::new();
    for slide in slides {
        let Some(path) = attribute_in(slide, &R, "id")
            .and_then(|id| main.relationships.get(id))
            .filter(|relationship| !relationship.external && relationship.kind.ends_with("/slide"))
            .map(|relationship| relationship.target.clone())
        else {
            continue;
        };
        // A slide named twice is shown once.
        if !read.insert(path.clone()) {
            continue;
        }
        let Some(bytes) = reader.entries.get(path.as_str()) else {
            continue;
        };
        let part = XmlDocument::from_bytes(bytes, &path, limits)?;
        if plain(&part.root, "show").is_some_and(|show| matches!(show, "0" | "false")) {
            continue;
        }
        if !deck.start_slide() {
            break;
        }
        reader.slide(&path, &part.root, &mut deck)?;
    }
    Ok(deck)
}

/// A length in EMU, in points.
fn emu(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .map(|value| value * POINTS_PER_EMU)
}

/// The first PresentationML child `local` of `element`.
fn p_child<'a>(element: &'a Element, local: &str) -> Option<&'a Element> {
    element.elements().find(|child| is_in(child, &P, local))
}

/// The first DrawingML child `local` of `element`.
fn a_child<'a>(element: &'a Element, local: &str) -> Option<&'a Element> {
    element.elements().find(|child| is_in(child, &A, local))
}

/// Where the placeholders of a layout or master are, by `idx` and by
/// type. A placeholder without a place of its own is `None`: its
/// master's is used.
#[derive(Debug, Default)]
struct Placeholders {
    by_index: HashMap<String, Option<Rect>>,
    by_type: HashMap<String, Option<Rect>>,
}

/// A placeholder a shape stands for.
#[derive(Debug, Clone, Default)]
struct PlaceholderKind {
    /// `title`, `body`, `ctrTitle`, …; a body when unset.
    kind: Option<String>,
    index: Option<String>,
}

impl PlaceholderKind {
    /// The type master pages name this one by.
    fn master_type(&self) -> &str {
        match self.kind.as_deref() {
            Some("ctrTitle" | "title") => "title",
            Some("subTitle" | "body" | "obj") | None => "body",
            Some(other) => other,
        }
    }

    /// The size of its text when nothing sets one, in points.
    fn default_size(&self) -> f64 {
        match self.kind.as_deref() {
            Some("ctrTitle" | "title") => 40.0,
            Some("subTitle" | "body" | "obj") | None => 24.0,
            Some(_) => 14.0,
        }
    }

    /// Whether its text is bulleted when nothing says.
    fn bulleted(&self) -> bool {
        matches!(self.kind.as_deref(), Some("body" | "obj") | None)
    }

    /// Whether its text sits in the middle when nothing says.
    fn centred(&self) -> bool {
        matches!(self.kind.as_deref(), Some("ctrTitle" | "title"))
    }
}

/// A map from a group's own coordinates (EMU) to the slide's (points).
#[derive(Debug, Clone, Copy)]
struct Transform {
    scale: Pair,
    offset: Pair,
}

impl Transform {
    /// The slide's own.
    fn slide() -> Self {
        Self {
            scale: Pair {
                x: POINTS_PER_EMU,
                y: POINTS_PER_EMU,
            },
            offset: Pair { x: 0.0, y: 0.0 },
        }
    }

    /// `rect` (EMU, in this transform's coordinates) on the slide.
    fn apply(self, rect: Rect) -> Rect {
        Rect {
            x: self.offset.x + rect.x * self.scale.x,
            y: self.offset.y + rect.y * self.scale.y,
            width: rect.width * self.scale.x,
            height: rect.height * self.scale.y,
        }
    }

    /// The transform inside the group whose `a:xfrm` is `frame`.
    fn inside(self, frame: &Element) -> Self {
        let pair = |local: &str, x: &str, y: &str| {
            let element = a_child(frame, local)?;
            let read = |name: &str| plain(element, name)?.trim().parse::<f64>().ok();
            Some(Pair {
                x: read(x)?,
                y: read(y)?,
            })
        };
        let (Some(offset), Some(extent)) = (pair("off", "x", "y"), pair("ext", "cx", "cy")) else {
            return self;
        };
        let child_offset = pair("chOff", "x", "y").unwrap_or(offset);
        let child_extent = pair("chExt", "cx", "cy").unwrap_or(extent);
        let ratio = |outer: f64, inner: f64| if inner > 0.0 { outer / inner } else { 1.0 };
        let ratio = Pair {
            x: ratio(extent.x, child_extent.x),
            y: ratio(extent.y, child_extent.y),
        };
        Self {
            scale: Pair {
                x: self.scale.x * ratio.x,
                y: self.scale.y * ratio.y,
            },
            offset: Pair {
                x: self.offset.x + self.scale.x * (offset.x - child_offset.x * ratio.x),
                y: self.offset.y + self.scale.y * (offset.y - child_offset.y * ratio.y),
            },
        }
    }
}

/// The place `a:xfrm` (or `p:xfrm`) `frame` gives, in its own EMU.
fn frame_rect(frame: &Element) -> Option<Rect> {
    let offset = a_child(frame, "off")?;
    let extent = a_child(frame, "ext")?;
    let read = |element: &Element, name: &str| plain(element, name)?.trim().parse::<f64>().ok();
    Some(Rect {
        x: read(offset, "x")?,
        y: read(offset, "y")?,
        width: read(extent, "cx")?,
        height: read(extent, "cy")?,
    })
}

/// Reads the shapes of PowerPoint slides.
struct PptxReader<'a> {
    package: &'a Package,
    entries: HashMap<&'a str, &'a [u8]>,
    limits: &'a Limits,
    /// The placeholders of each layout and master read, by part.
    placeholders: HashMap<String, Placeholders>,
    /// The master of each layout read, by part.
    masters: HashMap<String, Option<String>>,
}

/// The parts a slide's placeholders come from.
struct SlideSources {
    /// The slide's relationships.
    relationships: HashMap<String, Relationship>,
    layout: Option<String>,
    master: Option<String>,
}

impl PptxReader<'_> {
    /// The relationships of the part at `path`.
    fn relationships(&self, path: &str) -> Result<HashMap<String, Relationship>, OdfError> {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let folder = if folder.is_empty() {
            String::new()
        } else {
            format!("{folder}/")
        };
        crate::ooxml::package_relationships(
            self.package,
            &format!("{folder}_rels/{name}.rels"),
            &folder,
            self.limits,
        )
    }

    /// The part a relationship of `relationships` of type `kind` names:
    /// the first by id, if several do.
    fn related(relationships: &HashMap<String, Relationship>, kind: &str) -> Option<String> {
        relationships
            .iter()
            .filter(|(_, relationship)| !relationship.external && relationship.kind.ends_with(kind))
            .min_by_key(|(id, _)| id.as_str())
            .map(|(_, relationship)| relationship.target.clone())
    }

    /// The master of the layout at `layout`, read once.
    fn master_of(&mut self, layout: &str) -> Result<Option<String>, OdfError> {
        if let Some(master) = self.masters.get(layout) {
            return Ok(master.clone());
        }
        let master = Self::related(&self.relationships(layout)?, "/slideMaster");
        self.masters.insert(layout.to_owned(), master.clone());
        Ok(master)
    }

    /// Where the placeholders of the layout or master at `path` are,
    /// read once.
    fn placeholders_of(&mut self, path: &str) -> Result<&Placeholders, OdfError> {
        if !self.placeholders.contains_key(path) {
            let mut found = Placeholders::default();
            if let Some(bytes) = self.entries.get(path) {
                let part = XmlDocument::from_bytes(bytes, path, self.limits)?;
                let tree = p_child(&part.root, "cSld").and_then(|slide| p_child(slide, "spTree"));
                for shape in tree.into_iter().flat_map(Element::elements) {
                    let Some(kind) = placeholder(shape) else {
                        continue;
                    };
                    let place = shape_frame(shape)
                        .and_then(frame_rect)
                        .map(|place| Transform::slide().apply(place));
                    if let Some(index) = kind.index.clone() {
                        found.by_index.entry(index).or_insert(place);
                    }
                    found
                        .by_type
                        .entry(kind.master_type().to_owned())
                        .or_insert(place);
                }
            }
            self.placeholders.insert(path.to_owned(), found);
        }
        Ok(&self.placeholders[path])
    }

    /// Reads the slide at `path`, its root `root`, into the last slide.
    fn slide(&mut self, path: &str, root: &Element, deck: &mut Deck) -> Result<(), OdfError> {
        let relationships = self.relationships(path)?;
        let layout = Self::related(&relationships, "/slideLayout");
        let master = match &layout {
            Some(layout) => self.master_of(layout)?,
            None => None,
        };
        let sources = SlideSources {
            relationships,
            layout,
            master,
        };
        let Some(tree) = p_child(root, "cSld").and_then(|slide| p_child(slide, "spTree")) else {
            return Ok(());
        };
        self.shapes(tree, Transform::slide(), &sources, deck, 0)
    }

    /// The shapes inside `parent` (a shape tree, a group), added to the
    /// last slide.
    fn shapes(
        &mut self,
        parent: &Element,
        transform: Transform,
        sources: &SlideSources,
        deck: &mut Deck,
        depth: usize,
    ) -> Result<(), OdfError> {
        if !deck.within(depth) {
            return Ok(());
        }
        for child in parent.elements() {
            if !deck.room_for_shape() {
                return Ok(());
            }
            if is_in(child, &P, "grpSp") {
                let inner = p_child(child, "grpSpPr")
                    .and_then(|properties| a_child(properties, "xfrm"))
                    .map_or(transform, |frame| transform.inside(frame));
                self.shapes(child, inner, sources, deck, depth + 1)?;
            } else if is_in(child, &[crate::ooxml::MC], "AlternateContent") {
                if let Some(chosen) = alternative(child) {
                    self.shapes(chosen, transform, sources, deck, depth + 1)?;
                }
            } else if let Some(shape) = self.shape(child, transform, sources)? {
                deck.add(shape);
            }
        }
        Ok(())
    }

    /// The shape `element` (`p:sp`, `p:pic`, `p:graphicFrame`), if it
    /// shows something.
    fn shape(
        &mut self,
        element: &Element,
        transform: Transform,
        sources: &SlideSources,
    ) -> Result<Option<Shape>, OdfError> {
        let kind = placeholder(element);
        let mut room = Room::shape();
        // What it shows first: a shape showing nothing needs no place.
        let content = if is_in(element, &P, "sp") {
            p_child(element, "txBody")
                .map(|body| pptx_text(body, kind.as_ref(), &mut room))
                .filter(|text| !text.paragraphs.is_empty())
                .map(Content::Text)
        } else if is_in(element, &P, "pic") {
            Some(self.picture(element, sources))
        } else if is_in(element, &P, "graphicFrame") {
            a_child(element, "graphic")
                .and_then(|graphic| a_child(graphic, "graphicData"))
                .and_then(|data| a_child(data, "tbl"))
                .map(|table| Content::Table(pptx_table(table, &mut room)))
        } else {
            None
        };
        let Some(content) = content else {
            return Ok(None);
        };
        let place = match shape_frame(element).and_then(frame_rect) {
            Some(place) => Some(transform.apply(place)),
            None => match &kind {
                Some(kind) => self.inherited_place(kind, sources)?,
                None => None,
            },
        };
        Ok(place.map(|place| Shape {
            place,
            content,
            cut: room.cut,
        }))
    }

    /// The picture `p:pic` shows.
    fn picture(&self, element: &Element, sources: &SlideSources) -> Content {
        let title = p_child(element, "nvPicPr")
            .and_then(|properties| p_child(properties, "cNvPr"))
            .and_then(|properties| {
                plain(properties, "descr")
                    .filter(|text| !text.is_empty())
                    .or_else(|| plain(properties, "title"))
            })
            .unwrap_or_default();
        let part = p_child(element, "blipFill")
            .and_then(|fill| a_child(fill, "blip"))
            .and_then(|blip| attribute_in(blip, &R, "embed"))
            .and_then(|id| sources.relationships.get(id))
            .filter(|relationship| !relationship.external)
            .and_then(|relationship| {
                let bytes = self.entries.get(relationship.target.as_str())?;
                let media_type = crate::picture_type(bytes)?;
                let extension = crate::picture_extension(media_type)?;
                crate::ooxml::picture_part(&relationship.target, extension)
            });
        Content::Picture {
            part,
            title: shortened(title),
        }
    }

    /// Where the placeholder `kind` is on the slide's layout, else its
    /// master.
    fn inherited_place(
        &mut self,
        kind: &PlaceholderKind,
        sources: &SlideSources,
    ) -> Result<Option<Rect>, OdfError> {
        if let Some(layout) = &sources.layout {
            let found = self.placeholders_of(layout)?;
            let place = match kind
                .index
                .as_ref()
                .and_then(|index| found.by_index.get(index))
            {
                // The layout's own, with a place or deferring to the master.
                Some(place) => *place,
                None => found.by_type.get(kind.master_type()).copied().flatten(),
            };
            if place.is_some() {
                return Ok(place);
            }
        }
        if let Some(master) = &sources.master {
            let found = self.placeholders_of(master)?;
            return Ok(found.by_type.get(kind.master_type()).copied().flatten());
        }
        Ok(None)
    }
}

/// The placeholder the shape `element` stands for, if it is one.
fn placeholder(element: &Element) -> Option<PlaceholderKind> {
    let properties = element.elements().find(|each| {
        ["nvSpPr", "nvPicPr", "nvGraphicFramePr"]
            .iter()
            .any(|local| is_in(each, &P, local))
    })?;
    let placeholder =
        p_child(properties, "nvPr").and_then(|properties| p_child(properties, "ph"))?;
    Some(PlaceholderKind {
        kind: plain(placeholder, "type").map(str::to_owned),
        index: plain(placeholder, "idx").map(str::to_owned),
    })
}

/// The `xfrm` of the shape `element`.
fn shape_frame(element: &Element) -> Option<&Element> {
    if is_in(element, &P, "graphicFrame") {
        return p_child(element, "xfrm");
    }
    p_child(element, "spPr").and_then(|properties| a_child(properties, "xfrm"))
}

/// The text of the text body `body`, of a placeholder `kind` if it is
/// one, within `room`.
fn pptx_text(body: &Element, kind: Option<&PlaceholderKind>, room: &mut Room) -> TextBox {
    let properties = a_child(body, "bodyPr");
    let scale = properties
        .and_then(|properties| a_child(properties, "normAutofit"))
        .and_then(|fit| plain(fit, "fontScale"))
        .and_then(|scale| scale.parse::<f64>().ok())
        .filter(|scale| scale.is_finite() && *scale > 0.0)
        .map_or(1.0, |scale| (scale / 100_000.0).min(1.0));
    let list_size = a_child(body, "lstStyle")
        .and_then(|styles| a_child(styles, "lvl1pPr"))
        .and_then(|level| a_child(level, "defRPr"))
        .and_then(|look| hundredths(plain(look, "sz")?));
    let size = list_size.unwrap_or_else(|| kind.map_or(18.0, PlaceholderKind::default_size));
    let anchor = match properties.and_then(|properties| plain(properties, "anchor")) {
        Some("ctr") => Anchor::Middle,
        Some("b") => Anchor::Bottom,
        Some(_) => Anchor::Top,
        None if kind.is_some_and(PlaceholderKind::centred) => Anchor::Middle,
        None => Anchor::Top,
    };
    let bulleted = kind.is_some_and(PlaceholderKind::bulleted);
    let paragraphs = pptx_paragraphs(body, bulleted, scale, room);
    TextBox {
        paragraphs,
        size: size * scale,
        anchor,
    }
}

/// The paragraphs `a:p` of `body` (a text body), bulleted where
/// `bulleted` says unless they say otherwise, sizes times `scale`. A body
/// of empty paragraphs has none.
fn pptx_paragraphs(
    body: &Element,
    bulleted: bool,
    scale: f64,
    room: &mut Room,
) -> Vec<TextParagraph> {
    let mut paragraphs = Vec::new();
    for paragraph in body.elements().filter(|each| is_in(each, &A, "p")) {
        if !room.take(ITEM_COST) {
            break;
        }
        let properties = a_child(paragraph, "pPr");
        let level = properties
            .and_then(|properties| plain(properties, "lvl"))
            .and_then(|level| level.parse::<usize>().ok())
            .unwrap_or(0)
            .min(8);
        let bullet = properties.and_then(|properties| pptx_bullet(properties, bulleted));
        let mut runs = Vec::new();
        for child in paragraph.elements() {
            if is_in(child, &A, "r") || is_in(child, &A, "fld") {
                let look = a_child(child, "rPr")
                    .map(|look| pptx_look(look, scale))
                    .unwrap_or_default();
                if let Some(text) = a_child(child, "t") {
                    push_text(&mut runs, &element_text(text), look, room);
                }
            } else if is_in(child, &A, "br") {
                push_text(&mut runs, "\n", Look::default(), room);
            }
        }
        let mut read = TextParagraph {
            runs,
            align: properties
                .and_then(|properties| plain(properties, "algn"))
                .and_then(css_align),
            bullet: None,
            level,
        };
        // An empty paragraph keeps its line, without a bullet.
        if !read.is_empty() {
            read.bullet = match properties {
                Some(_) => bullet,
                None => bulleted.then(|| "•".to_owned()),
            };
        }
        paragraphs.push(read);
    }
    if paragraphs.iter().all(TextParagraph::is_empty) {
        paragraphs.clear();
    }
    paragraphs
}

/// The bullet `a:pPr` `properties` gives a paragraph, bulleted by
/// default if `bulleted`.
fn pptx_bullet(properties: &Element, bulleted: bool) -> Option<String> {
    if a_child(properties, "buNone").is_some() {
        return None;
    }
    if let Some(character) = a_child(properties, "buChar").and_then(|bullet| plain(bullet, "char"))
    {
        let symbol_font = a_child(properties, "buFont")
            .and_then(|font| plain(font, "typeface"))
            .is_some_and(is_symbol_font);
        return Some(if symbol_font {
            "•".to_owned()
        } else {
            bullet_shown(character)
        });
    }
    (a_child(properties, "buAutoNum").is_some() || bulleted).then(|| "•".to_owned())
}

/// Whether `typeface` is a symbol font, whose letters are pictures: a
/// bullet in it shows as "•".
fn is_symbol_font(typeface: &str) -> bool {
    let typeface = typeface.trim().to_ascii_lowercase();
    [
        "wingdings",
        "webdings",
        "symbol",
        "zapf dingbats",
        "marlett",
    ]
    .iter()
    .any(|font| typeface.starts_with(font))
}

/// The bullet `character` (`a:buChar`) as a browser can show it: a
/// symbol font's private character (Wingdings, OpenSymbol) is a plain
/// bullet here.
fn bullet_shown(character: &str) -> String {
    let shown: String = character
        .chars()
        .take(2)
        .filter(|c| !c.is_control() && !('\u{e000}'..='\u{f8ff}').contains(c))
        .collect();
    if shown.trim().is_empty() {
        "•".to_owned()
    } else {
        shown
    }
}

/// The look `a:rPr` sets, sizes times `scale`.
fn pptx_look(properties: &Element, scale: f64) -> Look {
    let flag = |name: &str| plain(properties, name).map(|value| matches!(value, "1" | "true"));
    Look {
        bold: flag("b"),
        italic: flag("i"),
        underline: plain(properties, "u").map(|underline| underline != "none"),
        size: plain(properties, "sz")
            .and_then(hundredths)
            .map(|size| size * scale),
    }
}

/// A size in hundredths of a point (`sz`), in points.
fn hundredths(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|size| size.is_finite() && *size > 0.0)
        .map(|size| size / 100.0)
}

/// The cells of the table `a:tbl`, within `room`.
fn pptx_table(table: &Element, room: &mut Room) -> Vec<Vec<TableCell>> {
    let mut rows = Vec::new();
    for row in table.elements().filter(|each| is_in(each, &A, "tr")) {
        if rows.len() == MAX_TABLE_SIDE {
            room.cut = true;
            break;
        }
        let mut cells = Vec::new();
        for (columns, cell) in row
            .elements()
            .filter(|each| is_in(each, &A, "tc"))
            .enumerate()
        {
            if columns == MAX_TABLE_SIDE {
                room.cut = true;
                break;
            }
            // Cells another spans are left out.
            let spanned = ["hMerge", "vMerge"]
                .iter()
                .any(|name| plain(cell, name).is_some_and(|value| matches!(value, "1" | "true")));
            if spanned {
                continue;
            }
            if !room.take(ITEM_COST) {
                break;
            }
            let count = |name: &str| {
                plain(cell, name)
                    .and_then(|value| value.parse::<usize>().ok())
                    .unwrap_or(1)
                    .clamp(1, MAX_TABLE_SIDE)
            };
            cells.push(TableCell {
                paragraphs: a_child(cell, "txBody")
                    .map(|body| pptx_paragraphs(body, false, 1.0, room))
                    .unwrap_or_default(),
                across: count("gridSpan"),
                down: count("rowSpan"),
            });
        }
        rows.push(cells);
    }
    rows
}

// --- HTML ---

/// `value` as a CSS number: finite, within ±1000, three decimals.
fn css_number(value: f64) -> String {
    let value = if value.is_finite() {
        value.clamp(-1_000.0, 1_000.0)
    } else {
        0.0
    };
    format!("{value:.3}")
}

/// The note shown when the HTML reaches [`MAX_HTML`].
const TOO_MUCH: &str =
    "<p class=\"slide-note\">Too much to show here: download the file to see the rest.</p>";

/// `deck` as HTML, its pictures from `pictures`. It stops after the
/// paragraph or shape that takes it past [`MAX_HTML`].
fn render(deck: &Deck, pictures: &PictureLinks) -> String {
    let mut out = String::from("<div class=\"slide-deck\">");
    if deck.slides.is_empty() {
        out.push_str("<p class=\"slide-note\">This file has no slides to show.</p>");
    }
    let count = deck.slides.len();
    let mut full = false;
    for (index, slide) in deck.slides.iter().enumerate() {
        if out.len() > MAX_HTML {
            full = true;
            break;
        }
        out.push_str(&format!(
            "<section class=\"slide\" id=\"slide-{}\" aria-label=\"Slide {} of {count}\"><div class=\"slide-page\" style=\"aspect-ratio:{} / 1\">",
            index + 1,
            index + 1,
            css_number(deck.size.width / deck.size.height),
        ));
        for shape in &slide.shapes {
            if out.len() > MAX_HTML {
                full = true;
                break;
            }
            render_shape(&mut out, shape, deck.size, pictures);
        }
        out.push_str(&format!(
            "</div><p class=\"slide-number\">{} / {count}</p></section>",
            index + 1
        ));
    }
    if full || out.len() > MAX_HTML {
        out.push_str(TOO_MUCH);
    } else if deck.more_slides {
        out.push_str(&format!(
            "<p class=\"slide-note\">Only the first {MAX_SLIDES} slides are shown: download the file to see them all.</p>"
        ));
    }
    if deck.cut {
        out.push_str("<p class=\"slide-note\">Some of the slides' content isn't shown: download the file to see it all.</p>");
    }
    out.push_str("</div>");
    out
}

/// Adds `shape`, on a slide of `size`, to `out`.
fn render_shape(out: &mut String, shape: &Shape, size: Size, pictures: &PictureLinks) {
    let place = shape.place;
    let share = |value: f64, whole: f64| css_number(value / whole * 100.0);
    let anchor = match &shape.content {
        Content::Text(text) => match text.anchor {
            Anchor::Top => "",
            Anchor::Middle => " middle",
            Anchor::Bottom => " bottom",
        },
        _ => "",
    };
    out.push_str(&format!(
        "<div class=\"slide-shape{anchor}\" style=\"left:{}%;top:{}%;width:{}%;height:{}%\">",
        share(place.x, size.width),
        share(place.y, size.height),
        share(place.width, size.width),
        share(place.height, size.height),
    ));
    // Sizes are shares of the slide's width (`cqw`), so text scales with
    // it.
    let width_share = |points: f64| css_number(points / size.width * 100.0);
    match &shape.content {
        Content::Text(text) => {
            out.push_str(&format!(
                "<div class=\"slide-text\" style=\"font-size:{}cqw\">",
                width_share(text.size)
            ));
            render_paragraphs(out, &text.paragraphs, &width_share);
            out.push_str("</div>");
        }
        Content::Picture { part, title } => match (part, &pictures.base) {
            (Some(part), Some(base)) => {
                out.push_str("<img class=\"slide-picture\" src=\"");
                escape(out, &format!("{base}{part}"));
                out.push_str("\" alt=\"");
                escape(out, title);
                out.push_str("\">");
            }
            _ => {
                out.push_str("<div class=\"slide-picture-missing\" role=\"img\" aria-label=\"");
                escape(out, if title.is_empty() { "Picture" } else { title });
                out.push_str("\"></div>");
            }
        },
        Content::Table(rows) => {
            out.push_str(&format!(
                "<table class=\"slide-table\" style=\"font-size:{}cqw\">",
                width_share(14.0)
            ));
            'rows: for row in rows {
                out.push_str("<tr>");
                for cell in row {
                    if out.len() > MAX_HTML {
                        out.push_str("</tr>");
                        break 'rows;
                    }
                    out.push_str("<td");
                    if cell.across > 1 {
                        out.push_str(&format!(" colspan=\"{}\"", cell.across));
                    }
                    if cell.down > 1 {
                        out.push_str(&format!(" rowspan=\"{}\"", cell.down));
                    }
                    out.push('>');
                    render_paragraphs(out, &cell.paragraphs, &width_share);
                    out.push_str("</td>");
                }
                out.push_str("</tr>");
            }
            out.push_str("</table>");
        }
    }
    out.push_str("</div>");
}

/// Adds `paragraphs` to `out`, stopping past [`MAX_HTML`]; `width_share`
/// writes a size in points as a share of the slide's width.
fn render_paragraphs(
    out: &mut String,
    paragraphs: &[TextParagraph],
    width_share: &dyn Fn(f64) -> String,
) {
    for paragraph in paragraphs {
        if out.len() > MAX_HTML {
            return;
        }
        out.push_str("<p");
        let mut style = String::new();
        if let Some(align) = paragraph.align {
            style.push_str(&format!("text-align:{align};"));
        }
        if paragraph.level > 0 {
            style.push_str(&format!("margin-left:{}em;", paragraph.level));
        }
        if !style.is_empty() {
            out.push_str(&format!(" style=\"{style}\""));
        }
        out.push('>');
        if let Some(bullet) = &paragraph.bullet {
            out.push_str("<span class=\"slide-bullet\">");
            escape(out, bullet);
            out.push_str("</span>");
        }
        for run in &paragraph.runs {
            let mut closing = String::new();
            if let Some(size) = run.look.size {
                out.push_str(&format!(
                    "<span style=\"font-size:{}cqw\">",
                    width_share(size)
                ));
                closing.insert_str(0, "</span>");
            }
            for (on, open, close) in [
                (run.look.bold, "<strong>", "</strong>"),
                (run.look.italic, "<em>", "</em>"),
                (run.look.underline, "<u>", "</u>"),
            ] {
                if on == Some(true) {
                    out.push_str(open);
                    closing.insert_str(0, close);
                }
            }
            for (index, line) in run.text.split('\n').enumerate() {
                if index > 0 {
                    out.push_str("<br>");
                }
                escape(out, line);
            }
            out.push_str(&closing);
        }
        if paragraph.runs.is_empty() {
            out.push_str("<br>");
        }
        out.push_str("</p>");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_read_in_points() {
        for (text, points) in [
            ("72pt", 72.0),
            ("1in", 72.0),
            ("2.54cm", 72.0),
            ("25.4mm", 72.0),
            ("1pc", 12.0),
            ("4px", 3.0),
        ] {
            let read = length_points(text).expect("a length");
            assert!((read - points).abs() < 1e-9, "{text}: {read}");
        }
        for bad in ["", "12", "12em", "pt", "NaNpt", "infcm"] {
            assert_eq!(length_points(bad), None, "{bad}");
        }
    }

    #[test]
    fn groups_map_their_coordinates_to_the_slide() {
        for (child_offset, x) in [(0.0, 30.0), (127_000.0, 10.0)] {
            let frame = crate::xml_document::XmlDocument::parse(
                &format!(
                    r#"<a:xfrm xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:off x="127000" y="254000"/><a:ext cx="254000" cy="254000"/><a:chOff x="{child_offset}" y="0"/><a:chExt cx="127000" cy="127000"/></a:xfrm>"#
                ),
                "test",
                &Limits::default(),
            )
            .expect("it parses");
            let inner = Transform::slide().inside(&frame.root);
            let place = inner.apply(Rect {
                x: 127_000.0,
                y: 0.0,
                width: 127_000.0,
                height: 63_500.0,
            });
            // Twice as large, from (10, 20) points, less the child offset.
            assert!((place.x - x).abs() < 1e-9, "{child_offset}: {place:?}");
            assert!((place.y - 20.0).abs() < 1e-9, "{place:?}");
            assert!((place.width - 20.0).abs() < 1e-9, "{place:?}");
            assert!((place.height - 10.0).abs() < 1e-9, "{place:?}");
        }
    }

    #[test]
    fn transforms_read_their_move() {
        let pair = translation("rotate (0.5) translate (2cm 1in)").expect("a move");
        assert!((pair.x - 2.0 * 72.0 / 2.54).abs() < 1e-9, "{pair:?}");
        assert!((pair.y - 72.0).abs() < 1e-9, "{pair:?}");
        assert!(translation("rotate (0.5)").is_none());
    }

    #[test]
    fn css_numbers_are_bounded() {
        assert_eq!(css_number(f64::NAN), "0.000");
        assert_eq!(css_number(f64::INFINITY), "0.000");
        assert_eq!(css_number(1e9), "1000.000");
        assert_eq!(css_number(12.345_67), "12.346");
    }

    #[test]
    fn white_space_collapses_as_opendocument_reads_it() {
        assert_eq!(collapsed("a  \n\t b"), "a b");
        assert_eq!(collapsed("  "), " ");
    }

    #[test]
    fn symbol_font_bullets_are_plain_bullets() {
        assert!(is_symbol_font("Wingdings 2"));
        assert!(is_symbol_font("Symbol"));
        assert!(!is_symbol_font("Arial"));
        assert_eq!(bullet_shown("\u{f0a7}"), "•");
        assert_eq!(bullet_shown("–"), "–");
    }
}
