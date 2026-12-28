//! Win32 Declare shapes shared by the portability report and the Unix host.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Win32Declare {
    Sleep,
    GetCurrentProcessId,
    GetCurrentThreadId,
    GetTickCount,
    GetTickCount64,
    QueryPerformanceCounter,
    QueryPerformanceFrequency,
    StringLengthWide,
    GetTempPathWide,
    GetUserNameWide,
    GetComputerNameWide,
    MultiByteToWideChar,
    WideCharToMultiByte,
    MoveMemory,
    MoveMemoryLongCount,
    GetSystemTime,
    GetLocalTime,
    GetTimeZoneInformation,
    SystemTimeToTzSpecificLocalTime,
    TzSpecificLocalTimeToSystemTime,
    ZeroMemory,
    ZeroMemoryLongCount,
    FillMemory,
    FillMemoryLongCount,
    FileTimeToSystemTime,
    SystemTimeToFileTime,
    StringLengthAnsi,
    CoCreateGuid,
    SetCurrentDirectoryAnsi,
    SetCurrentDirectoryWide,
    DeleteFileAnsi,
    DeleteFileWide,
    StringCopyAnsi,
    StringCopyWide,
    GetEnvironmentVariableWide,
    SetEnvironmentVariableWide,
    StrCmpLogicalWide,
    GetTempPathAnsi,
    WNetGetConnectionWide,
    SysAllocString,
    SysFreeString,
    SysStringLen,
    SysReAllocString,
    IidFromString,
    ClsidFromString,
    SetLastError,
    GetLastError,
    CryptBinaryToStringWide,
    CryptStringToBinaryWide,
    GetPrivateProfileStringAnsi,
    GetPrivateProfileStringWide,
    WritePrivateProfileStringAnsi,
    WritePrivateProfileStringWide,
    MoveFileExWide,
    CreateDirectoryWide,
    GetFileAttributesWide,
    GetShortPathNameWide,
    MakeSureDirectoryPathExists,
    FindFirstFileAnsi,
    FindFirstFileWide,
    FindFirstFileExWide,
    FindNextFileAnsi,
    FindNextFileWide,
    FindClose,
    GlobalAlloc,
    GlobalAllocLongCount,
    GlobalLock,
    GlobalUnlock,
    GlobalSize,
    GlobalFree,
    /// A user32 function that takes the handle of a window.
    NoWindow,
    /// A user32 function that finds a window, the pointer or the screen.
    NothingFound,
    GetDeviceContext,
    ReleaseDeviceContext,
    GetDeviceCaps,
}

/// A parameter a shim reads or writes as a fixed-size Win32 structure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecordParam {
    pub index: usize,
    /// The structure's size: a record argument must be at least this large.
    pub bytes: usize,
    /// Whether the API documents a null pointer for it.
    pub nullable: bool,
}

/// `GUID`: Data1, Data2, Data3, Data4[8].
pub const GUID_BYTES: usize = 16;
/// `SYSTEMTIME`: eight `WORD`s.
pub const SYSTEMTIME_BYTES: usize = 16;
/// `FILETIME`: dwLowDateTime, dwHighDateTime.
pub const FILETIME_BYTES: usize = 8;
/// `WIN32_FIND_DATAA` through `cAlternateFileName[14]`: attributes, three FILETIMEs, size,
/// two reserved DWORDs, `cFileName[260]`.
pub const FIND_DATA_ANSI_BYTES: usize = 44 + 260 + 14;
/// `WIN32_FIND_DATAW`: as the ANSI form with UTF-16 names.
pub const FIND_DATA_WIDE_BYTES: usize = 44 + 520 + 28;
/// `TIME_ZONE_INFORMATION`: Bias, StandardName[32], StandardDate, StandardBias, DaylightName[32],
/// DaylightDate, DaylightBias.
pub const TIME_ZONE_INFORMATION_BYTES: usize = 172;

impl Win32Declare {
    /// The parameters this shim reads or writes as Win32 structures.
    pub fn record_params(self) -> &'static [RecordParam] {
        const SYSTEM_TIME: RecordParam = RecordParam {
            index: 0,
            bytes: SYSTEMTIME_BYTES,
            nullable: false,
        };
        // A null TIME_ZONE_INFORMATION means the currently active time zone.
        const CONVERSION: [RecordParam; 3] = [
            RecordParam {
                index: 0,
                bytes: TIME_ZONE_INFORMATION_BYTES,
                nullable: true,
            },
            RecordParam {
                index: 1,
                ..SYSTEM_TIME
            },
            RecordParam {
                index: 2,
                ..SYSTEM_TIME
            },
        ];
        match self {
            Self::GetSystemTime | Self::GetLocalTime => &[SYSTEM_TIME],
            Self::GetTimeZoneInformation => &[RecordParam {
                index: 0,
                bytes: TIME_ZONE_INFORMATION_BYTES,
                nullable: false,
            }],
            Self::SystemTimeToTzSpecificLocalTime | Self::TzSpecificLocalTimeToSystemTime => {
                &CONVERSION
            }
            Self::FileTimeToSystemTime => &[
                RecordParam {
                    index: 0,
                    bytes: FILETIME_BYTES,
                    nullable: false,
                },
                RecordParam {
                    index: 1,
                    ..SYSTEM_TIME
                },
            ],
            Self::SystemTimeToFileTime => &[
                SYSTEM_TIME,
                RecordParam {
                    index: 1,
                    bytes: FILETIME_BYTES,
                    nullable: false,
                },
            ],
            Self::CoCreateGuid => &[RecordParam {
                index: 0,
                bytes: GUID_BYTES,
                nullable: false,
            }],
            Self::IidFromString | Self::ClsidFromString => &[RecordParam {
                index: 1,
                bytes: GUID_BYTES,
                nullable: false,
            }],
            Self::FindFirstFileAnsi | Self::FindNextFileAnsi => &[RecordParam {
                index: 1,
                bytes: FIND_DATA_ANSI_BYTES,
                nullable: false,
            }],
            Self::FindFirstFileWide | Self::FindNextFileWide => &[RecordParam {
                index: 1,
                bytes: FIND_DATA_WIDE_BYTES,
                nullable: false,
            }],
            Self::FindFirstFileExWide => &[RecordParam {
                index: 2,
                bytes: FIND_DATA_WIDE_BYTES,
                nullable: false,
            }],
            _ => &[],
        }
    }

    /// The user32 functions that have an answer where there are no Win32 windows: no window is
    /// ever found, and a handle belongs to none. What shows text to a person (`MessageBox`), waits
    /// or calls back (`SetTimer`, hooks) stays refused, because a failure that the code does not
    /// look at would pass over it. The shims read none of the arguments, so each integer and
    /// pointer type is as good as another.
    fn of_window(entry: &str, params: &[(&str, bool)], result: Option<&str>) -> Option<Self> {
        const HANDLES: [&str; 3] = ["Long", "LongPtr", "LongLong"];
        let (count, shim) = match entry {
            "FindWindowA" | "FindWindowW" => (2, Self::NothingFound),
            "FindWindowExA" | "FindWindowExW" => (4, Self::NothingFound),
            "GetActiveWindow" | "GetFocus" | "GetForegroundWindow" => (0, Self::NothingFound),
            "GetCursorPos" | "GetSystemMetrics" => (1, Self::NothingFound),
            "SetCursorPos" => (2, Self::NothingFound),
            "EnumDisplaySettingsA" | "EnumDisplaySettingsW" => (3, Self::NothingFound),
            "DrawMenuBar" | "SetForegroundWindow" | "BringWindowToTop" => (1, Self::NoWindow),
            "GetWindowLongA" | "GetWindowLongW" | "GetWindowLongPtrA" | "GetWindowLongPtrW"
            | "GetWindowRect" | "GetClientRect" | "ShowWindow" => (2, Self::NoWindow),
            "SetWindowLongA" | "SetWindowLongW" | "SetWindowLongPtrA" | "SetWindowLongPtrW"
            | "AnimateWindow" => (3, Self::NoWindow),
            "SetLayeredWindowAttributes" => (4, Self::NoWindow),
            "MoveWindow" => (6, Self::NoWindow),
            "SetWindowPos" => (7, Self::NoWindow),
            "GetDC" => (1, Self::GetDeviceContext),
            "ReleaseDC" => (2, Self::ReleaseDeviceContext),
            _ => return None,
        };
        let plain = |&(ty, by_ref): &(&str, bool)| {
            by_ref
                || HANDLES.contains(&ty)
                || matches!(ty, "Integer" | "Byte" | "Boolean" | "String")
        };
        let handles = match shim {
            Self::NoWindow | Self::GetDeviceContext => 1,
            Self::ReleaseDeviceContext => 2,
            _ => 0,
        };
        let answers = result.is_none_or(|ty| HANDLES.contains(&ty) || ty == "Boolean");
        (params.len() == count
            && answers
            && params.iter().all(plain)
            && params
                .iter()
                .take(handles)
                .all(|(ty, by_ref)| !by_ref && HANDLES.contains(ty)))
        .then_some(shim)
    }

    /// Match the ABI as well as the entry name before calling a built-in shim.
    pub fn resolve(
        library: &str,
        entry: &str,
        params: &[(&str, bool)],
        result: Option<&str>,
    ) -> Option<Self> {
        if library.eq_ignore_ascii_case("advapi32") || library.eq_ignore_ascii_case("advapi32.dll")
        {
            return match (entry, params, result) {
                ("GetUserNameW", [("LongPtr", false), ("Long", true)], Some("Long")) => {
                    Some(Self::GetUserNameWide)
                }
                _ => None,
            };
        }
        if library.eq_ignore_ascii_case("oleaut32") || library.eq_ignore_ascii_case("oleaut32.dll")
        {
            // BSTRs: VBA's strings are BSTRs from the same allocator, on every platform.
            return match (entry, params, result) {
                ("SysAllocString", [("LongPtr", false)], Some("LongPtr")) => {
                    Some(Self::SysAllocString)
                }
                ("SysFreeString", [("LongPtr", false)], None) => Some(Self::SysFreeString),
                ("SysStringLen", [("LongPtr", false)], Some("Long")) => Some(Self::SysStringLen),
                (
                    "SysReAllocString",
                    [("LongPtr" | "Any", true), ("LongPtr", false)],
                    Some("Long"),
                ) => Some(Self::SysReAllocString),
                _ => None,
            };
        }
        if library.eq_ignore_ascii_case("crypt32") || library.eq_ignore_ascii_case("crypt32.dll") {
            // A byte buffer: the first element of a Byte array or an address.
            let bytes =
                |param: (&str, bool)| matches!(param, ("Byte" | "Any", true) | ("LongPtr", false));
            // A DWORD out-parameter: a Long variable or an address (ByVal 0 for NULL).
            let dword = |param: (&str, bool)| matches!(param, ("Long", true) | ("LongPtr", false));
            return match (entry, params, result) {
                (
                    "CryptBinaryToStringW",
                    [binary, ("Long", false), ("Long", false), text, length],
                    Some("Long"),
                ) if bytes(*binary)
                    && matches!(*text, ("LongPtr", false) | ("Integer" | "Any", true))
                    && dword(*length) =>
                {
                    Some(Self::CryptBinaryToStringWide)
                }
                (
                    "CryptStringToBinaryW",
                    [
                        ("LongPtr", false),
                        ("Long", false),
                        ("Long", false),
                        binary,
                        size,
                        skip,
                        used,
                    ],
                    Some("Long"),
                ) if bytes(*binary) && dword(*size) && dword(*skip) && dword(*used) => {
                    Some(Self::CryptStringToBinaryWide)
                }
                _ => None,
            };
        }
        if library.eq_ignore_ascii_case("mpr") || library.eq_ignore_ascii_case("mpr.dll") {
            // WNetGetConnectionW: the length is a Long variable or its address.
            return match (entry, params, result) {
                (
                    "WNetGetConnectionW",
                    [
                        ("LongPtr", false),
                        ("LongPtr", false),
                        ("Long", true) | ("LongPtr", false),
                    ],
                    Some("Long"),
                ) => Some(Self::WNetGetConnectionWide),
                _ => None,
            };
        }
        let debug_help = ["imagehlp", "imagehlp.dll", "dbghelp", "dbghelp.dll"];
        if debug_help
            .iter()
            .any(|name| library.eq_ignore_ascii_case(name))
        {
            // MakeSureDirectoryPathExists takes an ANSI path only.
            return match (entry, params, result) {
                ("MakeSureDirectoryPathExists", [("String", false)], Some("Long")) => {
                    Some(Self::MakeSureDirectoryPathExists)
                }
                _ => None,
            };
        }
        if library.eq_ignore_ascii_case("user32") || library.eq_ignore_ascii_case("user32.dll") {
            return Self::of_window(entry, params, result);
        }
        if library.eq_ignore_ascii_case("gdi32") || library.eq_ignore_ascii_case("gdi32.dll") {
            return match (entry, params, result) {
                (
                    "GetDeviceCaps",
                    [
                        ("Long" | "LongPtr" | "LongLong", false),
                        ("Long" | "LongPtr" | "LongLong", false),
                    ],
                    Some("Long" | "LongPtr" | "LongLong"),
                ) => Some(Self::GetDeviceCaps),
                _ => None,
            };
        }
        if library.eq_ignore_ascii_case("shlwapi") || library.eq_ignore_ascii_case("shlwapi.dll") {
            return match (entry, params, result) {
                ("StrCmpLogicalW", [("LongPtr", false), ("LongPtr", false)], Some("Long")) => {
                    Some(Self::StrCmpLogicalWide)
                }
                _ => None,
            };
        }
        if library.eq_ignore_ascii_case("winmm") || library.eq_ignore_ascii_case("winmm.dll") {
            // timeGetTime: milliseconds since the system started, the clock GetTickCount reads.
            return match (entry, params, result) {
                ("timeGetTime", [], Some("Long")) => Some(Self::GetTickCount),
                _ => None,
            };
        }
        if library.eq_ignore_ascii_case("ole32") || library.eq_ignore_ascii_case("ole32.dll") {
            return match (entry, params, result) {
                ("CoCreateGuid", [("Any" | "Byte", true) | ("LongPtr", false)], Some("Long")) => {
                    Some(Self::CoCreateGuid)
                }
                (
                    "IIDFromString" | "CLSIDFromString",
                    [
                        ("LongPtr", false),
                        ("Any" | "Byte", true) | ("LongPtr", false),
                    ],
                    Some("Long"),
                ) => Some(if entry == "IIDFromString" {
                    Self::IidFromString
                } else {
                    Self::ClsidFromString
                }),
                _ => None,
            };
        }
        if !library.eq_ignore_ascii_case("kernel32")
            && !library.eq_ignore_ascii_case("kernel32.dll")
        {
            return None;
        }

        let pointer = |(ty, by_ref): (&str, bool)| {
            if by_ref {
                matches!(
                    ty,
                    "Any"
                        | "Byte"
                        | "Boolean"
                        | "Integer"
                        | "Long"
                        | "LongLong"
                        | "LongPtr"
                        | "Single"
                        | "Double"
                        | "Currency"
                        | "Date"
                )
            } else {
                ty == "LongPtr"
            }
        };

        // A NUL-terminated byte string: a ByVal String's ANSI copy, an address, or the first byte
        // of a buffer.
        let ansi_buffer = |param: (&str, bool)| {
            matches!(
                param,
                ("String" | "LongPtr", false) | ("Any" | "Byte", true)
            )
        };
        // A NUL-terminated UTF-16 string: an address (StrPtr) or the first unit of a buffer.
        let wide_buffer =
            |param: (&str, bool)| matches!(param, ("LongPtr", false) | ("Any" | "Integer", true));

        // A structure: a record (`As SYSTEMTIME` binds as a ByRef `Any`) or a raw address.
        let record = |param: &(&str, bool)| matches!(*param, ("Any", true) | ("LongPtr", false));

        // An ANSI string argument of a profile function: a ByVal String's copy, a String or
        // `0&` through `As Any`, or an address.
        let ansi_text =
            |param: (&str, bool)| matches!(param, ("String" | "Any" | "LongPtr", false));

        match (entry, params, result) {
            (
                "GetPrivateProfileStringA",
                [section, key, default, buffer, ("Long", false), file],
                Some("Long"),
            ) if ansi_text(*section)
                && ansi_text(*key)
                && ansi_text(*default)
                && matches!(*buffer, ("String" | "LongPtr", false))
                && ansi_text(*file) =>
            {
                Some(Self::GetPrivateProfileStringAnsi)
            }
            ("WritePrivateProfileStringA", [section, key, value, file], Some("Long"))
                if ansi_text(*section)
                    && ansi_text(*key)
                    && ansi_text(*value)
                    && ansi_text(*file) =>
            {
                Some(Self::WritePrivateProfileStringAnsi)
            }
            (
                "GetPrivateProfileStringW",
                [
                    ("LongPtr", false),
                    ("LongPtr", false),
                    ("LongPtr", false),
                    ("LongPtr", false),
                    ("Long", false),
                    ("LongPtr", false),
                ],
                Some("Long"),
            ) => Some(Self::GetPrivateProfileStringWide),
            (
                "WritePrivateProfileStringW",
                [
                    ("LongPtr", false),
                    ("LongPtr", false),
                    ("LongPtr", false),
                    ("LongPtr", false),
                ],
                Some("Long"),
            ) => Some(Self::WritePrivateProfileStringWide),
            ("GetSystemTime" | "GetLocalTime", [st], None) if record(st) => {
                if entry == "GetSystemTime" {
                    Some(Self::GetSystemTime)
                } else {
                    Some(Self::GetLocalTime)
                }
            }
            ("FileTimeToSystemTime", [from, to], Some("Long")) if record(from) && record(to) => {
                Some(Self::FileTimeToSystemTime)
            }
            ("SystemTimeToFileTime", [from, to], Some("Long")) if record(from) && record(to) => {
                Some(Self::SystemTimeToFileTime)
            }
            ("GetTimeZoneInformation", [tzi], Some("Long")) if record(tzi) => {
                Some(Self::GetTimeZoneInformation)
            }
            (
                "SystemTimeToTzSpecificLocalTime" | "TzSpecificLocalTimeToSystemTime",
                [tzi, from, to],
                Some("Long"),
            ) if record(tzi) && record(from) && record(to) => {
                if entry == "SystemTimeToTzSpecificLocalTime" {
                    Some(Self::SystemTimeToTzSpecificLocalTime)
                } else {
                    Some(Self::TzSpecificLocalTimeToSystemTime)
                }
            }
            ("Sleep", [("Long", false)], None) => Some(Self::Sleep),
            // The global heap: a handle is a LongPtr; the byte count is one too, or the Long of
            // a declaration written before 64-bit Office.
            ("GlobalAlloc", [("Long", false), ("LongPtr", false)], Some("LongPtr")) => {
                Some(Self::GlobalAlloc)
            }
            ("GlobalAlloc", [("Long", false), ("Long", false)], Some("LongPtr")) => {
                Some(Self::GlobalAllocLongCount)
            }
            ("GlobalLock", [("LongPtr", false)], Some("LongPtr")) => Some(Self::GlobalLock),
            ("GlobalUnlock", [("LongPtr", false)], Some("Long" | "LongPtr")) => {
                Some(Self::GlobalUnlock)
            }
            ("GlobalSize", [("LongPtr", false)], Some("Long" | "LongPtr")) => {
                Some(Self::GlobalSize)
            }
            ("GlobalFree", [("LongPtr", false)], Some("Long" | "LongPtr")) => {
                Some(Self::GlobalFree)
            }
            ("SetLastError", [("Long", false)], None) => Some(Self::SetLastError),
            ("GetLastError", [], Some("Long")) => Some(Self::GetLastError),
            ("GetCurrentProcessId", [], Some("Long")) => Some(Self::GetCurrentProcessId),
            ("GetCurrentThreadId", [], Some("Long")) => Some(Self::GetCurrentThreadId),
            ("GetTickCount", [], Some("Long")) => Some(Self::GetTickCount),
            ("GetTickCount64", [], Some("LongLong")) => Some(Self::GetTickCount64),
            (
                "QueryPerformanceCounter" | "QueryPerformanceFrequency",
                [("LongLong" | "Currency", true) | ("LongPtr", false)],
                Some("Long"),
            ) => {
                if entry == "QueryPerformanceCounter" {
                    Some(Self::QueryPerformanceCounter)
                } else {
                    Some(Self::QueryPerformanceFrequency)
                }
            }
            ("lstrlenW", [("LongPtr", false)], Some("Long")) => Some(Self::StringLengthWide),
            ("lstrlenA" | "lstrlen", [("String" | "LongPtr", false)], Some("Long")) => {
                Some(Self::StringLengthAnsi)
            }
            ("RtlZeroMemory", [dest, ("LongPtr", false)], None) if pointer(*dest) => {
                Some(Self::ZeroMemory)
            }
            ("RtlZeroMemory", [dest, ("Long", false)], None) if pointer(*dest) => {
                Some(Self::ZeroMemoryLongCount)
            }
            // The Fill byte may be declared Byte, Integer or Long; the low byte fills.
            (
                "RtlFillMemory",
                [
                    dest,
                    ("LongPtr", false),
                    ("Byte" | "Integer" | "Long", false),
                ],
                None,
            ) if pointer(*dest) => Some(Self::FillMemory),
            (
                "RtlFillMemory",
                [dest, ("Long", false), ("Byte" | "Integer" | "Long", false)],
                None,
            ) if pointer(*dest) => Some(Self::FillMemoryLongCount),
            ("lstrcpyA" | "lstrcpy", [dest, src], Some("Long" | "LongPtr"))
                if ansi_buffer(*dest) && ansi_buffer(*src) =>
            {
                Some(Self::StringCopyAnsi)
            }
            ("lstrcpyW", [dest, src], Some("Long" | "LongPtr"))
                if wide_buffer(*dest) && wide_buffer(*src) =>
            {
                Some(Self::StringCopyWide)
            }
            (
                "GetEnvironmentVariableW",
                [("LongPtr", false), ("LongPtr", false), ("Long", false)],
                Some("Long"),
            ) => Some(Self::GetEnvironmentVariableWide),
            ("SetEnvironmentVariableW", [("LongPtr", false), ("LongPtr", false)], Some("Long")) => {
                Some(Self::SetEnvironmentVariableWide)
            }
            ("GetTempPathA", [("Long", false), buffer], Some("Long")) if ansi_buffer(*buffer) => {
                Some(Self::GetTempPathAnsi)
            }
            ("SetCurrentDirectoryA", [("String", false)], Some("Long")) => {
                Some(Self::SetCurrentDirectoryAnsi)
            }
            ("DeleteFileA", [("String", false)], Some("Long")) => Some(Self::DeleteFileAnsi),
            ("DeleteFileW", [("LongPtr", false)], Some("Long")) => Some(Self::DeleteFileWide),
            (
                "MoveFileExW",
                [("LongPtr", false), ("LongPtr", false), ("Long", false)],
                Some("Long"),
            ) => Some(Self::MoveFileExWide),
            (
                "CreateDirectoryW",
                [("LongPtr", false), ("LongPtr" | "Any", false)],
                Some("Long"),
            ) => Some(Self::CreateDirectoryWide),
            ("GetFileAttributesW", [("LongPtr", false)], Some("Long")) => {
                Some(Self::GetFileAttributesWide)
            }
            (
                "GetShortPathNameW",
                [("LongPtr", false), ("LongPtr", false), ("Long", false)],
                Some("Long"),
            ) => Some(Self::GetShortPathNameWide),
            ("FindFirstFileA", [("String", false), data], Some("Long" | "LongPtr"))
                if record(data) =>
            {
                Some(Self::FindFirstFileAnsi)
            }
            ("FindFirstFileW", [("LongPtr", false), data], Some("Long" | "LongPtr"))
                if record(data) =>
            {
                Some(Self::FindFirstFileWide)
            }
            (
                "FindFirstFileExW",
                [
                    ("LongPtr", false),
                    ("Long", false),
                    data,
                    ("Long", false),
                    ("LongPtr" | "Any", false),
                    ("Long", false),
                ],
                Some("Long" | "LongPtr"),
            ) if record(data) => Some(Self::FindFirstFileExWide),
            (
                "FindNextFileA" | "FindNextFileW",
                [("Long" | "LongPtr", false), data],
                Some("Long"),
            ) if record(data) => {
                if entry == "FindNextFileA" {
                    Some(Self::FindNextFileAnsi)
                } else {
                    Some(Self::FindNextFileWide)
                }
            }
            ("FindClose", [("Long" | "LongPtr", false)], Some("Long")) => Some(Self::FindClose),
            ("SetCurrentDirectoryW", [("LongPtr", false)], Some("Long")) => {
                Some(Self::SetCurrentDirectoryWide)
            }
            ("GetTempPathW", [("Long", false), ("LongPtr", false)], Some("Long")) => {
                Some(Self::GetTempPathWide)
            }
            ("GetComputerNameW", [("LongPtr", false), ("Long", true)], Some("Long")) => {
                Some(Self::GetComputerNameWide)
            }
            (
                "MultiByteToWideChar",
                [
                    ("Long", false),
                    ("Long", false),
                    ("LongPtr", false) | ("Byte", true),
                    ("Long", false),
                    ("LongPtr", false) | ("Integer", true),
                    ("Long", false),
                ],
                Some("Long"),
            ) => Some(Self::MultiByteToWideChar),
            (
                "WideCharToMultiByte",
                [
                    ("Long", false),
                    ("Long", false),
                    ("LongPtr", false) | ("Integer", true),
                    ("Long", false),
                    ("LongPtr", false) | ("Byte", true),
                    ("Long", false),
                    ("LongPtr", false) | ("Byte", true),
                    ("LongPtr", false) | ("Long", true),
                ],
                Some("Long"),
            ) => Some(Self::WideCharToMultiByte),
            ("RtlMoveMemory", [dest, src, ("LongPtr", false)], None)
                if pointer(*dest) && pointer(*src) =>
            {
                Some(Self::MoveMemory)
            }
            ("RtlMoveMemory", [dest, src, ("Long", false)], None)
                if pointer(*dest) && pointer(*src) =>
            {
                Some(Self::MoveMemoryLongCount)
            }
            _ => None,
        }
    }
}
