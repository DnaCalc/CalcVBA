//! Public Solver signatures read from the VBE Object Browser in Excel 16.0 build 20625.
//! The add-in's implementation remains a separately linked VBA project.
use calcvba_bundle::ProjectMemberKind;
use calcvba_com::{TypeLibMemberInvokeKind, TypeLibParamType};

use crate::model::SymbolId;
use crate::signature::VarTypeRef;
use crate::surface::{
    MemberOrigin, ProjectExportSurface, SurfaceMember, SurfaceType, SurfaceTypeKind,
};

pub(crate) fn export_surface() -> ProjectExportSurface {
    ProjectExportSurface {
        project_name: "Solver".into(),
        types: [
            ("VBA_Functions", include_str!("solver-vba-functions.tsv")),
            ("VBA_Functions1", include_str!("solver-vba-functions1.tsv")),
            (
                "RibbonX_Callbacks",
                include_str!("solver-ribbonx-callbacks.tsv"),
            ),
        ]
        .into_iter()
        .map(|(name, signatures)| SurfaceType {
            name: name.into(),
            description: None,
            kind: SurfaceTypeKind::Module,
            global_namespace: true,
            predeclared: false,
            members: signatures.lines().enumerate().map(member).collect(),
            events: Vec::new(),
            implements: Vec::new(),
        })
        .collect(),
        consts: Vec::new(),
        interfaces: Vec::new(),
    }
}

fn member((index, signature): (usize, &str)) -> SurfaceMember {
    let mut fields = signature.split('\t');
    let declaration = fields.next().expect("bundled Solver procedure name");
    let sub_name = declaration.strip_prefix("Sub ");
    let name = sub_name.unwrap_or(declaration);
    let mut parameter_names = Vec::new();
    let mut parameter_types = Vec::new();
    let mut parameter_optional = Vec::new();
    for parameter in fields {
        let optional = parameter.starts_with('?');
        let parameter = parameter.trim_start_matches('?');
        let (name, ty) = match parameter.split_once(':') {
            Some((name, "i16")) => (name, TypeLibParamType::ByRefInteger),
            Some((name, "IRibbonControl")) => (name, TypeLibParamType::ByRefObject),
            Some((_, ty)) => panic!("unknown Solver parameter type {ty}"),
            None => (parameter, TypeLibParamType::ByRefVariant),
        };
        parameter_names.push(name.into());
        parameter_types.push(ty);
        parameter_optional.push(optional);
    }
    let parameter_optional_defaults = vec![None; parameter_names.len()];
    SurfaceMember {
        name: name.into(),
        dispid: index as i32 + 1,
        vtable_slot: None,
        invoke_kind: TypeLibMemberInvokeKind::Method,
        member_kind: ProjectMemberKind::Method,
        is_default: false,
        parameter_names,
        parameter_types,
        parameter_optional,
        parameter_optional_defaults,
        parameter_variadic: false,
        return_type: sub_name.is_none().then_some(TypeLibParamType::Variant),
        declared_return_type: sub_name.is_none().then_some(VarTypeRef::Variant),
        // Modules export call tokens by name. Solver has no source symbol in this environment.
        symbol: SymbolId(u32::MAX),
        origin: MemberOrigin::Proc,
        func_flags: 0,
        externally_visible: true,
    }
}
