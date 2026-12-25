//! `file:` URIs as editors write them, and the paths they name.

use std::path::{Path, PathBuf};

/// The path a `file:` URI names; `None` for another scheme or a remote host.
pub fn to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let decoded = decode(rest)?;
    if cfg!(windows) {
        if let Some(path) = decoded.strip_prefix('/') {
            return Some(PathBuf::from(path.replace('/', "\\")));
        }
        return Some(PathBuf::from(format!("\\\\{}", decoded.replace('/', "\\"))));
    }
    decoded.starts_with('/').then(|| PathBuf::from(decoded))
}

/// The `file:` URI of a path.
pub fn from_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    // Rust's canonical paths on Windows start with `\\?\`, which no editor uses.
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    if cfg!(windows) {
        let text = text.replace('\\', "/");
        return match text.strip_prefix("//") {
            Some(share) => format!("file://{}", encode(share)),
            None => format!("file:///{}", encode(&text)),
        };
    }
    format!("file://{}", encode(text))
}

fn decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = text.get(at + 1..at + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(byte));
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    #[test]
    fn a_path_with_spaces_and_accents_comes_back() {
        let path = Path::new("/home/a b/Größe#1.bas");
        let uri = from_path(path);
        assert_eq!(uri, "file:///home/a%20b/Gr%C3%B6%C3%9Fe%231.bas");
        assert_eq!(to_path(&uri).as_deref(), Some(path));
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_path_comes_back_however_its_colon_is_written() {
        let path = Path::new(r"C:\a b\Module1.bas");
        assert_eq!(to_path(&from_path(path)).as_deref(), Some(path));
        assert_eq!(
            to_path("file:///C%3A/a%20b/Module1.bas").as_deref(),
            Some(path)
        );
    }

    #[test]
    fn other_schemes_and_bad_escapes_name_no_path() {
        assert_eq!(to_path("untitled:Module1.bas"), None);
        assert_eq!(to_path("file:///a%zz"), None);
    }
}
