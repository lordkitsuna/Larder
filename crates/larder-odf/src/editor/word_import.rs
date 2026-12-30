//! Word files read as text documents (14.4, D-088): the preview of a
//! `.docx`, and the `.odt` copy "Open in editor" makes of it.
//!
//! What the editor can show and change is kept: kinds of paragraph
//! (headings, title, subtitle, quotations, preformatted text), alignment,
//! lists, bold, italic, underline, strikethrough, superscript and
//! subscript, font, size, colours, links that pass
//! [`crate::is_safe_link`], tables with their spans and header rows, and
//! raster pictures. Everything else goes, its text kept; hidden and
//! deleted text goes too. The file comes from a user: the zip and every
//! XML part are read within the [`Limits`], and the text within
//! [`Limits::max_text`].

use std::collections::HashMap;
use std::sync::Arc;

use super::Editor;
use super::ParagraphKind;
use crate::Align;
use crate::Attribute;
use crate::Block;
use crate::Container;
use crate::ContainerKind;
use crate::Element;
use crate::Limits;
use crate::ListKind;
use crate::Node;
use crate::OdfError;
use crate::Paragraph;
use crate::ParagraphProperties;
use crate::Run;
use crate::TextPosition;
use crate::TextProperties;
use crate::Wrapper;
use crate::element;
use crate::namespace;
use crate::package::Package;
use crate::picture::PictureSize;
use crate::xml_document::XmlDocument;

/// WordprocessingML, as Word writes it and as ISO 29500 Strict names it.
const W: [&str; 2] = [
    "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    "http://purl.oclc.org/ooxml/wordprocessingml/main",
];

/// Relationship ids on elements.
const R: [&str; 2] = [
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
    "http://purl.oclc.org/ooxml/officeDocument/relationships",
];

/// DrawingML, where pictures are.
const A: [&str; 2] = [
    "http://schemas.openxmlformats.org/drawingml/2006/main",
    "http://purl.oclc.org/ooxml/drawingml/main",
];

/// Where drawings sit in the text.
const WP: [&str; 2] = [
    "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing",
    "http://purl.oclc.org/ooxml/drawingml/wordprocessingDrawing",
];

/// Older pictures, in VML.
const VML: &str = "urn:schemas-microsoft-com:vml";

/// Markup compatibility: one choice of content, and its fallback.
const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

/// Relationships between parts.
const RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

/// Where a Word file's pictures go in the document made of it: their path
/// in the Word file follows.
const WORD_PICTURES: &str = "Pictures/";

/// The start of the name of a picture whose path in the Word file can't
/// be a part name as it is: the path follows in hexadecimal.
const HEX_NAMED: &str = "larder-word-";

/// The widest table read, in grid columns: Word's own limit is 63.
const MAX_WORD_COLUMNS: usize = 64;

/// The most kinds of formatting read from one Word file.
const MAX_TEXT_STYLES: usize = 2_000;

/// The part of the Word file that the picture `part`, in a document
/// [`Editor::from_docx`] made, was read from (D-088). `None` for a part
/// that names none.
#[must_use]
pub fn word_picture_source(part: &str) -> Option<String> {
    let inside = part.strip_prefix(WORD_PICTURES)?;
    let Some(hex) = inside.strip_prefix(HEX_NAMED) else {
        return Some(inside.to_owned());
    };
    let (hex, _) = hex.rsplit_once('.')?;
    let digits = hex.as_bytes();
    if digits.len() % 2 != 0 {
        return None;
    }
    let bytes = digits
        .chunks(2)
        .map(|pair| {
            let pair = std::str::from_utf8(pair).ok()?;
            u8::from_str_radix(pair, 16).ok()
        })
        .collect::<Option<Vec<u8>>>()?;
    String::from_utf8(bytes).ok()
}

/// The name a picture at `source` in the Word file is stored under, its
/// `extension` given, so [`word_picture_source`] finds it again; `None`
/// if its path is too long for a part name.
fn picture_part(source: &str, extension: &str) -> Option<String> {
    let named = format!("{WORD_PICTURES}{source}");
    if crate::is_picture_part(&named) && !source.starts_with(HEX_NAMED) {
        return Some(named);
    }
    let hex: String = source.bytes().map(|byte| format!("{byte:02x}")).collect();
    let named = format!("{WORD_PICTURES}{HEX_NAMED}{hex}.{extension}");
    crate::is_picture_part(&named).then_some(named)
}

/// English Metric Units in a pixel (at 96 to the inch).
const EMU_PER_PIXEL: u64 = 9_525;

/// The most levels a Word list has.
const LIST_LEVELS: usize = 9;

/// The deepest a style may be based on another; further is a loop or
/// hostile.
const MAX_STYLE_CHAIN: usize = 16;

/// What a run costs from the text budget besides its characters, as
/// [`crate::run`] counts.
const RUN_COST: usize = 8;

impl Editor {
    /// A Word file (`.docx`) as a new text document, with what the editor
    /// knows of it kept (D-088). Refused: anything that isn't a readable
    /// Word file, and files past `limits`.
    pub fn from_docx(bytes: &[u8], limits: &Limits) -> Result<Self, OdfError> {
        let package = Package::read_zip(bytes, limits)?;
        let word = Word::read(&package, limits)?;
        let body = word
            .document
            .root
            .elements()
            .find(|element| is_w(element, "body"))
            .ok_or(OdfError::MissingPart("body"))?;
        let mut import = Import {
            editor: Editor::blank(),
            word: &word,
            text_left: limits.max_text,
            tables: 0,
            frames: 0,
            pictures: HashMap::new(),
            stored: 0,
            text_styles: HashMap::new(),
            paragraph_styles: HashMap::new(),
            list_style_names: HashMap::new(),
            last_list: None,
        };
        let mut blocks = import.blocks(body, false)?;
        let text = import.editor.text_prefix.clone();
        super::keep_a_paragraph(&mut blocks, &text);
        let mut editor = import.editor;
        editor.blocks = blocks;
        editor.after_structure();
        editor.changed = true;
        Ok(editor)
    }
}

/// Whether `element` is `local` in WordprocessingML.
fn is_w(element: &Element, local: &str) -> bool {
    element.local_name() == local
        && element
            .namespace
            .as_deref()
            .is_some_and(|uri| W.contains(&uri))
}

/// Whether `element` is `local` in one of `namespaces`.
fn is_in(element: &Element, namespaces: &[&str], local: &str) -> bool {
    element.local_name() == local
        && element
            .namespace
            .as_deref()
            .is_some_and(|uri| namespaces.contains(&uri))
}

/// The attribute `local` of `element` in one of `namespaces`.
fn attribute_in<'a>(element: &'a Element, namespaces: &[&str], local: &str) -> Option<&'a str> {
    namespaces
        .iter()
        .find_map(|uri| element.attribute(uri, local))
}

/// The WordprocessingML attribute `local` of `element`.
fn w_value<'a>(element: &'a Element, local: &str) -> Option<&'a str> {
    attribute_in(element, &W, local)
}

/// The attribute `local` of `element` without a namespace, as the
/// relationship and drawing parts write theirs.
fn plain<'a>(element: &'a Element, local: &str) -> Option<&'a str> {
    element
        .attributes
        .iter()
        .find(|attribute| attribute.namespace.is_none() && attribute.name == local)
        .map(|attribute| attribute.value.as_str())
}

/// The first WordprocessingML child `local` of `element`.
fn w_child<'a>(element: &'a Element, local: &str) -> Option<&'a Element> {
    element.elements().find(|child| is_w(child, local))
}

/// The value of `element`'s child `local`, `w:val`.
fn w_child_value<'a>(element: &'a Element, local: &str) -> Option<&'a str> {
    w_child(element, local).and_then(|child| w_value(child, "val"))
}

/// Whether an on/off property `element` (`<w:b/>`, `<w:b w:val="0"/>`)
/// is on.
fn is_on(element: &Element) -> bool {
    !matches!(
        w_value(element, "val"),
        Some("0" | "false" | "off" | "none")
    )
}

/// The parts of a Word file the import reads.
struct Word<'a> {
    package: &'a Package,
    /// `word/document.xml`, or where the package says.
    document: XmlDocument,
    /// The main part's relationships, by id.
    relationships: HashMap<String, Relationship>,
    styles: HashMap<String, WordStyle>,
    /// What each list's levels are, by `w:numId`.
    lists: HashMap<String, [ListKind; LIST_LEVELS]>,
}

/// The list paragraph properties (`w:numPr`) set, each part of it left
/// to the style where missing.
#[derive(Debug, Clone, Default)]
struct Numbering {
    /// `w:numId`; "0" is none.
    list: Option<String>,
    /// `w:ilvl`.
    level: Option<usize>,
}

/// A part the main part points to, or an outside address.
#[derive(Debug, Clone)]
struct Relationship {
    target: String,
    external: bool,
    kind: String,
}

/// A paragraph or character style, as far as the import uses it.
#[derive(Debug, Clone, Default)]
struct WordStyle {
    /// Its name, in lower case: `heading 1`.
    name: String,
    based_on: Option<String>,
    /// Its outline level, 0 for the top.
    outline: Option<u8>,
    align: Option<Align>,
    numbering: Numbering,
    format: TextProperties,
    /// Whether its text is hidden (`w:vanish`).
    hidden: Option<bool>,
}

/// Where a paragraph is in a Word list.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ListPlace {
    /// `w:numId`; "0" is none.
    list: String,
    /// 0 for the outermost level.
    level: usize,
}

impl<'a> Word<'a> {
    fn read(package: &'a Package, limits: &Limits) -> Result<Self, OdfError> {
        let main = package_relationships(package, "_rels/.rels", "", limits)?
            .into_values()
            .find(|relationship| relationship.kind.ends_with("/officeDocument"))
            .map_or_else(|| "word/document.xml".to_owned(), |main| main.target);
        let bytes = package
            .get(&main)
            .ok_or(OdfError::MissingPart("Word document"))?;
        let document = XmlDocument::from_bytes(bytes, &main, limits)?;
        let folder = main
            .rsplit_once('/')
            .map_or(String::new(), |(folder, _)| format!("{folder}/"));
        let name = main.rsplit('/').next().unwrap_or_default();
        let relationships = package_relationships(
            package,
            &format!("{folder}_rels/{name}.rels"),
            &folder,
            limits,
        )?;
        let part_of = |kind: &str, fallback: &str| {
            relationships
                .values()
                .find(|relationship| !relationship.external && relationship.kind.ends_with(kind))
                .map_or_else(
                    || format!("{folder}{fallback}"),
                    |found| found.target.clone(),
                )
        };
        let styles = match package.get(&part_of("/styles", "styles.xml")) {
            Some(bytes) => read_styles(&XmlDocument::from_bytes(bytes, "styles", limits)?.root),
            None => HashMap::new(),
        };
        let lists = match package.get(&part_of("/numbering", "numbering.xml")) {
            Some(bytes) => read_lists(
                &XmlDocument::from_bytes(bytes, "numbering", limits)?.root,
                &styles,
            ),
            None => HashMap::new(),
        };
        Ok(Self {
            package,
            document,
            relationships,
            styles,
            lists,
        })
    }

    /// The style `id` and those it is based on, nearest first.
    fn chain(&self, id: Option<&str>) -> Vec<&WordStyle> {
        let mut chain = Vec::new();
        let mut next = id;
        while let Some(id) = next {
            let Some(style) = self.styles.get(id) else {
                break;
            };
            if chain.len() == MAX_STYLE_CHAIN {
                break;
            }
            chain.push(style);
            next = style.based_on.as_deref();
        }
        chain
    }

    /// What a paragraph styled `id` is.
    fn kind_of(&self, id: Option<&str>) -> ParagraphKind {
        for style in self.chain(id) {
            if let Some(kind) = kind_named(&style.name) {
                return kind;
            }
            if let Some(kind) = style.outline.and_then(outline_kind) {
                return kind;
            }
        }
        ParagraphKind::Normal
    }

    /// Whether the style `id` hides its text, if it says.
    fn hidden_by(&self, id: Option<&str>) -> Option<bool> {
        self.chain(id).iter().find_map(|style| style.hidden)
    }

    /// The emphasis the style `id` gives its text, the nearest style's
    /// winning. Fonts, sizes and colours of styles are left to the new
    /// document's own styles: written on every run, they would bury the
    /// formatting set by hand.
    fn format_of(&self, id: Option<&str>) -> TextProperties {
        let mut format = TextProperties::default();
        for style in self.chain(id).into_iter().rev() {
            format = over(&format, &style.format);
        }
        TextProperties {
            bold: format.bold,
            italic: format.italic,
            underline: format.underline,
            strikethrough: format.strikethrough,
            position: format.position,
            ..TextProperties::default()
        }
    }
}

/// The kind of paragraph the outline level `level` makes: 0 to 8 are
/// headings (past the sixth shown as the sixth, as names are), 9 body
/// text.
fn outline_kind(level: u8) -> Option<ParagraphKind> {
    match level {
        0..=8 => Some(ParagraphKind::Heading((level + 1).min(6))),
        9 => Some(ParagraphKind::Normal),
        _ => None,
    }
}

/// The kind of paragraph a style called `name` (lower case) makes, if its
/// name says.
fn kind_named(name: &str) -> Option<ParagraphKind> {
    if let Some(level) = name.strip_prefix("heading ") {
        let level = level.trim().parse::<u8>().ok()?;
        return Some(ParagraphKind::Heading(level.clamp(1, 6)));
    }
    match name {
        "title" => Some(ParagraphKind::Title),
        "subtitle" => Some(ParagraphKind::Subtitle),
        "quote" | "intense quote" => Some(ParagraphKind::Quote),
        "html preformatted" | "plain text" | "code" => Some(ParagraphKind::Code),
        _ => None,
    }
}

/// The relationships in the part at `path`, their targets as package
/// paths (from `folder` where relative).
fn package_relationships(
    package: &Package,
    path: &str,
    folder: &str,
    limits: &Limits,
) -> Result<HashMap<String, Relationship>, OdfError> {
    let Some(bytes) = package.get(path) else {
        return Ok(HashMap::new());
    };
    let root = XmlDocument::from_bytes(bytes, path, limits)?.root;
    let mut found = HashMap::new();
    for each in root
        .elements()
        .filter(|each| each.is(RELATIONSHIPS, "Relationship"))
    {
        let (Some(id), Some(target)) = (plain(each, "Id"), plain(each, "Target")) else {
            continue;
        };
        let external = plain(each, "TargetMode") == Some("External");
        let target = if external {
            target.to_owned()
        } else {
            resolve(folder, &percent_decoded(target))
        };
        found.insert(
            id.to_owned(),
            Relationship {
                target,
                external,
                kind: plain(each, "Type").unwrap_or_default().to_owned(),
            },
        );
    }
    Ok(found)
}

/// `target`, a part's address, with its `%XX` escapes undone: the part
/// `media/image 1.png` is written `media/image%201.png`. As it is if it
/// isn't text then.
fn percent_decoded(target: &str) -> String {
    let bytes = target.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        let escaped = (byte == b'%')
            .then(|| bytes.get(index + 1..index + 3))
            .flatten()
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match escaped {
            Some(value) => {
                decoded.push(value);
                index += 3;
            }
            None => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded).unwrap_or_else(|_| target.to_owned())
}

/// `target` as a package path: from the root if it starts with `/`, else
/// from `folder`, with `.` and `..` worked out.
fn resolve(folder: &str, target: &str) -> String {
    let joined = match target.strip_prefix('/') {
        Some(absolute) => absolute.to_owned(),
        None => format!("{folder}{target}"),
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/")
}

/// The paragraph and character styles of `styles.xml`, by id.
fn read_styles(root: &Element) -> HashMap<String, WordStyle> {
    let mut styles = HashMap::new();
    for style in root.elements().filter(|each| is_w(each, "style")) {
        let Some(id) = w_value(style, "styleId") else {
            continue;
        };
        let paragraph = w_child(style, "pPr");
        styles.insert(
            id.to_owned(),
            WordStyle {
                name: w_child_value(style, "name")
                    .unwrap_or_default()
                    .to_lowercase(),
                based_on: w_child_value(style, "basedOn").map(str::to_owned),
                outline: paragraph
                    .and_then(|properties| w_child_value(properties, "outlineLvl"))
                    .and_then(|level| level.parse().ok()),
                align: paragraph.and_then(align_of),
                numbering: paragraph.map(numbering_of).unwrap_or_default(),
                format: w_child(style, "rPr").map(run_format).unwrap_or_default(),
                hidden: w_child(style, "rPr")
                    .and_then(|properties| w_child(properties, "vanish"))
                    .map(is_on),
            },
        );
    }
    styles
}

/// What each list's levels are (`numbering.xml`), by `w:numId`: from
/// its abstract list, or the list a list style (`w:numStyleLink`) names,
/// with the list's own overrides.
fn read_lists(
    root: &Element,
    styles: &HashMap<String, WordStyle>,
) -> HashMap<String, [ListKind; LIST_LEVELS]> {
    let mut abstract_lists = HashMap::new();
    let mut linked = HashMap::new();
    for list in root.elements().filter(|each| is_w(each, "abstractNum")) {
        let Some(id) = w_value(list, "abstractNumId") else {
            continue;
        };
        let mut kinds = [ListKind::Bulleted; LIST_LEVELS];
        set_levels(list, "lvl", &mut kinds);
        abstract_lists.insert(id.to_owned(), kinds);
        if let Some(style) = w_child_value(list, "numStyleLink") {
            linked.insert(id.to_owned(), style.to_owned());
        }
    }
    let abstract_of: HashMap<&str, &str> = root
        .elements()
        .filter(|each| is_w(each, "num"))
        .filter_map(|list| {
            Some((
                w_value(list, "numId")?,
                w_child_value(list, "abstractNumId")?,
            ))
        })
        .collect();
    // A list style's list is followed once: one naming another style is
    // left as it is.
    let kinds_of = |id: &str| {
        let through_style = linked
            .get(id)
            .and_then(|style| styles.get(style))
            .and_then(|style| style.numbering.list.as_deref())
            .and_then(|list| abstract_of.get(list))
            .and_then(|other| abstract_lists.get(*other));
        through_style.or_else(|| abstract_lists.get(id)).copied()
    };
    let mut lists = HashMap::new();
    for list in root.elements().filter(|each| is_w(each, "num")) {
        let kinds = w_child_value(list, "abstractNumId").and_then(kinds_of);
        if let (Some(id), Some(mut kinds)) = (w_value(list, "numId"), kinds) {
            for change in list.elements().filter(|each| is_w(each, "lvlOverride")) {
                set_levels(change, "lvl", &mut kinds);
            }
            lists.insert(id.to_owned(), kinds);
        }
    }
    lists
}

/// Sets in `kinds` what the levels `w:lvl` (children of `parent` called
/// `local`) are.
fn set_levels(parent: &Element, local: &str, kinds: &mut [ListKind; LIST_LEVELS]) {
    for level in parent.elements().filter(|each| is_w(each, local)) {
        let index = w_value(level, "ilvl").and_then(|index| index.parse::<usize>().ok());
        if let Some(kind) = index.and_then(|index| kinds.get_mut(index)) {
            *kind = match w_child_value(level, "numFmt") {
                Some("bullet" | "none") | None => ListKind::Bulleted,
                Some(_) => ListKind::Numbered,
            };
        }
    }
}

/// The alignment paragraph properties `w:pPr` set.
fn align_of(properties: &Element) -> Option<Align> {
    match w_child_value(properties, "jc")? {
        "left" | "start" => Some(Align::Start),
        "right" | "end" => Some(Align::End),
        "center" => Some(Align::Center),
        "both" | "distribute" | "lowKashida" | "mediumKashida" | "highKashida"
        | "thaiDistribute" => Some(Align::Justify),
        _ => None,
    }
}

/// The list paragraph properties `w:pPr` give.
fn numbering_of(properties: &Element) -> Numbering {
    let Some(numbering) = w_child(properties, "numPr") else {
        return Numbering::default();
    };
    Numbering {
        list: w_child_value(numbering, "numId").map(str::to_owned),
        level: w_child_value(numbering, "ilvl")
            .and_then(|level| level.parse::<usize>().ok())
            .map(|level| level.min(LIST_LEVELS - 1)),
    }
}

/// The formatting run properties `w:rPr` set.
fn run_format(properties: &Element) -> TextProperties {
    let mut format = TextProperties::default();
    for property in properties.elements() {
        let value = w_value(property, "val");
        match property.local_name() {
            _ if !W.contains(&property.namespace.as_deref().unwrap_or_default()) => {}
            "b" => format.bold = Some(is_on(property)),
            "i" => format.italic = Some(is_on(property)),
            "u" => format.underline = Some(value != Some("none")),
            "strike" | "dstrike" => format.strikethrough = Some(is_on(property)),
            "vertAlign" => {
                format.position = match value {
                    Some("superscript") => Some(TextPosition::Super),
                    Some("subscript") => Some(TextPosition::Sub),
                    Some("baseline") => Some(TextPosition::Normal),
                    _ => format.position,
                };
            }
            "color" => format.color = value.and_then(hex_colour).or(format.color),
            "highlight" => format.highlight = value.and_then(highlight_colour),
            "shd" if format.highlight.is_none() => {
                format.highlight = w_value(property, "fill").and_then(hex_colour);
            }
            "sz" => format.font_size = value.and_then(half_points),
            "rFonts" => {
                format.font_family = w_value(property, "ascii")
                    .or_else(|| w_value(property, "hAnsi"))
                    .map(str::to_owned)
                    .or(format.font_family);
            }
            _ => {}
        }
    }
    format
}

/// `value` (`1F4E79`) as `#1f4e79`; `None` for `auto` or anything else.
fn hex_colour(value: &str) -> Option<String> {
    (value.len() == 6 && value.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| format!("#{}", value.to_ascii_lowercase()))
}

/// A highlight Word names, as a colour.
fn highlight_colour(name: &str) -> Option<String> {
    let colour = match name {
        "yellow" => "#ffff00",
        "green" => "#00ff00",
        "cyan" => "#00ffff",
        "magenta" => "#ff00ff",
        "blue" => "#0000ff",
        "red" => "#ff0000",
        "darkBlue" => "#000080",
        "darkCyan" => "#008080",
        "darkGreen" => "#008000",
        "darkMagenta" => "#800080",
        "darkRed" => "#800000",
        "darkYellow" => "#808000",
        "darkGray" => "#808080",
        "lightGray" => "#c0c0c0",
        "black" => "#000000",
        "white" => "#ffffff",
        _ => return None,
    };
    Some(colour.to_owned())
}

/// A size in half points (`w:sz`), `21`, as `10.5pt`.
fn half_points(value: &str) -> Option<String> {
    let half = value
        .parse::<u32>()
        .ok()
        .filter(|half| (1..=3_276).contains(half))?;
    Some(if half % 2 == 0 {
        format!("{}pt", half / 2)
    } else {
        format!("{}.5pt", half / 2)
    })
}

/// `over` set on top of `base`.
fn over(base: &TextProperties, over: &TextProperties) -> TextProperties {
    TextProperties {
        bold: over.bold.or(base.bold),
        italic: over.italic.or(base.italic),
        underline: over.underline.or(base.underline),
        strikethrough: over.strikethrough.or(base.strikethrough),
        font_family: over
            .font_family
            .clone()
            .or_else(|| base.font_family.clone()),
        font_size: over.font_size.clone().or_else(|| base.font_size.clone()),
        color: over.color.clone().or_else(|| base.color.clone()),
        highlight: over.highlight.clone().or_else(|| base.highlight.clone()),
        position: over.position.or(base.position),
    }
}

/// `format` with only what is set: off is the same as unset in a new
/// document.
fn worth_keeping(format: &TextProperties) -> TextProperties {
    TextProperties {
        bold: format.bold.filter(|on| *on),
        italic: format.italic.filter(|on| *on),
        underline: format.underline.filter(|on| *on),
        strikethrough: format.strikethrough.filter(|on| *on),
        position: format
            .position
            .filter(|position| *position != TextPosition::Normal),
        ..format.clone()
    }
}

/// The building of the document.
struct Import<'a> {
    editor: Editor,
    word: &'a Word<'a>,
    /// What more text may be read ([`Limits::max_text`]).
    text_left: usize,
    tables: usize,
    frames: usize,
    /// Pictures stored, by their Word part: the part here and size; `None`
    /// for one that can't be shown.
    pictures: HashMap<String, Option<StoredPicture>>,
    /// Bytes of pictures stored.
    stored: usize,
    /// The text styles made, by what they set: each is made once.
    text_styles: HashMap<TextProperties, String>,
    /// The paragraph styles made for alignment.
    paragraph_styles: HashMap<AlignedStyle, String>,
    /// The list style of each kind of list.
    list_style_names: HashMap<ListKind, String>,
    /// The `w:numId` of the last list put together, ended or not.
    last_list: Option<String>,
}

/// A kind of paragraph, aligned.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct AlignedStyle {
    kind: String,
    align: Align,
}

/// A picture stored in the new document.
#[derive(Debug, Clone)]
struct StoredPicture {
    part: String,
    size: PictureSize,
}

/// A paragraph or table read, before lists are put together.
enum Item {
    Paragraph(ReadParagraph),
    Table(Container),
}

/// A paragraph read, and the list it is in.
struct ReadParagraph {
    paragraph: Paragraph,
    list: Option<ListPlace>,
}

/// What a run of text is written with.
#[derive(Debug, Clone, Default)]
struct Inline {
    format: TextProperties,
    link: Option<String>,
    /// Whether the paragraph's style hides its text.
    hidden: bool,
}

impl Import<'_> {
    /// Takes `cost` from the text budget.
    fn spend(&mut self, cost: usize) -> Result<(), OdfError> {
        self.text_left = self
            .text_left
            .checked_sub(cost)
            .ok_or(OdfError::TooLarge("more text than Larder reads"))?;
        Ok(())
    }

    /// The blocks of `parent` (the body, a cell), lists put together.
    fn blocks(&mut self, parent: &Element, in_cell: bool) -> Result<Vec<Block>, OdfError> {
        let mut items = Vec::new();
        self.items(parent, in_cell, &mut items)?;
        Ok(self.with_lists(items))
    }

    /// The paragraphs and tables of `parent`, in order, through content
    /// controls and tracked insertions.
    fn items(
        &mut self,
        parent: &Element,
        in_cell: bool,
        items: &mut Vec<Item>,
    ) -> Result<(), OdfError> {
        for child in parent.elements() {
            if is_w(child, "p") {
                items.push(Item::Paragraph(self.paragraph(child, in_cell)?));
            } else if is_w(child, "tbl") {
                items.push(Item::Table(self.table(child)?));
            } else if ["sdt", "sdtContent", "ins", "customXml", "moveTo"]
                .iter()
                .any(|local| is_w(child, local))
            {
                self.items(child, in_cell, items)?;
            } else if is_in(child, &[MC], "AlternateContent")
                && let Some(chosen) = alternative(child)
            {
                self.items(chosen, in_cell, items)?;
            }
        }
        Ok(())
    }

    /// The paragraph `w:p`, and the list it is in.
    fn paragraph(&mut self, element: &Element, in_cell: bool) -> Result<ReadParagraph, OdfError> {
        self.spend(RUN_COST)?;
        let properties = w_child(element, "pPr");
        let style = properties.and_then(|properties| w_child_value(properties, "pStyle"));
        let mut kind = self.word.kind_of(style);
        if let Some(own) = properties
            .and_then(|properties| w_child_value(properties, "outlineLvl"))
            .and_then(|level| level.parse::<u8>().ok())
            .and_then(outline_kind)
        {
            kind = own;
        }
        let heading = matches!(kind, ParagraphKind::Heading(_));
        let chain = self.word.chain(style);
        let align = properties
            .and_then(align_of)
            .or_else(|| chain.iter().find_map(|style| style.align));
        // Each part of the place in a list comes from the paragraph, else
        // its style; headings Word numbers through their style aren't
        // lists here.
        let own = properties.map(numbering_of).unwrap_or_default();
        let from_style = (!heading)
            .then(|| {
                chain
                    .iter()
                    .find(|style| style.numbering.list.is_some())
                    .map(|style| style.numbering.clone())
            })
            .flatten()
            .unwrap_or_default();
        let list = own
            .list
            .or(from_style.list)
            .filter(|list| self.word.lists.contains_key(list))
            .map(|list| ListPlace {
                list,
                level: own.level.or(from_style.level).unwrap_or(0),
            });
        // A heading's, title's or other kind's look comes from its style
        // here.
        let base = if kind == ParagraphKind::Normal {
            self.word.format_of(style)
        } else {
            TextProperties::default()
        };
        let mut runs = Vec::new();
        let inline = Inline {
            format: base,
            link: None,
            hidden: self.word.hidden_by(style).unwrap_or(false),
        };
        self.inline(element, &inline, &mut runs)?;

        let text = self.editor.text_prefix.clone();
        let kind_style = match kind {
            ParagraphKind::Normal if in_cell => "Table_20_Contents".to_owned(),
            other => other.style(),
        };
        let style_name = match align {
            Some(align) => self.aligned(kind_style, align),
            None => kind_style,
        };
        let mut paragraph = Paragraph::new(&text, Some(&style_name));
        if let ParagraphKind::Heading(level) = kind {
            paragraph.set_heading_level(Some(level), &text);
        }
        paragraph.set_runs(crate::run::normalize(&runs));
        Ok(ReadParagraph { paragraph, list })
    }

    /// The paragraph style `kind`, aligned as `align`, made once.
    fn aligned(&mut self, kind: String, align: Align) -> String {
        let key = AlignedStyle { kind, align };
        if let Some(name) = self.paragraph_styles.get(&key) {
            return name.clone();
        }
        let name = self.editor.document.paragraph_style(
            Some(&key.kind),
            &ParagraphProperties {
                align: Some(align),
                ..ParagraphProperties::default()
            },
        );
        self.paragraph_styles.insert(key, name.clone());
        name
    }

    /// The text style setting `format`, made once; past
    /// [`MAX_TEXT_STYLES`] the file is refused.
    fn text_style(&mut self, format: &TextProperties) -> Result<String, OdfError> {
        if let Some(name) = self.text_styles.get(format) {
            return Ok(name.clone());
        }
        if self.text_styles.len() >= MAX_TEXT_STYLES {
            return Err(OdfError::TooLarge(
                "more kinds of formatting than Larder reads",
            ));
        }
        let name = self.editor.document.text_style(format);
        self.text_styles.insert(format.clone(), name.clone());
        Ok(name)
    }

    /// The runs inside `element` (a paragraph, link, insertion, field).
    fn inline(
        &mut self,
        element: &Element,
        inline: &Inline,
        runs: &mut Vec<Run>,
    ) -> Result<(), OdfError> {
        for child in element.elements() {
            if is_w(child, "r") {
                self.run(child, inline, runs)?;
            } else if is_w(child, "hyperlink") {
                let link = self.link_of(child);
                let inner = Inline {
                    link: link.or_else(|| inline.link.clone()),
                    ..inline.clone()
                };
                self.inline(child, &inner, runs)?;
            } else if [
                "ins",
                "smartTag",
                "sdt",
                "sdtContent",
                "fldSimple",
                "customXml",
                "moveTo",
                "dir",
                "bdo",
            ]
            .iter()
            .any(|local| is_w(child, local))
            {
                self.inline(child, inline, runs)?;
            } else if is_in(child, &[MC], "AlternateContent")
                && let Some(chosen) = alternative(child)
            {
                self.inline(chosen, inline, runs)?;
            }
        }
        Ok(())
    }

    /// Where the hyperlink `w:hyperlink` goes, if it is a safe address.
    /// Links within the document (`w:anchor`) aren't kept: Larder's links
    /// go to web and mail addresses. Their text is.
    fn link_of(&self, link: &Element) -> Option<String> {
        let target = self
            .word
            .relationships
            .get(attribute_in(link, &R, "id")?)
            .filter(|relationship| relationship.external)
            .map(|relationship| relationship.target.clone())?;
        crate::is_safe_link(&target).then_some(target)
    }

    /// The text and pictures of the run `w:r`.
    fn run(&mut self, run: &Element, inline: &Inline, runs: &mut Vec<Run>) -> Result<(), OdfError> {
        let properties = w_child(run, "rPr");
        let character_style = properties.and_then(|properties| w_child_value(properties, "rStyle"));
        // Hidden by the run, else its character style, else the
        // paragraph's style.
        let hidden = properties
            .and_then(|properties| w_child(properties, "vanish"))
            .map(is_on)
            .or_else(|| self.word.hidden_by(character_style))
            .unwrap_or(inline.hidden);
        if hidden || !run.elements().any(shows_something) {
            return Ok(());
        }
        let mut format = over(&inline.format, &self.word.format_of(character_style));
        if let Some(properties) = properties {
            format = over(&format, &run_format(properties));
        }
        let wrappers = self.wrappers(&worth_keeping(&format), inline.link.as_deref())?;
        let mut text = String::new();
        for child in run.elements() {
            match child.local_name() {
                _ if !W.contains(&child.namespace.as_deref().unwrap_or_default()) => {
                    if is_in(child, &[MC], "AlternateContent")
                        && let Some(chosen) = alternative(child)
                    {
                        self.objects(chosen, &mut text, &wrappers, runs)?;
                    }
                }
                "t" => text.push_str(&element_text(child)),
                "tab" | "ptab" => text.push('\t'),
                "br" if !matches!(w_value(child, "type"), Some("page" | "column")) => {
                    text.push('\n');
                }
                "cr" => text.push('\n'),
                "noBreakHyphen" => text.push('\u{2011}'),
                "softHyphen" => text.push('\u{ad}'),
                "drawing" | "pict" | "object" => {
                    self.objects(child, &mut text, &wrappers, runs)?;
                }
                _ => {}
            }
        }
        self.push_text(text, &wrappers, runs)
    }

    /// Ends the text so far with `wrappers`, then adds the pictures inside
    /// `element`.
    fn objects(
        &mut self,
        element: &Element,
        text: &mut String,
        wrappers: &[Arc<Wrapper>],
        runs: &mut Vec<Run>,
    ) -> Result<(), OdfError> {
        self.push_text(std::mem::take(text), wrappers, runs)?;
        let mut found = Vec::new();
        pictures_in(element, &mut found, 0);
        for picture in found {
            if let Some(frame) = self.frame(&picture)? {
                runs.push(Run::Object {
                    node: Node::Element(frame),
                    wrappers: wrappers.to_vec(),
                });
            }
        }
        Ok(())
    }

    /// Adds `text` as a run, if there is any.
    fn push_text(
        &mut self,
        text: String,
        wrappers: &[Arc<Wrapper>],
        runs: &mut Vec<Run>,
    ) -> Result<(), OdfError> {
        if text.is_empty() {
            return Ok(());
        }
        self.spend(text.len().saturating_add(RUN_COST))?;
        runs.push(Run::Text {
            text: crate::run::clean_text(&text),
            wrappers: wrappers.to_vec(),
        });
        Ok(())
    }

    /// The span (and link) a run of `format` is written in.
    fn wrappers(
        &mut self,
        format: &TextProperties,
        link: Option<&str>,
    ) -> Result<Vec<Arc<Wrapper>>, OdfError> {
        let text = self.editor.text_prefix.clone();
        let mut wrappers = Vec::new();
        if let Some(href) = link {
            let xlink = self.editor.document.prefix(namespace::XLINK, "xlink");
            wrappers.push(Arc::new(Wrapper {
                name: element::qualified(&text, "a"),
                namespace: Some(Arc::from(namespace::TEXT)),
                attributes: vec![
                    Attribute {
                        name: element::qualified(&xlink, "type"),
                        namespace: Some(Arc::from(namespace::XLINK)),
                        value: "simple".to_owned(),
                    },
                    Attribute {
                        name: element::qualified(&xlink, "href"),
                        namespace: Some(Arc::from(namespace::XLINK)),
                        value: href.to_owned(),
                    },
                ],
            }));
        }
        if *format != TextProperties::default() {
            let style = self.text_style(format)?;
            wrappers.push(Arc::new(Wrapper {
                name: element::qualified(&text, "span"),
                namespace: Some(Arc::from(namespace::TEXT)),
                attributes: vec![Attribute {
                    name: element::qualified(&text, "style-name"),
                    namespace: Some(Arc::from(namespace::TEXT)),
                    value: style,
                }],
            }));
        }
        Ok(wrappers)
    }

    /// The frame showing `picture`, its bytes stored once; `None` if it
    /// isn't a picture Larder shows.
    fn frame(&mut self, picture: &FoundPicture) -> Result<Option<Element>, OdfError> {
        self.spend(RUN_COST)?;
        let Some(source) = self
            .word
            .relationships
            .get(&picture.id)
            .filter(|relationship| !relationship.external)
            .map(|relationship| relationship.target.clone())
        else {
            return Ok(None);
        };
        if !self.pictures.contains_key(&source) {
            let stored = self.store(&source)?;
            self.pictures.insert(source.clone(), stored);
        }
        let Some(stored) = self.pictures.get(&source).cloned().flatten() else {
            return Ok(None);
        };
        let size = picture.size.unwrap_or(stored.size);
        self.frames += 1;
        let name = format!("Image{}", self.frames);
        Ok(Some(self.editor.frame_named(
            &stored.part,
            &picture.title,
            size,
            name,
        )))
    }

    /// Stores the picture at `source` in the new document.
    fn store(&mut self, source: &str) -> Result<Option<StoredPicture>, OdfError> {
        let Some(bytes) = self.word.package.get(source) else {
            return Ok(None);
        };
        let Some(media_type) = crate::picture_type(bytes) else {
            return Ok(None);
        };
        let (Some(extension), Some(size)) = (
            crate::picture_extension(media_type),
            crate::picture_size(bytes),
        ) else {
            return Ok(None);
        };
        self.stored = self.stored.saturating_add(bytes.len());
        if self.stored > crate::MAX_DOCUMENT_BYTES {
            return Err(OdfError::TooLarge("pictures larger than Larder opens"));
        }
        // Named after its place in the Word file, so a preview reads it
        // from there (D-088); a name too long for that goes in the copy
        // only.
        let part = picture_part(source, extension)
            .unwrap_or_else(|| format!("Pictures/word-{}.{extension}", self.pictures.len() + 1));
        self.editor
            .document
            .set_part(&part, bytes.to_vec(), media_type)?;
        Ok(Some(StoredPicture { part, size }))
    }

    /// The table `w:tbl`.
    fn table(&mut self, element: &Element) -> Result<Container, OdfError> {
        let rows = table_rows(element);
        let columns = element
            .elements()
            .find(|each| is_w(each, "tblGrid"))
            .map_or(0, |grid| {
                grid.elements().filter(|each| is_w(each, "gridCol")).count()
            })
            .max(rows.iter().map(WordRow::width).max().unwrap_or(0))
            .max(1);
        if columns > MAX_WORD_COLUMNS {
            return Err(OdfError::TooLarge("a table wider than Larder reads"));
        }
        let header_rows = rows.iter().take_while(|row| row.header).count();
        let starts = cell_starts(&rows, header_rows, columns);
        let prefix = self.editor.document.prefix(namespace::TABLE, "table");
        let table_style = self.editor.document.table_style();
        let cell_style = self.editor.document.table_cell_style();
        self.tables += 1;
        let attribute = |local: &str, value: String| Attribute {
            name: format!("{prefix}:{local}"),
            namespace: Some(Arc::from(namespace::TABLE)),
            value,
        };
        let mut table = Container::new(ContainerKind::Table, &prefix);
        table.wrapper.attributes = vec![
            attribute("name", format!("Table{}", self.tables)),
            attribute("style-name", table_style),
        ];
        table.children.push(Block::Other(Node::Element(Element {
            name: format!("{prefix}:table-column"),
            namespace: Some(Arc::from(namespace::TABLE)),
            attributes: vec![attribute("number-columns-repeated", columns.to_string())],
            children: Vec::new(),
        })));
        let mut header = Container::new(ContainerKind::TableHeaderRows, &prefix);
        for (index, row) in rows.iter().enumerate() {
            let mut out = Container::new(ContainerKind::TableRow, &prefix);
            let mut column = 0;
            for cell in &row.cells {
                // Every cell written costs, covered and padding ones too.
                self.spend(RUN_COST.saturating_mul(cell.span))?;
                let merge = starts[index]
                    .get(column)
                    .copied()
                    .flatten()
                    .map_or(Merge::None, |start| start.merge);
                if merge == Merge::Continue {
                    for _ in 0..cell.span {
                        out.children.push(Block::Container(Container::new(
                            ContainerKind::CoveredTableCell,
                            &prefix,
                        )));
                    }
                } else {
                    let mut made = Container::new(ContainerKind::TableCell, &prefix);
                    made.wrapper.attributes = vec![attribute("style-name", cell_style.clone())];
                    if cell.span > 1 {
                        made.wrapper
                            .attributes
                            .push(attribute("number-columns-spanned", cell.span.to_string()));
                    }
                    let down = if merge == Merge::Restart {
                        rows_merged(&starts, index, column)
                    } else {
                        1
                    };
                    if down > 1 {
                        made.wrapper
                            .attributes
                            .push(attribute("number-rows-spanned", down.to_string()));
                    }
                    made.children = match cell.element {
                        Some(content) => self.blocks(content, true)?,
                        None => Vec::new(),
                    };
                    if made.children.is_empty() {
                        let text = self.editor.text_prefix.clone();
                        made.children.push(Block::Paragraph(Paragraph::new(
                            &text,
                            Some("Table_20_Contents"),
                        )));
                    }
                    out.children.push(Block::Container(made));
                    for _ in 1..cell.span {
                        out.children.push(Block::Container(Container::new(
                            ContainerKind::CoveredTableCell,
                            &prefix,
                        )));
                    }
                }
                column += cell.span;
            }
            for _ in column..columns {
                self.spend(RUN_COST)?;
                let mut empty = Container::new(ContainerKind::TableCell, &prefix);
                empty.wrapper.attributes = vec![attribute("style-name", cell_style.clone())];
                let text = self.editor.text_prefix.clone();
                empty.children.push(Block::Paragraph(Paragraph::new(
                    &text,
                    Some("Table_20_Contents"),
                )));
                out.children.push(Block::Container(empty));
            }
            if index < header_rows {
                header.children.push(Block::Container(out));
            } else {
                table.children.push(Block::Container(out));
            }
        }
        if !header.children.is_empty() {
            table.children.insert(1, Block::Container(header));
        }
        Ok(table)
    }

    /// The list style of each level of the Word list `id`.
    fn list_styles(&mut self, id: &str) -> [String; LIST_LEVELS] {
        let kinds = self
            .word
            .lists
            .get(id)
            .copied()
            .unwrap_or([ListKind::Bulleted; LIST_LEVELS]);
        kinds.map(|kind| {
            if let Some(name) = self.list_style_names.get(&kind) {
                return name.clone();
            }
            let name = self.editor.document.list_style(kind);
            self.list_style_names.insert(kind, name.clone());
            name
        })
    }

    /// Paragraphs and tables, with the paragraphs of each Word list put
    /// into lists.
    fn with_lists(&mut self, items: Vec<Item>) -> Vec<Block> {
        let text = self.editor.text_prefix.clone();
        let mut blocks = Vec::new();
        // The list being made: its `w:numId`, the list, and the style of
        // each level.
        let mut open: Option<OpenList> = None;
        for item in items {
            match item {
                Item::Paragraph(ReadParagraph {
                    paragraph,
                    list: Some(place),
                }) => {
                    // Another list at the top ends this one; deeper, it is
                    // a list inside this one's last item, as Word (and
                    // Larder's own Word files) write nested lists.
                    if place.level == 0
                        && open.as_ref().is_some_and(|list| list.id != place.list)
                        && let Some(done) = open.take()
                    {
                        blocks.push(Block::Container(done.list));
                    }
                    // Lists made inside for another Word list take its
                    // styles.
                    let other_styles = open
                        .as_ref()
                        .is_some_and(|list| list.id != place.list)
                        .then(|| self.list_styles(&place.list));
                    let list = match &mut open {
                        Some(list) => list,
                        None => {
                            let styles = self.list_styles(&place.list);
                            let mut list = Container::new(ContainerKind::List, &text);
                            crate::block::set_text_attribute(
                                &mut list.wrapper.attributes,
                                "style-name",
                                Some(styles[0].clone()),
                                &text,
                            );
                            // The same Word list again, after a paragraph
                            // or table, goes on counting, as in Word.
                            if self.last_list.as_ref() == Some(&place.list) {
                                crate::block::set_text_attribute(
                                    &mut list.wrapper.attributes,
                                    "continue-numbering",
                                    Some("true".to_owned()),
                                    &text,
                                );
                            }
                            self.last_list = Some(place.list.clone());
                            open.insert(OpenList {
                                id: place.list.clone(),
                                list,
                                styles,
                            })
                        }
                    };
                    let styles = other_styles.as_ref().unwrap_or(&list.styles);
                    put_in_list(
                        &mut list.list,
                        place.level,
                        Block::Paragraph(paragraph),
                        &styles[1..],
                        &text,
                    );
                }
                Item::Paragraph(ReadParagraph {
                    paragraph,
                    list: None,
                }) => {
                    if let Some(done) = open.take() {
                        blocks.push(Block::Container(done.list));
                    }
                    blocks.push(Block::Paragraph(paragraph));
                }
                Item::Table(table) => {
                    if let Some(done) = open.take() {
                        blocks.push(Block::Container(done.list));
                    }
                    blocks.push(Block::Container(table));
                }
            }
        }
        if let Some(done) = open {
            blocks.push(Block::Container(done.list));
        }
        blocks
    }
}

/// A list being put together.
struct OpenList {
    /// Its `w:numId`.
    id: String,
    list: Container,
    /// The list style of each level.
    styles: [String; LIST_LEVELS],
}

/// Puts `block` in `list` at `level` (0 for the list itself), in a new
/// item; deeper levels go in a list inside the last item, made with
/// `styles` (from the next level down) if there is none.
fn put_in_list(list: &mut Container, level: usize, block: Block, styles: &[String], text: &str) {
    if level == 0 {
        let mut item = Container::new(ContainerKind::ListItem, text);
        item.children.push(block);
        list.children.push(Block::Container(item));
        return;
    }
    let needs_item = !matches!(
        list.children.last(),
        Some(Block::Container(item)) if item.kind == ContainerKind::ListItem
    );
    if needs_item {
        list.children.push(Block::Container(Container::new(
            ContainerKind::ListItem,
            text,
        )));
    }
    let Some(Block::Container(item)) = list.children.last_mut() else {
        return;
    };
    let needs_list = !matches!(
        item.children.last(),
        Some(Block::Container(inner)) if inner.kind == ContainerKind::List
    );
    if needs_list {
        let mut inner = Container::new(ContainerKind::List, text);
        crate::block::set_text_attribute(
            &mut inner.wrapper.attributes,
            "style-name",
            styles.first().cloned(),
            text,
        );
        item.children.push(Block::Container(inner));
    }
    if let Some(Block::Container(inner)) = item.children.last_mut() {
        put_in_list(
            inner,
            level - 1,
            block,
            styles.get(1..).unwrap_or_default(),
            text,
        );
    }
}

/// Whether the child `element` of a run shows anything: text, a break,
/// a picture.
fn shows_something(element: &Element) -> bool {
    if is_in(element, &[MC], "AlternateContent") {
        return true;
    }
    W.contains(&element.namespace.as_deref().unwrap_or_default())
        && matches!(
            element.local_name(),
            "t" | "tab"
                | "ptab"
                | "br"
                | "cr"
                | "noBreakHyphen"
                | "softHyphen"
                | "drawing"
                | "pict"
                | "object"
        )
}

/// The text of `w:t`.
fn element_text(element: &Element) -> String {
    element
        .children
        .iter()
        .filter_map(|child| match child {
            Node::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// The content of `mc:AlternateContent` to read: its first choice, else
/// its fallback.
fn alternative(content: &Element) -> Option<&Element> {
    content
        .elements()
        .find(|each| is_in(each, &[MC], "Choice"))
        .or_else(|| {
            content
                .elements()
                .find(|each| is_in(each, &[MC], "Fallback"))
        })
}

/// A picture found in a drawing.
#[derive(Debug, Clone)]
struct FoundPicture {
    /// The relationship id of its bytes.
    id: String,
    /// Its size as shown, if the drawing says.
    size: Option<PictureSize>,
    title: String,
}

/// The pictures inside `element` (a `w:drawing`, `w:pict`).
fn pictures_in(element: &Element, found: &mut Vec<FoundPicture>, depth: usize) {
    if depth > 64 {
        return;
    }
    if is_in(element, &WP, "inline") || is_in(element, &WP, "anchor") {
        let size = element
            .elements()
            .find(|each| is_in(each, &WP, "extent"))
            .and_then(|extent| {
                let side = |name: &str| {
                    plain(extent, name)?
                        .parse::<u64>()
                        .ok()
                        .map(|emu| emu / EMU_PER_PIXEL)
                        .and_then(|pixels| u32::try_from(pixels).ok())
                        .filter(|pixels| *pixels > 0)
                };
                Some(PictureSize {
                    width: side("cx")?,
                    height: side("cy")?,
                })
            });
        let title = element
            .elements()
            .find(|each| is_in(each, &WP, "docPr"))
            .and_then(|properties| {
                plain(properties, "descr")
                    .filter(|text| !text.is_empty())
                    .or_else(|| plain(properties, "title"))
            })
            .unwrap_or_default()
            .to_owned();
        let mut blips = Vec::new();
        blips_in(element, &mut blips, depth);
        if let Some(id) = blips.into_iter().next() {
            found.push(FoundPicture { id, size, title });
        }
        return;
    }
    if element.is(VML, "imagedata")
        && let Some(id) = attribute_in(element, &R, "id")
    {
        found.push(FoundPicture {
            id: id.to_owned(),
            size: None,
            title: plain(element, "title").unwrap_or_default().to_owned(),
        });
        return;
    }
    for child in element.elements() {
        pictures_in(child, found, depth + 1);
    }
}

/// The relationship ids of the pictures (`a:blip`) inside `element`.
fn blips_in(element: &Element, found: &mut Vec<String>, depth: usize) {
    if depth > 64 {
        return;
    }
    if is_in(element, &A, "blip")
        && let Some(id) = attribute_in(element, &R, "embed")
    {
        found.push(id.to_owned());
        return;
    }
    for child in element.elements() {
        blips_in(child, found, depth + 1);
    }
}

/// How a cell joins the cells above and below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Merge {
    None,
    /// The first of cells joined downwards.
    Restart,
    /// Joined to the cell above.
    Continue,
}

/// A cell of a Word table.
struct WordCell<'a> {
    /// `w:tc`, or `None` for a gap (`w:gridBefore`, `w:gridAfter`).
    element: Option<&'a Element>,
    /// The grid columns it spans.
    span: usize,
    merge: Merge,
}

/// A row of a Word table.
struct WordRow<'a> {
    cells: Vec<WordCell<'a>>,
    /// Repeated at the top of each page.
    header: bool,
}

impl WordRow<'_> {
    /// The grid columns it covers.
    fn width(&self) -> usize {
        self.cells.iter().map(|cell| cell.span).sum()
    }
}

/// The rows of the table `w:tbl`, through content controls.
fn table_rows(table: &Element) -> Vec<WordRow<'_>> {
    let mut rows = Vec::new();
    collect_rows(table, &mut rows, 0);
    rows
}

/// The rows inside `parent` (a table, a content control), added to
/// `rows`.
fn collect_rows<'a>(parent: &'a Element, rows: &mut Vec<WordRow<'a>>, depth: usize) {
    if depth > 8 {
        return;
    }
    for child in parent.elements() {
        if is_w(child, "tr") {
            rows.push(word_row(child));
        } else if ["sdt", "sdtContent", "customXml", "ins"]
            .iter()
            .any(|local| is_w(child, local))
        {
            collect_rows(child, rows, depth + 1);
        }
    }
}

/// The cells of the row `w:tr`.
fn word_row(row: &Element) -> WordRow<'_> {
    let properties = w_child(row, "trPr");
    let gap = |local: &str| {
        properties
            .and_then(|properties| w_child_value(properties, local))
            .and_then(|count| count.parse::<usize>().ok())
            .unwrap_or(0)
            .min(MAX_WORD_COLUMNS + 1)
    };
    let mut cells = Vec::new();
    if gap("gridBefore") > 0 {
        cells.push(WordCell {
            element: None,
            span: gap("gridBefore"),
            merge: Merge::None,
        });
    }
    let mut found = Vec::new();
    cells_in(row, &mut found, 0);
    for cell in found {
        let properties = w_child(cell, "tcPr");
        let span = properties
            .and_then(|properties| w_child_value(properties, "gridSpan"))
            .and_then(|span| span.parse::<usize>().ok())
            .unwrap_or(1)
            .clamp(1, MAX_WORD_COLUMNS + 1);
        let merge = match properties.and_then(|properties| w_child(properties, "vMerge")) {
            Some(merge) if w_value(merge, "val") == Some("restart") => Merge::Restart,
            Some(_) => Merge::Continue,
            None => Merge::None,
        };
        cells.push(WordCell {
            element: Some(cell),
            span,
            merge,
        });
    }
    if gap("gridAfter") > 0 {
        cells.push(WordCell {
            element: None,
            span: gap("gridAfter"),
            merge: Merge::None,
        });
    }
    WordRow {
        cells,
        header: properties
            .and_then(|properties| w_child(properties, "tblHeader"))
            .is_some_and(is_on),
    }
}

/// The cells `w:tc` of a row, through content controls.
fn cells_in<'a>(parent: &'a Element, found: &mut Vec<&'a Element>, depth: usize) {
    if depth > 8 {
        return;
    }
    for child in parent.elements() {
        if is_w(child, "tc") {
            found.push(child);
        } else if ["sdt", "sdtContent", "customXml"]
            .iter()
            .any(|local| is_w(child, local))
        {
            cells_in(child, found, depth + 1);
        }
    }
}

/// A cell starting at a grid column.
#[derive(Debug, Clone, Copy)]
struct CellStart {
    /// How it joins the cells above and below it, as written.
    merge: Merge,
    span: usize,
}

/// For each row, the cell starting at each grid column. A cell joined to
/// the one above (`Continue`) is only that if a cell as wide starts at the
/// same column above, in the same part of the table (header rows or the
/// rest); else it is a cell of its own, its content kept.
fn cell_starts(
    rows: &[WordRow<'_>],
    header_rows: usize,
    columns: usize,
) -> Vec<Vec<Option<CellStart>>> {
    let mut starts: Vec<Vec<Option<CellStart>>> = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        let mut line = vec![None; columns];
        let mut column = 0;
        for cell in &row.cells {
            let joins = index > 0
                && (index < header_rows) == (index - 1 < header_rows)
                && starts
                    .last()
                    .and_then(|above| above.get(column).copied().flatten())
                    .is_some_and(|above| above.merge != Merge::None && above.span == cell.span);
            let merge = match cell.merge {
                Merge::Continue if !joins => Merge::None,
                merge => merge,
            };
            if let Some(slot) = line.get_mut(column) {
                *slot = Some(CellStart {
                    merge,
                    span: cell.span,
                });
            }
            column += cell.span;
        }
        starts.push(line);
    }
    starts
}

/// How many rows the cell starting at `column` of row `row` spans
/// downwards: itself and the cells joined to it below.
fn rows_merged(starts: &[Vec<Option<CellStart>>], row: usize, column: usize) -> usize {
    1 + starts
        .get(row + 1..)
        .unwrap_or_default()
        .iter()
        .take_while(|below| {
            below
                .get(column)
                .copied()
                .flatten()
                .is_some_and(|start| start.merge == Merge::Continue)
        })
        .count()
}
