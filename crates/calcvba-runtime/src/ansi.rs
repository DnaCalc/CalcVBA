//! ANSI (system or project code page) ↔ Unicode conversion for byte-exact VBA string I/O.
//!
//! VBA 7.1 stores strings on disk, marshals them across `Declare` 'A' boundaries,
//! and computes `Chr`/`Asc`/`String`/`StrConv` against the active ANSI code page.
//!
//! When a project or host configures an explicit code page via [`enter_codepage`] /
//! [`with_codepage`], that code page is used deterministically on every platform.
//! Otherwise, Windows uses the host's `CP_ACP` via `WideCharToMultiByte` /
//! `MultiByteToWideChar` and non-Windows hosts default to Windows-1252.

use std::cell::Cell;

mod windows_tables;

/// Default ANSI code page when a project or host does not configure one off Windows.
pub const DEFAULT_CODEPAGE: u16 = 1252;

thread_local! {
    static ACTIVE_CODEPAGE: Cell<Option<u16>> = const { Cell::new(None) };
}

/// True if `codepage` is a supported single-byte or multibyte ANSI code page.
pub fn is_supported_codepage(codepage: u16) -> bool {
    codepage == DEFAULT_CODEPAGE
        || codepage::to_encoding(codepage)
            .is_some_and(|enc| enc != encoding_rs::UTF_16LE && enc != encoding_rs::UTF_16BE)
}

/// Decode bytes using a supported explicit code page. Strict decoding rejects invalid sequences.
pub fn decode_codepage(bytes: &[u8], codepage: u16, strict: bool) -> Option<String> {
    if codepage == DEFAULT_CODEPAGE {
        return Some(cp1252::decode(bytes));
    }
    if let Some(page) = windows_page(codepage) {
        return page
            .decode_units(bytes, strict)
            .map(|units| String::from_utf16_lossy(&units));
    }
    let encoding = configured::encoding_for(codepage)?;
    if strict {
        encoding
            .decode_without_bom_handling_and_without_replacement(bytes)
            .map(std::borrow::Cow::into_owned)
    } else {
        Some(encoding.decode_without_bom_handling(bytes).0.into_owned())
    }
}

/// Decode up to `limit` UTF-16 units and return the number of input bytes consumed.
/// Supports single-byte pages and the Windows double-byte tables in this module.
/// A malformed double-byte sequence consumes its lead byte only.
pub fn decode_codepage_prefix(
    bytes: &[u8],
    codepage: u16,
    limit: usize,
) -> Option<(Vec<u16>, usize)> {
    if let Some(page) = windows_page(codepage) {
        return page.decode_prefix(bytes, limit, InvalidSequence::ReplaceLead);
    }
    if codepage != DEFAULT_CODEPAGE && !configured::encoding_for(codepage)?.is_single_byte() {
        return None;
    }
    let used = bytes.len().min(limit);
    let text = decode_codepage(&bytes[..used], codepage, false)?;
    Some((text.encode_utf16().collect(), used))
}

/// Encode an explicit Windows code page and report whether a replacement was used.
pub fn encode_codepage(
    text: &str,
    codepage: u16,
    best_fit: bool,
    replacement: &[u8],
) -> Option<(Vec<u8>, bool)> {
    let mut output = Vec::with_capacity(text.len());
    let mut used_replacement = false;
    let page = windows_page(codepage);
    let encoder = if codepage == DEFAULT_CODEPAGE || page.is_some() {
        None
    } else {
        Some(configured::encoding_for(codepage)?)
    };
    for ch in text.chars() {
        let mut scalar = [0; 4];
        let utf8: &str = ch.encode_utf8(&mut scalar);
        let mut buffer = [0u8; 2];
        let encoded = match (encoder, page) {
            (Some(encoding), _) => {
                let (encoded, _, had_errors) = encoding.encode(utf8);
                (!had_errors).then_some(encoded)
            }
            (None, Some(page)) => page
                .encode_char(ch, &mut buffer)
                .map(|length| std::borrow::Cow::Borrowed(&buffer[..length])),
            (None, None) => {
                buffer[0] = cp1252::encode_char(ch);
                (ch == '?' || buffer[0] != b'?').then_some(std::borrow::Cow::Borrowed(&buffer[..1]))
            }
        };
        let encoded = encoded.filter(|bytes| {
            best_fit || decode_codepage(bytes, codepage, true).as_deref() == Some(utf8)
        });
        if let Some(bytes) = encoded {
            output.extend_from_slice(&bytes);
        } else {
            used_replacement = true;
            for _ in 0..ch.len_utf16() {
                output.extend_from_slice(replacement);
            }
        }
    }
    Some((output, used_replacement))
}

/// What Windows writes for a character no code page holds: one "?" for each of its UTF-16
/// units, so two for a character outside the Basic Multilingual Plane (Excel 16.0.20625,
/// StrConv of U+1F600: cp1.bas).
fn default_bytes(ch: char) -> impl Iterator<Item = u8> {
    std::iter::repeat_n(b'?', ch.len_utf16())
}

/// A single-byte Windows code page: Microsoft's MBTABLE and WCTABLE.
struct SingleByte {
    /// Bytes 0x80..=0xFF as UTF-16 units (the bytes below are ASCII). A byte the page leaves
    /// undefined has the control or private-use unit Windows gives it.
    high: [u16; 128],
    /// The byte for each unit outside ASCII the page writes, exactly or as a best fit, sorted.
    encode: &'static [(u16, u8)],
}

/// A double-byte Windows code page: Microsoft's tables as their differences from the WHATWG
/// encoding `base`.
struct DoubleByte {
    base: &'static encoding_rs::Encoding,
    lead_ranges: &'static [(u8, u8)],
    /// What Windows decodes a pair to that is no character of the page.
    default_unit: u16,
    /// Each single byte as a UTF-16 unit; a lead byte reads 0.
    single: [u16; 256],
    /// Lead and trail byte to unit, where `base` answers otherwise: runs of (first pair, first
    /// unit, length) whose pairs and units rise together, sorted.
    decode: &'static [(u16, u16, u16)],
    /// Unit to its byte or lead and trail byte, where `base` answers otherwise, as runs; 0x3F
    /// (for a unit other than "?") is a unit the page cannot write.
    encode: &'static [(u16, u16, u16)],
}

/// The value `runs` hold for `key`.
fn run_value(runs: &[(u16, u16, u16)], key: u16) -> Option<u16> {
    let (first, value, length) = *runs[..runs.partition_point(|run| run.0 <= key)].last()?;
    let offset = key - first;
    (offset < length).then(|| value + offset)
}

/// The WHATWG encoding's unit for a lead and trail byte, when it has one.
fn base_pair(base: &'static encoding_rs::Encoding, lead: u8, trail: u8) -> Option<u16> {
    let pair = [lead, trail];
    let (text, _) = base.decode_without_bom_handling(&pair);
    let mut units = text.encode_utf16();
    let first = units.next()?;
    (units.next().is_none() && first != 0xFFFD).then_some(first)
}

/// The WHATWG encoding's byte, or lead and trail byte, for a unit outside ASCII.
fn base_unit(base: &'static encoding_rs::Encoding, unit: u16) -> Option<u16> {
    let ch = char::from_u32(u32::from(unit))?;
    let mut utf8 = [0u8; 4];
    let (encoded, _, had_errors) = base.encode(ch.encode_utf8(&mut utf8));
    match (had_errors, &*encoded) {
        (false, &[byte]) => Some(u16::from(byte)),
        (false, &[lead, trail]) => Some(u16::from_be_bytes([lead, trail])),
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum WindowsPage {
    Single(&'static SingleByte),
    Double(&'static DoubleByte),
}

/// Microsoft's table for a Windows ANSI code page other than 1252.
fn windows_page(codepage: u16) -> Option<WindowsPage> {
    use windows_tables as t;
    Some(match codepage {
        874 => WindowsPage::Single(&t::CP874),
        932 => WindowsPage::Double(&t::CP932),
        936 => WindowsPage::Double(&t::CP936),
        949 => WindowsPage::Double(&t::CP949),
        950 => WindowsPage::Double(&t::CP950),
        1250 => WindowsPage::Single(&t::CP1250),
        1251 => WindowsPage::Single(&t::CP1251),
        1253 => WindowsPage::Single(&t::CP1253),
        1254 => WindowsPage::Single(&t::CP1254),
        1255 => WindowsPage::Single(&t::CP1255),
        1256 => WindowsPage::Single(&t::CP1256),
        1257 => WindowsPage::Single(&t::CP1257),
        1258 => WindowsPage::Single(&t::CP1258),
        _ => return None,
    })
}

impl SingleByte {
    fn decode_byte(&self, byte: u8) -> u16 {
        match byte.checked_sub(0x80) {
            Some(index) => self.high[usize::from(index)],
            None => u16::from(byte),
        }
    }

    fn encode_unit(&self, unit: u16) -> Option<u8> {
        if let Ok(ascii @ 0..0x80) = u8::try_from(unit) {
            return Some(ascii);
        }
        self.encode
            .binary_search_by_key(&unit, |&(from, _)| from)
            .ok()
            .map(|index| self.encode[index].1)
    }
}

impl DoubleByte {
    fn is_lead(&self, byte: u8) -> bool {
        self.lead_ranges
            .iter()
            .any(|&(low, high)| (low..=high).contains(&byte))
    }

    /// The unit Windows decodes a lead and trail byte to.
    fn decode_pair(&self, lead: u8, trail: u8) -> u16 {
        if trail < 0x40 {
            return self.default_unit;
        }
        run_value(self.decode, u16::from_be_bytes([lead, trail]))
            .or_else(|| base_pair(self.base, lead, trail))
            .unwrap_or(self.default_unit)
    }

    /// The byte (below 0x100) or lead and trail byte Windows writes for a unit.
    fn encode_unit(&self, unit: u16) -> Option<u16> {
        if unit < 0x80 {
            return Some(unit);
        }
        run_value(self.encode, unit)
            .or_else(|| base_unit(self.base, unit))
            .filter(|&code| code != 0x3F)
    }

    /// Whether a lead and trail byte are a character of the page: not what the default
    /// character stands in for.
    fn pair_is_character(&self, lead: u8, trail: u8) -> bool {
        let unit = self.decode_pair(lead, trail);
        unit != self.default_unit
            || self.encode_unit(unit) == Some(u16::from_be_bytes([lead, trail]))
    }
}

enum InvalidSequence {
    Reject,
    ReplacePair,
    ReplaceLead,
}

impl WindowsPage {
    fn is_lead(self, byte: u8) -> bool {
        match self {
            WindowsPage::Single(_) => false,
            WindowsPage::Double(page) => page.is_lead(byte),
        }
    }

    /// The bytes of one character in `buffer`, or `None` when the page cannot write it.
    fn encode_char(self, ch: char, buffer: &mut [u8; 2]) -> Option<usize> {
        let unit = u16::try_from(u32::from(ch)).ok()?;
        match self {
            WindowsPage::Single(page) => {
                buffer[0] = page.encode_unit(unit)?;
                Some(1)
            }
            WindowsPage::Double(page) => match page.encode_unit(unit)?.to_be_bytes() {
                [0, byte] => {
                    buffer[0] = byte;
                    Some(1)
                }
                pair => {
                    *buffer = pair;
                    Some(2)
                }
            },
        }
    }

    fn encode(self, chars: impl Iterator<Item = Option<char>>, out: &mut Vec<u8>) {
        let mut buffer = [0u8; 2];
        for ch in chars {
            match ch.and_then(|ch| self.encode_char(ch, &mut buffer)) {
                Some(length) => out.extend_from_slice(&buffer[..length]),
                None => out.extend(default_bytes(ch.unwrap_or('?'))),
            }
        }
    }

    fn decode_units(self, bytes: &[u8], strict: bool) -> Option<Vec<u16>> {
        let invalid = if strict {
            InvalidSequence::Reject
        } else {
            InvalidSequence::ReplacePair
        };
        self.decode_prefix(bytes, usize::MAX, invalid)
            .map(|(units, _)| units)
    }

    fn decode_prefix(
        self,
        bytes: &[u8],
        limit: usize,
        invalid: InvalidSequence,
    ) -> Option<(Vec<u16>, usize)> {
        let page = match self {
            WindowsPage::Single(page) => {
                let used = bytes.len().min(limit);
                let units = bytes[..used]
                    .iter()
                    .map(|&byte| page.decode_byte(byte))
                    .collect();
                return Some((units, used));
            }
            WindowsPage::Double(page) => page,
        };
        let mut units = Vec::with_capacity(bytes.len().min(limit));
        let mut used = 0;
        while used < bytes.len() && units.len() < limit {
            let byte = bytes[used];
            used += 1;
            if !page.is_lead(byte) {
                units.push(page.single[usize::from(byte)]);
            } else if let Some(trail) = bytes.get(used).copied().filter(|&trail| {
                trail != 0
                    && (matches!(invalid, InvalidSequence::ReplacePair)
                        || page.pair_is_character(byte, trail))
            }) {
                used += 1;
                units.push(page.decode_pair(byte, trail));
            } else if matches!(invalid, InvalidSequence::Reject) {
                return None;
            } else {
                // Windows leaves a NUL after a lead byte for the next unit to decode
                // (MultiByteToWideChar, Windows 11).
                units.push(page.default_unit);
            }
        }
        Some((units, used))
    }
}

/// Currently active project/host code-page override on this thread (`None` = host default).
pub fn active_codepage() -> Option<u16> {
    ACTIVE_CODEPAGE.with(Cell::get)
}

/// RAII guard restoring the previous thread-local code page on drop.
pub struct CodepageGuard {
    previous: Option<u16>,
}

impl Drop for CodepageGuard {
    fn drop(&mut self) {
        ACTIVE_CODEPAGE.with(|cell| cell.set(self.previous));
    }
}

/// Activate `codepage` on the owning VBA thread until the returned guard is dropped.
/// Passing `None` keeps the platform default (`CP_ACP` on Windows, 1252 elsewhere).
pub fn enter_codepage(codepage: Option<u16>) -> CodepageGuard {
    let previous = ACTIVE_CODEPAGE.with(|cell| cell.replace(codepage));
    CodepageGuard { previous }
}

/// Run `f` with `codepage` active on the owning VBA thread.
pub fn with_codepage<T>(codepage: Option<u16>, f: impl FnOnce() -> T) -> T {
    let _guard = enter_codepage(codepage);
    f()
}

/// True if `byte` is a DBCS lead byte in the active ANSI code page.
pub fn is_dbcs_lead_byte(byte: u8) -> bool {
    if let Some(cp) = active_codepage() {
        return is_dbcs_lead_byte_for(cp, byte);
    }
    #[cfg(target_os = "windows")]
    {
        windows_codec::is_dbcs_lead_byte(byte)
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// True if `byte` starts a two-byte character in the specified code page.
pub fn is_dbcs_lead_byte_for(codepage: u16, byte: u8) -> bool {
    windows_page(codepage).is_some_and(|page| page.is_lead(byte))
}

/// Whether the bytes below 128 stand for the same characters in the active code page: in
/// Windows-1252 and in every code page Windows takes as its own. A configured one may differ.
fn keeps_ascii() -> bool {
    active_codepage().is_none_or(|page| page == DEFAULT_CODEPAGE)
}

/// Encode a Unicode string to ANSI bytes in the active code page. No terminator.
pub fn ansi_encode(text: &str) -> Vec<u8> {
    if text.is_ascii() && keeps_ascii() {
        return text.as_bytes().to_vec();
    }
    if let Some(cp) = active_codepage() {
        return if cp == DEFAULT_CODEPAGE {
            cp1252::encode(text)
        } else {
            configured::encode(text, cp)
        };
    }
    #[cfg(target_os = "windows")]
    {
        windows_codec::encode(text)
    }
    #[cfg(not(target_os = "windows"))]
    {
        cp1252::encode(text)
    }
}

/// Decode ANSI bytes in the active code page to a Unicode string.
pub fn ansi_decode(bytes: &[u8]) -> String {
    if keeps_ascii()
        && bytes.is_ascii()
        && let Ok(text) = std::str::from_utf8(bytes)
    {
        return text.to_owned();
    }
    if let Some(cp) = active_codepage() {
        return if cp == DEFAULT_CODEPAGE {
            cp1252::decode(bytes)
        } else {
            configured::decode(bytes, cp)
        };
    }
    #[cfg(target_os = "windows")]
    {
        windows_codec::decode(bytes)
    }
    #[cfg(not(target_os = "windows"))]
    {
        cp1252::decode(bytes)
    }
}

/// Encode UTF-16 units (a VBA String, unpaired surrogates included) to ANSI bytes, best fit,
/// as VBA converts a `Declare` String argument. No terminator.
pub fn ansi_encode_units(units: &[u16]) -> Vec<u8> {
    if let Some(cp) = active_codepage() {
        return if cp == DEFAULT_CODEPAGE {
            cp1252::encode_units(units)
        } else {
            configured::encode_units(units, cp)
        };
    }
    #[cfg(target_os = "windows")]
    {
        windows_codec::encode_units(units)
    }
    #[cfg(not(target_os = "windows"))]
    {
        cp1252::encode_units(units)
    }
}

/// Decode ANSI bytes to UTF-16 units at their full length (embedded NULs kept), as VBA
/// converts a `Declare` String buffer back.
pub fn ansi_decode_units(bytes: &[u8]) -> Vec<u16> {
    if let Some(cp) = active_codepage() {
        return if cp == DEFAULT_CODEPAGE {
            cp1252::decode(bytes).encode_utf16().collect()
        } else {
            configured::decode_units(bytes, cp)
        };
    }
    #[cfg(target_os = "windows")]
    {
        windows_codec::decode_units(bytes)
    }
    #[cfg(not(target_os = "windows"))]
    {
        cp1252::decode(bytes).encode_utf16().collect()
    }
}

/// Decode a VBA `Chr` argument in the active ANSI code page. Two-byte codes
/// use a packed lead and trail byte on DBCS code pages.
pub fn ansi_decode_character(code: i32) -> Option<u16> {
    if let Ok(byte) = u8::try_from(code) {
        return ansi_decode_units(&[byte]).first().copied();
    }
    if !(-32768..=65535).contains(&code) {
        return None;
    }
    if let Some(cp) = active_codepage() {
        return configured::decode_dbcs_character(cp, (code as u16).to_be_bytes());
    }
    #[cfg(target_os = "windows")]
    {
        windows_codec::decode_dbcs_character((code as u16).to_be_bytes())
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

#[cfg(target_os = "windows")]
mod windows_codec {
    const CP_ACP: u32 = 0;
    const MB_ERR_INVALID_CHARS: u32 = 8;

    // SAFETY: these declarations transcribe the documented Win32 ABI signatures of
    // kernel32's WideCharToMultiByte/MultiByteToWideChar exactly.
    unsafe extern "system" {
        fn IsDBCSLeadByteEx(code_page: u32, byte: u8) -> i32;
        fn WideCharToMultiByte(
            code_page: u32,
            flags: u32,
            wide: *const u16,
            wide_len: i32,
            multi_byte: *mut u8,
            multi_byte_len: i32,
            default_char: *const u8,
            used_default: *mut i32,
        ) -> i32;
        fn MultiByteToWideChar(
            code_page: u32,
            flags: u32,
            multi_byte: *const u8,
            multi_byte_len: i32,
            wide: *mut u16,
            wide_len: i32,
        ) -> i32;
    }

    pub fn is_dbcs_lead_byte(byte: u8) -> bool {
        // SAFETY: CP_ACP selects the Windows ANSI code page and the byte is passed by value.
        unsafe { IsDBCSLeadByteEx(CP_ACP, byte) != 0 }
    }

    pub fn decode_dbcs_character(bytes: [u8; 2]) -> Option<u16> {
        if !is_dbcs_lead_byte(bytes[0]) {
            return None;
        }
        let mut unit = 0;
        // SAFETY: the two input bytes and one output unit are live for this call.
        let written = unsafe {
            MultiByteToWideChar(
                CP_ACP,
                MB_ERR_INVALID_CHARS,
                bytes.as_ptr(),
                2,
                &mut unit,
                1,
            )
        };
        (written == 1).then_some(unit)
    }

    pub fn encode(text: &str) -> Vec<u8> {
        if text.is_empty() {
            return Vec::new();
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let out = encode_units(&wide);
        if out.is_empty() {
            return text.as_bytes().to_vec();
        }
        out
    }

    pub fn encode_units(wide: &[u16]) -> Vec<u8> {
        if wide.is_empty() {
            return Vec::new();
        }
        // SAFETY: `wide` is valid for `wide.len()` UTF-16 units for the duration of
        // the call, and a null output buffer with length 0 is the documented
        // size-query mode of WideCharToMultiByte (nothing is written).
        let needed = unsafe {
            WideCharToMultiByte(
                CP_ACP,
                0,
                wide.as_ptr(),
                wide.len() as i32,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                std::ptr::null_mut(),
            )
        };
        if needed <= 0 {
            return Vec::new();
        }
        let mut out = vec![0u8; needed as usize];
        // SAFETY: `wide` is valid for `wide.len()` UTF-16 units and `out` was
        // allocated just above with exactly `needed` bytes, so the output window the
        // converter may write is in bounds.
        let written = unsafe {
            WideCharToMultiByte(
                CP_ACP,
                0,
                wide.as_ptr(),
                wide.len() as i32,
                out.as_mut_ptr(),
                needed,
                std::ptr::null(),
                std::ptr::null_mut(),
            )
        };
        out.truncate(written.max(0) as usize);
        out
    }

    pub fn decode(bytes: &[u8]) -> String {
        if bytes.is_empty() {
            return String::new();
        }
        let wide = decode_units(bytes);
        if wide.is_empty() {
            return String::from_utf8_lossy(bytes).into_owned();
        }
        String::from_utf16_lossy(&wide)
    }

    pub fn decode_units(bytes: &[u8]) -> Vec<u16> {
        if bytes.is_empty() {
            return Vec::new();
        }
        // SAFETY: `bytes` is valid for `bytes.len()` bytes for the duration of the
        // call, and a null output buffer with length 0 is the documented size-query
        // mode of MultiByteToWideChar (nothing is written).
        let needed = unsafe {
            MultiByteToWideChar(
                CP_ACP,
                0,
                bytes.as_ptr(),
                bytes.len() as i32,
                std::ptr::null_mut(),
                0,
            )
        };
        if needed <= 0 {
            return Vec::new();
        }
        let mut wide = vec![0u16; needed as usize];
        // SAFETY: `bytes` is valid for `bytes.len()` bytes and `wide` was allocated
        // just above with exactly `needed` u16 slots, so the output window is in
        // bounds; the API writes at most `needed` units, keeping the
        // `[..written]` slice below in bounds too.
        let written = unsafe {
            MultiByteToWideChar(
                CP_ACP,
                0,
                bytes.as_ptr(),
                bytes.len() as i32,
                wide.as_mut_ptr(),
                needed,
            )
        };
        wide.truncate(written.max(0) as usize);
        wide
    }
}

mod configured {
    use super::{cp1252, windows_page};

    pub(super) fn encoding_for(cp: u16) -> Option<&'static encoding_rs::Encoding> {
        codepage::to_encoding(cp)
            .filter(|enc| *enc != encoding_rs::UTF_16LE && *enc != encoding_rs::UTF_16BE)
    }

    fn encode_char(encoding: &'static encoding_rs::Encoding, c: char, out: &mut Vec<u8>) {
        if c.is_ascii() {
            out.push(c as u8);
            return;
        }
        let mut utf8 = [0u8; 4];
        let text = c.encode_utf8(&mut utf8);
        let (encoded, _, had_errors) = encoding.encode(text);
        if had_errors {
            out.extend(super::default_bytes(c));
        } else {
            out.extend_from_slice(&encoded);
        }
    }

    pub fn encode(text: &str, cp: u16) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len());
        if let Some(page) = windows_page(cp) {
            page.encode(text.chars().map(Some), &mut out);
            return out;
        }
        let Some(encoding) = encoding_for(cp) else {
            return cp1252::encode(text);
        };
        for ch in text.chars() {
            encode_char(encoding, ch, &mut out);
        }
        out
    }

    pub fn encode_units(units: &[u16], cp: u16) -> Vec<u8> {
        let mut out = Vec::with_capacity(units.len());
        if let Some(page) = windows_page(cp) {
            page.encode(
                char::decode_utf16(units.iter().copied()).map(Result::ok),
                &mut out,
            );
            return out;
        }
        let Some(encoding) = encoding_for(cp) else {
            return cp1252::encode_units(units);
        };
        for ch in char::decode_utf16(units.iter().copied()) {
            match ch {
                Ok(c) => encode_char(encoding, c, &mut out),
                Err(_) => out.push(b'?'),
            }
        }
        out
    }

    pub fn decode_units(bytes: &[u8], cp: u16) -> Vec<u16> {
        if let Some(units) = windows_page(cp).and_then(|page| page.decode_units(bytes, false)) {
            return units;
        }
        let Some(encoding) = encoding_for(cp) else {
            return cp1252::decode(bytes).encode_utf16().collect();
        };
        let (text, _) = encoding.decode_without_bom_handling(bytes);
        text.encode_utf16().collect()
    }

    pub fn decode(bytes: &[u8], cp: u16) -> String {
        String::from_utf16_lossy(&decode_units(bytes, cp))
    }

    pub fn decode_dbcs_character(cp: u16, bytes: [u8; 2]) -> Option<u16> {
        let super::WindowsPage::Double(page) = windows_page(cp)? else {
            return None;
        };
        (page.is_lead(bytes[0]) && page.pair_is_character(bytes[0], bytes[1]))
            .then(|| page.decode_pair(bytes[0], bytes[1]))
    }
}

mod cp1252 {
    /// Windows-1252 mapping for the 0x80..=0x9F range (the rest of 0x00..=0xFF is
    /// Latin-1 identity). Windows maps the five unassigned positions to their C1 control codes.
    const HIGH: [char; 32] = [
        '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}',
        '\u{017D}', '\u{008F}', '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}',
        '\u{2022}', '\u{2013}', '\u{2014}', '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}',
        '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
    ];

    /// Windows' best-fit mappings for code page 1252 beyond the table above, sorted by code unit:
    /// the WCTABLE of Microsoft's published `bestfit1252.txt`
    /// (<https://www.unicode.org/Public/MAPPINGS/VENDORS/MICSFT/WindowsBestFit/bestfit1252.txt>)
    /// other than its `?` entries, and U+2007, U+2008, U+2009, U+200A, U+2012, U+2015, U+201B,
    /// U+201F, U+202F, U+2033 and U+2036, which `WideCharToMultiByte(1252, 0, ...)` also mapped on
    /// Windows 11 (2026-12-08 and, wfx1 W2a, 2026-12-09). Excel VBA's Asc
    /// and StrConv answers follow it (vra1's atlas run: U+0101, U+03C3, U+FF42; dc-759hh.4), and
    /// `cp1252_portable_encoder_equals_wide_char_to_multi_byte` checks it on Windows.
    #[rustfmt::skip]
    pub(super) const BEST_FIT: [(u16, u8); 452] = [
        (0x0100, 0x41), (0x0101, 0x61), (0x0102, 0x41), (0x0103, 0x61), (0x0104, 0x41), (0x0105, 0x61),
        (0x0106, 0x43), (0x0107, 0x63), (0x0108, 0x43), (0x0109, 0x63), (0x010A, 0x43), (0x010B, 0x63),
        (0x010C, 0x43), (0x010D, 0x63), (0x010E, 0x44), (0x010F, 0x64), (0x0110, 0xD0), (0x0111, 0x64),
        (0x0112, 0x45), (0x0113, 0x65), (0x0114, 0x45), (0x0115, 0x65), (0x0116, 0x45), (0x0117, 0x65),
        (0x0118, 0x45), (0x0119, 0x65), (0x011A, 0x45), (0x011B, 0x65), (0x011C, 0x47), (0x011D, 0x67),
        (0x011E, 0x47), (0x011F, 0x67), (0x0120, 0x47), (0x0121, 0x67), (0x0122, 0x47), (0x0123, 0x67),
        (0x0124, 0x48), (0x0125, 0x68), (0x0126, 0x48), (0x0127, 0x68), (0x0128, 0x49), (0x0129, 0x69),
        (0x012A, 0x49), (0x012B, 0x69), (0x012C, 0x49), (0x012D, 0x69), (0x012E, 0x49), (0x012F, 0x69),
        (0x0130, 0x49), (0x0131, 0x69), (0x0134, 0x4A), (0x0135, 0x6A), (0x0136, 0x4B), (0x0137, 0x6B),
        (0x0139, 0x4C), (0x013A, 0x6C), (0x013B, 0x4C), (0x013C, 0x6C), (0x013D, 0x4C), (0x013E, 0x6C),
        (0x0141, 0x4C), (0x0142, 0x6C), (0x0143, 0x4E), (0x0144, 0x6E), (0x0145, 0x4E), (0x0146, 0x6E),
        (0x0147, 0x4E), (0x0148, 0x6E), (0x014C, 0x4F), (0x014D, 0x6F), (0x014E, 0x4F), (0x014F, 0x6F),
        (0x0150, 0x4F), (0x0151, 0x6F), (0x0154, 0x52), (0x0155, 0x72), (0x0156, 0x52), (0x0157, 0x72),
        (0x0158, 0x52), (0x0159, 0x72), (0x015A, 0x53), (0x015B, 0x73), (0x015C, 0x53), (0x015D, 0x73),
        (0x015E, 0x53), (0x015F, 0x73), (0x0162, 0x54), (0x0163, 0x74), (0x0164, 0x54), (0x0165, 0x74),
        (0x0166, 0x54), (0x0167, 0x74), (0x0168, 0x55), (0x0169, 0x75), (0x016A, 0x55), (0x016B, 0x75),
        (0x016C, 0x55), (0x016D, 0x75), (0x016E, 0x55), (0x016F, 0x75), (0x0170, 0x55), (0x0171, 0x75),
        (0x0172, 0x55), (0x0173, 0x75), (0x0174, 0x57), (0x0175, 0x77), (0x0176, 0x59), (0x0177, 0x79),
        (0x0179, 0x5A), (0x017A, 0x7A), (0x017B, 0x5A), (0x017C, 0x7A), (0x0180, 0x62), (0x0189, 0xD0),
        (0x0191, 0x83), (0x0197, 0x49), (0x019A, 0x6C), (0x019F, 0x4F), (0x01A0, 0x4F), (0x01A1, 0x6F),
        (0x01AB, 0x74), (0x01AE, 0x54), (0x01AF, 0x55), (0x01B0, 0x75), (0x01B6, 0x7A), (0x01C0, 0x7C),
        (0x01C3, 0x21), (0x01CD, 0x41), (0x01CE, 0x61), (0x01CF, 0x49), (0x01D0, 0x69), (0x01D1, 0x4F),
        (0x01D2, 0x6F), (0x01D3, 0x55), (0x01D4, 0x75), (0x01D5, 0x55), (0x01D6, 0x75), (0x01D7, 0x55),
        (0x01D8, 0x75), (0x01D9, 0x55), (0x01DA, 0x75), (0x01DB, 0x55), (0x01DC, 0x75), (0x01DE, 0x41),
        (0x01DF, 0x61), (0x01E4, 0x47), (0x01E5, 0x67), (0x01E6, 0x47), (0x01E7, 0x67), (0x01E8, 0x4B),
        (0x01E9, 0x6B), (0x01EA, 0x4F), (0x01EB, 0x6F), (0x01EC, 0x4F), (0x01ED, 0x6F), (0x01F0, 0x6A),
        (0x0261, 0x67), (0x02B9, 0x27), (0x02BA, 0x22), (0x02BC, 0x27), (0x02C4, 0x5E), (0x02C8, 0x27),
        (0x02C9, 0xAF), (0x02CA, 0xB4), (0x02CB, 0x60), (0x02CD, 0x5F), (0x02DA, 0xB0), (0x0300, 0x60),
        (0x0301, 0xB4), (0x0302, 0x5E), (0x0303, 0x7E), (0x0304, 0xAF), (0x0305, 0xAF), (0x0308, 0xA8),
        (0x030A, 0xB0), (0x030E, 0x22), (0x0327, 0xB8), (0x0331, 0x5F), (0x0332, 0x5F), (0x037E, 0x3B),
        (0x0393, 0x47), (0x0398, 0x54), (0x03A3, 0x53), (0x03A6, 0x46), (0x03A9, 0x4F), (0x03B1, 0x61),
        (0x03B2, 0xDF), (0x03B4, 0x64), (0x03B5, 0x65), (0x03BC, 0xB5), (0x03C0, 0x70), (0x03C3, 0x73),
        (0x03C4, 0x74), (0x03C6, 0x66), (0x04BB, 0x68), (0x0589, 0x3A), (0x066A, 0x25), (0x2000, 0x20),
        (0x2001, 0x20), (0x2002, 0x20), (0x2003, 0x20), (0x2004, 0x20), (0x2005, 0x20), (0x2006, 0x20),
        (0x2007, 0xA0), (0x2008, 0x20), (0x2009, 0x20), (0x200A, 0x20), (0x2010, 0x2D), (0x2011, 0x2D),
        (0x2012, 0x2D), (0x2015, 0x2D), (0x2017, 0x3D), (0x201B, 0x27), (0x201F, 0x22), (0x2024, 0xB7),
        (0x202F, 0xA0), (0x2032, 0x27), (0x2033, 0x22), (0x2035, 0x60), (0x2036, 0x22), (0x2044, 0x2F),
        (0x2070, 0xB0), (0x2074, 0x34), (0x2075, 0x35), (0x2076, 0x36), (0x2077, 0x37), (0x2078, 0x38),
        (0x207F, 0x6E), (0x2080, 0x30), (0x2081, 0x31), (0x2082, 0x32), (0x2083, 0x33), (0x2084, 0x34),
        (0x2085, 0x35), (0x2086, 0x36), (0x2087, 0x37), (0x2088, 0x38), (0x2089, 0x39), (0x20A1, 0xA2),
        (0x20A4, 0xA3), (0x20A7, 0x50), (0x2102, 0x43), (0x2107, 0x45), (0x210A, 0x67), (0x210B, 0x48),
        (0x210C, 0x48), (0x210D, 0x48), (0x210E, 0x68), (0x2110, 0x49), (0x2111, 0x49), (0x2112, 0x4C),
        (0x2113, 0x6C), (0x2115, 0x4E), (0x2118, 0x50), (0x2119, 0x50), (0x211A, 0x51), (0x211B, 0x52),
        (0x211C, 0x52), (0x211D, 0x52), (0x2124, 0x5A), (0x2128, 0x5A), (0x212A, 0x4B), (0x212B, 0xC5),
        (0x212C, 0x42), (0x212D, 0x43), (0x212E, 0x65), (0x212F, 0x65), (0x2130, 0x45), (0x2131, 0x46),
        (0x2133, 0x4D), (0x2134, 0x6F), (0x2205, 0xD8), (0x2212, 0x2D), (0x2213, 0xB1), (0x2215, 0x2F),
        (0x2216, 0x5C), (0x2217, 0x2A), (0x2218, 0xB0), (0x2219, 0xB7), (0x221A, 0x76), (0x221E, 0x38),
        (0x2223, 0x7C), (0x2229, 0x6E), (0x2236, 0x3A), (0x223C, 0x7E), (0x2248, 0x98), (0x2261, 0x3D),
        (0x2264, 0x3D), (0x2265, 0x3D), (0x226A, 0xAB), (0x226B, 0xBB), (0x22C5, 0xB7), (0x2302, 0xA6),
        (0x2303, 0x5E), (0x2310, 0xAC), (0x2320, 0x28), (0x2321, 0x29), (0x2329, 0x3C), (0x232A, 0x3E),
        (0x2500, 0x2D), (0x2502, 0xA6), (0x250C, 0x2B), (0x2510, 0x2B), (0x2514, 0x2B), (0x2518, 0x2B),
        (0x251C, 0x2B), (0x2524, 0xA6), (0x252C, 0x2D), (0x2534, 0x2D), (0x253C, 0x2B), (0x2550, 0x2D),
        (0x2551, 0xA6), (0x2552, 0x2B), (0x2553, 0x2B), (0x2554, 0x2B), (0x2555, 0x2B), (0x2556, 0x2B),
        (0x2557, 0x2B), (0x2558, 0x2B), (0x2559, 0x2B), (0x255A, 0x2B), (0x255B, 0x2B), (0x255C, 0x2B),
        (0x255D, 0x2B), (0x255E, 0xA6), (0x255F, 0xA6), (0x2560, 0xA6), (0x2561, 0xA6), (0x2562, 0xA6),
        (0x2563, 0xA6), (0x2564, 0x2D), (0x2565, 0x2D), (0x2566, 0x2D), (0x2567, 0x2D), (0x2568, 0x2D),
        (0x2569, 0x2D), (0x256A, 0x2B), (0x256B, 0x2B), (0x256C, 0x2B), (0x2580, 0xAF), (0x2584, 0x5F),
        (0x2588, 0xA6), (0x258C, 0xA6), (0x2590, 0xA6), (0x2591, 0xA6), (0x2592, 0xA6), (0x2593, 0xA6),
        (0x25A0, 0xA6), (0x263C, 0xA4), (0x2758, 0x7C), (0x3000, 0x20), (0x3008, 0x3C), (0x3009, 0x3E),
        (0x300A, 0xAB), (0x300B, 0xBB), (0x301A, 0x5B), (0x301B, 0x5D), (0x30FB, 0xB7), (0xFF01, 0x21),
        (0xFF02, 0x22), (0xFF03, 0x23), (0xFF04, 0x24), (0xFF05, 0x25), (0xFF06, 0x26), (0xFF07, 0x27),
        (0xFF08, 0x28), (0xFF09, 0x29), (0xFF0A, 0x2A), (0xFF0B, 0x2B), (0xFF0C, 0x2C), (0xFF0D, 0x2D),
        (0xFF0E, 0x2E), (0xFF0F, 0x2F), (0xFF10, 0x30), (0xFF11, 0x31), (0xFF12, 0x32), (0xFF13, 0x33),
        (0xFF14, 0x34), (0xFF15, 0x35), (0xFF16, 0x36), (0xFF17, 0x37), (0xFF18, 0x38), (0xFF19, 0x39),
        (0xFF1A, 0x3A), (0xFF1B, 0x3B), (0xFF1C, 0x3C), (0xFF1D, 0x3D), (0xFF1E, 0x3E), (0xFF20, 0x40),
        (0xFF21, 0x41), (0xFF22, 0x42), (0xFF23, 0x43), (0xFF24, 0x44), (0xFF25, 0x45), (0xFF26, 0x46),
        (0xFF27, 0x47), (0xFF28, 0x48), (0xFF29, 0x49), (0xFF2A, 0x4A), (0xFF2B, 0x4B), (0xFF2C, 0x4C),
        (0xFF2D, 0x4D), (0xFF2E, 0x4E), (0xFF2F, 0x4F), (0xFF30, 0x50), (0xFF31, 0x51), (0xFF32, 0x52),
        (0xFF33, 0x53), (0xFF34, 0x54), (0xFF35, 0x55), (0xFF36, 0x56), (0xFF37, 0x57), (0xFF38, 0x58),
        (0xFF39, 0x59), (0xFF3A, 0x5A), (0xFF3B, 0x5B), (0xFF3C, 0x5C), (0xFF3D, 0x5D), (0xFF3E, 0x5E),
        (0xFF3F, 0x5F), (0xFF40, 0x60), (0xFF41, 0x61), (0xFF42, 0x62), (0xFF43, 0x63), (0xFF44, 0x64),
        (0xFF45, 0x65), (0xFF46, 0x66), (0xFF47, 0x67), (0xFF48, 0x68), (0xFF49, 0x69), (0xFF4A, 0x6A),
        (0xFF4B, 0x6B), (0xFF4C, 0x6C), (0xFF4D, 0x6D), (0xFF4E, 0x6E), (0xFF4F, 0x6F), (0xFF50, 0x70),
        (0xFF51, 0x71), (0xFF52, 0x72), (0xFF53, 0x73), (0xFF54, 0x74), (0xFF55, 0x75), (0xFF56, 0x76),
        (0xFF57, 0x77), (0xFF58, 0x78), (0xFF59, 0x79), (0xFF5A, 0x7A), (0xFF5B, 0x7B), (0xFF5C, 0x7C),
        (0xFF5D, 0x7D), (0xFF5E, 0x7E),
    ];

    /// One byte for each UTF-16 unit: a character outside the Basic Multilingual Plane is two
    /// question marks (Excel 16.0.20625, cp1.bas).
    pub fn encode(text: &str) -> Vec<u8> {
        text.chars()
            .flat_map(|c| std::iter::repeat_n(encode_char(c), c.len_utf16()))
            .collect()
    }

    pub fn encode_units(units: &[u16]) -> Vec<u8> {
        char::decode_utf16(units.iter().copied())
            .map(|c| c.unwrap_or('?'))
            .flat_map(|c| std::iter::repeat_n(encode_char(c), c.len_utf16()))
            .collect()
    }

    pub fn encode_char(c: char) -> u8 {
        let u = c as u32;
        if u < 0x80 || (0xA0..=0xFF).contains(&u) {
            u as u8
        } else if let Some(i) = HIGH.iter().position(|&h| h == c) {
            0x80 + i as u8
        } else {
            // U+3000 as a space is also Excel's StrConv answer (dc-q6brh.98).
            u16::try_from(u)
                .ok()
                .and_then(|unit| BEST_FIT.binary_search_by_key(&unit, |&(from, _)| from).ok())
                .map_or(b'?', |index| BEST_FIT[index].1)
        }
    }

    pub fn decode(bytes: &[u8]) -> String {
        bytes
            .iter()
            .map(|&b| {
                if !(0x80..0xA0).contains(&b) {
                    b as char
                } else {
                    HIGH[(b - 0x80) as usize]
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows best fit on code page 1252 (dc-q6brh.1: Excel's MacID(ChrW(256) & "abc") is "Aabc").
    #[test]
    fn cp1252_best_fit_follows_windows() {
        assert_eq!(cp1252::encode("\u{0100}abc"), b"Aabc");
        assert_eq!(cp1252::encode("\u{0130}\u{3000}\u{FF5E}"), b"I ~");
        assert_eq!(cp1252::encode("\u{4E00}"), b"?");
        assert!(
            cp1252::BEST_FIT
                .windows(2)
                .all(|pair| pair[0].0 < pair[1].0)
        );
    }

    /// Excel VBA's answers (vra1's atlas run, text-edges.399/.404/.1929): Asc of U+03C3 and U+0101
    /// and StrConv of fullwidth "\u{FF21}\u{FF42}\u{FF43}" go through Windows' best fit for code
    /// page 1252. The portable table had lost them to "?" (dc-759hh.4).
    #[test]
    fn cp1252_best_fit_answers_as_excel_vba() {
        assert_eq!(cp1252::encode("\u{03C3}\u{0101}"), b"sa");
        assert_eq!(cp1252::encode("\u{FF21}\u{FF42}\u{FF43}"), b"Abc");
    }

    /// The eight code units `WideCharToMultiByte(1252, 0, ...)` maps that the portable table
    /// left as "?" (vbe2 on Windows 11, 2026-12-09, wfx1 W2a): figure, thin, hair and narrow
    /// no-break spaces, the figure dash, and the reversed and double primes and quotes.
    #[test]
    fn cp1252_best_fit_maps_the_spaces_dashes_and_primes_windows_maps() {
        assert_eq!(
            cp1252::encode("\u{2007}\u{2009}\u{200A}\u{2012}\u{201B}\u{201F}\u{202F}\u{2033}"),
            b"\xA0  -'\"\xA0\""
        );
    }

    /// The portable table against the host: every BMP code unit through
    /// `WideCharToMultiByte(1252, 0, ...)` (dc-759hh.4). Prints each difference as a table entry.
    #[cfg(target_os = "windows")]
    #[test]
    fn cp1252_portable_encoder_equals_wide_char_to_multi_byte() {
        unsafe extern "system" {
            fn WideCharToMultiByte(
                code_page: u32,
                flags: u32,
                wide: *const u16,
                wide_len: i32,
                multi_byte: *mut u8,
                multi_byte_len: i32,
                default_char: *const u8,
                used_default: *mut i32,
            ) -> i32;
        }
        let mut differences = Vec::new();
        for unit in (0..=0xFFFF_u16).filter(|unit| !(0xD800..=0xDFFF).contains(unit)) {
            let mut byte = [0u8; 4];
            // SAFETY: one input unit and a four-byte output buffer, both live for the call.
            let written = unsafe {
                WideCharToMultiByte(
                    1252,
                    0,
                    &unit,
                    1,
                    byte.as_mut_ptr(),
                    4,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                )
            };
            assert_eq!(written, 1, "U+{unit:04X}");
            let portable = cp1252::encode_char(char::from_u32(u32::from(unit)).unwrap());
            if portable != byte[0] {
                differences.push(format!(
                    "(0x{unit:04X}, 0x{:02X}) portable 0x{portable:02X}",
                    byte[0]
                ));
            }
        }
        assert!(
            differences.is_empty(),
            "{} differences:\n{}",
            differences.len(),
            differences.join("\n")
        );
    }

    /// The portable tables against the host, for every Windows ANSI code page the PC has
    /// installed and without changing its system code page (dc-8svfs.5): each single byte and,
    /// on a double-byte page, each lead byte alone and with each trail byte through
    /// `MultiByteToWideChar(cp, 0, ...)`, and each BMP code unit through
    /// `WideCharToMultiByte(cp, 0, ...)`. Prints each difference; the first table to correct
    /// is the generated one (gen_windows_tables.py).
    #[cfg(target_os = "windows")]
    #[test]
    fn portable_code_pages_equal_the_win32_conversions() {
        unsafe extern "system" {
            fn IsValidCodePage(code_page: u32) -> i32;
            fn MultiByteToWideChar(
                code_page: u32,
                flags: u32,
                multi_byte: *const u8,
                multi_byte_len: i32,
                wide: *mut u16,
                wide_len: i32,
            ) -> i32;
            fn WideCharToMultiByte(
                code_page: u32,
                flags: u32,
                wide: *const u16,
                wide_len: i32,
                multi_byte: *mut u8,
                multi_byte_len: i32,
                default_char: *const u8,
                used_default: *mut i32,
            ) -> i32;
        }
        let host_decode = |cp: u16, bytes: &[u8]| {
            let mut wide = [0u16; 8];
            // SAFETY: the input bytes and the eight-unit output buffer are live for the call.
            let written = unsafe {
                MultiByteToWideChar(
                    u32::from(cp),
                    0,
                    bytes.as_ptr(),
                    bytes.len() as i32,
                    wide.as_mut_ptr(),
                    8,
                )
            };
            wide[..written.max(0) as usize].to_vec()
        };
        let host_encode = |cp: u16, unit: u16| {
            let mut bytes = [0u8; 8];
            // SAFETY: one input unit and an eight-byte output buffer, both live for the call.
            let written = unsafe {
                WideCharToMultiByte(
                    u32::from(cp),
                    0,
                    &unit,
                    1,
                    bytes.as_mut_ptr(),
                    8,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                )
            };
            bytes[..written.max(0) as usize].to_vec()
        };
        let mut report = Vec::new();
        for cp in [
            874u16, 932, 936, 949, 950, 1250, 1251, 1252, 1253, 1254, 1255, 1256, 1257, 1258,
        ] {
            // SAFETY: the code page number is passed by value.
            if unsafe { IsValidCodePage(u32::from(cp)) } == 0 {
                println!("cp{cp}: not installed on this PC, not compared");
                continue;
            }
            let mut differences = Vec::new();
            let lead = |byte: u8| is_dbcs_lead_byte_for(cp, byte);
            let portable_decode =
                |bytes: &[u8]| with_codepage(Some(cp), || ansi_decode_units(bytes));
            for byte in 0..=255u8 {
                let (host, portable) = (host_decode(cp, &[byte]), portable_decode(&[byte]));
                if host != portable {
                    differences.push(format!(
                        "MB {byte:02X}: host {host:04X?} portable {portable:04X?}"
                    ));
                }
                if lead(byte) {
                    for trail in 0..=255u8 {
                        let pair = [byte, trail];
                        let (host, portable) = (host_decode(cp, &pair), portable_decode(&pair));
                        if host != portable {
                            differences.push(format!(
                                "DB {byte:02X}{trail:02X}: host {host:04X?} portable {portable:04X?}"
                            ));
                        }
                    }
                }
            }
            for unit in (0..=0xFFFFu16).filter(|unit| !(0xD800..=0xDFFF).contains(unit)) {
                let host = host_encode(cp, unit);
                let portable = with_codepage(Some(cp), || ansi_encode_units(&[unit]));
                if host != portable {
                    differences.push(format!(
                        "WC {unit:04X}: host {host:02X?} portable {portable:02X?}"
                    ));
                }
            }
            println!("cp{cp}: {} differences", differences.len());
            report.extend(differences.into_iter().map(|line| format!("cp{cp} {line}")));
        }
        assert!(
            report.is_empty(),
            "{} differences:\n{}",
            report.len(),
            report.join("\n")
        );
    }

    #[test]
    fn ascii_round_trips_and_is_one_byte_per_char() {
        let bytes = ansi_encode("Hello");
        assert_eq!(bytes, b"Hello");
        assert_eq!(ansi_decode(&bytes), "Hello");
    }

    #[test]
    fn units_keep_embedded_nul_and_length() {
        let units: Vec<u16> = "a\0b".encode_utf16().collect();
        let bytes = ansi_encode_units(&units);
        assert_eq!(bytes, b"a\0b");
        assert_eq!(ansi_decode_units(&bytes), units);
    }

    // On non-Windows the CP-1252 fallback maps é (U+00E9) to the single byte 0xE9.
    #[cfg(not(target_os = "windows"))]
    #[test]
    fn latin1_high_char_is_single_ansi_byte() {
        let bytes = ansi_encode("é");
        assert_eq!(bytes, vec![0xE9]);
        assert_eq!(ansi_decode(&bytes), "é");
    }

    #[test]
    fn configured_codepages_round_trip_and_restore_previous() {
        assert!(is_supported_codepage(1252));
        assert!(is_supported_codepage(1251));
        assert!(is_supported_codepage(1250));
        assert!(is_supported_codepage(932));
        assert!(!is_supported_codepage(65000));
        assert!(!is_supported_codepage(1200));

        assert_eq!(active_codepage(), None);
        with_codepage(Some(1251), || {
            assert_eq!(active_codepage(), Some(1251));
            assert_eq!(ansi_encode("Привет"), b"\xcf\xf0\xe8\xe2\xe5\xf2");
            assert_eq!(ansi_decode(b"\xcf\xf0\xe8\xe2\xe5\xf2"), "Привет");
            // Unrepresentable characters become '?' rather than HTML entities.
            assert_eq!(ansi_encode("漢"), b"?");
            // Nested override restores 1251.
            with_codepage(Some(1250), || {
                assert_eq!(ansi_encode("Łž"), b"\xa3\x9e");
                assert_eq!(ansi_decode(b"\xa3\x9e"), "Łž");
            });
            assert_eq!(active_codepage(), Some(1251));
        });
        assert_eq!(active_codepage(), None);
    }

    /// Microsoft's published tables (bestfit1253.txt, bestfit874.txt, bestfit1255.txt,
    /// bestfit1257.txt): a byte the page leaves undefined decodes to a private-use code unit and
    /// encodes back to the same byte, so a file read and written again keeps its bytes.
    #[test]
    fn configured_single_byte_pages_keep_undefined_bytes_as_windows() {
        for (cp, byte, unit) in [
            (1253, 0xAA, 0xF8F9),
            (1253, 0xD2, 0xF8FA),
            (1253, 0xFF, 0xF8FB),
            (874, 0xDB, 0xF8C1),
            (874, 0xFF, 0xF8C8),
            (1255, 0xD9, 0xF88D),
            (1255, 0xFF, 0xF896),
            (1257, 0xA1, 0xF8FC),
            (1257, 0xA5, 0xF8FD),
            (1251, 0x98, 0x0098),
        ] {
            with_codepage(Some(cp), || {
                assert_eq!(ansi_decode_units(&[byte]), [unit], "cp{cp} {byte:02X}");
                assert_eq!(ansi_encode_units(&[unit]), [byte], "cp{cp} {unit:04X}");
                assert_eq!(ansi_decode_character(i32::from(byte)), Some(unit));
            });
        }
    }

    /// Microsoft's published WCTABLEs: WideCharToMultiByte without flags, which VBA's
    /// conversions use, gives a letter the page lacks its best fit, not "?".
    #[test]
    fn configured_pages_encode_best_fits_as_windows() {
        with_codepage(Some(1251), || {
            // bestfit1251.txt: U+00E9 -> 0x65, U+00C0 -> 0x41, U+0100 -> 0x41, U+FF21 -> 0x41.
            assert_eq!(ansi_encode("\u{00E9}\u{00C0}\u{0100}\u{FF21}"), b"eAAA");
            assert_eq!(ansi_encode("\u{4E00}"), b"?");
        });
        with_codepage(Some(1250), || {
            // bestfit1250.txt: U+00C0 -> 0x41, U+00E8 -> 0x65; U+010D is the page's own 0xE8.
            assert_eq!(ansi_encode("\u{00C0}\u{00E8}\u{010D}"), b"Ae\xE8");
        });
        with_codepage(Some(1253), || {
            // bestfit1253.txt: U+00E9 -> 0x65; U+03A9 is the page's own 0xD9.
            assert_eq!(ansi_encode("\u{00E9}\u{03A9}"), b"e\xD9");
        });
        with_codepage(Some(932), || {
            // bestfit932.txt: U+00C0 -> 0x41, U+00A2 -> 0x8191, U+00A9 -> 0x63.
            assert_eq!(ansi_encode("\u{00C0}\u{00A2}\u{00A9}"), b"A\x81\x91c");
            // 0xA0 and 0xFD..0xFF are single bytes the page maps to private-use units.
            assert_eq!(
                ansi_decode_units(&[0xA0, 0xFD, 0xFF]),
                [0xF8F0, 0xF8F1, 0xF8F3]
            );
        });
        with_codepage(Some(936), || {
            // bestfit936.txt: 0xA2E3 is U+E76C (the euro sign is the single byte 0x80).
            assert_eq!(ansi_decode_units(&[0xA2, 0xE3, 0x80]), [0xE76C, 0x20AC]);
        });
        // WC_NO_BEST_FIT_CHARS keeps only the characters the page holds.
        assert_eq!(
            encode_codepage("\u{00E9}\u{0416}", 1251, false, b"?"),
            Some((b"?\xC6".to_vec(), true))
        );
        assert_eq!(
            encode_codepage("\u{00E9}\u{0416}", 1251, true, b"?"),
            Some((b"e\xC6".to_vec(), false))
        );
    }

    /// What Windows 11 (10.0.26300) answered where the published tables stop
    /// (windows11_rows.txt; lane vbe2, 2026-12-09), and Excel 16.0.20625's StrConv of a
    /// character outside the Basic Multilingual Plane (cp1.bas).
    #[test]
    fn configured_pages_follow_windows_11_where_the_published_tables_stop() {
        with_codepage(Some(1250), || {
            // U+2007 figure space -> A0, U+2012 figure dash -> 2D, U+201B -> 27.
            assert_eq!(ansi_encode("\u{2007}\u{2012}\u{201B}"), b"\xA0-'");
        });
        with_codepage(Some(874), || {
            assert_eq!(
                ansi_encode("\u{2000}\u{2010}\u{201A}\u{2044}\u{2236}"),
                b" -,/:"
            );
        });
        with_codepage(Some(1253), || {
            // U+20A4 lira sign -> A3.
            assert_eq!(ansi_encode("\u{20A4}"), b"\xA3");
        });
        for page in [1251, 1252, 932] {
            with_codepage(Some(page), || {
                // One question mark for each UTF-16 unit of U+1F600; one for a lone surrogate.
                assert_eq!(ansi_encode("\u{1F600}"), b"??", "{page}");
                assert_eq!(ansi_encode_units(&[0xD83D, 0xDE00]), b"??", "{page}");
                assert_eq!(ansi_encode_units(&[0xD83D]), b"?", "{page}");
            });
        }
        with_codepage(Some(932), || {
            // The combining voiced marks are written as the spacing ones.
            assert_eq!(ansi_encode("\u{3099}\u{309A}"), b"\x81\x4A\x81\x4B");
            // A lead byte does not take a NUL: the default character, then U+0000.
            assert_eq!(
                ansi_decode_units(&[0x81, 0x00, 0x41]),
                [0x30FB, 0x0000, 0x41]
            );
        });
        with_codepage(Some(936), || {
            assert_eq!(ansi_decode_units(&[0x81, 0x00]), [0x003F, 0x0000]);
        });
        assert_eq!(
            encode_codepage("\u{1F600}", 1251, true, b"?"),
            Some((b"??".to_vec(), true))
        );
    }

    fn fnv(digest: &mut u64, bytes: &[u8]) {
        for &byte in bytes {
            *digest = (*digest ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3);
        }
    }

    /// Every table against Microsoft's published one with Windows 11's own rows laid over it,
    /// by digest (gen_windows_tables.py computes the same digests from the bestfit files and
    /// windows11_rows.txt alone): each single byte, each lead byte with each trail byte from
    /// 0x40, and each BMP unit's bytes.
    #[test]
    fn configured_pages_equal_microsofts_published_tables() {
        assert_eq!(windows_tables::DIGESTS.len(), 13);
        for (cp, decode_digest, encode_digest) in windows_tables::DIGESTS {
            let page = windows_page(cp).unwrap();
            let mut decoded = 0xCBF2_9CE4_8422_2325_u64;
            for byte in 0..=255u8 {
                let unit = if page.is_lead(byte) {
                    0
                } else {
                    page.decode_units(&[byte], true).unwrap()[0]
                };
                fnv(&mut decoded, &unit.to_le_bytes());
            }
            for lead in (0..=255u8).filter(|&byte| page.is_lead(byte)) {
                for trail in 0x40..=0xFFu8 {
                    let units = page.decode_units(&[lead, trail], false).unwrap();
                    assert_eq!(units.len(), 1, "cp{cp} {lead:02X}{trail:02X}");
                    fnv(&mut decoded, &units[0].to_le_bytes());
                }
            }
            assert_eq!(decoded, decode_digest, "cp{cp} decoding");

            let mut encoded = 0xCBF2_9CE4_8422_2325_u64;
            let mut buffer = [0u8; 2];
            for unit in (0..=0xFFFFu16).filter(|unit| !(0xD800..=0xDFFF).contains(unit)) {
                let ch = char::from_u32(u32::from(unit)).unwrap();
                match page.encode_char(ch, &mut buffer) {
                    Some(length) => {
                        fnv(&mut encoded, &[length as u8]);
                        fnv(&mut encoded, &buffer[..length]);
                    }
                    None => fnv(&mut encoded, &[1, b'?']),
                }
            }
            assert_eq!(encoded, encode_digest, "cp{cp} encoding");
        }
    }

    /// Writes what gen_windows_tables.py reads as the double-byte pages' base: the WHATWG
    /// encodings' answers. Run with ANSI_BASE_DUMP=<folder> and --ignored.
    #[test]
    #[ignore = "writes the generator's input"]
    fn dump_double_byte_bases() {
        use std::fmt::Write as _;
        let folder = std::env::var("ANSI_BASE_DUMP").expect("ANSI_BASE_DUMP names a folder");
        for (cp, base) in [
            (932, encoding_rs::SHIFT_JIS),
            (936, encoding_rs::GBK),
            (949, encoding_rs::EUC_KR),
            (950, encoding_rs::BIG5),
        ] {
            let mut text = String::new();
            for lead in 0x81..=0xFEu8 {
                for trail in 0x40..=0xFFu8 {
                    match base_pair(base, lead, trail) {
                        Some(unit) => writeln!(text, "DB {lead:02x}{trail:02x} {unit:04x}"),
                        None => writeln!(text, "DB {lead:02x}{trail:02x}"),
                    }
                    .unwrap();
                }
            }
            for unit in (0..=0xFFFFu16).filter(|unit| !(0xD800..=0xDFFF).contains(unit)) {
                let code = if unit < 0x80 {
                    unit
                } else {
                    base_unit(base, unit).unwrap_or(0x3F)
                };
                writeln!(text, "WC {unit:04x} {code:x}").unwrap();
            }
            std::fs::write(format!("{folder}/base{cp}.txt"), text).unwrap();
        }
    }

    #[test]
    fn configured_dbcs_codepage_decodes_packed_chr_and_lead_bytes() {
        with_codepage(Some(932), || {
            assert!(is_dbcs_lead_byte(0x82));
            assert!(!is_dbcs_lead_byte(b'A'));
            assert_eq!(ansi_encode("あ"), b"\x82\xa0");
            assert_eq!(ansi_decode(b"\x82\xa0"), "あ");
            assert_eq!(ansi_decode_character(0x82A0), Some('あ' as u16));
            // Signed negative i16 packing for 0x82A0 (-32096).
            assert_eq!(ansi_decode_character(-32096), Some('あ' as u16));
        });
    }
}
