//! The zip container of an OpenDocument file.

use std::io::Cursor;

use zip::CompressionMethod;
use zip::DateTime;
use zip::ZipArchive;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use crate::Limits;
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
#[derive(Debug, Clone, PartialEq, Eq)]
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

impl Package {
    /// Reads an OpenDocument file within `limits`.
    ///
    /// Refused: anything that isn't a zip with an OpenDocument `mimetype`,
    /// packages protected with a password, and packages past the limits,
    /// whatever sizes their zip headers claim.
    pub fn read(bytes: &[u8], limits: &Limits) -> Result<Self, OdfError> {
        use std::io::Read;

        let mut archive = ZipArchive::new(Cursor::new(bytes))
            .map_err(|error| OdfError::Zip(error.to_string()))?;
        if archive.len() > limits.max_entries {
            return Err(OdfError::TooLarge("too many entries"));
        }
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
            if file.size() > limits.max_entry_size {
                return Err(OdfError::TooLarge("an entry unpacks too large"));
            }
            // The header's size may lie: read one byte past the limit to
            // know.
            let declared = usize::try_from(file.size()).unwrap_or(usize::MAX);
            let cap = usize::try_from(limits.max_entry_size).unwrap_or(usize::MAX);
            let mut data = Vec::with_capacity(declared.min(cap));
            (&mut file)
                .take(limits.max_entry_size.saturating_add(1))
                .read_to_end(&mut data)
                .map_err(|error| OdfError::Zip(error.to_string()))?;
            let size = u64::try_from(data.len()).unwrap_or(u64::MAX);
            if size > limits.max_entry_size {
                return Err(OdfError::TooLarge("an entry unpacks too large"));
            }
            total = total.saturating_add(size);
            if total > limits.max_total_size {
                return Err(OdfError::TooLarge("the entries unpack too large"));
            }
            entries.push(PackageEntry { path, data });
        }
        let package = Self { entries };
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
        let data = self.get(MIMETYPE)?;
        std::str::from_utf8(data).ok().map(str::trim)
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
                writer
                    .start_file(entry.path.as_str(), deflated)
                    .map_err(zip_error)?;
                writer.write_all(&entry.data).map_err(io_error)?;
            }
        }
        Ok(writer.finish().map_err(zip_error)?.into_inner())
    }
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
