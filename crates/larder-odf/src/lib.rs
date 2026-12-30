//! OpenDocument (ISO 26300) for Larder's editors, previews and search
//! (D-072).
//!
//! - [`Package`]: the zip container, read with limits and written back as
//!   the standard requires (an uncompressed `mimetype` first).
//! - [`XmlDocument`]: a part such as `content.xml` as a tree that keeps
//!   every element, attribute, comment and piece of text, so writing it
//!   back loses nothing the editor doesn't know about.

mod element;
mod limits;
pub mod namespace;
mod odf_error;
mod package;
mod xml_document;

pub use element::Attribute;
pub use element::Element;
pub use element::Node;
pub use limits::Limits;
pub use odf_error::OdfError;
pub use package::MANIFEST;
pub use package::Package;
pub use package::PackageEntry;
pub use xml_document::XmlDocument;
pub use xml_document::is_xml_char;
