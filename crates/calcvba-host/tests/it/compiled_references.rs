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
    let read = Module::from_image(&compiled.to_image().unwrap()).unwrap();
    assert!(read.procedures().eq(compiled.procedures()));
    let mut backends = vec![Backend::Interpreter];
    if calcvba_host::jit_available() {
        backends.push(Backend::Jit);
    }
    for backend in backends {
        for module in [&compiled, &read] {
            let session = module.clone().into_session(backend).unwrap();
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
    let library = project(
        "Lib",
        vec![module("Values", sym::ModuleKind::Procedural, VALUES)],
    );
    let mut image = Module::load_project(&library, &CatalogTypeLibResolver)
        .unwrap()
        .to_image()
        .unwrap();
    assert!(Module::from_image(&image[..image.len() - 1]).is_err());
    image[0] ^= 1;
    assert!(Module::from_image(&image).is_err());
}

/// The rest of the arguments travels to another project's procedure as one array of Variants.
#[test]
fn a_param_array_goes_to_a_procedure_of_the_project_it_refers_to() {
    const SHAPE: &str = "Private mSum As Double
Public Sub Polygon(ByVal Fill As Long, ParamArray Coords() As Variant)
    Dim I As Long
    mSum = Fill
    For I = LBound(Coords) To UBound(Coords)
        mSum = mSum * 10 + CDbl(Coords(I))
    Next I
End Sub
Public Property Get Sum() As Double
    Sum = mSum
End Property
Public Sub Double(ParamArray Values() As Variant)
    Values(0) = Values(0) * 2
End Sub
Public Sub Twice(ParamArray Values() As Variant)
    Values(0) = Values(0) * 2
    Values(1) = Values(1) * 2
End Sub
Public Function Count(ParamArray Values() As Variant) As Long
    Count = UBound(Values) - LBound(Values) + 1
End Function
";
    const PLAIN: &str =
        "Public Function Joined(ByVal Head As Long, ParamArray Rest() As Variant) As Double
    Dim I As Long
    Joined = Head
    For I = 0 To UBound(Rest)
        Joined = Joined * 10 + Rest(I)
    Next I
End Function
";
    let resolver = &CatalogTypeLibResolver;
    let modules = vec![
        module("Shape", sym::ModuleKind::Class, SHAPE),
        module("Plain", sym::ModuleKind::Procedural, PLAIN),
    ];
    let library = project("Lib", modules.clone());
    let image = Module::load_project(&library, resolver)
        .unwrap()
        .to_image()
        .unwrap();
    let mut wrong = Vec::new();
    for (code, expected) in [
        ("S.Polygon 1, X, X + 1, 4&\nTotal = S.Sum", 1234.0),
        ("S.Polygon 5\nTotal = S.Sum", 5.0),
        ("S.Double X\nTotal = X", 4.0),
        ("Total = Joined(1, X, 3)", 123.0),
        ("Total = Joined(7)", 7.0),
        // Through an Object, by position, with a named argument, and through CallByName.
        ("O.Polygon 1, X, X + 1, 4&\nTotal = S.Sum", 1234.0),
        ("O.Polygon 5\nTotal = S.Sum", 5.0),
        ("O.Polygon Fill:=6\nTotal = O.Sum", 6.0),
        (
            "CallByName O, \"Polygon\", VbMethod, 1, 2, 3\nTotal = O.Sum",
            123.0,
        ),
        (
            "Total = O.Count + 10 * O.Count(1) + 100 * O.Count(X, , 3)",
            310.0,
        ),
        ("O.Double X\nTotal = X", 4.0),
        ("S.Double A(1)\nTotal = A(1)", 6.0),
        ("O.Double A(1)\nTotal = A(1)", 6.0),
        ("O.Double V\nTotal = V", 10.0),
        ("O.Double (X)\nTotal = X", 2.0),
        ("Total = O.Count(A)", 1.0),
        // A class of the same project.
        (
            "Set M = New Shape\nM.Polygon 1, X, X + 1, 4&\nTotal = M.Sum",
            1234.0,
        ),
        (
            "Set M = New Shape\nM.Twice X, A(1)\nTotal = 10 * X + A(1)",
            46.0,
        ),
        (
            "Set M = New Shape\nTotal = M.Count + 10 * M.Count(A, , 3)",
            30.0,
        ),
        ("O.Twice X, X\nTotal = X", 8.0),
        ("S.Twice X, X\nTotal = X", 8.0),
    ] {
        let mut main = using(modules.clone());
        main.modules[0].source = format!(
            "Public Function Total() As Double\nDim S As Lib.Shape, O As Object, X As Single\n\
             Dim A(2) As Integer, V As Variant, M As Shape\n\
             Set S = New Lib.Shape\nSet O = S\nX = 2\nA(1) = 3\nV = 5\n{code}\nEnd Function\n"
        );
        main.modules.push(modules[0].clone());
        let compiled =
            Module::load_project_with_compiled_references(&main, &[&image], resolver, Mode::Native)
                .unwrap();
        let sources = Module::load_project_graph_with_portability(
            &[library.clone(), main],
            resolver,
            Mode::Native,
        )
        .unwrap();
        for backend in [Backend::Interpreter, Backend::Jit] {
            if backend == Backend::Jit && !calcvba_host::jit_available() {
                continue;
            }
            for (from, module) in [("sources", &sources), ("image", &compiled)] {
                let session = module.clone().into_session(backend).unwrap();
                let total = session.procedures().find(|p| p.name == "Total").unwrap();
                let bound = session.bind_procedure(total).unwrap();
                let value = session.call_bound(&bound, &[], u64::MAX);
                if value.as_ref().ok() != Some(&calcvba_runtime::Variant::from_f64(expected)) {
                    let value = value.map_err(|error| error.to_string());
                    wrong.push(format!("{backend:?}, {from}: {code}: {value:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
