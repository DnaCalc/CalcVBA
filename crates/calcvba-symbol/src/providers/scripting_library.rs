//! The Scripting runtime's file-system classes where no Scripting type library is registered and
//! the engine serves the portable classes (`PORTABLE_EXECUTION.md` 5.2: Scripting is
//! implemented). Early-bound code names them through the reference (`Scripting.FileSystemObject`,
//! `Dim f As File`); `New FileSystemObject` creates the portable FileSystemObject, as
//! `CreateObject("Scripting.FileSystemObject")` does, and members are called on it by name.
//! `Scripting.Dictionary` is the engine's own class (`crate::scripting`), not this provider's.
//!
//! Members, property access, enumerations and default members are the type library's
//! (scrrun.dll 6.2.26100.9818, exported on Windows; dc-8svfs.8). Where the VBA language
//! reference differs from it, the library is what Excel compiles against: the reference's
//! FileSystemObject page lists `Move`, `WriteLine`, `Path` and others that it does not have.

use calcvba_bundle::ProjectMemberKind;
use calcvba_bundle::coreir::CoreConst;

use crate::binding::{Binding, DispatchRoute};
use crate::model::fold_identifier;
use crate::provider::Provider;
use crate::signature::VarTypeRef;

/// The library id `VBProject.References` stores for the Scripting runtime.
pub const SCRIPTING_LIBRARY: &str = "420B2830-E718-11CF-893D-00A0C9054228";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Method,
    ReadOnly,
    ReadWrite,
}

use Access::{Method, ReadOnly, ReadWrite};

/// The classes and their members.
const CLASSES: &[(&str, &[(&str, Access)])] = &[
    (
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
    ),
    (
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
    (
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
    ),
    (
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
    ),
    (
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
    ),
    ("Files", &[("Count", ReadOnly), ("Item", ReadOnly)]),
    (
        "Folders",
        &[("Add", Method), ("Count", ReadOnly), ("Item", ReadOnly)],
    ),
    ("Drives", &[("Count", ReadOnly), ("Item", ReadOnly)]),
];

/// The enumerations and their members. Scripting.Dictionary's CompareMethod is here as well as
/// in the engine's class, for code that qualifies it.
const ENUMERATIONS: &[(&str, &[(&str, i32)])] = &[
    (
        "CompareMethod",
        &[
            ("BinaryCompare", 0),
            ("TextCompare", 1),
            ("DatabaseCompare", 2),
        ],
    ),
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

/// The names the library's enumerations go by as types under `qualifier` (`IOMode` and
/// `Scripting.IOMode`), folded.
pub(crate) fn enum_type_aliases(qualifier: &str) -> impl Iterator<Item = String> {
    let qualifier = fold_identifier(qualifier);
    ENUMERATIONS.iter().flat_map(move |(name, _)| {
        let name = fold_identifier(name);
        [format!("{qualifier}.{name}"), name]
    })
}

/// The ProgID `New FileSystemObject` creates; the other classes are not creatable.
const FILE_SYSTEM_OBJECT: &str = "Scripting.FileSystemObject";

pub struct ScriptingLibraryProvider {
    qualifier: String,
}

impl ScriptingLibraryProvider {
    pub fn new(qualifier: impl Into<String>) -> Self {
        Self {
            qualifier: qualifier.into(),
        }
    }

    /// The class `type_name` names, bare (`File`) or through the reference (`Scripting.File`).
    fn class(&self, type_name: &str) -> Option<(&'static str, &'static [(&'static str, Access)])> {
        let bare = match type_name.split_once('.') {
            Some((library, bare)) if library.eq_ignore_ascii_case(&self.qualifier) => bare,
            Some(_) => return None,
            None => type_name,
        };
        CLASSES
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(bare))
            .copied()
    }

    /// The constant `name`, of the enumeration `enumeration` when one is named.
    fn constant(&self, enumeration: Option<&str>, name: &str) -> Option<Binding> {
        let (constant, value) = ENUMERATIONS
            .iter()
            .filter(|(owner, _)| enumeration.is_none_or(|named| owner.eq_ignore_ascii_case(named)))
            .flat_map(|(_, constants)| *constants)
            .find(|(constant, _)| constant.eq_ignore_ascii_case(name))?;
        Some(Binding::library_constant(
            &self.qualifier,
            "",
            constant,
            CoreConst::I32(*value),
        ))
    }

    fn member(
        &self,
        class: &str,
        members: &[(&'static str, Access)],
        name: &str,
        want: Option<ProjectMemberKind>,
    ) -> Option<Binding> {
        let (member, access) = members
            .iter()
            .find(|(member, _)| member.eq_ignore_ascii_case(name))?;
        let kind = match (access, want) {
            (Method, _) => ProjectMemberKind::Method,
            (ReadOnly, Some(ProjectMemberKind::PropertyLet | ProjectMemberKind::PropertySet)) => {
                return None;
            }
            (ReadWrite, Some(ProjectMemberKind::PropertyLet)) => ProjectMemberKind::PropertyLet,
            (ReadWrite, Some(ProjectMemberKind::PropertySet)) => return None,
            _ => ProjectMemberKind::PropertyGet,
        };
        Some(Binding::new(
            None,
            DispatchRoute::ExternMember {
                unit: self.qualifier.clone(),
                owner: class.to_string(),
                member: (*member).to_string(),
                kind,
                param_types: Vec::new(),
                param_names: Vec::new(),
                param_optional: Vec::new(),
                param_optional_defaults: Vec::new(),
                variadic: false,
                has_receiver: true,
            },
        ))
    }
}

impl Provider for ScriptingLibraryProvider {
    fn is_library_name(&self, name: &str) -> bool {
        name.eq_ignore_ascii_case(&self.qualifier)
    }

    fn resolve(&self, name: &str) -> Option<Binding> {
        self.constant(None, name)
    }

    fn resolve_qualified(&self, parts: &[&str]) -> Option<Binding> {
        match parts {
            [library, name] if library.eq_ignore_ascii_case(&self.qualifier) => {
                self.constant(None, name)
            }
            [enumeration, name] => self.constant(Some(enumeration), name),
            [library, enumeration, name] if library.eq_ignore_ascii_case(&self.qualifier) => {
                self.constant(Some(enumeration), name)
            }
            _ => None,
        }
    }

    fn resolve_member(
        &self,
        recv: &VarTypeRef,
        name: &str,
        want: Option<ProjectMemberKind>,
    ) -> Option<Binding> {
        let VarTypeRef::Object(type_name) = recv else {
            return None;
        };
        let (class, members) = self.class(type_name)?;
        self.member(class, members, name, want)
    }

    fn member_names(&self, recv: &VarTypeRef) -> Option<Vec<String>> {
        let VarTypeRef::Object(type_name) = recv else {
            return None;
        };
        let (_, members) = self.class(type_name)?;
        Some(members.iter().map(|(name, _)| name.to_string()).collect())
    }

    fn resolve_default_member(&self, recv: &VarTypeRef) -> Option<Binding> {
        let VarTypeRef::Object(type_name) = recv else {
            return None;
        };
        let (class, members) = self.class(type_name)?;
        let name = match class {
            "Files" | "Folders" | "Drives" => "Item",
            "File" | "Folder" | "Drive" => "Path",
            _ => return None,
        };
        let mut binding = self.member(class, members, name, None)?;
        binding.is_default = true;
        Some(binding)
    }

    fn resolve_coclass(&self, name: &str) -> Option<String> {
        let (class, _) = self.class(name)?;
        (class == "FileSystemObject").then(|| FILE_SYSTEM_OBJECT.to_string())
    }

    fn is_known_object_type(&self, type_name: &str) -> bool {
        self.class(type_name).is_some()
    }
}

/// Whether a project's reference names the Scripting runtime.
pub(crate) fn is_scripting_reference(name: &str, guid: Option<&str>) -> bool {
    guid.map_or_else(
        || fold_identifier(name) == "scripting",
        |guid| {
            guid.trim()
                .trim_matches(['{', '}'])
                .eq_ignore_ascii_case(SCRIPTING_LIBRARY)
        },
    )
}
