//! The attribute store for mapped Windows paths when the host file system cannot keep the bits
//! itself: a Linux file system without user xattrs, and every WASI host. A record per file,
//! named by device, inode and birth time, holds the bits; WASI has no permission bits, so there
//! the record keeps read-only too.
#[cfg(target_os = "linux")]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::UNIX_EPOCH,
};

/// The attribute bits a record may hold: hidden, system and archive, and on WASI read-only.
#[cfg(target_os = "linux")]
const STORED: u8 = 0x26;
#[cfg(target_os = "wasi")]
const STORED: u8 = 0x27;

fn store() -> io::Result<PathBuf> {
    Ok(super::settings_file::settings_path()?.with_file_name("windows-file-attributes"))
}

/// The bits recorded for `path`. With no configuration directory there is no store, so nothing
/// was recorded.
pub(super) fn read(path: &Path) -> io::Result<Option<i32>> {
    match store() {
        Ok(store) => read_from(&store, path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn write(path: &Path, bits: u8) -> io::Result<()> {
    write_to(&store()?, path, bits)
}

/// Drop the record of a file or folder that is about to be removed: WASI reports no birth
/// time, so a later file that reuses the inode would otherwise take over its bits.
#[cfg(target_os = "wasi")]
pub(super) fn record(path: &Path) -> Option<PathBuf> {
    sidecar(&store().ok()?, path).ok()
}

/// Device and inode of `path`.
fn file_id(path: &Path) -> io::Result<(u64, u64)> {
    #[cfg(target_os = "linux")]
    {
        let file = fs::metadata(path)?;
        Ok((file.dev(), file.ino()))
    }
    #[cfg(target_os = "wasi")]
    {
        // std's WASI file metadata keeps device and inode behind an unstable extension trait;
        // wasi-libc's stat reports both.
        let text = path
            .to_str()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let c_path = std::ffi::CString::new(text)?;
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: c_path is NUL-terminated and stat is a live, writable buffer for one stat.
        if unsafe { libc::stat(c_path.as_ptr(), stat.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: stat returned 0, so it filled the buffer.
        let stat = unsafe { stat.assume_init() };
        Ok((stat.st_dev, stat.st_ino))
    }
}

fn sidecar(root: &Path, path: &Path) -> io::Result<PathBuf> {
    let (dev, ino) = file_id(path)?;
    // Device and inode preserve attributes across Name and hard links. Include a
    // birth time where available to distinguish a file after the inode is reused.
    let birth = fs::metadata(path)?
        .created()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |time| time.as_nanos());
    Ok(root.join(format!("{dev:x}-{ino:x}-{birth:x}")))
}

fn read_from(root: &Path, path: &Path) -> io::Result<Option<i32>> {
    match fs::read(sidecar(root, path)?) {
        Ok(bytes) => match bytes.as_slice() {
            [bits] if bits & !STORED == 0 => Ok(Some(i32::from(*bits))),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid Windows file attributes",
            )),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn write_to(root: &Path, path: &Path, bits: u8) -> io::Result<()> {
    static SERIAL: AtomicUsize = AtomicUsize::new(0);
    let destination = sidecar(root, path)?;
    fs::create_dir_all(root)?;
    // WASI has no process id: name the writer by the clock instead.
    #[cfg(target_os = "linux")]
    let writer = u128::from(std::process::id());
    #[cfg(target_os = "wasi")]
    let writer = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let (temporary, mut file) = loop {
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        let temporary = root.join(format!(".attributes-{writer:x}-{serial}.tmp"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(target_os = "linux")]
        options.mode(0o600);
        match options.open(&temporary) {
            Ok(file) => break (temporary, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let result = file.write_all(&[bits]).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| fs::rename(&temporary, destination));
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn attribute_sidecar_survives_rename_and_replaces_an_existing_value() {
        let root = std::env::temp_dir().join(format!("calcvba-sidecar-{}", std::process::id()));
        let store = root.join("store");
        let first = root.join("file.txt");
        let renamed = root.join("renamed.txt");
        fs::create_dir(&root).unwrap();
        fs::write(&first, b"bytes").unwrap();
        assert_eq!(read_from(&store, &first).unwrap(), None);
        write_to(&store, &first, 6).unwrap();
        fs::rename(&first, &renamed).unwrap();
        assert_eq!(read_from(&store, &renamed).unwrap(), Some(6));
        write_to(&store, &renamed, 32).unwrap();
        assert_eq!(read_from(&store, &renamed).unwrap(), Some(32));
        assert_eq!(fs::read(&renamed).unwrap(), b"bytes");
        fs::remove_dir_all(root).unwrap();
    }
}
