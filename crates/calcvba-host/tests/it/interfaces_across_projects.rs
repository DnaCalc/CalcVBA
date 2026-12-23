//! An interface of a library, implemented by the project that uses the library.
use calcvba_host::{Backend, Module};
use calcvba_symbol::{CatalogTypeLibResolver, manifest as sym};

const SHAPE: &str = "Public Function Area(Optional ByVal Times As Long = 1) As Long
    Area = 1000
End Function
Public Property Get Size() As Long
End Property
Public Property Let Size(ByVal Value As Long)
End Property
Public Property Get Inner() As IShape
End Property
Public Property Set Inner(ByVal Value As IShape)
End Property
";
/// Implemented in the library itself.
const DOT: &str = "Implements IShape
Private Function IShape_Area(Optional ByVal Times As Long = 1) As Long
    IShape_Area = 1
End Function
Private Property Get IShape_Size() As Long
End Property
Private Property Let IShape_Size(ByVal Value As Long)
End Property
Private Property Get IShape_Inner() As IShape
End Property
Private Property Set IShape_Inner(ByVal Value As IShape)
End Property
";
/// Implemented by the application; its own public members have other answers.
const SQUARE: &str = "Implements IShape
Private mSize As Long, mInner As IShape
Public Function Area() As Long
    Area = -1
End Function
Private Function IShape_Area(Optional ByVal Times As Long = 1) As Long
    IShape_Area = mSize * mSize * Times
End Function
Private Property Get IShape_Size() As Long
    IShape_Size = mSize
End Property
Private Property Let IShape_Size(ByVal Value As Long)
    mSize = Value
End Property
Private Property Get IShape_Inner() As IShape
    Set IShape_Inner = mInner
End Property
Private Property Set IShape_Inner(ByVal Value As IShape)
    Set mInner = Value
End Property
";
const TAKER: &str = "Public Function Take(ByVal S As IShape) As Long
    Dim All As New Collection, T As IShape
    S.Size = 3
    Set S.Inner = S
    All.Add S.Inner
    Set T = All.Item(1)
    Take = T.Area(Times:=2) + T.Inner.Size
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

/// What `Total` returns on each engine, or its error number.
fn totals(library: &[sym::ModuleUnit], body: &str) -> Vec<Result<i32, String>> {
    let main = format!("Public Function Total() As Long\n{body}\nEnd Function\n");
    let mut app = project(
        "App",
        vec![
            module("Main", sym::ModuleKind::Procedural, &main),
            module("Square", sym::ModuleKind::Class, SQUARE),
        ],
    );
    app.references = vec![sym::ProjectReference::Project {
        referenced_project_name: "Lib".into(),
    }];
    app.reference_projects = vec![sym::ReferencedProjectManifest {
        project_name: "Lib".into(),
        project_kind: sym::ProjectKind::Library,
        modules: library.to_vec(),
        conditional_constants: Default::default(),
        conditional_compilation_target: None,
    }];
    let loaded = Module::load_project_graph(
        &[project("Lib", library.to_vec()), app],
        &CatalogTypeLibResolver,
    )
    .unwrap();
    let mut backends = vec![Backend::Interpreter];
    if calcvba_host::jit_available() {
        backends.push(Backend::Jit);
    }
    let run = |backend| {
        let session = loaded.clone().into_session(backend).unwrap();
        let total = session.procedures().find(|p| p.name == "Total").unwrap();
        let bound = session.bind_procedure(total).unwrap();
        match session.call_bound(&bound, &[], u64::MAX) {
            Ok(value) => Ok(value.as_i32().unwrap()),
            Err(error) => Err(format!("{error:?}")),
        }
    };
    backends.into_iter().map(run).collect()
}

/// The library, with and without a class of its own that implements the interface.
fn libraries() -> [Vec<sym::ModuleUnit>; 2] {
    let class = |name, source| module(name, sym::ModuleKind::Class, source);
    let alone = vec![class("IShape", SHAPE), class("Taker", TAKER)];
    let mut with_dot = alone.clone();
    with_dot.push(class("Dot", DOT));
    [alone, with_dot]
}

fn expect(body: &str, total: i32) {
    for library in libraries() {
        for answer in totals(&library, body) {
            assert_eq!(answer, Ok(total), "{body}");
        }
    }
}

#[test]
fn the_library_calls_a_class_of_the_application_through_its_interface() {
    expect(
        "Dim T As New Taker, Q As New Square\nTotal = T.Take(Q) + T.Take(New Square)",
        2 * (18 + 3),
    );
}

#[test]
fn the_application_calls_its_class_through_the_library_interface() {
    expect(
        "Dim S As Lib.IShape, Q As New Square
        Set S = Q
        S.Size = 4
        Set S.Inner = S
        Total = S.Area(2) + S.Inner.Inner.Size + Q.Area",
        32 + 4 - 1,
    );
}

#[test]
fn the_interface_class_itself_keeps_its_own_code() {
    expect("Dim S As New IShape\nTotal = S.Area", 1000);
}

#[test]
fn a_late_bound_call_does_not_reach_the_private_procedures() {
    for library in libraries() {
        for answer in totals(
            &library,
            "Dim O As Object\nSet O = New Square\nTotal = O.IShape_Area",
        ) {
            assert!(answer.unwrap_err().contains("438"));
        }
    }
}
