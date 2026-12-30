//! An OpenDocument text document (`.odt`) opened for editing.

use crate::Element;
use crate::Limits;
use crate::Node;
use crate::OdfError;
use crate::Package;
use crate::StyleSheet;
use crate::TextBudget;
use crate::XmlDocument;
use crate::namespace;
use crate::read_runs;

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

/// A text document: its package, its parsed `content.xml` and `styles.xml`,
/// and their styles. Everything else in the package is kept as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextDocument {
    package: Package,
    content: XmlDocument,
    styles: Option<XmlDocument>,
    style_sheet: StyleSheet,
}

impl TextDocument {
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
    pub fn to_bytes(&self) -> Result<Vec<u8>, OdfError> {
        let mut package = self.package.clone();
        package.set(CONTENT, self.content.to_xml()?.into_bytes());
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

/// Whether `element` is a paragraph or a heading.
pub fn is_paragraph(element: &Element) -> bool {
    element.is(namespace::TEXT, "p") || element.is(namespace::TEXT, "h")
}

/// Whether the body's paragraphs go on inside `element`.
fn holds_paragraphs(element: &Element) -> bool {
    match element.namespace.as_deref() {
        Some(namespace::TEXT) => matches!(
            element.local_name(),
            "list" | "list-item" | "list-header" | "section" | "numbered-paragraph"
        ),
        Some(namespace::TABLE) => matches!(
            element.local_name(),
            "table"
                | "table-header-rows"
                | "table-rows"
                | "table-row-group"
                | "table-row"
                | "table-cell"
                | "covered-table-cell"
        ),
        _ => false,
    }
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
