//! File storage for native VBA settings.
use super::process::{SettingEntry, SettingsState};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

pub(super) fn settings_path() -> io::Result<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".config"))
        });
    config
        .map(|dir| dir.join("calcvba/settings"))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "no XDG_CONFIG_HOME or HOME for VBA settings",
            )
        })
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn lock(path: &Path, write: bool) -> io::Result<Option<File>> {
    let lock_path = path.with_extension("lock");
    let lock = if write {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(lock_path)?
    } else {
        match File::open(lock_path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
    };
    if write {
        lock.lock()?;
    } else {
        lock.lock_shared()?;
    }
    Ok(Some(lock))
}

#[cfg(any(target_os = "wasi", test))]
pub(super) struct WasiSettingsLock(PathBuf);

#[cfg(any(target_os = "wasi", test))]
impl Drop for WasiSettingsLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(target_os = "wasi")]
pub(super) fn lock(path: &Path, write: bool) -> io::Result<Option<WasiSettingsLock>> {
    write.then(|| lock_wasi_writer(path)).transpose()
}

#[cfg(any(target_os = "wasi", test))]
fn lock_wasi_writer(path: &Path) -> io::Result<WasiSettingsLock> {
    use std::time::{Duration, Instant};

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let marker = path.with_extension("wasi.lock");
    let started = Instant::now();
    loop {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&marker)
        {
            Ok(_) => return Ok(WasiSettingsLock(marker)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if started.elapsed() >= Duration::from_secs(5) {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "VBA settings writer is busy",
                    ));
                }
                std::thread::sleep(Duration::from_millis(4));
            }
            Err(error) => return Err(error),
        }
    }
}

type Row = ((String, String, String), SettingEntry);

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum StoredSettings {
    Tree(SettingsState),
    Flat(Vec<Row>),
}

pub(super) fn read(path: &Path) -> io::Result<SettingsState> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(SettingsState::default());
        }
        Err(error) => return Err(error),
    };
    let stored = serde_json::from_reader(std::io::BufReader::new(file))?;
    match stored {
        StoredSettings::Tree(state) => Ok(state.refolded()),
        StoredSettings::Flat(rows) => {
            let mut state = SettingsState::default();
            for ((app, section, name), entry) in rows {
                state.next_seq = state.next_seq.max(entry.seq);
                state.create_section(app, &section).insert(name, entry);
            }
            Ok(state.refolded())
        }
    }
}

pub(super) fn write(path: &Path, state: &SettingsState) -> io::Result<()> {
    static ID: AtomicUsize = AtomicUsize::new(0);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let writer = std::process::id();
    #[cfg(target_os = "wasi")]
    let writer = {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    };
    let (temporary, file) = loop {
        let serial = ID.fetch_add(1, Ordering::Relaxed);
        let name = format!("settings.{writer}.{serial}.tmp");
        let temporary = path.with_file_name(name);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        options.mode(0o600);
        match options.open(&temporary) {
            Ok(file) => break (temporary, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    };
    let result = (|| {
        let mut output = io::BufWriter::new(file);
        serde_json::to_writer(&mut output, state)?;
        output.flush()?;
        output.get_ref().sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn wasi_writers_serialize_read_modify_write() {
        let root =
            std::env::temp_dir().join(format!("calcvba-wasi-settings-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = root.join("counter");
        fs::write(&path, [0]).unwrap();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..10 {
                        let _lock = lock_wasi_writer(&path).unwrap();
                        let count = fs::read(&path).unwrap()[0];
                        std::thread::yield_now();
                        fs::write(&path, [count + 1]).unwrap();
                    }
                });
            }
        });
        assert_eq!(fs::read(&path).unwrap(), [40]);
        assert!(!path.with_extension("wasi.lock").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
