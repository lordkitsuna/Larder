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
//! - [`Editor`]: the editing operations, with undo.
//! - [`render_html`]: a document as HTML, every value from it checked.
//! - [`StyleSheet`]: named and automatic styles resolved to formatting.
//! - [`read_runs`] and [`write_runs`]: a paragraph as runs of plain text
//!   with their spans and links, and back.

mod automatic_styles;
mod block;
mod data_style;
mod editor;
mod element;
mod html;
mod limits;
pub mod namespace;
mod numbers;
mod odf_error;
mod ooxml;
mod package;
mod paste;
mod picture;
mod run;
mod search_text;
mod settings;
mod sheet;
mod sheets;
mod slides;
mod spreadsheet;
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
pub use data_style::Compare;
pub use data_style::Condition;
pub use data_style::DataStyles;
pub use data_style::Denominator;
pub use data_style::FormatKind;
pub use data_style::FormatMap;
pub use data_style::FormatPart;
pub use data_style::MAX_FORMAT_MAPS;
pub use data_style::MAX_FORMAT_PARTS;
pub use data_style::NumberFormat;
pub use data_style::NumberPart;
pub use editor::ChangeKind;
pub use editor::Editor;
pub use editor::History;
pub use editor::InsertedPicture;
pub use editor::MAX_DOCX_XML;
pub use editor::MAX_MARKDOWN;
pub use editor::MAX_PICTURE_BYTES;
pub use editor::MAX_TABLE_SIDE;
pub use editor::MAX_WEB_PAGE;
pub use editor::ParagraphKind;
pub use editor::PictureRefused;
pub use editor::Position;
pub use editor::Selection;
pub use editor::TableChange;
pub use element::Attribute;
pub use element::Element;
pub use element::Node;
pub use html::MAX_HTML;
pub use html::MAX_SPAN_AREA;
pub use html::PictureLinks;
pub use html::is_safe_link;
pub use html::render_html;
pub use html::render_html_with;
pub use html::render_paragraph;
pub use limits::Limits;
pub use limits::MAX_DOCUMENT_BYTES;
pub use odf_error::OdfError;
pub use ooxml::office_picture_source;
pub use package::MANIFEST;
pub use package::Package;
pub use package::PackageEntry;
pub use paste::MAX_PASTE_DEPTH;
pub use paste::MAX_PASTED_BYTES;
pub use paste::MAX_PASTED_PARAGRAPHS;
pub use paste::PasteNode;
pub use paste::PastedList;
pub use paste::PastedParagraph;
pub use paste::PastedRun;
pub use paste::pasted_paragraphs;
pub use picture::PictureSize;
pub use picture::is_picture_part;
pub use picture::picture_extension;
pub use picture::picture_size;
pub use picture::picture_type;
pub use run::Run;
pub use run::TextBudget;
pub use run::Wrapper;
pub use run::normalize;
pub use run::plain_text;
pub use run::read_runs;
pub use run::write_runs;
pub use search_text::OfficeFormat;
pub use search_text::office_text;
pub use settings::Frozen;
pub use sheet::Band;
pub use sheet::Cell;
pub use sheet::CellRange;
pub use sheet::CellValue;
pub use sheet::MAX_CELL_TEXT;
pub use sheet::MAX_COLUMNS;
pub use sheet::MAX_MERGES_LISTED;
pub use sheet::MAX_RESTYLED_BYTES;
pub use sheet::MAX_RESTYLED_RUNS;
pub use sheet::MAX_ROWS;
pub use sheet::Sheet;
pub use sheet::SheetError;
pub use sheet::Span;
pub use sheets::MAX_SHEET_CELLS;
pub use sheets::MAX_SHEET_COLUMNS;
pub use sheets::MAX_SHEET_ROWS;
pub use sheets::SheetFormat;
pub use sheets::spreadsheet_html;
pub use slides::MAX_SHAPES;
pub use slides::MAX_SLIDES;
pub use slides::SlideFormat;
pub use slides::slides_html;
pub use spreadsheet::MAX_SHEET_NAME;
pub use spreadsheet::MAX_SPREADSHEET_SHEETS;
pub use spreadsheet::Spreadsheet;
pub use style_sheet::Align;
pub use style_sheet::Borders;
pub use style_sheet::CellFormat;
pub use style_sheet::CellProperties;
pub use style_sheet::ParagraphProperties;
pub use style_sheet::RowHeight;
pub use style_sheet::StyleSheet;
pub use style_sheet::TextPosition;
pub use style_sheet::TextProperties;
pub use style_sheet::VerticalAlign;
pub use style_writer::ListKind;
pub use text_document::PageLayout;
pub use text_document::TextDocument;
pub use text_document::list_markers;
pub use xml_document::XmlDocument;
pub use xml_document::is_xml_char;
