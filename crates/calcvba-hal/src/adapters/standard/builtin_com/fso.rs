//! Scripting.FileSystemObject: path text helpers, files and folders. Where the VBA reference
//! leaves an answer open, Excel 16.0.20625's is followed (portable-host-ww33 fso1 and
//! portable-host-shm1 fso2 to fso5 and fsoargs); argument names are the Scripting type
//! library's.

use crate::{Capability, capability::authorize_host_operation};
use std::cell::RefCell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use calcvba_com::DynamicCallArg;
use calcvba_runtime::{VarType, Variant, coerce::coerce_to, variant_to_vba_string};

use super::{
    BuiltinObject, com_file_error, com_file_path, fault, ordered_arguments, windows_file_name,
};
use crate::adapters::standard::StandardHostServices;
use crate::adapters::standard::filesystem::{
    VB_READONLY, expand_host_wildcard_paths, ntfs_name_key,
};
use crate::adapters::standard::time::file_time_to_local_vba_serial;
use crate::traits::FileSystemHal;
use crate::{CapabilityId, HalResult};

const BACKSLASH: u16 = b'\\' as u16;
const SLASH: u16 = b'/' as u16;
const DOT: u16 = b'.' as u16;
const COLON: u16 = b':' as u16;

fn is_separator(unit: u16) -> bool {
    unit == BACKSLASH || unit == SLASH
}

fn is_wildcard(unit: u16) -> bool {
    unit == u16::from(b'*') || unit == u16::from(b'?')
}

fn has_drive(path: &[u16]) -> bool {
    matches!(path, [drive, COLON, ..]
        if u8::try_from(*drive).is_ok_and(|letter| letter.is_ascii_alphabetic()))
}

/// `path` without the separators it ends with (`C:\Data\` reads as `C:\Data`, `C:\` as `C:`).
fn without_trailing_separators(path: &[u16]) -> &[u16] {
    let end = path
        .iter()
        .rposition(|&unit| !is_separator(unit))
        .map_or(0, |index| index + 1);
    &path[..end]
}

fn text(host: &StandardHostServices, value: Option<&Variant>) -> HalResult<Vec<u16>> {
    let value = value.ok_or_else(|| fault(host, 449))?;
    Ok(variant_to_vba_string(value)
        .map_err(|_| fault(host, 13))?
        .payload_units()
        .to_vec())
}

pub(super) fn path_text(
    host: &StandardHostServices,
    member: &str,
    args: &[DynamicCallArg],
) -> HalResult<Option<Variant>> {
    let result: Vec<u16> = match member {
        "buildpath" => {
            let [path, name] = ordered_arguments(host, args, ["path", "name"])?;
            let mut path = text(host, path)?;
            let name = text(host, name)?;
            // One separator between the two, none added for an empty name (ww33 fso1 BP1-BP6).
            if path.is_empty() || name.is_empty() {
                path.extend(name);
                return Ok(Some(Variant::from_utf16_units(&path)));
            }
            match (
                path.last().copied().is_some_and(is_separator),
                name.first().copied().is_some_and(is_separator),
            ) {
                (true, true) => path.extend(&name[1..]),
                (false, false) => {
                    path.push(BACKSLASH);
                    path.extend(name);
                }
                _ => path.extend(name),
            }
            path
        }
        "getbasename" => {
            let [path] = ordered_arguments(host, args, ["path"])?;
            let path = text(host, path)?;
            // GetBaseName("C:\Data\") is "Data" (ww33 fso1 GB2).
            let name = windows_file_name(without_trailing_separators(&path));
            let end = name
                .iter()
                .rposition(|&unit| unit == DOT)
                .unwrap_or(name.len());
            name[..end].to_vec()
        }
        "getparentfoldername" => {
            let [path] = ordered_arguments(host, args, ["path"])?;
            parent_folder_name(&text(host, path)?)
        }
        "getabsolutepathname" => {
            let [path] = ordered_arguments(host, args, ["path"])?;
            absolute_path_name(host, &text(host, path)?)?
        }
        "gettempname" if args.is_empty() => temp_name().encode_utf16().collect(),
        "getdrivename" => {
            let [path] = ordered_arguments(host, args, ["path"])?;
            let path = text(host, path)?;
            if has_drive(&path) {
                path[..2].to_vec()
            } else {
                Vec::new()
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(Variant::from_utf16_units(&result)))
}

/// `GetTempName`: "rad", five hexadecimal digits and ".tmp" (Excel, fso5), a new name at each
/// call. Nothing is created.
fn temp_name() -> String {
    use std::hash::{BuildHasher, RandomState};
    let digits = RandomState::new().hash_one(std::time::SystemTime::now()) & 0xF_FFFF;
    format!("rad{digits:05X}.tmp")
}

/// `GetAbsolutePathName`, as the VBA reference's table has it: a path without a drive or root
/// starts at the current directory, a drive-relative one (`C:..`) at that drive's current
/// directory; `.` and `..` resolve without passing the root, wildcards stay, and only a root
/// keeps its trailing separator. Nothing is checked on disk.
fn absolute_path_name(host: &StandardHostServices, spec: &[u16]) -> HalResult<Vec<u16>> {
    let windows = host.uses_windows_paths();
    let current = |drive: Option<u16>| -> HalResult<Vec<u16>> {
        authorize_host_operation(
            Capability::FsRead,
            "fso_absolute_path",
            &String::from_utf16_lossy(spec),
        )?;
        let drive = drive.map_or_else(Variant::empty, |letter| {
            Variant::from_utf16_units(&[letter])
        });
        let dir = host.cur_dir_variant(drive)?;
        Ok(variant_to_vba_string(&dir)
            .map_err(|_| fault(host, 13))?
            .payload_units()
            .to_vec())
    };
    // (root, rest): the root is `C:`, `\\server\share` or empty (a Unix `/`).
    let split_root = |path: &[u16]| -> (Vec<u16>, Vec<u16>) {
        if windows && has_drive(path) {
            (path[..2].to_vec(), path[2..].to_vec())
        } else if windows && path.len() > 1 && is_separator(path[0]) && is_separator(path[1]) {
            let mut parts = 0;
            let end = path
                .iter()
                .enumerate()
                .skip(2)
                .find(|&(_, &unit)| {
                    parts += usize::from(is_separator(unit));
                    parts == 2
                })
                .map_or(path.len(), |(index, _)| index);
            (path[..end].to_vec(), path[end..].to_vec())
        } else {
            (Vec::new(), path.to_vec())
        }
    };
    let (root, rest) = split_root(spec);
    let rooted = rest.first().copied().is_some_and(is_separator) || root.len() > 2;
    let (root, base) = if rooted && (!root.is_empty() || !windows) {
        (root, Vec::new())
    } else if !windows && root.is_empty() {
        (Vec::new(), current(None)?)
    } else {
        // A path from the current directory: of the named drive, or of the current drive.
        let named = root.first().copied().filter(|_| root.len() == 2);
        let dir = current(named)?;
        let (dir_root, dir_rest) = split_root(&dir);
        if rooted {
            (dir_root, Vec::new())
        } else {
            (dir_root, dir_rest)
        }
    };
    let mut parts: Vec<&[u16]> = Vec::new();
    for part in base
        .split(|&unit| is_separator(unit))
        .chain(rest.split(|&unit| is_separator(unit)))
    {
        match part {
            [] | [DOT] => {}
            [DOT, DOT] => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    // Windows drops the periods and spaces a path ends with ("x. " is x; fso4).
    let blank = |unit: &u16| *unit == DOT || *unit == u16::from(b' ');
    if windows && let Some(last) = parts.pop() {
        let end = last.iter().rposition(|unit| !blank(unit));
        parts.extend(end.map(|end| &last[..=end]));
    }
    let separator = separator(host);
    let share = root.len() > 2;
    let mut result = root;
    // A drive's root is "C:\", a share's "\\server\share" (fso4).
    if parts.is_empty() && !share {
        result.push(separator);
    }
    for part in parts {
        result.push(separator);
        result.extend_from_slice(part);
    }
    Ok(result)
}

/// `GetParentFolderName`: `C:\Data\` gives `C:\` (ww33 fso1 GP2).
fn parent_folder_name(path: &[u16]) -> Vec<u16> {
    let path = without_trailing_separators(path);
    match path.iter().rposition(|&unit| is_separator(unit)) {
        None => Vec::new(),
        Some(index) => {
            // "C:\" itself has no separator left: it is caught by the `None` arm.
            let parent = &path[..index];
            if parent.len() == 2 && has_drive(parent) {
                let mut root = parent.to_vec();
                root.push(BACKSLASH);
                root
            } else {
                parent.to_vec()
            }
        }
    }
}

/// The File or Folder objects of a folder's `Files` or `SubFolders`, in Dir's name order
/// (Excel, fso2).
pub(super) fn entries(
    host: &StandardHostServices,
    folders: bool,
    path: &[u16],
) -> HalResult<Vec<Variant>> {
    const OPERATION: &str = "fso_folder_entries";
    let mapped = com_file_path(
        host,
        Some(&Variant::from_utf16_units(path)),
        OPERATION,
        false,
    )?;
    let listing = host
        .files
        .names(&mapped)
        .map_err(|error| com_file_error(host, OPERATION, &mapped, error))?;
    let mut names: Vec<String> = listing
        .into_iter()
        .filter(|name| {
            let entry = mapped.join(name);
            host.files.exists(&entry) && host.files.is_dir(&entry) == folders
        })
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    names.sort_by_key(|name| ntfs_name_key(name));
    names
        .into_iter()
        .map(|name| {
            let entry = child_path(host, path, &name.encode_utf16().collect::<Vec<_>>());
            BuiltinObject::Entry {
                folder: folders,
                path: entry.into(),
            }
            .retain(host)
        })
        .collect()
}

/// `name` within the folder `path`.
fn child_path(host: &StandardHostServices, path: &[u16], name: &[u16]) -> Vec<u16> {
    let mut child = path.to_vec();
    if !child.last().copied().is_some_and(is_separator) {
        child.push(separator(host));
    }
    child.extend(name);
    child
}

/// `Files.Item(name)` and `Folders.Item(name)`: the file or subfolder of that name.
pub(super) fn entry_named(
    host: &StandardHostServices,
    folders: bool,
    path: &[u16],
    args: &[DynamicCallArg],
) -> HalResult<Variant> {
    let [key] = ordered_arguments(host, args, ["key"])?;
    let name = text(host, key)?;
    let missing = if folders { 76 } else { 53 };
    // A key is a name: neither a number (there is no item 1) nor a path.
    let is_name = key.is_some_and(|key| matches!(key.vtype(), VarType::String | VarType::Object));
    if !is_name || name.is_empty() || name.iter().copied().any(is_separator) {
        return Err(fault(host, 5));
    }
    let named = Variant::from_utf16_units(&child_path(host, path, &name));
    let member = if folders { "getfolder" } else { "getfile" };
    entry(host, member, &[positional(named)])?.ok_or_else(|| fault(host, missing))
}

/// The paths a source or filespec names: each match of wildcards in its last component (files
/// or folders, by `folders`), or the path itself. The flag says whether it had wildcards.
fn matching(
    host: &StandardHostServices,
    op: &'static str,
    spec: Option<&Variant>,
    folders: bool,
    write: bool,
) -> HalResult<(Vec<PathBuf>, bool)> {
    let shown = text(host, spec)?;
    let last = shown
        .iter()
        .rposition(|&unit| is_separator(unit))
        .map_or(0, |index| index + 1);
    // Wildcards are allowed in the last component only (VBA reference; error 5 in Excel, fso4).
    if shown[..last].iter().copied().any(is_wildcard) {
        return Err(fault(host, 5));
    }
    if !shown[last..].iter().copied().any(is_wildcard) {
        return Ok((vec![com_file_path(host, spec, op, write)?], false));
    }
    let pattern = com_file_path(host, spec, "fso_wildcard_source", write)?;
    // Each match is authorized again under its own name, as a path named without wildcards
    // is: a linked match that leaves the mapped drive is refused.
    let mut found = Vec::new();
    for matched in expand_host_wildcard_paths(&host.files, &pattern, host.uses_windows_paths())
        .map_err(|error| com_file_error(host, op, &pattern, error))?
    {
        if host.files.is_dir(&matched) != folders {
            continue;
        }
        let Some(name) = matched.file_name() else {
            continue;
        };
        let mut named = shown[..last].to_vec();
        named.extend(name.to_string_lossy().encode_utf16());
        found.push(com_file_path(
            host,
            Some(&Variant::from_utf16_units(&named)),
            op,
            write,
        )?);
    }
    if found.is_empty() {
        // "An error occurs if no matching files are found" (DeleteFile), "... folders"
        // (DeleteFolder, CopyFolder, MoveFolder).
        let kind = if folders {
            io::ErrorKind::NotADirectory
        } else {
            io::ErrorKind::NotFound
        };
        return Err(com_file_error(host, op, &pattern, kind.into()));
    }
    Ok((found, true))
}

pub(super) fn file_operation(
    host: &StandardHostServices,
    member: &str,
    args: &[DynamicCallArg],
) -> HalResult<Option<Variant>> {
    match member {
        "copyfile" | "movefile" | "copyfolder" | "movefolder" => {
            let copy = member.starts_with("copy");
            let folder = member.ends_with("folder");
            let op = match member {
                "copyfile" => "fso_copy_file",
                "movefile" => "fso_move_file",
                "copyfolder" => "fso_copy_folder",
                _ => "fso_move_folder",
            };
            // The type library's names: CopyFile and CopyFolder (Source, Destination,
            // [OverWriteFiles]); MoveFile and MoveFolder (Source, Destination). The reference's
            // "overwrite" is error 448 in Excel (fsoargs).
            let (source, destination, overwrite) = if copy {
                let [source, destination, overwrite] =
                    ordered_arguments(host, args, ["source", "destination", "overwritefiles"])?;
                (source, destination, overwrite)
            } else {
                let [source, destination] =
                    ordered_arguments(host, args, ["source", "destination"])?;
                (source, destination, None)
            };
            let overwrite = match overwrite {
                Some(value) => coerce_to(value, VarType::Boolean)
                    .map_err(|_| fault(host, 13))?
                    .as_bool()
                    .unwrap_or(true),
                None => true,
            };
            let dest_units = text(host, destination)?;
            if dest_units.iter().copied().any(is_wildcard) {
                return Err(fault(host, 5));
            }
            let dest_text = String::from_utf16_lossy(&dest_units);
            let target = com_file_path(host, destination, op, true)?;
            let (sources, wildcards) = matching(host, op, source, folder, !copy)?;
            // With wildcards in the source, or a destination ending in a separator, the
            // destination is the folder that receives each source by name; otherwise it names
            // the copy (VBA reference, CopyFile, MoveFile, CopyFolder, MoveFolder).
            let trailing_sep = dest_units.last().copied().is_some_and(is_separator);
            let into = wildcards || trailing_sep;
            // The first error stops the rest; nothing done before it is undone.
            for from in sources {
                let to = if into {
                    let name = from.file_name().ok_or_else(|| fault(host, 76))?;
                    let name_text = name.to_str().ok_or_else(|| fault(host, 76))?;
                    let sep = if trailing_sep {
                        ""
                    } else if host.uses_mac_paths() {
                        ":"
                    } else if dest_text.contains('/') && !dest_text.contains('\\') {
                        "/"
                    } else {
                        "\\"
                    };
                    let joined = format!("{dest_text}{sep}{name_text}");
                    authorize_host_operation(Capability::FsWrite, op, &joined)?;
                    if host.uses_windows_paths() || host.uses_mac_paths() {
                        host.map_path(&joined, CapabilityId::FileSystemIo, op, true)?
                    } else {
                        target.join(name)
                    }
                } else {
                    target.clone()
                };
                if folder {
                    transfer_folder(host, op, copy, &from, &to, overwrite)?;
                } else {
                    transfer_file(host, op, copy, &from, &to, overwrite)?;
                }
            }
        }
        "deletefile" | "deletefolder" => {
            let file = member == "deletefile";
            let op = if file {
                "fso_delete_file"
            } else {
                "fso_delete_folder"
            };
            // VBA reference syntax: DeleteFile (filespec, [force]), DeleteFolder (folderspec,
            // [force]).
            let spec_name = if file { "filespec" } else { "folderspec" };
            let [spec, force] = ordered_arguments(host, args, [spec_name, "force"])?;
            let force = match force {
                Some(value) => coerce_to(value, VarType::Boolean)
                    .map_err(|_| fault(host, 13))?
                    .as_bool()
                    .unwrap_or(false),
                None => false,
            };
            let (paths, _) = matching(host, op, spec, !file, true)?;
            for path in paths {
                if !file {
                    if !host.files.is_dir(&path) {
                        return Err(fault(host, 76));
                    }
                    delete_folder(host, op, &path, force)?;
                } else if !host.files.is_dir(&path) {
                    // DeleteFile of a folder deletes nothing and raises nothing (ww33 fso1
                    // DelFileOnFolder 0; the folder is still there for MkSubTwice's 58).
                    delete_file(host, op, &path, force)?;
                }
            }
        }
        _ => return Ok(None),
    }
    Ok(Some(Variant::empty()))
}

fn is_read_only(host: &StandardHostServices, path: &Path) -> bool {
    host.file_attributes(path)
        .is_ok_and(|bits| bits & VB_READONLY != 0)
}

/// Deletes one file: "force: True if files with the read-only attribute set are to be deleted;
/// False (default) if they are not" (VBA reference), which is error 70 in Excel (fso3, fso4).
fn delete_file(
    host: &StandardHostServices,
    op: &'static str,
    path: &Path,
    force: bool,
) -> HalResult<()> {
    if !force && is_read_only(host, path) {
        return Err(fault(host, 70));
    }
    host.files
        .remove_file(path)
        .map_err(|error| com_file_error(host, op, path, error))
}

/// Deletes a folder: what it holds first, then the folder itself. Without `force` a read-only
/// file or folder stops it with error 70, and what went before it is gone (Excel: a read-only
/// subfolder stays, the file in it does not; fsoargs, fso4). A link is deleted, not followed.
fn delete_folder(
    host: &StandardHostServices,
    op: &'static str,
    folder: &Path,
    force: bool,
) -> HalResult<()> {
    let failed = |error| com_file_error(host, op, folder, error);
    let read_only = is_read_only(host, folder);
    let locked = if host.files.is_virtual() {
        None
    } else {
        unlock_folder(folder)
    };
    let contents = || -> HalResult<()> {
        let mut listing = host.files.names(folder).map_err(failed)?;
        listing.sort_by_cached_key(|name| ntfs_name_key(&name.to_string_lossy()));
        for name in listing {
            let item = folder.join(name);
            if host.files.entry_is_dir(&item).map_err(failed)? {
                delete_folder(host, op, &item, force)?;
            } else {
                delete_file(host, op, &item, force)?;
            }
        }
        if read_only && !force {
            return Err(fault(host, 70));
        }
        host.files.rmdir(folder).map_err(failed)
    };
    let deleted = contents();
    if deleted.is_err()
        && let Some(locked) = locked
    {
        let _ = fs::set_permissions(folder, locked);
    }
    deleted
}

/// Makes a folder writable by its owner so that what it holds can be deleted, and returns the
/// permissions it had: Windows keeps a folder's read-only attribute apart from the right to
/// delete its files, while the Unix mapping of that attribute removes the folder's write
/// permission. `None` when nothing changed; a failure is left for the deletion to report.
fn unlock_folder(folder: &Path) -> Option<fs::Permissions> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::symlink_metadata(folder).ok()?;
        let mode = meta.permissions().mode();
        if !meta.is_dir() || mode & 0o700 == 0o700 {
            return None;
        }
        fs::set_permissions(folder, fs::Permissions::from_mode(mode | 0o700)).ok()?;
        Some(meta.permissions())
    }
    #[cfg(not(unix))]
    {
        let _ = folder;
        None
    }
}

/// CopyFile or MoveFile of one file `from` as `to`.
fn transfer_file(
    host: &StandardHostServices,
    op: &'static str,
    copy: bool,
    from: &Path,
    to: &Path,
    overwrite: bool,
) -> HalResult<()> {
    // "If destination is a directory, an error occurs" (VBA reference, CopyFile and
    // MoveFile): 70 for a copy, 58 for a move (Excel, fso4).
    if host.files.is_dir(to) {
        return Err(fault(host, if copy { 70 } else { 58 }));
    }
    if !host.files.is_file(from) {
        return Err(com_file_error(
            host,
            op,
            from,
            io::ErrorKind::NotFound.into(),
        ));
    }
    if (!overwrite || !copy) && host.files.exists(to) {
        return Err(com_file_error(
            host,
            op,
            to,
            io::ErrorKind::AlreadyExists.into(),
        ));
    }
    // Excel copies a file onto itself without an error and leaves it as it was (ww33 fso1
    // CopySelf, Size 5 afterwards); fs::copy would empty it first.
    if copy
        && matches!(
            (host.files.canonicalize(from), host.files.canonicalize(to)),
            (Ok(from), Ok(to)) if from == to
        )
    {
        return Ok(());
    }
    let done = if copy {
        host.files.copy(from, to, host.file_time())
    } else {
        host.files.rename(from, to)
    };
    done.map_err(|error| com_file_error(host, op, to, error))
}

/// CopyFolder or MoveFolder of one folder `from` as `to`.
fn transfer_folder(
    host: &StandardHostServices,
    op: &'static str,
    copy: bool,
    from: &Path,
    to: &Path,
    overwrite: bool,
) -> HalResult<()> {
    if !host.files.is_dir(from) {
        return Err(com_file_error(
            host,
            op,
            from,
            io::ErrorKind::NotADirectory.into(),
        ));
    }
    // A file of the destination's name stops either; an existing folder stops a move and
    // receives a copy's contents.
    if host.files.is_file(to) || (!copy && host.files.exists(to)) {
        return Err(com_file_error(
            host,
            op,
            to,
            io::ErrorKind::AlreadyExists.into(),
        ));
    }
    if !copy {
        return host
            .files
            .rename(from, to)
            .map_err(|error| com_file_error(host, op, to, error));
    }
    // A copy into the source's own subfolder would copy itself without end: refused before
    // anything is copied. A new destination is compared through its nearest existing folder.
    let mut known = to.to_path_buf();
    let mut below = Vec::new();
    let canonical_to = loop {
        if let Ok(found) = host.files.canonicalize(&known) {
            break Some(found.join(below.iter().rev().collect::<PathBuf>()));
        }
        match (known.file_name().map(ToOwned::to_owned), known.parent()) {
            (Some(name), Some(parent)) => {
                below.push(name);
                known = parent.to_path_buf();
            }
            _ => break None,
        }
    };
    if let (Ok(from), Some(to)) = (host.files.canonicalize(from), canonical_to)
        && to.starts_with(&from)
    {
        // Onto itself is no error (Excel, fso4).
        return if to == from && overwrite {
            Ok(())
        } else {
            Err(fault(host, if to == from { 58 } else { 5 }))
        };
    }
    copy_tree(host, op, from, to, overwrite)
}

/// The bytes of every file below `folder`; linked folders are not followed.
fn tree_size(host: &StandardHostServices, folder: &Path) -> io::Result<u64> {
    let mut total = 0;
    for name in host.files.names(folder)? {
        let item = folder.join(name);
        if host.files.entry_is_dir(&item)? {
            total += tree_size(host, &item)?;
        } else if host.files.is_file(&item) {
            total += host.files.len(&item, true)?;
        }
    }
    Ok(total)
}

/// CopyFolder's copy of `from` as `to`: creates `to` when missing and copies every file and
/// subfolder into it, stopping at the first error with what was copied left in place. A link
/// in either tree is refused rather than followed: it can lead outside the mapped drive or
/// back into the tree, and how Windows' CopyFolder treats links is not observed.
fn copy_tree(
    host: &StandardHostServices,
    op: &'static str,
    from: &Path,
    to: &Path,
    overwrite: bool,
) -> HalResult<()> {
    let files = &host.files;
    if !files.is_dir(to) {
        files
            .mkdir(to, host.file_time())
            .map_err(|error| com_file_error(host, op, to, error))?;
    }
    let mut listing = files
        .names(from)
        .map_err(|error| com_file_error(host, op, from, error))?;
    listing.sort();
    for name in listing {
        let source = from.join(&name);
        let target = to.join(&name);
        if files.is_link(&source) || files.is_link(&target) {
            return Err(host.unsupported(CapabilityId::FileSystemIo, "fso_copy_folder_link"));
        }
        if files.is_dir(&source) {
            if files.is_file(&target) {
                return Err(com_file_error(
                    host,
                    op,
                    &target,
                    io::ErrorKind::AlreadyExists.into(),
                ));
            }
            copy_tree(host, op, &source, &target, overwrite)?;
        } else if files.is_dir(&target) || (files.exists(&target) && !overwrite) {
            return Err(com_file_error(
                host,
                op,
                &target,
                io::ErrorKind::AlreadyExists.into(),
            ));
        } else {
            files
                .copy(&source, &target, host.file_time())
                .map_err(|error| com_file_error(host, op, &target, error))?;
        }
    }
    Ok(())
}

pub(super) fn entry(
    host: &StandardHostServices,
    member: &str,
    args: &[DynamicCallArg],
) -> HalResult<Option<Variant>> {
    if member == "getspecialfolder" {
        return special_folder(host, args).map(Some);
    }
    let (op, parameter) = match member {
        "createfolder" => ("fso_create_folder", "path"),
        "getfolder" => ("fso_get_folder", "folderpath"),
        "getfile" => ("fso_get_file", "filepath"),
        _ => return Ok(None),
    };
    let [spec] = ordered_arguments(host, args, [parameter])?;
    let path = com_file_path(host, spec, op, member == "createfolder")?;
    let mut shown = text(host, spec)?;
    while shown.len() > 3 && shown.last().copied().is_some_and(is_separator) {
        shown.pop();
    }
    let folder = member != "getfile";
    match member {
        "createfolder" => {
            if host.files.exists(&path) {
                return Err(com_file_error(
                    host,
                    op,
                    &path,
                    io::ErrorKind::AlreadyExists.into(),
                ));
            }
            host.files
                .mkdir(&path, host.file_time())
                .map_err(|error| com_file_error(host, op, &path, error))?;
        }
        "getfolder" if !host.files.is_dir(&path) => return Err(fault(host, 76)),
        "getfile" if !host.files.is_file(&path) => return Err(fault(host, 53)),
        _ => {}
    }
    // Path and Name read as the disk spells them (ww33 fso1: GetFile of the lower-cased path
    // gives C:\Work\...\Note.txt).
    #[cfg(not(windows))]
    if host.uses_windows_paths()
        && let Some(disk) = host.windows_path_for_host(&path)
    {
        shown = disk.encode_utf16().collect();
    }
    BuiltinObject::Entry {
        folder,
        path: shown.into(),
    }
    .retain(host)
    .map(Some)
}

/// `GetSpecialFolder(SpecialFolder)`: WindowsFolder (0) and SystemFolder (1) are the Windows
/// persona's, as Environ("SystemRoot") gives them, and TemporaryFolder (2) the session's
/// temporary folder, as Environ("TEMP") and GetTempPath give it. Off the persona only the
/// temporary folder has a counterpart.
fn special_folder(host: &StandardHostServices, args: &[DynamicCallArg]) -> HalResult<Variant> {
    let [spec] = ordered_arguments(host, args, ["specialfolder"])?;
    let spec = spec.ok_or_else(|| fault(host, 449))?;
    let folder = super::text_stream::long_arg(host, Some(spec), 0)?;
    authorize_host_operation(Capability::Env, "fso_special_folder", &folder.to_string())?;
    let path = match folder {
        folder @ (0 | 1) => {
            let windows = super::wsh_shell::environment(host, "SYSTEMROOT")
                .filter(|_| host.policy.windows_faithful)
                .ok_or_else(|| {
                    host.unsupported(CapabilityId::FileSystemIo, "fso_get_special_folder")
                })?;
            if folder == 0 {
                windows
            } else {
                format!("{windows}\\System32")
            }
        }
        2 => host
            .windows_temp_dir()
            .unwrap_or_else(|| std::env::temp_dir().to_string_lossy().into_owned()),
        _ => return Err(fault(host, 5)),
    };
    BuiltinObject::Entry {
        folder: true,
        path: path.encode_utf16().collect::<Vec<_>>().into(),
    }
    .retain(host)
}

/// The separator paths are shown with: `\` in the Windows persona, `/` natively.
fn separator(host: &StandardHostServices) -> u16 {
    if host.uses_windows_paths() {
        BACKSLASH
    } else {
        SLASH
    }
}

pub(super) fn positional(value: Variant) -> DynamicCallArg {
    DynamicCallArg {
        value: Some(value.into()),
        name: None,
        by_ref: None,
    }
}

/// The path shown for `path` after it changed: the disk's spelling in the Windows persona.
fn shown_path(host: &StandardHostServices, path: &Path, fallback: Vec<u16>) -> Vec<u16> {
    if host.uses_windows_paths()
        && let Some(disk) = host.windows_path_for_host(path)
    {
        return disk.encode_utf16().collect();
    }
    fallback
}

/// `File.Copy`, `File.Move`, `Folder.Move` and `Delete` on either: the FileSystemObject's
/// CopyFile, MoveFile and DeleteFile/DeleteFolder on the object's own path. A moved object
/// follows its file.
pub(super) fn entry_method(
    host: &StandardHostServices,
    folder: bool,
    path: &RefCell<Vec<u16>>,
    member: &str,
    args: &[DynamicCallArg],
) -> HalResult<Option<Variant>> {
    let current = Variant::from_utf16_units(&path.borrow());
    match member {
        "delete" => {
            let [force] = ordered_arguments(host, args, ["force"])?;
            let mut delegated = vec![positional(current)];
            delegated.extend(force.cloned().map(positional));
            let operation = if folder { "deletefolder" } else { "deletefile" };
            file_operation(host, operation, &delegated)
        }
        "copy" => {
            let [destination, overwrite] =
                ordered_arguments(host, args, ["destination", "overwritefiles"])?;
            let destination = destination.ok_or_else(|| fault(host, 449))?;
            let mut delegated = vec![positional(current), positional(destination.clone())];
            delegated.extend(overwrite.cloned().map(positional));
            let operation = if folder { "copyfolder" } else { "copyfile" };
            file_operation(host, operation, &delegated)
        }
        // "The same functionality as the OpenTextFile method" (VBA reference): reading by
        // default, never creating, ASCII when the format is omitted.
        "openastextstream" if !folder => {
            let [mode, format] = ordered_arguments(host, args, ["iomode", "format"])?;
            let delegated = [
                positional(current),
                positional(mode.cloned().unwrap_or_else(|| Variant::from_i32(1))),
                positional(Variant::from_bool(false)),
                positional(format.cloned().unwrap_or_else(|| Variant::from_i32(0))),
            ];
            super::TextStream::open(host, &delegated).map(Some)
        }
        // Into the folder itself, for a bare name (Excel, fso4).
        "createtextfile" if folder => {
            let [name, overwrite, unicode] =
                ordered_arguments(host, args, ["filename", "overwrite", "unicode"])?;
            let file = child_path(host, &path.borrow(), &text(host, name)?);
            let mut delegated = vec![positional(Variant::from_utf16_units(&file))];
            delegated.push(positional(
                overwrite
                    .cloned()
                    .unwrap_or_else(|| Variant::from_bool(true)),
            ));
            delegated.extend(unicode.cloned().map(positional));
            super::TextStream::create(host, &delegated).map(Some)
        }
        "move" => {
            let [destination] = ordered_arguments(host, args, ["destination"])?;
            let destination = destination.ok_or_else(|| fault(host, 449))?;
            let op = if folder {
                "fso_move_folder"
            } else {
                "fso_move_file"
            };
            let from = com_file_path(host, Some(&current), op, true)?;
            let mut to = com_file_path(host, Some(destination), op, true)?;
            let mut shown = text(host, Some(destination))?;
            // Either moves into an existing folder only when it is named with a trailing
            // separator (MoveFile, MoveFolder).
            let into = shown.last().copied().is_some_and(is_separator);
            let name = windows_file_name(&path.borrow()).to_vec();
            if into {
                to.push(from.file_name().ok_or_else(|| fault(host, 53))?);
                if !shown.last().copied().is_some_and(is_separator) {
                    shown.push(separator(host));
                }
                shown.extend(name);
            }
            let operation = if folder { "movefolder" } else { "movefile" };
            file_operation(
                host,
                operation,
                &[positional(current), positional(destination.clone())],
            )?;
            *path.borrow_mut() = shown_path(host, &to, shown);
            Ok(Some(Variant::empty()))
        }
        _ => Ok(None),
    }
}

/// `File.Name = ...` and `Folder.Name = ...`: renames within the parent folder; the object
/// follows its file.
pub(super) fn rename_entry(
    host: &StandardHostServices,
    folder: bool,
    path: &RefCell<Vec<u16>>,
    args: &[DynamicCallArg],
) -> HalResult<Variant> {
    let op = if folder {
        "fso_rename_folder"
    } else {
        "fso_rename_file"
    };
    let name = args
        .last()
        .and_then(|arg| arg.value.as_ref())
        .map(|value| value.variant().clone())
        .ok_or_else(|| fault(host, 449))?;
    let name = text(host, Some(&name))?;
    if name.is_empty() || name.iter().copied().any(is_separator) {
        return Err(fault(host, 5));
    }
    let current = path.borrow().clone();
    let mut shown = parent_folder_name(&current);
    if !shown.last().copied().is_some_and(is_separator) {
        shown.push(separator(host));
    }
    shown.extend(&name);
    let from = com_file_path(host, Some(&Variant::from_utf16_units(&current)), op, true)?;
    let to = com_file_path(host, Some(&Variant::from_utf16_units(&shown)), op, true)?;
    // Its own name in another case is taken too (Excel: 58 for "A.TXT" on a.txt, fso3).
    if host.files.exists(&to) {
        return Err(fault(host, 58));
    }
    let mut renamed = to.clone();
    renamed.set_file_name(String::from_utf16_lossy(&name));
    host.files
        .rename(&from, &renamed)
        .map_err(|error| com_file_error(host, op, &renamed, error))?;
    *path.borrow_mut() = shown_path(host, &renamed, shown);
    Ok(Variant::empty())
}

/// `File.Attributes = ...` and `Folder.Attributes = ...`: SetAttr with the attributes that can be
/// set; the rest (a folder's Directory bit) keep.
pub(super) fn set_entry_attributes(
    host: &StandardHostServices,
    path: &[u16],
    args: &[DynamicCallArg],
) -> HalResult<Variant> {
    const SETTABLE: i32 = 1 | 2 | 4 | 32;
    let [value] = ordered_arguments(host, args, ["pfa"])?;
    let value = value.ok_or_else(|| fault(host, 449))?;
    let bits = super::text_stream::long_arg(host, Some(value), 0)? & SETTABLE;
    authorize_host_operation(
        Capability::FsWrite,
        "fso_set_attributes",
        &String::from_utf16_lossy(path),
    )?;
    host.set_attr_variant(Variant::from_utf16_units(path), Variant::from_i32(bits))?;
    Ok(Variant::empty())
}

/// `Folders.Add(name)`: creates the subfolder, as CreateFolder does, and returns it.
pub(super) fn add_folder(
    host: &StandardHostServices,
    path: &[u16],
    args: &[DynamicCallArg],
) -> HalResult<Variant> {
    let [name] = ordered_arguments(host, args, ["name"])?;
    let folder = child_path(host, path, &text(host, name)?);
    entry(
        host,
        "createfolder",
        &[positional(Variant::from_utf16_units(&folder))],
    )?
    .ok_or_else(|| fault(host, 5))
}

pub(super) fn entry_property(
    host: &StandardHostServices,
    folder: bool,
    path: &[u16],
    member: &str,
    args: &[DynamicCallArg],
) -> HalResult<Option<Variant>> {
    if !args.is_empty() {
        return Ok(None);
    }
    let path_value = || Variant::from_utf16_units(path);
    Ok(Some(match member {
        "path" => path_value(),
        "name" => Variant::from_utf16_units(windows_file_name(path)),
        // The volume keeps no 8.3 names, as GetShortPathName answers.
        "shortpath" => path_value(),
        "shortname" => Variant::from_utf16_units(windows_file_name(path)),
        "drive" => return super::drive::of_path(host, path).map(Some),
        "files" | "subfolders" if folder => {
            return BuiltinObject::Entries {
                folders: member == "subfolders",
                path: path.to_vec(),
            }
            .retain(host)
            .map(Some);
        }
        // Read as FileDateTime and GetAttr read the same path; Attributes is the FileAttribute
        // enum, a Long.
        "datelastmodified" => {
            authorize_host_operation(
                Capability::FsRead,
                "fso_modified",
                &String::from_utf16_lossy(path),
            )?;
            host.file_date_time_variant(path_value())?
        }
        "attributes" => {
            authorize_host_operation(
                Capability::FsRead,
                "fso_attributes",
                &String::from_utf16_lossy(path),
            )?;
            let bits = host.get_attr_variant(path_value())?;
            coerce_to(&bits, VarType::Long).map_err(|_| fault(host, 13))?
        }
        "parentfolder" => {
            let parent = parent_folder_name(path);
            if parent.is_empty() {
                return Ok(Some(Variant::nothing()));
            }
            return BuiltinObject::Entry {
                folder: true,
                path: parent.into(),
            }
            .retain(host)
            .map(Some);
        }
        // A folder's size is "the size, in bytes, of all files and subfolders contained in
        // the folder" (VBA reference).
        "size" => {
            const OPERATION: &str = "fso_size";
            let mapped = com_file_path(host, Some(&path_value()), OPERATION, false)?;
            let length = if folder {
                tree_size(host, &mapped)
            } else {
                host.files.len(&mapped, true)
            }
            .map_err(|error| com_file_error(host, OPERATION, &mapped, error))?;
            i32::try_from(length)
                .map_or_else(|_| Variant::from_f64(length as f64), Variant::from_i32)
        }
        "isrootfolder" if folder => Variant::from_bool(parent_folder_name(path).is_empty()),
        // Local times in whole seconds, as DateLastModified (FileDateTime) reads them (Excel,
        // fso4). A file system that keeps no birth time gives the modification time for
        // DateCreated.
        "datecreated" | "datelastaccessed" => {
            const OPERATION: &str = "fso_file_times";
            let mapped = com_file_path(host, Some(&path_value()), OPERATION, false)?;
            // The virtual tree keeps only the time of the last change.
            if host.files.is_virtual() {
                return host.file_date_time_variant(path_value()).map(Some);
            }
            let meta = fs::metadata(&mapped)
                .map_err(|error| com_file_error(host, OPERATION, &mapped, error))?;
            let time = if member == "datecreated" {
                meta.created().or_else(|_| meta.modified())
            } else {
                meta.accessed()
            }
            .map_err(|error| com_file_error(host, OPERATION, &mapped, error))?;
            Variant::from_date_f64(file_time_to_local_vba_serial(time))
        }
        _ => return Ok(None),
    }))
}
