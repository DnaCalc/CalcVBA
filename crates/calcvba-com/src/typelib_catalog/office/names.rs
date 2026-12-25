//! The descriptor exports as an object browser shows them (`library_names`).

use super::*;
use crate::library_names::{
    Accessor, Declared, Form, LibraryMemberKind, LibraryNames, LibraryType, LibraryTypeKind, Param,
    constant, literal, members,
};

/// The library `identity` names, described as its export.
pub(in crate::typelib_catalog) fn names(
    identity: &TypeLibResolvedIdentity,
) -> Option<LibraryNames> {
    let descriptor = descriptors().iter().find(|descriptor| {
        identity
            .libid
            .as_deref()
            .is_some_and(|id| guid_matches(&descriptor.library.guid, id))
    })?;
    // The interfaces shown as the class that has them as its default.
    let class_of = |name: &str| {
        descriptor.types.iter().find(|ty| {
            ty.coclass_interfaces
                .iter()
                .any(|face| face.default && !face.source && face.name == name)
        })
    };
    let mut types: Vec<LibraryType> = descriptor
        .types
        .iter()
        .map(|ty| {
            let class = !ty.coclass_interfaces.is_empty();
            let mut declared = Vec::new();
            if class {
                let default = |source: bool| {
                    ty.coclass_interfaces
                        .iter()
                        .find(|face| face.default && face.source == source)
                        .and_then(|face| descriptor.types.iter().find(|ty| ty.name == face.name))
                };
                if let Some(face) = default(false) {
                    descriptor.declared(face, false, &mut declared);
                }
                if let Some(face) = default(true) {
                    descriptor.declared(face, true, &mut declared);
                }
            } else {
                descriptor.declared(ty, false, &mut declared);
            }
            LibraryType {
                name: ty.name.clone(),
                kind: if class {
                    LibraryTypeKind::Class
                } else {
                    LibraryTypeKind::Interface
                },
                creatable: ty.flags.iter().any(|flag| flag == "cancreate"),
                hidden: ty
                    .flags
                    .iter()
                    .any(|flag| flag == "hidden" || flag == "restricted")
                    || class_of(&ty.name).is_some(),
                help: None,
                members: members(declared),
            }
        })
        .collect();
    types.extend(descriptor.enums.iter().map(|ty| {
        LibraryType {
            name: ty.name.clone(),
            kind: LibraryTypeKind::Enum,
            creatable: false,
            hidden: false,
            help: None,
            members: enum_members(
                &ty.name,
                ty.members
                    .iter()
                    .map(|member| (&*member.name, member.value)),
            ),
        }
    }));
    types.sort_by_cached_key(|ty| ty.name.to_lowercase());
    Some(LibraryNames {
        name: descriptor.library.name.clone(),
        description: match descriptor.library.name.as_str() {
            "Excel" => "Microsoft Excel 16.0 Object Library",
            "Office" => "Microsoft Office 16.0 Object Library",
            _ => "Microsoft Visual Basic for Applications Extensibility 5.3",
        }
        .into(),
        guid: format!("{{{}}}", descriptor.library.guid.trim_matches(['{', '}'])),
        major_version: identity.major_version,
        minor_version: identity.minor_version,
        types,
    })
}

/// The members of the enum `owner`, in their order.
pub(crate) fn enum_members<'a>(
    owner: &str,
    members: impl Iterator<Item = (&'a str, i64)>,
) -> Vec<crate::library_names::LibraryMember> {
    members
        .map(|(name, value)| {
            let (value, value_type) = literal(&ComDefaultValue::Int(value));
            constant(
                LibraryMemberKind::EnumMember,
                name.into(),
                owner,
                value,
                value_type,
            )
        })
        .collect()
}

impl Descriptor {
    fn declared(&self, ty: &Interface, event: bool, declared: &mut Vec<Declared>) {
        let inheritance = std::iter::successors(Some(ty), |ty| self.interface(ty.base.as_deref()?));
        for member in inheritance.flat_map(|ty| &ty.members) {
            let mut returns = (!matches!(&*member.return_type, "VOID" | "HRESULT"))
                .then(|| self.vba_type(&member.return_type));
            let mut params = Vec::new();
            for param in &member.params {
                let type_name = self.vba_type(&param.ty);
                if param.has("retval") {
                    returns = Some(type_name);
                    continue;
                }
                if param.has("lcid") {
                    continue;
                }
                let default = param.default.as_ref().and_then(|value| match value {
                    serde_json::Value::Bool(value) => Some(ComDefaultValue::Bool(*value)),
                    serde_json::Value::Number(value) => value.as_i64().map(ComDefaultValue::Int),
                    serde_json::Value::String(value) => Some(ComDefaultValue::Str(value.clone())),
                    _ => None,
                });
                params.push(Param {
                    name: param
                        .name
                        .clone()
                        .unwrap_or_else(|| format!("Arg{}", params.len() + 1)),
                    type_name,
                    optional: param.has("optional") || param.has("hasdefault"),
                    default: default.map(|value| literal(&value).0),
                    param_array: false,
                });
            }
            declared.push(Declared {
                name: member.name.clone(),
                form: match member.invoke {
                    _ if event => Form::Event,
                    Invoke::Get => Form::Accessor(Accessor::Get),
                    Invoke::Put => Form::Accessor(Accessor::Let),
                    Invoke::Putref => Form::Accessor(Accessor::Set),
                    Invoke::Method => Form::Method,
                },
                params,
                returns,
                is_default: member.dispid == 0,
                hidden: member.hidden || member.restricted,
                help: None,
            });
        }
    }

    /// `enum:Office.MsoTriState[I4]*` and the like, as VBA names them.
    fn vba_type(&self, ty: &str) -> String {
        let base = ty.trim_end_matches('*');
        if let Some(element) = base.strip_prefix("SAFEARRAY(") {
            return format!("{}()", self.vba_type(element.trim_end_matches(')')));
        }
        let simple = match base {
            "VARIANT" => "Variant",
            "BSTR" => "String",
            "BOOL" => "Boolean",
            "UI1" => "Byte",
            "I2" => "Integer",
            "I4" | "INT" => "Long",
            "I8" => "LongLong",
            "R4" => "Single",
            "R8" => "Double",
            "CY" => "Currency",
            "DATE" => "Date",
            "DECIMAL" => "Decimal",
            "DISPATCH" | "IDispatch" => "Object",
            "I1" | "UI2" | "UI4" | "UI8" | "UINT" | "ERROR" => "<unsupported type>",
            _ => {
                let name = base
                    .trim_start_matches("enum:")
                    .trim_start_matches("alias:");
                let name = name.split('[').next().unwrap_or(name);
                let own = format!("{}.", self.library.name);
                let name = name.strip_prefix(&own).unwrap_or(name);
                let class = self.types.iter().find(|ty| {
                    ty.coclass_interfaces
                        .iter()
                        .any(|face| face.default && !face.source && face.name == name)
                });
                return class.map_or(name, |class| &class.name).to_string();
            }
        };
        simple.to_string()
    }
}
