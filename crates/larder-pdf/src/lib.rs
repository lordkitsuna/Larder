//! The text of PDF files, for content search (D-094). Server-only.
//!
//! - [`pdf_text`]: a file's words, page by page, read within
//!   [`PdfLimits`].
//!
//! hayro-syntax parses the file. It limits nesting and reference chains,
//! but not the size of the streams it decodes while opening the file, so
//! the server runs this in a process of its own with a memory limit.

mod encoding;
mod font;
mod pdf_error;
mod pdf_text;

pub use pdf_error::PdfError;
pub use pdf_text::PdfLimits;
pub use pdf_text::pdf_text;
