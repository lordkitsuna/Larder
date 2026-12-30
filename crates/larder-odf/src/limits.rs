//! How much a document may make Larder read and build.

/// Caps on what reading one document may allocate. Documents come from
/// users, so a small file that unpacks to gigabytes or nests without end
/// is refused rather than followed.
/// The largest a document is, as stored (zipped), for Larder to show or
/// edit it: the editor saves nothing larger (D-082).
pub const MAX_DOCUMENT_BYTES: usize = 32 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Entries in the zip.
    pub max_entries: usize,
    /// Unpacked bytes of one entry.
    pub max_entry_size: u64,
    /// Unpacked bytes of all entries together.
    pub max_total_size: u64,
    /// Depth of nested XML elements.
    pub max_depth: usize,
    /// XML nodes (elements, text, comments) in one part.
    pub max_nodes: usize,
    /// What a text document's paragraphs may read as, all together:
    /// characters, plus a share for each run and each span around it.
    /// One `text:s` can stand for any number of spaces, so this caps what
    /// the XML limits can't.
    pub max_text: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_entries: 10_000,
            max_entry_size: 64 << 20,
            max_total_size: 256 << 20,
            max_depth: 256,
            max_nodes: 4_000_000,
            max_text: 16_000_000,
        }
    }
}
