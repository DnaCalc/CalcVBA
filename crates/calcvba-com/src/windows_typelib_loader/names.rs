//! A registered type library read whole, for an object browser (`library_names`).

use super::*;
use crate::library_names::{
    Accessor, Declared, Form, LibraryMember, LibraryMemberKind, LibraryNames, LibraryType,
    LibraryTypeKind, Param, constant, literal, members,
};
use std::collections::HashMap;

const TYPEFLAG_HIDDEN_OR_RESTRICTED: u16 = 0x10 | 0x200;
const FUNCFLAG_HIDDEN_OR_RESTRICTED: u16 = 0x40 | 0x1;
const VARFLAG_HIDDEN_OR_RESTRICTED: u16 = 0x40 | 0x80;
const VARFLAG_READONLY: u16 = 0x1;
const VAR_CONST: u32 = 2;
const VAR_DISPATCH: u32 = 3;
const PARAMFLAG_FRETVAL: u16 = 0x8;
const VT_CARRAY_OR_SAFEARRAY: [u16; 2] = [VT_CARRAY, VT_SAFEARRAY];

/// Reads the library `request` names. COM is initialized on this thread for as long as that
/// takes, and nothing of COM is in what it returns.
pub(crate) fn read(
    request: &crate::typelib::TypeLibResolveRequest,
) -> Result<LibraryNames, String> {
    let _apartment = Apartment::enter();
    let identity = resolve_typelib_identity_from_registry(request)?;
    let guid = identity
        .libid
        .as_deref()
        .and_then(crate::windows_client::parse_guid_canonical)
        .ok_or("the library has no id")?;
    let loaded = load_typelib_from_registry(
        &guid,
        identity.major_version,
        identity.minor_version,
        identity.lcid.unwrap_or(0),
    );
    let library = match (loaded, request.importlib_hint.as_deref()) {
        (Ok(library), _) => library,
        (Err(_), Some(path)) => load_typelib_from_path(path)?,
        (Err(message), None) => return Err(message),
    };
    let library = Held(library);
    // SAFETY: `library` holds the ITypeLib until the end of this function.
    let types = unsafe { read_types(library.0) };
    // SAFETY: as above; -1 is the library itself.
    let (name, description) = unsafe { library_documentation(library.0, -1) };
    Ok(LibraryNames {
        name: name.unwrap_or_else(|| request.reference_name.clone()),
        description: description.unwrap_or_default(),
        guid: guid_to_string(&guid),
        major_version: identity.major_version,
        minor_version: identity.minor_version,
        types,
    })
}

struct Apartment(bool);

impl Apartment {
    fn enter() -> Self {
        // SAFETY: a plain call with no pointers; a success is balanced in `drop`. A thread
        // with another apartment already can read type libraries as it is.
        Apartment(unsafe {
            windows_sys::Win32::System::Com::CoInitializeEx(std::ptr::null(), 0) >= 0
        })
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful CoInitializeEx of `enter` on this thread.
            unsafe { windows_sys::Win32::System::Com::CoUninitialize() }
        }
    }
}

/// A COM reference this owns: an ITypeLib or an ITypeInfo, whose `Release` is IUnknown's.
struct Held(*mut c_void);

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: `Held` is made only of a live retained interface pointer; every COM vtable
        // starts with IUnknown's three methods, and this is its one Release.
        unsafe { release_typeinfo(self.0) }
    }
}

/// The name and help line of the type at `index` of a library, or of the library (-1).
///
/// # Safety
/// `library` is a live ITypeLib.
unsafe fn library_documentation(
    library: *mut c_void,
    index: i32,
) -> (Option<String>, Option<String>) {
    let (mut name, mut help) = (null_mut(), null_mut());
    // SAFETY: a vtable call on a live ITypeLib with live out-slots; both strings are ours.
    unsafe {
        let table = *(library as *const *const ITypeLibVtbl);
        if ((*table).get_documentation)(
            library,
            index,
            &mut name,
            &mut help,
            null_mut(),
            null_mut(),
        ) != COM_S_OK
        {
            return (None, None);
        }
        (
            bstr_to_string_and_free(name),
            bstr_to_string_and_free(help).filter(|text| !text.trim().is_empty()),
        )
    }
}

/// The name and help line of a member.
///
/// # Safety
/// `info` is a live ITypeInfo.
unsafe fn member_documentation(info: *mut c_void, member: i32) -> (Option<String>, Option<String>) {
    let (mut name, mut help) = (null_mut(), null_mut());
    // SAFETY: a vtable call on a live ITypeInfo with live out-slots; both strings are ours.
    unsafe {
        let table = *(info as *const *const ITypeInfoVtbl);
        if ((*table).get_documentation)(info, member, &mut name, &mut help, null_mut(), null_mut())
            != COM_S_OK
        {
            return (None, None);
        }
        (
            bstr_to_string_and_free(name),
            bstr_to_string_and_free(help).filter(|text| !text.trim().is_empty()),
        )
    }
}

/// What a TYPEATTR says that is used here.
#[derive(Clone, Copy)]
struct Attributes {
    guid: [u8; 16],
    kind: u32,
    flags: u16,
    functions: u16,
    variables: u16,
    implemented: u16,
}

/// # Safety
/// `info` is a live ITypeInfo.
unsafe fn attributes(info: *mut c_void) -> Option<Attributes> {
    // SAFETY: GetTypeAttr gives a descriptor that is read before its one release.
    unsafe {
        let table = *(info as *const *const ITypeInfoVtbl);
        let mut attr = null_mut();
        if ((*table).get_type_attr)(info, &mut attr) != COM_S_OK || attr.is_null() {
            return None;
        }
        let read = Attributes {
            guid: crate::ComInterfaceIid::from_guid(&(*attr).guid).to_bytes(),
            kind: (*attr).typekind,
            flags: (*attr).wtypeflags,
            functions: (*attr).cfuncs,
            variables: (*attr).cvars,
            implemented: (*attr).cimpl_types,
        };
        ((*table).release_type_attr)(info, attr);
        Some(read)
    }
}

/// The type `info` implements at `index`, or refers to by `href`.
///
/// # Safety
/// `info` is a live ITypeInfo and `href` one of its reference handles.
unsafe fn referenced(info: *mut c_void, href: u32) -> Option<Held> {
    // SAFETY: a vtable call on a live ITypeInfo; the ITypeInfo it returns is ours.
    unsafe {
        let table = *(info as *const *const ITypeInfoVtbl);
        let mut target = null_mut();
        (((*table).get_ref_type_info)(info, href, &mut target) == COM_S_OK && !target.is_null())
            .then_some(Held(target))
    }
}

/// # Safety
/// As [`referenced`]; `index` is below the count of implemented types.
unsafe fn implemented(info: *mut c_void, index: u32) -> Option<Held> {
    // SAFETY: a vtable call on a live ITypeInfo with a live out-slot.
    unsafe {
        let table = *(info as *const *const ITypeInfoVtbl);
        let mut href = 0;
        if ((*table).get_ref_type_of_impl_type)(info, index, &mut href) != COM_S_OK {
            return None;
        }
        referenced(info, href)
    }
}

/// The interfaces a class is used and raises events through.
struct Faces {
    default: Option<Held>,
    events: Option<Held>,
}

/// # Safety
/// `info` is a live ITypeInfo of a coclass with `count` implemented types.
unsafe fn faces(info: *mut c_void, count: u16) -> Faces {
    let mut faces = Faces {
        default: None,
        events: None,
    };
    for index in 0..u32::from(count) {
        let mut flags = 0;
        // SAFETY: a vtable call on a live ITypeInfo with a live out-slot.
        let read = unsafe {
            let table = *(info as *const *const ITypeInfoVtbl);
            ((*table).get_impl_type_flags)(info, index, &mut flags)
        };
        if read != COM_S_OK || flags & IMPLTYPEFLAG_FDEFAULT == 0 {
            continue;
        }
        let face = if flags & IMPLTYPEFLAG_FSOURCE != 0 {
            &mut faces.events
        } else {
            &mut faces.default
        };
        if face.is_none() {
            // SAFETY: `info` is live and `index` below its count.
            *face = unsafe { implemented(info, index) };
        }
    }
    faces
}

/// The classes of the library by the id of their default interface: a signature names the
/// class (`Worksheet`), not the interface (`_Worksheet`).
type ClassNames = HashMap<[u8; 16], String>;

/// # Safety
/// `library` is a live ITypeLib.
unsafe fn read_types(library: *mut c_void) -> Vec<LibraryType> {
    // SAFETY: a vtable call on a live ITypeLib.
    let count = unsafe {
        let table = *(library as *const *const ITypeLibVtbl);
        ((*table).get_type_info_count)(library)
    };
    let type_at = |index: u32| {
        let mut info = null_mut();
        // SAFETY: the library is live for this whole function; the ITypeInfo is ours.
        unsafe {
            let table = *(library as *const *const ITypeLibVtbl);
            (((*table).get_type_info)(library, index, &mut info) == COM_S_OK && !info.is_null())
                .then_some(Held(info))
        }
    };
    let infos: Vec<(u32, Held, Attributes)> = (0..count)
        .filter_map(|index| {
            let info = type_at(index)?;
            // SAFETY: `info` is live.
            let attributes = unsafe { attributes(info.0) }?;
            Some((index, info, attributes))
        })
        .collect();

    let mut classes = ClassNames::new();
    for (_, info, attr) in infos
        .iter()
        .filter(|(_, _, attr)| attr.kind == TKIND_COCLASS)
    {
        // SAFETY: `info` is live, and so is each interface it gives while it is read.
        unsafe {
            if let (Some(name), Some(default)) = (
                typeinfo_name(info.0),
                faces(info.0, attr.implemented).default,
            ) && let Some(default) = attributes(default.0)
            {
                classes.entry(default.guid).or_insert(name);
            }
        }
    }

    let mut types = Vec::new();
    for (index, info, attr) in &infos {
        // SAFETY: `library` and `info` are live.
        let (Some(name), help) = (unsafe { library_documentation(library, *index as i32) }) else {
            continue;
        };
        let hidden = attr.flags & TYPEFLAG_HIDDEN_OR_RESTRICTED != 0;
        // SAFETY: `info` is live, with the attributes read from it.
        let (kind, members) = unsafe {
            match attr.kind {
                TKIND_COCLASS => {
                    let faces = faces(info.0, attr.implemented);
                    let mut declared = Vec::new();
                    if let Some(default) = &faces.default {
                        functions(default.0, &classes, false, &mut declared);
                    }
                    if let Some(events) = &faces.events {
                        functions(events.0, &classes, true, &mut declared);
                    }
                    (LibraryTypeKind::Class, members(declared))
                }
                TKIND_INTERFACE | TKIND_DISPATCH => {
                    let mut declared = Vec::new();
                    functions(info.0, &classes, false, &mut declared);
                    (LibraryTypeKind::Interface, members(declared))
                }
                TKIND_MODULE => {
                    let mut declared = Vec::new();
                    functions(info.0, &classes, false, &mut declared);
                    let mut found = members(declared);
                    found.extend(variables(info.0, attr, &name, &classes));
                    found.sort_by_cached_key(|member| member.name.to_lowercase());
                    (LibraryTypeKind::Module, found)
                }
                TKIND_ENUM => (
                    LibraryTypeKind::Enum,
                    variables(info.0, attr, &name, &classes),
                ),
                TKIND_RECORD => (
                    LibraryTypeKind::Record,
                    variables(info.0, attr, &name, &classes),
                ),
                TKIND_ALIAS => (LibraryTypeKind::Alias, Vec::new()),
                _ => continue, // a union, which VBA has not
            }
        };
        types.push(LibraryType {
            name,
            kind,
            creatable: attr.kind == TKIND_COCLASS && attr.flags & TYPEFLAG_FCANCREATE != 0,
            hidden,
            help,
            members,
        });
    }
    types.sort_by_cached_key(|ty| ty.name.to_lowercase());
    types
}

/// Adds the functions and dispatch properties of `info` and of what it derives from, but not
/// IUnknown's and IDispatch's.
///
/// # Safety
/// `info` is a live ITypeInfo.
unsafe fn functions(
    info: *mut c_void,
    classes: &ClassNames,
    events: bool,
    declared: &mut Vec<Declared>,
) {
    // SAFETY: `info` is live for the call; each descriptor is read before its one release, and
    // each ITypeInfo is held while it is read.
    unsafe {
        let Some(attr) = attributes(info) else {
            return;
        };
        if is_base_interface(&attr.guid) {
            return;
        }
        let table = *(info as *const *const ITypeInfoVtbl);
        for index in 0..u32::from(attr.functions) {
            let mut raw = null_mut();
            if ((*table).get_func_desc)(info, index, &mut raw) != COM_S_OK || raw.is_null() {
                continue;
            }
            // A dispinterface lists what it takes from IUnknown and IDispatch, at these ids.
            let from_base =
                attr.kind == TKIND_DISPATCH && ((*raw).memid as u32) & 0xFFFF_0000 == 0x6000_0000;
            if !from_base && let Some(item) = function(info, &*raw, classes, events) {
                declared.push(item);
            }
            ((*table).release_func_desc)(info, raw);
        }
        if attr.kind == TKIND_DISPATCH {
            for index in 0..u32::from(attr.variables) {
                let mut raw = null_mut();
                if ((*table).get_var_desc)(info, index, &mut raw) != COM_S_OK || raw.is_null() {
                    continue;
                }
                let var = &*(raw as *const VARDESC);
                if var.varkind == VAR_DISPATCH
                    && let (Some(name), help) = member_documentation(info, var.memid)
                {
                    let type_name = vba_type(info, &var.elemdesc_var.tdesc, classes, 0);
                    let accessor = |accessor, params, returns| Declared {
                        name: name.clone(),
                        form: Form::Accessor(accessor),
                        params,
                        returns,
                        is_default: var.memid == 0,
                        hidden: var.w_var_flags & VARFLAG_HIDDEN_OR_RESTRICTED != 0,
                        help: help.clone(),
                    };
                    declared.push(accessor(Accessor::Get, Vec::new(), Some(type_name.clone())));
                    if var.w_var_flags & VARFLAG_READONLY == 0 {
                        let value = Param {
                            name: "Value".into(),
                            type_name,
                            optional: false,
                            default: None,
                            param_array: false,
                        };
                        declared.push(accessor(Accessor::Let, vec![value], None));
                    }
                }
                ((*table).release_var_desc)(info, raw);
            }
        } else if attr.kind == TKIND_INTERFACE
            && attr.implemented > 0
            && let Some(base) = implemented(info, 0)
        {
            functions(base.0, classes, events, declared);
        }
    }
}

/// IUnknown and IDispatch, `{0002040x-0000-0000-C000-000000000046}` and `{00000000-...}`.
fn is_base_interface(guid: &[u8; 16]) -> bool {
    const REST: [u8; 12] = [0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46];
    guid[4..] == REST && matches!(guid[..4], [0, 0, 0, 0] | [0x00, 0x04, 0x02, 0x00])
}

/// # Safety
/// `info` is a live ITypeInfo and `func` one of its descriptors.
unsafe fn function(
    info: *mut c_void,
    func: &FUNCDESC,
    classes: &ClassNames,
    event: bool,
) -> Option<Declared> {
    // SAFETY: the parameter array has `cparams` elements for as long as `func` is held, and a
    // default is a live VARIANT behind the flag that says it is there.
    unsafe {
        let (name, help) = member_documentation(info, func.memid);
        let name = name?;
        let count = usize::try_from(func.cparams).unwrap_or(0);
        let table = *(info as *const *const ITypeInfoVtbl);
        let mut names = vec![null_mut(); count + 1];
        let mut given = 0;
        if ((*table).get_names)(
            info,
            func.memid,
            names.as_mut_ptr(),
            names.len() as u32,
            &mut given,
        ) != COM_S_OK
        {
            given = 0;
        }
        let mut names = names
            .into_iter()
            .take(given as usize)
            .map(|name| bstr_to_string_and_free(name));
        names.next(); // the function's own

        let mut returns = match func.elemdescfunc.tdesc.vt {
            VT_VOID | VT_HRESULT | VT_EMPTY => None,
            _ => Some(vba_type(info, &func.elemdescfunc.tdesc, classes, 0)),
        };
        let mut params = Vec::new();
        for index in 0..count {
            let element = &*func.lprgelemdescparam.add(index);
            let flags = element.paramdesc.wparamflags;
            let given = names.next().flatten();
            let type_name = vba_type(info, &element.tdesc, classes, 0);
            if flags & PARAMFLAG_FRETVAL != 0 {
                returns = Some(type_name);
                continue;
            }
            if flags & PARAMFLAG_FLCID != 0 {
                continue;
            }
            let default = (flags & PARAMFLAG_FHASDEFAULT != 0
                && !element.paramdesc.pparamdescex.is_null())
            .then(|| &*(element.paramdesc.pparamdescex as *const PARAMDESCEX))
            .and_then(|extra| crate::variant_to_com_value(&extra.var_default_value).ok())
            .and_then(|value| crate::ComDefaultValue::from_variant(&value))
            .map(|value| literal(&value).0);
            params.push(Param {
                name: given.unwrap_or_else(|| format!("Arg{}", params.len() + 1)),
                type_name,
                optional: flags & (PARAMFLAG_FOPT | PARAMFLAG_FHASDEFAULT) != 0,
                default,
                param_array: func.cparams_opt == -1 && index + 1 == count,
            });
        }
        Some(Declared {
            name,
            form: match func.invkind {
                _ if event => Form::Event,
                INVOKE_PROPERTYGET => Form::Accessor(Accessor::Get),
                INVOKE_PROPERTYPUT => Form::Accessor(Accessor::Let),
                INVOKE_PROPERTYPUTREF => Form::Accessor(Accessor::Set),
                _ => Form::Method,
            },
            params,
            returns,
            is_default: func.memid == 0,
            hidden: func.wfuncdescflags & FUNCFLAG_HIDDEN_OR_RESTRICTED != 0,
            help,
        })
    }
}

/// The constants of an enum or a module, or the fields of a record.
///
/// # Safety
/// `info` is a live ITypeInfo with the attributes `attr`.
unsafe fn variables(
    info: *mut c_void,
    attr: &Attributes,
    owner: &str,
    classes: &ClassNames,
) -> Vec<LibraryMember> {
    let mut found = Vec::new();
    for index in 0..u32::from(attr.variables) {
        // SAFETY: `info` is live; the descriptor is read before its one release, and a
        // constant's value is a live VARIANT for as long.
        unsafe {
            let table = *(info as *const *const ITypeInfoVtbl);
            let mut raw = null_mut();
            if ((*table).get_var_desc)(info, index, &mut raw) != COM_S_OK || raw.is_null() {
                continue;
            }
            let var = &*(raw as *const VARDESC);
            let (name, help) = member_documentation(info, var.memid);
            let member = name.and_then(|name| match var.varkind {
                VAR_CONST if var.union_field != 0 => {
                    let value = crate::variant_to_com_value(
                        &*(var.union_field as *const windows_sys::Win32::System::Variant::VARIANT),
                    )
                    .ok()?;
                    let (value, value_type) =
                        literal(&crate::ComDefaultValue::from_variant(&value)?);
                    Some(if attr.kind == TKIND_ENUM {
                        constant(
                            LibraryMemberKind::EnumMember,
                            name,
                            owner,
                            value,
                            value_type,
                        )
                    } else {
                        constant(
                            LibraryMemberKind::Const,
                            name,
                            value_type,
                            value,
                            value_type,
                        )
                    })
                }
                VAR_PERINSTANCE => {
                    let type_name = vba_type(info, &var.elemdesc_var.tdesc, classes, 0);
                    Some(LibraryMember {
                        signature: format!("{name} As {type_name}"),
                        name,
                        kind: LibraryMemberKind::Field,
                        accessors: Vec::new(),
                        type_name: Some(type_name),
                        value: None,
                        is_default: false,
                        hidden: false,
                        help: None,
                    })
                }
                _ => None,
            });
            if let Some(member) = member {
                found.push(LibraryMember {
                    hidden: var.w_var_flags & VARFLAG_HIDDEN_OR_RESTRICTED != 0,
                    help,
                    ..member
                });
            }
            ((*table).release_var_desc)(info, raw);
        }
    }
    found
}

/// How VBA names the type `tdesc`. A type of another library has that library's name in front.
///
/// # Safety
/// `info` is the live ITypeInfo whose descriptor `tdesc` is part of.
unsafe fn vba_type(
    info: *mut c_void,
    tdesc: &TYPEDESC,
    classes: &ClassNames,
    depth: u32,
) -> String {
    let simple = match tdesc.vt {
        VT_I2 => "Integer",
        VT_I4 | VT_INT => "Long",
        VT_R4 => "Single",
        VT_R8 => "Double",
        VT_CY => "Currency",
        VT_DATE => "Date",
        VT_BSTR => "String",
        VT_DISPATCH => "Object",
        VT_UNKNOWN => "IUnknown",
        VT_BOOL => "Boolean",
        VT_VARIANT => "Variant",
        VT_DECIMAL => "Decimal",
        VT_UI1 => "Byte",
        VT_I8 => "LongLong",
        VT_VOID => "Any",
        // SAFETY: a pointer or array descriptor points to its element's, part of the same one.
        VT_PTR if depth < 8 => unsafe {
            let target = &*(tdesc.pointer() as *const TYPEDESC);
            return vba_type(info, target, classes, depth + 1);
        },
        // SAFETY: as above; an ARRAYDESC starts with its element's TYPEDESC.
        vt if VT_CARRAY_OR_SAFEARRAY.contains(&vt) && depth < 8 => unsafe {
            let element = &*(tdesc.pointer() as *const TYPEDESC);
            return format!("{}()", vba_type(info, element, classes, depth + 1));
        },
        VT_USERDEFINED => {
            // SAFETY: `info` is live and the handle its own; the target is held while read.
            unsafe {
                let Some(target) = referenced(info, tdesc.href()) else {
                    return "Variant".into();
                };
                if let Some(attr) = attributes(target.0)
                    && let Some(class) = classes.get(&attr.guid)
                {
                    return class.clone();
                }
                let Some(name) = typeinfo_name(target.0) else {
                    return "Variant".into();
                };
                let (own, its) = (typeinfo_library_name(info), typeinfo_library_name(target.0));
                return match its {
                    Some(its) if own.as_ref() != Some(&its) => {
                        format!("{its}.{}", name.trim_start_matches('_'))
                    }
                    _ => name,
                };
            }
        }
        _ => "<unsupported type>",
    };
    simple.to_string()
}
