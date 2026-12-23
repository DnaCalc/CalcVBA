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

/// A reference given by name alone asks for the library of that name by its id, which is all the
/// Windows registry knows a type library by (dc-z2jpu).
#[test]
fn a_library_named_without_its_id_is_asked_for_by_id() {
    #[derive(Default)]
    struct Asked(std::sync::Mutex<Vec<(String, Option<String>)>>);
    impl TypeLibResolver for Asked {
        fn resolve(
            &self,
            request: &calcvba_com::TypeLibResolveRequest,
        ) -> Option<calcvba_com::TypeLibMetadataBlob> {
            self.0
                .lock()
                .unwrap()
                .push((request.reference_name.clone(), request.libid_hint.clone()));
            None
        }
    }
    let reference = |name: &str, guid: Option<&str>| ProjectReference::TypeLibrary {
        name: name.into(),
        guid: guid.map(Into::into),
        version_major: None,
        version_minor: None,
        lcid: None,
        import_lib: None,
    };
    let manifest = SymbolProjectManifest {
        project_name: "Workbook".into(),
        project_kind: ProjectKind::Source,
        modules: vec![module("Probe", "Public Sub Main()\nEnd Sub\n")],
        references: vec![
            reference("Scripting", None),
            reference("Other", None),
            reference("Mine", Some("{00000000-0000-0000-0000-000000000001}")),
        ],
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let asked = Asked::default();
    build_resolution_environment(&manifest, &asked).unwrap();
    let asked = asked.0.into_inner().unwrap();
    for (name, id) in [
        ("Scripting", Some("{420B2830-E718-11CF-893D-00A0C9054228}")),
        ("Other", None),
        ("Mine", Some("{00000000-0000-0000-0000-000000000001}")),
    ] {
        assert!(
            asked.contains(&(name.to_string(), id.map(String::from))),
            "{name}: {asked:?}"
        );
    }
}
