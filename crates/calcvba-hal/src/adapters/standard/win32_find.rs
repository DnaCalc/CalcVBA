//! FindFirstFile, FindFirstFileExW, FindNextFile and FindClose over the Windows path map: a
//! search lists what `Dir` lists for the same pattern (every entry, `.` and `..` included), in
//! the same order, and hands out one WIN32_FIND_DATA per call.

use super::StandardHostServices;
use super::filesystem::dir_listing;
use crate::HalError;
use crate::model::CapabilityId;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::SystemTime;

use calcvba_runtime::win32_declare::{FIND_DATA_ANSI_BYTES, FIND_DATA_WIDE_BYTES};

/// One entry a search returns.
#[derive(Clone, Debug)]
pub(super) struct FoundEntry {
    attributes: u32,
    created: u64,
    accessed: u64,
    written: u64,
    size: u64,
    name: String,
    /// The 8.3 name Windows keeps beside a name that is not one.
    alternate: Option<String>,
}

/// The open searches, by handle.
#[derive(Debug, Default)]
pub(super) struct FindSearches {
    next: usize,
    open: BTreeMap<usize, std::collections::VecDeque<FoundEntry>>,
}

/// FILETIME: 100-nanosecond intervals since 1601-01-01 UTC.
fn file_time(time: SystemTime) -> u64 {
    const UNIX_EPOCH_AS_FILETIME: i128 = 116_444_736_000_000_000;
    let intervals = match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(after) => after.as_nanos() as i128 / 100,
        Err(before) => -(before.duration().as_nanos() as i128 / 100),
    };
    (UNIX_EPOCH_AS_FILETIME + intervals).clamp(0, i128::from(u64::MAX)) as u64
}

impl StandardHostServices {
    fn find_refused(&self) -> HalError {
        self.unsupported(CapabilityId::FileSystemIo, "declare_find_file")
    }

    /// The entries FindFirstFile(`text`) returns, or the error code Excel 16.0.20625 read
    /// (vbe2, find1v.bas): 2 when nothing matches in an existing folder or the name ends in a
    /// separator, 3 for an empty name or a missing folder. A drive's root has no `.` or `..`.
    /// A name with a wildcard before its last component, a forward slash, a relative or UNC name
    /// and a file used as a folder are refused: Excel was not asked.
    fn find_entries(&self, text: Option<&str>) -> Result<Result<Vec<FoundEntry>, i32>, HalError> {
        use super::windows_paths::{ShortName, short_name};
        let capability = CapabilityId::FileSystemIo;
        if !self.supports(capability) || !self.uses_windows_paths() {
            return Err(self.unsupported(capability, "declare_find_file"));
        }
        let text = text.ok_or_else(|| self.find_refused())?;
        if text.is_empty() {
            return Ok(Err(3));
        }
        let bytes = text.as_bytes();
        let last = text.rfind('\\').unwrap_or(0);
        let full = bytes.len() > 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\'
            && !text[..last].contains(['*', '?'])
            && !text.contains('/');
        if !full {
            return Err(self.find_refused());
        }
        let map = |text: &str| {
            self.map_path(text, capability, "dir", false)
                .map_err(|_| self.find_refused())
        };
        if last + 1 == text.len() {
            return if self.files.is_dir(&map(text)?) {
                Ok(Err(2))
            } else {
                Err(self.find_refused())
            };
        }
        let target = map(text)?;
        let folder = map(&text[..last + 1])?;
        if !self.files.is_dir(&folder) {
            return if self.files.entry_exists(&folder) {
                Err(self.find_refused())
            } else {
                Ok(Err(3))
            };
        }
        const ALL: i32 = 2 | 4 | 16;
        let names =
            dir_listing(&self.files, text, &target, ALL, true).map_err(|_| self.find_refused())?;
        if names.is_empty() {
            return Ok(Err(2));
        }
        let all = self.files.names(&folder).map_err(|_| self.find_refused())?;
        let mut entries = Vec::with_capacity(names.len());
        for name in names {
            let path = match name.as_str() {
                "." => folder.clone(),
                ".." => folder
                    .parent()
                    .map(PathBuf::from)
                    .ok_or_else(|| self.find_refused())?,
                _ => folder.join(&name),
            };
            let meta = std::fs::metadata(&path).map_err(|_| self.find_refused())?;
            let bits = self
                .file_attributes(&path)
                .map_err(|_| self.find_refused())? as u32;
            let written = meta.modified().map_err(|_| self.find_refused())?;
            let alternate = match short_name(&name, &all) {
                ShortName::Generated(short) if !matches!(name.as_str(), "." | "..") => Some(short),
                _ => None,
            };
            entries.push(FoundEntry {
                // FILE_ATTRIBUTE_NORMAL (0x80) stands alone for an entry with no other bit.
                attributes: if bits == 0 { 0x80 } else { bits },
                created: file_time(meta.created().unwrap_or(written)),
                accessed: file_time(meta.accessed().unwrap_or(written)),
                written: file_time(written),
                size: if meta.is_dir() { 0 } else { meta.len() },
                name,
                alternate,
            });
        }
        Ok(Ok(entries))
    }

    /// FindFirstFile: a new search handle with the first entry written, INVALID_HANDLE_VALUE
    /// with the error code when nothing is found. `basic` (FindExInfoBasic) leaves the 8.3
    /// names out.
    pub(super) fn declare_find_first(
        &self,
        text: Option<String>,
        output: *mut u8,
        wide: bool,
        basic: bool,
    ) -> isize {
        let result = self.find_entries(text.as_deref()).and_then(|entries| {
            let mut entries: std::collections::VecDeque<FoundEntry> = match entries {
                Ok(entries) => entries.into(),
                Err(code) => return Ok(Err(code)),
            };
            if basic {
                for entry in &mut entries {
                    entry.alternate = None;
                }
            }
            let first = entries.pop_front().ok_or_else(|| self.find_refused())?;
            // SAFETY: the Declare plan checked the record holds a WIN32_FIND_DATA.
            unsafe { self.write_find_data(&first, output, wide) }?;
            let mut state = self
                .dynlink_state
                .try_borrow_mut()
                .map_err(|_| self.find_refused())?;
            let searches = &mut state.find_searches;
            // Search handles are nonzero multiples of four, as kernel handles are.
            searches.next += 4;
            let handle = 0x1000 + searches.next;
            searches.open.insert(handle, entries);
            Ok(Ok(handle))
        });
        match result {
            Ok(Ok(handle)) => handle as isize,
            Ok(Err(code)) => {
                self.last_dll_error.set(code);
                -1
            }
            Err(error) => {
                self.refuse_declare(error);
                -1
            }
        }
    }

    /// FindNextFile: nonzero with the next entry written, 0 with ERROR_NO_MORE_FILES at the end.
    /// An unknown handle is refused.
    pub(super) fn declare_find_next(&self, handle: usize, output: *mut u8, wide: bool) -> i32 {
        let next = self
            .dynlink_state
            .try_borrow_mut()
            .ok()
            .and_then(|mut state| {
                let entries = state.find_searches.open.get_mut(&handle)?;
                Some(entries.pop_front())
            });
        match next {
            Some(Some(entry)) => {
                // SAFETY: the Declare plan checked the record holds a WIN32_FIND_DATA.
                match unsafe { self.write_find_data(&entry, output, wide) } {
                    Ok(()) => 1,
                    Err(error) => {
                        self.refuse_declare(error);
                        0
                    }
                }
            }
            Some(None) => {
                self.last_dll_error.set(18);
                0
            }
            None => {
                self.refuse_declare(self.find_refused());
                0
            }
        }
    }

    /// FindClose: nonzero once the search is closed; an unknown handle is refused.
    pub(super) fn declare_find_close(&self, handle: usize) -> i32 {
        let closed = self
            .dynlink_state
            .try_borrow_mut()
            .ok()
            .and_then(|mut state| state.find_searches.open.remove(&handle));
        if closed.is_some() {
            1
        } else {
            self.refuse_declare(self.find_refused());
            0
        }
    }

    /// Write one entry as WIN32_FIND_DATAA (the name in the active code page) or
    /// WIN32_FIND_DATAW, with its 8.3 name in cAlternateFileName when it has one.
    /// A name the code page cannot hold, or longer than MAX_PATH - 1, is refused.
    ///
    /// # Safety
    /// `output` is NULL or addresses a writable WIN32_FIND_DATAA (`wide` false) or
    /// WIN32_FIND_DATAW.
    unsafe fn write_find_data(
        &self,
        entry: &FoundEntry,
        output: *mut u8,
        wide: bool,
    ) -> Result<(), HalError> {
        if output.is_null() {
            return Err(self.find_refused());
        }
        let name: Vec<u8> = if wide {
            let units: Vec<u16> = entry.name.encode_utf16().collect();
            if units.len() > 259 {
                return Err(self.find_refused());
            }
            units.iter().flat_map(|unit| unit.to_le_bytes()).collect()
        } else {
            let codepage = calcvba_runtime::ansi::active_codepage()
                .unwrap_or(calcvba_runtime::ansi::DEFAULT_CODEPAGE);
            let (bytes, replaced) =
                calcvba_runtime::ansi::encode_codepage(&entry.name, codepage, false, b"?")
                    .ok_or_else(|| self.find_refused())?;
            if replaced || bytes.len() > 259 {
                return Err(self.find_refused());
            }
            bytes
        };
        let extent = if wide {
            FIND_DATA_WIDE_BYTES
        } else {
            FIND_DATA_ANSI_BYTES
        };
        let mut record = vec![0u8; extent];
        let mut put = |offset: usize, value: u32| {
            record[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        };
        put(0, entry.attributes);
        for (offset, time) in [
            (4, entry.created),
            (12, entry.accessed),
            (20, entry.written),
        ] {
            put(offset, time as u32);
            put(offset + 4, (time >> 32) as u32);
        }
        put(28, (entry.size >> 32) as u32);
        put(32, entry.size as u32);
        record[44..44 + name.len()].copy_from_slice(&name);
        if let Some(alternate) = &entry.alternate {
            // An 8.3 name is ASCII, at most twelve characters.
            let (at, width) = if wide { (44 + 520, 2) } else { (44 + 260, 1) };
            for (index, byte) in alternate.bytes().take(13).enumerate() {
                record[at + index * width] = byte;
            }
        }
        // SAFETY: the caller's record holds `extent` bytes.
        unsafe { std::ptr::copy_nonoverlapping(record.as_ptr(), output, extent) };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::file_time;
    use std::time::{Duration, SystemTime};

    #[test]
    fn file_times_count_from_1601() {
        assert_eq!(file_time(SystemTime::UNIX_EPOCH), 116_444_736_000_000_000);
        assert_eq!(
            file_time(SystemTime::UNIX_EPOCH + Duration::from_nanos(1_234)),
            116_444_736_000_000_012
        );
    }
}
