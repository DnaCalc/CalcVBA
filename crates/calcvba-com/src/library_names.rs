//! What a type library declares, as an object browser shows it: every type with its members,
//! their VBA signatures and help lines. The compiler reads a library one type at a time, with
//! what a call needs (`build_typelib_metadata`); this reads all of it once, as plain data that
//! can go to another thread.

use crate::typelib::TypeLibResolveRequest;

/// A type library read whole (`read_library_names`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryNames {
    /// The name code qualifies with (`Scripting`).
    pub name: String,
    /// `Microsoft Scripting Runtime`; it can be empty.
    pub description: String,
    /// `{420B2830-E718-11CF-893D-00A0C9054228}`; empty for VBA's own, which is no file's.
    pub guid: String,
    pub major_version: u16,
    pub minor_version: u16,
    /// By name.
    pub types: Vec<LibraryType>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryTypeKind {
    Class,
    /// An interface no class of the library has as its default, such as DAO's `Database`.
    Interface,
    Module,
    Enum,
    Record,
    Alias,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryType {
    pub name: String,
    pub kind: LibraryTypeKind,
    /// `New` makes one.
    pub creatable: bool,
    /// Hidden or restricted in the library.
    pub hidden: bool,
    pub help: Option<String>,
    /// By name, but those of an enum or a record in the library's order.
    pub members: Vec<LibraryMember>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryMemberKind {
    Sub,
    Function,
    Property,
    Event,
    Const,
    EnumMember,
    Field,
}

/// How a property is used: it can have any of the three.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Accessor {
    Get,
    Let,
    Set,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryMember {
    pub name: String,
    pub kind: LibraryMemberKind,
    /// A property's, each once, in order; else empty.
    pub accessors: Vec<Accessor>,
    /// What it returns or holds, as VBA names it. A sub has none.
    pub type_name: Option<String>,
    /// `Function Exists(Key) As Boolean`.
    pub signature: String,
    /// A constant's value, as VBA writes it, and the type of that value.
    pub value: Option<(String, &'static str)>,
    /// The type's default member.
    pub is_default: bool,
    pub hidden: bool,
    pub help: Option<String>,
}

/// One declared function, or one accessor of a property, before accessors are put together.
pub(crate) struct Declared {
    pub name: String,
    pub form: Form,
    pub params: Vec<Param>,
    pub returns: Option<String>,
    pub is_default: bool,
    pub hidden: bool,
    pub help: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Form {
    Method,
    Event,
    Accessor(Accessor),
}

pub(crate) struct Param {
    pub name: String,
    pub type_name: String,
    pub optional: bool,
    pub default: Option<String>,
    pub param_array: bool,
}

/// The members `declared` makes: a property's accessors are one member, and a member that a
/// base interface declares again is there once.
pub(crate) fn members(declared: Vec<Declared>) -> Vec<LibraryMember> {
    let mut found: Vec<LibraryMember> = Vec::new();
    let mut index = std::collections::HashMap::new();
    for mut item in declared {
        let key = item.name.to_ascii_lowercase();
        if let (Some(&at), Form::Accessor(accessor)) = (index.get(&key), item.form) {
            let known: &mut LibraryMember = &mut found[at];
            if known.kind == LibraryMemberKind::Property && !known.accessors.contains(&accessor) {
                known.accessors.push(accessor);
                known.accessors.sort_unstable();
                if accessor == Accessor::Get {
                    known.signature = signature(&item, "Property", item.returns.as_deref());
                    known.type_name = item.returns;
                }
                known.is_default |= item.is_default;
                known.hidden &= item.hidden;
                known.help = known.help.take().or(item.help);
            }
            continue;
        }
        if index.contains_key(&key) {
            continue;
        }
        let (kind, keyword, accessors) = match item.form {
            Form::Event => (LibraryMemberKind::Event, "Event", Vec::new()),
            Form::Method if item.returns.is_some() => {
                (LibraryMemberKind::Function, "Function", Vec::new())
            }
            Form::Method => (LibraryMemberKind::Sub, "Sub", Vec::new()),
            Form::Accessor(accessor) => {
                if accessor != Accessor::Get {
                    // The last parameter is the value given.
                    item.returns = item.params.pop().map(|value| value.type_name);
                }
                (LibraryMemberKind::Property, "Property", vec![accessor])
            }
        };
        index.insert(key, found.len());
        found.push(LibraryMember {
            signature: signature(&item, keyword, item.returns.as_deref()),
            name: item.name,
            kind,
            accessors,
            type_name: item.returns,
            value: None,
            is_default: item.is_default,
            hidden: item.hidden,
            help: item.help,
        });
    }
    found.sort_by_cached_key(|member| member.name.to_lowercase());
    found
}

fn signature(item: &Declared, keyword: &str, returns: Option<&str>) -> String {
    let typed = |name: &str, type_name: &str| match type_name {
        "Variant" => name.to_string(),
        _ => format!("{name} As {type_name}"),
    };
    let params: Vec<String> = item
        .params
        .iter()
        .map(|param| {
            if param.param_array {
                return format!("ParamArray {}()", param.name);
            }
            let text = typed(&param.name, &param.type_name);
            match (&param.default, param.optional) {
                (Some(default), _) => format!("[{text} = {default}]"),
                (None, true) => format!("[{text}]"),
                (None, false) => text,
            }
        })
        .collect();
    let mut text = format!("{keyword} {}", item.name);
    if keyword != "Property" || !params.is_empty() {
        text.push_str(&format!("({})", params.join(", ")));
    }
    match returns {
        Some("Variant") | None => text,
        Some(returns) => format!("{text} As {returns}"),
    }
}

/// `name` of `type_name` with the value `value`, whose type is `value_type`.
pub fn constant(
    kind: LibraryMemberKind,
    name: String,
    type_name: &str,
    value: String,
    value_type: &'static str,
) -> LibraryMember {
    LibraryMember {
        signature: format!("Const {name} As {type_name} = {value}"),
        name,
        kind,
        accessors: Vec::new(),
        type_name: Some(type_name.to_string()),
        value: Some((value, value_type)),
        is_default: false,
        hidden: false,
        help: None,
    }
}

/// How VBA writes the constant `value`, and its type.
pub fn literal(value: &crate::ComDefaultValue) -> (String, &'static str) {
    use crate::ComDefaultValue as V;
    match value {
        V::Empty => ("Empty".into(), "Variant"),
        V::Null => ("Null".into(), "Variant"),
        V::Bool(true) => ("True".into(), "Boolean"),
        V::Bool(false) => ("False".into(), "Boolean"),
        V::Int(value) if i32::try_from(*value).is_ok() => (value.to_string(), "Long"),
        V::Int(value) => (format!("{value}^"), "LongLong"),
        V::FloatBits(bits) => (f64::from_bits(*bits).to_string(), "Double"),
        V::CurrencyScaled(value) => {
            let sign = if *value < 0 { "-" } else { "" };
            let (whole, part) = (value.unsigned_abs() / 10_000, value.unsigned_abs() % 10_000);
            let part = format!("{part:04}");
            let part = part.trim_end_matches('0');
            let point = if part.is_empty() { "" } else { "." };
            (format!("{sign}{whole}{point}{part}@"), "Currency")
        }
        V::DateBits(bits) => (format!("CDate({})", f64::from_bits(*bits)), "Date"),
        V::Str(text) => (vba_string(text), "String"),
        V::ErrorCode(code) => (format!("CVErr({code})"), "Variant"),
    }
}

/// `text` as a VBA string expression on one line.
fn vba_string(text: &str) -> String {
    let mut parts = Vec::new();
    let mut plain = String::new();
    for character in text.chars() {
        let named = match character {
            c if c.is_ascii_control() => format!("Chr({})", c as u32),
            c if c.is_control() => format!("ChrW({})", c as u32),
            '"' => {
                plain.push_str("\"\"");
                continue;
            }
            c => {
                plain.push(c);
                continue;
            }
        };
        if !plain.is_empty() {
            parts.push(format!("\"{plain}\""));
            plain.clear();
        }
        parts.push(named);
    }
    if !plain.is_empty() || parts.is_empty() {
        parts.push(format!("\"{plain}\""));
    }
    parts.join(" & ")
}

/// Everything the library `request` names declares: the registered library, or where there is
/// none the descriptions CalcVBA has of its own (Excel, Office, VBIDE and stdole), which have
/// no help lines. The error says why there is nothing. It takes a while for a large library.
pub fn read_library_names(request: &TypeLibResolveRequest) -> Result<LibraryNames, String> {
    #[cfg(target_os = "windows")]
    let missing = match crate::windows_typelib_loader::names::read(request) {
        Ok(names) => return Ok(names),
        Err(message) => message,
    };
    #[cfg(not(target_os = "windows"))]
    let missing = format!(
        "{} is not a library CalcVBA has a description of, and this system has no registered libraries",
        request.reference_name
    );
    embedded_library_names(request).ok_or(missing)
}

/// As [`read_library_names`], from CalcVBA's own descriptions only.
pub fn embedded_library_names(request: &TypeLibResolveRequest) -> Option<LibraryNames> {
    crate::typelib_catalog::library_names(request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_are_written_as_vba_writes_them() {
        use crate::ComDefaultValue as V;
        for (value, text, type_name) in [
            (V::Int(-1), "-1", "Long"),
            (V::Int(1 << 40), "1099511627776^", "LongLong"),
            (V::Bool(true), "True", "Boolean"),
            (V::FloatBits(1.5f64.to_bits()), "1.5", "Double"),
            (V::CurrencyScaled(-12_500), "-1.25@", "Currency"),
            (V::Str("a \"b\"".into()), "\"a \"\"b\"\"\"", "String"),
            (
                V::Str("a\r\nb".into()),
                "\"a\" & Chr(13) & Chr(10) & \"b\"",
                "String",
            ),
            (V::Str(String::new()), "\"\"", "String"),
        ] {
            assert_eq!(literal(&value), (text.to_string(), type_name));
        }
    }

    #[test]
    fn the_accessors_of_a_property_are_one_member() {
        let declared = |accessor, params: &[&str], returns: Option<&str>| Declared {
            name: "Item".into(),
            form: Form::Accessor(accessor),
            params: params
                .iter()
                .map(|name| Param {
                    name: (*name).into(),
                    type_name: "Variant".into(),
                    optional: false,
                    default: None,
                    param_array: false,
                })
                .collect(),
            returns: returns.map(str::to_string),
            is_default: accessor == Accessor::Get,
            hidden: false,
            help: None,
        };
        let members = members(vec![
            declared(Accessor::Set, &["Key", "Value"], None),
            declared(Accessor::Get, &["Key"], Some("Long")),
            declared(Accessor::Let, &["Key", "Value"], None),
        ]);
        assert_eq!(members.len(), 1);
        assert_eq!(
            members[0].accessors,
            [Accessor::Get, Accessor::Let, Accessor::Set]
        );
        assert_eq!(members[0].signature, "Property Item(Key) As Long");
        assert_eq!(members[0].type_name.as_deref(), Some("Long"));
        assert!(members[0].is_default);
    }

    fn request(name: &str, guid: Option<&str>) -> TypeLibResolveRequest {
        TypeLibResolveRequest {
            reference_name: name.into(),
            requested_coclass: None,
            importlib_hint: None,
            libid_hint: guid.map(str::to_string),
            major_version_hint: None,
            minor_version_hint: None,
            lcid_hint: None,
        }
    }

    /// What a system without registered libraries (Linux, macOS) answers with.
    #[test]
    fn the_shipped_descriptions_answer_without_a_registered_library() {
        for (name, guid, type_name, member) in [
            (
                "Excel",
                "{00020813-0000-0000-C000-000000000046}",
                "Range",
                "Value",
            ),
            (
                "Office",
                "{2DF8D04C-5BFA-101B-BDE5-00AA0044DE52}",
                "CommandBar",
                "Controls",
            ),
            (
                "VBIDE",
                "{0002E157-0000-0000-C000-000000000046}",
                "CodeModule",
                "Lines",
            ),
            (
                "stdole",
                "{00020430-0000-0000-C000-000000000046}",
                "StdFont",
                "Bold",
            ),
        ] {
            let names = embedded_library_names(&request(name, Some(guid)))
                .unwrap_or_else(|| panic!("no description of {name}"));
            assert_eq!(names.guid.to_ascii_uppercase(), guid, "{name}");
            let ty = names
                .types
                .iter()
                .find(|ty| ty.name == type_name)
                .unwrap_or_else(|| panic!("{name} has no {type_name}"));
            let member = ty.members.iter().find(|m| m.name == member);
            let member = member.unwrap_or_else(|| panic!("no such member of {name}.{type_name}"));
            assert!(
                member.signature.contains(&member.name),
                "{}",
                member.signature
            );
        }
        let excel = embedded_library_names(&request("Excel", None)).expect("by its name alone");
        let up = excel
            .types
            .iter()
            .filter(|ty| ty.kind == LibraryTypeKind::Enum)
            .flat_map(|ty| &ty.members)
            .find(|member| member.name == "xlUp")
            .expect("xlUp");
        assert_eq!(up.value, Some(("-4162".to_string(), "Long")));
        assert!(embedded_library_names(&request("Scripting", None)).is_none());
    }

    /// The service reads libraries on threads of their own while its own thread compiles, and
    /// the compiler's reader asks Windows for ProgIDs without COM initialized on its thread.
    /// COM that a reading thread shut down as it ended took that call down with it, an access
    /// violation in `ProgIDFromCLSID`.
    #[cfg(target_os = "windows")]
    #[test]
    fn a_library_is_read_while_the_compiler_reads_another() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let stdole = request("stdole", Some("{00020430-0000-0000-C000-000000000046}"));
        let scripting = request("Scripting", Some("{420B2830-E718-11CF-893D-00A0C9054228}"));
        let identity = crate::resolve_known_typelib_identity(&scripting).expect("an identity");
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        // A thread for each, as the service has.
                        let read = std::thread::scope(|scope| {
                            scope
                                .spawn(|| crate::windows_typelib_loader::names::read(&stdole))
                                .join()
                        });
                        assert!(read.expect("no panic").is_ok());
                    }
                });
            }
            let compiler = scope.spawn(|| {
                for _ in 0..150 {
                    let library = crate::build_typelib_metadata(&identity);
                    assert!(!library.coclass_names.is_empty());
                }
            });
            let compiled = compiler.join();
            done.store(true, Ordering::Relaxed);
            compiled.expect("the compiler's reads");
        });
    }

    /// The first library may be one only the object browser reads. COM then stays up for the
    /// threads that never started it, as after the compiler's first library. Only a run of
    /// this test by itself shows that: in a run of them all another test may have read one.
    #[cfg(target_os = "windows")]
    #[test]
    fn com_stays_up_after_a_library_is_read() {
        use windows_sys::Win32::System::Com::{APTTYPE_MTA, CoGetApartmentType};
        std::thread::scope(|scope| {
            let read = scope.spawn(|| {
                let stdole = request("stdole", Some("{00020430-0000-0000-C000-000000000046}"));
                crate::windows_typelib_loader::names::read(&stdole)
            });
            assert!(read.join().expect("no panic").is_ok());
        });
        let (mut apartment, mut qualifier) = (0, 0);
        // SAFETY: two live out-slots; the call only reads this thread's state.
        let hr = unsafe { CoGetApartmentType(&mut apartment, &mut qualifier) };
        assert_eq!((hr, apartment), (0, APTTYPE_MTA));
    }

    /// The reader of the compiler and this one agree on the registered libraries of this
    /// machine: the same types, and for each class the same members, but for hidden ones.
    #[cfg(target_os = "windows")]
    #[test]
    fn a_registered_library_has_the_types_and_members_the_compiler_reads() {
        use std::collections::BTreeSet;
        let folded = |names: &mut dyn Iterator<Item = &String>| -> BTreeSet<String> {
            names.map(|name| name.to_ascii_lowercase()).collect()
        };
        for (name, guid, always) in [
            ("stdole", "{00020430-0000-0000-C000-000000000046}", true),
            ("Scripting", "{420B2830-E718-11CF-893D-00A0C9054228}", true),
            ("Excel", "{00020813-0000-0000-C000-000000000046}", false),
        ] {
            let asked = request(name, Some(guid));
            let names = match crate::windows_typelib_loader::names::read(&asked) {
                Ok(names) => names,
                Err(message) if always => panic!("{name}: {message}"),
                Err(_) => continue,
            };
            let compiled = |coclass: Option<&str>| {
                let request = TypeLibResolveRequest {
                    requested_coclass: coclass.map(str::to_string),
                    ..asked.clone()
                };
                let identity =
                    crate::resolve_known_typelib_identity(&request).expect("an identity");
                crate::build_typelib_metadata(&identity)
            };
            let library = compiled(None);
            let of_kind = |kind| names.types.iter().filter(move |ty| ty.kind == kind);
            assert_eq!(
                folded(&mut of_kind(LibraryTypeKind::Class).map(|ty| &ty.name)),
                folded(&mut library.coclass_names.iter()),
                "the classes of {name}"
            );
            let ours: BTreeSet<String> = names
                .types
                .iter()
                .flat_map(|ty| ty.members.iter().map(move |member| (ty, member)))
                .filter(|(_, member)| member.value.is_some())
                .map(|(ty, member)| format!("{}.{}", ty.name, member.name))
                .collect();
            let theirs: BTreeSet<String> = library
                .constants
                .iter()
                .map(|constant| format!("{}.{}", constant.owner, constant.name))
                .collect();
            let differences: Vec<_> = ours.symmetric_difference(&theirs).take(20).collect();
            assert!(
                differences.is_empty(),
                "the constants of {name}: {differences:?}"
            );
            for class in of_kind(LibraryTypeKind::Class) {
                let compiled = compiled(Some(&class.name));
                let mut theirs = folded(&mut compiled.members.iter().map(|m| &m.name));
                if name == "stdole" {
                    // The compiler's reader has no properties that a dispatch interface declares
                    // as variables, as those of a font are; its description of stdole has them.
                    let described =
                        crate::typelib_catalog::embedded_typelib_metadata(&TypeLibResolveRequest {
                            requested_coclass: Some(class.name.clone()),
                            ..asked.clone()
                        });
                    theirs.extend(folded(
                        &mut described.iter().flat_map(|d| &d.members).map(|m| &m.name),
                    ));
                }
                let methods = |hidden: bool| {
                    class.members.iter().filter(move |m| {
                        m.kind != LibraryMemberKind::Event && (hidden || !m.hidden)
                    })
                };
                let shown = folded(&mut methods(false).map(|m| &m.name));
                let all = folded(&mut methods(true).map(|m| &m.name));
                let missing: Vec<_> = theirs.difference(&all).collect();
                let extra: Vec<_> = shown.difference(&theirs).collect();
                assert!(
                    missing.is_empty() && extra.is_empty(),
                    "{name}.{}: missing {missing:?}, extra {extra:?}",
                    class.name
                );
            }
        }
    }
}
