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
    let encoding = configured::encoding_for(codepage)?;
    if strict {
        encoding
            .decode_without_bom_handling_and_without_replacement(bytes)
            .map(std::borrow::Cow::into_owned)
    } else {
        Some(encoding.decode_without_bom_handling(bytes).0.into_owned())
    }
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
    let encoder = if codepage == DEFAULT_CODEPAGE {
        None
    } else {
        Some(configured::encoding_for(codepage)?)
    };
    for ch in text.chars() {
        let mut scalar = [0; 4];
        let utf8: &str = ch.encode_utf8(&mut scalar);
        let cp1252_byte;
        let encoded = match encoder {
            Some(encoding) => {
                let (encoded, _, had_errors) = encoding.encode(utf8);
                (!had_errors).then_some(encoded)
            }
            None => {
                cp1252_byte = [cp1252::encode_char(ch)];
                (ch == '?' || cp1252_byte[0] != b'?')
                    .then_some(std::borrow::Cow::Borrowed(cp1252_byte.as_slice()))
            }
        };
        let encoded = encoded.filter(|bytes| {
            best_fit || decode_codepage(bytes, codepage, true).as_deref() == Some(utf8)
        });
        if let Some(bytes) = encoded {
            output.extend_from_slice(&bytes);
        } else {
            used_replacement = true;
            output.extend_from_slice(replacement);
        }
    }
    Some((output, used_replacement))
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
    match codepage {
        // Shift-JIS (932)
        932 => (0x81..=0x9F).contains(&byte) || (0xE0..=0xFC).contains(&byte),
        // GBK (936), EUC-KR/UHC (949), Big5 (950)
        936 | 949 | 950 => (0x81..=0xFE).contains(&byte),
        _ => false,
    }
}

/// Encode a Unicode string to ANSI bytes in the active code page. No terminator.
pub fn ansi_encode(text: &str) -> Vec<u8> {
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
            configured::decode(bytes, cp).encode_utf16().collect()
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
    use super::{cp1252, is_dbcs_lead_byte_for};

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
            out.push(b'?');
        } else {
            out.extend_from_slice(&encoded);
        }
    }

    pub fn encode(text: &str, cp: u16) -> Vec<u8> {
        let Some(encoding) = encoding_for(cp) else {
            return cp1252::encode(text);
        };
        let mut out = Vec::with_capacity(text.len());
        for ch in text.chars() {
            encode_char(encoding, ch, &mut out);
        }
        out
    }

    pub fn encode_units(units: &[u16], cp: u16) -> Vec<u8> {
        let Some(encoding) = encoding_for(cp) else {
            return cp1252::encode_units(units);
        };
        let mut out = Vec::with_capacity(units.len());
        for ch in char::decode_utf16(units.iter().copied()) {
            match ch {
                Ok(c) => encode_char(encoding, c, &mut out),
                Err(_) => out.push(b'?'),
            }
        }
        out
    }

    pub fn decode(bytes: &[u8], cp: u16) -> String {
        let Some(encoding) = encoding_for(cp) else {
            return cp1252::decode(bytes);
        };
        encoding.decode_without_bom_handling(bytes).0.into_owned()
    }

    pub fn decode_dbcs_character(cp: u16, bytes: [u8; 2]) -> Option<u16> {
        if !is_dbcs_lead_byte_for(cp, bytes[0]) {
            return None;
        }
        let encoding = encoding_for(cp)?;
        let decoded = encoding.decode_without_bom_handling_and_without_replacement(&bytes)?;
        let mut units = decoded.encode_utf16();
        let first = units.next()?;
        units.next().is_none().then_some(first)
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

    pub fn encode(text: &str) -> Vec<u8> {
        text.chars().map(encode_char).collect()
    }

    pub fn encode_units(units: &[u16]) -> Vec<u8> {
        char::decode_utf16(units.iter().copied())
            .map(|c| encode_char(c.unwrap_or('?')))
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
