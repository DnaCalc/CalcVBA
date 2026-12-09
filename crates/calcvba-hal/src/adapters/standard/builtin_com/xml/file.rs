//! `load` and `save`: the files a document is read from and written to.

use calcvba_com::call::ComFault;
use calcvba_runtime::Variant;

use super::super::com_file_path;
use super::dom::ParseError;
use crate::adapters::standard::StandardHostServices;
use crate::{Capability, HalResult, capability::authorize_host_operation, model::CapabilityId};

const OPERATION: &str = "xml_load";

/// The text of the file `source` names, or why it cannot be read. A path or a file: URL goes
/// through the file facet; other URLs need the network and are refused.
pub(super) fn read_file(
    host: &StandardHostServices,
    source: &str,
) -> HalResult<Result<String, ParseError>> {
    let lower = source.to_ascii_lowercase();
    if ["http:", "https:", "ftp:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
    {
        authorize_host_operation(Capability::Network, OPERATION, source)?;
        return Err(host.unsupported(CapabilityId::ComActivationDispatch, OPERATION));
    }
    let path = if lower.starts_with("file://") {
        file_url_path(host, &source["file://".len()..])
            .ok_or_else(|| host.unsupported(CapabilityId::FileSystemIo, OPERATION))?
    } else {
        source.to_owned()
    };
    let path = Variant::from_string(path.as_str());
    let path = com_file_path(host, Some(&path), OPERATION, false)?;
    Ok(match host.files.read(&path) {
        Ok(bytes) => decode(&bytes).ok_or_else(|| ParseError {
            unknown: true,
            url: source.to_owned(),
            ..ParseError::default()
        }),
        // Excel, portable-host-shm1 xmlerr: a missing file.
        Err(_) => Err(ParseError {
            code: 0x800C_0006_u32 as i32,
            reason: "The system cannot locate the object specified.\r\n".into(),
            url: source.to_owned(),
            ..ParseError::default()
        }),
    })
}

/// Writes a saved document to the file `path` names.
pub(super) fn write_file(
    host: &StandardHostServices,
    six: bool,
    path: &str,
    bytes: &[u8],
) -> HalResult<()> {
    let name = Variant::from_string(path);
    let path = com_file_path(host, Some(&name), "xml_save", true)?;
    host.files
        .write(&path, bytes, host.file_time())
        .map_err(|failed| match failed.kind() {
            std::io::ErrorKind::NotFound => error(
                host,
                six,
                0x8007_0003_u32 as i32,
                "The system cannot find the path specified.\r\n",
            ),
            _ => super::super::com_file_error(host, "xml_save", &path, failed),
        })
}

/// The URL of the file `path` names, as `url` gives it (Excel, portable-host-cpa1 c6b).
pub(super) fn file_url(host: &StandardHostServices, path: &str) -> String {
    if path.contains("://") {
        return path.to_owned();
    }
    let name = Variant::from_string(path);
    let Ok(full) = com_file_path(host, Some(&name), OPERATION, false) else {
        return path.to_owned();
    };
    if !host.uses_windows_paths() {
        return format!("file://{}", full.display());
    }
    let full = host.windows_path_for_host(&full);
    let full = full.as_deref().unwrap_or(path).replace('\\', "/");
    match full.strip_prefix("//") {
        Some(share) => format!("file://{share}"),
        None => format!("file:///{full}"),
    }
}

/// An error with MSXML's own number and text.
pub(super) fn error(
    host: &StandardHostServices,
    six: bool,
    number: i32,
    text: &str,
) -> crate::HalError {
    let library = if six { "msxml6.dll" } else { "msxml3.dll" };
    host.com_call_fault(
        "dispatch_invoke",
        ComFault {
            description: Some(text.into()),
            source: Some(library.into()),
            ..ComFault::number(number)
        },
    )
}

/// The path a "file://" URL names (RFC 8089), given what follows "file://": an empty or
/// "localhost" authority is the local machine, with "/C:/..." a drive path in the Windows
/// persona and "/tmp/..." an absolute path natively; another authority is a UNC server in the
/// Windows persona. `None` for what this mapping does not settle: a native UNC authority, a
/// Windows-persona path without a drive, or an escape that is not an ASCII character.
fn file_url_path(host: &StandardHostServices, rest: &str) -> Option<String> {
    let split = rest.find('/').unwrap_or(rest.len());
    let (authority, path) = rest.split_at(split);
    let path = percent_decoded(path)?;
    let windows = host.uses_windows_paths();
    if !authority.is_empty() && !authority.eq_ignore_ascii_case("localhost") {
        let valid = authority
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'));
        return (windows && valid).then(|| format!("\\\\{authority}{path}"));
    }
    if !windows {
        return Some(path);
    }
    let drive = path.strip_prefix('/')?;
    let bytes = drive.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        .then(|| drive.to_owned())
}

/// `text` with each "%XX" escape of an ASCII character decoded; `None` for a malformed escape
/// or one of a non-ASCII byte, whose character encoding the URL does not state.
fn percent_decoded(text: &str) -> Option<String> {
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find('%') {
        decoded.push_str(&rest[..index]);
        let byte = u8::from_str_radix(rest.get(index + 1..index + 3)?, 16).ok()?;
        if !byte.is_ascii() || rest.as_bytes()[index + 1] == b'+' {
            return None;
        }
        decoded.push(char::from(byte));
        rest = &rest[index + 3..];
    }
    decoded.push_str(rest);
    Some(decoded)
}

/// An XML file's text: a byte order mark (UTF-8, UTF-16) or the declared encoding (UTF-8 when
/// none is declared); `None` for an encoding the portable DOM does not read.
pub(super) fn decode(bytes: &[u8]) -> Option<String> {
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let (units, odd) = rest.as_chunks::<2>();
        odd.is_empty()
            .then(|| String::from_utf16(&units.iter().copied().map(unit).collect::<Vec<_>>()))?
            .ok()
    };
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8(rest.to_vec()).ok();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, u16::from_be_bytes);
    }
    match declared_encoding(bytes)
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "" | "utf-8" | "utf8" => String::from_utf8(bytes.to_vec()).ok(),
        "iso-8859-1" | "latin1" => Some(bytes.iter().copied().map(char::from).collect()),
        "windows-1252" | "us-ascii" => calcvba_runtime::ansi::decode_codepage(bytes, 1252, false),
        _ => None,
    }
}

/// The `encoding` of a leading `<?xml ...?>` declaration.
fn declared_encoding(bytes: &[u8]) -> Option<String> {
    let declaration = bytes.strip_prefix(b"<?xml")?;
    let end = declaration.windows(2).position(|pair| pair == b"?>")?;
    let declaration = std::str::from_utf8(&declaration[..end]).ok()?;
    let (_, rest) = declaration.split_once("encoding")?;
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let (value, _) = rest[1..].split_once(quote)?;
    Some(value.to_owned())
}
