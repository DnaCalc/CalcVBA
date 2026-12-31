//! Project-local Windows drive and directory state for host-backed file operations.
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
    time::SystemTime,
};

use crate::{
    error::{HalError, HalResult},
    model::{CapabilityId, HostPolicy, WindowsMountAccess},
};

use super::StandardHostServices;

#[derive(Debug)]
pub(super) struct WindowsPaths {
    drive: char,
    directories: BTreeMap<char, (char, PathBuf)>,
}

impl Default for WindowsPaths {
    fn default() -> Self {
        Self {
            drive: 'C',
            directories: BTreeMap::new(),
        }
    }
}

impl WindowsPaths {
    fn current_directory(&self, drive: char) -> &Path {
        self.directories
            .get(&drive)
            .map(|(_, path)| path.as_path())
            .unwrap_or(Path::new(""))
    }

    fn resolve(
        &self,
        policy: &HostPolicy,
        text: &str,
        write: bool,
        files: &super::local_fs::LocalFileSystem,
    ) -> io::Result<(Option<char>, PathBuf, PathBuf)> {
        let normalized = text.replace('\\', "/");
        let (drive, share, path) = if let Some(unc) = normalized.strip_prefix("//") {
            let mut parts = unc.splitn(3, '/');
            let server = parts.next().unwrap_or_default();
            let share = parts.next().unwrap_or_default();
            let key = (server.to_lowercase(), share.to_lowercase());
            // An unmapped share is a server this host cannot reach.
            let root = policy.windows_unc_roots.get(&key).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::HostUnreachable,
                    format!("UNC share {server}/{share} is unmapped"),
                )
            })?;
            if write && policy.windows_unc_read_only.contains(&key) {
                return Err(io::Error::new(
                    io::ErrorKind::ReadOnlyFilesystem,
                    "Windows mount is read-only",
                ));
            }
            (None, Some(root), parts.next().unwrap_or_default())
        } else {
            let (drive, path) = match normalized.as_bytes() {
                [letter, b':', ..] if letter.is_ascii_alphabetic() => {
                    ((*letter as char).to_ascii_uppercase(), &normalized[2..])
                }
                _ => (self.drive, normalized.as_str()),
            };
            (Some(drive), None, path)
        };
        let mut segments: Vec<String> = if let Some(drive) = drive
            && !path.starts_with('/')
        {
            self.current_directory(drive)
                .iter()
                .map(|part| part.to_string_lossy().into_owned())
                .collect()
        } else {
            Vec::new()
        };
        for part in path.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    segments.pop();
                }
                part => {
                    let name = if part.contains(['*', '?']) {
                        part
                    } else {
                        part.trim_end_matches([' ', '.'])
                    };
                    if name.is_empty() || name.contains(['<', '>', ':', '"', '|', '\0']) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "invalid Windows path",
                        ));
                    }
                    segments.push(name.into());
                }
            }
        }

        let mount =
            drive.and_then(|drive| {
                policy
                    .windows_drive_mounts
                    .iter()
                    .filter(|mount| mount.drive == drive && mount.prefix.len() <= segments.len())
                    .filter(|mount| {
                        mount.prefix.iter().zip(&segments).all(|(prefix, segment)| {
                            prefix.to_lowercase() == segment.to_lowercase()
                        })
                    })
                    .max_by_key(|mount| mount.prefix.len())
            });
        let (root, prefix) = if let Some(mount) = mount {
            if write && mount.access == WindowsMountAccess::Read {
                return Err(io::Error::new(
                    io::ErrorKind::ReadOnlyFilesystem,
                    "Windows mount is read-only",
                ));
            }
            (mapped_root(&mount.root, files)?, mount.prefix.as_slice())
        } else if let Some(share) = share {
            (mapped_root(share, files)?, &[][..])
        } else {
            (
                resolve_root(
                    &policy.windows_drive_roots,
                    drive.expect("drive path has a drive"),
                    files,
                )?,
                &[][..],
            )
        };
        let mut absolute = root.clone();
        let relative = prefix.iter().chain(&segments[prefix.len()..]).collect();
        let last_segment = segments.len().saturating_sub(1);
        for (index, name) in segments.into_iter().enumerate().skip(prefix.len()) {
            if name.contains(['*', '?']) {
                if index != last_segment {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "wildcards are only supported in the mapped file name",
                    ));
                }
                absolute.push(&name);
                continue;
            }
            let name = matching_entry(&absolute, &name, files)?;
            absolute.push(&name);
            // WASI resolves files through its preopened capabilities. Rust's
            // canonicalize is unavailable there.
            if cfg!(target_os = "wasi") {
                continue;
            }
            match files.canonicalize(&absolute) {
                Ok(path) if !path.starts_with(&root) => {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "path leaves the mapped drive",
                    ));
                }
                Err(error)
                    if error.kind() != io::ErrorKind::NotFound || files.entry_exists(&absolute) =>
                {
                    return Err(error);
                }
                _ => {}
            }
        }
        Ok((drive, absolute, relative))
    }
}

pub(super) fn mapped_root(
    path: &Path,
    files: &super::local_fs::LocalFileSystem,
) -> io::Result<PathBuf> {
    if cfg!(target_os = "wasi") {
        let metadata = fs::metadata(path)?;
        if metadata.is_dir() {
            return Ok(path.to_owned());
        }
        return Err(io::Error::from(io::ErrorKind::NotADirectory));
    }
    files.canonicalize(path)
}

fn resolve_root(
    roots: &BTreeMap<char, PathBuf>,
    drive: char,
    files: &super::local_fs::LocalFileSystem,
) -> io::Result<PathBuf> {
    let root = roots.get(&drive).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("drive {drive}: is unmapped"),
        )
    })?;
    mapped_root(root, files)
}

pub(super) fn matching_entry(
    directory: &Path,
    name: &str,
    files: &super::local_fs::LocalFileSystem,
) -> io::Result<std::ffi::OsString> {
    let names = match files.names(directory) {
        Ok(names) => names,
        // A host that cannot list a folder (Node's WASI on Windows) finds the name itself.
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory | io::ErrorKind::Unsupported
            ) =>
        {
            return Ok(name.into());
        }
        Err(error) => return Err(error),
    };
    let folded = super::disk_names::whole_text(name).to_lowercase();
    let mut existing: Option<std::ffi::OsString> = None;
    for candidate in &names {
        if candidate.to_string_lossy().to_lowercase() == folded {
            if let Some(first) = existing {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("both {:?} and {:?} match {name:?}", first, candidate),
                ));
            }
            existing = Some(candidate.clone());
        }
    }
    if existing.is_none() && name.contains('~') {
        // Windows opens an entry by its 8.3 name too (Win32 reference, Naming Files).
        let aliases = files.short_aliases(directory, &names);
        existing = aliases.iter().find_map(|(candidate, entry)| {
            entry
                .name
                .eq_ignore_ascii_case(name)
                .then(|| candidate.clone())
        });
    }
    Ok(existing.unwrap_or_else(|| name.into()))
}

/// The 8.3 name Windows keeps for an entry beside its long name.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ShortName {
    /// The name is an 8.3 name as it stands, in any letter case: Windows keeps no other.
    Same,
    Generated(String),
    /// The published rules do not give Windows' answer.
    Unknown,
}

/// The 8.3 name Windows generates for a noncolliding long name. Start with the
/// first six characters of the base and three of the extension, add `~1`, and
/// use uppercase. The Windows capture (Decl5Safe) also strips leading dots
/// and accented e, and uses underscores for plus, comma, equals and brackets.
/// `Some(None)` means the name already fits 8.3. Short bases and other
/// transformations outside the measured rules yield `None`.
pub(super) fn generated_short_name(name: &str) -> Option<Option<String>> {
    const PUNCTUATION: &str = "!#$%&'()-@^_`{}~";
    let short = |c: char| c.is_ascii_alphanumeric() || PUNCTUATION.contains(c);
    let known =
        |c: char| short(c) || matches!(c, ' ' | '.' | '+' | ',' | '=' | '[' | ']' | 'é' | 'É');
    let without_dots = name.trim_start_matches('.');
    if without_dots.is_empty() || name.ends_with(['.', ' ']) || !name.chars().all(known) {
        return None;
    }
    let (base, extension) = without_dots.rsplit_once('.').unwrap_or((without_dots, ""));
    if name == without_dots
        && base.len() <= 8
        && extension.len() <= 3
        && base.chars().chain(extension.chars()).all(short)
    {
        return Some(None);
    }
    let kept = |text: &str, count: usize| -> String {
        text.chars()
            .filter_map(|c| match c {
                ' ' | '.' | 'é' | 'É' => None,
                '+' | ',' | '=' | '[' | ']' => Some('_'),
                c => Some(c.to_ascii_uppercase()),
            })
            .take(count)
            .collect()
    };
    let base = kept(base, 6);
    if base.len() < 3 {
        return None;
    }
    let extension = kept(extension, 3);
    let period = if extension.is_empty() { "" } else { "." };
    Some(Some(format!("{base}~1{period}{extension}")))
}

type Birth = (SystemTime, u64);

pub(super) struct ShortAlias {
    name: String,
    birth: Option<Birth>,
}

type ShortAliases = BTreeMap<OsString, ShortAlias>;

#[derive(Default)]
struct DirectoryAliases {
    modified: Option<SystemTime>,
    entries: Rc<ShortAliases>,
}

#[derive(Default)]
pub(super) struct ShortNameCache(BTreeMap<PathBuf, DirectoryAliases>);

impl super::local_fs::LocalFileSystem {
    /// Number aliases in creation order. Keep the assigned aliases of surviving
    /// entries when the folder changes, so a deleted alias can be reused without
    /// renumbering its neighbors (ShortAliases, Excel 16.0.20625).
    pub(super) fn short_aliases(&self, folder: &Path, names: &[OsString]) -> Rc<ShortAliases> {
        let modified = (!self.is_virtual())
            .then(|| fs::metadata(folder).and_then(|meta| meta.modified()).ok())
            .flatten();
        let mut cache = self.short_names.borrow_mut();
        let cached = cache.0.entry(folder.to_owned()).or_default();
        if modified.is_some() && cached.modified == modified {
            return Rc::clone(&cached.entries);
        }
        let mut reserved: BTreeSet<_> = names
            .iter()
            .map(|name| name.to_string_lossy().to_ascii_uppercase())
            .collect();
        let mut entries = BTreeMap::new();
        let mut pending = Vec::new();
        let mut candidates = BTreeMap::new();
        for name in names {
            let Some(Some(seed)) = generated_short_name(&name.to_string_lossy()) else {
                continue;
            };
            *candidates.entry(seed.clone()).or_insert(0usize) += 1;
            let path = folder.join(name);
            let birth = (!self.is_virtual()).then(|| entry_birth(&path)).flatten();
            if let Some(alias) = cached.entries.get(name)
                && alias.birth == birth
                && reserved.insert(alias.name.clone())
            {
                entries.insert(
                    name.clone(),
                    ShortAlias {
                        name: alias.name.clone(),
                        birth,
                    },
                );
            } else {
                pending.push((birth, name, seed));
            }
        }
        pending.sort_by_key(|(birth, ..)| (birth.is_none(), *birth));
        for (birth, name, seed) in pending {
            if birth.is_none() && candidates[&seed] != 1 {
                continue;
            }
            // NTFS uses a checksum after the fourth collision.
            let Some((base, extension)) = seed.rsplit_once("~1") else {
                continue;
            };
            if let Some(alias) = (1..=4)
                .map(|number| format!("{base}~{number}{extension}"))
                .find(|alias| reserved.insert(alias.clone()))
            {
                entries.insert(name.clone(), ShortAlias { name: alias, birth });
            }
        }
        cached.entries = Rc::new(entries);
        cached.modified = modified;
        Rc::clone(&cached.entries)
    }
}

fn entry_birth(path: &Path) -> Option<Birth> {
    let meta = fs::symlink_metadata(path).ok()?;
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(&meta);
    #[cfg(not(unix))]
    let inode = 0;
    Some((meta.created().ok()?, inode))
}

pub(super) fn alternate_name<'a>(name: &str, aliases: &'a ShortAliases) -> Option<&'a str> {
    aliases
        .get(OsStr::new(name))
        .map(|entry| entry.name.as_str())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn short_name(name: &str, aliases: &ShortAliases) -> ShortName {
    match generated_short_name(name) {
        Some(None) => ShortName::Same,
        Some(Some(_)) => alternate_name(name, aliases)
            .map(|name| ShortName::Generated(name.to_owned()))
            .unwrap_or(ShortName::Unknown),
        None => ShortName::Unknown,
    }
}

impl StandardHostServices {
    pub(super) fn uses_windows_paths(&self) -> bool {
        !cfg!(windows)
            && self.file_storage_enabled()
            && !self.uses_mac_paths()
            && (self.policy.windows_faithful
                || !self.policy.windows_drive_roots.is_empty()
                || !self.policy.windows_drive_mounts.is_empty()
                || !self.policy.windows_unc_roots.is_empty())
    }

    pub(super) fn map_path(
        &self,
        text: &str,
        capability: CapabilityId,
        operation: &'static str,
        write: bool,
    ) -> HalResult<PathBuf> {
        if self.uses_mac_paths() && !text.is_empty() {
            return self
                .mac_path(text, capability, operation)
                .map(|(_, path)| path);
        }
        if !self.uses_windows_paths() || text.is_empty() {
            return Ok(PathBuf::from(text));
        }
        if !matches!(operation, "dir" | "kill" | "fso_wildcard_source") && text.contains(['*', '?'])
        {
            return Err(self.invalid_windows_path(capability, operation));
        }
        self.windows_paths
            .borrow()
            .resolve(&self.policy, text, write, &self.files)
            .map(|(_, path, _)| path)
            .map_err(|error| self.windows_path_error(capability, operation, error))
    }

    pub(super) fn mapped_cur_dir(&self, letter: Option<char>) -> HalResult<String> {
        let state = self.windows_paths.borrow();
        let drive = letter.map_or(state.drive, |c| c.to_ascii_uppercase());
        self.require_mapped_drive(drive, "curdir")?;
        let (spelling, directory) = state
            .directories
            .get(&drive)
            .map_or((drive, Path::new("")), |(letter, path)| {
                (*letter, path.as_path())
            });
        let suffix = directory.to_string_lossy().replace('/', "\\");
        Ok(format!("{spelling}:\\{suffix}"))
    }

    pub(super) fn mapped_ch_dir(&self, text: &str) -> HalResult<()> {
        if text.is_empty() || text.contains(['*', '?']) {
            return Err(self.invalid_windows_path(CapabilityId::FileSystemIo, "chdir"));
        }
        let mut state = self.windows_paths.borrow_mut();
        let (drive, path, relative) = state
            .resolve(&self.policy, text, false, &self.files)
            .map_err(|error| self.windows_path_error(CapabilityId::FileSystemIo, "chdir", error))?;
        if !self.files.is_dir(&path) {
            return Err(self.windows_path_error(
                CapabilityId::FileSystemIo,
                "chdir",
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("{} is not a directory", path.display()),
                ),
            ));
        }
        let drive = drive.ok_or_else(|| {
            self.windows_path_error(
                CapabilityId::FileSystemIo,
                "chdir",
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "UNC shares do not have a drive working directory",
                ),
            )
        })?;
        let spelling = match text.as_bytes() {
            [letter, b':', _, ..] if letter.is_ascii_alphabetic() => *letter as char,
            _ => state
                .directories
                .get(&drive)
                .map_or(drive, |(letter, _)| *letter),
        };
        state.directories.insert(drive, (spelling, relative));
        Ok(())
    }

    /// `SetCurrentDirectory` from a `Declare`: the current drive and its directory move to an
    /// existing folder. Only what the Win32 reference settles is answered: an absolute drive
    /// path or a name relative to the current directory that names an existing folder. A UNC
    /// path, a drive-relative name (`D:sub`) and every failure are refused until Excel's
    /// answers for them are known (dc-8svfs.7).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn declare_set_current_directory(&self, text: Option<&str>) -> HalResult<()> {
        const OPERATION: &str = "set_current_directory";
        let capability = CapabilityId::FileSystemIo;
        if !self.supports(capability) || !self.uses_windows_paths() {
            return Err(self.unsupported(capability, OPERATION));
        }
        if !self.policy.allow_filesystem_mutation {
            return Err(self.denied(capability, OPERATION));
        }
        let refused = || self.unsupported(capability, OPERATION);
        let text = text.filter(|text| !text.is_empty()).ok_or_else(refused)?;
        let unc = text.starts_with(['\\', '/']) && text[1..].starts_with(['\\', '/']);
        let drive_relative = matches!(
            text.as_bytes(),
            [letter, b':', rest @ ..]
                if letter.is_ascii_alphabetic() && !rest.starts_with(b"\\") && !rest.starts_with(b"/")
        );
        if unc || drive_relative || text.contains(['*', '?']) {
            return Err(refused());
        }
        let mut state = self.windows_paths.borrow_mut();
        let (drive, path, relative) = state
            .resolve(&self.policy, text, false, &self.files)
            .map_err(|_| refused())?;
        let drive = drive.ok_or_else(refused)?;
        if !self.files.is_dir(&path) {
            return Err(refused());
        }
        let spelling = match text.as_bytes() {
            [letter, b':', ..] => *letter as char,
            _ => state
                .directories
                .get(&drive)
                .map_or(drive, |(letter, _)| *letter),
        };
        state.directories.insert(drive, (spelling, relative));
        state.drive = drive;
        Ok(())
    }

    pub(super) fn mapped_ch_drive(&self, letter: char) -> HalResult<()> {
        if !letter.is_ascii_alphabetic() {
            return Err(HalError::adapter_fault(
                self.profile,
                CapabilityId::FileSystemIo,
                "chdrive",
                "invalid drive letter",
            )
            .with_host_error_code(5));
        }
        let drive = letter.to_ascii_uppercase();
        self.require_mapped_drive(drive, "chdrive")?;
        self.windows_paths.borrow_mut().drive = drive;
        Ok(())
    }

    /// Whether a drive letter is mapped to a host folder (every mapped drive is local: the path
    /// map has no network redirections).
    #[cfg(not(windows))]
    pub(super) fn drive_is_mapped(&self, letter: char) -> bool {
        self.supports(CapabilityId::FileSystemIo)
            && self.uses_windows_paths()
            && self
                .require_mapped_drive(letter.to_ascii_uppercase(), "drive_is_mapped")
                .is_ok()
    }

    fn require_mapped_drive(&self, drive: char, operation: &'static str) -> HalResult<()> {
        if self
            .policy
            .windows_drive_mounts
            .iter()
            .any(|mount| mount.drive == drive && mapped_root(&mount.root, &self.files).is_ok())
        {
            return Ok(());
        }
        resolve_root(&self.policy.windows_drive_roots, drive, &self.files)
            .map(|_| ())
            .map_err(|error| self.windows_path_error(CapabilityId::FileSystemIo, operation, error))
    }

    #[cfg(not(windows))]
    pub(super) fn windows_temp_dir(&self) -> Option<String> {
        if self.files.is_virtual() {
            return self.fallback_windows_dir(&[&["Temp"]]);
        }
        let host_path = if cfg!(target_os = "wasi") {
            std::env::var_os("TMPDIR").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from)
        } else {
            std::env::temp_dir()
        };
        self.windows_path_for_host(&host_path)
            .or_else(|| self.fallback_windows_dir(&[&["Temp"]]))
    }

    #[cfg(not(windows))]
    pub(super) fn windows_path_for_host(&self, path: &Path) -> Option<String> {
        let absolute = self
            .files
            .canonicalize(path)
            .unwrap_or_else(|_| path.to_path_buf());
        let state = self.windows_paths.borrow();
        let drives = self
            .policy
            .windows_drive_roots
            .iter()
            .map(|(&drive, root)| (drive, &[][..], root))
            .chain(
                self.policy
                    .windows_drive_mounts
                    .iter()
                    .map(|mount| (mount.drive, mount.prefix.as_slice(), &mount.root)),
            )
            .filter_map(|(drive, prefix, path)| {
                let root = mapped_root(path, &self.files).ok()?;
                let suffix = absolute.strip_prefix(&root).ok()?;
                let mut relative: PathBuf = prefix.iter().collect();
                if !suffix.as_os_str().is_empty() {
                    relative.push(suffix);
                }
                let windows = format!(
                    "{drive}:\\{}",
                    relative.to_string_lossy().replace('/', "\\")
                );
                Some((root.components().count(), prefix.len(), windows))
            });
        let shares = self
            .policy
            .windows_unc_roots
            .iter()
            .filter_map(|((server, share), path)| {
                let root = mapped_root(path, &self.files).ok()?;
                let suffix = absolute.strip_prefix(&root).ok()?;
                let windows = format!(
                    r"\\{server}\{share}\{}",
                    suffix.to_string_lossy().replace('/', "\\")
                );
                Some((root.components().count(), 0, windows))
            });
        shares
            .chain(drives)
            .filter(|(_, _, windows)| {
                let Ok((_, resolved, _)) = state.resolve(&self.policy, windows, false, &self.files)
                else {
                    return false;
                };
                self.files.canonicalize(&resolved).unwrap_or(resolved) == absolute
            })
            .max_by_key(|(depth, prefix, _)| (*depth, *prefix))
            .map(|(_, _, windows)| windows)
    }

    #[cfg(not(windows))]
    pub(super) fn fallback_windows_dir(&self, candidates: &[&[&str]]) -> Option<String> {
        let (&drive, root_path) = self
            .policy
            .windows_drive_roots
            .get_key_value(&'C')
            .or_else(|| self.policy.windows_drive_roots.iter().next())?;
        let root = mapped_root(root_path, &self.files).ok()?;
        for segments in candidates {
            let mut candidate = root.clone();
            let mut windows_parts = Vec::with_capacity(segments.len());
            let mut valid = true;
            for segment in *segments {
                if segment.is_empty()
                    || segment.contains(['/', '\\', ':', '\0'])
                    || matches!(*segment, "." | "..")
                {
                    valid = false;
                    break;
                }
                let Ok(matched) = matching_entry(&candidate, segment, &self.files) else {
                    valid = false;
                    break;
                };
                candidate.push(&matched);
                windows_parts.push(matched.to_string_lossy().into_owned());
            }
            if valid && self.files.is_dir(&candidate) {
                return Some(format!("{drive}:\\{}", windows_parts.join("\\")));
            }
        }
        Some(format!("{drive}:\\"))
    }

    pub(super) fn windows_path_error(
        &self,
        capability: CapabilityId,
        operation: &'static str,
        error: io::Error,
    ) -> HalError {
        let code = match (operation, error.kind()) {
            ("chdrive", io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => 68,
            // Excel: GetAttr on a server that does not answer raises 53 (ww33 unc1 BadHost).
            ("getattr", io::ErrorKind::HostUnreachable) => 53,
            (_, io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => 76,
            (_, io::ErrorKind::HostUnreachable) => 76,
            ("chdir" | "mkdir" | "rmdir", io::ErrorKind::InvalidInput) => 76,
            (_, io::ErrorKind::InvalidInput) => 52,
            (_, io::ErrorKind::PermissionDenied) => 70,
            _ => 75,
        };
        // An unreachable server reads as Excel's own description ("File not found" for GetAttr,
        // ww33 unc1); other faults keep the host's text, which names what collided or was missing.
        let message = if error.kind() == io::ErrorKind::HostUnreachable {
            calcvba_runtime::default_error_message(code).to_owned()
        } else {
            error.to_string()
        };
        HalError::adapter_fault(self.profile, capability, operation, message)
            .with_host_error_code(code)
    }

    fn invalid_windows_path(&self, capability: CapabilityId, operation: &'static str) -> HalError {
        self.windows_path_error(
            capability,
            operation,
            io::Error::new(io::ErrorKind::InvalidInput, "invalid Windows path"),
        )
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use crate::model::native_host_profile;

    #[test]
    fn reversed_environment_paths_skip_shadowed_directories() {
        let root = std::env::temp_dir().join(format!("calcvba-env-shadow-{}", std::process::id()));
        let private_drive = root.join("private");
        let shadowed = private_drive.join("Temp");
        let mounted = root.join("mounted");
        fs::create_dir_all(&shadowed).unwrap();
        fs::create_dir_all(&mounted).unwrap();
        let policy = HostPolicy::native()
            .with_windows_drive_root('C', &private_drive)
            .with_windows_drive_mount(r"C:\Temp", &mounted, WindowsMountAccess::ReadWrite)
            .unwrap();
        let host = StandardHostServices::new(native_host_profile(), policy);
        let from_shadowed = host.windows_path_for_host(&shadowed);
        let from_mounted = host.windows_path_for_host(&mounted);
        fs::remove_dir_all(root).unwrap();
        assert_eq!(from_shadowed, None);
        assert_eq!(from_mounted.as_deref(), Some(r"C:\Temp"));
    }

    /// cvr1 09:09 finding 8: MakeSureDirectoryPathExists creates the folders of a path
    /// "beginning with the root" (Win32 reference). A root-level file name has no folder to
    /// create, but its drive must be there: an unmapped drive is refused as any path through it
    /// is. A folder that exists needs only reading (a read-only mount's folder is there); one
    /// that does not needs writing where it goes.
    #[test]
    fn make_sure_directory_path_checks_the_drive_and_writes_only_what_it_creates() {
        let root =
            std::env::temp_dir().join(format!("calcvba-makesure-root-{}", std::process::id()));
        let drive = root.join("c");
        let read_only = root.join("ro");
        fs::create_dir_all(&drive).unwrap();
        fs::create_dir_all(read_only.join("Inside")).unwrap();
        let policy = HostPolicy::native()
            .with_windows_drive_root('C', &drive)
            .with_windows_drive_mount(r"C:\Shared", &read_only, WindowsMountAccess::Read)
            .unwrap();
        let host = StandardHostServices::new(native_host_profile(), policy);
        let make = |path: &str| host.declare_make_sure_directory_path(Some(path)).is_ok();
        let answers = [
            make(r"Z:\out.txt"),
            make(r"Z:\"),
            make(r"C:\out.txt"),
            make(r"C:\Shared\out.txt"),
            make(r"C:\Shared\Inside\out.txt"),
            make(r"C:\Shared\Missing\out.txt"),
        ];
        let created = read_only.join("Missing").exists();
        fs::remove_dir_all(root).unwrap();
        assert_eq!(answers, [false, false, true, true, true, false]);
        assert!(!created);
    }
}
