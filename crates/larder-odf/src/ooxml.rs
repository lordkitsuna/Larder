//! Office Open XML (ISO 29500) packages, as Word and Excel files are
//! (D-088, D-089): relationships between parts, and attributes without
//! a namespace. Read within the [`crate::Limits`] like any part.

use std::collections::HashMap;

use crate::Element;
use crate::Limits;
use crate::OdfError;
use crate::package::Package;
use crate::xml_document::XmlDocument;

/// Relationship ids on elements.
pub(crate) const R: [&str; 2] = [
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
    "http://purl.oclc.org/ooxml/officeDocument/relationships",
];

/// DrawingML, where pictures are.
pub(crate) const A: [&str; 2] = [
    "http://schemas.openxmlformats.org/drawingml/2006/main",
    "http://purl.oclc.org/ooxml/drawingml/main",
];

/// Markup compatibility: one choice of content, and its fallback.
pub(crate) const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

/// Where the pictures of a Word or PowerPoint file go in what Larder
/// makes of it: their path in the file follows (D-088, D-090).
pub(crate) const OFFICE_PICTURES: &str = "Pictures/";

/// The start of the name of a picture whose path in the Word file can't
/// be a part name as it is: the path follows in hexadecimal.
const HEX_NAMED: &str = "larder-word-";

/// The part of a Word or PowerPoint file that the picture `part`, in
/// what [`crate::Editor::from_docx`] or [`crate::slides_html`] made of
/// it, was read from (D-088, D-090). `None` for a part
/// that names none.
#[must_use]
pub fn office_picture_source(part: &str) -> Option<String> {
    let inside = part.strip_prefix(OFFICE_PICTURES)?;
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

/// The name a picture at `source` in the file is stored under, its
/// `extension` given, so [`office_picture_source`] finds it again; `None`
/// if its path is too long for a part name.
pub(crate) fn picture_part(source: &str, extension: &str) -> Option<String> {
    let named = format!("{OFFICE_PICTURES}{source}");
    if crate::is_picture_part(&named) && !source.starts_with(HEX_NAMED) {
        return Some(named);
    }
    let hex: String = source.bytes().map(|byte| format!("{byte:02x}")).collect();
    let named = format!("{OFFICE_PICTURES}{HEX_NAMED}{hex}.{extension}");
    crate::is_picture_part(&named).then_some(named)
}

/// Relationships between parts.
const RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

/// Whether `element` is `local` in one of `namespaces`.
pub(crate) fn is_in(element: &Element, namespaces: &[&str], local: &str) -> bool {
    element.local_name() == local
        && element
            .namespace
            .as_deref()
            .is_some_and(|uri| namespaces.contains(&uri))
}

/// The attribute `local` of `element` in one of `namespaces`.
pub(crate) fn attribute_in<'a>(
    element: &'a Element,
    namespaces: &[&str],
    local: &str,
) -> Option<&'a str> {
    namespaces
        .iter()
        .find_map(|uri| element.attribute(uri, local))
}

/// The attribute `local` of `element` without a namespace, as the
/// relationship and drawing parts write theirs.
pub(crate) fn plain<'a>(element: &'a Element, local: &str) -> Option<&'a str> {
    element
        .attributes
        .iter()
        .find(|attribute| attribute.namespace.is_none() && attribute.name == local)
        .map(|attribute| attribute.value.as_str())
}

/// A part the main part points to, or an outside address.
#[derive(Debug, Clone)]
pub(crate) struct Relationship {
    pub(crate) target: String,
    pub(crate) external: bool,
    pub(crate) kind: String,
}

/// The relationships in the part at `path`, their targets as package
/// paths (from `folder` where relative).
pub(crate) fn package_relationships(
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

/// The main part of the package (`officeDocument`), else `fallback`, and
/// its folder with a trailing `/`.
pub(crate) fn main_part(
    package: &Package,
    fallback: &str,
    limits: &Limits,
) -> Result<MainPart, OdfError> {
    let path = package_relationships(package, "_rels/.rels", "", limits)?
        .into_values()
        .find(|relationship| relationship.kind.ends_with("/officeDocument"))
        .map_or_else(|| fallback.to_owned(), |main| main.target);
    let folder = path
        .rsplit_once('/')
        .map_or(String::new(), |(folder, _)| format!("{folder}/"));
    let name = path.rsplit('/').next().unwrap_or_default();
    let relationships = package_relationships(
        package,
        &format!("{folder}_rels/{name}.rels"),
        &folder,
        limits,
    )?;
    Ok(MainPart {
        path,
        folder,
        relationships,
    })
}

/// The main part of a package.
pub(crate) struct MainPart {
    pub(crate) path: String,
    /// Its folder, ending in `/` unless it is the root.
    pub(crate) folder: String,
    /// Its relationships, by id.
    pub(crate) relationships: HashMap<String, Relationship>,
}

impl MainPart {
    /// The part of the relationship whose type ends in `kind`, else
    /// `fallback` in the main part's folder.
    pub(crate) fn part_of(&self, kind: &str, fallback: &str) -> String {
        self.relationships
            .values()
            .find(|relationship| !relationship.external && relationship.kind.ends_with(kind))
            .map_or_else(
                || format!("{}{fallback}", self.folder),
                |found| found.target.clone(),
            )
    }
}

/// The content of `mc:AlternateContent` to read: its first choice, else
/// its fallback.
pub(crate) fn alternative(content: &Element) -> Option<&Element> {
    content
        .elements()
        .find(|each| is_in(each, &[MC], "Choice"))
        .or_else(|| {
            content
                .elements()
                .find(|each| is_in(each, &[MC], "Fallback"))
        })
}
