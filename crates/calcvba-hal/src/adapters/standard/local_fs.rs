use super::virtual_fs::VirtualFileSystem;
use std::{
    cell::RefCell,
    ffi::OsString,
    fs::{self, OpenOptions},
    io,
    path::{Path, PathBuf},
    rc::Rc,
};

#[derive(Clone, Default)]
pub(super) struct LocalFileSystem {
    pub(super) virtual_tree: Option<Rc<RefCell<VirtualFileSystem>>>,
}

impl LocalFileSystem {
    pub(super) fn is_virtual(&self) -> bool {
        self.virtual_tree.is_some()
    }

    pub(super) fn exists(&self, path: &Path) -> bool {
        self.virtual_tree
            .as_ref()
            .map_or_else(|| path.exists(), |tree| tree.borrow().exists(path))
    }

    pub(super) fn entry_exists(&self, path: &Path) -> bool {
        self.virtual_tree.as_ref().map_or_else(
            || fs::symlink_metadata(path).is_ok(),
            |tree| tree.borrow().exists(path),
        )
    }

    pub(super) fn entry_is_dir(&self, path: &Path) -> io::Result<bool> {
        if let Some(tree) = &self.virtual_tree {
            return Ok(tree.borrow().is_dir(path));
        }
        Ok(fs::symlink_metadata(path)?.is_dir())
    }

    pub(super) fn is_dir(&self, path: &Path) -> bool {
        self.virtual_tree
            .as_ref()
            .map_or_else(|| path.is_dir(), |tree| tree.borrow().is_dir(path))
    }

    pub(super) fn is_file(&self, path: &Path) -> bool {
        self.virtual_tree.as_ref().map_or_else(
            || path.is_file(),
            |tree| {
                let tree = tree.borrow();
                tree.exists(path) && !tree.is_dir(path)
            },
        )
    }

    pub(super) fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        if self.is_virtual() {
            if self.exists(path) {
                return Ok(path.to_path_buf());
            }
            return Err(io::ErrorKind::NotFound.into());
        }
        fs::canonicalize(path)
    }

    pub(super) fn names(&self, path: &Path) -> io::Result<Vec<OsString>> {
        if let Some(tree) = &self.virtual_tree {
            return tree.borrow().names(path);
        }
        fs::read_dir(path)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect()
    }

    pub(super) fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        if let Some(tree) = &self.virtual_tree {
            return tree.borrow().read(path);
        }
        fs::read(path)
    }

    pub(super) fn open_write(&self, path: &Path, truncate: bool, modified: f64) -> io::Result<()> {
        if let Some(tree) = &self.virtual_tree {
            return tree.borrow_mut().open_write(path, truncate, modified);
        }
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(truncate)
            .open(path)?;
        Ok(())
    }

    pub(super) fn write(&self, path: &Path, bytes: &[u8], modified: f64) -> io::Result<()> {
        if let Some(tree) = &self.virtual_tree {
            return tree.borrow_mut().write(path, bytes, modified);
        }
        fs::write(path, bytes)
    }

    pub(super) fn mkdir(&self, path: &Path, modified: f64) -> io::Result<()> {
        if let Some(tree) = &self.virtual_tree {
            return tree.borrow_mut().mkdir(path, modified);
        }
        fs::create_dir(path)
    }

    pub(super) fn rmdir(&self, path: &Path) -> io::Result<()> {
        if let Some(tree) = &self.virtual_tree {
            return tree.borrow_mut().rmdir(path);
        }
        #[cfg(target_os = "wasi")]
        let record = super::windows_attributes::record(path);
        fs::remove_dir(path)?;
        #[cfg(target_os = "wasi")]
        if let Some(record) = record {
            let _ = fs::remove_file(record);
        }
        Ok(())
    }

    pub(super) fn remove_file(&self, path: &Path) -> io::Result<()> {
        if let Some(tree) = &self.virtual_tree {
            return tree.borrow_mut().remove_file(path);
        }
        #[cfg(target_os = "wasi")]
        let record = super::windows_attributes::record(path);
        #[cfg(windows)]
        remove_file_with_retry(path)?;
        #[cfg(not(windows))]
        fs::remove_file(path)?;
        #[cfg(target_os = "wasi")]
        if let Some(record) = record {
            let _ = fs::remove_file(record);
        }
        Ok(())
    }

    pub(super) fn copy(&self, source: &Path, destination: &Path, modified: f64) -> io::Result<()> {
        if self.is_virtual() {
            return self.write(destination, &self.read(source)?, modified);
        }
        fs::copy(source, destination).map(|_| ())
    }

    pub(super) fn rename(&self, source: &Path, destination: &Path) -> io::Result<()> {
        if let Some(tree) = &self.virtual_tree {
            return tree.borrow_mut().rename(source, destination);
        }
        fs::rename(source, destination)
    }

    /// Rename a file over an existing file in one step: POSIX rename replaces the destination
    /// atomically, so a rename that fails (EXDEV across mounts, EACCES) leaves it in place.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn replace_file(&self, source: &Path, destination: &Path) -> io::Result<()> {
        if let Some(tree) = &self.virtual_tree {
            return tree.borrow_mut().replace_file(source, destination);
        }
        fs::rename(source, destination)
    }

    pub(super) fn len(&self, path: &Path, mapped: bool) -> io::Result<u64> {
        if let Some(tree) = &self.virtual_tree {
            return tree.borrow().len(path).map(|len| len as u64);
        }
        let metadata = fs::metadata(path)?;
        Ok(if mapped && metadata.is_dir() {
            0
        } else {
            metadata.len()
        })
    }
}

#[cfg(target_os = "windows")]
fn remove_file_with_retry(host_path: &Path) -> std::io::Result<()> {
    const MAX_ATTEMPTS: usize = 8;
    const RETRY_DELAY_MS: u64 = 25;

    let mut last_err = None;
    for attempt in 0..MAX_ATTEMPTS {
        match fs::remove_file(host_path) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                last_err = Some(err);
                if attempt + 1 < MAX_ATTEMPTS {
                    std::thread::sleep(std::time::Duration::from_millis(RETRY_DELAY_MS));
                    continue;
                }
            }
            Err(err) => return Err(err),
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("remove_file retry loop exhausted")))
}
