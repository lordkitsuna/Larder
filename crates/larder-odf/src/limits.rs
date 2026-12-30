//! How much a document may make Larder read and build.

/// Caps on what reading one document may allocate. Documents come from
/// users, so a small file that unpacks to gigabytes or nests without end
/// is refused rather than followed.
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
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_entries: 10_000,
            max_entry_size: 64 << 20,
            max_total_size: 256 << 20,
            max_depth: 256,
            max_nodes: 4_000_000,
        }
    }
}
