//! FindFirstFile, FindFirstFileExW, FindNextFile and FindClose over the Windows path map: a
//! search lists what `Dir` lists for the same pattern (every entry, `.` and `..` included), in
//! the same order, and hands out one WIN32_FIND_DATA per call.

use super::StandardHostServices;
use super::filesystem::{dir_listing, ntfs_name_key};
use crate::HalError;
use crate::model::CapabilityId;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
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
    open: BTreeMap<usize, FindSearch>,
}

/// FindFirstFile returns one record and remembers the next matching entry.
/// FindNextFile fills a 4 KiB block before returning its next record. New names
/// enter a later block only if they sort after the already buffered names.
#[derive(Debug)]
struct FindSearch {
    pattern: String,
    folder: PathBuf,
    modified: Option<SystemTime>,
    pending: VecDeque<FoundEntry>,
    unread: VecDeque<FoundEntry>,
    last: (bool, Vec<u16>),
    filled_block: bool,
    exhausted: bool,
    basic: bool,
}

struct FindListing {
    folder: PathBuf,
    entries: Vec<FoundEntry>,
}

fn name_key(name: &str) -> (bool, Vec<u16>) {
    (!matches!(name, "." | ".."), ntfs_name_key(name))
}

fn modified(folder: &Path) -> Option<SystemTime> {
    std::fs::metadata(folder).ok()?.modified().ok()
}

impl FoundEntry {
    /// FILE_ID_BOTH_DIR_INFORMATION's fixed fields, plus aligned UTF-16 name.
    fn directory_record_bytes(&self) -> usize {
        (104 + self.name.encode_utf16().count() * 2).next_multiple_of(8)
    }
}

impl FindSearch {
    fn new(
        pattern: String,
        folder: PathBuf,
        first: &FoundEntry,
        mut unread: VecDeque<FoundEntry>,
        basic: bool,
    ) -> Self {
        let pending: VecDeque<_> = unread.pop_front().into_iter().collect();
        Self {
            pattern,
            modified: modified(&folder),
            folder,
            last: name_key(&pending.back().unwrap_or(first).name),
            exhausted: pending.is_empty() && first.alternate.is_none(),
            pending,
            unread,
            filled_block: false,
            basic,
        }
    }

    fn next(&mut self, host: &StandardHostServices) -> Result<Option<FoundEntry>, HalError> {
        if !self.exhausted && (!self.filled_block || self.pending.is_empty()) {
            self.fill(host)?;
        }
        Ok(self.pending.pop_front().map(|mut entry| {
            if self.basic {
                entry.alternate = None;
            }
            entry
        }))
    }

    fn fill(&mut self, host: &StandardHostServices) -> Result<(), HalError> {
        let changed_at = modified(&self.folder);
        if changed_at != self.modified || changed_at.is_none() {
            self.unread = match host.find_entries(&self.pattern)? {
                Ok(listing) => listing
                    .entries
                    .into_iter()
                    .skip_while(|entry| name_key(&entry.name) <= self.last)
                    .collect(),
                Err(_) => VecDeque::new(),
            };
            self.modified = changed_at;
        }
        let mut bytes = self
            .pending
            .iter()
            .map(FoundEntry::directory_record_bytes)
            .sum::<usize>();
        while let Some(entry) = self.unread.front() {
            bytes += entry.directory_record_bytes();
            if bytes > 4096 {
                break;
            }
            self.pending
                .push_back(self.unread.pop_front().expect("next directory entry"));
        }
        if let Some(last) = self.pending.back() {
            self.last = name_key(&last.name);
        }
        self.filled_block = true;
        self.exhausted = self.unread.is_empty();
        Ok(())
    }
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
    /// Wildcards before the last component, forward slashes and relative or UNC names are
    /// refused. A file used as a folder returns 267 (Decl5Safe).
    fn find_entries(&self, text: &str) -> Result<Result<FindListing, i32>, HalError> {
        use super::windows_paths::alternate_name;
        let capability = CapabilityId::FileSystemIo;
        if !self.supports(capability) || !self.uses_windows_paths() {
            return Err(self.unsupported(capability, "declare_find_file"));
        }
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
            return Ok(Err(if self.files.is_dir(&map(text)?) { 2 } else { 3 }));
        }
        let folder = map(&text[..last + 1])?;
        if !self.files.is_dir(&folder) {
            return Ok(Err(if self.files.entry_exists(&folder) {
                267
            } else {
                3
            }));
        }
        let target = map(text)?;
        const ALL: i32 = 2 | 4 | 16;
        let names =
            dir_listing(&self.files, text, &target, ALL, true).map_err(|_| self.find_refused())?;
        if names.is_empty() {
            return Ok(Err(2));
        }
        let all = self.files.names(&folder).map_err(|_| self.find_refused())?;
        let aliases = self.files.short_aliases(&folder, &all);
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
            let alternate = alternate_name(&name, &aliases).map(str::to_owned);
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
        Ok(Ok(FindListing { folder, entries }))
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
        let result = text.ok_or_else(|| self.find_refused()).and_then(|pattern| {
            let FindListing { folder, entries } = match self.find_entries(&pattern)? {
                Ok(listing) => listing,
                Err(code) => return Ok(Err(code)),
            };
            let mut unread: VecDeque<_> = entries.into();
            let mut first = unread.pop_front().ok_or_else(|| self.find_refused())?;
            let search = FindSearch::new(pattern, folder, &first, unread, basic);
            if basic {
                first.alternate = None;
            }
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
            searches.open.insert(handle, search);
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
                let search = state.find_searches.open.get_mut(&handle)?;
                Some(search.next(self))
            });
        match next {
            Some(Ok(Some(entry))) => {
                // SAFETY: the Declare plan checked the record holds a WIN32_FIND_DATA.
                match unsafe { self.write_find_data(&entry, output, wide) } {
                    Ok(()) => 1,
                    Err(error) => {
                        self.refuse_declare(error);
                        0
                    }
                }
            }
            Some(Ok(None)) => {
                self.last_dll_error.set(18);
                0
            }
            Some(Err(error)) => {
                self.refuse_declare(error);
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
