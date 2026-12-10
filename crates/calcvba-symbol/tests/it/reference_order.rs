//! Unqualified names resolve through directly referenced projects in their References order.

use calcvba_symbol::DispatchRoute;
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, ProjectReference,
    ReferencedProjectManifest, SymbolProjectManifest,
};
use calcvba_symbol::provider::{TypeLibResolver, build_resolution_environment};

struct NoTypeLibs;
impl TypeLibResolver for NoTypeLibs {
    fn resolve(
        &self,
        _request: &calcvba_com::TypeLibResolveRequest,
    ) -> Option<calcvba_com::TypeLibMetadataBlob> {
        None
    }
}

fn module(name: &str, source: &str) -> ModuleUnit {
    ModuleUnit {
        module_name: name.into(),
        module_kind: ModuleKind::Procedural,
        attributes: ModuleAttributes::named(name),
        source: source.into(),
    }
}

#[test]
fn solver_and_another_referenced_project_keep_their_reference_order() {
    // cvr2 finding 6: VBA searches directly referenced projects in References order, and the
    // Excel capture shows Solver exports `SolverReset` unqualified.
    let other = ReferencedProjectManifest {
        project_name: "Other".into(),
        project_kind: ProjectKind::Library,
        modules: vec![module("Tools", "Public Sub SolverReset()\nEnd Sub\n")],
        conditional_constants: Default::default(),
        conditional_compilation_target: None,
    };
    let other_reference = ProjectReference::Project {
        referenced_project_name: "Other".into(),
    };
    for (references, expected) in [
        (
            vec![ProjectReference::ExcelSolver, other_reference.clone()],
            "Solver",
        ),
        (
            vec![other_reference.clone(), ProjectReference::ExcelSolver],
            "Other",
        ),
    ] {
        let manifest = SymbolProjectManifest {
            project_name: "Workbook".into(),
            project_kind: ProjectKind::Source,
            modules: vec![module("Probe", "Public Sub Main()\nEnd Sub\n")],
            references: references.clone(),
            reference_projects: vec![other.clone()],
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        };
        let environment = build_resolution_environment(&manifest, &NoTypeLibs).unwrap();
        let binding = environment
            .resolve_in_libraries("SolverReset")
            .expect("SolverReset resolves");
        let DispatchRoute::ExternMember { unit, .. } = &binding.route else {
            panic!("{references:?}: {:?}", binding.route);
        };
        assert_eq!(unit, expected, "{references:?}");
    }
}
