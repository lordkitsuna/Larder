//! Namespace names of the OpenDocument vocabularies.
//!
//! Elements are matched by these, never by prefix: a document may bind any
//! prefix to them.

/// `office:` document structure.
pub const OFFICE: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
/// `style:` styles and their properties.
pub const STYLE: &str = "urn:oasis:names:tc:opendocument:xmlns:style:1.0";
/// `text:` paragraphs, headings, lists, spans, links.
pub const TEXT: &str = "urn:oasis:names:tc:opendocument:xmlns:text:1.0";
/// `table:` tables and spreadsheets.
pub const TABLE: &str = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";
/// `draw:` frames, pictures, shapes.
pub const DRAW: &str = "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0";
/// `fo:` formatting properties borrowed from XSL-FO.
pub const FO: &str = "urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0";
/// `presentation:` slides' placeholders, classes and transitions.
pub const PRESENTATION: &str = "urn:oasis:names:tc:opendocument:xmlns:presentation:1.0";

/// `svg:` sizes and positions borrowed from SVG.
pub const SVG: &str = "urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0";
/// `number:` number and date formats.
pub const NUMBER: &str = "urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0";
/// `meta:` document metadata.
pub const META: &str = "urn:oasis:names:tc:opendocument:xmlns:meta:1.0";
/// `manifest:` the package manifest.
pub const MANIFEST: &str = "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0";
/// `xlink:` link targets.
pub const XLINK: &str = "http://www.w3.org/1999/xlink";
/// `dc:` Dublin Core metadata.
pub const DC: &str = "http://purl.org/dc/elements/1.1/";
/// The `xml:` prefix, bound in every document.
pub const XML: &str = "http://www.w3.org/XML/1998/namespace";
/// Namespace declarations (`xmlns`, `xmlns:p`).
pub const XMLNS: &str = "http://www.w3.org/2000/xmlns/";
/// `calcext:` LibreOffice's extensions to spreadsheets: a cell's
/// value type again, with `error` among them.
pub const CALCEXT: &str = "urn:org:documentfoundation:names:experimental:calc:xmlns:calcext:1.0";

/// The settings namespace (`config:`), of `settings.xml`.
pub const CONFIG: &str = "urn:oasis:names:tc:opendocument:xmlns:config:1.0";
