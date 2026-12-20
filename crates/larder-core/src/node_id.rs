//! Identity of a file or folder.

/// A file's or folder's id, stable across renames and moves (`entries.node_id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(i64);

impl NodeId {
    /// Wraps an `entries.node_id` value.
    pub fn new(id: i64) -> Self {
        Self(id)
    }

    /// The raw column value.
    pub fn get(self) -> i64 {
        self.0
    }
}
