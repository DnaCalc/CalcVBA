//! The Scripting runtime (scrrun.dll 6.2.26100.9818): its file-system classes. `Dictionary` is
//! the engine's own class (`crate::scripting`).

use super::{Access::*, Class, Enumeration, Library, class};

pub(super) const SCRIPTING: Library = Library {
    name: "Scripting",
    ids: &[(super::SCRIPTING_LIBRARY, None)],
    classes: &[FILE_SYSTEM],
    enumerations: &[
        // Dictionary's CompareMethod is here as well as in the engine's class, for code that
        // qualifies it.
        &[(
            "CompareMethod",
            &[
                ("BinaryCompare", 0),
                ("TextCompare", 1),
                ("DatabaseCompare", 2),
            ],
        )],
        FILE_SYSTEM_ENUMERATIONS,
    ],
    engine_types: &["Dictionary", "IDictionary"],
    refused_types: &["Encoder"],
    refused_members: &["GetStandardStream", "GetFileVersion"],
};

/// The file-system classes, which the Windows Script Host's library has too.
pub(super) const FILE_SYSTEM: &[Class] = &[
    class(
        "FileSystemObject",
        &[
            ("BuildPath", Method),
            ("CopyFile", Method),
            ("CopyFolder", Method),
            ("CreateFolder", Method),
            ("CreateTextFile", Method),
            ("DeleteFile", Method),
            ("DeleteFolder", Method),
            ("DriveExists", Method),
            ("FileExists", Method),
            ("FolderExists", Method),
            ("GetAbsolutePathName", Method),
            ("GetBaseName", Method),
            ("GetDrive", Method),
            ("GetDriveName", Method),
            ("GetExtensionName", Method),
            ("GetFile", Method),
            ("GetFileName", Method),
            ("GetFolder", Method),
            ("GetParentFolderName", Method),
            ("GetSpecialFolder", Method),
            ("GetTempName", Method),
            ("MoveFile", Method),
            ("MoveFolder", Method),
            ("OpenTextFile", Method),
            ("GetFileVersion", Method),
            ("GetStandardStream", Method),
            ("Drives", ReadOnly),
        ],
    )
    .creates("Scripting.FileSystemObject"),
    class(
        "TextStream",
        &[
            ("Close", Method),
            ("Read", Method),
            ("ReadAll", Method),
            ("ReadLine", Method),
            ("Skip", Method),
            ("SkipLine", Method),
            ("Write", Method),
            ("WriteBlankLines", Method),
            ("WriteLine", Method),
            ("AtEndOfLine", ReadOnly),
            ("AtEndOfStream", ReadOnly),
            ("Column", ReadOnly),
            ("Line", ReadOnly),
        ],
    ),
    class(
        "File",
        &[
            ("Copy", Method),
            ("Delete", Method),
            ("Move", Method),
            ("OpenAsTextStream", Method),
            ("Attributes", ReadWrite),
            ("DateCreated", ReadOnly),
            ("DateLastAccessed", ReadOnly),
            ("DateLastModified", ReadOnly),
            ("Drive", ReadOnly),
            ("Name", ReadWrite),
            ("ParentFolder", ReadOnly),
            ("Path", ReadOnly),
            ("ShortName", ReadOnly),
            ("ShortPath", ReadOnly),
            ("Size", ReadOnly),
            ("Type", ReadOnly),
        ],
    )
    .default("Path"),
    class(
        "Folder",
        &[
            ("Copy", Method),
            ("CreateTextFile", Method),
            ("Delete", Method),
            ("Move", Method),
            ("Attributes", ReadWrite),
            ("DateCreated", ReadOnly),
            ("DateLastAccessed", ReadOnly),
            ("DateLastModified", ReadOnly),
            ("Drive", ReadOnly),
            ("Files", ReadOnly),
            ("IsRootFolder", ReadOnly),
            ("Name", ReadWrite),
            ("ParentFolder", ReadOnly),
            ("Path", ReadOnly),
            ("ShortName", ReadOnly),
            ("ShortPath", ReadOnly),
            ("Size", ReadOnly),
            ("SubFolders", ReadOnly),
            ("Type", ReadOnly),
        ],
    )
    .default("Path"),
    class(
        "Drive",
        &[
            ("AvailableSpace", ReadOnly),
            ("DriveLetter", ReadOnly),
            ("DriveType", ReadOnly),
            ("FileSystem", ReadOnly),
            ("FreeSpace", ReadOnly),
            ("IsReady", ReadOnly),
            ("Path", ReadOnly),
            ("RootFolder", ReadOnly),
            ("SerialNumber", ReadOnly),
            ("ShareName", ReadOnly),
            ("TotalSize", ReadOnly),
            ("VolumeName", ReadWrite),
        ],
    )
    .default("Path"),
    class("Files", &[("Count", ReadOnly), ("Item", ReadOnly)]).default("Item"),
    class(
        "Folders",
        &[("Add", Method), ("Count", ReadOnly), ("Item", ReadOnly)],
    )
    .default("Item"),
    class("Drives", &[("Count", ReadOnly), ("Item", ReadOnly)]).default("Item"),
];

pub(super) const FILE_SYSTEM_ENUMERATIONS: &[Enumeration] = &[
    (
        "IOMode",
        &[("ForReading", 1), ("ForWriting", 2), ("ForAppending", 8)],
    ),
    (
        "Tristate",
        &[
            ("TristateTrue", -1),
            ("TristateFalse", 0),
            ("TristateUseDefault", -2),
            ("TristateMixed", -2),
        ],
    ),
    (
        "FileAttribute",
        &[
            ("Normal", 0),
            ("ReadOnly", 1),
            ("Hidden", 2),
            ("System", 4),
            ("Volume", 8),
            ("Directory", 16),
            ("Archive", 32),
            ("Alias", 1024),
            ("Compressed", 2048),
        ],
    ),
    (
        "DriveTypeConst",
        &[
            ("UnknownType", 0),
            ("Removable", 1),
            ("Fixed", 2),
            ("Remote", 3),
            ("CDRom", 4),
            ("RamDisk", 5),
        ],
    ),
    (
        "SpecialFolderConst",
        &[
            ("WindowsFolder", 0),
            ("SystemFolder", 1),
            ("TemporaryFolder", 2),
        ],
    ),
    (
        "StandardStreamTypes",
        &[("StdIn", 0), ("StdOut", 1), ("StdErr", 2)],
    ),
];
