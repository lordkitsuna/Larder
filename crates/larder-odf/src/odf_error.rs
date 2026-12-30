//! Why a package or part can't be read.

/// A package or part that can't be read or written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OdfError {
    /// Not a zip archive, or a damaged one.
    #[error("not a readable zip archive: {0}")]
    Zip(String),
    /// A zip without the OpenDocument `mimetype` entry.
    #[error("not an OpenDocument file")]
    NotOpenDocument,
    /// Protected with a password; its parts can't be read.
    #[error("the document is protected with a password")]
    Encrypted,
    /// Past one of the [`Limits`](crate::Limits).
    #[error("the document is too large: {0}")]
    TooLarge(&'static str),
    /// A part that isn't well-formed XML, or uses something OpenDocument
    /// doesn't allow (a document type declaration, an unknown entity).
    #[error("malformed XML in {part}: {reason}")]
    Xml {
        /// The part's path in the package.
        part: String,
        /// What is wrong, and roughly where.
        reason: String,
    },
    /// A tree or package that can't be written as valid XML or zip: a
    /// name that isn't one, a character XML forbids, `--` in a comment.
    /// The code building it has a bug.
    #[error("can't be written: {0}")]
    Unwritable(String),
    /// A part every document has is missing.
    #[error("the document has no {0}")]
    MissingPart(&'static str),
}
