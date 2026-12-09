//! File contents supplied by a browser page, on the owning VBA thread.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

const READ_ONLY: i32 = 1;
const DIRECTORY: i32 = 16;
const ARCHIVE: i32 = 32;

struct Entry {
    attributes: i32,
    bytes: Vec<u8>,
    modified: f64,
}

pub(super) struct VirtualFileSystem {
    entries: BTreeMap<PathBuf, Entry>,
}

impl VirtualFileSystem {
    #[cfg(not(windows))]
    pub(super) fn new() -> Self {
        Self {
            entries: BTreeMap::from([(
                PathBuf::from("/"),
                Entry {
                    attributes: DIRECTORY,
                    bytes: Vec::new(),
                    modified: 0.0,
                },
            )]),
        }
    }

    fn entry(&self, path: &Path) -> io::Result<&Entry> {
        self.entries
            .get(path)
            .ok_or_else(|| ErrorKind::NotFound.into())
    }

    /// As POSIX: a missing parent (or none, for an empty path) is ENOENT, a file ENOTDIR.
    fn require_parent(&self, path: &Path) -> io::Result<()> {
        match path.parent().map(|parent| self.entry(parent)) {
            Some(Ok(entry)) if entry.attributes & DIRECTORY != 0 => Ok(()),
            Some(Ok(_)) => Err(ErrorKind::NotADirectory.into()),
            _ => Err(ErrorKind::NotFound.into()),
        }
    }

    pub(super) fn is_dir(&self, path: &Path) -> bool {
        self.entry(path)
            .is_ok_and(|entry| entry.attributes & DIRECTORY != 0)
    }

    pub(super) fn exists(&self, path: &Path) -> bool {
        self.entries.contains_key(path)
    }

    pub(super) fn names(&self, directory: &Path) -> io::Result<Vec<OsString>> {
        if self.entry(directory)?.attributes & DIRECTORY == 0 {
            return Err(ErrorKind::NotADirectory.into());
        }
        Ok(self
            .entries
            .keys()
            .filter(|path| path.parent() == Some(directory))
            .filter_map(|path| path.file_name().map(OsString::from))
            .collect())
    }

    pub(super) fn attributes(&self, path: &Path) -> io::Result<i32> {
        Ok(self.entry(path)?.attributes)
    }

    pub(super) fn set_attributes(&mut self, path: &Path, attributes: i32) -> io::Result<()> {
        let entry = self.entries.get_mut(path).ok_or(ErrorKind::NotFound)?;
        entry.attributes = (entry.attributes & DIRECTORY) | attributes;
        Ok(())
    }

    pub(super) fn modified(&self, path: &Path) -> io::Result<f64> {
        Ok(self.entry(path)?.modified)
    }

    pub(super) fn len(&self, path: &Path) -> io::Result<usize> {
        Ok(self.entry(path)?.bytes.len())
    }

    pub(super) fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let entry = self.entry(path)?;
        if entry.attributes & DIRECTORY != 0 {
            return Err(ErrorKind::IsADirectory.into());
        }
        Ok(entry.bytes.clone())
    }

    pub(super) fn open_write(
        &mut self,
        path: &Path,
        truncate: bool,
        modified: f64,
    ) -> io::Result<()> {
        self.require_parent(path)?;
        let entry = self
            .entries
            .entry(path.to_path_buf())
            .or_insert_with(|| Entry {
                attributes: ARCHIVE,
                bytes: Vec::new(),
                modified,
            });
        if entry.attributes & (DIRECTORY | READ_ONLY) != 0 {
            return Err(ErrorKind::PermissionDenied.into());
        }
        if truncate {
            entry.bytes.clear();
            entry.attributes |= ARCHIVE;
            entry.modified = modified;
        }
        Ok(())
    }

    pub(super) fn write(&mut self, path: &Path, bytes: &[u8], modified: f64) -> io::Result<()> {
        self.open_write(path, true, modified)?;
        self.entries
            .get_mut(path)
            .ok_or(ErrorKind::NotFound)?
            .bytes
            .extend_from_slice(bytes);
        Ok(())
    }

    /// Adds bytes to the end of an existing file.
    #[cfg(not(windows))]
    pub(super) fn append(&mut self, path: &Path, bytes: &[u8], modified: f64) -> io::Result<()> {
        let entry = self.entries.get_mut(path).ok_or(ErrorKind::NotFound)?;
        entry.bytes.extend_from_slice(bytes);
        entry.modified = modified;
        Ok(())
    }

    pub(super) fn mkdir(&mut self, path: &Path, modified: f64) -> io::Result<()> {
        if self.exists(path) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        self.require_parent(path)?;
        self.entries.insert(
            path.to_path_buf(),
            Entry {
                attributes: DIRECTORY,
                bytes: Vec::new(),
                modified,
            },
        );
        Ok(())
    }

    pub(super) fn remove_file(&mut self, path: &Path) -> io::Result<()> {
        if self.entry(path)?.attributes & DIRECTORY != 0 {
            return Err(ErrorKind::IsADirectory.into());
        }
        self.entries.remove(path);
        Ok(())
    }

    pub(super) fn rmdir(&mut self, path: &Path) -> io::Result<()> {
        if path == Path::new("/") {
            return Err(ErrorKind::PermissionDenied.into());
        }
        if !self.names(path)?.is_empty() {
            return Err(ErrorKind::DirectoryNotEmpty.into());
        }
        self.entries.remove(path);
        Ok(())
    }

    pub(super) fn rename(&mut self, source: &Path, destination: &Path) -> io::Result<()> {
        self.require_parent(destination)?;
        let source_entry = self.entry(source)?;
        if source == Path::new("/") || destination.starts_with(source) {
            return Err(ErrorKind::InvalidInput.into());
        }
        // Never replace an existing entry: that would orphan a directory's children.
        if destination != source && self.entries.contains_key(destination) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        if source_entry.attributes & DIRECTORY == 0 {
            let entry = self.entries.remove(source).ok_or(ErrorKind::NotFound)?;
            self.entries.insert(destination.to_path_buf(), entry);
        } else {
            let entries: Vec<_> = self
                .entries
                .keys()
                .filter_map(|path| {
                    let suffix = path.strip_prefix(source).ok()?;
                    let new = if suffix.as_os_str().is_empty() {
                        destination.to_path_buf()
                    } else {
                        destination.join(suffix)
                    };
                    Some((path.clone(), new))
                })
                .collect();
            for (old, new) in entries {
                if let Some(entry) = self.entries.remove(&old) {
                    self.entries.insert(new, entry);
                }
            }
        }
        Ok(())
    }

    /// Rename a file over a file (or onto a free name) in one step: every check comes before
    /// the change, so a refused replace leaves both entries as they were.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn replace_file(&mut self, source: &Path, destination: &Path) -> io::Result<()> {
        self.require_parent(destination)?;
        if self.entry(source)?.attributes & DIRECTORY != 0
            || self
                .entries
                .get(destination)
                .is_some_and(|entry| entry.attributes & DIRECTORY != 0)
        {
            return Err(ErrorKind::IsADirectory.into());
        }
        if source != destination {
            let entry = self.entries.remove(source).ok_or(ErrorKind::NotFound)?;
            self.entries.insert(destination.to_path_buf(), entry);
        }
        Ok(())
    }

    #[cfg(not(windows))]
    pub(super) fn snapshot(&self) -> BTreeMap<String, Option<&[u8]>> {
        self.entries
            .iter()
            .filter_map(|(path, entry)| {
                let path = path.strip_prefix("/").ok()?;
                if path.as_os_str().is_empty() {
                    return None;
                }
                let name = format!("C:\\{}", path.to_string_lossy().replace('/', "\\"));
                let bytes = (entry.attributes & DIRECTORY == 0).then_some(entry.bytes.as_slice());
                Some((name, bytes))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> VirtualFileSystem {
        let dir = |_: ()| Entry {
            attributes: DIRECTORY,
            bytes: Vec::new(),
            modified: 0.0,
        };
        let mut fs = VirtualFileSystem {
            entries: BTreeMap::new(),
        };
        fs.entries.insert(PathBuf::from("/"), dir(()));
        fs
    }

    /// The browser's tree reports what a POSIX file system does, since the HAL's error numbers
    /// follow those: a missing parent (or an empty path) is ENOENT, a file as parent ENOTDIR.
    /// MkDir maps the first to 76, as Excel answers vba-library P_MkDir.3 (`MkDir Dr & "\p\q"`)
    /// and P_MkDir.6 (`MkDir ""`).
    #[test]
    fn a_missing_parent_is_not_found() {
        let mut fs = tree();
        fs.write(Path::new("/f"), b"x", 0.0).unwrap();
        let kind = |result: io::Result<()>| result.unwrap_err().kind();
        assert_eq!(kind(fs.mkdir(Path::new("/p/q"), 0.0)), ErrorKind::NotFound);
        assert_eq!(kind(fs.mkdir(Path::new(""), 0.0)), ErrorKind::NotFound);
        assert_eq!(
            kind(fs.write(Path::new("/p/q.txt"), b"x", 0.0)),
            ErrorKind::NotFound
        );
        assert_eq!(
            kind(fs.mkdir(Path::new("/f/q"), 0.0)),
            ErrorKind::NotADirectory
        );
        assert_eq!(
            kind(fs.rename(Path::new("/f"), Path::new("/p/g"))),
            ErrorKind::NotFound
        );
    }

    #[test]
    fn rename_never_replaces_an_existing_entry() {
        let mut fs = tree();
        fs.mkdir(Path::new("/a"), 0.0).unwrap();
        fs.mkdir(Path::new("/b"), 0.0).unwrap();
        fs.write(Path::new("/a/f.txt"), b"x", 0.0).unwrap();
        fs.write(Path::new("/b/g.txt"), b"y", 0.0).unwrap();
        fs.write(Path::new("/c.txt"), b"z", 0.0).unwrap();
        // A directory over a directory, a file over a directory and a file over a file.
        for (from, to) in [("/a", "/b"), ("/c.txt", "/b"), ("/c.txt", "/a/f.txt")] {
            let err = fs.rename(Path::new(from), Path::new(to)).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::AlreadyExists, "{from} -> {to}");
        }
        assert!(fs.exists(Path::new("/a/f.txt")));
        assert!(fs.exists(Path::new("/b/g.txt")));
        assert!(fs.exists(Path::new("/c.txt")));
        fs.rename(Path::new("/c.txt"), Path::new("/d.txt")).unwrap();
        assert!(fs.exists(Path::new("/d.txt")) && !fs.exists(Path::new("/c.txt")));
    }

    /// MoveFileExW's MOVEFILE_REPLACE_EXISTING on the browser's tree: a file takes a file's
    /// place in one step, and a refused replace (a folder on either side, a missing parent)
    /// changes neither entry.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn replace_file_replaces_a_file_or_changes_nothing() {
        let mut fs = tree();
        fs.mkdir(Path::new("/a"), 0.0).unwrap();
        fs.write(Path::new("/a/f.txt"), b"x", 0.0).unwrap();
        fs.write(Path::new("/c.txt"), b"zz", 0.0).unwrap();
        for (from, to, kind) in [
            ("/c.txt", "/a", ErrorKind::IsADirectory),
            ("/a", "/c.txt", ErrorKind::IsADirectory),
            ("/c.txt", "/p/q.txt", ErrorKind::NotFound),
            ("/none.txt", "/c.txt", ErrorKind::NotFound),
        ] {
            let err = fs.replace_file(Path::new(from), Path::new(to)).unwrap_err();
            assert_eq!(err.kind(), kind, "{from} -> {to}");
            assert_eq!(fs.read(Path::new("/c.txt")).unwrap(), b"zz");
            assert_eq!(fs.read(Path::new("/a/f.txt")).unwrap(), b"x");
        }
        fs.replace_file(Path::new("/c.txt"), Path::new("/a/f.txt"))
            .unwrap();
        assert!(!fs.exists(Path::new("/c.txt")));
        assert_eq!(fs.read(Path::new("/a/f.txt")).unwrap(), b"zz");
        fs.replace_file(Path::new("/a/f.txt"), Path::new("/g.txt"))
            .unwrap();
        assert_eq!(fs.read(Path::new("/g.txt")).unwrap(), b"zz");
    }
}
