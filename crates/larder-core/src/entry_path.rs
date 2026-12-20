//! Paths inside a library.

use std::fmt;
use std::str::FromStr;

use crate::entry_name::EntryName;
use crate::entry_name::InvalidName;

/// A path from a library's root: `/` is the root, `/Photos/2026` a folder in
/// it. Empty segments are ignored, so `Photos/2026/` means the same.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct EntryPath(Vec<EntryName>);

impl EntryPath {
    /// The root folder.
    pub fn root() -> Self {
        Self::default()
    }

    /// The names from the root down.
    pub fn names(&self) -> &[EntryName] {
        &self.0
    }

    /// Whether this is the root.
    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// The folder containing this entry and the entry's name; `None` for the root.
    pub fn split_last(&self) -> Option<(Self, &EntryName)> {
        let (last, parent) = self.0.split_last()?;
        Some((Self(parent.to_vec()), last))
    }

    /// This path with `name` appended.
    #[must_use]
    pub fn join(&self, name: EntryName) -> Self {
        let mut names = self.0.clone();
        names.push(name);
        Self(names)
    }
}

impl FromStr for EntryPath {
    type Err = InvalidName;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.split('/')
            .filter(|segment| !segment.is_empty())
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map(Self)
    }
}

impl fmt::Display for EntryPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return formatter.write_str("/");
        }
        for name in &self.0 {
            write!(formatter, "/{name}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_display() {
        let path: EntryPath = "Photos//2026/".parse().unwrap();
        assert_eq!(path.to_string(), "/Photos/2026");
        assert_eq!("/".parse::<EntryPath>().unwrap(), EntryPath::root());
        assert_eq!("".parse::<EntryPath>().unwrap().to_string(), "/");
        assert_eq!("/a/../b".parse::<EntryPath>(), Err(InvalidName::Dots));
    }

    #[test]
    fn split_and_join() {
        let path: EntryPath = "/a/b".parse().unwrap();
        let (parent, name) = path.split_last().unwrap();
        assert_eq!((parent.to_string().as_str(), name.as_str()), ("/a", "b"));
        assert_eq!(parent.join(name.clone()), path);
        assert!(
            EntryPath::root().split_last().is_none(),
            "the root has no parent"
        );
    }
}
