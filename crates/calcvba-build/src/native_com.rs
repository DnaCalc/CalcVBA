//! Ordinary compiler-generated VBA shims give COM the existing native ABI.
//! The ComExe template owns only factories, Automation type information and
//! its STA message loop; a ComLibrary's instances are the project objects themselves,
//! whose dual vtables take the shims as their member entries. Neither can load or
//! interpret an OxImage.
use crate::{BuildError, ComInvokeKind, ComMemberDescriptor, ComParamType, ComServerDescriptor};
use calcvba_project::{
    CallingConvention, ErrorPolicy, LoadedProject, NativeExportDescriptor, StringEncoding,
};
use calcvba_rt_abi::native_export::{
    NativeComClass, NativeComInterface, NativeComLibrary, NativeComLibraryClass, NativeComMember,
    NativeComServer,
};
use calcvba_symbol::manifest::{ModuleAttributes, ModuleKind, ModuleUnit, SymbolProjectManifest};
use std::{collections::HashSet, path::Path};

const MODULE: &str = "__CalcVbaComEntries";
pub(super) struct Prepared {
    descriptor: ComServerDescriptor,
    server: NativeComServer,
    /// Entries whose first argument holds the instance in its second word: every ComExe
    /// entry (the server's Automation wrapper of the instance) and a ComLibrary's entries
    /// of an implemented interface (the interface pointer). A ComLibrary entry of the
    /// class's own interface takes the instance itself.
    pub receiver_exports: HashSet<String>,
    /// A ComLibrary's public classes, creatable or not.
    library: Vec<LibraryClass>,
}
struct LibraryClass {
    name: String,
    clsid: String,
    iid: String,
    constructor: Option<String>,
    members: Vec<NativeComMember>,
    interfaces: Vec<NativeComInterface>,
}
/// The generated helpers every ComExe entry relies on. `CvbComIsMissing` reads the
/// Automation Missing marker through an Optional Variant, so `CVErr(448)` stays a value.
const HELPER_SOURCE: &str = "Option Explicit\nPublic Sub CvbComRelease(ByRef instance As Object)\nSet instance = Nothing\nEnd Sub\nPublic Sub CvbComAssign(ByRef dst As Variant, ByRef src As Variant)
If IsObject(src) Then
Set dst = src
Else
dst = src
End If
End Sub
Private Function CvbComIsMissing(Optional ByVal v As Variant) As Boolean\nCvbComIsMissing = IsMissing(v)\nEnd Function\n";

fn error(message: impl ToString) -> BuildError {
    BuildError::NativeExport(message.to_string())
}
fn declaration(ty: ComParamType) -> Result<(&'static str, &'static str), BuildError> {
    use ComParamType::*;
    Ok(match ty {
        Long => ("ByVal", "Long"),
        Integer => ("ByVal", "Integer"),
        Byte => ("ByVal", "Byte"),
        Boolean => ("ByVal", "Boolean"),
        Double => ("ByVal", "Double"),
        Single => ("ByVal", "Single"),
        Currency => ("ByVal", "Currency"),
        Date => ("ByVal", "Date"),
        String => ("ByVal", "String"),
        LongLong => ("ByVal", "LongLong"),
        LongPtr => ("ByVal", "LongPtr"),
        ByRefLong => ("ByRef", "Long"),
        ByRefInteger => ("ByRef", "Integer"),
        ByRefByte => ("ByRef", "Byte"),
        ByRefBoolean => ("ByRef", "Boolean"),
        ByRefDouble => ("ByRef", "Double"),
        ByRefSingle => ("ByRef", "Single"),
        ByRefCurrency => ("ByRef", "Currency"),
        ByRefDate => ("ByRef", "Date"),
        ByRefString => ("ByRef", "String"),
        ByRefLongLong => ("ByRef", "LongLong"),
        ByRefLongPtr => ("ByRef", "LongPtr"),
        Variant => ("ByVal", "Variant"),
        ByRefVariant => ("ByRef", "Variant"),
        Object => ("ByVal", "Object"),
        ByRefObject => ("ByRef", "Object"),
        _ => {
            return Err(error(format!(
                "compiled COM Automation boundary {ty:?} is not implemented"
            )));
        }
    })
}
fn export(name: String) -> NativeExportDescriptor {
    NativeExportDescriptor {
        exported_name: name.clone(),
        module_name: MODULE.into(),
        procedure_name: name,
        calling_convention: CallingConvention::Stdcall,
        ordinal: None,
        string_encoding: StringEncoding::Bstr,
        error_policy: ErrorPolicy::HResult,
        kind: None,
        param_types: None,
        return_type: None,
    }
}
/// Append the generated procedure `name`, a compiled entry: it calls `member` on `receiver`,
/// an expression the statements of `prelude` make from the entry's first parameter
/// `instance As class`. The returned member has no entry index yet.
fn append_entry(
    source: &mut String,
    target: &str,
    class: &str,
    prelude: &str,
    receiver: &str,
    name: &str,
    member: &ComMemberDescriptor,
) -> Result<NativeComMember, BuildError> {
    // An omitted Optional Variant arrives as the Automation Missing value (Error 448).
    // The generated entry tests each one and calls the member without it, so the
    // member's own IsMissing and default handling decide, exactly as for a VBA caller.
    let mut optional = Vec::new();
    for (index, flag) in member.parameter_optional.iter().enumerate() {
        if !*flag {
            continue;
        }
        if !matches!(
            member.parameter_types.get(index),
            Some(ComParamType::Variant)
        ) {
            return Err(error(format!(
                "{target} {class}.{}: Optional parameter {index} is not a Variant; only Optional Variant Automation parameters are implemented",
                member.name
            )));
        }
        optional.push(index);
    }
    if optional.len() > 4 {
        return Err(error(format!(
            "{target} {class}.{}: more than four Optional parameters are not implemented",
            member.name
        )));
    }
    let mut params = format!("ByVal instance As {class}");
    for (index, ty) in member.parameter_types.iter().enumerate() {
        let (passing, ty) = declaration(*ty)?;
        params.push_str(&format!(", {passing} arg{index} As {ty}"));
    }
    let function = member.return_type;
    let object_result = match function {
        Some(ty) => {
            let (passing, ty) = declaration(ty)?;
            if passing != "ByVal" {
                return Err(error(format!("{target} retval cannot be ByRef")));
            }
            ty == "Object"
        }
        None => false,
    };
    let variant_result = match function {
        Some(ty) => declaration(ty)?.1 == "Variant",
        None => false,
    };
    // One statement per combination of omitted optional arguments.
    let statement = |omitted: &[usize]| -> Result<String, BuildError> {
        let mut args: Vec<String> = (0..member.parameter_types.len())
            .map(|index| {
                if omitted.contains(&index) {
                    String::new()
                } else {
                    format!("arg{index}")
                }
            })
            .collect();
        let callee = format!("{receiver}.{}", member.name);
        let trim = |args: &mut Vec<String>| {
            while args.last().is_some_and(String::is_empty) {
                args.pop();
            }
        };
        let call = match member.invoke_kind {
            ComInvokeKind::Method | ComInvokeKind::PropertyGet => {
                trim(&mut args);
                if args.is_empty() && member.invoke_kind == ComInvokeKind::PropertyGet {
                    callee
                } else {
                    format!("{callee}({})", args.join(", "))
                }
            }
            ComInvokeKind::PropertyPut | ComInvokeKind::PropertyPutRef => {
                let value = args
                    .pop()
                    .ok_or_else(|| error("property put has no value"))?;
                trim(&mut args);
                let callee = if args.is_empty() {
                    callee
                } else {
                    format!("{callee}({})", args.join(", "))
                };
                let set = if member.invoke_kind == ComInvokeKind::PropertyPutRef {
                    "Set "
                } else {
                    ""
                };
                format!("{set}{callee} = {value}")
            }
        };
        Ok(if function.is_some() {
            // An Object result is assigned with Set; Let into an Object never completes.
            if variant_result {
                // A Variant result may hold an Object: Let would extract its default member.
                format!("CvbComAssign {name}, {call}")
            } else {
                let set = if object_result { "Set " } else { "" };
                format!("{set}{name} = {call}")
            }
        } else if member.invoke_kind == ComInvokeKind::Method {
            format!("Call {call}")
        } else {
            call
        })
    };
    let mut body = String::from(prelude);
    if optional.is_empty() {
        body.push_str(&statement(&[])?);
        body.push('\n');
    } else {
        for (position, index) in optional.iter().enumerate() {
            body.push_str(&format!(
                "Dim missing{position} As Boolean\nmissing{position} = CvbComIsMissing(arg{index})\n"
            ));
        }
        for mask in (0..(1usize << optional.len())).rev() {
            let omitted: Vec<usize> = optional
                .iter()
                .enumerate()
                .filter(|(position, _)| mask & (1 << position) != 0)
                .map(|(_, index)| *index)
                .collect();
            let condition = if mask == 0 {
                "True".to_string()
            } else {
                optional
                    .iter()
                    .enumerate()
                    .map(|(position, _)| {
                        if mask & (1 << position) != 0 {
                            format!("missing{position}")
                        } else {
                            format!("Not missing{position}")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" And ")
            };
            let keyword = if mask == (1 << optional.len()) - 1 {
                "If"
            } else if mask == 0 {
                "Else"
            } else {
                "ElseIf"
            };
            if keyword == "Else" {
                body.push_str("Else\n");
            } else {
                body.push_str(&format!("{keyword} {condition} Then\n"));
            }
            body.push_str(&statement(&omitted)?);
            body.push('\n');
        }
        body.push_str("End If\n");
    }
    if let Some(ty) = function {
        let (_, ty) = declaration(ty)?;
        source.push_str(&format!(
            "Public Function {name}({params}) As {ty}\n{body}End Function\n"
        ));
    } else {
        source.push_str(&format!("Public Sub {name}({params})\n{body}End Sub\n"));
    }
    Ok(NativeComMember {
        name: member.name.clone(),
        dispid: member.dispid,
        kind: match member.invoke_kind {
            ComInvokeKind::Method => 1,
            ComInvokeKind::PropertyGet => 2,
            ComInvokeKind::PropertyPut => 4,
            ComInvokeKind::PropertyPutRef => 8,
        },
        entry: 0,
        parameters: member
            .parameter_types
            .iter()
            .map(|ty| vartype(*ty))
            .collect::<Result<_, _>>()?,
        result: member.return_type.map(vartype).transpose()?,
    })
}
/// `target` is the output type's name (`ComExe` or `ComLibrary`), for the refusals.
pub(super) fn prepare(
    loaded: &mut LoadedProject,
    root: &mut SymbolProjectManifest,
    target: &str,
) -> Result<Prepared, BuildError> {
    if !loaded.native_exports.is_empty() {
        return Err(error(format!(
            "{target} selects exposed classes; NativeExport declarations require NativeLibrary"
        )));
    }
    if root
        .modules
        .iter()
        .any(|module| module.module_name.eq_ignore_ascii_case(MODULE))
    {
        return Err(error(format!("reserved {target} module {MODULE}")));
    }
    let descriptor = crate::build_com_descriptor(root)?;
    // A ComLibrary instance is the project object: its own Release ends it, and a class
    // that is public but not creatable is as callable as a creatable one.
    let in_process = target == "ComLibrary";
    let mut source = String::from(HELPER_SOURCE);
    if !in_process {
        loaded.native_exports.push(export("CvbComRelease".into()));
    }
    let mut server = NativeComServer {
        libid: descriptor.libid.clone(),
        version_major: descriptor.version_major,
        version_minor: descriptor.version_minor,
        classes: Vec::new(),
    };
    let mut receiver_exports = HashSet::new();
    let mut library = Vec::new();
    for (class_index, class) in descriptor.classes.iter().enumerate() {
        if !class.events.is_empty() || !class.implemented_interfaces.is_empty() {
            return Err(error(format!(
                "{target} class {}: exported events/custom interfaces are not implemented",
                class.class_name
            )));
        }
        if !class.creatable && !in_process {
            continue;
        }
        let constructor = format!("CvbComNew{class_index}");
        if class.creatable {
            source.push_str(&format!(
                "Public Function {constructor}() As {}\nSet {constructor} = New {}\nEnd Function\n",
                class.class_name, class.class_name
            ));
            loaded.native_exports.push(export(constructor.clone()));
        }
        let mut entries = Vec::new();
        let mut class_members = Vec::new();
        for (member_index, member) in class.members.iter().enumerate() {
            if member.vtable_slot != Some(7 + member_index as u16) {
                return Err(error(format!(
                    "{target} requires contiguous dual-interface slots"
                )));
            }
            let name = format!("CvbComEntry{class_index}_{member_index}");
            let mut compiled = append_entry(
                &mut source,
                target,
                &class.class_name,
                "",
                "instance",
                &name,
                member,
            )?;
            loaded.native_exports.push(export(name.clone()));
            if !in_process {
                receiver_exports.insert(name.clone());
            }
            entries.push(name);
            // The image's entry table follows `loaded.native_exports`.
            compiled.entry = (loaded.native_exports.len() - 1) as u32;
            class_members.push(compiled);
        }
        // Each public class this one implements is a further interface of its instances:
        // an entry reaches the class's Private `Interface_Member` the way VBA does, through
        // a variable of the interface's type. Its first argument is the interface pointer,
        // whose second word is the object.
        let mut interfaces = Vec::new();
        for (interface_index, implemented) in class.implemented_classes.iter().enumerate() {
            if !in_process {
                break;
            }
            let Some(interface) = descriptor
                .classes
                .iter()
                .find(|candidate| candidate.class_name == *implemented)
            else {
                continue;
            };
            let prelude = format!(
                "Dim face As {}\nSet face = instance\n",
                interface.class_name
            );
            let mut members = Vec::new();
            for (member_index, member) in interface.members.iter().enumerate() {
                if member.vtable_slot != Some(7 + member_index as u16) {
                    return Err(error(format!(
                        "{target} requires contiguous dual-interface slots"
                    )));
                }
                let name = format!("CvbComFace{class_index}_{interface_index}_{member_index}");
                let mut compiled = append_entry(
                    &mut source,
                    target,
                    &class.class_name,
                    &prelude,
                    "face",
                    &name,
                    member,
                )?;
                loaded.native_exports.push(export(name.clone()));
                receiver_exports.insert(name);
                compiled.entry = (loaded.native_exports.len() - 1) as u32;
                members.push(compiled);
            }
            interfaces.push(NativeComInterface {
                name: interface.class_name.clone(),
                iid: interface.default_interface_iid.clone(),
                members,
            });
        }
        if in_process {
            library.push(LibraryClass {
                name: class.class_name.clone(),
                clsid: class.clsid.clone(),
                iid: class.default_interface_iid.clone(),
                constructor: class.creatable.then_some(constructor),
                members: class_members,
                interfaces,
            });
            continue;
        }
        let single_use = loaded
            .class_module_metadata
            .get(&class.class_name)
            .and_then(|metadata| metadata.instancing)
            .is_some_and(|mode| {
                matches!(
                    mode,
                    calcvba_project::Instancing::SingleUse
                        | calcvba_project::Instancing::GlobalSingleUse
                )
            });
        server.classes.push(NativeComClass {
            name: class.class_name.clone(),
            prog_id: class.prog_id.clone(),
            clsid: class.clsid.clone(),
            iid: class.default_interface_iid.clone(),
            constructor,
            release: "CvbComRelease".into(),
            entries,
            single_use,
        });
    }
    if server.classes.is_empty() && !library.iter().any(|class| class.constructor.is_some()) {
        return Err(error(format!(
            "{target} requires at least one creatable class"
        )));
    }
    root.modules.push(ModuleUnit {
        module_name: MODULE.into(),
        module_kind: ModuleKind::Procedural,
        attributes: ModuleAttributes::named(MODULE),
        source: source.clone(),
    });
    loaded
        .manifest
        .modules
        .push(calcvba_project::manifest::ModuleUnit {
            module_name: MODULE.into(),
            module_kind: calcvba_project::manifest::ModuleKind::Procedural,
            attributes: calcvba_project::manifest::ModuleAttributes {
                vb_name: MODULE.into(),
                ..Default::default()
            },
            source,
        });
    Ok(Prepared {
        descriptor,
        server,
        receiver_exports,
        library,
    })
}

/// The `VARTYPE` a compiled entry takes for an Automation parameter or result, with
/// `VT_BYREF` for a ByRef parameter.
fn vartype(ty: ComParamType) -> Result<u16, BuildError> {
    const BYREF: u16 = 0x4000;
    let (passing, name) = declaration(ty)?;
    let base = match name {
        "Integer" => 2,
        "Long" => 3,
        "Single" => 4,
        "Double" => 5,
        "Currency" => 6,
        "Date" => 7,
        "String" => 8,
        "Object" => 9,
        "Boolean" => 11,
        "Variant" => 12,
        "Byte" => 17,
        // LongPtr is LongLong in a 64-bit image.
        "LongLong" | "LongPtr" => 20,
        other => return Err(error(format!("Automation type {other} has no VARTYPE"))),
    };
    Ok(if passing == "ByRef" {
        base | BYREF
    } else {
        base
    })
}

impl Prepared {
    /// The class table a ComLibrary image carries. `exports` is the build's export list,
    /// whose order is the image's entry table.
    pub(super) fn library(
        &self,
        exports: &[NativeExportDescriptor],
    ) -> Result<NativeComLibrary, BuildError> {
        let index = |name: &str| {
            exports
                .iter()
                .position(|export| export.exported_name == name)
                .map(|index| index as u32)
                .ok_or_else(|| error(format!("missing compiled COM entry {name}")))
        };
        let mut classes = Vec::new();
        for class in &self.library {
            classes.push(NativeComLibraryClass {
                name: class.name.clone(),
                clsid: class.clsid.clone(),
                iid: class.iid.clone(),
                constructor: class.constructor.as_deref().map(index).transpose()?,
                members: class.members.clone(),
                interfaces: class.interfaces.clone(),
            });
        }
        Ok(NativeComLibrary { classes })
    }
}
/// What an in-process server ships beside its image: the COM descriptor (class and
/// interface identities, ProgIDs and members: the registration-free manifest) and its IDL;
/// on Windows also the type library early-bound clients reference.
pub(super) fn write_library(
    directory: &Path,
    name: &str,
    prepared: &Prepared,
) -> Result<(), BuildError> {
    crate::write_bytes(
        &directory.join(format!("{name}.comserver.json")),
        &serde_json::to_vec_pretty(&prepared.descriptor)
            .map_err(BuildError::DescriptorSerialize)?,
    )?;
    crate::write_text(
        &directory.join(format!("{name}.idl")),
        &crate::generate_native_idl(&prepared.descriptor),
    )?;
    #[cfg(windows)]
    crate::oleaut_typelib::emit_native_typelib(
        &prepared.descriptor,
        &directory.join(format!("{name}.tlb")),
    )?;
    Ok(())
}

pub(super) fn write(directory: &Path, name: &str, prepared: &Prepared) -> Result<(), BuildError> {
    crate::write_bytes(
        &directory.join(format!("{name}.native-com.json")),
        &serde_json::to_vec_pretty(&prepared.server).map_err(BuildError::DescriptorSerialize)?,
    )?;
    crate::write_bytes(
        &directory.join(format!("{name}.comserver.json")),
        &serde_json::to_vec_pretty(&prepared.descriptor)
            .map_err(BuildError::DescriptorSerialize)?,
    )?;
    #[cfg(windows)]
    crate::oleaut_typelib::emit_native_typelib(
        &prepared.descriptor,
        &directory.join(format!("{name}.tlb")),
    )?;
    #[cfg(not(windows))]
    return Err(error("ComExe type-library output requires Windows"));
    #[cfg(windows)]
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::HELPER_SOURCE;
    use calcvba_engine::{Engine, HostConfig, Vm3Snapshot};

    #[test]
    fn variant_result_keeps_an_object_reference() {
        let source = format!(
            "{HELPER_SOURCE}Public R1 As Long
Public R2 As Long
Sub Main()
Dim c As Object
Set c = New Collection
c.Add 7
Dim v As Variant
CvbComAssign v, c
R1 = IIf(IsObject(v), 1, 0)
R2 = v.Count
End Sub
"
        );
        match Engine::new(HostConfig::vm3()).execute_source_with_variant_snapshot_vm3(&source) {
            Vm3Snapshot::Ran(values) => {
                let got: Vec<_> = values.iter().map(|v| v.as_i32()).collect();
                assert_eq!(got[..2], [Some(1), Some(1)]);
            }
            other => panic!("helper source did not run: {other:?}"),
        }
    }

    #[test]
    fn missing_marker_is_not_confused_with_cverr_448() {
        let source = format!(
            "{HELPER_SOURCE}Public R1 As Long\nPublic R2 As Long\nPublic R3 As Long\nSub Main()\nR1 = Probe()\nR2 = Probe(CVErr(448))\nR3 = Probe(99)\nEnd Sub\nFunction Probe(Optional x As Variant) As Long\nIf CvbComIsMissing(x) Then Probe = 1 Else Probe = 2\nEnd Function\n"
        );
        match Engine::new(HostConfig::vm3()).execute_source_with_variant_snapshot_vm3(&source) {
            Vm3Snapshot::Ran(values) => {
                let got: Vec<_> = values.iter().map(|v| v.as_i32()).collect();
                assert_eq!(got, [Some(1), Some(2), Some(2)]);
            }
            other => panic!("helper source did not run: {other:?}"),
        }
    }
}
