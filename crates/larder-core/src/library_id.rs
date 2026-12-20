//! Identity of a library.

use std::fmt;
use std::str::FromStr;

use uuid::Uuid;

/// A library's id: a random UUID, so ids in URLs reveal nothing about other
/// libraries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LibraryId(Uuid);

impl LibraryId {
    /// Wraps a `libraries.id` value.
    pub fn new(id: Uuid) -> Self {
        Self(id)
    }

    /// The raw column value.
    pub fn get(self) -> Uuid {
        self.0
    }
}

impl fmt::Display for LibraryId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.hyphenated().fmt(formatter)
    }
}

impl FromStr for LibraryId {
    type Err = uuid::Error;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Uuid::try_parse(text).map(Self)
    }
}
