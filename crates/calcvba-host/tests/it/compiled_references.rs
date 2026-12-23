//! A referenced project compiled before, from its `.oxi` image.
use calcvba_host::{Backend, Module, portability::Mode};
use calcvba_symbol::{CatalogTypeLibResolver, manifest as sym};

const COUNTER: &str = "Private mCount As Long
Public Function Add(Optional ByVal By As Long = 2) As Long
    mCount = mCount + By + Extra
    Add = mCount
End Function
";
/// The same class as another project sees it, without code.
const COUNTER_DECLARED: &str = "Private mCount As Long
Public Function Add(Optional ByVal By As Long = 2) As Long
End Function
";
const VALUES: &str = "Public Const Step As Long = 5
Public Function Extra() As Long
    Extra = 100
End Function
";
const MAIN: &str = "Public Function Total() As Long
    Dim C As Lib.Counter
    Set C = New Lib.Counter
    C.Add
    Total = C.Add(Step)
End Function
";

fn module(name: &str, kind: sym::ModuleKind, source: &str) -> sym::ModuleUnit {
    let mut attributes = sym::ModuleAttributes::named(name);
    attributes.vb_exposed = true;
    attributes.vb_creatable = true;
    sym::ModuleUnit {
        module_name: name.into(),
        module_kind: kind,
        attributes,
        source: source.into(),
    }
}

fn project(name: &str, modules: Vec<sym::ModuleUnit>) -> sym::SymbolProjectManifest {
    sym::SymbolProjectManifest {
        project_name: name.into(),
        project_kind: sym::ProjectKind::Library,
        modules,
        references: vec![],
        reference_projects: vec![],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

fn using(library: Vec<sym::ModuleUnit>) -> sym::SymbolProjectManifest {
    let mut main = project(
        "App",
        vec![module("Main", sym::ModuleKind::Procedural, MAIN)],
    );
    main.references = vec![sym::ProjectReference::Project {
        referenced_project_name: "Lib".into(),
    }];
    main.reference_projects = vec![sym::ReferencedProjectManifest {
        project_name: "Lib".into(),
        project_kind: sym::ProjectKind::Library,
        modules: library,
        conditional_constants: Default::default(),
        conditional_compilation_target: None,
    }];
    main
}

#[test]
fn a_project_runs_against_the_image_of_the_one_it_refers_to() {
    let values = module("Values", sym::ModuleKind::Procedural, VALUES);
    let counter = module("Counter", sym::ModuleKind::Class, COUNTER);
    let library = project("Lib", vec![values.clone(), counter.clone()]);
    let resolver = &CatalogTypeLibResolver;
    let from_sources = Module::load_project_graph_with_portability(
        &[library.clone(), using(vec![values.clone(), counter])],
        resolver,
        Mode::Native,
    )
    .unwrap();
    let image = Module::load_project(&library, resolver)
        .unwrap()
        .to_image()
        .unwrap();
    let declared = module("Counter", sym::ModuleKind::Class, COUNTER_DECLARED);
    let compiled = Module::load_project_with_compiled_references(
        &using(vec![values, declared]),
        &[&image],
        resolver,
        Mode::Native,
    )
    .unwrap();
    assert!(from_sources.to_image().unwrap() == compiled.to_image().unwrap());
    let mut backends = vec![Backend::Interpreter];
    if calcvba_host::jit_available() {
        backends.push(Backend::Jit);
    }
    for backend in backends {
        let session = compiled.clone().into_session(backend).unwrap();
        let total = session.procedures().find(|p| p.name == "Total").unwrap();
        let bound = session.bind_procedure(total).unwrap();
        let value = session.call_bound(&bound, &[], u64::MAX).unwrap();
        assert_eq!(
            value,
            calcvba_runtime::Variant::from_i32(207),
            "{backend:?}"
        );
    }
}

#[test]
fn bytes_that_are_no_image_are_refused() {
    let main = using(vec![]);
    let load = |image: &[u8]| {
        Module::load_project_with_compiled_references(
            &main,
            &[image],
            &CatalogTypeLibResolver,
            Mode::Native,
        )
    };
    assert!(load(b"{}").is_err());
    assert!(load(b"").is_err());
}
