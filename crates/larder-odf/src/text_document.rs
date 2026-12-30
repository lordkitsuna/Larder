//! An OpenDocument text document (`.odt`) opened for editing.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;

use crate::Attribute;
use crate::Block;
use crate::ContainerKind;
use crate::Element;
use crate::Limits;
use crate::ListKind;
use crate::MANIFEST;
use crate::Node;
use crate::OdfError;
use crate::Package;
use crate::ParagraphProperties;
use crate::StyleSheet;
use crate::TextBudget;
use crate::TextProperties;
use crate::XmlDocument;
use crate::is_paragraph;
use crate::namespace;
use crate::read_blocks;
use crate::read_runs;
use crate::style_writer;
use crate::style_writer::Prefixes;
use crate::write_blocks;

/// Where the body and its automatic styles are.
const CONTENT: &str = "content.xml";
/// Where the common styles are.
const STYLES: &str = "styles.xml";
/// The media types of text documents: text, templates, master documents
/// and HTML templates (what LibreOffice makes from a web page).
const TEXT_MEDIA_TYPES: [&str; 5] = [
    "application/vnd.oasis.opendocument.text",
    "application/vnd.oasis.opendocument.text-template",
    "application/vnd.oasis.opendocument.text-master",
    "application/vnd.oasis.opendocument.text-master-template",
    "application/vnd.oasis.opendocument.text-web",
];

/// The page a document is laid out on. Lengths as written (`21cm`,
/// `8.5in`), unchecked: check them before use, as
/// [`crate::render_html`] does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageLayout {
    /// The page's width.
    pub width: String,
    /// The page's height.
    pub height: String,
    /// The top margin.
    pub margin_top: String,
    /// The bottom margin.
    pub margin_bottom: String,
    /// The left margin.
    pub margin_left: String,
    /// The right margin.
    pub margin_right: String,
}

impl Default for PageLayout {
    /// A4 with 2 cm margins.
    fn default() -> Self {
        Self {
            width: "21cm".to_owned(),
            height: "29.7cm".to_owned(),
            margin_top: "2cm".to_owned(),
            margin_bottom: "2cm".to_owned(),
            margin_left: "2cm".to_owned(),
            margin_right: "2cm".to_owned(),
        }
    }
}

/// The parts of [`TextDocument::new`].
const BLANK_MANIFEST: &str = include_str!("blank/manifest.xml");
const BLANK_CONTENT: &str = include_str!("blank/content.xml");
const BLANK_STYLES: &str = include_str!("blank/styles.xml");
const BLANK_META: &str = include_str!("blank/meta.xml");

/// A text document: its package, its parsed `content.xml` and `styles.xml`,
/// and their styles. Everything else in the package is kept as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextDocument {
    package: Package,
    content: XmlDocument,
    styles: Option<XmlDocument>,
    style_sheet: StyleSheet,
    /// The limits it was opened with, for reading its parts again.
    limits: Limits,
}

impl TextDocument {
    /// A new, empty document: one paragraph, A4 pages, and the common
    /// styles the editor offers (headings 1 to 6, title, subtitle,
    /// quotations, preformatted text).
    ///
    /// # Panics
    ///
    /// Never: the blank parts are fixed, and a test opens them.
    pub fn new() -> Self {
        let mut package = Package::new(TEXT_MEDIA_TYPES[0]);
        package.set(MANIFEST, BLANK_MANIFEST.as_bytes().to_vec());
        package.set(CONTENT, BLANK_CONTENT.as_bytes().to_vec());
        package.set(STYLES, BLANK_STYLES.as_bytes().to_vec());
        package.set("meta.xml", BLANK_META.as_bytes().to_vec());
        let bytes = package.write().expect("the blank package writes");
        Self::open(&bytes, &Limits::default()).expect("the blank document opens")
    }

    /// Opens the `.odt` file `bytes`. Its paragraphs are read once here,
    /// so reading them again ([`read_runs`]) fits [`Limits::max_text`].
    pub fn open(bytes: &[u8], limits: &Limits) -> Result<Self, OdfError> {
        let package = Package::read(bytes, limits)?;
        if !package
            .media_type()
            .is_some_and(|media_type| TEXT_MEDIA_TYPES.contains(&media_type))
        {
            return Err(OdfError::NotOpenDocument);
        }
        let content = package
            .xml(CONTENT, limits)?
            .ok_or(OdfError::MissingPart("content.xml"))?;
        if !content.root.is(namespace::OFFICE, "document-content") {
            return Err(OdfError::Xml {
                part: CONTENT.to_owned(),
                reason: "the root isn't office:document-content".to_owned(),
            });
        }
        let styles = package.xml(STYLES, limits)?;
        let document = Self {
            style_sheet: StyleSheet::new(styles.as_ref(), &content),
            package,
            content,
            styles,
            limits: *limits,
        };
        if document.body().is_none() {
            return Err(OdfError::MissingPart("text body"));
        }
        let mut budget = TextBudget::new(limits);
        for paragraph in document.paragraphs() {
            read_runs(paragraph, &mut budget)?;
        }
        Ok(document)
    }

    /// The document as an `.odt` file.
    ///
    /// Refused with [`OdfError::Unwritable`]: a `content.xml` that wouldn't
    /// read back, such as one using a prefix nothing declares where it
    /// stands (after blocks were moved out of the container declaring
    /// it).
    pub fn to_bytes(&self) -> Result<Vec<u8>, OdfError> {
        let mut package = self.package.clone();
        let content = self.content.to_xml()?;
        XmlDocument::parse(&content, CONTENT, &self.limits).map_err(|error| {
            OdfError::Unwritable(format!("content.xml wouldn't read back: {error}"))
        })?;
        package.set(CONTENT, content.into_bytes());
        if let Some(styles) = &self.styles {
            package.set(STYLES, styles.to_xml()?.into_bytes());
        }
        package.write()
    }

    /// The body, `office:text`.
    pub fn body(&self) -> Option<&Element> {
        self.content
            .root
            .child(namespace::OFFICE, "body")?
            .child(namespace::OFFICE, "text")
    }

    /// The body, to change.
    pub fn body_mut(&mut self) -> Option<&mut Element> {
        let body = child_mut(&mut self.content.root, namespace::OFFICE, "body")?;
        child_mut(body, namespace::OFFICE, "text")
    }

    /// The styles of the document.
    pub fn style_sheet(&self) -> &StyleSheet {
        &self.style_sheet
    }

    /// The parsed `content.xml`.
    pub fn content(&self) -> &XmlDocument {
        &self.content
    }

    /// The body as blocks. It was read once when the document opened, so
    /// this fits the limits it opened with.
    pub fn blocks(&self, limits: &Limits) -> Result<Vec<Block>, OdfError> {
        let Some(body) = self.body() else {
            return Ok(Vec::new());
        };
        read_blocks(body, &mut TextBudget::new(limits))
    }

    /// Replaces the body with `blocks`.
    pub fn set_blocks(&mut self, blocks: &[Block]) {
        if let Some(body) = self.body_mut() {
            write_blocks(body, blocks);
        }
    }

    /// The prefix `content.xml` binds to the namespace `uri`. If none is
    /// bound on its root (or the body or automatic styles bind it again to
    /// something else), `preferred` is declared on the root, numbered if
    /// that is taken.
    pub fn prefix(&mut self, uri: &str, preferred: &str) -> String {
        let rebound = self.inner_prefixes();
        let root = &mut self.content.root;
        let bound = root.attributes.iter().find_map(|attribute| {
            let prefix = attribute.declared_prefix()?;
            let usable = !prefix.is_empty() && attribute.value == uri && !rebound.contains(prefix);
            usable.then(|| prefix.to_owned())
        });
        if let Some(prefix) = bound {
            return prefix;
        }
        let mut prefix = preferred.to_owned();
        let mut number = 1;
        while root.declared_namespace(&prefix).is_some() || rebound.contains(&prefix) {
            number += 1;
            prefix = format!("{preferred}{number}");
        }
        root.attributes.push(Attribute {
            name: format!("xmlns:{prefix}"),
            namespace: Some(Arc::from(namespace::XMLNS)),
            value: uri.to_owned(),
        });
        prefix
    }

    /// Declares on `content.xml`'s root the namespaces `attributes`
    /// declare (`xmlns:…`), for the elements of a wrapper or container
    /// being removed. False, and nothing declared, if the root binds one
    /// of those prefixes to another namespace, or one is a default
    /// namespace (`xmlns=…`).
    pub fn declare(&mut self, attributes: &[Attribute]) -> bool {
        let root = &mut self.content.root;
        let declarations: Vec<&Attribute> = attributes
            .iter()
            .filter(|attribute| attribute.declared_prefix().is_some())
            .collect();
        let clash = declarations.iter().any(|wanted| {
            root.attributes
                .iter()
                .any(|have| have.name == wanted.name && have.value != wanted.value)
        });
        // A default namespace would change what the root's own unprefixed
        // names mean.
        let default = declarations
            .iter()
            .any(|attribute| attribute.declared_prefix() == Some(""));
        if clash || default {
            return false;
        }
        for wanted in declarations {
            if !root.attributes.iter().any(|have| have.name == wanted.name) {
                root.attributes.push(wanted.clone());
            }
        }
        true
    }

    /// The name of an automatic text style setting `properties`: one the
    /// document has, or a new one.
    pub fn text_style(&mut self, properties: &TextProperties) -> String {
        self.automatic_style("T", |prefixes, name| {
            style_writer::text_style(prefixes, name, properties)
        })
    }

    /// The name of an automatic paragraph style setting `properties` over
    /// `parent`, the paragraph's style now: one the document has, or a new
    /// one. Where `parent` is itself automatic, the new style copies it
    /// (with its common parent) and sets `properties` over it, since an
    /// automatic style can't be a parent.
    pub fn paragraph_style(
        &mut self,
        parent: Option<&str>,
        properties: &ParagraphProperties,
    ) -> String {
        let automatic = parent.and_then(|name| {
            self.content
                .root
                .child(namespace::OFFICE, "automatic-styles")?
                .elements()
                .find(|style| {
                    style.is(namespace::STYLE, "style")
                        && style.attribute(namespace::STYLE, "family") == Some("paragraph")
                        && style.attribute(namespace::STYLE, "name") == Some(name)
                })
                .cloned()
        });
        match automatic {
            Some(base) => self.automatic_style("P", |prefixes, name| {
                style_writer::paragraph_style_over(prefixes, name, &base, properties)
            }),
            None => self.automatic_style("P", |prefixes, name| {
                style_writer::paragraph_style(prefixes, name, parent, properties)
            }),
        }
    }

    /// The name of an automatic list style of `kind`: one the document
    /// has, or a new one.
    pub fn list_style(&mut self, kind: ListKind) -> String {
        self.automatic_style("L", |prefixes, name| {
            style_writer::list_style(prefixes, name, kind)
        })
    }

    /// Puts `data` in the package at `path` (a picture, say), listed in
    /// the manifest as `media_type`, in place of any part of that name.
    pub fn set_part(
        &mut self,
        path: &str,
        data: Vec<u8>,
        media_type: &str,
    ) -> Result<(), OdfError> {
        self.edit_manifest(|root, prefix| {
            remove_entry(root, path);
            let attribute = |local: &str, value: &str| Attribute {
                name: format!("{prefix}:{local}"),
                namespace: Some(Arc::from(namespace::MANIFEST)),
                value: value.to_owned(),
            };
            root.children.push(Node::Element(Element {
                name: format!("{prefix}:file-entry"),
                namespace: Some(Arc::from(namespace::MANIFEST)),
                attributes: vec![
                    attribute("full-path", path),
                    attribute("media-type", media_type),
                ],
                children: Vec::new(),
            }));
        })?;
        self.package.set(path, data);
        Ok(())
    }

    /// Takes the part at `path` out of the package and the manifest.
    pub fn remove_part(&mut self, path: &str) -> Result<(), OdfError> {
        self.edit_manifest(|root, _| remove_entry(root, path))?;
        self.package.remove(path);
        Ok(())
    }

    /// Changes the manifest's root, given the prefix its namespace has
    /// there. A package without a manifest is left as it is: there is
    /// nothing to list in. One whose root declares no prefix for its
    /// namespace (a default namespace only) is refused: its entries
    /// couldn't be written as this writes them.
    fn edit_manifest(&mut self, change: impl FnOnce(&mut Element, &str)) -> Result<(), OdfError> {
        let Some(mut manifest) = self.package.xml(MANIFEST, &self.limits)? else {
            return Ok(());
        };
        let Some(prefix) = manifest.root.attributes.iter().find_map(|attribute| {
            let prefix = attribute.declared_prefix()?;
            (!prefix.is_empty() && attribute.value == namespace::MANIFEST)
                .then(|| prefix.to_owned())
        }) else {
            return Err(OdfError::Unwritable(
                "the manifest has no prefix for its namespace".to_owned(),
            ));
        };
        change(&mut manifest.root, &prefix);
        self.package.set(MANIFEST, manifest.to_xml()?.into_bytes());
        Ok(())
    }

    /// The package the document is in: its pictures and other parts.
    #[must_use]
    pub fn package(&self) -> &Package {
        &self.package
    }

    /// The name of the automatic style of a new table (D-080): one the
    /// document has, or a new one.
    pub fn table_style(&mut self) -> String {
        self.automatic_style("Tb", style_writer::table_style)
    }

    /// The name of the automatic style of a new table's cells (D-080).
    pub fn table_cell_style(&mut self) -> String {
        self.automatic_style("Tc", style_writer::table_cell_style)
    }

    /// Finds the automatic style `build` describes, or adds it, named
    /// `letter` and the first number no style has.
    fn automatic_style(
        &mut self,
        letter: &str,
        build: impl Fn(&Prefixes, &str) -> Element,
    ) -> String {
        let prefixes = Prefixes {
            style: self.prefix(namespace::STYLE, "style"),
            fo: self.prefix(namespace::FO, "fo"),
            text: self.prefix(namespace::TEXT, "text"),
            table: self.prefix(namespace::TABLE, "table"),
        };
        let office = self.prefix(namespace::OFFICE, "office");
        let wanted = build(&prefixes, "");
        let taken = self.style_names();
        let container = automatic_styles_mut(&mut self.content.root, &office);
        let existing = container
            .elements()
            .find(|style| style_writer::same_style(style, &wanted))
            .and_then(|style| style.attribute(namespace::STYLE, "name"))
            .map(str::to_owned);
        if let Some(name) = existing {
            return name;
        }
        let mut number = 1;
        while taken.contains(&format!("{letter}{number}")) {
            number += 1;
        }
        let name = format!("{letter}{number}");
        let style = build(&prefixes, &name);
        if style.is(namespace::STYLE, "style") {
            self.style_sheet.add_automatic(&style);
        }
        container.children.push(Node::Element(style));
        name
    }

    /// Every style name in `content.xml`'s automatic styles and
    /// `styles.xml`'s common and automatic ones, whatever the family.
    fn style_names(&self) -> HashSet<String> {
        let mut containers = vec![
            self.content
                .root
                .child(namespace::OFFICE, "automatic-styles"),
        ];
        if let Some(styles) = &self.styles {
            containers.push(styles.root.child(namespace::OFFICE, "styles"));
            containers.push(styles.root.child(namespace::OFFICE, "automatic-styles"));
        }
        let mut names = HashSet::new();
        for container in containers.into_iter().flatten() {
            for style in container.elements() {
                if let Some(name) = style.attribute(namespace::STYLE, "name") {
                    names.insert(name.to_owned());
                }
            }
        }
        names
    }

    /// The prefixes declared again below the root, where new elements go.
    fn inner_prefixes(&self) -> HashSet<String> {
        let root = &self.content.root;
        let body = root.child(namespace::OFFICE, "body");
        let inner = [
            root.child(namespace::OFFICE, "automatic-styles"),
            body,
            body.and_then(|body| body.child(namespace::OFFICE, "text")),
        ];
        let mut prefixes = HashSet::new();
        for element in inner.into_iter().flatten() {
            for attribute in &element.attributes {
                if let Some(prefix) = attribute.declared_prefix() {
                    prefixes.insert(prefix.to_owned());
                }
            }
        }
        prefixes
    }

    /// The page the body is laid out on: the first master page's layout in
    /// `styles.xml`, as written; A4 with 2 cm margins where it says
    /// nothing.
    pub fn page_layout(&self) -> PageLayout {
        let mut layout = PageLayout::default();
        let Some(styles) = &self.styles else {
            return layout;
        };
        let root = &styles.root;
        let name = root
            .child(namespace::OFFICE, "master-styles")
            .and_then(|masters| masters.child(namespace::STYLE, "master-page"))
            .and_then(|master| master.attribute(namespace::STYLE, "page-layout-name"));
        let properties = root
            .child(namespace::OFFICE, "automatic-styles")
            .into_iter()
            .flat_map(Element::elements)
            .find(|style| {
                style.is(namespace::STYLE, "page-layout")
                    && name.is_some()
                    && style.attribute(namespace::STYLE, "name") == name
            })
            .and_then(|style| style.child(namespace::STYLE, "page-layout-properties"));
        if let Some(properties) = properties {
            let fo = |local| {
                properties
                    .attribute(namespace::FO, local)
                    .map(str::to_owned)
            };
            let fields = [
                (&mut layout.width, fo("page-width")),
                (&mut layout.height, fo("page-height")),
                (&mut layout.margin_top, fo("margin-top")),
                (&mut layout.margin_bottom, fo("margin-bottom")),
                (&mut layout.margin_left, fo("margin-left")),
                (&mut layout.margin_right, fo("margin-right")),
            ];
            for (field, value) in fields {
                if let Some(value) = value {
                    *field = value;
                }
            }
        }
        layout
    }

    /// The marker the list style `name` gives items `level` deep (1 for
    /// the outermost): `None` where the style doesn't exist or says
    /// nothing for that level.
    pub fn list_marker(&self, name: &str, level: usize) -> Option<ListKind> {
        *list_markers(self.list_styles().get(name)?).get(level.checked_sub(1)?)?
    }

    /// Every list style by name, for looking up many at once with
    /// [`list_markers`]. Automatic ones replace common ones of the same
    /// name.
    pub fn list_styles(&self) -> HashMap<&str, &Element> {
        let containers = [
            self.styles
                .as_ref()
                .and_then(|styles| styles.root.child(namespace::OFFICE, "styles")),
            self.content
                .root
                .child(namespace::OFFICE, "automatic-styles"),
        ];
        let mut styles = HashMap::new();
        for container in containers.into_iter().flatten() {
            for style in container.elements() {
                if style.is(namespace::TEXT, "list-style")
                    && let Some(name) = style.attribute(namespace::STYLE, "name")
                {
                    styles.insert(name, style);
                }
            }
        }
        styles
    }

    /// Every paragraph and heading in the body, in reading order, through
    /// lists, tables and sections. Paragraphs inside notes, frames and
    /// annotations belong to those objects; tracked deletions and
    /// generated indexes aren't the body's text, and are left out.
    pub fn paragraphs(&self) -> Vec<&Element> {
        let mut found = Vec::new();
        if let Some(body) = self.body() {
            collect_paragraphs(body, &mut found);
        }
        found
    }

    /// Calls `change` on every paragraph and heading in the body, in reading
    /// order.
    pub fn for_each_paragraph_mut(&mut self, mut change: impl FnMut(&mut Element)) {
        if let Some(body) = self.body_mut() {
            visit_paragraphs_mut(body, &mut change);
        }
    }
}

impl Default for TextDocument {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether the body's paragraphs go on inside `element`.
fn holds_paragraphs(element: &Element) -> bool {
    ContainerKind::from_element(element).is_some()
}

fn collect_paragraphs<'d>(element: &'d Element, found: &mut Vec<&'d Element>) {
    for child in element.elements() {
        if is_paragraph(child) {
            found.push(child);
        } else if holds_paragraphs(child) {
            collect_paragraphs(child, found);
        }
    }
}

fn visit_paragraphs_mut(element: &mut Element, change: &mut impl FnMut(&mut Element)) {
    for child in &mut element.children {
        if let Node::Element(child) = child {
            if is_paragraph(child) {
                change(child);
            } else if holds_paragraphs(child) {
                visit_paragraphs_mut(child, change);
            }
        }
    }
}

fn child_mut<'e>(
    element: &'e mut Element,
    namespace: &str,
    local: &str,
) -> Option<&'e mut Element> {
    element.children.iter_mut().find_map(|child| match child {
        Node::Element(child) if child.is(namespace, local) => Some(child),
        _ => None,
    })
}

/// `office:automatic-styles` of `root`, added before the body if missing.
fn automatic_styles_mut<'r>(root: &'r mut Element, office: &str) -> &'r mut Element {
    let position = root.children.iter().position(|child| {
        matches!(child, Node::Element(element) if element.is(namespace::OFFICE, "automatic-styles"))
    });
    let index = match position {
        Some(index) => index,
        None => {
            let body = root
                .children
                .iter()
                .position(|child| matches!(child, Node::Element(element) if element.is(namespace::OFFICE, "body")))
                .unwrap_or(root.children.len());
            root.children.insert(
                body,
                Node::Element(Element {
                    name: format!("{office}:automatic-styles"),
                    namespace: Some(Arc::from(namespace::OFFICE)),
                    attributes: Vec::new(),
                    children: Vec::new(),
                }),
            );
            body
        }
    };
    match root.children.get_mut(index) {
        Some(Node::Element(element)) => element,
        // The index was just found or made for an element.
        _ => unreachable!("automatic styles at {index}"),
    }
}

/// What marks each of the ten levels of the list style `style`, from
/// level 1: one pass over it, the first level style for each level.
pub fn list_markers(style: &Element) -> [Option<ListKind>; 10] {
    let mut markers = [None; 10];
    let mut seen = [false; 10];
    for level_style in style.elements() {
        let Some(index) = level_style
            .attribute(namespace::TEXT, "level")
            .and_then(|level| level.parse::<usize>().ok())
            .and_then(|level| level.checked_sub(1))
            .filter(|index| *index < 10)
        else {
            continue;
        };
        if seen[index] {
            continue;
        }
        seen[index] = true;
        markers[index] = match level_style.local_name() {
            "list-level-style-number" => Some(ListKind::Numbered),
            "list-level-style-bullet" | "list-level-style-image" => Some(ListKind::Bulleted),
            _ => None,
        };
    }
    markers
}

/// Takes `path`'s entries out of a manifest's root.
fn remove_entry(root: &mut Element, path: &str) {
    root.children.retain(|child| {
        !matches!(child, Node::Element(entry)
            if entry.is(namespace::MANIFEST, "file-entry")
                && entry.attribute(namespace::MANIFEST, "full-path") == Some(path))
    });
}
