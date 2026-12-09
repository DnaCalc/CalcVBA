//! The FileSystemObject's drives: the mapped drive letters, each a fixed NTFS drive to VBA
//! (Excel 16.0.20625, portable-host-shm1/fso5).

use calcvba_com::DynamicCallArg;
use calcvba_runtime::{Variant, variant_to_vba_string};

use super::{BuiltinObject, com_file_path, fault, ordered_arguments};
use crate::adapters::standard::StandardHostServices;
use crate::error::HalError;
use crate::{Capability, capability::authorize_host_operation};
use crate::{CapabilityId, HalResult};

/// What a drive argument names.
enum Spec {
    Letter(char),
    /// A UNC name.
    Share,
    /// Neither: a folder's path or no text.
    Other,
}

/// `C`, `C:` and `C:\` name the drive C.
fn parse(text: &[u16]) -> Spec {
    let separator = |unit: &u16| *unit == u16::from(b'\\') || *unit == u16::from(b'/');
    if let [first, second, ..] = text
        && separator(first)
        && separator(second)
    {
        return Spec::Share;
    }
    let letter = |unit: u16| {
        u8::try_from(unit)
            .ok()
            .filter(u8::is_ascii_alphabetic)
            .map(|letter| char::from(letter.to_ascii_uppercase()))
    };
    let named = match text {
        [unit] => letter(*unit),
        [unit, colon, rest @ ..] if *colon == u16::from(b':') => match rest {
            [] => letter(*unit),
            [end] if separator(end) => letter(*unit),
            _ => None,
        },
        _ => None,
    };
    named.map_or(Spec::Other, Spec::Letter)
}

fn spec(host: &StandardHostServices, args: &[DynamicCallArg], parameter: &str) -> HalResult<Spec> {
    let [value] = ordered_arguments(host, args, [parameter])?;
    let value = value.ok_or_else(|| fault(host, 449))?;
    let text = variant_to_vba_string(value).map_err(|_| fault(host, 13))?;
    Ok(parse(text.payload_units()))
}

fn refused(host: &StandardHostServices) -> HalError {
    host.unsupported(CapabilityId::FileSystemIo, "fso_drive")
}

/// The mapped drive letters, in order.
fn letters(host: &StandardHostServices) -> HalResult<Vec<char>> {
    authorize_host_operation(Capability::FsRead, "fso_drive_letters", "mapped drives")?;
    if !host.uses_windows_paths() {
        return Err(refused(host));
    }
    Ok(('A'..='Z')
        .filter(|&letter| host.drive_is_mapped(letter))
        .collect())
}

/// `GetDrive(DriveSpec)`, `DriveExists(DriveSpec)` and `Drives` of the FileSystemObject.
pub(super) fn call(
    host: &StandardHostServices,
    member: &str,
    args: &[DynamicCallArg],
) -> HalResult<Option<Variant>> {
    match member {
        "drives" if args.is_empty() => {
            letters(host)?;
            BuiltinObject::Drives.retain(host).map(Some)
        }
        "driveexists" => {
            let mapped = letters(host)?;
            let exists = matches!(spec(host, args, "drivespec")?,
                Spec::Letter(letter) if mapped.contains(&letter));
            Ok(Some(Variant::from_bool(exists)))
        }
        "getdrive" => get(host, args, "drivespec").map(Some),
        _ => Ok(None),
    }
}

fn get(
    host: &StandardHostServices,
    args: &[DynamicCallArg],
    parameter: &str,
) -> HalResult<Variant> {
    let mapped = letters(host)?;
    match spec(host, args, parameter)? {
        Spec::Letter(letter) if mapped.contains(&letter) => {
            BuiltinObject::Drive(letter).retain(host)
        }
        Spec::Letter(_) => Err(fault(host, 68)),
        Spec::Share => Err(fault(host, 76)),
        Spec::Other => Err(fault(host, 5)),
    }
}

/// A File's or Folder's `Drive`.
pub(super) fn of_path(host: &StandardHostServices, path: &[u16]) -> HalResult<Variant> {
    letters(host)?;
    match path.get(..2).map(parse) {
        Some(Spec::Letter(letter)) => BuiltinObject::Drive(letter).retain(host),
        _ => Err(refused(host)),
    }
}

/// The members of the `Drives` collection; `For Each` visits [`items`].
pub(super) fn collection(
    host: &StandardHostServices,
    member: &str,
    args: &[DynamicCallArg],
) -> HalResult<Variant> {
    match member {
        "count" if args.is_empty() => Ok(Variant::from_i32(
            i32::try_from(letters(host)?.len()).map_err(|_| fault(host, 6))?,
        )),
        "item" => get(host, args, "key"),
        _ => Err(fault(host, 438)),
    }
}

pub(super) fn items(host: &StandardHostServices) -> HalResult<Vec<Variant>> {
    letters(host)?
        .into_iter()
        .map(|letter| BuiltinObject::Drive(letter).retain(host))
        .collect()
}

/// A Drive's properties. Its space and serial number are the host file system's.
pub(super) fn property(
    host: &StandardHostServices,
    letter: char,
    member: &str,
    args: &[DynamicCallArg],
) -> HalResult<Variant> {
    /// DriveTypeConst's Fixed.
    const FIXED: i32 = 2;
    if !args.is_empty() {
        return Err(fault(host, 438));
    }
    let root = format!("{letter}:\\");
    Ok(match member {
        "path" => Variant::from_string(&root[..2]),
        "driveletter" => Variant::from_string(letter.to_string()),
        "drivetype" => Variant::from_i32(FIXED),
        "filesystem" => Variant::from_string("NTFS"),
        "isready" => {
            authorize_host_operation(Capability::FsRead, "fso_drive_ready", &root)?;
            Variant::from_bool(host.drive_is_mapped(letter))
        }
        "sharename" | "volumename" => Variant::from_string(""),
        "rootfolder" => {
            return BuiltinObject::Entry {
                folder: true,
                path: root.encode_utf16().collect::<Vec<_>>().into(),
            }
            .retain(host);
        }
        "totalsize" | "freespace" | "availablespace" | "serialnumber" => {
            let path = com_file_path(
                host,
                Some(&Variant::from_string(root.as_str())),
                "fso_drive",
                false,
            )?;
            let volume = volume(&path).ok_or_else(|| refused(host))?;
            match member {
                "totalsize" => Variant::from_f64(volume.total),
                "freespace" => Variant::from_f64(volume.free),
                "availablespace" => Variant::from_f64(volume.available),
                _ => Variant::from_i32(volume.serial),
            }
        }
        _ => return Err(fault(host, 438)),
    })
}

/// A host file system's size in bytes and its identity.
struct Volume {
    total: f64,
    free: f64,
    available: f64,
    serial: i32,
}

#[cfg(unix)]
fn volume(path: &std::path::Path) -> Option<Volume> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let serial = std::fs::metadata(path).ok()?.dev() as i32;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: the path is NUL-terminated and both pointers are live for the call; a zero result
    // means statvfs initialized the whole structure.
    let stats = unsafe {
        if libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) != 0 {
            return None;
        }
        stats.assume_init()
    };
    let bytes = |blocks: f64| blocks * stats.f_frsize as f64;
    Some(Volume {
        total: bytes(stats.f_blocks as f64),
        free: bytes(stats.f_bfree as f64),
        available: bytes(stats.f_bavail as f64),
        serial,
    })
}

#[cfg(not(unix))]
fn volume(_path: &std::path::Path) -> Option<Volume> {
    None
}
