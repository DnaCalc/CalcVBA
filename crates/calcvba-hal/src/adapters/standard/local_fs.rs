use super::{
    disk_names::{whole_name, whole_path},
    virtual_fs::VirtualFileSystem,
};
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
    pub(super) short_names: Rc<RefCell<super::windows_paths::ShortNameCache>>,
}

/// How a file is opened for writing.
#[cfg(not(windows))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Opening {
    /// It must not exist yet.
    New,
    /// Emptied, or created when it does not exist and `create` allows it.
    Start { create: bool },
    /// Added to.
    End { create: bool },
}

/// A file that takes bytes at its end.
#[cfg(not(windows))]
pub(super) enum WriteStream {
    Host(fs::File),
    Virtual(Rc<RefCell<VirtualFileSystem>>, PathBuf),
}

#[cfg(not(windows))]
impl WriteStream {
    /// This process's standard output or standard error.
    pub(super) fn standard(error: bool) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::fd::AsFd;
            let owned = if error {
                io::stderr().as_fd().try_clone_to_owned()
            } else {
                io::Write::flush(&mut io::stdout())?;
                io::stdout().as_fd().try_clone_to_owned()
            };
            owned.map(|owned| Self::Host(owned.into()))
        }
        #[cfg(not(unix))]
        {
            let _ = error;
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    pub(super) fn write(&mut self, bytes: &[u8], modified: f64) -> io::Result<()> {
        match self {
            Self::Host(file) => io::Write::write_all(file, bytes),
            Self::Virtual(tree, path) => tree.borrow_mut().append(path, bytes, modified),
        }
    }

    pub(super) fn is_empty(&self) -> io::Result<bool> {
        Ok(match self {
            Self::Host(file) => file.metadata()?.len() == 0,
            Self::Virtual(tree, path) => tree.borrow().len(path)? == 0,
        })
    }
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
        fs::canonicalize(path).map(whole_path)
    }

    pub(super) fn names(&self, path: &Path) -> io::Result<Vec<OsString>> {
        if let Some(tree) = &self.virtual_tree {
            return tree.borrow().names(path);
        }
        fs::read_dir(path)?
            .map(|entry| entry.map(|entry| whole_name(path, entry.file_name())))
            .collect()
    }

    pub(super) fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        if let Some(tree) = &self.virtual_tree {
            return tree.borrow().read(path);
        }
        fs::read(path)
    }

    /// Opens `path` to be read and written, created when it does not exist. The virtual tree
    /// has no open files, so there the answer is `None`.
    pub(super) fn open_write(
        &self,
        path: &Path,
        truncate: bool,
        modified: f64,
    ) -> io::Result<Option<fs::File>> {
        if let Some(tree) = &self.virtual_tree {
            tree.borrow_mut().open_write(path, truncate, modified)?;
            return Ok(None);
        }
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(truncate)
            .open(path)
            .map(Some)
    }

    pub(super) fn write(&self, path: &Path, bytes: &[u8], modified: f64) -> io::Result<()> {
        if let Some(tree) = &self.virtual_tree {
            return tree.borrow_mut().write(path, bytes, modified);
        }
        fs::write(path, bytes)
    }

    /// Opens the file `path` to be written from its start or its end.
    #[cfg(not(windows))]
    pub(super) fn open_stream(
        &self,
        path: &Path,
        opening: Opening,
        modified: f64,
    ) -> io::Result<WriteStream> {
        let (create, truncate) = match opening {
            Opening::New => (true, true),
            Opening::Start { create } => (create, true),
            Opening::End { create } => (create, false),
        };
        if let Some(tree) = &self.virtual_tree {
            let mut entries = tree.borrow_mut();
            let exists = entries.exists(path);
            if exists && opening == Opening::New {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            if !exists && !create {
                return Err(io::ErrorKind::NotFound.into());
            }
            entries.open_write(path, truncate, modified)?;
            return Ok(WriteStream::Virtual(tree.clone(), path.to_path_buf()));
        }
        let mut options = OpenOptions::new();
        if opening == Opening::New {
            options.create_new(true);
        } else {
            options.create(create);
        }
        options
            .write(true)
            .truncate(truncate && opening != Opening::New)
            .append(!truncate)
            .open(path)
            .map(WriteStream::Host)
    }

    /// Whether `path` itself is a link. The virtual tree has none.
    #[cfg(not(windows))]
    pub(super) fn is_link(&self, path: &Path) -> bool {
        !self.is_virtual()
            && fs::symlink_metadata(path).is_ok_and(|entry| entry.file_type().is_symlink())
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
