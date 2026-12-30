//! Documents saved as Word files, `.docx` (D-085): WordprocessingML with
//! the model's paragraphs, their kinds, alignment and spacing, lists,
//! tables, links, pictures and character formatting.

use std::collections::HashMap;
use std::fmt::Write;
use std::sync::Arc;

use super::Editor;
use super::Position;
use super::Selection;
use super::export::link_of;
use super::export::link_target;
use crate::Align;
use crate::Block;
use crate::Container;
use crate::ContainerKind;
use crate::Element;
use crate::ListKind;
use crate::Node;
use crate::Paragraph;
use crate::ParagraphKind;
use crate::Run;
use crate::TextPosition;
use crate::TextProperties;
use crate::Wrapper;
use crate::html;
use crate::namespace;
use crate::package::ZipPart;
use crate::style_sheet::points;
use crate::style_sheet::signed_points;

/// The most a Word file's XML parts hold together.
pub const MAX_DOCX_XML: usize = 64 << 20;

/// Word's list levels.
const LIST_LEVELS: usize = 9;

/// A twentieth of a point, Word's unit for lengths on the page.
const TWIPS_PER_POINT: f64 = 20.0;

/// The longest length Word takes on the page (22 inches), in twips.
const MAX_TWIPS: f64 = 31_680.0;

/// Word's unit for drawings: 12,700 to the point.
const EMU_PER_POINT: f64 = 12_700.0;

/// The largest drawing Word takes, in EMU.
const MAX_EMU: f64 = 27_273_042_316_900.0;

/// What a numbering's XML takes, about: each list's `w:num`, and each
/// list style's nine levels.
const NUM_BYTES: usize = 900;
const ABSTRACT_NUM_BYTES: usize = 2_000;

/// What a relationship's XML takes, about.
const RELATIONSHIP_BYTES: usize = 300;

const MAIN: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

impl Editor {
    /// The document as a Word file. `None` if its XML would pass
    /// [`MAX_DOCX_XML`].
    #[must_use]
    pub fn to_docx(&self) -> Option<Vec<u8>> {
        word_file(self, MAX_DOCX_XML)
    }
}

/// The Word file of `editor`'s document, its XML within `limit`.
fn word_file(editor: &Editor, limit: usize) -> Option<Vec<u8>> {
    let mut word = Word::new(editor, limit);
    word.blocks(&editor.blocks, None);
    if word.full() {
        return None;
    }
    let numbering = word.numbering_xml();
    let styles = word.styles_xml();
    let relationships = word.relationships_xml();
    let content_types = word.content_types_xml();
    let media = std::mem::take(&mut word.media);
    let document = word.into_document_xml();
    let mut parts = vec![
        ZipPart {
            path: "[Content_Types].xml",
            data: content_types.as_bytes(),
        },
        ZipPart {
            path: "_rels/.rels",
            data: PACKAGE_RELATIONSHIPS.as_bytes(),
        },
        ZipPart {
            path: "word/document.xml",
            data: document.as_bytes(),
        },
        ZipPart {
            path: "word/styles.xml",
            data: styles.as_bytes(),
        },
        ZipPart {
            path: "word/numbering.xml",
            data: numbering.as_bytes(),
        },
        ZipPart {
            path: "word/_rels/document.xml.rels",
            data: relationships.as_bytes(),
        },
    ];
    for picture in &media {
        parts.push(ZipPart {
            path: &picture.path,
            data: picture.data,
        });
    }
    // Writing a zip in memory fails only on what can't happen here (a
    // part named twice); the page offers the other downloads then.
    crate::package::zip_parts(&parts).ok()
}

const PACKAGE_RELATIONSHIPS: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
    "\n",
    r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    r#"<Relationship Id="rId1" "#,
    r#"Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" "#,
    r#"Target="word/document.xml"/></Relationships>"#,
);

/// Where a paragraph sits in a list.
#[derive(Debug, Clone)]
struct ListPlace {
    /// Word's numbering for this list: each list counts from 1.
    number_id: usize,
    /// The list style that names its markers.
    style: Option<String>,
    /// 1 for the outermost list.
    level: usize,
}

/// A picture written into the package.
#[derive(Debug)]
struct Media<'d> {
    path: String,
    data: &'d [u8],
}

/// A link or picture `document.xml` refers to.
#[derive(Debug)]
struct Relationship {
    id: String,
    kind: &'static str,
    target: String,
    external: bool,
}

/// The format of a run, as Word writes it.
#[derive(Debug, Default)]
struct RunFormat {
    properties: TextProperties,
    link: bool,
}

/// Rows a cell above still covers in a column, and how many columns.
#[derive(Debug, Clone, Copy)]
struct Merge {
    rows: u64,
    span: usize,
}

/// A Word file being written.
struct Word<'e> {
    editor: &'e Editor,
    /// `document.xml` so far.
    body: String,
    /// The most the XML parts may hold together.
    limit: usize,
    /// Paragraphs met so far, in reading order.
    paragraphs: usize,
    /// Whether a list item's marker waits for its first paragraph.
    marker: bool,
    /// Each list's `abstractNum`: its `w:num` is its place here, from 1.
    numberings: Vec<usize>,
    /// Each list style's markers, by `abstractNum`.
    list_kinds: Vec<[ListKind; LIST_LEVELS]>,
    abstract_ids: HashMap<Option<String>, usize>,
    styles: HashMap<&'e str, &'e Element>,
    media: Vec<Media<'e>>,
    relationships: Vec<Relationship>,
    /// Relationship ids by link target and by picture part.
    links: HashMap<String, String>,
    pictures: HashMap<String, String>,
    drawings: usize,
    /// The width text takes on the page, in twips.
    text_width: f64,
}

impl<'e> Word<'e> {
    fn new(editor: &'e Editor, limit: usize) -> Self {
        let page = editor.document.page_layout();
        let length = |value: &str| signed_points(value).unwrap_or(0.0);
        let text_width =
            length(&page.width) - length(&page.margin_left) - length(&page.margin_right);
        let mut body = String::new();
        write!(
            body,
            concat!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
                "<w:document xmlns:w=\"{}\" ",
                "xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" ",
                "xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\" ",
                "xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" ",
                "xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"><w:body>"
            ),
            MAIN,
        )
        .expect("writing to a String cannot fail");
        Self {
            editor,
            body,
            limit,
            paragraphs: 0,
            marker: false,
            numberings: Vec::new(),
            list_kinds: Vec::new(),
            abstract_ids: HashMap::new(),
            styles: editor.document.list_styles(),
            media: Vec::new(),
            relationships: Vec::new(),
            links: HashMap::new(),
            pictures: HashMap::new(),
            drawings: 0,
            text_width: if text_width > 0.0 {
                (text_width * TWIPS_PER_POINT).min(MAX_TWIPS)
            } else {
                // A4's text width with 2 cm margins.
                9_638.0
            },
        }
    }

    /// Whether the XML parts have passed the limit.
    fn full(&self) -> bool {
        let numbering = self
            .numberings
            .len()
            .saturating_mul(NUM_BYTES)
            .saturating_add(self.list_kinds.len().saturating_mul(ABSTRACT_NUM_BYTES));
        let relationships = self.relationships.len().saturating_mul(RELATIONSHIP_BYTES);
        self.body
            .len()
            .saturating_add(numbering)
            .saturating_add(relationships)
            > self.limit
    }

    fn blocks(&mut self, blocks: &[Block], list: Option<&ListPlace>) {
        for block in blocks {
            if self.full() {
                return;
            }
            match block {
                Block::Paragraph(paragraph) => {
                    let index = self.paragraphs;
                    self.paragraphs += 1;
                    self.paragraph(paragraph, index, list);
                }
                Block::Container(container) => self.container(container, list),
                Block::Other(node) => {
                    if let Some(text) = html::other_text(node) {
                        self.body.push_str("<w:p><w:r>");
                        write_text(&mut self.body, &text);
                        self.body.push_str("</w:r></w:p>");
                    }
                }
            }
        }
    }

    fn container(&mut self, container: &Container, list: Option<&ListPlace>) {
        match container.kind {
            ContainerKind::List => {
                // Every list has its own numbering, so each counts from
                // 1; its markers come from the list style that applies.
                let style = container
                    .wrapper
                    .attribute(namespace::TEXT, "style-name")
                    .map(str::to_owned)
                    .or_else(|| list.and_then(|outer| outer.style.clone()));
                let abstract_id = self.abstract_id(style.clone());
                self.numberings.push(abstract_id);
                let place = ListPlace {
                    number_id: self.numberings.len(),
                    style,
                    level: list.map_or(1, |outer| outer.level.saturating_add(1)),
                };
                self.blocks(&container.children, Some(&place));
            }
            ContainerKind::ListItem => {
                // Its first paragraph, wherever it is, gets the marker.
                self.marker = true;
                self.blocks(&container.children, list);
                self.marker = false;
            }
            ContainerKind::Table => self.table(container),
            _ => self.blocks(&container.children, list),
        }
    }

    /// The `abstractNum` of list style `style`, made the first time.
    fn abstract_id(&mut self, style: Option<String>) -> usize {
        if let Some(id) = self.abstract_ids.get(&style) {
            return *id;
        }
        let mut kinds = [ListKind::Bulleted; LIST_LEVELS];
        if let Some(element) = style.as_deref().and_then(|name| self.styles.get(name)) {
            let markers = crate::list_markers(element);
            for (kind, marker) in kinds.iter_mut().zip(markers) {
                if let Some(marker) = marker {
                    *kind = marker;
                }
            }
        }
        self.list_kinds.push(kinds);
        let id = self.list_kinds.len() - 1;
        self.abstract_ids.insert(style, id);
        id
    }

    fn paragraph(&mut self, paragraph: &Paragraph, index: usize, list: Option<&ListPlace>) {
        let editor = self.editor;
        let sheet = editor.document.style_sheet();
        let style = paragraph.style();
        let kind = editor
            .paragraph_kind(Selection::caret(Position::new(index, 0)))
            .unwrap_or(ParagraphKind::Normal);
        let properties = sheet.paragraph(style);
        let marked = list.is_some() && std::mem::take(&mut self.marker);
        let mut out = String::from("<w:p><w:pPr>");
        let style_id = match kind {
            ParagraphKind::Heading(level) => Some(format!("Heading{}", level.clamp(1, 6))),
            ParagraphKind::Title => Some("Title".to_owned()),
            ParagraphKind::Subtitle => Some("Subtitle".to_owned()),
            ParagraphKind::Quote => Some("Quote".to_owned()),
            ParagraphKind::Code => Some("SourceCode".to_owned()),
            ParagraphKind::Normal => None,
        };
        // Word reads these in the schema's order.
        if let Some(id) = style_id {
            write!(out, "<w:pStyle w:val=\"{id}\"/>").expect("writing to a String cannot fail");
        }
        if properties.page_break_before == Some(true) {
            out.push_str("<w:pageBreakBefore/>");
        }
        if let Some(place) = list
            && marked
        {
            write!(
                out,
                "<w:numPr><w:ilvl w:val=\"{}\"/><w:numId w:val=\"{}\"/></w:numPr>",
                place.level.clamp(1, LIST_LEVELS) - 1,
                place.number_id
            )
            .expect("writing to a String cannot fail");
        }
        write!(
            out,
            "<w:spacing w:before=\"{}\" w:after=\"{}\"/>",
            twips(properties.margin_top.as_deref()),
            twips(properties.margin_bottom.as_deref())
        )
        .expect("writing to a String cannot fail");
        match list {
            Some(place) => {
                // The list's own indent, for an item's later paragraphs
                // too; Word's numbering gives the marker's.
                let left = list_indent(place.level);
                if marked {
                    write!(out, "<w:ind w:left=\"{left}\" w:hanging=\"360\"/>")
                } else {
                    write!(out, "<w:ind w:left=\"{left}\"/>")
                }
                .expect("writing to a String cannot fail");
            }
            None => {
                let given = [
                    &properties.margin_left,
                    &properties.margin_right,
                    &properties.text_indent,
                ];
                if given.iter().any(|value| value.is_some()) {
                    let first = properties
                        .text_indent
                        .as_deref()
                        .and_then(signed_points)
                        .unwrap_or(0.0);
                    // A negative first line hangs.
                    let (name, first) = if first < 0.0 {
                        ("hanging", -first)
                    } else {
                        ("firstLine", first)
                    };
                    write!(
                        out,
                        "<w:ind w:left=\"{}\" w:right=\"{}\" w:{name}=\"{}\"/>",
                        twips(properties.margin_left.as_deref()),
                        twips(properties.margin_right.as_deref()),
                        whole(first * TWIPS_PER_POINT, 0.0, MAX_TWIPS)
                    )
                    .expect("writing to a String cannot fail");
                }
            }
        }
        if let Some(align) = properties.align {
            let value = match align {
                Align::Start | Align::Left => "left",
                Align::End | Align::Right => "right",
                Align::Center => "center",
                Align::Justify => "both",
            };
            write!(out, "<w:jc w:val=\"{value}\"/>").expect("writing to a String cannot fail");
        }
        out.push_str("</w:pPr>");
        self.body.push_str(&out);
        let base = sheet.paragraph_text(style);
        for run in paragraph.runs() {
            if self.full() {
                return;
            }
            self.run(run, &base);
        }
        self.body.push_str("</w:p>");
    }

    fn run(&mut self, run: &Run, base: &TextProperties) {
        let (wrappers, text, frame) = match run {
            Run::Text { text, wrappers } => (wrappers, Some(text.clone()), None),
            Run::Object { node, wrappers } => match node {
                Node::Element(element) if element.is(namespace::DRAW, "frame") => {
                    (wrappers, None, Some(element))
                }
                Node::Element(element) if element.is(namespace::TEXT, "note") => {
                    // A note's citation, raised; its body isn't carried.
                    let mut format = self.format(wrappers, base);
                    format.properties.position = Some(TextPosition::Super);
                    let citation = html::object_text(node).unwrap_or_default();
                    self.text_run(&citation, &format, link_of(wrappers));
                    return;
                }
                _ => (wrappers, html::object_text(node), None),
            },
        };
        let format = self.format(wrappers, base);
        let link = link_of(wrappers);
        if let Some(frame) = frame {
            if !self.picture(frame, link.as_deref()) {
                self.text_run("[Picture]", &format, link);
            }
            return;
        }
        if let Some(text) = text {
            self.text_run(&text, &format, link);
        }
    }

    fn format(&self, wrappers: &[Arc<Wrapper>], base: &TextProperties) -> RunFormat {
        let sheet = self.editor.document.style_sheet();
        let mut properties = base.clone();
        for wrapper in wrappers {
            if wrapper.is(namespace::TEXT, "span")
                && let Some(style) = wrapper.attribute(namespace::TEXT, "style-name")
            {
                properties = sheet.text(&properties, style);
            }
        }
        RunFormat {
            properties,
            link: link_of(wrappers).is_some(),
        }
    }

    /// The relationship id of the link to `target`.
    fn link_id(&mut self, target: &str) -> String {
        if let Some(id) = self.links.get(target) {
            return id.clone();
        }
        let id = self.relationship(
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink",
            link_target(target),
            true,
        );
        self.links.insert(target.to_owned(), id.clone());
        id
    }

    fn relationship(&mut self, kind: &'static str, target: String, external: bool) -> String {
        // rId1 and rId2 are the styles and the numbering.
        let id = format!("rId{}", self.relationships.len() + 3);
        self.relationships.push(Relationship {
            id: id.clone(),
            kind,
            target,
            external,
        });
        id
    }

    fn text_run(&mut self, text: &str, format: &RunFormat, link: Option<String>) {
        if text.is_empty() {
            return;
        }
        let link_id = link.map(|target| self.link_id(&target));
        if let Some(id) = &link_id {
            write!(self.body, "<w:hyperlink r:id=\"{id}\">")
                .expect("writing to a String cannot fail");
        }
        self.body.push_str("<w:r>");
        run_properties(&mut self.body, format);
        write_text(&mut self.body, text);
        self.body.push_str("</w:r>");
        if link_id.is_some() {
            self.body.push_str("</w:hyperlink>");
        }
    }

    /// The picture a frame shows, in its line. `false` if it has none
    /// Larder can carry.
    fn picture(&mut self, frame: &Element, link: Option<&str>) -> bool {
        let package = self.editor.document.package();
        let Some((part, data)) = frame
            .elements()
            .filter(|child| child.is(namespace::DRAW, "image"))
            .filter_map(|image| image.attribute(namespace::XLINK, "href"))
            .filter(|part| crate::is_picture_part(part))
            .find_map(|part| Some((part.to_owned(), package.get(part)?)))
        else {
            return false;
        };
        let Some(extension) = crate::picture_type(data).and_then(crate::picture_extension) else {
            return false;
        };
        let size = |name| frame.attribute(namespace::SVG, name).and_then(points);
        let (width, height) = match (size("width"), size("height")) {
            (Some(width), Some(height)) => (width, height),
            _ => match crate::picture_size(data) {
                // Pixels at 96 to the inch.
                Some(pixels) => (
                    f64::from(pixels.width) * 0.75,
                    f64::from(pixels.height) * 0.75,
                ),
                None => return false,
            },
        };
        let id = match self.pictures.get(&part) {
            Some(id) => id.clone(),
            None => {
                let path = format!("media/image{}.{extension}", self.media.len() + 1);
                self.media.push(Media {
                    path: format!("word/{path}"),
                    data,
                });
                let id = self.relationship(
                    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image",
                    path,
                    false,
                );
                self.pictures.insert(part, id.clone());
                id
            }
        };
        self.drawings += 1;
        let number = self.drawings;
        let mut description = String::new();
        if let Some(title) = frame
            .child(namespace::SVG, "title")
            .or_else(|| frame.child(namespace::SVG, "desc"))
        {
            let mut text = String::new();
            text_of(title, &mut text);
            attribute(&mut description, text.trim());
        }
        let link_id = link.map(|target| self.link_id(target));
        if let Some(link) = &link_id {
            write!(self.body, "<w:hyperlink r:id=\"{link}\">")
                .expect("writing to a String cannot fail");
        }
        let cx = whole(width * EMU_PER_POINT, 1.0, MAX_EMU);
        let cy = whole(height * EMU_PER_POINT, 1.0, MAX_EMU);
        write!(
            self.body,
            concat!(
                "<w:r><w:drawing><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\">",
                "<wp:extent cx=\"{cx}\" cy=\"{cy}\"/>",
                "<wp:docPr id=\"{n}\" name=\"Picture {n}\" descr=\"{descr}\"/>",
                "<wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect=\"1\"/></wp:cNvGraphicFramePr>",
                "<a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">",
                "<pic:pic><pic:nvPicPr><pic:cNvPr id=\"{n}\" name=\"Picture {n}\"/><pic:cNvPicPr/></pic:nvPicPr>",
                "<pic:blipFill><a:blip r:embed=\"{id}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>",
                "<pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>",
                "<a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic>",
                "</a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"
            ),
            cx = cx,
            cy = cy,
            n = number,
            descr = description,
            id = id,
        )
        .expect("writing to a String cannot fail");
        if link_id.is_some() {
            self.body.push_str("</w:hyperlink>");
        }
        true
    }

    /// A table: as wide as the text, columns equal, a thin grid, spans as
    /// Word's grid spans and vertical merges. One without rows is left
    /// out.
    fn table(&mut self, table: &Container) {
        let mut rows = Vec::new();
        collect_rows(&table.children, false, &mut rows);
        if rows.is_empty() {
            // Its paragraphs, if any, still count.
            self.paragraphs += html::count_paragraphs(&table.children);
            return;
        }
        let columns = rows
            .iter()
            .map(|row| {
                row.cells
                    .children
                    .iter()
                    .filter(|block| matches!(block, Block::Container(_)))
                    .count()
            })
            .max()
            .unwrap_or(0)
            .max(1);
        let column_width = self.text_width / f64::from(u32::try_from(columns).unwrap_or(u32::MAX));
        self.body.push_str(concat!(
            "<w:tbl><w:tblPr><w:tblW w:w=\"5000\" w:type=\"pct\"/><w:tblBorders>",
            "<w:top w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"C0C0C0\"/>",
            "<w:left w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"C0C0C0\"/>",
            "<w:bottom w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"C0C0C0\"/>",
            "<w:right w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"C0C0C0\"/>",
            "<w:insideH w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"C0C0C0\"/>",
            "<w:insideV w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"C0C0C0\"/>",
            "</w:tblBorders></w:tblPr><w:tblGrid>"
        ));
        let grid_column = whole(column_width, 1.0, MAX_TWIPS);
        for _ in 0..columns {
            write!(self.body, "<w:gridCol w:w=\"{grid_column}\"/>")
                .expect("writing to a String cannot fail");
        }
        self.body.push_str("</w:tblGrid>");
        let mut merged: Vec<Option<Merge>> = vec![None; columns];
        for row in rows {
            if self.full() {
                return;
            }
            self.body.push_str("<w:tr>");
            if row.header {
                self.body.push_str("<w:trPr><w:tblHeader/></w:trPr>");
            }
            let before_cells = self.body.len();
            let blocks = &row.cells.children;
            let mut column = 0;
            let mut skip = 0;
            for (index, block) in blocks.iter().enumerate() {
                let Block::Container(cell) = block else {
                    continue;
                };
                if cell.kind == ContainerKind::CoveredTableCell {
                    self.paragraphs += html::count_paragraphs(&cell.children);
                    if skip > 0 {
                        skip -= 1;
                        continue;
                    }
                    match merged.get_mut(column).and_then(Option::as_mut) {
                        Some(merge) if merge.rows > 0 => {
                            merge.rows -= 1;
                            let span = merge.span;
                            self.cell_start(column_width, span, Some(false));
                            self.body.push_str("<w:p/></w:tc>");
                            skip = span - 1;
                            column += span;
                        }
                        _ => {
                            self.cell_start(column_width, 1, None);
                            self.body.push_str("<w:p/></w:tc>");
                            column += 1;
                        }
                    }
                    continue;
                }
                let (spanned, rows_spanned) = html::spans(cell, &blocks[index + 1..]);
                let span = usize::try_from(spanned).unwrap_or(1).max(1);
                let restart = rows_spanned > 1;
                if let Some(slot) = merged.get_mut(column) {
                    *slot = restart.then_some(Merge {
                        rows: rows_spanned - 1,
                        span,
                    });
                }
                self.cell_start(column_width, span, restart.then_some(true));
                let before = self.body.len();
                self.blocks(&cell.children, None);
                // A cell ends with a paragraph, even after a table.
                if self.body.len() == before || self.body.ends_with("</w:tbl>") {
                    self.body.push_str("<w:p/>");
                }
                self.body.push_str("</w:tc>");
                skip = span - 1;
                column += span;
            }
            if self.body.len() == before_cells {
                // A row needs a cell.
                self.cell_start(column_width, 1, None);
                self.body.push_str("<w:p/></w:tc>");
            }
            self.body.push_str("</w:tr>");
        }
        self.body.push_str("</w:tbl>");
    }

    /// Opens a cell `span` grid columns wide; `merge` starts (`true`) or
    /// continues (`false`) a vertical merge.
    fn cell_start(&mut self, column_width: f64, span: usize, merge: Option<bool>) {
        let columns = f64::from(u32::try_from(span).unwrap_or(u32::MAX));
        write!(
            self.body,
            "<w:tc><w:tcPr><w:tcW w:w=\"{}\" w:type=\"dxa\"/>",
            whole(column_width * columns, 1.0, MAX_TWIPS)
        )
        .expect("writing to a String cannot fail");
        if span > 1 {
            write!(self.body, "<w:gridSpan w:val=\"{span}\"/>")
                .expect("writing to a String cannot fail");
        }
        match merge {
            Some(true) => self.body.push_str("<w:vMerge w:val=\"restart\"/>"),
            Some(false) => self.body.push_str("<w:vMerge/>"),
            None => {}
        }
        self.body.push_str("</w:tcPr>");
    }

    /// `document.xml`, ended with the page's size and margins.
    fn into_document_xml(self) -> String {
        let page = self.editor.document.page_layout();
        let length = |value: &str, default: f64| {
            whole(
                signed_points(value).unwrap_or(default) * TWIPS_PER_POINT,
                0.0,
                MAX_TWIPS,
            )
        };
        let width = length(&page.width, 595.3);
        let height = length(&page.height, 841.9);
        let landscape = signed_points(&page.width) > signed_points(&page.height);
        let mut out = self.body;
        write!(
            out,
            concat!(
                "<w:sectPr><w:pgSz w:w=\"{}\" w:h=\"{}\"{}/>",
                "<w:pgMar w:top=\"{}\" w:right=\"{}\" w:bottom=\"{}\" w:left=\"{}\" ",
                "w:header=\"708\" w:footer=\"708\" w:gutter=\"0\"/></w:sectPr></w:body></w:document>"
            ),
            width,
            height,
            if landscape {
                " w:orient=\"landscape\""
            } else {
                ""
            },
            length(&page.margin_top, 56.7),
            length(&page.margin_right, 56.7),
            length(&page.margin_bottom, 56.7),
            length(&page.margin_left, 56.7),
        )
        .expect("writing to a String cannot fail");
        out
    }

    /// Word's styles: the document's default font, and the kinds of
    /// paragraph Larder knows. Each run carries its own look; these give
    /// Word its outline and style names.
    fn styles_xml(&self) -> String {
        let defaults = self.editor.document.style_sheet().paragraph_text(None);
        let mut run = String::new();
        if let Some(font) = &defaults.font_family {
            fonts(&mut run, font);
        }
        let size = half_points(
            defaults
                .font_size
                .as_deref()
                .and_then(points)
                .unwrap_or(12.0),
        );
        write!(run, "<w:sz w:val=\"{size}\"/><w:szCs w:val=\"{size}\"/>")
            .expect("writing to a String cannot fail");
        let mut out = format!(
            concat!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
                "<w:styles xmlns:w=\"{}\"><w:docDefaults><w:rPrDefault><w:rPr>{}</w:rPr></w:rPrDefault>",
                "<w:pPrDefault><w:pPr><w:spacing w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/></w:pPr>",
                "</w:pPrDefault></w:docDefaults>",
                "<w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/></w:style>",
                "<w:style w:type=\"character\" w:styleId=\"Hyperlink\"><w:name w:val=\"Hyperlink\"/>",
                "<w:rPr><w:color w:val=\"000080\"/><w:u w:val=\"single\"/></w:rPr></w:style>"
            ),
            MAIN, run
        );
        for level in 1..=6 {
            write!(
                out,
                concat!(
                    "<w:style w:type=\"paragraph\" w:styleId=\"Heading{level}\"><w:name w:val=\"heading {level}\"/>",
                    "<w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/>",
                    "<w:pPr><w:keepNext/><w:outlineLvl w:val=\"{outline}\"/></w:pPr></w:style>"
                ),
                level = level,
                outline = level - 1,
            )
            .expect("writing to a String cannot fail");
        }
        for (id, name) in [
            ("Title", "Title"),
            ("Subtitle", "Subtitle"),
            ("Quote", "Quote"),
            ("SourceCode", "Source Code"),
        ] {
            write!(
                out,
                concat!(
                    "<w:style w:type=\"paragraph\" w:styleId=\"{id}\"><w:name w:val=\"{name}\"/>",
                    "<w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/></w:style>"
                ),
                id = id,
                name = name,
            )
            .expect("writing to a String cannot fail");
        }
        out.push_str("</w:styles>");
        out
    }

    /// One `abstractNum` per list style, then one `w:num` per list, each
    /// counting from 1.
    fn numbering_xml(&self) -> String {
        let mut out = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:numbering xmlns:w=\"{MAIN}\">"
        );
        for (index, kinds) in self.list_kinds.iter().enumerate() {
            write!(
                out,
                "<w:abstractNum w:abstractNumId=\"{index}\"><w:multiLevelType w:val=\"hybridMultilevel\"/>"
            )
            .expect("writing to a String cannot fail");
            for (level, kind) in kinds.iter().enumerate() {
                let (format, text) = match kind {
                    ListKind::Numbered => ("decimal", format!("%{}.", level + 1)),
                    ListKind::Bulleted => ("bullet", "•".to_owned()),
                };
                write!(
                    out,
                    concat!(
                        "<w:lvl w:ilvl=\"{level}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"{format}\"/>",
                        "<w:lvlText w:val=\"{text}\"/><w:lvlJc w:val=\"left\"/>",
                        "<w:pPr><w:ind w:left=\"{left}\" w:hanging=\"360\"/></w:pPr></w:lvl>"
                    ),
                    level = level,
                    format = format,
                    text = text,
                    left = list_indent(level + 1),
                )
                .expect("writing to a String cannot fail");
            }
            out.push_str("</w:abstractNum>");
        }
        for (index, abstract_id) in self.numberings.iter().enumerate() {
            write!(
                out,
                "<w:num w:numId=\"{}\"><w:abstractNumId w:val=\"{abstract_id}\"/>",
                index + 1
            )
            .expect("writing to a String cannot fail");
            // Lists of one style share its `abstractNum`, and Word would
            // count on through them: each starts again.
            for level in 0..LIST_LEVELS {
                write!(
                    out,
                    "<w:lvlOverride w:ilvl=\"{level}\"><w:startOverride w:val=\"1\"/></w:lvlOverride>"
                )
                .expect("writing to a String cannot fail");
            }
            out.push_str("</w:num>");
        }
        out.push_str("</w:numbering>");
        out
    }

    fn relationships_xml(&self) -> String {
        let mut out = String::from(concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
            "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
            "<Relationship Id=\"rId1\" ",
            "Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" ",
            "Target=\"styles.xml\"/>",
            "<Relationship Id=\"rId2\" ",
            "Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering\" ",
            "Target=\"numbering.xml\"/>"
        ));
        for relationship in &self.relationships {
            let mut target = String::new();
            attribute(&mut target, &relationship.target);
            write!(
                out,
                "<Relationship Id=\"{}\" Type=\"{}\" Target=\"{target}\"{}/>",
                relationship.id,
                relationship.kind,
                if relationship.external {
                    " TargetMode=\"External\""
                } else {
                    ""
                }
            )
            .expect("writing to a String cannot fail");
        }
        out.push_str("</Relationships>");
        out
    }

    fn content_types_xml(&self) -> String {
        let mut out = String::from(concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
            "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">",
            "<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>",
            "<Default Extension=\"xml\" ContentType=\"application/xml\"/>"
        ));
        let mut seen = Vec::new();
        for media in &self.media {
            let Some((_, extension)) = media.path.rsplit_once('.') else {
                continue;
            };
            if seen.contains(&extension) {
                continue;
            }
            seen.push(extension);
            let media_type = crate::picture_type(media.data).unwrap_or("application/octet-stream");
            write!(
                out,
                "<Default Extension=\"{extension}\" ContentType=\"{media_type}\"/>"
            )
            .expect("writing to a String cannot fail");
        }
        out.push_str(concat!(
            "<Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>",
            "<Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/>",
            "<Override PartName=\"/word/numbering.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml\"/>",
            "</Types>"
        ));
        out
    }
}

/// A table row and whether it repeats as a header.
struct Row<'b> {
    cells: &'b Container,
    header: bool,
}

/// The rows of a table, in order, through its row groups.
fn collect_rows<'b>(blocks: &'b [Block], header: bool, rows: &mut Vec<Row<'b>>) {
    for block in blocks {
        if let Block::Container(container) = block {
            match container.kind {
                ContainerKind::TableRow => rows.push(Row {
                    cells: container,
                    header,
                }),
                ContainerKind::TableHeaderRows => collect_rows(&container.children, true, rows),
                ContainerKind::TableRows | ContainerKind::TableRowGroup => {
                    collect_rows(&container.children, header, rows);
                }
                _ => {}
            }
        }
    }
}

/// The indent of list level `level` (1 the outermost), in twips.
fn list_indent(level: usize) -> usize {
    level.clamp(1, LIST_LEVELS) * 720
}

/// `value` rounded to a whole number within `min..=max`, as Word writes
/// numbers; `min` for what isn't a number.
fn whole(value: f64, min: f64, max: f64) -> String {
    let value = if value.is_nan() {
        min
    } else {
        value.clamp(min, max)
    };
    format!("{value:.0}")
}

/// A length (none, or not one, for zero) in whole twips within what Word
/// takes. Spacing and margins here can't be negative.
fn twips(length: Option<&str>) -> String {
    let points = length.and_then(signed_points).unwrap_or(0.0);
    whole(points * TWIPS_PER_POINT, 0.0, MAX_TWIPS)
}

/// A font size in points as Word's half points.
fn half_points(size: f64) -> String {
    whole(size * 2.0, 2.0, 3_276.0)
}

/// A font family on all of Word's scripts.
fn fonts(out: &mut String, font: &str) {
    let mut name = String::new();
    attribute(&mut name, font);
    write!(
        out,
        "<w:rFonts w:ascii=\"{name}\" w:hAnsi=\"{name}\" w:cs=\"{name}\" w:eastAsia=\"{name}\"/>"
    )
    .expect("writing to a String cannot fail");
}

/// A run's properties, in the order Word's schema gives them.
fn run_properties(out: &mut String, format: &RunFormat) {
    let properties = &format.properties;
    let mut inner = String::new();
    if format.link {
        inner.push_str("<w:rStyle w:val=\"Hyperlink\"/>");
    }
    if let Some(font) = &properties.font_family {
        fonts(&mut inner, font);
    }
    if properties.bold == Some(true) {
        inner.push_str("<w:b/><w:bCs/>");
    }
    if properties.italic == Some(true) {
        inner.push_str("<w:i/><w:iCs/>");
    }
    if properties.strikethrough == Some(true) {
        inner.push_str("<w:strike/>");
    }
    if let Some(color) = properties.color.as_deref().and_then(hex) {
        write!(inner, "<w:color w:val=\"{color}\"/>").expect("writing to a String cannot fail");
    }
    if let Some(size) = properties.font_size.as_deref().and_then(points) {
        let size = half_points(size);
        write!(inner, "<w:sz w:val=\"{size}\"/><w:szCs w:val=\"{size}\"/>")
            .expect("writing to a String cannot fail");
    }
    if properties.underline == Some(true) {
        inner.push_str("<w:u w:val=\"single\"/>");
    }
    if let Some(fill) = properties.highlight.as_deref().and_then(hex) {
        write!(
            inner,
            "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{fill}\"/>"
        )
        .expect("writing to a String cannot fail");
    }
    match properties.position {
        Some(TextPosition::Super) => inner.push_str("<w:vertAlign w:val=\"superscript\"/>"),
        Some(TextPosition::Sub) => inner.push_str("<w:vertAlign w:val=\"subscript\"/>"),
        Some(TextPosition::Normal) | None => {}
    }
    if !inner.is_empty() {
        out.push_str("<w:rPr>");
        out.push_str(&inner);
        out.push_str("</w:rPr>");
    }
}

/// `#rrggbb` as Word's `RRGGBB`; `None` for anything else.
fn hex(color: &str) -> Option<String> {
    let digits = color.strip_prefix('#')?;
    (digits.len() == 6 && digits.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| digits.to_ascii_uppercase())
}

/// Whether XML 1.0 can hold `c` (tabs and line breaks aside, which
/// callers handle).
fn is_xml_char(c: char) -> bool {
    !c.is_control() && !matches!(c, '\u{fffe}' | '\u{ffff}')
}

/// `text` escaped for a double-quoted attribute, without what XML can't
/// hold.
fn attribute(out: &mut String, text: &str) {
    let kept: String = text.chars().filter(|c| is_xml_char(*c)).collect();
    html::escape(out, &kept);
}

/// Text as runs' content: tabs and line breaks as Word's own.
fn write_text(out: &mut String, text: &str) {
    let mut piece = String::new();
    let flush = |out: &mut String, piece: &mut String| {
        if !piece.is_empty() {
            out.push_str("<w:t xml:space=\"preserve\">");
            html::escape(out, piece);
            out.push_str("</w:t>");
            piece.clear();
        }
    };
    for c in text.chars() {
        match c {
            '\t' => {
                flush(out, &mut piece);
                out.push_str("<w:tab/>");
            }
            '\n' => {
                flush(out, &mut piece);
                out.push_str("<w:br/>");
            }
            c if is_xml_char(c) => piece.push(c),
            // What XML 1.0 can't hold is left out.
            _ => {}
        }
    }
    flush(out, &mut piece);
}

/// All the text inside `element`.
fn text_of(element: &Element, out: &mut String) {
    for child in &element.children {
        match child {
            Node::Text(text) => out.push_str(text),
            Node::Element(inner) => text_of(inner, out),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::whole;
    use super::word_file;
    use crate::Editor;
    use crate::Position;
    use crate::Selection;

    #[test]
    fn numbers_stay_within_what_word_takes() {
        assert_eq!(whole(f64::INFINITY, 0.0, 31_680.0), "31680");
        assert_eq!(whole(f64::NAN, 1.0, 10.0), "1");
        assert_eq!(whole(-5.0, 0.0, 10.0), "0");
        assert_eq!(whole(1e300, 0.0, 10.0), "10");
        assert_eq!(whole(2.5, 0.0, 10.0), "2");
    }

    #[test]
    fn word_files_past_their_limit_are_refused() {
        let mut editor = Editor::blank();
        let _ = editor.insert_text(
            Selection::caret(Position::new(0, 0)),
            &"word ".repeat(2_000),
            None,
        );
        assert!(word_file(&editor, 1 << 20).is_some(), "fits in 1 MiB");
        assert_eq!(word_file(&editor, 5_000), None, "not in 5,000 bytes");
    }
}
