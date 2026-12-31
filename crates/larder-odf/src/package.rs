//! The zip container of an OpenDocument file.

use std::io::Cursor;

use zip::CompressionMethod;
use zip::DateTime;
use zip::ZipArchive;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use std::sync::Arc;

use crate::Attribute;
use crate::Element;
use crate::Limits;
use crate::Node;
use crate::OdfError;
use crate::XmlDocument;
use crate::namespace;

/// Where the package's media type is stored.
const MIMETYPE: &str = "mimetype";
/// Where the list of the package's files is stored.
pub const MANIFEST: &str = "META-INF/manifest.xml";
/// The start of every OpenDocument media type.
const MEDIA_TYPE_PREFIX: &str = "application/vnd.oasis.opendocument.";

/// An OpenDocument package: every entry of the zip, in order, unpacked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Package {
    entries: Vec<PackageEntry>,
}

/// One entry of a package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageEntry {
    /// The path inside the zip; a directory's ends with `/`.
    pub path: String,
    /// The unpacked bytes; empty for a directory.
    pub data: Vec<u8>,
}

/// `bytes` as a zip of no more entries than `limits` allow.
pub(crate) fn open_archive<'a>(
    bytes: &'a [u8],
    limits: &Limits,
) -> Result<ZipArchive<Cursor<&'a [u8]>>, OdfError> {
    let archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|error| OdfError::Zip(error.to_string()))?;
    if archive.len() > limits.max_entries {
        return Err(OdfError::TooLarge("too many entries"));
    }
    Ok(archive)
}

/// The entry `path` of `archive`, unpacked within `limits`; `None` if
/// there is none.
fn one_entry(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    path: &str,
    limits: &Limits,
) -> Result<Option<Vec<u8>>, OdfError> {
    let Some(index) = archive.index_for_name(path) else {
        return Ok(None);
    };
    if archive
        .by_index_raw(index)
        .map_err(|error| OdfError::Zip(error.to_string()))?
        .encrypted()
    {
        return Err(OdfError::Encrypted);
    }
    let mut file = archive
        .by_index(index)
        .map_err(|error| OdfError::Zip(error.to_string()))?;
    let declared = file.size();
    read_limited(&mut file, declared, limits).map(Some)
}

/// Refuses `archive` as [`Package::read_entry`] does, from its `mimetype`
/// and manifest: not OpenDocument, or protected with a password.
pub(crate) fn check_open_document(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    limits: &Limits,
) -> Result<(), OdfError> {
    let media_type = one_entry(archive, MIMETYPE, limits)?;
    let is_open_document = media_type
        .as_deref()
        .and_then(media_type_of)
        .is_some_and(|media_type| media_type.starts_with(MEDIA_TYPE_PREFIX));
    if !is_open_document {
        return Err(OdfError::NotOpenDocument);
    }
    if let Some(manifest) = one_entry(archive, MANIFEST, limits)?
        && is_encrypted(&XmlDocument::from_bytes(&manifest, MANIFEST, limits)?)
    {
        return Err(OdfError::Encrypted);
    }
    Ok(())
}

/// The first `max` bytes of the entry `path` of `archive`, unpacked;
/// `None` if there is none. For reading words, where the start of a part
/// too large to unpack whole still has some (D-092): no more than `max`
/// is ever unpacked, whatever the zip's headers claim.
pub(crate) fn entry_start(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    path: &str,
    max: u64,
) -> Result<Option<Vec<u8>>, OdfError> {
    use std::io::Read;

    let Some(index) = archive.index_for_name(path) else {
        return Ok(None);
    };
    if archive
        .by_index_raw(index)
        .map_err(|error| OdfError::Zip(error.to_string()))?
        .encrypted()
    {
        return Err(OdfError::Encrypted);
    }
    let file = archive
        .by_index(index)
        .map_err(|error| OdfError::Zip(error.to_string()))?;
    let mut data = Vec::new();
    file.take(max)
        .read_to_end(&mut data)
        .map_err(|error| OdfError::Zip(error.to_string()))?;
    Ok(Some(data))
}

impl Package {
    /// Reads an OpenDocument file within `limits`.
    ///
    /// Refused: anything that isn't a zip with an OpenDocument `mimetype`,
    /// packages protected with a password, and packages past the limits,
    /// whatever sizes their zip headers claim.
    pub fn read(bytes: &[u8], limits: &Limits) -> Result<Self, OdfError> {
        let package = Self::read_zip(bytes, limits)?;
        match package.media_type() {
            Some(media_type) if media_type.starts_with(MEDIA_TYPE_PREFIX) => {}
            _ => return Err(OdfError::NotOpenDocument),
        }
        if let Some(manifest) = package.xml(MANIFEST, limits)?
            && is_encrypted(&manifest)
        {
            return Err(OdfError::Encrypted);
        }
        Ok(package)
    }

    /// One entry of any zip (a Word file's picture, say), unpacked within
    /// `limits` without unpacking the others; `None` if there is no such
    /// entry (D-088).
    pub fn read_zip_entry(
        bytes: &[u8],
        limits: &Limits,
        path: &str,
    ) -> Result<Option<Vec<u8>>, OdfError> {
        one_entry(&mut open_archive(bytes, limits)?, path, limits)
    }

    /// Reads any zip within `limits`, as [`Package::read`] does, but
    /// without asking for OpenDocument: a Word file, say (D-088).
    pub(crate) fn read_zip(bytes: &[u8], limits: &Limits) -> Result<Self, OdfError> {
        let mut archive = open_archive(bytes, limits)?;
        let mut entries = Vec::with_capacity(archive.len());
        let mut total: u64 = 0;
        for index in 0..archive.len() {
            // Asked raw first: opening an encrypted entry fails before
            // saying why.
            let encrypted = archive
                .by_index_raw(index)
                .map_err(|error| OdfError::Zip(error.to_string()))?
                .encrypted();
            if encrypted {
                return Err(OdfError::Encrypted);
            }
            let mut file = archive
                .by_index(index)
                .map_err(|error| OdfError::Zip(error.to_string()))?;
            let path = file
                .name()
                .map_err(|error| OdfError::Zip(error.to_string()))?
                .into_owned();
            let declared = file.size();
            let data = read_limited(&mut file, declared, limits)?;
            let size = u64::try_from(data.len()).unwrap_or(u64::MAX);
            total = total.saturating_add(size);
            if total > limits.max_total_size {
                return Err(OdfError::TooLarge("the entries unpack too large"));
            }
            entries.push(PackageEntry { path, data });
        }
        Ok(Self { entries })
    }

    /// One entry of an OpenDocument file, unpacked within `limits`,
    /// without unpacking the others (but `mimetype` and the manifest):
    /// `None` if there is no such entry. Refused as [`Package::read`]
    /// refuses, as far as the entries it reads tell: not a zip, not
    /// OpenDocument, protected with a password, or past the limits.
    pub fn read_entry(
        bytes: &[u8],
        limits: &Limits,
        path: &str,
    ) -> Result<Option<Vec<u8>>, OdfError> {
        let mut archive = open_archive(bytes, limits)?;
        check_open_document(&mut archive, limits)?;
        one_entry(&mut archive, path, limits)
    }

    /// An empty package of `media_type`, with no manifest yet.
    pub fn new(media_type: &str) -> Self {
        Self {
            entries: vec![PackageEntry {
                path: MIMETYPE.to_owned(),
                data: media_type.as_bytes().to_vec(),
            }],
        }
    }

    /// The media type, `application/vnd.oasis.opendocument.text` for a
    /// text document.
    pub fn media_type(&self) -> Option<&str> {
        media_type_of(self.get(MIMETYPE)?)
    }

    /// The entries, in order.
    pub fn entries(&self) -> &[PackageEntry] {
        &self.entries
    }

    /// The bytes of the entry at `path`.
    pub fn get(&self, path: &str) -> Option<&[u8]> {
        self.entries
            .iter()
            .find(|entry| entry.path == path)
            .map(|entry| entry.data.as_slice())
    }

    /// The entry at `path` read as XML, if there is one.
    pub fn xml(&self, path: &str, limits: &Limits) -> Result<Option<XmlDocument>, OdfError> {
        self.get(path)
            .map(|data| XmlDocument::from_bytes(data, path, limits))
            .transpose()
    }

    /// Puts `data` at `path`, in place of an entry there or after the
    /// others.
    pub fn set(&mut self, path: &str, data: Vec<u8>) {
        match self.entries.iter_mut().find(|entry| entry.path == path) {
            Some(entry) => entry.data = data,
            None => self.entries.push(PackageEntry {
                path: path.to_owned(),
                data,
            }),
        }
    }

    /// Puts `data` at `path` (a picture, say), listed in the manifest as
    /// `media_type`, in place of any part of that name.
    ///
    /// # Errors
    /// A manifest that doesn't read within `limits`, or whose root
    /// declares no prefix for its namespace.
    pub fn set_listed(
        &mut self,
        path: &str,
        data: Vec<u8>,
        media_type: &str,
        limits: &Limits,
    ) -> Result<(), OdfError> {
        self.edit_manifest(limits, |root, prefix| {
            remove_manifest_entry(root, path);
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
        self.set(path, data);
        Ok(())
    }

    /// Takes the part at `path` out of the package and the manifest.
    ///
    /// # Errors
    /// As for [`Package::set_listed`].
    pub fn remove_listed(&mut self, path: &str, limits: &Limits) -> Result<(), OdfError> {
        self.edit_manifest(limits, |root, _| remove_manifest_entry(root, path))?;
        self.remove(path);
        Ok(())
    }

    /// Changes the manifest's root, given the prefix its namespace has
    /// there. A package without a manifest is left as it is: there is
    /// nothing to list in. One whose root declares no prefix for its
    /// namespace (a default namespace only) is refused: its entries
    /// couldn't be written as this writes them.
    fn edit_manifest(
        &mut self,
        limits: &Limits,
        change: impl FnOnce(&mut Element, &str),
    ) -> Result<(), OdfError> {
        let Some(mut manifest) = self.xml(MANIFEST, limits)? else {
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
        self.set(MANIFEST, manifest.to_xml()?.into_bytes());
        Ok(())
    }

    /// Removes the entry at `path`; whether there was one.
    pub fn remove(&mut self, path: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.path != path);
        self.entries.len() != before
    }

    /// The package as an OpenDocument file: `mimetype` first, stored
    /// uncompressed and with no extra field, as the standard requires;
    /// everything else compressed, in its order. Timestamps are all the
    /// same, so equal packages give equal bytes.
    ///
    /// Refused: a package with no `mimetype`, and a directory entry (a path
    /// ending in `/`) that holds data, which a zip can't store.
    pub fn write(&self) -> Result<Vec<u8>, OdfError> {
        use std::io::Write;

        let zip_error = |error: zip::result::ZipError| OdfError::Zip(error.to_string());
        let io_error = |error: std::io::Error| OdfError::Zip(error.to_string());
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .last_modified_time(DateTime::default());
        let deflated = stored.compression_method(CompressionMethod::Deflated);
        let mimetype = self
            .get(MIMETYPE)
            .ok_or(OdfError::MissingPart("mimetype"))?;
        writer.start_file(MIMETYPE, stored).map_err(zip_error)?;
        writer.write_all(mimetype).map_err(io_error)?;
        for entry in &self.entries {
            if entry.path == MIMETYPE {
                continue;
            }
            if entry.path.ends_with('/') {
                if !entry.data.is_empty() {
                    return Err(OdfError::Unwritable(format!(
                        "the directory {} holds data",
                        entry.path
                    )));
                }
                writer
                    .add_directory(entry.path.as_str(), stored)
                    .map_err(zip_error)?;
            } else {
                // Pictures are compressed already: deflating them again
                // costs time for nothing (LibreOffice stores them too).
                let method = if is_compressed_picture(&entry.path) {
                    stored
                } else {
                    deflated
                };
                writer
                    .start_file(entry.path.as_str(), method)
                    .map_err(zip_error)?;
                writer.write_all(&entry.data).map_err(io_error)?;
            }
        }
        Ok(writer.finish().map_err(zip_error)?.into_inner())
    }
}

/// A file to put in a zip.
pub(crate) struct ZipPart<'p> {
    /// Its path in the zip.
    pub path: &'p str,
    /// Its bytes.
    pub data: &'p [u8],
}

/// A zip of `parts` in their order: pictures stored, everything else
/// deflated, all with the same timestamp. For packages other than
/// OpenDocument's, such as Word's (D-085).
pub(crate) fn zip_parts(parts: &[ZipPart<'_>]) -> Result<Vec<u8>, OdfError> {
    use std::io::Write;

    let zip_error = |error: zip::result::ZipError| OdfError::Zip(error.to_string());
    let io_error = |error: std::io::Error| OdfError::Zip(error.to_string());
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .last_modified_time(DateTime::default());
    let deflated = stored.compression_method(CompressionMethod::Deflated);
    for part in parts {
        let method = if is_compressed_picture(part.path) {
            stored
        } else {
            deflated
        };
        writer.start_file(part.path, method).map_err(zip_error)?;
        writer.write_all(part.data).map_err(io_error)?;
    }
    Ok(writer.finish().map_err(zip_error)?.into_inner())
}

/// Whether a manifest lists encryption data for any file.
fn is_encrypted(manifest: &XmlDocument) -> bool {
    manifest.root.elements().any(|entry| {
        entry.is(namespace::MANIFEST, "file-entry")
            && entry
                .child(namespace::MANIFEST, "encryption-data")
                .is_some()
    })
}

/// Whether the part at `path` is a picture in a compressed format, by
/// its extension.
fn is_compressed_picture(path: &str) -> bool {
    let extension = path
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase());
    matches!(
        extension.as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp")
    )
}

/// The media type a `mimetype` entry holds.
fn media_type_of(data: &[u8]) -> Option<&str> {
    std::str::from_utf8(data).ok().map(str::trim)
}

/// The rest of `file`, unpacked, if within the limit on one entry;
/// `declared` is the size its header claims.
fn read_limited(
    file: &mut impl std::io::Read,
    declared: u64,
    limits: &Limits,
) -> Result<Vec<u8>, OdfError> {
    use std::io::Read;

    if declared > limits.max_entry_size {
        return Err(OdfError::TooLarge("an entry unpacks too large"));
    }
    // The header's size may lie: read one byte past the limit to know.
    let mut data = Vec::with_capacity(usize::try_from(declared).unwrap_or_default());
    file.take(limits.max_entry_size.saturating_add(1))
        .read_to_end(&mut data)
        .map_err(|error| OdfError::Zip(error.to_string()))?;
    if u64::try_from(data.len()).unwrap_or(u64::MAX) > limits.max_entry_size {
        return Err(OdfError::TooLarge("an entry unpacks too large"));
    }
    Ok(data)
}

/// Takes the manifest's entry for `path` out of its root.
fn remove_manifest_entry(root: &mut Element, path: &str) {
    root.children.retain(|child| {
        !matches!(child, Node::Element(entry)
            if entry.is(namespace::MANIFEST, "file-entry")
                && entry.attribute(namespace::MANIFEST, "full-path") == Some(path))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "application/vnd.oasis.opendocument.text";
    const MANIFEST_XML: &str = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3">"#,
        r#"<manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/>"#,
        r#"<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>"#,
        r#"</manifest:manifest>"#,
    );

    fn sample() -> Package {
        let mut package = Package::new(TEXT);
        package.set(MANIFEST, MANIFEST_XML.as_bytes().to_vec());
        package.set("content.xml", b"<a/>".to_vec());
        package.set("Pictures/", Vec::new());
        package.set("Pictures/1.png", vec![0x89, b'P', b'N', b'G']);
        package
    }

    #[test]
    fn round_trips_and_stores_the_mimetype_first() {
        let package = sample();
        let bytes = package.write().expect("the package writes");
        // The local header of the first entry: name length at 26, extra
        // field length at 28, method at 8, name from 30.
        assert_eq!(
            bytes.get(30..38),
            Some(&b"mimetype"[..]),
            "mimetype comes first"
        );
        assert_eq!(
            bytes.get(8..10),
            Some(&[0, 0][..]),
            "mimetype is stored, not compressed"
        );
        assert_eq!(
            bytes.get(28..30),
            Some(&[0, 0][..]),
            "mimetype has no extra field"
        );
        assert_eq!(
            bytes.get(38..38 + TEXT.len()),
            Some(TEXT.as_bytes()),
            "the media type follows the name as plain bytes"
        );
        let read = Package::read(&bytes, &Limits::default()).expect("the package reads back");
        assert_eq!(read, package, "every entry survives in order");
        assert_eq!(read.media_type(), Some(TEXT), "the media type is read");
        assert_eq!(
            read.write().expect("it writes again"),
            bytes,
            "equal packages give equal bytes"
        );
    }

    #[test]
    fn refuses_other_files() {
        assert!(
            matches!(
                Package::read(b"not a zip", &Limits::default()),
                Err(OdfError::Zip(_))
            ),
            "random bytes are refused"
        );
        let mut other = Package::new("application/zip");
        other.set("content.xml", b"<a/>".to_vec());
        let bytes = other.write().expect("the zip writes");
        assert_eq!(
            Package::read(&bytes, &Limits::default()),
            Err(OdfError::NotOpenDocument),
            "a zip of another type is refused"
        );
    }

    #[test]
    fn refuses_to_write_a_directory_with_data() {
        let mut package = sample();
        package.set("Pictures/", b"data".to_vec());
        assert!(
            matches!(package.write(), Err(OdfError::Unwritable(_))),
            "a zip directory can't hold data"
        );
    }

    #[test]
    fn refuses_password_protected_documents() {
        let mut package = sample();
        package.set(
            MANIFEST,
            MANIFEST_XML
                .replace(
                    r#"manifest:media-type="text/xml"/>"#,
                    r#"manifest:media-type="text/xml"><manifest:encryption-data/></manifest:file-entry>"#,
                )
                .into_bytes(),
        );
        let bytes = package.write().expect("the package writes");
        assert_eq!(
            Package::read(&bytes, &Limits::default()),
            Err(OdfError::Encrypted),
            "encrypted parts can't be read, so the package is refused"
        );
    }

    #[test]
    fn one_entry_reads_alone_within_the_same_rules() {
        let mut package = sample();
        package.set("bomb.bin", vec![0; 1 << 20]);
        let bytes = package.write().expect("the package writes");
        let tight = Limits {
            max_entry_size: 1 << 16,
            ..Limits::default()
        };
        assert_eq!(
            Package::read_entry(&bytes, &tight, "Pictures/1.png"),
            Ok(Some(vec![0x89, b'P', b'N', b'G'])),
            "the large entry isn't unpacked"
        );
        assert_eq!(
            Package::read_entry(&bytes, &tight, "Pictures/2.png"),
            Ok(None)
        );
        assert_eq!(
            Package::read_entry(&bytes, &tight, "bomb.bin"),
            Err(OdfError::TooLarge("an entry unpacks too large"))
        );
        let mut other = Package::new("application/zip");
        other.set("Pictures/1.png", b"x".to_vec());
        assert_eq!(
            Package::read_entry(&other.write().expect("writes"), &tight, "Pictures/1.png"),
            Err(OdfError::NotOpenDocument)
        );
        let mut locked = sample();
        locked.set(
            MANIFEST,
            MANIFEST_XML
                .replace(
                    r#"manifest:media-type="text/xml"/>"#,
                    r#"manifest:media-type="text/xml"><manifest:encryption-data/></manifest:file-entry>"#,
                )
                .into_bytes(),
        );
        assert_eq!(
            Package::read_entry(&locked.write().expect("writes"), &tight, "Pictures/1.png"),
            Err(OdfError::Encrypted)
        );
    }

    #[test]
    fn limits_hold_whatever_the_headers_say() {
        let mut package = sample();
        // A million zeros pack into about a kilobyte.
        package.set("bomb.bin", vec![0; 1 << 20]);
        let bytes = package.write().expect("the package writes");
        assert!(
            bytes.len() < 1 << 14,
            "the test file is small: {} bytes",
            bytes.len()
        );
        let tight = Limits {
            max_entry_size: 1 << 16,
            ..Limits::default()
        };
        assert_eq!(
            Package::read(&bytes, &tight),
            Err(OdfError::TooLarge("an entry unpacks too large")),
            "an entry past the limit is refused"
        );
        let total = Limits {
            max_total_size: 1 << 16,
            ..Limits::default()
        };
        assert_eq!(
            Package::read(&bytes, &total),
            Err(OdfError::TooLarge("the entries unpack too large")),
            "the total is capped"
        );
        let few = Limits {
            max_entries: 3,
            ..Limits::default()
        };
        assert_eq!(
            Package::read(&bytes, &few),
            Err(OdfError::TooLarge("too many entries")),
            "the entry count is capped"
        );
    }
}
