use std::collections::BTreeMap;

/// The contents of every file in one revision of a repository.
///
/// Paths are relative to the repository root and always use `/` as the
/// separator, such as `net/src/lib.rs`, regardless of platform.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Revision {
    files: BTreeMap<String, Vec<u8>>,
}

impl Revision {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a file, replacing any existing file at the same path.
    pub fn insert(&mut self, path: impl Into<String>, contents: impl Into<Vec<u8>>) {
        self.files.insert(path.into(), contents.into());
    }

    pub fn get(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(Vec::as_slice)
    }

    /// Iterate over all files, sorted by path.
    pub fn files(&self) -> impl Iterator<Item = (&str, &[u8])> {
        self.files.iter().map(|(p, c)| (p.as_str(), c.as_slice()))
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

impl<P: Into<String>, C: Into<Vec<u8>>> FromIterator<(P, C)> for Revision {
    fn from_iter<I: IntoIterator<Item = (P, C)>>(iter: I) -> Self {
        let mut revision = Revision::new();
        for (path, contents) in iter {
            revision.insert(path, contents);
        }
        revision
    }
}
