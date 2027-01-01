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

/// A project sets the properties and variables of a standard module of the project it refers to.
#[test]
fn properties_and_variables_of_a_module_of_the_project_it_refers_to() {
    const STATE: &str = "Private mSum As Long
Private mItems(3) As Long
Private mHolder As Collection
Private mAny As Variant
Public Loose As Long
Public Property Get Anything() As Variant
    If IsObject(mAny) Then Set Anything = mAny Else Anything = mAny
End Property
Public Property Let Anything(ByVal V As Variant)
    mAny = V
End Property
Public Property Set Anything(ByVal V As Variant)
    Set mAny = V
End Property
Public Sub Change(C As Collection, N As Long)
    Set C = New Collection
    C.Add N
    N = N + 1
End Sub
Public Property Get Sum() As Long
    Sum = mSum
End Property
Public Property Let Sum(ByVal N As Long)
    mSum = N * 2
End Property
Public Property Get Item(ByVal I As Long) As Long
    Item = mItems(I)
End Property
Public Property Let Item(ByVal I As Long, ByVal N As Long)
    mItems(I) = N
End Property
Public Property Get Holder() As Collection
    Set Holder = mHolder
End Property
Public Property Set Holder(ByVal C As Collection)
    Set mHolder = C
End Property
";
    let resolver = &CatalogTypeLibResolver;
    let library = project(
        "Lib",
        vec![module("State", sym::ModuleKind::Procedural, STATE)],
    );
    let image = Module::load_project(&library, resolver)
        .unwrap()
        .to_image()
        .unwrap();
    let mut wrong = Vec::new();
    for (code, expected) in [
        ("Sum = 4\nTotal = Sum", 8),
        ("State.Sum = 5\nTotal = State.Sum", 10),
        (
            "Lib.State.Sum = 6\nLib.State.Sum = Lib.State.Sum + 1\nTotal = Sum",
            26,
        ),
        ("Let Sum = \"7\"\nTotal = Sum", 14),
        (
            "Item(2) = 3\nState.Item(1) = 4\nTotal = Item(2) * 10 + Item(1)",
            34,
        ),
        (
            "Set Holder = New Collection\nHolder.Add 5\nSet State.Holder = Holder\nTotal = Holder(1)",
            5,
        ),
        ("Anything = 5\nAnything = Anything + 1\nTotal = Anything", 6),
        ("Anything = \"7\"\nTotal = State.Anything", 7),
        (
            "Dim C As New Collection\nC.Add 8\nSet Anything = C\nTotal = Anything.Item(1)",
            8,
        ),
        (
            "Dim C As Collection, N As Long\nN = 3\nChange C, N\nTotal = C(1) * 10 + N",
            34,
        ),
        ("Loose = 3\nState.Loose = State.Loose + 1\nTotal = Loose", 4),
    ] {
        let mut main = using(library.modules.clone());
        main.modules = vec![module(
            "Main",
            sym::ModuleKind::Procedural,
            &format!("Public Function Total() As Long\n{code}\nEnd Function\n"),
        )];
        let compiled =
            Module::load_project_with_compiled_references(&main, &[&image], resolver, Mode::Native);
        let sources = Module::load_project_graph_with_portability(
            &[library.clone(), main],
            resolver,
            Mode::Native,
        );
        for (from, module) in [("sources", sources), ("image", compiled)] {
            let module = match module {
                Ok(module) => module,
                Err(error) => {
                    wrong.push(format!("{from}: {code}: {error}"));
                    continue;
                }
            };
            for backend in [Backend::Interpreter, Backend::Jit] {
                if backend == Backend::Jit && !calcvba_host::jit_available() {
                    continue;
                }
                let session = module.clone().into_session(backend).unwrap();
                let total = session.procedures().find(|p| p.name == "Total").unwrap();
                let bound = session.bind_procedure(total).unwrap();
                let value = session.call_bound(&bound, &[], u64::MAX);
                if value.as_ref().ok() != Some(&calcvba_runtime::Variant::from_i32(expected)) {
                    let value = value.map_err(|error| error.to_string());
                    wrong.push(format!("{backend:?}, {from}: {code}: {value:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[cfg(feature = "jit")]
#[test]
fn final_code_names_the_linked_project_and_literal_contents() {
    let resolver = &CatalogTypeLibResolver;
    let values = module("Values", sym::ModuleKind::Procedural, VALUES);
    let counter = module("Counter", sym::ModuleKind::Class, COUNTER);
    let library = project("Lib", vec![values.clone(), counter]);
    let image = Module::load_project(&library, resolver)
        .unwrap()
        .to_image()
        .unwrap();
    let extra = Module::load("Other", "Public Sub Idle()\nEnd Sub\n")
        .unwrap()
        .to_image()
        .unwrap();
    let mut app = using(vec![
        values,
        module("Counter", sym::ModuleKind::Class, COUNTER_DECLARED),
    ]);
    app.modules[0].source.push_str(
        r#"
Public Sub WriteTo(ByVal sink As Object)
    sink.Write "one ""two""", label:="three"
End Sub
"#,
    );
    let compile = |images: &[&[u8]]| {
        Module::load_project_with_compiled_references(&app, images, resolver, Mode::Native)
            .unwrap()
            .relocatable_code()
            .unwrap()
    };
    let forms = compile(&[&image]);
    let moved = compile(&[&extra, &image]);
    assert!(
        forms
            .iter()
            .eq(moved.iter().filter(|form| form.project != "HostProject"))
    );
    assert!(
        forms
            .iter()
            .any(|form| form.project == "Lib" && form.form == "ordinary")
    );
    let names = forms.iter().flat_map(|f| &f.names).collect::<Vec<_>>();
    assert!(names.iter().any(|name| name.contains("program:\"Lib\"")));
    assert!(
        names
            .iter()
            .any(|name| name.contains("arguments:") && name.contains("three"))
    );
    assert!(
        names
            .iter()
            .any(|name| name.contains("names:") && name.contains("label"))
    );
    for form in forms {
        let mut end = 0;
        for name in &form.names {
            let mut fields = name.split(':');
            let Ok(at) = fields.next().unwrap().parse::<usize>() else {
                continue;
            };
            let width = match fields.next().unwrap() {
                "Abs8" => 8,
                "i32" | "i64" | "type" => 5,
                _ => 4,
            };
            assert!(at >= end);
            end = at + width;
            assert!(form.bytes[at..end].iter().all(|b| *b == 0));
        }
    }
}

// Code is stored for x86-64 alone.
#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn final_code_names_a_typed_entry_within_its_project() {
    let library = project(
        "Lib",
        vec![module("Values", sym::ModuleKind::Procedural, VALUES)],
    );
    let library = Module::load_project(&library, &CatalogTypeLibResolver).unwrap();
    let image = library.to_image().unwrap();
    let expected = library.relocatable_code().unwrap();
    assert!(expected.iter().any(|form| {
        form.procedure == "Values.Extra"
            && form.form == "ordinary"
            && form.names.iter().any(|name| name.contains("typed:\"Lib\""))
    }));
    let app = project(
        "App",
        vec![module("Main", sym::ModuleKind::Procedural, VALUES)],
    );
    let linked = Module::load_project_with_compiled_references(
        &app,
        &[&image],
        &CatalogTypeLibResolver,
        Mode::Native,
    )
    .unwrap();
    let forms = linked.relocatable_code().unwrap();
    assert!(
        expected
            .iter()
            .eq(forms.iter().filter(|f| f.project == "Lib"))
    );
}

#[cfg(feature = "jit")]
#[test]
fn final_code_rejects_ambiguous_project_names() {
    let image = |name| Module::load(name, VALUES).unwrap().to_image().unwrap();
    let app = project(
        "App",
        vec![module("Main", sym::ModuleKind::Procedural, VALUES)],
    );
    let linked = Module::load_project_with_compiled_references(
        &app,
        &[&image("First"), &image("Second")],
        &CatalogTypeLibResolver,
        Mode::Native,
    )
    .unwrap();
    let error = linked.relocatable_code().unwrap_err();
    assert!(
        error
            .to_string()
            .contains("ambiguous project name \"HostProject\""),
        "{error}"
    );
}

// Code is stored for x86-64 alone.
#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn stored_code_moves_with_the_library_and_mixes_with_new_code() {
    use std::sync::Arc;
    let resolver = &CatalogTypeLibResolver;
    let values = module("Values", sym::ModuleKind::Procedural, VALUES);
    let counter = module("Counter", sym::ModuleKind::Class, COUNTER);
    let library =
        Module::load_project(&project("Lib", vec![values.clone(), counter]), resolver).unwrap();
    let image = library.to_image().unwrap();
    let extra = Module::load("Other", "Public Sub Idle()\nEnd Sub\n")
        .unwrap()
        .to_image()
        .unwrap();
    let app = using(vec![
        values,
        module("Counter", sym::ModuleKind::Class, COUNTER_DECLARED),
    ]);
    let linked = Module::load_project_with_compiled_references(
        &app,
        &[&extra, &image],
        resolver,
        Mode::Native,
    )
    .unwrap();
    let keep = |name: &str| name == "Counter.Add";
    let bytes = library.stored_code("Lib", &keep).unwrap();
    assert_eq!(bytes, linked.stored_code("Lib", &keep).unwrap());
    assert!(
        linked
            .clone()
            .with_stored_code(Arc::from(&bytes[..bytes.len() - 1]))
            .is_err()
    );
    let bytes: Arc<[u8]> = bytes.into();
    let linked = linked.with_stored_code(bytes.clone()).unwrap();
    assert!(linked.clone().with_stored_code(bytes).is_err());
    for backend in [Backend::Interpreter, Backend::Jit] {
        let session = linked.clone().into_session(backend).unwrap();
        assert!(session.jit_made().is_empty());
        let total = session.procedures().find(|p| p.name == "Total").unwrap();
        let bound = session.bind_procedure(total).unwrap();
        for _ in 0..2 {
            assert_eq!(
                session.call_bound(&bound, &[], u64::MAX).unwrap(),
                calcvba_runtime::Variant::from_i32(207)
            );
        }
        let made = session.jit_made();
        if backend == Backend::Interpreter {
            assert!(made.is_empty());
        } else {
            assert!(
                made.iter().any(|m| m.stored
                    && m.project == "Lib"
                    && m.procedure == "Counter.Add"
                    && m.form == "ordinary"),
                "{made:?}"
            );
            assert!(
                made.iter()
                    .any(|m| !m.stored && m.procedure == "Values.Extra"),
                "{made:?}"
            );
            assert!(made.iter().all(|m| m.project != "HostProject"));
        }
    }
}

// Code is stored for x86-64 alone.
#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn stored_code_checks_the_image_and_runs_in_a_project_with_typed_entries() {
    let source = "Public Function Product(ByVal X As Double) As Double\n Product = X * X + 0.25\nEnd Function\n";
    let module = Module::load("Numbers", source).unwrap();
    let bytes = module.stored_code("HostProject", &|_| true).unwrap();
    let different = Module::load("Numbers", &source.replace("0.25", "0.5")).unwrap();
    let Err(error) = different.with_stored_code(bytes.clone().into()) else {
        panic!("accepted another image");
    };
    assert!(error.to_string().contains("image"), "{error}");
    let session = module
        .with_stored_code(bytes.into())
        .unwrap()
        .into_session(Backend::Jit)
        .unwrap();
    let bound = session
        .bind_procedure(session.procedures().next().unwrap())
        .unwrap();
    assert_eq!(
        session
            .call_bound(&bound, &[calcvba_runtime::Variant::from_f64(1.5)], u64::MAX)
            .unwrap(),
        calcvba_runtime::Variant::from_f64(2.5)
    );
    assert!(
        session
            .jit_made()
            .iter()
            .any(|m| m.stored && m.procedure == "Numbers.Product")
    );
}
