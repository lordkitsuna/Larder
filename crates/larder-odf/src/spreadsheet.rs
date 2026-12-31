//! An OpenDocument spreadsheet (`.ods`) opened for editing (D-095).

use std::collections::HashSet;
use std::sync::Arc;

use crate::Element;
use crate::Limits;
use crate::MANIFEST;
use crate::Node;
use crate::OdfError;
use crate::Package;
use crate::XmlDocument;
use crate::element;
use crate::namespace;
use crate::sheet::Sheet;
use crate::sheet::SheetPrefixes;

/// Where the sheets are.
const CONTENT: &str = "content.xml";

/// The most sheets a spreadsheet may have, as LibreOffice allows.
pub const MAX_SPREADSHEET_SHEETS: usize = 10_000;

/// The media types of spreadsheets and their templates.
const SPREADSHEET_MEDIA_TYPES: [&str; 2] = [
    "application/vnd.oasis.opendocument.spreadsheet",
    "application/vnd.oasis.opendocument.spreadsheet-template",
];

/// The parts of [`Spreadsheet::new`].
const BLANK_MANIFEST: &str = include_str!("blank_sheet/manifest.xml");
const BLANK_CONTENT: &str = include_str!("blank_sheet/content.xml");
const BLANK_STYLES: &str = include_str!("blank_sheet/styles.xml");
const BLANK_META: &str = include_str!("blank/meta.xml");

/// A spreadsheet: its sheets, read from `content.xml`, and everything
/// else in its package kept as it was.
#[derive(Debug, Clone, PartialEq)]
pub struct Spreadsheet {
    package: Package,
    /// `content.xml`, its `office:spreadsheet` emptied: the body's
    /// children live in `body` until the file is written.
    content: XmlDocument,
    body: Vec<BodyNode>,
    prefixes: Arc<SheetPrefixes>,
    limits: Limits,
}

/// A child of `office:spreadsheet`.
#[derive(Debug, Clone, PartialEq)]
enum BodyNode {
    Sheet(Sheet),
    /// Anything else: calculation settings, named ranges, database
    /// ranges, whitespace.
    Other(Node),
}

impl Spreadsheet {
    /// A new spreadsheet of one empty sheet, "Sheet1".
    ///
    /// # Panics
    ///
    /// Never: the blank parts are fixed, and a test opens them.
    pub fn new() -> Self {
        let mut package = Package::new(SPREADSHEET_MEDIA_TYPES[0]);
        package.set(MANIFEST, BLANK_MANIFEST.as_bytes().to_vec());
        package.set(CONTENT, BLANK_CONTENT.as_bytes().to_vec());
        package.set("styles.xml", BLANK_STYLES.as_bytes().to_vec());
        package.set("meta.xml", BLANK_META.as_bytes().to_vec());
        let bytes = package.write().expect("the blank package writes");
        Self::open(&bytes, &Limits::default()).expect("the blank spreadsheet opens")
    }

    /// Opens the `.ods` or `.ots` file `bytes`.
    ///
    /// # Errors
    /// Not an OpenDocument spreadsheet, a damaged or protected one, or
    /// one past `limits`.
    pub fn open(bytes: &[u8], limits: &Limits) -> Result<Self, OdfError> {
        let package = Package::read(bytes, limits)?;
        if !package
            .media_type()
            .is_some_and(|media_type| SPREADSHEET_MEDIA_TYPES.contains(&media_type))
        {
            return Err(OdfError::NotOpenDocument);
        }
        let mut content = package
            .xml(CONTENT, limits)?
            .ok_or(OdfError::MissingPart("content.xml"))?;
        if !content.root.is(namespace::OFFICE, "document-content") {
            return Err(OdfError::Xml {
                part: CONTENT.to_owned(),
                reason: "the root isn't office:document-content".to_owned(),
            });
        }
        // Prefixes declared again from the body down can't be used for
        // what is written inside it.
        if spreadsheet_element(&content.root).is_none() {
            return Err(OdfError::MissingPart("spreadsheet body"));
        }
        let rebound = content
            .root
            .child(namespace::OFFICE, "body")
            .map(rebound_prefixes)
            .unwrap_or_default();
        let prefixes = Arc::new(SheetPrefixes {
            office: element::bind_prefix(&mut content.root, &rebound, namespace::OFFICE, "office"),
            table: element::bind_prefix(&mut content.root, &rebound, namespace::TABLE, "table"),
            text: element::bind_prefix(&mut content.root, &rebound, namespace::TEXT, "text"),
        });
        let children = spreadsheet_element_mut(&mut content.root)
            .map(|body| std::mem::take(&mut body.children))
            .unwrap_or_default();
        let body: Vec<BodyNode> = children
            .into_iter()
            .map(|node| match node {
                Node::Element(element) if element.is(namespace::TABLE, "table") => {
                    BodyNode::Sheet(Sheet::new(element, Arc::clone(&prefixes)))
                }
                other => BodyNode::Other(other),
            })
            .collect();
        let spreadsheet = Self {
            package,
            content,
            body,
            prefixes,
            limits: *limits,
        };
        match spreadsheet.sheets().count() {
            0 => return Err(OdfError::MissingPart("sheet")),
            count if count > MAX_SPREADSHEET_SHEETS => return Err(OdfError::TooLarge("sheets")),
            _ => {}
        }
        Ok(spreadsheet)
    }

    /// The spreadsheet as an `.ods` file (an `.ots` stays a template).
    ///
    /// # Errors
    /// [`OdfError::Unwritable`]: a `content.xml` that wouldn't read back.
    pub fn to_bytes(&self) -> Result<Vec<u8>, OdfError> {
        let mut content = self.content.clone();
        if let Some(body) = spreadsheet_element_mut(&mut content.root) {
            body.children = self
                .body
                .iter()
                .map(|node| match node {
                    BodyNode::Sheet(sheet) => Node::Element(sheet.clone().into_element()),
                    BodyNode::Other(node) => node.clone(),
                })
                .collect();
        }
        let xml = content.to_xml()?;
        XmlDocument::parse(&xml, CONTENT, &self.limits).map_err(|error| {
            OdfError::Unwritable(format!("content.xml wouldn't read back: {error}"))
        })?;
        let mut package = self.package.clone();
        package.set(CONTENT, xml.into_bytes());
        package.write()
    }

    /// The sheets, in order.
    pub fn sheets(&self) -> impl Iterator<Item = &Sheet> {
        self.body.iter().filter_map(|node| match node {
            BodyNode::Sheet(sheet) => Some(sheet),
            BodyNode::Other(_) => None,
        })
    }

    /// The sheet at `index`, to change.
    pub fn sheet_mut(&mut self, index: usize) -> Option<&mut Sheet> {
        self.body
            .iter_mut()
            .filter_map(|node| match node {
                BodyNode::Sheet(sheet) => Some(sheet),
                BodyNode::Other(_) => None,
            })
            .nth(index)
    }

    /// Adds an empty sheet called `name` at `index` (at the end if past
    /// it), and returns where it is. `None`, and nothing added, at
    /// [`MAX_SPREADSHEET_SHEETS`].
    #[must_use]
    pub fn add_sheet(&mut self, index: usize, name: &str) -> Option<usize> {
        let count = self.sheets().count();
        if count >= MAX_SPREADSHEET_SHEETS {
            return None;
        }
        let index = index.min(count);
        let sheet = BodyNode::Sheet(Sheet::blank(name, Arc::clone(&self.prefixes)));
        // Before the sheet now at `index`, else after the last: a
        // spreadsheet always has one.
        let at = self.body_index(index).or_else(|| {
            count
                .checked_sub(1)
                .and_then(|last| self.body_index(last))
                .map(|last| last + 1)
        })?;
        self.body.insert(at, sheet);
        Some(index)
    }

    /// Removes the sheet at `index`, unless it is the only one: a
    /// spreadsheet has at least one. Whether one was removed.
    #[must_use]
    pub fn remove_sheet(&mut self, index: usize) -> bool {
        if self.sheets().count() <= 1 {
            return false;
        }
        match self.body_index(index) {
            Some(at) => {
                self.body.remove(at);
                true
            }
            None => false,
        }
    }

    /// Moves the sheet at `from` to `to`. Whether both are sheets.
    #[must_use]
    pub fn move_sheet(&mut self, from: usize, to: usize) -> bool {
        let count = self.sheets().count();
        if from >= count || to >= count {
            return false;
        }
        if from == to {
            return true;
        }
        let Some(at) = self.body_index(from) else {
            return false;
        };
        let sheet = self.body.remove(at);
        // Before the sheet now at `to`, else after the last left (there
        // is one: count is at least 2 here).
        let Some(at) = self.body_index(to).or_else(|| {
            count
                .checked_sub(2)
                .and_then(|last| self.body_index(last))
                .map(|last| last + 1)
        }) else {
            // Never: back where it was.
            self.body.insert(at, sheet);
            return false;
        };
        self.body.insert(at, sheet);
        true
    }

    /// The package, `content.xml` as it was opened.
    pub fn package(&self) -> &Package {
        &self.package
    }

    /// Where the sheet `index` is in `body`.
    fn body_index(&self, index: usize) -> Option<usize> {
        self.body
            .iter()
            .enumerate()
            .filter(|(_, node)| matches!(node, BodyNode::Sheet(_)))
            .nth(index)
            .map(|(at, _)| at)
    }
}

impl Default for Spreadsheet {
    fn default() -> Self {
        Self::new()
    }
}

/// `office:body/office:spreadsheet` of `root`.
fn spreadsheet_element(root: &Element) -> Option<&Element> {
    root.child(namespace::OFFICE, "body")?
        .child(namespace::OFFICE, "spreadsheet")
}

/// The same, to change.
fn spreadsheet_element_mut(root: &mut Element) -> Option<&mut Element> {
    let body = root
        .elements_mut()
        .find(|element| element.is(namespace::OFFICE, "body"))?;
    body.elements_mut()
        .find(|element| element.is(namespace::OFFICE, "spreadsheet"))
}

/// The prefixes declared anywhere inside `element`, itself included.
fn rebound_prefixes(element: &Element) -> HashSet<String> {
    let mut prefixes = HashSet::new();
    let mut stack = vec![element];
    while let Some(element) = stack.pop() {
        for attribute in &element.attributes {
            if let Some(prefix) = attribute.declared_prefix() {
                prefixes.insert(prefix.to_owned());
            }
        }
        stack.extend(element.elements());
    }
    prefixes
}
