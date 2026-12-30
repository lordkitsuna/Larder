//! OpenDocument (ISO 26300) for Larder's editors, previews and search
//! (D-072).
//!
//! - [`Package`]: the zip container, read with limits and written back as
//!   the standard requires (an uncompressed `mimetype` first).
//! - [`XmlDocument`]: a part such as `content.xml` as a tree that keeps
//!   every element, attribute, comment and piece of text, so writing it
//!   back loses nothing the editor doesn't know about.
//! - [`TextDocument`]: a `.odt` file opened for editing.
//! - [`Block`]: the body as paragraphs, lists, sections and tables.
//! - [`StyleSheet`]: named and automatic styles resolved to formatting.
//! - [`read_runs`] and [`write_runs`]: a paragraph as runs of plain text
//!   with their spans and links, and back.

mod block;
mod element;
mod limits;
pub mod namespace;
mod odf_error;
mod package;
mod run;
mod style_sheet;
mod style_writer;
mod text_document;
mod xml_document;

pub use block::Block;
pub use block::Container;
pub use block::ContainerKind;
pub use block::MAX_HEADING_LEVEL;
pub use block::Paragraph;
pub use block::is_paragraph;
pub use block::read_blocks;
pub use block::write_blocks;
pub use element::Attribute;
pub use element::Element;
pub use element::Node;
pub use limits::Limits;
pub use odf_error::OdfError;
pub use package::MANIFEST;
pub use package::Package;
pub use package::PackageEntry;
pub use run::Run;
pub use run::TextBudget;
pub use run::Wrapper;
pub use run::normalize;
pub use run::plain_text;
pub use run::read_runs;
pub use run::write_runs;
pub use style_sheet::Align;
pub use style_sheet::ParagraphProperties;
pub use style_sheet::StyleSheet;
pub use style_sheet::TextPosition;
pub use style_sheet::TextProperties;
pub use style_writer::ListKind;
pub use text_document::TextDocument;
pub use xml_document::XmlDocument;
pub use xml_document::is_xml_char;
