use super::StandardHostServices;
use super::process::fold_env_name;
use super::win32_time::{
    SystemTime, ZoneInformation, host_zone, host_zone_information, local_now, now_unix_ms, year_of,
};
use calcvba_runtime::ansi::{
    DEFAULT_CODEPAGE, active_codepage, decode_codepage, encode_codepage, is_dbcs_lead_byte_for,
    is_supported_codepage,
};
use calcvba_runtime::win32_declare::Win32Declare;
use calcvba_runtime::{bstr::BStr, oleaut};
use std::time::Duration;

/// Whether the shim receives the owning host ahead of the VBA arguments.
pub(super) fn takes_host(entry: Win32Declare) -> bool {
    matches!(
        entry,
        Win32Declare::GetTempPathWide
            | Win32Declare::GetUserNameWide
            | Win32Declare::GetComputerNameWide
            | Win32Declare::MultiByteToWideChar
            | Win32Declare::WideCharToMultiByte
            | Win32Declare::SystemTimeToTzSpecificLocalTime
            | Win32Declare::TzSpecificLocalTimeToSystemTime
            | Win32Declare::SetCurrentDirectoryAnsi
            | Win32Declare::SetCurrentDirectoryWide
            | Win32Declare::GetEnvironmentVariableWide
            | Win32Declare::SetEnvironmentVariableWide
            | Win32Declare::SysReAllocString
            | Win32Declare::IidFromString
            | Win32Declare::ClsidFromString
            | Win32Declare::DeleteFileAnsi
            | Win32Declare::DeleteFileWide
            | Win32Declare::SetLastError
            | Win32Declare::GetLastError
            | Win32Declare::CryptBinaryToStringWide
            | Win32Declare::CryptStringToBinaryWide
            | Win32Declare::GetPrivateProfileStringAnsi
            | Win32Declare::GetPrivateProfileStringWide
            | Win32Declare::WritePrivateProfileStringAnsi
            | Win32Declare::WritePrivateProfileStringWide
            | Win32Declare::MoveFileExWide
            | Win32Declare::CreateDirectoryWide
            | Win32Declare::GetFileAttributesWide
            | Win32Declare::GetShortPathNameWide
            | Win32Declare::GetTempPathAnsi
            | Win32Declare::WNetGetConnectionWide
            | Win32Declare::MakeSureDirectoryPathExists
            | Win32Declare::FindFirstFileAnsi
            | Win32Declare::FindFirstFileWide
            | Win32Declare::FindFirstFileExWide
            | Win32Declare::FindNextFileAnsi
            | Win32Declare::FindNextFileWide
            | Win32Declare::FindClose
            | Win32Declare::GlobalAlloc
            | Win32Declare::GlobalAllocLongCount
            | Win32Declare::GlobalLock
            | Win32Declare::GlobalUnlock
            | Win32Declare::GlobalSize
            | Win32Declare::GlobalFree
            | Win32Declare::NoWindow
            | Win32Declare::GetDeviceContext
            | Win32Declare::FileTimeToSystemTime
            | Win32Declare::SystemTimeToFileTime
    )
}

pub(super) fn address(entry: Win32Declare) -> usize {
    let address = match entry {
        Win32Declare::Sleep => sleep as *const (),
        Win32Declare::GetCurrentProcessId => process_id as *const (),
        Win32Declare::GetCurrentThreadId => thread_id as *const (),
        Win32Declare::GetTickCount => tick_count as *const (),
        Win32Declare::GetTickCount64 => tick_count64 as *const (),
        Win32Declare::QueryPerformanceCounter => performance_counter as *const (),
        Win32Declare::QueryPerformanceFrequency => performance_frequency as *const (),
        Win32Declare::StringLengthWide => string_length_wide as *const (),
        Win32Declare::GetTempPathWide => get_temp_path_wide as *const (),
        Win32Declare::GetUserNameWide => get_user_name_wide as *const (),
        Win32Declare::GetComputerNameWide => get_computer_name_wide as *const (),
        Win32Declare::MultiByteToWideChar => multi_byte_to_wide_char as *const (),
        Win32Declare::WideCharToMultiByte => wide_char_to_multi_byte as *const (),
        Win32Declare::MoveMemory => move_memory as *const (),
        Win32Declare::MoveMemoryLongCount => move_memory_long_count as *const (),
        Win32Declare::GetSystemTime => get_system_time as *const (),
        Win32Declare::GetLocalTime => get_local_time as *const (),
        Win32Declare::GetTimeZoneInformation => get_time_zone_information as *const (),
        Win32Declare::SystemTimeToTzSpecificLocalTime => {
            system_time_to_tz_specific_local_time as *const ()
        }
        Win32Declare::TzSpecificLocalTimeToSystemTime => {
            tz_specific_local_time_to_system_time as *const ()
        }
        Win32Declare::ZeroMemory => zero_memory as *const (),
        Win32Declare::ZeroMemoryLongCount => zero_memory_long_count as *const (),
        Win32Declare::FillMemory => fill_memory as *const (),
        Win32Declare::FillMemoryLongCount => fill_memory_long_count as *const (),
        Win32Declare::FileTimeToSystemTime => file_time_to_system_time as *const (),
        Win32Declare::SystemTimeToFileTime => system_time_to_file_time as *const (),
        Win32Declare::StringLengthAnsi => string_length_ansi as *const (),
        Win32Declare::CoCreateGuid => co_create_guid as *const (),
        Win32Declare::SetCurrentDirectoryAnsi => set_current_directory_ansi as *const (),
        Win32Declare::SetCurrentDirectoryWide => set_current_directory_wide as *const (),
        Win32Declare::StringCopyAnsi => string_copy_ansi as *const (),
        Win32Declare::StringCopyWide => string_copy_wide as *const (),
        Win32Declare::GetEnvironmentVariableWide => get_environment_variable_wide as *const (),
        Win32Declare::SetEnvironmentVariableWide => set_environment_variable_wide as *const (),
        Win32Declare::StrCmpLogicalWide => str_cmp_logical_wide as *const (),
        Win32Declare::SysAllocString => sys_alloc_string as *const (),
        Win32Declare::SysFreeString => sys_free_string as *const (),
        Win32Declare::SysStringLen => sys_string_len as *const (),
        Win32Declare::SysReAllocString => sys_re_alloc_string as *const (),
        Win32Declare::IidFromString => iid_from_string as *const (),
        Win32Declare::ClsidFromString => clsid_from_string as *const (),
        Win32Declare::DeleteFileAnsi => delete_file_ansi as *const (),
        Win32Declare::DeleteFileWide => delete_file_wide as *const (),
        Win32Declare::SetLastError => set_last_error as *const (),
        Win32Declare::GetLastError => get_last_error as *const (),
        Win32Declare::CryptBinaryToStringWide => crypt_binary_to_string_wide as *const (),
        Win32Declare::CryptStringToBinaryWide => crypt_string_to_binary_wide as *const (),
        Win32Declare::GetPrivateProfileStringAnsi => get_private_profile_string_ansi as *const (),
        Win32Declare::GetPrivateProfileStringWide => get_private_profile_string_wide as *const (),
        Win32Declare::WritePrivateProfileStringAnsi => {
            write_private_profile_string_ansi as *const ()
        }
        Win32Declare::WritePrivateProfileStringWide => {
            write_private_profile_string_wide as *const ()
        }
        Win32Declare::MoveFileExWide => move_file_ex_wide as *const (),
        Win32Declare::CreateDirectoryWide => create_directory_wide as *const (),
        Win32Declare::GetFileAttributesWide => get_file_attributes_wide as *const (),
        Win32Declare::GetShortPathNameWide => get_short_path_name_wide as *const (),
        Win32Declare::GetTempPathAnsi => get_temp_path_ansi as *const (),
        Win32Declare::WNetGetConnectionWide => wnet_get_connection_wide as *const (),
        Win32Declare::MakeSureDirectoryPathExists => make_sure_directory_path_exists as *const (),
        Win32Declare::FindFirstFileAnsi => find_first_file_ansi as *const (),
        Win32Declare::FindFirstFileWide => find_first_file_wide as *const (),
        Win32Declare::FindFirstFileExWide => find_first_file_ex_wide as *const (),
        Win32Declare::FindNextFileAnsi => find_next_file_ansi as *const (),
        Win32Declare::FindNextFileWide => find_next_file_wide as *const (),
        Win32Declare::GlobalAlloc => global_alloc as *const (),
        Win32Declare::GlobalAllocLongCount => global_alloc_long_count as *const (),
        Win32Declare::GlobalLock => global_lock as *const (),
        Win32Declare::GlobalUnlock => global_unlock as *const (),
        Win32Declare::GlobalSize => global_size as *const (),
        Win32Declare::GlobalFree => global_free as *const (),
        Win32Declare::FindClose => find_close as *const (),
        Win32Declare::NoWindow => no_window as *const (),
        Win32Declare::NothingFound => nothing_found as *const (),
        Win32Declare::GetDeviceContext => get_device_context as *const (),
        Win32Declare::ReleaseDeviceContext => release_device_context as *const (),
        Win32Declare::GetDeviceCaps => get_device_caps as *const (),
    };
    address.expose_provenance()
}

fn uptime() -> Option<Duration> {
    #[cfg(target_os = "linux")]
    let clock = libc::CLOCK_BOOTTIME;
    #[cfg(target_os = "macos")]
    let clock = libc::CLOCK_MONOTONIC;
    let mut value = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the selected clock is supported by this OS and value is valid output storage.
    (unsafe { libc::clock_gettime(clock, &mut value) } == 0)
        .then(|| Duration::new(value.tv_sec as u64, value.tv_nsec as u32))
}

/// A window function off Windows: a handle belongs to no window there, so the call fails as the
/// Win32 reference says, with 0 and ERROR_INVALID_WINDOW_HANDLE. The arguments are not read, and
/// the C calling conventions of Linux and macOS let a callee leave them.
unsafe extern "C" fn no_window(host: *const StandardHostServices) -> isize {
    const ERROR_INVALID_WINDOW_HANDLE: i32 = 1400;
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    host.last_dll_error.set(ERROR_INVALID_WINDOW_HANDLE);
    0
}

/// FindWindow and the like off Windows: no such window, no pointer, no screen of Win32.
extern "C" fn nothing_found() -> isize {
    0
}

/// The device context of the whole screen, the only one there is off Windows. No kernel handle:
/// `GetDeviceCaps` and `ReleaseDC` know it.
const SCREEN: isize = 1;

/// GetDC: the screen for window 0, else a failure.
unsafe extern "C" fn get_device_context(host: *const StandardHostServices, window: isize) -> isize {
    // A Long handle fills the low half of the register only.
    if window as i32 == 0 {
        return SCREEN;
    }
    // SAFETY: the caller supplies the owning host for the duration of this call.
    unsafe { no_window(host) }
}

/// ReleaseDC: 1 if the device context was released.
extern "C" fn release_device_context(_window: isize, context: isize) -> isize {
    isize::from(context as i32 as isize == SCREEN)
}

/// GetDeviceCaps: 96 pixels to an inch across (LOGPIXELSX) and down (LOGPIXELSY), Windows'
/// measure at 100 percent, by which forms are placed off Windows. No other quantity is known.
extern "C" fn get_device_caps(context: isize, index: i32) -> isize {
    const LOGPIXELSX: i32 = 88;
    const LOGPIXELSY: i32 = 90;
    if context as i32 as isize == SCREEN && matches!(index, LOGPIXELSX | LOGPIXELSY) {
        96
    } else {
        0
    }
}

extern "C" fn sleep(milliseconds: u32) {
    match milliseconds {
        0 => std::thread::yield_now(),
        u32::MAX => loop {
            std::thread::park();
        },
        ms => std::thread::sleep(Duration::from_millis(u64::from(ms))),
    }
}

/// SetLastError: the calling thread's last-error code, which VBA reads into LastDllError after
/// the call (the Win32 and VBA references).
unsafe extern "C" fn set_last_error(host: *const StandardHostServices, code: u32) {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    host.last_dll_error.set(code as i32);
}

/// GetLastError: the calling thread's last-error code. Excel 16.0.20625 (vbe2, tz1.bas): 0 when
/// VBA built a string since the call that set it (`SetLastError 5`, a concatenation,
/// `GetLastError()` reads 0), which the caller of every built-in entry applies.
unsafe extern "C" fn get_last_error(host: *const StandardHostServices) -> u32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    host.last_dll_error.get() as u32
}

const CRYPT_STRING_BASE64: u32 = 1;
const CRYPT_STRING_BASE64URI: u32 = 0x0d;
const CRYPT_STRING_NOCRLF: u32 = 0x4000_0000;
const CRYPT_STRING_NOCR: u32 = 0x8000_0000;
const ERROR_INVALID_DATA: i32 = 13;
const ERROR_MORE_DATA: i32 = 234;

fn refuse_crypt(host: &StandardHostServices, operation: &'static str) -> i32 {
    host.refuse_declare(host.unsupported(crate::model::CapabilityId::DynamicLinking, operation));
    0
}

/// CryptBinaryToStringW with CRYPT_STRING_BASE64 (the Win32 reference): a NULL output stores
/// the length including the NUL; otherwise the string and its NUL are written and the length
/// without the NUL stored. Excel 16.0.20625 (vbe2, b64.bas): lines of 64 characters each end
/// with CR LF, with LF alone under CRYPT_STRING_NOCR, and there are none under
/// CRYPT_STRING_NOCRLF; no bytes is 0 with ERROR_INVALID_PARAMETER; a buffer with room for the
/// text but not its NUL is 0 with ERROR_MORE_DATA and the size stored, a smaller one the same
/// with the count left as passed; neither is written to. Success leaves the last error alone.
unsafe extern "C" fn crypt_binary_to_string_wide(
    host: *const StandardHostServices,
    binary: *const u8,
    count: u32,
    flags: u32,
    output: *mut u16,
    length: *mut u32,
) -> i32 {
    const OPERATION: &str = "crypt_binary_to_string";
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    let line_break = match flags ^ CRYPT_STRING_BASE64 {
        0 => Some("\r\n"),
        CRYPT_STRING_NOCR => Some("\n"),
        flags
            if flags == CRYPT_STRING_NOCRLF
                || flags == (CRYPT_STRING_NOCRLF | CRYPT_STRING_NOCR) =>
        {
            None
        }
        _ => return refuse_crypt(host, OPERATION),
    };
    if binary.is_null() || length.is_null() {
        return refuse_crypt(host, OPERATION);
    }
    if count == 0 {
        host.last_dll_error.set(ERROR_INVALID_PARAMETER);
        return 0;
    }
    // SAFETY: the Declare caller supplies `count` readable bytes.
    let bytes = unsafe { std::slice::from_raw_parts(binary, count as usize) };
    let text = match line_break {
        Some(line_break) => super::base64::encode_lines(bytes, line_break),
        None => super::base64::encode(bytes),
    };
    let text: Vec<u16> = text.encode_utf16().collect();
    let Ok(needed) = u32::try_from(text.len() + 1) else {
        return refuse_crypt(host, OPERATION);
    };
    if output.is_null() {
        // SAFETY: the caller supplies a writable DWORD.
        unsafe { length.write_unaligned(needed) };
        return 1;
    }
    // SAFETY: the caller supplies a readable DWORD.
    let room = unsafe { length.read_unaligned() };
    if room < needed {
        if room == needed - 1 {
            // SAFETY: the caller supplies a writable DWORD.
            unsafe { length.write_unaligned(needed) };
        }
        host.last_dll_error.set(ERROR_MORE_DATA);
        return 0;
    }
    for (index, unit) in text.iter().copied().chain([0]).enumerate() {
        // SAFETY: the caller's DWORD says the buffer holds `needed` UTF-16 units.
        unsafe { output.add(index).write_unaligned(unit) };
    }
    // SAFETY: as above.
    unsafe { length.write_unaligned(needed - 1) };
    1
}

/// CryptStringToBinaryW with CRYPT_STRING_BASE64 (the Win32 reference): cchString 0 reads to
/// the NUL; a NULL output stores the bytes needed; pdwSkip reads 0 (no header) and pdwFlags the
/// format used. Excel 16.0.20625 (vbe2, b64.bas): an empty text is 0 with
/// ERROR_INVALID_PARAMETER and nothing stored; invalid text and a buffer too small are 0 with
/// ERROR_INVALID_DATA, pdwSkip and pdwFlags 0, and the count and the buffer as they were; a
/// text in the URL-safe alphabet decodes with pdwFlags CRYPT_STRING_BASE64URI. Success leaves
/// the last error alone.
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn crypt_string_to_binary_wide(
    host: *const StandardHostServices,
    text: *const u16,
    count: u32,
    flags: u32,
    binary: *mut u8,
    size: *mut u32,
    skip: *mut u32,
    used: *mut u32,
) -> i32 {
    use super::base64::Decoded;
    const OPERATION: &str = "crypt_string_to_binary";
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    if flags != CRYPT_STRING_BASE64 || text.is_null() || size.is_null() {
        return refuse_crypt(host, OPERATION);
    }
    let units = if count == 0 {
        // SAFETY: cchString 0 means a NUL-terminated string.
        unsafe { wide_units(text) }
    } else {
        // SAFETY: the caller supplies `count` readable UTF-16 units.
        unsafe { std::slice::from_raw_parts(text, count as usize) }.to_vec()
    };
    if units.is_empty() {
        host.last_dll_error.set(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let store = |skipped: u32, format: u32| {
        // SAFETY: the caller supplies writable DWORDs or NULL.
        unsafe {
            if !skip.is_null() {
                skip.write_unaligned(skipped);
            }
            if !used.is_null() {
                used.write_unaligned(format);
            }
        }
    };
    let (bytes, url_safe) = match super::base64::decode(&units) {
        Decoded::Bytes(bytes, url_safe) => (bytes, url_safe),
        Decoded::Invalid => {
            store(0, 0);
            host.last_dll_error.set(ERROR_INVALID_DATA);
            return 0;
        }
    };
    let Ok(needed) = u32::try_from(bytes.len()) else {
        return refuse_crypt(host, OPERATION);
    };
    if !binary.is_null() {
        // SAFETY: the caller supplies a readable DWORD.
        if unsafe { size.read_unaligned() } < needed {
            store(0, 0);
            host.last_dll_error.set(ERROR_INVALID_DATA);
            return 0;
        }
        // SAFETY: the caller's DWORD says the buffer holds `needed` bytes.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), binary, bytes.len()) };
    }
    // SAFETY: the caller supplies a writable DWORD.
    unsafe { size.write_unaligned(needed) };
    store(
        0,
        if url_safe {
            CRYPT_STRING_BASE64URI
        } else {
            CRYPT_STRING_BASE64
        },
    );
    1
}

extern "C" fn process_id() -> u32 {
    std::process::id()
}

extern "C" fn thread_id() -> u32 {
    // SAFETY: gettid takes no arguments and cannot fail.
    #[cfg(target_os = "linux")]
    return unsafe { libc::gettid() } as u32;
    #[cfg(target_os = "macos")]
    return {
        let mut id = 0u64;
        // SAFETY: a null thread means the calling thread; id is valid output storage.
        unsafe { libc::pthread_threadid_np(0, &mut id) };
        id as u32
    };
}

extern "C" fn tick_count() -> u32 {
    tick_count64() as u32
}

extern "C" fn tick_count64() -> u64 {
    uptime().map_or(0, |value| value.as_millis() as u64)
}

unsafe extern "C" fn performance_counter(output: *mut i64) -> i32 {
    let Some(value) = uptime().filter(|_| !output.is_null()) else {
        return 0;
    };
    // SAFETY: the Declare caller supplies a writable LARGE_INTEGER.
    unsafe { output.write_unaligned(value.as_nanos() as i64) };
    1
}

unsafe extern "C" fn performance_frequency(output: *mut i64) -> i32 {
    if output.is_null() {
        return 0;
    }
    // SAFETY: the Declare caller supplies a writable LARGE_INTEGER.
    unsafe { output.write_unaligned(1_000_000_000) };
    1
}

unsafe extern "C" fn string_length_wide(text: *const u16) -> i32 {
    if text.is_null() {
        return 0;
    }
    let mut len = 0;
    // SAFETY: the Declare caller supplies a readable, NUL-terminated UTF-16 string.
    while unsafe { text.add(len).read_unaligned() } != 0 {
        len += 1;
    }
    len as i32
}

/// lstrcpyA: the string and its terminating NUL into `dest`; `dest`, or NULL for a null
/// pointer ("If the function fails, the return value is NULL").
unsafe extern "C" fn string_copy_ansi(dest: *mut u8, src: *const std::ffi::c_char) -> usize {
    if dest.is_null() || src.is_null() {
        return 0;
    }
    // SAFETY: the Declare caller supplies a NUL-terminated source and a buffer large enough for
    // it, as the native function requires.
    unsafe {
        let bytes = std::ffi::CStr::from_ptr(src).count_bytes() + 1;
        std::ptr::copy(src.cast::<u8>(), dest, bytes);
    }
    dest.expose_provenance()
}

/// lstrcpyW: as lstrcpyA over UTF-16 units.
unsafe extern "C" fn string_copy_wide(dest: *mut u16, src: *const u16) -> usize {
    if dest.is_null() || src.is_null() {
        return 0;
    }
    // SAFETY: as string_copy_ansi; the units before the NUL are counted first.
    unsafe {
        let units = string_length_wide(src) as usize + 1;
        std::ptr::copy(src.cast::<u8>(), dest.cast::<u8>(), units * 2);
    }
    dest.expose_provenance()
}

/// What the text of a GUID parses to.
enum GuidText {
    /// "{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}", hex digits in either case.
    Guid([u8; 16]),
    /// 38 characters that stop being that: zeros but for the digits read before the fault.
    Partial([u8; 16]),
    /// Text of another length or without the opening brace.
    Other,
}

// Offset and byte count of each hex field, its native endianness and its delimiter.
const GUID_FIELDS: [(usize, usize, bool, u8); 5] = [
    (0, 4, true, b'-'),
    (4, 2, true, b'-'),
    (6, 2, true, b'-'),
    (8, 2, false, b'-'),
    (10, 6, false, b'}'),
];

fn hex_digit(unit: u16) -> Option<u32> {
    char::from_u32(u32::from(unit))?.to_digit(16)
}

/// Reads a GUID's 38 characters in order, field by field: Data1, Data2 and Data3 little-endian,
/// then Data4's eight bytes.
fn parse_guid_text(units: &[u16]) -> GuidText {
    if units.len() != 38 {
        return GuidText::Other;
    }
    let mut guid = [0u8; 16];
    // Keep consumption explicit. With rustc 1.95 -O the conditional cursor
    // increment on matching '{' was lost and the first digit read it again.
    let mut text = units.iter().copied();
    if text.next() != Some(u16::from(b'{')) {
        return GuidText::Other;
    }
    for (first, count, little_endian, after) in GUID_FIELDS {
        let mut value = 0u64;
        let mut complete = true;
        for _ in 0..count * 2 {
            match text.next().and_then(hex_digit) {
                Some(digit) => value = value << 4 | u64::from(digit),
                None => {
                    complete = false;
                    break;
                }
            }
        }
        let bytes = value.to_le_bytes();
        for index in 0..count {
            guid[first + index] = if little_endian {
                bytes[index]
            } else {
                bytes[count - 1 - index]
            };
        }
        if !complete || text.next() != Some(u16::from(after)) {
            return GuidText::Partial(guid);
        }
    }
    GuidText::Guid(guid)
}

/// IIDFromString as Excel 16.0.20625 answers decl3.bas (vbe2): S_OK and the GUID for 38
/// characters in braces; E_INVALIDARG with the GUID untouched for text of another length (no
/// braces, a short group, a leading space, an empty string, a ProgID); CO_E_IIDSTRING for a bad
/// digit, the GUID zeroed but for the digits read before it. Decl5Safe reads
/// CO_E_IIDSTRING and leaves the output for a 38-character string without braces.
unsafe extern "C" fn iid_from_string(
    host: *const StandardHostServices,
    text: *const u16,
    output: *mut u8,
) -> i32 {
    const E_INVALIDARG: i32 = 0x8007_0057_u32 as i32;
    const CO_E_IIDSTRING: i32 = 0x8004_01F4_u32 as i32;
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    if text.is_null() {
        host.refuse_declare(host.unsupported(
            crate::model::CapabilityId::DynamicLinking,
            "guid_from_string",
        ));
        return 0;
    }
    // SAFETY: the Declare caller supplies a readable, NUL-terminated UTF-16 string.
    let units = unsafe { wide_units(text) };
    if units.len() != 38 {
        return E_INVALIDARG;
    }
    let (guid, result) = match parse_guid_text(&units) {
        GuidText::Guid(guid) => (guid, 0),
        GuidText::Partial(guid) => (guid, CO_E_IIDSTRING),
        GuidText::Other => return CO_E_IIDSTRING,
    };
    // SAFETY: the Declare plan checked the argument is a GUID-sized record.
    unsafe { std::ptr::copy_nonoverlapping(guid.as_ptr(), output, guid.len()) };
    result
}

/// The observed portable classes' CLSIDs, in their public registry form
/// (Excel 20625, Decl5Safe). Resolving an ID creates no object.
const PORTABLE_CLSIDS: [(&str, &str); 7] = [
    (
        "Scripting.Dictionary",
        "{EE09B103-97E0-11CF-978F-00A02463E06F}",
    ),
    (
        "Scripting.FileSystemObject",
        "{0D43FE01-F093-11CF-8940-00A0C9054228}",
    ),
    ("VBScript.RegExp", "{3F4DACA4-160D-11D2-A8E9-00104B365C9F}"),
    (
        "MSXML2.DOMDocument.6.0",
        "{88D96A05-F192-11D4-A65F-0040963251E5}",
    ),
    ("ADODB.Stream", "{00000566-0000-0010-8000-00AA006D2EA4}"),
    ("WScript.Shell", "{72C24DD5-D70A-438B-8A42-98424B88AFB8}"),
    ("WScript.Network", "{093FF999-1EA0-4079-9525-9614C3504B74}"),
];

/// The bytes CLSIDFromString parsed before an invalid digit or delimiter.
/// The caller's other bytes stay as they were (Decl5Safe).
fn parse_clsid(units: &[u16]) -> ([Option<u8>; 16], bool) {
    let mut bytes = [None; 16];
    let mut text = units.iter().copied().skip(1);
    for (start, count, little_endian, delimiter) in GUID_FIELDS {
        let field = &mut bytes[start..start + count];
        for index in 0..count {
            let (Some(high), Some(low)) = (
                text.next().and_then(hex_digit),
                text.next().and_then(hex_digit),
            ) else {
                return (bytes, false);
            };
            let index = if little_endian {
                count - 1 - index
            } else {
                index
            };
            field[index] = Some((high * 16 + low) as u8);
        }
        if text.next() != Some(u16::from(delimiter)) {
            return (bytes, false);
        }
    }
    (bytes, text.next().is_none())
}

/// CLSIDFromString reads a formatted GUID or a known ProgID (decl3 and
/// Decl5Safe). NULL returns GUID_NULL; an empty ProgID leaves the output.
unsafe extern "C" fn clsid_from_string(
    _host: *const StandardHostServices,
    text: *const u16,
    output: *mut u8,
) -> i32 {
    const CO_E_CLASSSTRING: i32 = 0x8004_01F3_u32 as i32;
    if text.is_null() {
        // SAFETY: the Declare plan checked the argument is a GUID-sized record.
        unsafe { output.write_bytes(0, 16) };
        return 0;
    }
    // SAFETY: the Declare caller supplies a readable, NUL-terminated UTF-16 string.
    let units = unsafe { wide_units(text) };
    let Some(&first) = units.first() else {
        return CO_E_CLASSSTRING;
    };
    if first == u16::from(b'{') {
        let (bytes, complete) = parse_clsid(&units);
        for (index, byte) in bytes.into_iter().enumerate() {
            if let Some(byte) = byte {
                // SAFETY: the Declare plan checked all 16 output bytes.
                unsafe { output.add(index).write(byte) };
            }
        }
        return if complete { 0 } else { CO_E_CLASSSTRING };
    }

    let prog_id = String::from_utf16_lossy(&units);
    let known = PORTABLE_CLSIDS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(&prog_id));
    let (bytes, result) = if let Some((_, guid)) = known
        && let GuidText::Guid(bytes) = parse_guid_text(&guid.encode_utf16().collect::<Vec<_>>())
    {
        (bytes, 0)
    } else {
        ([0; 16], CO_E_CLASSSTRING)
    };
    // SAFETY: the Declare plan checked the argument is a GUID-sized record.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
    result
}

/// SysAllocString: a new BSTR holding the string at `text`; NULL for a NULL pointer.
unsafe extern "C" fn sys_alloc_string(text: *const u16) -> *mut u16 {
    if text.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: the Declare caller supplies a readable, NUL-terminated UTF-16 string.
    let units = unsafe { wide_units(text) };
    BStr::from_utf16_units(&units).map_or(std::ptr::null_mut(), BStr::into_raw_bstr)
}

/// SysFreeString: frees a BSTR of VBA's allocator (NULL is allowed).
unsafe extern "C" fn sys_free_string(bstr: *mut u16) {
    // SAFETY: the caller hands over a BSTR it owns, as the native function requires.
    unsafe { oleaut::sys_free_string(bstr) };
}

/// SysStringLen: the characters in a BSTR, not counting the terminator; 0 for NULL.
unsafe extern "C" fn sys_string_len(bstr: *const u16) -> u32 {
    // SAFETY: the caller passes a live BSTR or NULL.
    unsafe { oleaut::sys_string_byte_len(bstr) / 2 }
}

/// SysReAllocString: `*slot` becomes a new BSTR copied from `text` and the old one is freed;
/// TRUE (1). A NULL slot or source is refused: the reference does not say what it does.
unsafe extern "C" fn sys_re_alloc_string(
    host: *const StandardHostServices,
    slot: *mut *mut u16,
    text: *const u16,
) -> i32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    if slot.is_null() || text.is_null() {
        host.refuse_declare(host.unsupported(
            crate::model::CapabilityId::DynamicLinking,
            "sys_re_alloc_string",
        ));
        return 0;
    }
    // SAFETY: as SysAllocString; the slot holds a BSTR the caller owns, read and written
    // unaligned. The copy is made before the old string is freed, so `text` may point into it.
    unsafe {
        let fresh = sys_alloc_string(text);
        let old = slot.read_unaligned();
        slot.write_unaligned(fresh);
        oleaut::sys_free_string(old);
    }
    1
}

/// The units of a NUL-terminated UTF-16 string at an address a Declare passed, which need not
/// be aligned.
///
/// # Safety
/// `text` is readable up to and including its NUL unit.
unsafe fn wide_units(text: *const u16) -> Vec<u16> {
    // SAFETY: the caller's contract; every unit is read unaligned.
    (0..)
        .map(|index| unsafe { text.add(index).read_unaligned() })
        .take_while(|&unit| unit != 0)
        .collect()
}

unsafe extern "C" fn string_length_ansi(text: *const std::ffi::c_char) -> i32 {
    if text.is_null() {
        return 0;
    }
    // SAFETY: the Declare caller supplies a readable, NUL-terminated byte string.
    unsafe { std::ffi::CStr::from_ptr(text) }.count_bytes() as i32
}

/// GetEnvironmentVariableW over the session's Windows environment (the one Environ reads): the
/// characters stored without the terminating null; with too small a buffer, the size needed
/// with it and the buffer untouched; 0 and ERROR_ENVVAR_NOT_FOUND (203) for a missing name.
/// GetTempPathA (Win32 reference): the path named by TMP, else TEMP, else USERPROFILE, fully
/// qualified and ending with a backslash, in the active code page; its length, or the size needed
/// (terminator included) when the buffer is too small. The Windows directory fallback, a value
/// that is not a plain `X:\` path, one the code page cannot hold and one over MAX_PATH are
/// refused: the reference does not give those answers here.
unsafe extern "C" fn get_temp_path_ansi(
    host: *const StandardHostServices,
    capacity: u32,
    buffer: *mut u8,
) -> u32 {
    const MAX_PATH: usize = 260;
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    let refuse = || {
        host.refuse_declare(
            host.unsupported(crate::model::CapabilityId::ProcessEnv, "declare_temp_path"),
        );
        0
    };
    let environment = host.windows_environment();
    let value = ["TMP", "TEMP", "USERPROFILE"].iter().find_map(|wanted| {
        environment
            .iter()
            .find(|(key, _)| {
                key.to_str()
                    .is_some_and(|key| fold_env_name(key) == *wanted)
            })
            .map(|(_, value)| value.clone())
    });
    let Some(mut text) = value.and_then(|value| value.into_string().ok()) else {
        return refuse();
    };
    if !text.ends_with('\\') {
        text.push('\\');
    }
    let bytes = text.as_bytes();
    // The folders between `X:\` and the final backslash.
    let folders = text.get(3..text.len() - 1).unwrap_or("");
    let plain = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'\\'
        && !text.contains(['/', '*', '?'])
        && (folders.is_empty()
            || folders
                .split('\\')
                .all(|name| !matches!(name, "" | "." | "..")));
    if !plain {
        return refuse();
    }
    let codepage = active_codepage().unwrap_or(DEFAULT_CODEPAGE);
    let Some((encoded, false)) = encode_codepage(&text, codepage, false, b"?") else {
        return refuse();
    };
    // A size with a null buffer ends Excel (vbe2, temp1.bas): no answer to give.
    if encoded.len() > MAX_PATH || (buffer.is_null() && capacity != 0) {
        return refuse();
    }
    // Excel 16.0.20625 (vbe2, temp1v.bas): LastDllError 126 after every call, whether the path
    // fitted or not, as after GetTempPathW.
    host.last_dll_error.set(126);
    let length = encoded.len() as u32;
    if buffer.is_null() || capacity <= length {
        return length + 1;
    }
    // SAFETY: the buffer holds `capacity` bytes, more than the path and its terminator.
    unsafe {
        std::ptr::copy_nonoverlapping(encoded.as_ptr(), buffer, encoded.len());
        buffer.add(encoded.len()).write(0);
    }
    length
}

unsafe extern "C" fn get_environment_variable_wide(
    host: *const StandardHostServices,
    name: *const u16,
    buffer: *mut u16,
    capacity: u32,
) -> u32 {
    const ERROR_ENVVAR_NOT_FOUND: i32 = 203;
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    if name.is_null() {
        host.last_dll_error.set(ERROR_ENVVAR_NOT_FOUND);
        return 0;
    }
    // SAFETY: the Declare caller supplies a readable, NUL-terminated UTF-16 name.
    let name = String::from_utf16_lossy(&unsafe { wide_units(name) });
    let wanted = fold_env_name(&name);
    let declared = host
        .dynlink_state
        .try_borrow()
        .ok()
        .and_then(|state| state.declared_environment.get(&wanted).cloned());
    let value = match declared {
        Some(declared) => declared,
        None => host
            .windows_environment()
            .into_iter()
            .find(|(key, _)| key.to_str().is_some_and(|key| fold_env_name(key) == wanted))
            .map(|(_, value)| value.to_string_lossy().encode_utf16().collect::<Vec<u16>>()),
    };
    let Some(value) = value else {
        host.last_dll_error.set(ERROR_ENVVAR_NOT_FOUND);
        return 0;
    };
    let Ok(length) = u32::try_from(value.len()) else {
        return 0;
    };
    if buffer.is_null() || capacity <= length {
        return length + 1;
    }
    // SAFETY: the buffer holds `capacity` units, more than the value and its terminator.
    unsafe {
        std::ptr::copy_nonoverlapping(
            value.as_ptr().cast::<u8>(),
            buffer.cast::<u8>(),
            value.len() * 2,
        );
        buffer.add(value.len()).write_unaligned(0);
    }
    length
}

/// SetEnvironmentVariableW as Excel 16.0.20625 answers env1.bas (vbe2): a value sets or replaces
/// the variable whatever the name's case, a null value removes it (a missing one too), both
/// return 1 and leave the last error alone. Decl5Safe accepts "=" as an initial
/// character; an empty name or a subsequent "=" returns 0 with 87.
/// GetEnvironmentVariableW reads the result; VBA's `Environ` and its count do not change.
unsafe extern "C" fn set_environment_variable_wide(
    host: *const StandardHostServices,
    name: *const u16,
    value: *const u16,
) -> u32 {
    const ERROR_INVALID_PARAMETER: i32 = 87;
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    let name = if name.is_null() {
        String::new()
    } else {
        // SAFETY: the Declare caller supplies a readable, NUL-terminated UTF-16 name.
        String::from_utf16_lossy(&unsafe { wide_units(name) })
    };
    let visible_name = name.strip_prefix('=').unwrap_or(&name);
    if visible_name.is_empty() || visible_name.contains('=') {
        host.last_dll_error.set(ERROR_INVALID_PARAMETER);
        return 0;
    }
    // SAFETY: a non-null value is a readable, NUL-terminated UTF-16 string.
    let value = (!value.is_null()).then(|| unsafe { wide_units(value) });
    let Ok(mut state) = host.dynlink_state.try_borrow_mut() else {
        host.last_dll_error.set(ERROR_INVALID_PARAMETER);
        return 0;
    };
    state
        .declared_environment
        .insert(fold_env_name(&name), value);
    1
}

/// shlwapi StrCmpLogicalW: -1, 0 or 1 by the logical ordering (a null pointer as an empty
/// string).
unsafe extern "C" fn str_cmp_logical_wide(left: *const u16, right: *const u16) -> i32 {
    let units = |text: *const u16| {
        if text.is_null() {
            Vec::new()
        } else {
            // SAFETY: the Declare caller supplies a readable, NUL-terminated UTF-16 string.
            unsafe { wide_units(text) }
        }
    };
    calcvba_runtime::string_compare::compare_logical_utf16(&units(left), &units(right)) as i32
}

/// The text of a ByVal String argument: VBA passes a NUL-terminated copy in the active code
/// page; `None` for a NULL pointer.
///
/// # Safety
/// `path` is NULL or a readable, NUL-terminated byte string.
unsafe fn ansi_argument(path: *const std::ffi::c_char) -> Option<String> {
    (!path.is_null()).then(|| {
        // SAFETY: the caller guarantees a NUL-terminated string.
        let bytes = unsafe { std::ffi::CStr::from_ptr(path) }.to_bytes();
        let codepage = active_codepage().unwrap_or(DEFAULT_CODEPAGE);
        decode_codepage(bytes, codepage, false)
            .unwrap_or_else(|| String::from_utf8_lossy(bytes).into_owned())
    })
}

/// The text at a wide-string address; `None` for a NULL pointer.
///
/// # Safety
/// `path` is NULL or a readable, NUL-terminated UTF-16 string.
unsafe fn wide_argument(path: *const u16) -> Option<String> {
    // SAFETY: the caller guarantees a NUL-terminated UTF-16 string.
    (!path.is_null()).then(|| String::from_utf16_lossy(&unsafe { wide_units(path) }))
}

unsafe extern "C" fn set_current_directory_ansi(
    host: *const StandardHostServices,
    path: *const std::ffi::c_char,
) -> i32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: VBA passes a ByVal String as a NUL-terminated copy.
    set_current_directory(host, unsafe { ansi_argument(path) })
}

unsafe extern "C" fn set_current_directory_wide(
    host: *const StandardHostServices,
    path: *const u16,
) -> i32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: the Declare caller supplies a readable, NUL-terminated UTF-16 string.
    set_current_directory(host, unsafe { wide_argument(path) })
}

unsafe extern "C" fn delete_file_ansi(
    host: *const StandardHostServices,
    path: *const std::ffi::c_char,
) -> i32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: VBA passes a ByVal String as a NUL-terminated copy.
    delete_file(host, unsafe { ansi_argument(path) })
}

unsafe extern "C" fn delete_file_wide(host: *const StandardHostServices, path: *const u16) -> i32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: the Declare caller supplies a readable, NUL-terminated UTF-16 string.
    delete_file(host, unsafe { wide_argument(path) })
}

/// DeleteFile: nonzero on success; 0 with the error the Win32 reference names for a missing
/// (ERROR_FILE_NOT_FOUND) or read-only (ERROR_ACCESS_DENIED) file. Other failures are refused:
/// the reference does not give their error. A success leaves LastDllError as it was, which
/// Excel may not (RUN-ON-WINDOWS asks).
fn delete_file(host: &StandardHostServices, text: Option<String>) -> i32 {
    match host.declare_delete_file(text.as_deref()) {
        Ok(Ok(())) => 1,
        Ok(Err(code)) => {
            host.last_dll_error.set(code);
            0
        }
        Err(error) => {
            host.refuse_declare(error);
            0
        }
    }
}

/// GetPrivateProfileString's answer for decoded arguments: the file's value, the default, or
/// the section or key names (Win32 reference), with the last error the lookup leaves. Excel
/// 16.0.20625 (vbe2, ini1v.bas): 2 when the default is the answer (a missing key, section or
/// file), 3 when the file's folder is missing. A name without a path is a file of the Windows
/// directory (Win32 reference).
fn private_profile_answer(
    host: &StandardHostServices,
    section: Option<String>,
    key: Option<String>,
    default: Option<String>,
    file: Option<String>,
) -> Result<(super::win32_profile::Answer, i32), crate::HalError> {
    use super::win32_profile::{Profile, missing_file_lookup};
    let refused = || {
        host.unsupported(
            crate::model::CapabilityId::FileSystemIo,
            "get_private_profile_string",
        )
    };
    let file = file.ok_or_else(refused)?;
    let read = if file.contains(['\\', '/', ':']) {
        let path = host.declare_profile_path(Some(&file), false)?;
        host.declare_profile_read(&path)?
    } else {
        let windows = format!("C:\\Windows\\{file}");
        match host.declare_profile_path(Some(&windows), false) {
            Ok(path) => Ok(host.declare_profile_read(&path)?.unwrap_or(None)),
            Err(_) => Ok(None),
        }
    };
    let (section, key, default) = (section.as_deref(), key.as_deref(), default.as_deref());
    match read {
        Ok(Some((text, _))) => Profile::parse(&text)
            .and_then(|profile| profile.lookup(section, key, default))
            .map(|(answer, found)| (answer, if found { 0 } else { 2 }))
            .ok_or_else(refused),
        Ok(None) => missing_file_lookup(section, key, default)
            .map(|answer| (answer, 2))
            .ok_or_else(refused),
        Err(code) => missing_file_lookup(section, key, default)
            .map(|answer| (answer, code))
            .ok_or_else(refused),
    }
}

/// GetPrivateProfileStringA: the answer in the active code page, truncated as the reference
/// counts (a truncation that would split a non-ASCII character is refused); an answer cut
/// short leaves ERROR_MORE_DATA (Excel 16.0.20625, ini1v.bas).
unsafe extern "C" fn get_private_profile_string_ansi(
    host: *const StandardHostServices,
    section: *const std::ffi::c_char,
    key: *const std::ffi::c_char,
    default: *const std::ffi::c_char,
    buffer: *mut u8,
    size: u32,
    file: *const std::ffi::c_char,
) -> u32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: VBA passes each ByVal String (or As Any) argument as a NUL-terminated copy or NULL.
    let (section, key, default, file) = unsafe {
        (
            ansi_argument(section),
            ansi_argument(key),
            ansi_argument(default),
            ansi_argument(file),
        )
    };
    let codepage = active_codepage().unwrap_or(DEFAULT_CODEPAGE);
    let filled =
        private_profile_answer(host, section, key, default, file).and_then(|(answer, code)| {
            let ascii = match &answer {
                super::win32_profile::Answer::Text(text) => text.is_ascii(),
                super::win32_profile::Answer::Names(names) => names.iter().all(|n| n.is_ascii()),
            };
            let encode = |text: &str| {
                encode_codepage(text, codepage, false, b"?")
                    .map_or_else(Vec::new, |(bytes, _)| bytes)
            };
            let (bytes, count, cut) =
                super::win32_profile::fill(&answer, size as usize, encode, 0u8);
            if buffer.is_null() || (cut && !ascii) {
                return Err(host.unsupported(
                    crate::model::CapabilityId::FileSystemIo,
                    "get_private_profile_string",
                ));
            }
            Ok((
                bytes,
                count,
                if cut && code == 0 {
                    ERROR_MORE_DATA
                } else {
                    code
                },
            ))
        });
    match filled {
        Ok((bytes, count, code)) => {
            // SAFETY: the caller's nSize says the buffer holds `size` bytes; `bytes` is no longer.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, bytes.len()) };
            host.last_dll_error.set(code);
            count as u32
        }
        Err(error) => {
            host.refuse_declare(error);
            0
        }
    }
}

/// GetPrivateProfileStringW: as the ANSI form, in UTF-16 units.
unsafe extern "C" fn get_private_profile_string_wide(
    host: *const StandardHostServices,
    section: *const u16,
    key: *const u16,
    default: *const u16,
    buffer: *mut u16,
    size: u32,
    file: *const u16,
) -> u32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: each argument is NULL or a NUL-terminated UTF-16 string.
    let (section, key, default, file) = unsafe {
        (
            wide_argument(section),
            wide_argument(key),
            wide_argument(default),
            wide_argument(file),
        )
    };
    let filled =
        private_profile_answer(host, section, key, default, file).and_then(|(answer, code)| {
            if buffer.is_null() {
                return Err(host.unsupported(
                    crate::model::CapabilityId::FileSystemIo,
                    "get_private_profile_string",
                ));
            }
            let (units, count, cut) = super::win32_profile::fill(
                &answer,
                size as usize,
                |text| text.encode_utf16().collect(),
                0u16,
            );
            Ok((
                units,
                count,
                if cut && code == 0 {
                    ERROR_MORE_DATA
                } else {
                    code
                },
            ))
        });
    match filled {
        Ok((units, count, code)) => {
            for (index, unit) in units.into_iter().enumerate() {
                // SAFETY: the caller's nSize says the buffer holds `size` units; `units` is no
                // longer.
                unsafe { buffer.add(index).write_unaligned(unit) };
            }
            host.last_dll_error.set(code);
            count as u32
        }
        Err(error) => {
            host.refuse_declare(error);
            0
        }
    }
}

/// WritePrivateProfileString for decoded arguments (Win32 reference): a NULL key deletes the
/// section, a NULL string the key; a missing file is created, in the active code page. Excel
/// 16.0.20625 (vbe2, ini1v.bas): NULL section, key and string (the cache flush) return zero
/// with ERROR_FILE_NOT_FOUND; a deletion in a file that does not exist creates it empty; a
/// read-only file is zero with 5 and a missing folder zero with 3. A file that would not change
/// is not written. A Unicode file and a name without a full path are refused.
fn write_private_profile(
    host: &StandardHostServices,
    section: Option<String>,
    key: Option<String>,
    value: Option<String>,
    file: Option<String>,
) -> i32 {
    use super::win32_profile::{Profile, create};
    let refused = || {
        host.unsupported(
            crate::model::CapabilityId::FileSystemIo,
            "write_private_profile_string",
        )
    };
    if section.is_none() && key.is_none() && value.is_none() && file.is_some() {
        host.last_dll_error.set(2);
        return 0;
    }
    let result = (|| {
        let section = section.ok_or_else(refused)?;
        let (key, value) = (key.as_deref(), value.as_deref());
        let path = host.declare_profile_path(file.as_deref(), true)?;
        let text = match host.declare_profile_read(&path)? {
            Err(code) => return Ok(Err(code)),
            Ok(Some((_, true))) => return Err(refused()),
            Ok(Some((text, false))) => {
                let new = Profile::parse(&text)
                    .and_then(|profile| profile.write(&section, key, value))
                    .ok_or_else(refused)?;
                if new == text {
                    return Ok(Ok(()));
                }
                new
            }
            Ok(None) => create(&section, key, value).ok_or_else(refused)?,
        };
        host.declare_profile_write(&path, &text)
    })();
    match result {
        Ok(Ok(())) => 1,
        Ok(Err(code)) => {
            host.last_dll_error.set(code);
            0
        }
        Err(error) => {
            host.refuse_declare(error);
            0
        }
    }
}

unsafe extern "C" fn write_private_profile_string_ansi(
    host: *const StandardHostServices,
    section: *const std::ffi::c_char,
    key: *const std::ffi::c_char,
    value: *const std::ffi::c_char,
    file: *const std::ffi::c_char,
) -> i32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: VBA passes each ByVal String (or As Any) argument as a NUL-terminated copy or NULL.
    let (section, key, value, file) = unsafe {
        (
            ansi_argument(section),
            ansi_argument(key),
            ansi_argument(value),
            ansi_argument(file),
        )
    };
    write_private_profile(host, section, key, value, file)
}

/// WritePrivateProfileStringW: as the ANSI form; a file it creates is in the active code page
/// too (Excel 16.0.20625, ini1v.bas).
unsafe extern "C" fn write_private_profile_string_wide(
    host: *const StandardHostServices,
    section: *const u16,
    key: *const u16,
    value: *const u16,
    file: *const u16,
) -> i32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: each argument is NULL or a NUL-terminated UTF-16 string.
    let (section, key, value, file) = unsafe {
        (
            wide_argument(section),
            wide_argument(key),
            wide_argument(value),
            wide_argument(file),
        )
    };
    write_private_profile(host, section, key, value, file)
}

/// MoveFileExW: nonzero on success, 0 with the last error Excel read for the failure.
unsafe extern "C" fn move_file_ex_wide(
    host: *const StandardHostServices,
    from: *const u16,
    to: *const u16,
    flags: u32,
) -> i32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: the Declare caller supplies NULL or NUL-terminated UTF-16 strings.
    let (from, to) = unsafe { (wide_argument(from), wide_argument(to)) };
    match host.declare_move_file(from.as_deref(), to.as_deref(), flags) {
        Ok(Ok(())) => 1,
        Ok(Err(code)) => {
            host.last_dll_error.set(code);
            0
        }
        Err(error) => {
            host.refuse_declare(error);
            0
        }
    }
}

/// CreateDirectoryW: nonzero on success, 0 with ERROR_ALREADY_EXISTS or ERROR_PATH_NOT_FOUND.
/// Security attributes are refused.
unsafe extern "C" fn create_directory_wide(
    host: *const StandardHostServices,
    path: *const u16,
    security: *const std::ffi::c_void,
) -> i32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: the Declare caller supplies NULL or a NUL-terminated UTF-16 string.
    let text = unsafe { wide_argument(path) };
    let result = if security.is_null() {
        host.declare_create_directory(text.as_deref())
    } else {
        Err(host.unsupported(
            crate::model::CapabilityId::FileSystemIo,
            "declare_create_directory",
        ))
    };
    match result {
        Ok(Ok(())) => 1,
        Ok(Err(code)) => {
            host.last_dll_error.set(code);
            0
        }
        Err(error) => {
            host.refuse_declare(error);
            0
        }
    }
}

/// GetFileAttributesW: the attribute bits, or INVALID_FILE_ATTRIBUTES with ERROR_FILE_NOT_FOUND
/// for a missing file in an existing folder.
unsafe extern "C" fn get_file_attributes_wide(
    host: *const StandardHostServices,
    path: *const u16,
) -> u32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: the Declare caller supplies NULL or a NUL-terminated UTF-16 string.
    let text = unsafe { wide_argument(path) };
    match host.declare_file_attributes(text.as_deref()) {
        Ok(Ok(bits)) => bits,
        Ok(Err(code)) => {
            host.last_dll_error.set(code);
            u32::MAX
        }
        Err(error) => {
            host.refuse_declare(error);
            u32::MAX
        }
    }
}

/// GetShortPathNameW (Win32 reference): the path's length without its terminator, or the size
/// needed with the terminator when the buffer is NULL or too small. The output may be the
/// input's buffer: the input is read before anything is written. Excel 16.0.20625 (vbe2,
/// short1.bas): success leaves LastDllError 0, also straight after SetLastError 5; a missing
/// name returns 0 with 2 or 3; a NULL buffer answers the size whatever size is passed; a buffer
/// too small receives whole chunks of the path, up through the last chunk that
/// fits with room left for a terminator. Only success writes the terminator
/// (ShortChecksum capture).
unsafe extern "C" fn get_short_path_name_wide(
    host: *const StandardHostServices,
    path: *const u16,
    output: *mut u16,
    capacity: u32,
) -> u32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: the Declare caller supplies NULL or a NUL-terminated UTF-16 string.
    let text = unsafe { wide_argument(path) };
    let path = match host.declare_short_path(text.as_deref()) {
        Ok(Ok(path)) => path,
        Ok(Err(code)) => {
            host.last_dll_error.set(code);
            return 0;
        }
        Err(error) => {
            host.refuse_declare(error);
            return 0;
        }
    };
    host.last_dll_error.set(0);
    let length = path.units.len() as u32;
    if output.is_null() {
        return length + 1;
    }
    if capacity <= length {
        let written = path
            .prefix_ends
            .into_iter()
            .take_while(|&end| end < capacity as usize)
            .last()
            .unwrap_or(0);
        if written > 0 {
            // SAFETY: the last complete chunk fits in the caller's buffer.
            unsafe { std::ptr::copy_nonoverlapping(path.units.as_ptr(), output, written) };
        }
        return length + 1;
    }
    // SAFETY: the caller's buffer holds the path and its terminator.
    unsafe {
        std::ptr::copy_nonoverlapping(path.units.as_ptr(), output, path.units.len());
        output.add(path.units.len()).write_unaligned(0);
    }
    length
}

/// MakeSureDirectoryPathExists (dbghelp, imagehlp): TRUE once every folder of the path exists.
unsafe extern "C" fn make_sure_directory_path_exists(
    host: *const StandardHostServices,
    path: *const std::ffi::c_char,
) -> i32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: VBA passes a ByVal String as a NUL-terminated copy.
    let text = unsafe { ansi_argument(path) };
    match host.declare_make_sure_directory_path(text.as_deref()) {
        // Excel 16.0.20625 (vbe2, mkpath1.bas): LastDllError 2 after a call that made a folder.
        Ok(Ok(made)) => {
            if made {
                host.last_dll_error.set(2);
            }
            1
        }
        Ok(Err(code)) => {
            if let Some(code) = code {
                host.last_dll_error.set(code);
            }
            0
        }
        Err(error) => {
            host.refuse_declare(error);
            0
        }
    }
}

/// WNetGetConnectionW as Excel 16.0.20625 answers wnet1.bas (vbe2): a drive letter and colon
/// naming a drive of this PC is "not a redirected device" (ERROR_NOT_CONNECTED, 2250), in
/// either case; a name of any other shape (a trailing backslash, a letter alone, a UNC share, an
/// empty string) is ERROR_BAD_DEVICE (1200); the code is the last error too, and the buffer and
/// its length are not touched. A letter no drive has, and a null name, had no answer and are
/// refused.
unsafe extern "C" fn wnet_get_connection_wide(
    host: *const StandardHostServices,
    local: *const u16,
    _remote: *mut u16,
    _length: *mut u32,
) -> u32 {
    const ERROR_BAD_DEVICE: u32 = 1200;
    const ERROR_NOT_CONNECTED: u32 = 2250;
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: the Declare caller supplies NULL or a NUL-terminated UTF-16 string.
    let name = unsafe { wide_argument(local) };
    let code = match name.as_deref().map(str::as_bytes) {
        Some([letter, b':']) if letter.is_ascii_alphabetic() => host
            .drive_is_mapped(char::from(*letter))
            .then_some(ERROR_NOT_CONNECTED),
        Some(_) => Some(ERROR_BAD_DEVICE),
        None => None,
    };
    let Some(code) = code else {
        host.refuse_declare(host.unsupported(
            crate::model::CapabilityId::FileSystemIo,
            "declare_wnet_connection",
        ));
        return 0;
    };
    host.last_dll_error.set(code as i32);
    code
}

/// A search handle as the Declare passed it: a Long's upper half is not defined, and the
/// handles handed out fit in 32 bits.
fn search_handle(handle: usize) -> usize {
    handle as u32 as usize
}

unsafe extern "C" fn find_first_file_ansi(
    host: *const StandardHostServices,
    name: *const std::ffi::c_char,
    data: *mut u8,
) -> isize {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: VBA passes a ByVal String as a NUL-terminated copy.
    host.declare_find_first(unsafe { ansi_argument(name) }, data, false, false)
}

unsafe extern "C" fn find_first_file_wide(
    host: *const StandardHostServices,
    name: *const u16,
    data: *mut u8,
) -> isize {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: the Declare caller supplies NULL or a NUL-terminated UTF-16 string.
    host.declare_find_first(unsafe { wide_argument(name) }, data, true, false)
}

/// FindFirstFileExW with FindExInfoStandard or FindExInfoBasic (which leaves the 8.3 names
/// out), FindExSearchNameMatch or FindExSearchLimitToDirectories (advisory in the Win32
/// reference; Excel 16.0.20625 listed every entry, find1v.bas), no filter and no flags but
/// FIND_FIRST_EX_LARGE_FETCH; other arguments are refused.
unsafe extern "C" fn find_first_file_ex_wide(
    host: *const StandardHostServices,
    name: *const u16,
    level: i32,
    data: *mut u8,
    search: i32,
    filter: *const std::ffi::c_void,
    flags: u32,
) -> isize {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    if !matches!(level, 0 | 1) || !matches!(search, 0 | 1) || !filter.is_null() || flags & !2 != 0 {
        host.refuse_declare(host.unsupported(
            crate::model::CapabilityId::FileSystemIo,
            "declare_find_file",
        ));
        return -1;
    }
    // SAFETY: the Declare caller supplies NULL or a NUL-terminated UTF-16 string.
    host.declare_find_first(unsafe { wide_argument(name) }, data, true, level == 1)
}

unsafe extern "C" fn find_next_file_ansi(
    host: *const StandardHostServices,
    handle: usize,
    data: *mut u8,
) -> i32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    host.declare_find_next(search_handle(handle), data, false)
}

unsafe extern "C" fn find_next_file_wide(
    host: *const StandardHostServices,
    handle: usize,
    data: *mut u8,
) -> i32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    host.declare_find_next(search_handle(handle), data, true)
}

/// What a global-heap call answers when the reference does not describe it (a handle that is
/// no object's, flags it does not define): the call is refused.
fn refuse_heap(host: &StandardHostServices, operation: &'static str) {
    host.refuse_declare(host.unsupported(crate::model::CapabilityId::DynamicLinking, operation));
}

/// GlobalAlloc (the Win32 reference): the handle of a new memory object, which for a fixed
/// object (GMEM_FIXED, GPTR) is its address; NULL with ERROR_NOT_ENOUGH_MEMORY when there is
/// no such memory.
unsafe extern "C" fn global_alloc(
    host: *const StandardHostServices,
    flags: u32,
    bytes: usize,
) -> usize {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    match host.with_global_heap(|heap| heap.alloc(flags, bytes)) {
        Some(Ok(handle)) => handle,
        Some(Err(code)) => {
            host.last_dll_error.set(code);
            0
        }
        None => {
            refuse_heap(host, "global_alloc");
            0
        }
    }
}

unsafe extern "C" fn global_alloc_long_count(
    host: *const StandardHostServices,
    flags: u32,
    bytes: u32,
) -> usize {
    // SAFETY: as GlobalAlloc.
    unsafe { global_alloc(host, flags, bytes as usize) }
}

/// GlobalLock: the address of the object's first byte, counting the lock of a movable object;
/// NULL for a movable object of no bytes, which is discarded (ERROR_DISCARDED is this
/// situation's code in the system error list; Excel has not been asked).
unsafe extern "C" fn global_lock(host: *const StandardHostServices, handle: usize) -> usize {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    match host.with_global_heap(|heap| heap.lock(handle)) {
        Some(Ok(address)) => address,
        Some(Err(super::win32_heap::ERROR_DISCARDED)) => {
            host.last_dll_error.set(super::win32_heap::ERROR_DISCARDED);
            0
        }
        _ => {
            refuse_heap(host, "global_lock");
            0
        }
    }
}

/// GlobalUnlock: nonzero while the object is still locked, and for a fixed object; zero with
/// NO_ERROR when its last lock is gone, and zero with ERROR_NOT_LOCKED when it had none.
unsafe extern "C" fn global_unlock(host: *const StandardHostServices, handle: usize) -> isize {
    use super::win32_heap::{ERROR_NOT_LOCKED, Unlocked};
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    match host.with_global_heap(|heap| heap.unlock(handle)) {
        Some(Ok(Unlocked::Fixed | Unlocked::StillLocked)) => 1,
        Some(Ok(Unlocked::Free)) => {
            host.last_dll_error.set(0);
            0
        }
        Some(Err(ERROR_NOT_LOCKED)) => {
            host.last_dll_error.set(ERROR_NOT_LOCKED);
            0
        }
        _ => {
            refuse_heap(host, "global_unlock");
            0
        }
    }
}

/// GlobalSize: the object's bytes; zero for a discarded object.
unsafe extern "C" fn global_size(host: *const StandardHostServices, handle: usize) -> usize {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    match host.with_global_heap(|heap| heap.size(handle)) {
        Some(Ok(size)) => size,
        _ => {
            refuse_heap(host, "global_size");
            0
        }
    }
}

/// GlobalFree: NULL once the object is freed.
unsafe extern "C" fn global_free(host: *const StandardHostServices, handle: usize) -> usize {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    match host.with_global_heap(|heap| heap.free(handle)) {
        Some(Ok(())) => 0,
        _ => {
            refuse_heap(host, "global_free");
            handle
        }
    }
}

unsafe extern "C" fn find_close(host: *const StandardHostServices, handle: usize) -> i32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    host.declare_find_close(search_handle(handle))
}

/// SetCurrentDirectory: nonzero on success (the Win32 reference). A call that would fail is
/// refused: Excel's return and LastDllError for it are not known yet (dc-8svfs.7).
fn set_current_directory(host: &StandardHostServices, text: Option<String>) -> i32 {
    match host.declare_set_current_directory(text.as_deref()) {
        Ok(()) => 1,
        Err(error) => {
            host.refuse_declare(error);
            0
        }
    }
}

unsafe extern "C" fn get_temp_path_wide(
    host: *const StandardHostServices,
    capacity: u32,
    buffer: *mut u16,
) -> u32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // Excel 20625 (ww28, fresh distinct TEMP/TMP, six reads incl. a prior error of 2) reads
    // ERROR_MOD_NOT_FOUND (126) from Err.LastDllError after every GetTempPathW call. That is
    // measured Excel behaviour, not derived from the API. The Windows host captures the real
    // last error instead and still reads 0 (dc-8svfs.7 keeps that capture).
    host.last_dll_error.set(126);
    let (mut path, separator) = match host.windows_temp_dir() {
        Some(path) => (path, '\\'),
        None => (std::env::temp_dir().to_string_lossy().into_owned(), '/'),
    };
    if !path.ends_with(separator) {
        path.push(separator);
    }
    let units: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    let Ok(required) = u32::try_from(units.len()) else {
        return 0;
    };
    if required > 261 {
        return 0;
    }
    if capacity < required {
        return required;
    }
    if buffer.is_null() {
        return 0;
    }
    for (index, unit) in units.into_iter().enumerate() {
        // SAFETY: the Declare caller supplies storage for `capacity` UTF-16 units.
        unsafe { buffer.add(index).write_unaligned(unit) };
    }
    required - 1
}

unsafe extern "C" fn get_user_name_wide(
    host: *const StandardHostServices,
    buffer: *mut u16,
    size: *mut u32,
) -> i32 {
    const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
    // SAFETY: the Declare caller supplies the host, buffer and DWORD size.
    unsafe {
        write_identity_name(
            host,
            buffer,
            size,
            "USERNAME",
            ERROR_INSUFFICIENT_BUFFER,
            true,
        )
    }
}

unsafe extern "C" fn get_computer_name_wide(
    host: *const StandardHostServices,
    buffer: *mut u16,
    size: *mut u32,
) -> i32 {
    const ERROR_BUFFER_OVERFLOW: i32 = 111;
    // SAFETY: the Declare caller supplies the host, buffer and DWORD size.
    unsafe {
        write_identity_name(
            host,
            buffer,
            size,
            "COMPUTERNAME",
            ERROR_BUFFER_OVERFLOW,
            false,
        )
    }
}

unsafe fn write_identity_name(
    host: *const StandardHostServices,
    buffer: *mut u16,
    size: *mut u32,
    environment_name: &str,
    short_buffer_error: i32,
    count_terminator_on_success: bool,
) -> i32 {
    const ERROR_INVALID_PARAMETER: i32 = 87;
    const ERROR_ENVVAR_NOT_FOUND: i32 = 203;

    // SAFETY: the Declare plan passes the owning host for the duration of this call.
    let host = unsafe { &*host };
    let fail = |code| {
        host.last_dll_error.set(code);
        0
    };
    if size.is_null() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let environment_name = std::ffi::OsStr::new(environment_name);
    let Some((_, name)) = host
        .windows_environment()
        .into_iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(environment_name))
        .filter(|(_, name)| !name.is_empty())
    else {
        return fail(ERROR_ENVVAR_NOT_FOUND);
    };
    let name: Vec<_> = name
        .to_string_lossy()
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let Ok(required) = u32::try_from(name.len()) else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    // SAFETY: the caller supplies a readable and writable DWORD.
    if unsafe { size.read_unaligned() } < required {
        // SAFETY: the caller supplies a writable DWORD for the required size.
        unsafe { size.write_unaligned(required) };
        return fail(short_buffer_error);
    }
    if buffer.is_null() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    for (index, unit) in name.into_iter().enumerate() {
        // SAFETY: the caller supplies writable storage for at least `required` units.
        unsafe { buffer.add(index).write_unaligned(unit) };
    }
    // SAFETY: the caller supplies a writable DWORD.
    unsafe { size.write_unaligned(required - u32::from(!count_terminator_on_success)) };
    1
}

unsafe extern "C" fn multi_byte_to_wide_char(
    host: *const StandardHostServices,
    codepage: u32,
    flags: u32,
    source: *const u8,
    bytes: i32,
    target: *mut u16,
    capacity: i32,
) -> i32 {
    const ERROR_INVALID_PARAMETER: i32 = 87;
    const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
    const ERROR_INVALID_FLAGS: i32 = 1004;
    const ERROR_NO_UNICODE_TRANSLATION: i32 = 1113;
    const MB_PRECOMPOSED: u32 = 1;
    const MB_ERR_INVALID_CHARS: u32 = 8;

    // SAFETY: the Declare plan passes the owning host for the duration of this call.
    let host = unsafe { &*host };
    let fail = |code| {
        host.last_dll_error.set(code);
        0
    };
    if source.is_null()
        || std::ptr::eq(source, target.cast())
        || bytes == 0
        || bytes < -1
        || capacity < 0
    {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let Some(codepage) = win32_codepage(codepage) else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    // The portable codec covers precomposed text and invalid-sequence handling.
    // Composite and glyph substitutions are tracked under dc-8svfs.7.
    let allowed_flags = match codepage {
        50220..=50222 | 50225 | 50227 | 50229 | 57002..=57011 | 65000 | 42 => 0,
        54936 | 65001 => MB_ERR_INVALID_CHARS,
        _ => MB_PRECOMPOSED | MB_ERR_INVALID_CHARS,
    };
    if flags & !allowed_flags != 0 {
        return fail(ERROR_INVALID_FLAGS);
    }
    // SAFETY: the caller supplies either a readable NUL-terminated string or the stated byte span.
    let input = unsafe {
        if bytes == -1 {
            std::ffi::CStr::from_ptr(source.cast()).to_bytes_with_nul()
        } else {
            std::slice::from_raw_parts(source, bytes as usize)
        }
    };
    let Some(decoded) = decode_codepage(input, codepage, flags & MB_ERR_INVALID_CHARS != 0) else {
        return fail(ERROR_NO_UNICODE_TRANSLATION);
    };
    let output: Vec<_> = decoded.encode_utf16().collect();
    let Ok(count) = i32::try_from(output.len()) else {
        return fail(ERROR_INSUFFICIENT_BUFFER);
    };
    if capacity != 0 {
        if target.is_null() || capacity < count {
            return fail(ERROR_INSUFFICIENT_BUFFER);
        }
        for (index, unit) in output.into_iter().enumerate() {
            // SAFETY: the caller supplies storage for capacity UTF-16 units.
            unsafe { target.add(index).write_unaligned(unit) };
        }
    }
    host.last_dll_error.set(0);
    count
}

fn win32_codepage(codepage: u32) -> Option<u16> {
    let codepage = match codepage {
        0 | 3 => active_codepage().unwrap_or(DEFAULT_CODEPAGE),
        codepage => u16::try_from(codepage).ok()?,
    };
    is_supported_codepage(codepage).then_some(codepage)
}

unsafe extern "C" fn wide_char_to_multi_byte(
    host: *const StandardHostServices,
    codepage: u32,
    flags: u32,
    source: *const u16,
    units: i32,
    target: *mut u8,
    capacity: i32,
    default_char: *const u8,
    used_default_char: *mut i32,
) -> i32 {
    const ERROR_INVALID_PARAMETER: i32 = 87;
    const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
    const ERROR_INVALID_FLAGS: i32 = 1004;
    const ERROR_NO_UNICODE_TRANSLATION: i32 = 1113;
    const WC_ERR_INVALID_CHARS: u32 = 0x80;
    const WC_NO_BEST_FIT_CHARS: u32 = 0x400;

    // SAFETY: the Declare plan passes the owning host for the duration of this call.
    let host = unsafe { &*host };
    let fail = |code| {
        host.last_dll_error.set(code);
        0
    };
    if source.is_null()
        || std::ptr::eq(source, target.cast())
        || units == 0
        || units < -1
        || capacity < 0
    {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let Some(codepage) = win32_codepage(codepage) else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    if codepage == 65001 && (!default_char.is_null() || !used_default_char.is_null()) {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let allowed_flags = match codepage {
        50220..=50222 | 50225 | 50227 | 50229 | 57002..=57011 | 65000 | 42 => 0,
        54936 | 65001 => WC_ERR_INVALID_CHARS,
        _ => WC_NO_BEST_FIT_CHARS,
    };
    // Composite conversion needs separate Windows measurements (dc-8svfs.7).
    if flags & !allowed_flags != 0 {
        return fail(ERROR_INVALID_FLAGS);
    }
    let mut input = Vec::new();
    if units == -1 {
        loop {
            // SAFETY: the caller supplies a readable, NUL-terminated UTF-16 string.
            let unit = unsafe { source.add(input.len()).read_unaligned() };
            input.push(unit);
            if unit == 0 {
                break;
            }
        }
    } else {
        for index in 0..units as usize {
            // SAFETY: the caller supplies at least `units` readable UTF-16 code units.
            input.push(unsafe { source.add(index).read_unaligned() });
        }
    }
    let text = if flags & WC_ERR_INVALID_CHARS != 0 {
        let Ok(text) = String::from_utf16(&input) else {
            return fail(ERROR_NO_UNICODE_TRANSLATION);
        };
        text
    } else {
        String::from_utf16_lossy(&input)
    };
    let (output, used_replacement) = if codepage == 65001 {
        (text.into_bytes(), false)
    } else {
        let mut replacement = [b'?', 0];
        let mut len = 1;
        if !default_char.is_null() {
            // SAFETY: a non-null default character points at at least one byte.
            replacement[0] = unsafe { default_char.read() };
            if is_dbcs_lead_byte_for(codepage, replacement[0]) {
                // SAFETY: a lead byte in the default character has a second byte.
                replacement[1] = unsafe { default_char.add(1).read() };
                len = 2;
            }
        }
        let Some(encoded) = encode_codepage(
            &text,
            codepage,
            flags & WC_NO_BEST_FIT_CHARS == 0,
            &replacement[..len],
        ) else {
            return fail(ERROR_INVALID_PARAMETER);
        };
        encoded
    };
    let Ok(count) = i32::try_from(output.len()) else {
        return fail(ERROR_INSUFFICIENT_BUFFER);
    };
    if capacity != 0 {
        if target.is_null() || capacity < count {
            return fail(ERROR_INSUFFICIENT_BUFFER);
        }
        // SAFETY: the caller supplies at least `capacity` writable bytes.
        unsafe { std::ptr::copy_nonoverlapping(output.as_ptr(), target, output.len()) };
    }
    if !used_default_char.is_null() {
        // SAFETY: the caller supplies a writable Win32 BOOL when the pointer is non-null.
        unsafe { used_default_char.write_unaligned(i32::from(used_replacement)) };
    }
    host.last_dll_error.set(0);
    count
}

unsafe extern "C" fn move_memory(dest: *mut u8, src: *const u8, bytes: usize) {
    if bytes != 0 {
        // SAFETY: the Declare caller supplies readable and writable spans of bytes.
        unsafe { std::ptr::copy(src, dest, bytes) };
    }
}

unsafe extern "C" fn move_memory_long_count(dest: *mut u8, src: *const u8, bytes: u32) {
    // SAFETY: the Declare caller supplies readable and writable spans of bytes.
    unsafe { move_memory(dest, src, bytes as usize) };
}

unsafe extern "C" fn get_system_time(output: *mut u8) {
    let now = SystemTime::from_unix_ms(now_unix_ms()).unwrap_or_default();
    // SAFETY: the Declare plan checked the argument is a SYSTEMTIME-sized record.
    unsafe { now.write(output) };
}

unsafe extern "C" fn get_local_time(output: *mut u8) {
    // SAFETY: the Declare plan checked the argument is a SYSTEMTIME-sized record.
    unsafe { local_now().write(output) };
}

/// The host zone's structure; TIME_ZONE_ID_UNKNOWN (0) without daylight saving time,
/// otherwise TIME_ZONE_ID_STANDARD (1) or TIME_ZONE_ID_DAYLIGHT (2) for now.
unsafe extern "C" fn get_time_zone_information(output: *mut u8) -> u32 {
    let now = now_unix_ms();
    let information = host_zone_information(year_of(now));
    // SAFETY: the Declare plan checked the argument is a TIME_ZONE_INFORMATION-sized record.
    unsafe { information.write(output) };
    match information.daylight_at_utc(now) {
        _ if !information.has_daylight() => 0,
        Ok(true) => 2,
        _ => 1,
    }
}

/// The structure a conversion applies: the caller's, or the host zone's for a null pointer in
/// the year of the time converted.
///
/// # Safety
/// `information` is null or addresses a TIME_ZONE_INFORMATION.
unsafe fn zone_for(information: *const u8, time: SystemTime) -> ZoneInformation {
    if information.is_null() {
        host_zone().information(i64::from(time.year))
    } else {
        // SAFETY: guaranteed by the caller.
        unsafe { ZoneInformation::read(information) }
    }
}

/// Writes a converted time, or fails with ERROR_INVALID_PARAMETER (87).
///
/// # Safety
/// `output` addresses a writable SYSTEMTIME.
unsafe fn converted(
    host: *const StandardHostServices,
    result: Option<SystemTime>,
    output: *mut u8,
) -> i32 {
    const ERROR_INVALID_PARAMETER: i32 = 87;
    match result {
        Some(time) => {
            // SAFETY: guaranteed by the caller.
            unsafe { time.write(output) };
            1
        }
        None => {
            // SAFETY: the Declare plan passes the owning host for the duration of this call.
            unsafe { &*host }
                .last_dll_error
                .set(ERROR_INVALID_PARAMETER);
            0
        }
    }
}

/// Milliseconds from 1601-01-01 to 1970-01-01, the FILETIME and Unix epochs.
const FILE_TIME_EPOCH_MS: i64 = 11_644_473_600_000;

/// FileTimeToSystemTime: the UTC date and time, weekday included, of a count of 100-nanosecond
/// intervals since 1601. Excel 16.0.20625 (vbe2, time1.bas): the last positive count is
/// 30828-09-14 02:48:05.477; one from 0x8000000000000000 up returns 0 with LastDllError 87 and
/// leaves the SYSTEMTIME alone.
unsafe extern "C" fn file_time_to_system_time(
    host: *const StandardHostServices,
    file_time: *const u8,
    system: *mut u8,
) -> i32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: the Declare plan checked the argument is a FILETIME-sized record.
    let ticks = u64::from_le_bytes(unsafe { file_time.cast::<[u8; 8]>().read_unaligned() });
    let time = i64::try_from(ticks)
        .ok()
        .and_then(|ticks| SystemTime::at_unix_ms(ticks / 10_000 - FILE_TIME_EPOCH_MS));
    match time {
        Some(time) => {
            // SAFETY: the Declare plan checked the argument is a SYSTEMTIME-sized record.
            unsafe { time.write(system) };
            1
        }
        None => {
            host.last_dll_error.set(ERROR_INVALID_PARAMETER);
            0
        }
    }
}

const ERROR_INVALID_PARAMETER: i32 = 87;

/// SystemTimeToFileTime: wDayOfWeek is ignored (Win32 reference). Excel 16.0.20625 (vbe2,
/// time1.bas): a year outside 1601 to 30827, a day the month lacks or a field out of range
/// returns 0 with LastDllError 87 and leaves the FILETIME alone.
unsafe extern "C" fn system_time_to_file_time(
    host: *const StandardHostServices,
    system: *const u8,
    file_time: *mut u8,
) -> i32 {
    // SAFETY: the caller supplies the owning host for the duration of this call.
    let host = unsafe { &*host };
    // SAFETY: the Declare plan checked the argument is a SYSTEMTIME-sized record.
    let time = unsafe { SystemTime::read(system) };
    match time.to_unix_ms() {
        Some(ms) => {
            let ticks = (ms + FILE_TIME_EPOCH_MS) as u64 * 10_000;
            // SAFETY: the Declare plan checked the argument is a FILETIME-sized record.
            unsafe {
                file_time
                    .cast::<[u8; 8]>()
                    .write_unaligned(ticks.to_le_bytes())
            };
            1
        }
        None => {
            host.last_dll_error.set(ERROR_INVALID_PARAMETER);
            0
        }
    }
}

unsafe extern "C" fn system_time_to_tz_specific_local_time(
    host: *const StandardHostServices,
    information: *const u8,
    universal: *const u8,
    local: *mut u8,
) -> i32 {
    // SAFETY: the Declare plan checked each argument's size; the zone may be null.
    unsafe {
        let universal = SystemTime::read(universal);
        let zone = zone_for(information, universal);
        converted(host, zone.to_local(universal), local)
    }
}

unsafe extern "C" fn tz_specific_local_time_to_system_time(
    host: *const StandardHostServices,
    information: *const u8,
    local: *const u8,
    universal: *mut u8,
) -> i32 {
    // SAFETY: the Declare plan checked each argument's size; the zone may be null.
    unsafe {
        let local = SystemTime::read(local);
        let zone = zone_for(information, local);
        converted(host, zone.to_utc(local), universal)
    }
}

unsafe extern "C" fn zero_memory(dest: *mut u8, bytes: usize) {
    if bytes != 0 {
        // SAFETY: the Declare caller supplies a writable span of bytes.
        unsafe { std::ptr::write_bytes(dest, 0, bytes) };
    }
}

unsafe extern "C" fn zero_memory_long_count(dest: *mut u8, bytes: u32) {
    // SAFETY: the Declare caller supplies a writable span of bytes.
    unsafe { zero_memory(dest, bytes as usize) };
}

/// RtlFillMemory: every byte of the span becomes the low byte of `fill`.
unsafe extern "C" fn fill_memory(dest: *mut u8, bytes: usize, fill: u32) {
    if bytes != 0 {
        // SAFETY: the Declare caller supplies a writable span of bytes.
        unsafe { std::ptr::write_bytes(dest, fill as u8, bytes) };
    }
}

unsafe extern "C" fn fill_memory_long_count(dest: *mut u8, bytes: u32, fill: u32) {
    // SAFETY: the Declare caller supplies a writable span of bytes.
    unsafe { fill_memory(dest, bytes as usize, fill) };
}

/// `CoCreateGuid`: a random (version 4, RFC 4122 variant) GUID, `S_OK`.
unsafe extern "C" fn co_create_guid(guid: *mut u8) -> i32 {
    const E_FAIL: i32 = 0x8000_4005_u32 as i32;
    let mut bytes = [0u8; calcvba_runtime::win32_declare::GUID_BYTES];
    if !random_bytes(&mut bytes) {
        return E_FAIL;
    }
    // Data3 is a little-endian WORD whose top nibble is the version; Data4[0]'s top bits the
    // variant.
    bytes[7] = (bytes[7] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    // SAFETY: the Declare plan checked the argument is a GUID-sized record or the caller's buffer.
    unsafe { guid.cast::<[u8; 16]>().write_unaligned(bytes) };
    0
}

fn random_bytes(buffer: &mut [u8]) -> bool {
    #[cfg(target_os = "linux")]
    {
        let mut filled = 0;
        while filled < buffer.len() {
            // SAFETY: the pointer and length describe the unfilled tail of `buffer`.
            let read = unsafe {
                libc::getrandom(
                    buffer[filled..].as_mut_ptr().cast(),
                    buffer.len() - filled,
                    0,
                )
            };
            if read <= 0 {
                return false;
            }
            filled += read as usize;
        }
        true
    }
    #[cfg(target_os = "macos")]
    {
        // SAFETY: the pointer and length describe `buffer`.
        unsafe { libc::arc4random_buf(buffer.as_mut_ptr().cast(), buffer.len()) };
        true
    }
}

#[test]
fn guid_fields_are_read_in_windows_byte_order() {
    // Excel 16.0.20625 decl3 and Decl5Safe. The IID and known ProgID paths
    // use parse_guid_text, while braced CLSIDs can return partial bytes.
    for (text, expected) in [
        (
            "{00020400-0000-0000-C000-000000000046}",
            0x0004020000000000c000000000000046_u128,
        ),
        (
            "{0d452ee1-e08f-101a-852e-02608c4d0bb4}",
            0xe12e450d8fe01a10852e02608c4d0bb4,
        ),
        (
            "{0D43FE01-F093-11CF-8940-00A0C9054228}",
            0x01fe430d93f0cf11894000a0c9054228,
        ),
    ] {
        let units: Vec<_> = text.encode_utf16().collect();
        let bytes = expected.to_be_bytes();
        assert_eq!(parse_clsid(&units), (bytes.map(Some), true), "{text}");
        let GuidText::Guid(guid) = parse_guid_text(&units) else {
            panic!("valid GUID rejected: {text}");
        };
        assert_eq!(guid, bytes, "{text}");
    }
}
