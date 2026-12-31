//! Why a PDF file's text can't be read.

/// A PDF file that can't be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PdfError {
    /// Not a PDF, or too damaged to read.
    #[error("not a PDF file, or too damaged to read")]
    Invalid,
    /// Encrypted with a password.
    #[error("protected with a password")]
    Password,
    /// Encrypted in a way not supported.
    #[error("encrypted in a way not supported")]
    Encryption,
}
