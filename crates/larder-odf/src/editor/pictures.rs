//! Pictures added in the editor (D-082): put in the package, and shown
//! in the text as a character, at most as wide as the text area.

use std::collections::HashSet;
use std::sync::Arc;

use super::ChangeKind;
use super::Editor;
use super::Marks;
use super::Position;
use super::Selection;
use super::inherited_wrappers;
use super::split_runs;
use crate::Attribute;
use crate::Element;
use crate::Node;
use crate::PictureSize;
use crate::Run;
use crate::namespace;
use crate::run;
use crate::style_sheet::points;

/// The largest picture added, in bytes. A document is shown only up to
/// 32 MiB as stored (D-076), and pictures hardly compress.
pub const MAX_PICTURE_BYTES: usize = 10 << 20;

/// Why a picture wasn't added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PictureRefused {
    /// Not a PNG, JPEG, GIF, WebP or BMP picture whose size can be read.
    NotAPicture,
    /// Larger than [`MAX_PICTURE_BYTES`].
    TooLarge,
    /// The document, with it, would be larger than Larder opens
    /// ([`crate::MAX_DOCUMENT_BYTES`]).
    DocumentFull,
    /// The package's manifest can't be changed, or there is no paragraph
    /// at the selection.
    Unwritable,
}

/// A picture put in the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsertedPicture {
    /// The caret after it.
    pub caret: Position,
    /// The package part holding it, such as `Pictures/larder-1.png`.
    pub part: String,
}

/// A picture's pixels are drawn at 96 to the inch, as browsers draw them.
const POINTS_PER_PIXEL: f64 = 0.75;

impl Editor {
    /// Puts the picture in `bytes` in place of `selection`, titled
    /// `title`: a new part of the package, and a frame in the text that
    /// takes one place. It is drawn at its pixel size, or smaller to fit
    /// the text area.
    pub fn insert_picture(
        &mut self,
        selection: Selection,
        bytes: Vec<u8>,
        title: &str,
    ) -> Result<InsertedPicture, PictureRefused> {
        if bytes.len() > MAX_PICTURE_BYTES {
            return Err(PictureRefused::TooLarge);
        }
        let media_type = crate::picture_type(&bytes).ok_or(PictureRefused::NotAPicture)?;
        let extension = crate::picture_extension(media_type).ok_or(PictureRefused::NotAPicture)?;
        let size = crate::picture_size(&bytes).ok_or(PictureRefused::NotAPicture)?;
        let (start, _) = selection.ordered();
        if self.paragraph(start.paragraph).is_none() {
            return Err(PictureRefused::Unwritable);
        }
        // Pictures the user can no longer reach (undone, then replaced by
        // other edits) go first: they would count against the budget.
        self.forget_unreachable_pictures();
        if self.stored_size_without_xml().saturating_add(bytes.len()) > crate::MAX_DOCUMENT_BYTES {
            return Err(PictureRefused::DocumentFull);
        }
        let part = self.free_picture_part(extension);
        self.document
            .set_part(&part, bytes, media_type)
            .map_err(|_| PictureRefused::Unwritable)?;
        let frame = self.new_frame(&part, title, size);

        self.record(ChangeKind::Other, selection);
        let at = self.delete_range(selection);
        let Some(paragraph) = self.paragraph_mut(at.paragraph) else {
            // Checked above: the paragraph at the start stays.
            return Err(PictureRefused::Unwritable);
        };
        let wrappers = inherited_wrappers(paragraph.runs(), at.offset);
        let (mut left, right) = split_runs(paragraph.runs(), at.offset, Marks::Left);
        left.push(Run::Object {
            node: Node::Element(frame),
            wrappers,
        });
        left.extend(right);
        paragraph.set_runs(run::normalize(&left));
        Ok(InsertedPicture {
            caret: Position::new(at.paragraph, at.offset + 1),
            part,
        })
    }

    /// The bytes of the package's parts other than its XML, which mostly
    /// keep their size when stored (pictures are stored as they are).
    fn stored_size_without_xml(&self) -> usize {
        self.document
            .package()
            .entries()
            .iter()
            .filter(|entry| !entry.path.ends_with(".xml"))
            .map(|entry| entry.data.len())
            .fold(0, usize::saturating_add)
    }

    /// Drops the parts this editor added that neither the document nor any
    /// undo or redo step shows: nothing can bring them back.
    fn forget_unreachable_pictures(&mut self) {
        let mut shown = HashSet::new();
        let steps = self.undo.iter().chain(&self.redo).map(|step| &step.blocks);
        for blocks in std::iter::once(&self.blocks).chain(steps) {
            for block in blocks {
                collect_pictures_in_block(block, &mut shown);
            }
        }
        let shown: HashSet<&str> = shown.into_iter().collect();
        let gone: Vec<String> = self
            .document
            .package()
            .entries()
            .iter()
            .filter(|entry| {
                entry.path.starts_with("Pictures/larder-") && !shown.contains(entry.path.as_str())
            })
            .map(|entry| entry.path.clone())
            .collect();
        for part in gone {
            // A manifest that won't change keeps it: only memory is lost.
            let _ = self.document.remove_part(&part);
        }
    }

    /// Shows the picture `part`, not saved yet, from `url` (a `blob:` URL
    /// the page made for it).
    pub fn show_local_picture(&mut self, part: &str, url: &str) {
        self.pictures.local.insert(part.to_owned(), url.to_owned());
    }

    /// `Pictures/larder-N.extension`, with the first N no part has.
    fn free_picture_part(&self, extension: &str) -> String {
        let package = self.document.package();
        (1..)
            .map(|number| format!("Pictures/larder-{number}.{extension}"))
            .find(|part| package.get(part).is_none())
            .unwrap_or_default()
    }

    /// The frame showing `part`, of `size` in pixels, as a character of
    /// the text.
    fn new_frame(&mut self, part: &str, title: &str, size: PictureSize) -> Element {
        let name = self.free_frame_name();
        self.frame_named(part, title, size, name)
    }

    /// The frame showing `part`, of `size` in pixels, named `name`.
    pub(super) fn frame_named(
        &mut self,
        part: &str,
        title: &str,
        size: PictureSize,
        name: String,
    ) -> Element {
        let draw = self.document.prefix(namespace::DRAW, "draw");
        let svg = self.document.prefix(namespace::SVG, "svg");
        let xlink = self.document.prefix(namespace::XLINK, "xlink");
        let text = self.text_prefix.clone();
        let attribute = |prefix: &str, uri: &str, local: &str, value: String| Attribute {
            name: format!("{prefix}:{local}"),
            namespace: Some(Arc::from(uri)),
            value,
        };
        let (width, height) = self.fitted(size);
        let mut children = vec![Node::Element(Element {
            name: format!("{draw}:image"),
            namespace: Some(Arc::from(namespace::DRAW)),
            attributes: vec![
                attribute(&xlink, namespace::XLINK, "href", part.to_owned()),
                attribute(&xlink, namespace::XLINK, "type", "simple".to_owned()),
                attribute(&xlink, namespace::XLINK, "show", "embed".to_owned()),
                attribute(&xlink, namespace::XLINK, "actuate", "onLoad".to_owned()),
            ],
            children: Vec::new(),
        })];
        let title = run::clean_text(title.trim());
        if !title.is_empty() {
            children.push(Node::Element(Element {
                name: format!("{svg}:title"),
                namespace: Some(Arc::from(namespace::SVG)),
                attributes: Vec::new(),
                children: vec![Node::Text(title)],
            }));
        }
        Element {
            name: format!("{draw}:frame"),
            namespace: Some(Arc::from(namespace::DRAW)),
            attributes: vec![
                attribute(&draw, namespace::DRAW, "name", name),
                attribute(&text, namespace::TEXT, "anchor-type", "as-char".to_owned()),
                attribute(&svg, namespace::SVG, "width", width),
                attribute(&svg, namespace::SVG, "height", height),
                attribute(&draw, namespace::DRAW, "z-index", "0".to_owned()),
            ],
            children,
        }
    }

    /// `size` as lengths, scaled down to fit the text area if larger, in
    /// proportion.
    fn fitted(&self, size: PictureSize) -> (String, String) {
        let layout = self.document.page_layout();
        let room = |side: &str, before: &str, after: &str| match points(side) {
            Some(side) => side - points(before).unwrap_or(0.0) - points(after).unwrap_or(0.0),
            None => f64::INFINITY,
        };
        let wide = room(&layout.width, &layout.margin_left, &layout.margin_right);
        let high = room(&layout.height, &layout.margin_top, &layout.margin_bottom);
        let width = f64::from(size.width) * POINTS_PER_PIXEL;
        let height = f64::from(size.height) * POINTS_PER_PIXEL;
        let mut scale: f64 = 1.0;
        if wide > 0.0 {
            scale = scale.min(wide / width);
        }
        if high > 0.0 {
            scale = scale.min(high / height);
        }
        // Centimetres, as LibreOffice writes them, to a hundredth of a
        // millimetre; never so thin that it disappears.
        let centimetres = |points: f64| format!("{:.3}cm", (points * 2.54 / 72.0).max(0.001));
        (centimetres(width * scale), centimetres(height * scale))
    }

    /// `ImageN`, with the first N no frame in the body has.
    fn free_frame_name(&self) -> String {
        let mut taken = HashSet::new();
        for paragraph in (0..self.paragraph_count()).filter_map(|index| self.paragraph(index)) {
            for run in paragraph.runs() {
                if let Run::Object {
                    node: Node::Element(element),
                    ..
                } = run
                    && let Some(name) = element.attribute(namespace::DRAW, "name")
                {
                    taken.insert(name.to_owned());
                }
            }
        }
        (1..)
            .map(|number| format!("Image{number}"))
            .find(|name| !taken.contains(name))
            .unwrap_or_default()
    }

    /// The parts of Larder's own naming that nothing shows any more (a
    /// picture was deleted, or undone): left out when saving, so the
    /// file a save writes depends only on what the text shows, on
    /// every copy. A picture still reachable through undo or redo is
    /// not shown by the text, and goes: the saved document shows it no
    /// more, and redoing brings the part back from the copy's memory.
    pub(super) fn unused_pictures(&self) -> Vec<&str> {
        let mut shown = HashSet::new();
        for block in &self.blocks {
            collect_pictures_in_block(block, &mut shown);
        }
        let shown: HashSet<&str> = shown.into_iter().collect();
        self.document
            .package()
            .entries()
            .iter()
            .filter(|entry| {
                entry.path.starts_with("Pictures/larder-") && !shown.contains(entry.path.as_str())
            })
            .map(|entry| entry.path.as_str())
            .collect()
    }
}

/// The parts the pictures in `block` show.
fn collect_pictures_in_block<'b>(block: &'b crate::Block, shown: &mut HashSet<&'b str>) {
    match block {
        crate::Block::Paragraph(paragraph) => {
            for run in paragraph.runs() {
                if let Run::Object { node, .. } = run {
                    collect_pictures(node, shown);
                }
            }
        }
        crate::Block::Container(container) => {
            for child in &container.children {
                collect_pictures_in_block(child, shown);
            }
        }
        crate::Block::Other(node) => collect_pictures(node, shown),
    }
}

fn collect_pictures<'n>(node: &'n Node, shown: &mut HashSet<&'n str>) {
    let Node::Element(element) = node else {
        return;
    };
    if element.is(namespace::DRAW, "image")
        && let Some(part) = element.attribute(namespace::XLINK, "href")
    {
        shown.insert(part);
    }
    for child in &element.children {
        collect_pictures(child, shown);
    }
}
