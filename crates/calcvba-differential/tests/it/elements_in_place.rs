//! An element, a field or a bound that lies deeper than one array or one record is read and
//! written where it is, on both engines, and not through a copy of what holds it. Values,
//! conversions, errors and the order of effects stay those of the plain statement.

use calcvba_differential::{Canon, Executor, canon, run_modules};
use calcvba_hal::adapters::builder::HostBuilder;
use calcvba_host::{Backend, Module, ProcedureKind};
use calcvba_runtime::Variant;
use calcvba_symbol::CatalogTypeLibResolver;
use calcvba_symbol::manifest::{self as sym, ModuleKind};

const TYPES: &str = "Private Type Part\n    V() As Long\n    S() As String\n    X() As Variant\n\
    \x20   F(1 To 3) As Integer\n    N As String\n    B As Byte\n    D As Double\nEnd Type\n\
    Private Type Whole\n    P As Part\n    Q(1 To 2) As Part\n    L As Long\nEnd Type\n\
    Public r As String\nPublic w As String\nPrivate g As Whole\nPrivate ga() As Whole\n\
    Private Sub Note(ByVal v As Variant)\n    r = r & TypeName(v) & \":\" & v & \" \"\nEnd Sub\n\
    Private Sub Fault()\n    r = r & \"E\" & Err.Number & \" \"\n    Err.Clear\nEnd Sub\n\
    Private Function At(ByVal i As Long) As Long\n    w = w & i & \" \"\n    At = i\nEnd Function\n\
    Private Sub Fill(ByRef p As Part, ByVal n As Long)\n    Dim i As Long\n\
    \x20   ReDim p.V(0 To n): ReDim p.S(0 To n): ReDim p.X(0 To n)\n\
    \x20   For i = 0 To n: p.V(i) = i * 10: p.S(i) = \"s\" & i: p.X(i) = i / 4: Next i\nEnd Sub\n";

fn check(classes: &[(&str, &str)], main: &str, expected: &str) {
    let main = format!(
        "{TYPES}{main}Public Function Answer() As String\n    Main\n    Answer = r\nEnd Function\n"
    );
    let mut modules: Vec<_> = classes
        .iter()
        .map(|(name, source)| (*name, ModuleKind::Class, *source))
        .collect();
    modules.push(("Main", ModuleKind::Procedural, &main));
    in_a_host(&modules, expected);
    let expected: Canon = canon(&Variant::from_string(expected));
    for engine in [Executor::Vm3, Executor::Jit] {
        let outcome = run_modules(engine, &modules, "Main");
        assert!(outcome.unsupported.is_none(), "{:?}", outcome.unsupported);
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{engine:?} {e} {:?}", outcome.err));
        assert!(
            values.contains(&expected),
            "{engine:?} {values:?} has no {expected:?}\n{main}"
        );
    }
}

/// The same project in a session of a host such as DNA Calc.
fn in_a_host(modules: &[(&str, ModuleKind, &str)], expected: &str) {
    let manifest = sym::SymbolProjectManifest {
        project_name: "Main".into(),
        project_kind: sym::ProjectKind::Source,
        modules: modules
            .iter()
            .map(|(name, kind, source)| sym::ModuleUnit {
                module_name: (*name).into(),
                module_kind: *kind,
                attributes: sym::ModuleAttributes::named(*name),
                source: (*source).into(),
            })
            .collect(),
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    for backend in [Backend::Interpreter, Backend::Jit] {
        let module = Module::load_project(&manifest, &CatalogTypeLibResolver)
            .expect("the project compiles")
            .with_host(HostBuilder::new().build());
        let session = module.prepare(backend).expect("a session");
        let answer = session
            .bind("Main", "Answer", ProcedureKind::Function)
            .expect("Answer");
        let answer = session.call_bound(&answer, &[], 1_000_000).expect("runs");
        assert_eq!(canon(&answer), canon(&Variant::from_string(expected)));
    }
}

#[test]
fn elements_and_fields_of_nested_types_are_converted_and_kept() {
    check(
        &[],
        "Sub Main()\n    Dim a(1 To 2) As Whole, i As Long, k As Integer\n\
         \x20   Fill a(1).P, 3: Fill a(2).Q(2), 4: Fill g.Q(1), 2\n    i = 1: k = 2\n\
         \x20   a(1).P.V(i) = 2.5: Note a(1).P.V(i)\n    a(1).P.V(i + 1) = \"77\": Note a(1).P.V(2)\n\
         \x20   a(k).Q(2).S(k) = 12: Note a(2).Q(k).S(i And 7)\n    Note a(2).Q(2).S(2)\n\
         \x20   a(2).Q(2).X(3) = CDec(5): Note a(2).Q(2).X(3)\n    Note a(2).Q(2).X(1)\n\
         \x20   a(2).Q(1).F(k) = 7: Note a(2).Q(1).F(i * 2)\n    Note a(1).Q(1).F(2)\n\
         \x20   a(2).Q(1).N = \"ab\": Note Len(a(2).Q(1).N)\n    a(2).Q(1).D = 3: Note a(2).Q(1).D\n\
         \x20   g.Q(1).V(2) = g.Q(1).V(2) + 1: Note g.Q(1).V(2)\n    g.Q(i).B = 200: Note g.Q(1).B\n\
         \x20   Note UBound(g.Q(1).V)\n    Note LBound(a(2).Q(2).F)\nEnd Sub\n",
        "Long:2 Long:77 String:s1 String:12 Decimal:5 Double:0.25 Integer:7 Integer:0 Long:2 \
         Double:3 Long:21 Byte:200 Long:2 Long:1 ",
    );
}

#[test]
fn failures_and_effects_keep_their_order() {
    check(
        &[],
        "Sub Main()\n    Dim a() As Whole, i As Long, x As Variant\n    On Error Resume Next\n\
         \x20   i = 1\n    Note UBound(g.P.V): Fault\n    Note UBound(a(1).P.V): Fault\n\
         \x20   Note a(1).P.V(1): Fault\n    a(1).P.V(1) = 3: Fault\n    ReDim a(1 To 2)\n\
         \x20   Note a(1).P.V(1): Fault\n    a(1).P.S(1) = \"x\": Fault\n\
         \x20   Fill a(1).P, 2\n    Note a(1).P.V(3): Fault\n    Note a(3).P.V(1): Fault\n\
         \x20   a(1).P.V(i) = 3000000000#: Fault\n    Note a(1).P.V(1)\n\
         \x20   a(1).P.V(1) = \"x\": Fault\n    a(1).P.F(1) = 40000: Fault\n    a(1).P.B = -1: Fault\n\
         \x20   a(At(1)).P.V(At(2)) = At(5): Fault\n    Note a(At(1)).P.V(At(2))\n\
         \x20   Note UBound(a(At(1)).P.V, At(1))\n    Note UBound(a(1).P.V, 2): Fault\n\
         \x20   Note UBound(a(1).P.V)\n    ReDim Preserve a(1).P.V(0 To 5): Fault\n\
         \x20   Note a(1).P.V(2) + UBound(a(1).P.V)\n    Erase a(1).P.V: Fault\n\
         \x20   Note UBound(a(1).P.V): Fault\n    r = r & \"| \" & w\nEnd Sub\n",
        "E9 E9 E9 E9 E9 E9 E9 E9 E6 Long:10 E13 E6 E6 E0 Long:5 Long:2 E9 Long:2 E0 Long:10 E0 E9 \
         | 5 2 1 1 2 1 1 ",
    );
}

/// `With` finds its record once, with the error of that, and shows what happens to it meanwhile.
#[test]
fn a_with_block_reaches_the_record_itself() {
    check(
        &[],
        "Sub Main()\n    Dim a() As Whole, b As Whole, i As Long\n    On Error Resume Next\n\
         \x20   With a(1)\n        r = \"in\"\n    End With\n    Fault\n    ReDim a(1 To 3)\n\
         \x20   With a(4)\n        r = \"in\"\n    End With\n    Fault\n    i = 2\n    With a(i)\n        i = 3\n\
         \x20       .L = 5: Note a(2).L: a(2).L = 6: Note .L\n        Fill .P, 2\n\
         \x20       With .P\n            .V(1) = 8: .N = \"q\": Note a(2).P.V(1): Note UBound(.S)\n\
         \x20           a(2).P.N = \"z\": Note .N\n        End With\n\
         \x20       With .Q(2)\n            .F(3) = 4: .D = 1.5: Note a(2).Q(2).F(3) + a(2).Q(2).D\n        End With\n\
         \x20       b = a(2): .L = 7: Note b.L\n    End With\n    With b\n        g = b: .L = 1: Note g.L\n\
         \x20       ReDim Preserve .P.V(0 To 9): Note UBound(b.P.V): Note .P.V(1)\n    End With\n\
         \x20   With a(At(1))\n        .L = 3: Note .L\n    End With\n    Note Len(w)\nEnd Sub\n",
        "E9 E9 Long:5 Long:6 Long:8 Long:2 String:z Double:5.5 Long:6 Long:6 Long:9 Long:8 Long:3 Long:2 ",
    );
}

/// What a class passes ByRef is its own array, which stays whole after the call.
#[test]
fn a_class_passes_its_own_array_as_it_is() {
    check(
        &[(
            "Box",
            "Private Type Pair\n    N As String\n    K As Long\nEnd Type\n\
             Private v() As Long\nPrivate s() As String\nPrivate p() As Pair\nPrivate f(1 To 3) As Long\n\
             Private Sub Change(ByRef a() As Long, ByVal i As Long)\n    a(i) = a(i) + 1\nEnd Sub\n\
             Private Sub Grow(ByRef a() As Long)\n    ReDim Preserve a(0 To UBound(a) + 1)\n\
             \x20   a(UBound(a)) = 9\nEnd Sub\n\
             Private Sub Text(ByRef a() As String)\n    a(1) = a(1) & \"x\"\nEnd Sub\n\
             Private Sub Pairs(ByRef a() As Pair)\n    a(1).N = a(1).N & \"y\": a(1).K = a(1).K + 2\nEnd Sub\n\
             Private Sub Own(ByRef a() As Long)\n    v(0) = 50\n    a(0) = a(0) + 1\nEnd Sub\n\
             Private Function Any1(ByRef a As Variant) As String\n    a(0) = a(0) + 1\n\
             \x20   Any1 = TypeName(a) & a(0) & UBound(a)\nEnd Function\n\
             Private Sub Drop(ByRef a() As Long)\n    Erase a\nEnd Sub\n\
             Private Sub Make(ByRef a() As Long)\n    ReDim a(0 To 1)\n    a(1) = 4\nEnd Sub\n\
             Public Function Run() As String\n    ReDim v(0 To 2): ReDim s(0 To 1): ReDim p(0 To 1)\n\
             \x20   Change v, 0: Change v, 0: Change f, 3\n    Grow v: Text s: Text s: Pairs p: Pairs p\n\
             \x20   Run = v(0) & \" \" & UBound(v) & \" \" & v(3) & \" \" & s(1) & \" \" & p(1).N & p(1).K & f(3)\n\
             \x20   Own v: Run = Run & \" \" & v(0) & \" \" & Any1(v) & \" \" & v(0)\n\
             \x20   On Error Resume Next\n    Change v, 9: Run = Run & \" E\" & Err.Number: Err.Clear\n\
             \x20   Drop v: Change v, 0: Run = Run & \" E\" & Err.Number: Err.Clear\n\
             \x20   Make v: Run = Run & \" \" & v(1) & UBound(v)\n    Drop f: Run = Run & \" \" & UBound(f) & f(3)\n\
             End Function\n",
        )],
        "Sub Main()\n    Dim b As New Box\n    r = b.Run\nEnd Sub\n",
        "2 3 9 xx yy41 51 Long()523 52 E9 E9 41 30",
    );
}
