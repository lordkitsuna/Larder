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
