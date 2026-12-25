//! Offline binding against DNA Calc's Excel and Office descriptor exports
//! (`DnaCalc` 8d7970875, `crates/calc-object-model/descriptor`).
//! The legacy Excel menu types come from the smc7 Excel 16.0.20625.20174 capture.
//! The export uses LoadRegTypeLib and ITypeLib. A registered library takes priority.
//! VBIDE dispatch declarations come from Microsoft's published Office PIA XML at
//! https://github.com/MicrosoftDocs/office-developer-office-pia-ref-dotnet/tree/446ce9ead128ff27b8f811057ebb85978d0ca943/officedocs-dev-office-pia/xml/Microsoft.Vbe.Interop
//! The VBA Add-In Object Model reference supplies the event argument types and Find defaults.

mod names;

pub(super) use names::{enum_members, names};

use std::collections::HashSet;
use std::sync::OnceLock;

use serde::Deserialize;

use crate::{
    ComDefaultValue, ComInterfaceIid, OptionalParamDefault, TypeLibAppObject,
    TypeLibConstantMetadata, TypeLibEventDispatchPath, TypeLibEventMetadata,
    TypeLibInterfaceMetadata, TypeLibMemberInvokeKind, TypeLibMemberMetadata, TypeLibMetadataBlob,
    TypeLibParamType, TypeLibResolveRequest, TypeLibResolvedIdentity, TypeLibWireType,
};

pub(super) const IMPORTLIB: &str = "descriptor:office";
const GLOBAL_CLSID: &str = "{00020812-0000-0000-C000-000000000046}";
const GLOBAL_IID: &str = "{000208D9-0000-0000-C000-000000000046}";

// The documented _Global interface is a subset of _Application. Only its
// members are implicit names in the project.
// https://learn.microsoft.com/dotnet/api/microsoft.office.interop.excel._global
const GLOBAL_MEMBERS: &[&str] = &[
    "ActiveCell",
    "ActiveChart",
    "ActiveDialog",
    "ActiveMenuBar",
    "ActivePrinter",
    "ActiveSheet",
    "ActiveWindow",
    "ActiveWorkbook",
    "AddIns",
    "Application",
    "Assistant",
    "Cells",
    "Charts",
    "Columns",
    "CommandBars",
    "Creator",
    "DDEAppReturnCode",
    "DialogSheets",
    "Excel4IntlMacroSheets",
    "Excel4MacroSheets",
    "MenuBars",
    "Modules",
    "Names",
    "Parent",
    "Range",
    "Rows",
    "Selection",
    "Sheets",
    "ShortcutMenus",
    "ThisWorkbook",
    "Toolbars",
    "Windows",
    "Workbooks",
    "WorksheetFunction",
    "Worksheets",
    "_Evaluate",
    "_Run2",
    "Calculate",
    "DDEExecute",
    "DDEInitiate",
    "DDEPoke",
    "DDERequest",
    "DDETerminate",
    "Evaluate",
    "ExecuteExcel4Macro",
    "Intersect",
    "Run",
    "SendKeys",
    "Union",
];

#[derive(Deserialize)]
struct Descriptor {
    library: Library,
    types: Vec<Interface>,
    enums: Vec<Enumeration>,
}

#[derive(Deserialize)]
struct Library {
    name: String,
    guid: String,
    version: String,
}

#[derive(Deserialize)]
struct Enumeration {
    name: String,
    members: Vec<Constant>,
}

#[derive(Deserialize)]
struct Constant {
    name: String,
    value: i64,
}

#[derive(Deserialize)]
struct Interface {
    name: String,
    guid: String,
    base: Option<String>,
    flags: Vec<String>,
    members: Vec<Member>,
    #[serde(default)]
    coclass_interfaces: Vec<CoclassInterface>,
}

#[derive(Deserialize)]
struct CoclassInterface {
    name: String,
    default: bool,
    source: bool,
}

#[derive(Deserialize)]
struct Member {
    name: String,
    dispid: i32,
    invoke: Invoke,
    #[serde(rename = "return")]
    return_type: String,
    params: Vec<Parameter>,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    restricted: bool,
}

#[derive(Clone, Copy, Deserialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Invoke {
    Get,
    Put,
    Putref,
    Method,
}

#[derive(Deserialize)]
struct Parameter {
    name: Option<String>,
    #[serde(rename = "type")]
    ty: String,
    flags: Vec<String>,
    default: Option<serde_json::Value>,
}

impl Parameter {
    fn has(&self, flag: &str) -> bool {
        self.flags.iter().any(|name| name == flag)
    }
}

fn descriptors() -> &'static [Descriptor] {
    static DESCRIPTORS: OnceLock<[Descriptor; 3]> = OnceLock::new();
    DESCRIPTORS.get_or_init(|| {
        [
            include_str!("office/excel.json"),
            include_str!("office/office.json"),
            include_str!("office/vbide.json"),
        ]
        .map(|source| serde_json::from_str(source).expect("Office descriptor export"))
    })
}

impl Descriptor {
    fn interface(&self, name: &str) -> Option<&Interface> {
        let entry = self
            .types
            .iter()
            .find(|ty| ty.name.eq_ignore_ascii_case(name))?;
        if let Some(default) = entry
            .coclass_interfaces
            .iter()
            .find(|ty| ty.default && !ty.source)
        {
            self.types.iter().find(|ty| ty.name == default.name)
        } else {
            Some(entry)
        }
    }

    fn member_type(&self, ty: &str, by_ref: bool) -> (TypeLibParamType, TypeLibWireType) {
        use TypeLibParamType as P;
        use TypeLibWireType as W;
        let base = ty.trim_end_matches('*');
        if base.starts_with("SAFEARRAY(") {
            let wire = if by_ref {
                W::ByRefSafeArrayVariant
            } else {
                W::SafeArrayVariant
            };
            return (P::Variant, wire);
        }
        let scalar = if base.starts_with("enum:") || base.starts_with("alias:") {
            base.split_once('[')
                .map_or("I4", |(_, ty)| ty.trim_end_matches(']'))
        } else {
            base
        };
        let ty = match (scalar, by_ref) {
            ("VARIANT", false) => P::Variant,
            ("VARIANT", true) => P::ByRefVariant,
            ("BSTR", false) => P::String,
            ("BSTR", true) => P::ByRefString,
            ("BOOL", false) => P::Boolean,
            ("BOOL", true) => P::ByRefBoolean,
            ("I1" | "UI1", false) => P::Byte,
            ("I1" | "UI1", true) => P::ByRefByte,
            ("I2" | "UI2", false) => P::Integer,
            ("I2" | "UI2", true) => P::ByRefInteger,
            ("I4" | "UI4" | "INT" | "UINT" | "ERROR", false) => P::Long,
            ("I4" | "UI4" | "INT" | "UINT" | "ERROR", true) => P::ByRefLong,
            ("I8" | "UI8", false) => P::LongLong,
            ("I8" | "UI8", true) => P::ByRefLongLong,
            ("R4", false) => P::Single,
            ("R4", true) => P::ByRefSingle,
            ("R8", false) => P::Double,
            ("R8", true) => P::ByRefDouble,
            ("CY", false) => P::Currency,
            ("CY", true) => P::ByRefCurrency,
            ("DATE", false) => P::Date,
            ("DATE", true) => P::ByRefDate,
            ("DECIMAL", false) => P::Decimal,
            ("DECIMAL", true) => P::ByRefDecimal,
            (_, false) => {
                let (library, name) = base.split_once('.').unwrap_or((&self.library.name, base));
                let target = descriptors()
                    .iter()
                    .find(|d| d.library.name.eq_ignore_ascii_case(library));
                if target.is_some_and(|target| target.interface(name).is_some()) {
                    return (P::Object, W::InterfacePointer { name: base.into() });
                }
                P::Object
            }
            (_, true) => P::ByRefObject,
        };
        (ty, W::Automation(ty))
    }

    fn member(&self, member: &Member, iid: Option<ComInterfaceIid>) -> TypeLibMemberMetadata {
        let arguments = member.params.iter().filter(|param| !param.has("retval"));
        let mut names = Vec::new();
        let mut types = Vec::new();
        let mut wire_types = Vec::new();
        let mut optional = Vec::new();
        let mut defaults = Vec::new();
        for (index, param) in arguments.enumerate() {
            let (ty, wire) = self.member_type(&param.ty, param.has("out"));
            let default = param.default.as_ref().and_then(|value| match value {
                serde_json::Value::Bool(value) => Some(ComDefaultValue::Bool(*value)),
                serde_json::Value::Number(value) => value.as_i64().map(ComDefaultValue::Int),
                serde_json::Value::String(value) => Some(ComDefaultValue::Str(value.clone())),
                _ => None,
            });
            let is_optional = param.has("optional") || param.has("hasdefault") || param.has("lcid");
            let default = if param.has("lcid") {
                OptionalParamDefault::Lcid
            } else if let Some(value) = default {
                OptionalParamDefault::HasDefault(value)
            } else if is_optional {
                OptionalParamDefault::OptionalVariant
            } else {
                OptionalParamDefault::Required
            };
            names.push(param.name.clone().unwrap_or_else(|| format!("arg{index}")));
            types.push(ty);
            wire_types.push(wire);
            optional.push(is_optional);
            defaults.push(default);
        }
        let return_name = member
            .params
            .iter()
            .find(|param| param.has("retval"))
            .map_or(member.return_type.as_str(), |param| param.ty.as_str());
        let (return_type, return_wire_type) = if matches!(return_name, "VOID" | "HRESULT") {
            (None, None)
        } else {
            let (ty, wire) = self.member_type(return_name, false);
            (Some(ty), Some(wire))
        };
        let invoke_kind = match member.invoke {
            Invoke::Get => TypeLibMemberInvokeKind::PropertyGet,
            Invoke::Put => TypeLibMemberInvokeKind::PropertyPut,
            Invoke::Putref => TypeLibMemberInvokeKind::PropertyPutRef,
            Invoke::Method => TypeLibMemberInvokeKind::Method,
        };
        TypeLibMemberMetadata {
            name: member.name.clone(),
            token: member.dispid,
            vtable_slot: None,
            requires_argument: optional.iter().any(|flag| !flag),
            invoke_kind,
            parameter_names: names,
            parameter_optional: optional,
            parameter_optional_defaults: defaults,
            is_default_member: member.dispid == 0,
            parameter_types: types,
            parameter_wire_types: wire_types,
            parameter_iids: Vec::new(),
            return_type,
            return_wire_type,
            callconv_is_stdcall: false,
            is_dual: false,
            interface_iid: iid,
            source_typekind: None,
            vtable_slot_bound: None,
        }
    }
    fn populate_events(&self, blob: &mut TypeLibMetadataBlob) {
        for class in self.types.iter().filter(|class| {
            blob.identity
                .requested_coclass
                .as_deref()
                .is_none_or(|name| class.name.eq_ignore_ascii_case(name))
        }) {
            for source in class
                .coclass_interfaces
                .iter()
                .filter(|interface| interface.source)
            {
                let Some(interface) = self.interface(&source.name) else {
                    continue;
                };
                for member in &interface.members {
                    let member = self.member(member, ComInterfaceIid::parse(&interface.guid));
                    let parameter_iids = member
                        .parameter_wire_types
                        .iter()
                        .map(|wire| {
                            let TypeLibWireType::InterfacePointer { name } = wire else {
                                return None;
                            };
                            let name = name.strip_prefix("VBIDE.").unwrap_or(name);
                            self.interface(name)
                                .and_then(|interface| ComInterfaceIid::parse(&interface.guid))
                        })
                        .collect();
                    blob.events.push(TypeLibEventMetadata {
                        name: member.name,
                        token: member.token,
                        callback_arity: member.parameter_types.len() as u8,
                        parameter_types: member.parameter_types,
                        parameter_iids,
                        dispatch_path: TypeLibEventDispatchPath::Dispatch,
                        connection_point_iid: Some(interface.guid.clone()),
                        dispatch_member_id: Some(member.token),
                        coclass: Some(class.name.clone()),
                    });
                }
            }
        }
    }
}

pub(super) fn resolve(
    request: &TypeLibResolveRequest,
    normalized_libid: Option<&str>,
) -> Option<TypeLibResolvedIdentity> {
    let descriptor = descriptors().iter().find(|descriptor| {
        normalized_libid.map_or_else(
            || {
                request
                    .reference_name
                    .eq_ignore_ascii_case(&descriptor.library.name)
            },
            |id| guid_matches(&descriptor.library.guid, id),
        )
    })?;
    let (major, minor) = descriptor.library.version.split_once('.')?;
    let major = major.parse().ok()?;
    let minor = minor.parse().ok()?;
    if request
        .major_version_hint
        .is_some_and(|version| version != major)
        || request
            .minor_version_hint
            .is_some_and(|version| version > minor)
        || request.requested_coclass.as_deref().is_some_and(|name| {
            !is_global(descriptor, name) && descriptor.interface(name).is_none()
        })
    {
        return None;
    }
    Some(TypeLibResolvedIdentity {
        reference_name: request.reference_name.clone(),
        requested_coclass: request.requested_coclass.clone(),
        importlib: IMPORTLIB.into(),
        libid: Some(descriptor.library.guid.clone()),
        major_version: major,
        minor_version: minor,
        lcid: Some(0),
        cache_key: format!(
            "{IMPORTLIB}:{}:{}",
            descriptor.library.name,
            request.requested_coclass.as_deref().unwrap_or_default()
        ),
    })
}

fn guid_matches(left: &str, right: &str) -> bool {
    left.trim_matches(['{', '}'])
        .eq_ignore_ascii_case(right.trim_matches(['{', '}']))
}

fn is_global(descriptor: &Descriptor, name: &str) -> bool {
    descriptor.library.name == "Excel" && name.eq_ignore_ascii_case("Global")
}

pub(super) fn populate(blob: &mut TypeLibMetadataBlob) {
    let Some(descriptor) = descriptors().iter().find(|d| {
        blob.identity
            .libid
            .as_deref()
            .is_some_and(|id| guid_matches(&d.library.guid, id))
    }) else {
        return;
    };
    if descriptor.library.name == "Excel" {
        blob.app_objects.push(TypeLibAppObject {
            coclass: "Global".into(),
            clsid: GLOBAL_CLSID.into(),
            creatable: false,
        });
    }
    if descriptor.library.name == "VBIDE" {
        descriptor.populate_events(blob);
    }
    let Some(name) = blob.identity.requested_coclass.as_deref() else {
        blob.coclass_names = descriptor.types.iter().map(|ty| ty.name.clone()).collect();
        blob.enum_type_names = descriptor.enums.iter().map(|ty| ty.name.clone()).collect();
        blob.constants = descriptor
            .enums
            .iter()
            .flat_map(|ty| {
                ty.members.iter().map(|constant| TypeLibConstantMetadata {
                    owner: ty.name.clone(),
                    name: constant.name.clone(),
                    value: ComDefaultValue::Int(constant.value),
                })
            })
            .collect();
        return;
    };
    let global = is_global(descriptor, name);
    let Some(interface) = descriptor.interface(if global { "Application" } else { name }) else {
        return;
    };
    let iid = ComInterfaceIid::parse(if global { GLOBAL_IID } else { &interface.guid });
    let mut names = HashSet::new();
    let mut accessors = HashSet::new();
    let inheritance = std::iter::successors(Some(interface), |ty| {
        descriptor.interface(ty.base.as_deref()?)
    });
    for member in inheritance.flat_map(|ty| &ty.members) {
        if (global && !GLOBAL_MEMBERS.contains(&member.name.as_str()))
            || !accessors.insert((member.dispid, member.invoke))
        {
            continue;
        }
        if names.insert(member.name.to_ascii_lowercase()) {
            blob.member_name_to_token
                .push((member.name.clone(), member.dispid));
        }
        blob.members.push(descriptor.member(member, iid));
    }
    blob.extensible = !global && !interface.flags.iter().any(|flag| flag == "nonextensible");
}

/// VBIDE includes event-source markers with a default IID and no dispatch members.
pub(super) fn vbide_interface(
    identity: &TypeLibResolvedIdentity,
    name: &str,
) -> Option<TypeLibInterfaceMetadata> {
    let descriptor = descriptors().iter().find(|descriptor| {
        descriptor.library.name == "VBIDE"
            && identity
                .libid
                .as_deref()
                .is_some_and(|id| guid_matches(&descriptor.library.guid, id))
    })?;
    let interface = descriptor.interface(name)?;
    let mut scoped = identity.clone();
    scoped.requested_coclass = Some(name.into());
    Some(TypeLibInterfaceMetadata {
        name: name.into(),
        iid: ComInterfaceIid::parse(&interface.guid),
        members: super::build_typelib_metadata(&scoped).members,
    })
}
