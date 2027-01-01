//! The COM libraries whose classes the engine serves itself where no type library is registered
//! (`PORTABLE_EXECUTION.md` 5.2): the Scripting runtime's file-system classes, MSXML's document
//! classes, ADODB's Stream, the Windows Script Host, MSForms's DataObject and mscorlib's
//! collection, text and hash classes. Early-bound code names them through the reference
//! (`Scripting.FileSystemObject`, `Dim n As IXMLDOMNode`); `New FileSystemObject` creates the
//! portable class, as `CreateObject("Scripting.FileSystemObject")` does, and members are called
//! on it by name.
//!
//! Members, property access and default members are the type libraries', exported on Windows
//! (dc-8svfs.8). Where the VBA language reference differs from them, the library is what Excel
//! compiles against: the reference's FileSystemObject page lists `Move`, `WriteLine`, `Path` and
//! others that it does not have.

mod adodb;
mod excel;
mod mscorlib;
mod msforms;
mod msxml;
mod scripting;
mod wsh;

use calcvba_bundle::ProjectMemberKind;
use calcvba_bundle::coreir::CoreConst;

use crate::binding::{Binding, DispatchRoute};
use crate::model::fold_identifier;
use crate::provider::Provider;
use crate::signature::VarTypeRef;

/// The library id `VBProject.References` stores for the Scripting runtime.
pub const SCRIPTING_LIBRARY: &str = "420B2830-E718-11CF-893D-00A0C9054228";

const LIBRARIES: &[Library] = &[
    scripting::SCRIPTING,
    msxml::MSXML_6,
    msxml::MSXML_3,
    adodb::ADODB,
    wsh::WSH,
    msforms::MSFORMS,
    mscorlib::MSCORLIB,
    excel::EXCEL,
];

/// A library and the part of it the engine serves.
pub(crate) struct Library {
    /// The name of its reference.
    name: &'static str,
    /// The ids `VBProject.References` stores for it, with the major version when another version
    /// has the same id.
    ids: &'static [(&'static str, Option<u16>)],
    classes: &'static [&'static [Class]],
    enumerations: &'static [&'static [Enumeration]],
    /// Types of the library that are the engine's own classes rather than this provider's.
    engine_types: &'static [&'static str],
    /// Types of the library the engine does not serve.
    refused_types: &'static [&'static str],
    /// Members of the served classes the engine does not serve.
    refused_members: &'static [&'static str],
}

/// An enumeration and its members.
type Enumeration = (&'static str, &'static [(&'static str, i32)]);

type Member = (&'static str, Access);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Method,
    ReadOnly,
    ReadWrite,
    /// A property read, and assigned an object with `Set`.
    ReadSet,
}

struct Class {
    name: &'static str,
    /// The class whose members it has too.
    base: Option<&'static str>,
    /// The ProgID `New` creates; none for a class that is not creatable.
    prog_id: Option<&'static str>,
    default: Option<&'static str>,
    /// Whether a member it does not declare binds late.
    extensible: bool,
    members: &'static [Member],
}

const fn class(name: &'static str, members: &'static [Member]) -> Class {
    Class {
        name,
        base: None,
        prog_id: None,
        default: None,
        extensible: false,
        members,
    }
}

impl Class {
    const fn base(mut self, base: &'static str) -> Self {
        self.base = Some(base);
        self
    }

    const fn creates(mut self, prog_id: &'static str) -> Self {
        self.prog_id = Some(prog_id);
        self
    }

    const fn default(mut self, member: &'static str) -> Self {
        self.default = Some(member);
        self
    }

    const fn extensible(mut self) -> Self {
        self.extensible = true;
        self
    }
}

/// The library a project's reference names, when the engine serves classes of it.
pub(crate) fn find(
    name: &str,
    guid: Option<&str>,
    version_major: Option<u16>,
) -> Option<&'static Library> {
    LIBRARIES.iter().find(|library| match guid {
        Some(guid) => {
            let guid = guid.trim().trim_matches(['{', '}']);
            library.ids.iter().any(|(id, major)| {
                id.eq_ignore_ascii_case(guid)
                    && major.is_none_or(|major| version_major.is_none_or(|named| named == major))
            })
        }
        None => library.name.eq_ignore_ascii_case(name),
    })
}

impl Library {
    /// The id of the library's current version, in the form a reference stores.
    pub(crate) fn first_id(&self) -> Option<String> {
        self.ids.first().map(|(id, _)| format!("{{{id}}}"))
    }

    fn class(&self, name: &str) -> Option<&'static Class> {
        self.classes
            .iter()
            .copied()
            .flatten()
            .find(|class| class.name.eq_ignore_ascii_case(name))
    }

    /// `class` and the classes whose members it has too.
    fn lineage(&self, class: &'static Class) -> impl Iterator<Item = &'static Class> {
        std::iter::successors(Some(class), |class| self.class(class.base?))
    }

    fn enumerations(&self) -> impl Iterator<Item = &'static Enumeration> {
        self.enumerations.iter().copied().flatten()
    }

    /// Whether Windows itself lacks the library, which Office installs, while the engine's class
    /// works there as elsewhere.
    pub(crate) fn comes_with_office(&self) -> bool {
        self.name == "MSForms"
    }

    /// Whether the engine serves every type of the library.
    pub(crate) fn is_complete(&self) -> bool {
        self.refused_types.is_empty()
    }

    /// Whether the engine serves the library's type `name`: its own classes and enumerations
    /// everywhere, and the portable ones on a host that has them.
    pub(crate) fn serves_type(&self, name: &str, host_serves_classes: bool) -> bool {
        self.engine_types
            .iter()
            .any(|own| own.eq_ignore_ascii_case(name))
            || self
                .enumerations()
                .any(|(enumeration, _)| enumeration.eq_ignore_ascii_case(name))
            || host_serves_classes && self.class(name).is_some()
    }

    /// Whether `name` is a type of the library that `serves_type` is false for.
    pub(crate) fn refuses_type(&self, name: &str, host_serves_classes: bool) -> bool {
        self.refused_types
            .iter()
            .any(|refused| refused.eq_ignore_ascii_case(name))
            || !host_serves_classes && self.class(name).is_some()
    }

    pub(crate) fn refuses_member(&self, name: &str) -> bool {
        self.refused_members
            .iter()
            .any(|refused| refused.eq_ignore_ascii_case(name))
    }

    /// The names the library's enumerations go by as types under `qualifier` (`IOMode` and
    /// `Scripting.IOMode`), folded.
    pub(crate) fn enum_type_aliases(&self, qualifier: &str) -> impl Iterator<Item = String> {
        let qualifier = fold_identifier(qualifier);
        self.enumerations().flat_map(move |(name, _)| {
            let name = fold_identifier(name);
            [format!("{qualifier}.{name}"), name]
        })
    }
}

pub(crate) struct PortableLibraryProvider {
    library: &'static Library,
    qualifier: String,
}

impl PortableLibraryProvider {
    pub(crate) fn new(library: &'static Library, qualifier: impl Into<String>) -> Self {
        Self {
            library,
            qualifier: qualifier.into(),
        }
    }

    /// The class `type_name` names, bare (`File`) or through the reference (`Scripting.File`).
    fn class(&self, type_name: &str) -> Option<&'static Class> {
        let bare = match type_name.split_once('.') {
            Some((library, bare)) if library.eq_ignore_ascii_case(&self.qualifier) => bare,
            Some(_) => return None,
            None => type_name,
        };
        self.library.class(bare)
    }

    fn receiver_class(&self, recv: &VarTypeRef) -> Option<&'static Class> {
        match recv {
            VarTypeRef::Object(type_name) => self.class(type_name),
            _ => None,
        }
    }

    /// The constant `name`, of the enumeration `enumeration` when one is named.
    fn constant(&self, enumeration: Option<&str>, name: &str) -> Option<Binding> {
        let (constant, value) = self
            .library
            .enumerations()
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
        class: &'static Class,
        name: &str,
        want: Option<ProjectMemberKind>,
    ) -> Option<Binding> {
        use ProjectMemberKind::{PropertyGet, PropertyLet, PropertySet};
        let (member, access) = self
            .library
            .lineage(class)
            .flat_map(|class| class.members)
            .find(|(member, _)| member.eq_ignore_ascii_case(name))?;
        let kind = match (access, want) {
            (Access::Method, _) => ProjectMemberKind::Method,
            (Access::ReadWrite, Some(PropertyLet)) => PropertyLet,
            (Access::ReadSet, Some(PropertySet)) => PropertySet,
            (_, Some(PropertyLet | PropertySet)) => return None,
            _ => PropertyGet,
        };
        Some(Binding::new(
            None,
            DispatchRoute::ExternMember {
                unit: self.qualifier.clone(),
                owner: class.name.to_string(),
                member: (*member).to_string(),
                kind,
                param_types: Vec::new(),
                param_names: Vec::new(),
                param_optional: Vec::new(),
                param_optional_defaults: Vec::new(),
                declared_return_type: None,
                variadic: false,
                has_receiver: true,
            },
        ))
    }
}

impl Provider for PortableLibraryProvider {
    fn is_library_name(&self, name: &str) -> bool {
        // An enum-only descriptor resolves individual qualified constants.
        // Unresolved object members still depend on the host's type library.
        !self.library.classes.is_empty() && name.eq_ignore_ascii_case(&self.qualifier)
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
        self.member(self.receiver_class(recv)?, name, want)
    }

    fn member_names(&self, recv: &VarTypeRef) -> Option<Vec<String>> {
        Some(
            self.library
                .lineage(self.receiver_class(recv)?)
                .flat_map(|class| class.members)
                .map(|(name, _)| name.to_string())
                .collect(),
        )
    }

    fn resolve_default_member(&self, recv: &VarTypeRef) -> Option<Binding> {
        let class = self.receiver_class(recv)?;
        let name = self
            .library
            .lineage(class)
            .find_map(|class| class.default)?;
        let mut binding = self.member(class, name, None)?;
        binding.is_default = true;
        Some(binding)
    }

    fn resolve_coclass(&self, name: &str) -> Option<String> {
        self.class(name)?.prog_id.map(str::to_string)
    }

    fn is_known_object_type(&self, type_name: &str) -> bool {
        self.class(type_name).is_some()
    }

    fn is_extensible_object_type(&self, type_name: &str) -> bool {
        self.class(type_name).is_some_and(|class| class.extensible)
    }
}
