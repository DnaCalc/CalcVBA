//! Differences between VM3 and the JIT that `source_parity survey` found, and faults both had.
//! Error numbers for Set, For Each and Property Let are Excel 16.0.20625's (2026-12-22).

use calcvba_differential::parity::LinkedProject;
use calcvba_differential::{Canon, Executor, RunOutcome, run_modules, run_with_project};
use calcvba_ir::FuncId;
use calcvba_symbol::CatalogTypeLibResolver;
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, SymbolProjectManifest,
};

fn project(modules: Vec<ModuleUnit>) -> SymbolProjectManifest {
    SymbolProjectManifest {
        project_name: "Survey".into(),
        project_kind: ProjectKind::Source,
        modules,
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

/// Run on both engines, which must agree, and return the one outcome.
fn both(source: &str) -> RunOutcome {
    let [vm3, jit] =
        [Executor::Vm3, Executor::Jit].map(|executor| run_with_project(executor, source, "Survey"));
    assert_eq!(jit.unsupported, None, "{source}");
    assert_eq!(vm3.raised, jit.raised, "{source}");
    assert_eq!(vm3.err, jit.err, "{source}");
    assert_eq!(vm3.result, jit.result, "{source}");
    vm3
}

fn text(outcome: &RunOutcome) -> String {
    match outcome.result.as_ref().map(|values| &values[0]) {
        Ok(Canon::Str(text)) => text.clone(),
        other => panic!("no text: {other:?} {:?}", outcome.err),
    }
}

#[test]
#[cfg(any(
    target_family = "wasm",
    all(target_os = "linux", target_arch = "x86_64")
))]
fn address_of_without_a_callback_contract_raises_error_before_the_native_call() {
    let outcome = both(
        r#"Private Declare PtrSafe Sub Register Lib "missing" (ByVal visit As LongPtr)
Sub Main()
    Register AddressOf Visit
End Sub
Private Sub Visit()
End Sub
"#,
    );
    assert!(outcome.raised);
    assert_eq!(outcome.err.number, 5);
}

#[test]
fn errors_in_different_parts_of_a_large_procedure_unwind_to_the_caller() {
    // Enough straight-line code for the WebAssembly JIT to emit several sets of exits.
    let increments = "n = n + 1\n".repeat(200);
    let outcome = both(&format!(
        r#"Public r As String
Sub Main()
    On Error Resume Next
    Accumulate r, 0
    r = r & Err.Number & ","
    Err.Clear
    Accumulate r, 1
    r = r & Err.Number
End Sub
Private Sub Accumulate(ByRef s As String, ByVal divisor As Long)
    Dim n As Long
    n = 1 \ divisor
    {increments}
    s = s & CStr(n) & ","
    n = 1 \ (divisor - 1)
    {increments}
End Sub
"#
    ));
    assert_eq!(text(&outcome), "11,201,11");
}

#[test]
fn for_each_over_nothing_is_error_424() {
    for declared in ["Object", "Collection", "Variant"] {
        let outcome = both(&format!(
            "Public r As Variant\nSub Main()\nDim o As {declared}, v As Variant\n\
             Set o = Nothing\nFor Each v In o\nNext\nEnd Sub\n"
        ));
        assert_eq!(outcome.err.number, 424, "{declared}");
    }
    let scalar =
        both("Sub Main()\nDim x As Variant, v As Variant\nx = 5\nFor Each v In x\nNext\nEnd Sub\n");
    assert_eq!(scalar.err.number, 13);
}

#[test]
fn a_failed_concatenation_names_the_project_as_source() {
    let outcome = both(
        "Public r As String\nSub Main()\nOn Error Resume Next\nDim v As Variant\n\
         v = Array(1, 2)\nr = v & \"\"\nr = Err.Number & \" \" & Err.Source\nEnd Sub\n",
    );
    assert_eq!(text(&outcome), "13 Survey");
}

/// A standard module `Main` and one class, on both engines.
fn both_with_class(main: &str, class: &str, class_source: &str) -> RunOutcome {
    let modules = [
        ("Main", ModuleKind::Procedural, main),
        (class, ModuleKind::Class, class_source),
    ];
    let [vm3, jit] =
        [Executor::Vm3, Executor::Jit].map(|executor| run_modules(executor, &modules, "Survey"));
    assert_eq!(jit.unsupported, None, "{main}{class_source}");
    assert_eq!(vm3.raised, jit.raised, "{main}{class_source}");
    assert_eq!(vm3.err, jit.err, "{main}{class_source}");
    assert_eq!(vm3.result, jit.result, "{main}{class_source}");
    vm3
}

#[test]
fn class_initialize_reads_an_as_new_field_through_its_own_property() {
    let outcome = both_with_class(
        "Public r As String\nSub Main()\nDim o As K\nSet o = New K\nr = o.Count & \"\"\nEnd Sub\n",
        "K",
        "Private items As New Collection\nPrivate Sub Class_Initialize()\n\
         If Me.Count = 0 Then items.Add 5\nEnd Sub\n\
         Property Get Count() As Long\nCount = items.Count\nEnd Property\n",
    );
    assert_eq!(text(&outcome), "1");
}

#[test]
fn class_initialize_adds_to_an_as_new_field() {
    let outcome = both_with_class(
        "Public r As String\nSub Main()\nDim o As K\nSet o = New K\nr = o.Count & \"\"\nEnd Sub\n",
        "K",
        "Private items As New Collection\nPrivate Sub Class_Initialize()\n\
         Dim i As Long\nFor i = 1 To 3\nitems.Add i\nNext\nEnd Sub\n\
         Property Get Count() As Long\nCount = items.Count\nEnd Property\n",
    );
    assert_eq!(text(&outcome), "3");
}

#[test]
fn class_fields_pass_by_reference_to_typed_parameters() {
    let outcome = both_with_class(
        "Public r As String\nSub Main()\nDim o As New K\nr = o.Run()\nEnd Sub\n",
        "K",
        "Private s As String, n As Long, d As Double, texts() As String, fixed(1 To 3) As Long\n\
         Private Sub Text(x As String, ParamArray rest())\nx = x & \"!\" & (UBound(rest) + 1)\nEnd Sub\n\
         Private Sub Whole(x As Long, ParamArray rest())\nx = x + 7\nEnd Sub\n\
         Private Sub Half(x As Double, ParamArray rest())\nx = x / 2\nEnd Sub\n\
         Private Sub Fill(x() As String)\nReDim Preserve x(1 To 2)\nx(1) = x(1) & \"q\"\nEnd Sub\n\
         Private Sub Same(x() As String, y() As String)\ny(2) = x(1) & \"z\"\nEnd Sub\n\
         Public Function Run() As String\n\
         s = \"a\": n = 5: d = 3: fixed(2) = 40000\n\
         Text s, 1, 2: Text s\nWhole n, 1: Whole fixed(2)\nHalf d\n\
         Fill texts: Fill texts: Same texts, texts: Text texts(1), 1\n\
         Run = s & \" \" & n & \" \" & fixed(2) & \" \" & d & \" \" & Join(texts, \",\")\nEnd Function\n",
    );
    assert_eq!(text(&outcome), "a!2!0 12 40007 1.5 qq!1,qqz");
}

#[test]
fn set_from_a_value_that_is_no_object_is_an_error() {
    // 424 for an object variable; 13 for a Variant one.
    for (declared, number) in [("Object", 424), ("Collection", 424), ("Variant", 13)] {
        for value in ["Empty", "Null", "5", "\"a\""] {
            let outcome = both(&format!(
                "Sub Main()\nDim z As {declared}, v As Variant\nv = {value}\nSet z = v\nEnd Sub\n"
            ));
            assert_eq!(outcome.err.number, number, "{declared} {value}");
        }
    }
    let outcome = both_with_class(
        "Public r As String\nSub Main()\nDim o As New K\nr = o.Run()\nEnd Sub\n",
        "K",
        "Private f As Collection, g As Variant\nPublic Function Run() As String\nDim v As Variant\n\
         On Error Resume Next\nSet f = v\nRun = Err.Number\nErr.Clear\nSet g = v\n\
         Run = Run & \" \" & Err.Number\nEnd Function\n",
    );
    assert_eq!(text(&outcome), "424 13");
}

#[test]
fn class_array_fields_take_any_subscript() {
    let outcome = both_with_class(
        "Public r As String\nSub Main()\nDim o As New K\nr = o.Run()\nEnd Sub\n",
        "K",
        "Private a(1 To 3) As Long, v As Variant, c As Variant\n\
         Public Function Run() As String\nDim i As Variant, d As Double\n\
         i = 2: d = 2.6\na(i) = 5: a(d) = 7: a(\"1\") = 3\n\
         v = Array(10, 11, 12)\nSet c = New Collection\nc.Add \"x\", \"key\"\n\
         Run = a(i) & a(d) & a(\"1\") & v(i) & c(\"key\")\n\
         On Error Resume Next\na(\"no\") = 1\nRun = Run & Err.Number\nEnd Function\n",
    );
    assert_eq!(text(&outcome), "57312x13");
}

#[test]
fn boolean_and_integer_operands_combine_as_integers() {
    let outcome = both(
        "Public r As String\nSub Main()\nDim i As Integer, b As Boolean\ni = 6: b = True\n\
         r = (i And b) & \" \" & (i Or b) & \" \" & (b Xor i) & \" \" & TypeName(i Or b)\nEnd Sub\n",
    );
    assert_eq!(text(&outcome), "6 -1 -7 Integer");
}

#[test]
fn type_of_a_library_type_that_is_not_loaded_is_false() {
    let outcome = both(
        "Public r As String\nSub Main()\nDim o As Object\nSet o = New Collection\n\
         r = (TypeOf o Is MSForms.TextBox) & \"\"\nEnd Sub\n",
    );
    assert_eq!(text(&outcome), "False");
}

#[test]
fn class_fixed_arrays_are_allocated_per_instance() {
    let outcome = both_with_class(
        "Public r As String\nSub Main()\nDim o As New K, p As New K\no.Fill 5\nr = o.Show & p.Show\nEnd Sub\n",
        "K",
        "Private Const Top As Long = 3\nPrivate Type Pair\nleft As Long\nright As String\nEnd Type\n\
         Private a(1 To Top) As Long, s(2) As String, pairs(1) As Pair, n As Long, grid(1, 2) As Double\n\
         Public Sub Fill(ByVal v As Long)\na(2) = v: s(2) = \"s\": pairs(1).left = v: grid(1, 2) = 1.5\n\
         Erase a\na(3) = v\nEnd Sub\n\
         Public Function Show() As String\n\
         Show = LBound(a) & UBound(a) & a(2) & a(3) & s(2) & pairs(1).left & grid(1, 2) & n & \";\"\nEnd Function\n",
    );
    assert_eq!(text(&outcome), "1305s51.50;1300000;");
}

#[test]
fn property_let_passes_an_object_to_a_parameter_that_can_hold_one() {
    let class = "Private n As String\nPublic Property Let Thing(v As Object)\nn = TypeName(v)\nEnd Property\n\
         Public Property Let Coll(ByVal v As Collection)\nn = TypeName(v) & v.Count\nEnd Property\n\
         Public Property Let Any(v As Variant)\nn = TypeName(v)\nEnd Property\n\
         Public Property Get Kind() As String\nKind = n\nEnd Property\n\
         Public Sub Own(ByVal c As Collection)\nThing = c\nn = n & \"!\"\nEnd Sub\n";
    let outcome = both_with_class(
        "Public r As String\nSub Main()\nDim o As New K, c As New Collection\nc.Add 1\n\
         o.Thing = c: r = o.Kind\no.Coll = c: r = r & \",\" & o.Kind\no.Any = c: r = r & \",\" & o.Kind\n\
         o.Own c: r = r & \",\" & o.Kind\nEnd Sub\n",
        "K",
        class,
    );
    assert_eq!(
        text(&outcome),
        "Collection,Collection1,Collection,Collection!"
    );
}

#[test]
fn property_set_to_an_object_parameter_needs_an_object() {
    for value in ["Empty", "Null", "5", "\"a\""] {
        let outcome = both_with_class(
            &format!(
                "Sub Main()\nDim o As New K, v As Variant\nv = {value}\nSet o.Any = v\nSet o.Thing = v\nEnd Sub\n"
            ),
            "K",
            "Public Property Set Thing(v As Object)\nEnd Property\nPublic Property Set Any(v As Variant)\nEnd Property\n",
        );
        assert_eq!(outcome.err.number, 424, "{value}");
    }
}

#[test]
fn a_finished_run_does_not_terminate_its_objects_in_the_next_one() {
    let module = |name: &str, module_kind, source: &str| ModuleUnit {
        module_name: name.into(),
        module_kind,
        attributes: ModuleAttributes::named(name),
        source: source.into(),
    };
    let manifest = project(vec![
        module(
            "Main",
            ModuleKind::Procedural,
            "Public keep As Object\nPublic Sub Start()\nSet keep = New K\nDebug.Print \"start\"\nEnd Sub\n",
        ),
        module(
            "K",
            ModuleKind::Class,
            "Private Sub Class_Terminate()\nDebug.Print \"ended\"\nEnd Sub\n",
        ),
    ]);
    let programs: Vec<_> = calcvba_bind::bind_projects(&[manifest], &CatalogTypeLibResolver)
        .unwrap()
        .iter()
        .map(|program| calcvba_ir::elaborate::elaborate(program).unwrap())
        .collect();
    let start = programs[0]
        .funcs
        .iter()
        .position(|function| function.name.ends_with("Start"))
        .unwrap();
    let project = LinkedProject::compile(&programs).unwrap();
    for _ in 0..2 {
        let comparison = project.compare(FuncId(start), &[], 10_000);
        assert_eq!(
            comparison.differences(),
            Vec::<&str>::new(),
            "{comparison:?}"
        );
        assert_eq!(comparison.vm3.output.len(), 1);
    }
}

#[test]
fn a_scalar_variable_takes_no_subscript() {
    // Excel: "Expected array" (dc-tsz91, P_ImplLocal4), for a declared variable too.
    for declared in ["DefInt A\nSub Main()\n", "Sub Main()\nDim a As Integer\n"] {
        let source = format!("{declared}a = 12\nDebug.Print a(1)\nEnd Sub\n");
        for executor in [Executor::Vm3, Executor::Jit] {
            let outcome = run_with_project(executor, &source, "Survey");
            let refused = outcome
                .unsupported
                .or(outcome.result.err())
                .unwrap_or_default();
            assert!(
                refused.contains("Expected array"),
                "{executor:?} {declared}: {refused}"
            );
        }
    }
}

#[test]
fn a_project_name_can_qualify_a_default_instance() {
    let class = ModuleUnit {
        module_name: "K".into(),
        module_kind: ModuleKind::Class,
        attributes: ModuleAttributes {
            vb_predeclared_id: true,
            ..ModuleAttributes::named("K")
        },
        source:
            "Public n As Long\nPublic Sub Add(Optional ByVal by As Long = 1)\nn = n + by\nEnd Sub\n\
                 Public Property Get Total() As Long\nTotal = n\nEnd Property\n"
                .into(),
    };
    let main = ModuleUnit {
        module_name: "Main".into(),
        module_kind: ModuleKind::Procedural,
        attributes: ModuleAttributes::named("Main"),
        source: "Public r As String\nSub Main()\nSurvey.K.Add\nSurvey.K.Add 4\n\
                 r = Survey.K.Total & K.Total & Survey.K.n\nEnd Sub\n"
            .into(),
    };
    let manifest = project(vec![main, class]);
    let [vm3, jit] = [Executor::Vm3, Executor::Jit]
        .map(|executor| calcvba_differential::run_manifest(executor, &manifest));
    assert_eq!(text(&vm3), "555");
    assert_eq!(vm3.result, jit.result);
}

#[test]
fn an_object_parameter_needs_an_object_in_a_direct_call() {
    for mode in ["ByVal", "ByRef"] {
        let outcome = both(&format!(
            "Sub Main()\nDim v As Variant\nv = 5\nTake (v)\nEnd Sub\n\
             Private Sub Take({mode} o As Object)\nEnd Sub\n"
        ));
        assert_eq!(outcome.err.number, 424, "{mode}");
    }
    let accepted = both(
        "Public r As String\nSub Main()\nDim v As Variant\nSet v = Nothing\nTake v\nTake\n\
         Set v = New Collection\nTake v\nEnd Sub\n\
         Private Sub Take(Optional ByVal o As Object)\nr = r & TypeName(o) & \" \"\nEnd Sub\n",
    );
    assert_eq!(text(&accepted), "Nothing Nothing Collection ");
}

/// `v(2) = 13` on a Variant holding an object runs its default Property Let, here `changes`.
fn both_with_default_property(main: &str, changes: &str) -> RunOutcome {
    let widget = format!(
        "Public Property Let Item(ByVal i As Long, ByVal value As Long)\n    {changes}\n\
         End Property\nAttribute Item.VB_UserMemId = 0\n"
    );
    both_with_class(main, "Widget", &widget)
}

#[test]
fn a_variant_element_write_can_replace_a_byref_records_array() {
    // The record itself cannot be written through a Variant: VBA does not convert a project's
    // own Type, so only the object's code can replace it. The old array has the second element
    // too: a subscript outside the bounds kept in registers reads the descriptor again.
    let outcome = both_with_default_property(
        r#"Public r As String
Private Type Part
    V() As Long
End Type
Private a(1 To 1) As Part
Sub Main()
    ReDim a(1).V(1 To 2)
    a(1).V(1) = 7: a(1).V(2) = 100
    Test a(1), New Widget
End Sub
Private Sub Test(x As Part, ByVal v As Variant)
    Dim i As Long, total As Long
    For i = 1 To 2
        total = total + x.V(i)
        If i = 1 Then v(2) = 13
    Next
    r = CStr(total)
End Sub
Public Sub Replace(ByVal i As Long, ByVal value As Long)
    Dim other As Part
    ReDim other.V(1 To 5)
    other.V(i) = value
    a(1) = other
End Sub
"#,
        "Main.Replace i, value",
    );
    assert_eq!(text(&outcome), "20");
}

#[test]
fn a_variant_element_write_can_resize_a_module_array() {
    let outcome = both_with_default_property(
        r#"Public r As String
Private g() As Long
Sub Main()
    Dim v As Variant, i As Long, total As Long
    Set v = New Widget
    ReDim g(1 To 2)
    g(1) = 7: g(2) = 100
    For i = 1 To 2
        total = total + g(i)
        If i = 1 Then v(2) = 13
    Next
    r = CStr(total)
End Sub
Public Sub Resize(ByVal i As Long, ByVal value As Long)
    ReDim g(1 To 5)
    g(i) = value
End Sub
"#,
        "Main.Resize i, value",
    );
    assert_eq!(text(&outcome), "20");
}
