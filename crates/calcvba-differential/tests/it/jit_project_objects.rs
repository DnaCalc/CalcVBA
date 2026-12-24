use std::collections::BTreeMap;

use calcvba_differential::{Canon, Executor, RunOutcome, canon, run_modules, run_project_closure};
use calcvba_runtime::Variant;
use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, ProjectReference,
    ReferencedProjectManifest, SymbolProjectManifest,
};

fn module(name: &str, kind: ModuleKind, src: &str) -> ModuleUnit {
    ModuleUnit {
        module_name: name.to_string(),
        module_kind: kind,
        attributes: ModuleAttributes::named(name),
        source: src.to_string(),
    }
}

fn proc_module(name: &str, src: &str) -> ModuleUnit {
    module(name, Procedural, src)
}

fn predeclared_class_module(name: &str, src: &str) -> ModuleUnit {
    let mut module = module(name, Class, src);
    module.attributes.vb_predeclared_id = true;
    module.attributes.vb_exposed = true;
    module.attributes.vb_creatable = true;
    module
}

fn exposed_class_module(name: &str, src: &str) -> ModuleUnit {
    let mut module = module(name, Class, src);
    module.attributes.vb_exposed = true;
    module.attributes.vb_creatable = true;
    module
}

fn project(modules: Vec<ModuleUnit>) -> SymbolProjectManifest {
    SymbolProjectManifest {
        project_name: "VBAProject".to_string(),
        project_kind: ProjectKind::Source,
        modules,
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: BTreeMap::new(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

fn referenced(project_name: &str, modules: Vec<ModuleUnit>) -> ReferencedProjectManifest {
    ReferencedProjectManifest {
        conditional_constants: Default::default(),
        project_name: project_name.to_string(),
        conditional_compilation_target: None,
        project_kind: ProjectKind::Library,
        modules,
    }
}

fn project_with_refs(
    name: &str,
    modules: Vec<ModuleUnit>,
    refs: Vec<ReferencedProjectManifest>,
) -> SymbolProjectManifest {
    let references = refs
        .iter()
        .map(|reference| ProjectReference::Project {
            referenced_project_name: reference.project_name.clone(),
        })
        .collect();
    SymbolProjectManifest {
        project_name: name.to_string(),
        project_kind: ProjectKind::Source,
        modules,
        references,
        reference_projects: refs,
        conditional_constants: BTreeMap::new(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

fn library_project(reference: &ReferencedProjectManifest) -> SymbolProjectManifest {
    SymbolProjectManifest {
        project_name: reference.project_name.clone(),
        project_kind: ProjectKind::Library,
        modules: reference.modules.clone(),
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: BTreeMap::new(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

fn assert_completed_with_i32(label: &str, outcome: RunOutcome, expected: i32) {
    assert!(
        outcome.unsupported.is_none(),
        "{label} should execute the project-object oracle case: {outcome:?}"
    );
    assert!(
        outcome
            .handle_balance
            .is_some_and(calcvba_runtime::HandleBalance::is_zero),
        "{label} handle imbalance: {:?}",
        outcome.handle_balance
    );
    assert_eq!(
        outcome
            .result
            .unwrap_or_else(|err| panic!("{label} should complete: {err}"))
            .first(),
        Some(&canon(&Variant::from_i32(expected)))
    );
}

fn assert_completed_prefix_i32(label: &str, outcome: RunOutcome, expected: &[i32]) {
    assert!(
        outcome.unsupported.is_none(),
        "{label} should execute the project-object oracle case: {outcome:?}"
    );
    assert!(
        outcome
            .handle_balance
            .is_some_and(calcvba_runtime::HandleBalance::is_zero),
        "{label} handle imbalance: {:?}",
        outcome.handle_balance
    );
    let values = outcome
        .result
        .unwrap_or_else(|err| panic!("{label} should complete: {err}"));
    for (index, expected) in expected.iter().enumerate() {
        assert_eq!(
            values.get(index),
            Some(&canon(&Variant::from_i32(*expected))),
            "{label} snapshot mismatch at index {index}: {values:?}"
        );
    }
}

#[test]
fn object_and_variant_global_inspection_preserves_project_identity() {
    let modules = [
        (
            "Main",
            Procedural,
            r#"
Public r As Long
Private kept As Object
Private boxed As Variant
Sub Main()
    Dim ownObject As Object
    Set kept = New Widget
    Set ownObject = kept
    Set boxed = kept
    If TypeName(kept) = "Widget" Then r = r + 1
    If TypeName(ownObject) = "Widget" Then r = r + 2
    If TypeName(boxed) = "Widget" Then r = r + 4
    If IsObject(kept) And IsObject(ownObject) And IsObject(boxed) Then r = r + 8
    If kept Is ownObject Then r = r + 16
    If IsArray(boxed) = False Then r = r + 32
    Set kept = Nothing
    If TypeName(kept) = "Nothing" Then r = r + 64
    If IsObject(kept) Then r = r + 128
    Set ownObject = Nothing
    Set boxed = Nothing
End Sub
"#,
        ),
        ("Widget", Class, "' object with no default member\n"),
    ];
    for executor in [Executor::Vm3, Executor::Jit] {
        assert_completed_with_i32(
            "Object and global Variant inspection",
            run_modules(executor, &modules, "VBAProject"),
            255,
        );
    }
}

#[test]
fn jit_project_class_new_property_get_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim w As Widget\n  Set w = New Widget\n  r = w.Value\nEnd Sub\n",
        ),
        (
            "Widget",
            Class,
            "Private m As Long\nPrivate Sub Class_Initialize()\n  m = 42\nEnd Sub\nPublic Property Get Value() As Long\n  Value = m\nEnd Property\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 42);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 42);
}

#[test]
fn jit_project_typed_local_is_nothing_matches_vm3_without_construction() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim w As Widget\n  If w Is Nothing Then\n    r = 11\n  Else\n    r = 13\n  End If\nEnd Sub\n",
        ),
        ("Widget", Class, "' project class marker\n"),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 11);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 11);
}

#[test]
fn jit_project_dim_as_new_is_nothing_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nPublic initCount As Long\nSub Main()\n  Dim w As New Widget\n  If w Is Nothing Then\n    r = 41\n  Else\n    r = 43 + initCount\n  End If\nEnd Sub\n",
        ),
        (
            "Widget",
            Class,
            "Private Sub Class_Initialize()\n  Main.initCount = Main.initCount + 1\nEnd Sub\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 44);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 44);
}

#[test]
fn jit_project_dim_as_new_set_nothing_before_access_is_lazy_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nPublic initCount As Long\nSub Main()\n  Dim c As New Counter\n  Set c = Nothing\n  r = initCount\nEnd Sub\n",
        ),
        (
            "Counter",
            Class,
            "Private Sub Class_Initialize()\n  Main.initCount = Main.initCount + 1\nEnd Sub\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 0);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 0);
}

#[test]
fn jit_project_dim_as_new_reinstantiates_after_set_nothing_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nPublic initCount As Long\nSub Main()\n  Dim c As New Counter\n  If c Is Nothing Then r = r + 100\n  Set c = Nothing\n  If c Is Nothing Then r = r + 1000\n  r = r + initCount\nEnd Sub\n",
        ),
        (
            "Counter",
            Class,
            "Private Sub Class_Initialize()\n  Main.initCount = Main.initCount + 1\nEnd Sub\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 2);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 2);
}

#[test]
fn jit_project_field_as_new_reinstantiates_after_set_nothing_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nPublic initCount As Long\nSub Main()\n  Dim h As Holder\n  Set h = New Holder\n  h.Touch\n  h.Clear\n  h.Touch\n  r = r + initCount\nEnd Sub\n",
        ),
        (
            "Holder",
            Class,
            "Private child As New Counter\nPublic Sub Touch()\n  If child Is Nothing Then\n    Main.r = Main.r + 100\n  Else\n    Main.r = Main.r + 1\n  End If\nEnd Sub\nPublic Sub Clear()\n  Set child = Nothing\nEnd Sub\n",
        ),
        (
            "Counter",
            Class,
            "Private Sub Class_Initialize()\n  Main.initCount = Main.initCount + 1\nEnd Sub\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 4);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 4);
}

#[test]
fn jit_project_typed_null_set_assignment_matches_vm3_without_construction() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim a As Widget\n  Dim b As Widget\n  Set b = a\n  If b Is Nothing Then\n    r = 21\n  Else\n    r = 22\n  End If\n  Set b = Nothing\n  If Not (b Is Nothing) Then\n    r = 23\n  End If\nEnd Sub\n",
        ),
        ("Widget", Class, "' project class marker\n"),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 21);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 21);
}

#[test]
fn jit_project_live_object_identity_and_set_assignment_match_vm3() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim a As Widget\n  Dim b As Widget\n  Dim o As Object\n  Dim v As Variant\n  Set a = New Widget\n  Set b = a\n  Set o = b\n  Set v = o\n  If a Is b Then r = r + 1\n  If b Is o Then r = r + 10\n  If o Is v Then r = r + 100\n  Set b = Nothing\n  If a Is Nothing Then r = r + 1000\n  If b Is Nothing Then r = r + 10000\nEnd Sub\n",
        ),
        ("Widget", Class, "' project class marker\n"),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 10111);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 10111);
}

#[test]
fn jit_set_object_from_scalar_raises_object_required_without_vm_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  On Error Resume Next\n  Dim o As Object\n  Set o = 1\n  r = Err.Number\nEnd Sub\n",
        ),
        ("Widget", Class, "' project class marker\n"),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 424);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 424);
}

#[test]
fn jit_let_object_from_nothing_raises_object_variable_not_set_without_vm_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  On Error Resume Next\n  Dim o As Object\n  o = Nothing\n  r = Err.Number\nEnd Sub\n",
        ),
        ("Widget", Class, "' project class marker\n"),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 91);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 91);
}

#[test]
fn jit_is_operator_variant_scalars_raise_object_required_without_vm_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  On Error Resume Next\n  Dim a As Variant\n  Dim b As Variant\n  Dim c As Boolean\n  a = 1\n  b = 2\n  c = (a Is b)\n  r = Err.Number\nEnd Sub\n",
        ),
        ("Widget", Class, "' project class marker\n"),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 424);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 424);
}

#[test]
fn jit_project_member_dispatch_on_unset_object_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  On Error Resume Next\n  Dim w As Widget\n  r = w.Value\n  r = Err.Number\nEnd Sub\n",
        ),
        (
            "Widget",
            Class,
            "Public Property Get Value() As Long\n  Value = 5\nEnd Property\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 91);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 91);
}

#[test]
fn jit_project_method_named_dispatch_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim w As Widget\n  Set w = New Widget\n  r = w.Pick(second:=20, first:=10)\nEnd Sub\n",
        ),
        (
            "Widget",
            Class,
            "Public Function Pick(ByVal first As Long, ByVal second As Long) As Long\n  Pick = first\nEnd Function\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 10);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 10);
}

#[test]
fn jit_project_untyped_variant_named_method_dispatch_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim c\n  Set c = New Calc\n  r = c.Add(2, 3)\nEnd Sub\n",
        ),
        (
            "Calc",
            Class,
            "Public Function Add(ByVal a As Long, ByVal b As Long) As Long\n  Add = a + b\nEnd Function\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 5);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 5);
}

#[test]
fn jit_project_object_named_method_dispatch_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim c As Object\n  Set c = New Calc\n  r = c.Add(4, 6)\nEnd Sub\n",
        ),
        (
            "Calc",
            Class,
            "Public Function Add(ByVal a As Long, ByVal b As Long) As Long\n  Add = a + b\nEnd Function\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 10);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 10);
}

#[test]
fn jit_call_by_name_project_method_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim c As Object\n  Set c = New Calc\n  r = CallByName(c, \"Add\", vbMethod, 7, 8)\nEnd Sub\n",
        ),
        (
            "Calc",
            Class,
            "Public Function Add(ByVal a As Long, ByVal b As Long) As Long\n  Add = a + b\nEnd Function\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 15);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 15);
}

#[test]
fn jit_call_by_name_project_property_get_let_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim c As Object\n  Set c = New Calc\n  CallByName c, \"Value\", vbLet, 42\n  r = CallByName(c, \"Value\", vbGet)\nEnd Sub\n",
        ),
        (
            "Calc",
            Class,
            "Private m As Long\nPublic Property Get Value() As Long\n  Value = m\nEnd Property\nPublic Property Let Value(ByVal v As Long)\n  m = v\nEnd Property\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 42);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 42);
}

#[test]
fn jit_call_by_name_invalid_calltype_raises_error_438_without_fallback() {
    // P_CallByName.18 records error 438 for this call in Excel.
    let modules = [(
        "Main",
        Procedural,
        "Public r As Long\nSub Main()\n  On Error Resume Next\n  Dim c As Collection\n  Set c = New Collection\n  r = CallByName(c, \"Count\", 99)\n  r = Err.Number\nEnd Sub\n",
    )];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 438);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 438);
}

#[test]
fn jit_project_method_optional_dispatch_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim w As Widget\n  Set w = New Widget\n  r = w.DefaultBonus()\nEnd Sub\n",
        ),
        (
            "Widget",
            Class,
            "Public Function DefaultBonus(Optional ByVal bonus As Long = 5) As Long\n  DefaultBonus = bonus\nEnd Function\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 5);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 5);
}

#[test]
fn jit_project_method_paramarray_dispatch_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim w As Widget\n  Set w = New Widget\n  r = w.Second(4, 9)\nEnd Sub\n",
        ),
        (
            "Widget",
            Class,
            "Public Function Second(ParamArray xs() As Variant) As Long\n  Second = xs(1)\nEnd Function\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 9);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 9);
}

#[test]
fn jit_project_method_byref_alias_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim w As Widget\n  Dim n As Long\n  Set w = New Widget\n  n = 4\n  w.Bump n\n  r = n\nEnd Sub\n",
        ),
        (
            "Widget",
            Class,
            "Public Sub Bump(ByRef value As Long)\n  value = value + 3\nEnd Sub\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 7);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 7);
}

#[test]
fn jit_project_indexed_property_get_let_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim w As Widget\n  Set w = New Widget\n  w.Value(3) = 10\n  r = w.Value(2)\nEnd Sub\n",
        ),
        (
            "Widget",
            Class,
            "Private m As Long\nPublic Property Get Value(ByVal i As Long) As Long\n  Value = m\nEnd Property\nPublic Property Let Value(ByVal i As Long, ByVal v As Long)\n  m = i\nEnd Property\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 3);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 3);
}

#[test]
fn jit_project_property_set_dispatch_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim b As Box\n  Dim t As Thing\n  Dim got As Thing\n  Set b = New Box\n  Set t = New Thing\n  Set b.Item(3) = t\n  Set got = b.Item(2)\n  r = got.GetVal()\nEnd Sub\n",
        ),
        (
            "Box",
            Class,
            "Private stored As Thing\nPublic Property Get Item(ByVal i As Long) As Thing\n  Set Item = stored\nEnd Property\nPublic Property Set Item(ByVal i As Long, ByVal v As Thing)\n  Set stored = v\nEnd Property\n",
        ),
        (
            "Thing",
            Class,
            "Public Function GetVal() As Long\n  GetVal = 23\nEnd Function\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 23);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 23);
}

#[test]
fn jit_project_object_default_member_get_let_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim o As Object\n  Set o = New Widget\n  o(i := 3) = 10\n  r = o(i := 2)\nEnd Sub\n",
        ),
        (
            "Widget",
            Class,
            "Private m As Long\nPublic Property Get Value(ByVal i As Long) As Long\n  Value = m\nEnd Property\nAttribute Value.VB_UserMemId = 0\nPublic Property Let Value(ByVal i As Long, ByVal v As Long)\n  m = i\nEnd Property\nAttribute Value.VB_UserMemId = 0\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 3);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 3);
}

#[test]
fn untyped_project_default_arithmetic_preserves_identity_and_caller_frame() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\nDim x As Variant\nSet x = New Widget\nr = Plus(x)\nEnd Sub\nFunction Plus(x) As Long\nDim saved As Object\nSet saved=x\nPlus=x+1\nIf Not IsObject(x) Then Err.Raise 13\nIf Not (saved Is x) Then Err.Raise 13\nEnd Function\n",
        ),
        (
            "Widget",
            Class,
            "Public Property Get Value() As Long\nValue=41\nEnd Property\nAttribute Value.VB_UserMemId = 0\n",
        ),
    ];
    for executor in [Executor::Vm3, Executor::Jit] {
        assert_completed_with_i32(
            // VBE7 answers `x + 1` over a VBA class object in a Variant with the object's
            // default member (41), the addition dropped (object-operators probes).
            "project default arithmetic",
            run_modules(executor, &modules, "VBAProject"),
            41,
        );
    }
}

#[test]
fn cyclic_project_default_arithmetic_reports_standard_error() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public result As String\nSub Main()\nDim x As Variant, n As Long\nSet x = New Widget\nOn Error Resume Next\nn = x + 1\nresult = Err.Number & \"|\" & Err.Description\nEnd Sub\n",
        ),
        (
            "Widget",
            Class,
            "Public Property Get Value() As Variant\nSet Value = Me\nEnd Property\nAttribute Value.VB_UserMemId = 0\n",
        ),
    ];
    for executor in [Executor::Jit, Executor::Vm3] {
        let outcome = run_modules(executor, &modules, "VBAProject");
        assert!(outcome.unsupported.is_none(), "{executor:?}: {outcome:?}");
        assert_eq!(
            outcome.result.unwrap().first(),
            Some(&Canon::Str("28|Out of stack space".into())),
            "{executor:?}",
        );
    }
}

/// What a recursion through late-bound calls took of the native stack is free again after it.
#[test]
fn the_stack_is_free_again_after_a_late_bound_recursion_used_it_up() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public result As String\n\
             Function Direct(ByVal n As Long) As Long\n\
             If n > 0 Then Direct = Direct(n - 1) + 1\n\
             End Function\n\
             Sub Main()\n\
             Dim o As Object, i As Long\n\
             Set o = New Widget\n\
             On Error Resume Next\n\
             For i = 1 To 3\n\
             o.Down o\n\
             result = result & Err.Number & \"|\"\n\
             Err.Clear\n\
             result = result & Direct(1500) & \"|\" & Err.Number & \"|\"\n\
             Next\n\
             End Sub\n",
        ),
        (
            "Widget",
            Class,
            "Public Sub Down(ByVal o As Object)\no.Down o\nEnd Sub\n",
        ),
    ];
    for executor in [Executor::Jit, Executor::Vm3] {
        let outcome = run_modules(executor, &modules, "VBAProject");
        assert!(outcome.unsupported.is_none(), "{executor:?}: {outcome:?}");
        assert_eq!(
            outcome.result.unwrap().first(),
            Some(&Canon::Str("28|1500|0|".repeat(3))),
            "{executor:?}",
        );
    }
}

#[test]
fn jit_project_variant_default_member_get_let_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim v As Variant\n  Set v = New Widget\n  v(4) = 10\n  r = v(1)\nEnd Sub\n",
        ),
        (
            "Widget",
            Class,
            "Private m As Long\nPublic Property Get Value(ByVal i As Long) As Long\n  Value = m\nEnd Property\nAttribute Value.VB_UserMemId = 0\nPublic Property Let Value(ByVal i As Long, ByVal v As Long)\n  m = i\nEnd Property\nAttribute Value.VB_UserMemId = 0\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 4);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 4);
}

#[test]
fn jit_project_variant_default_member_property_set_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim v As Variant\n  Dim t As Thing\n  Dim got As Thing\n  Set v = New Box\n  Set t = New Thing\n  Set v(3) = t\n  Set got = v(2)\n  r = got.GetVal()\nEnd Sub\n",
        ),
        (
            "Box",
            Class,
            "Private stored As Thing\nPublic Property Get Item(ByVal i As Long) As Thing\n  Set Item = stored\nEnd Property\nAttribute Item.VB_UserMemId = 0\nPublic Property Set Item(ByVal i As Long, ByVal v As Thing)\n  Set stored = v\nEnd Property\nAttribute Item.VB_UserMemId = 0\n",
        ),
        (
            "Thing",
            Class,
            "Public Function GetVal() As Long\n  GetVal = 31\nEnd Function\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 31);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 31);
}

#[test]
fn jit_project_object_default_member_property_set_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim b As Object\n  Dim t As Thing\n  Dim got As Thing\n  Set b = New Box\n  Set t = New Thing\n  Set b(3) = t\n  Set got = b(2)\n  r = got.GetVal()\nEnd Sub\n",
        ),
        (
            "Box",
            Class,
            "Private stored As Thing\nPublic Property Get Item(ByVal i As Long) As Thing\n  Set Item = stored\nEnd Property\nAttribute Item.VB_UserMemId = 0\nPublic Property Set Item(ByVal i As Long, ByVal v As Thing)\n  Set stored = v\nEnd Property\nAttribute Item.VB_UserMemId = 0\n",
        ),
        (
            "Thing",
            Class,
            "Public Function GetVal() As Long\n  GetVal = 29\nEnd Function\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 29);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 29);
}

#[test]
fn jit_project_typeof_unset_object_raises_91_as_vm3_does() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  On Error Resume Next\n  Dim w As Widget\n  Dim b As Boolean\n  b = TypeOf w Is Widget\n  If Err.Number = 91 Then r = 91\nEnd Sub\n",
        ),
        ("Widget", Class, "' project class marker\n"),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 91);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 91);
}

#[test]
fn jit_project_typeof_live_object_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim w As Widget\n  Set w = New Widget\n  If TypeOf w Is Widget Then\n    r = 7\n  Else\n    r = 3\n  End If\nEnd Sub\n",
        ),
        ("Widget", Class, "' project class marker\n"),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 7);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 7);
}

#[test]
fn jit_project_typeof_nothing_raises_91_as_vm3_does() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  On Error Resume Next\n  Dim b As Boolean\n  b = TypeOf Nothing Is Widget\n  If Err.Number = 91 Then r = 91\nEnd Sub\n",
        ),
        ("Widget", Class, "' project class marker\n"),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 91);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 91);
}

/// MS-VBAL 5.6.7: a `TypeOf...Is` whose value is of none of the named types is False. A Variant
/// holding a number or text raises nothing.
#[test]
fn typeof_a_variant_holding_no_object_is_false_on_both_backends() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim v As Variant\n  For Each v In Array(5, 2.5, True, \"text\", #1/2/2000#, Array(1))\n    If TypeOf v Is Widget Or TypeOf v Is Object Then r = r + 100\n    r = r + 1\n  Next\nEnd Sub\n",
        ),
        ("Widget", Class, "' project class marker\n"),
    ];
    assert_completed_with_i32("VM3", run_modules(Executor::Vm3, &modules, "VBAProject"), 6);
    assert_completed_with_i32("JIT", run_modules(Executor::Jit, &modules, "VBAProject"), 6);
}

/// A type whose library was not found when the project compiled: the object's own class answers,
/// on both engines. The JIT used to refuse the whole project.
#[test]
fn typeof_a_type_of_an_absent_library_asks_the_object_on_both_backends() {
    let modules = [(
        "Main",
        Procedural,
        "Public r As Long\nSub Main()\n  Dim o As Object, n As Object\n  Set o = CreateObject(\"Scripting.Dictionary\")\n  If TypeOf o Is Absent.Thing Then r = r + 100\n  If TypeOf o Is Absent.Dictionary Then r = r + 10\n  On Error Resume Next\n  If TypeOf n Is Absent.Thing Then r = r + 1000\n  If Err.Number = 91 Then r = r + 1\nEnd Sub\n",
    )];
    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    println!("{vm3:?}\n{jit:?}");
    assert_eq!(format!("{vm3:?}"), format!("{jit:?}"));
}

#[test]
fn jit_project_typename_unset_object_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim w As Widget\n  If TypeName(w) = \"Nothing\" Then\n    r = 31\n  Else\n    r = 37\n  End If\nEnd Sub\n",
        ),
        ("Widget", Class, "' project class marker\n"),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 31);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 31);
}

#[test]
fn jit_project_typename_live_object_matches_vm3_without_fallback() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nSub Main()\n  Dim w As Widget\n  Set w = New Widget\n  If TypeName(w) = \"Widget\" Then\n    r = 37\n  Else\n    r = 31\n  End If\nEnd Sub\n",
        ),
        ("Widget", Class, "' project class marker\n"),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_with_i32("VM3", vm3, 37);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_with_i32("JIT", jit, 37);
}

#[test]
fn jit_predeclared_default_instance_matches_vm3_without_fallback() {
    let app = project(vec![
        proc_module(
            "Main",
            "Public r As Variant\nPublic initCount As Long\nSub Main()\n  r = Counter.Id\n  r = Counter.Id\nEnd Sub\n",
        ),
        predeclared_class_module(
            "Counter",
            "Private n As Long\nPrivate Sub Class_Initialize()\n  Main.initCount = Main.initCount + 1\n  n = Main.initCount\nEnd Sub\nPublic Property Get Id() As Long\n  Id = n\nEnd Property\n",
        ),
    ]);

    let vm3 = run_project_closure(Executor::Vm3, std::slice::from_ref(&app));
    assert_completed_prefix_i32("VM3", vm3, &[1, 1]);

    let jit = run_project_closure(Executor::Jit, &[app]);
    assert_completed_prefix_i32("JIT", jit, &[1, 1]);
}

#[test]
fn jit_predeclared_statement_method_uses_default_instance_without_fallback() {
    let app = project(vec![
        proc_module(
            "Main",
            "Public r As Variant\nPublic initCount As Long\nPublic called As Long\nSub Main()\n  Counter.Bump\n  Counter.Bump\n  r = Counter.Id\nEnd Sub\n",
        ),
        predeclared_class_module(
            "Counter",
            "Private n As Long\nPrivate Sub Class_Initialize()\n  Main.initCount = Main.initCount + 1\n  n = Main.initCount\nEnd Sub\nPublic Sub Bump()\n  Main.called = Main.called + 10\nEnd Sub\nPublic Property Get Id() As Long\n  Id = n\nEnd Property\n",
        ),
    ]);

    let vm3 = run_project_closure(Executor::Vm3, std::slice::from_ref(&app));
    assert_completed_prefix_i32("VM3", vm3, &[1, 1, 20]);

    let jit = run_project_closure(Executor::Jit, &[app]);
    assert_completed_prefix_i32("JIT", jit, &[1, 1, 20]);
}

#[test]
fn jit_predeclared_set_nothing_resets_default_instance_without_fallback() {
    let app = project(vec![
        proc_module(
            "Main",
            "Public r As Variant\nPublic initCount As Long\nSub Main()\n  Dim beforeId As Variant\n  beforeId = Counter.Id\n  Set Counter = Nothing\n  r = Counter.Id\nEnd Sub\n",
        ),
        predeclared_class_module(
            "Counter",
            "Private n As Long\nPrivate Sub Class_Initialize()\n  Main.initCount = Main.initCount + 1\n  n = Main.initCount\nEnd Sub\nPublic Property Get Id() As Long\n  Id = n\nEnd Property\n",
        ),
    ]);

    let vm3 = run_project_closure(Executor::Vm3, std::slice::from_ref(&app));
    assert_completed_prefix_i32("VM3", vm3, &[2, 2]);

    let jit = run_project_closure(Executor::Jit, &[app]);
    assert_completed_prefix_i32("JIT", jit, &[2, 2]);
}

#[test]
fn jit_predeclared_set_new_replaces_default_without_fallback() {
    let app = project(vec![
        proc_module(
            "Main",
            "Public r As Variant\nPublic initCount As Long\nSub Main()\n  Dim beforeId As Variant\n  beforeId = Counter.Id\n  Set Counter = New Counter\n  r = Counter.Id\nEnd Sub\n",
        ),
        predeclared_class_module(
            "Counter",
            "Private n As Long\nPrivate Sub Class_Initialize()\n  Main.initCount = Main.initCount + 1\n  n = Main.initCount\nEnd Sub\nPublic Property Get Id() As Long\n  Id = n\nEnd Property\n",
        ),
    ]);

    let vm3 = run_project_closure(Executor::Vm3, std::slice::from_ref(&app));
    assert_completed_prefix_i32("VM3", vm3, &[2, 2]);

    let jit = run_project_closure(Executor::Jit, &[app]);
    assert_completed_prefix_i32("JIT", jit, &[2, 2]);
}

#[test]
fn jit_predeclared_held_reference_survives_reset_without_fallback() {
    let app = project(vec![
        proc_module(
            "Main",
            "Public r As Variant\nPublic afterReset As Variant\nPublic initCount As Long\nSub Main()\n  Dim oldDefault As Counter\n  Set oldDefault = Counter\n  Set Counter = Nothing\n  r = oldDefault.Id\n  afterReset = Counter.Id\nEnd Sub\n",
        ),
        predeclared_class_module(
            "Counter",
            "Private n As Long\nPrivate Sub Class_Initialize()\n  Main.initCount = Main.initCount + 1\n  n = Main.initCount\nEnd Sub\nPublic Property Get Id() As Long\n  Id = n\nEnd Property\n",
        ),
    ]);

    let vm3 = run_project_closure(Executor::Vm3, std::slice::from_ref(&app));
    assert_completed_prefix_i32("VM3", vm3, &[1, 2, 2]);

    let jit = run_project_closure(Executor::Jit, &[app]);
    assert_completed_prefix_i32("JIT", jit, &[1, 2, 2]);
}

#[test]
fn jit_predeclared_failed_initialize_clears_slot_for_retry_without_fallback() {
    let app = project(vec![
        proc_module(
            "Main",
            "Public r As Variant\nPublic initCount As Long\nPublic firstErr As Long\nPublic failOnce As Boolean\nSub Main()\n  failOnce = True\n  On Error Resume Next\n  Dim firstId As Variant\n  firstId = Counter.Id\n  firstErr = Err.Number\n  Err.Clear\n  r = Counter.Id\nEnd Sub\n",
        ),
        predeclared_class_module(
            "Counter",
            "Private n As Long\nPrivate Sub Class_Initialize()\n  Main.initCount = Main.initCount + 1\n  If Main.failOnce Then\n    Main.failOnce = False\n    Err.Raise 5\n  End If\n  n = Main.initCount\nEnd Sub\nPublic Property Get Id() As Long\n  Id = n\nEnd Property\n",
        ),
    ]);

    let vm3 = run_project_closure(Executor::Vm3, std::slice::from_ref(&app));
    assert_completed_prefix_i32("VM3", vm3, &[2, 2, 5]);

    let jit = run_project_closure(Executor::Jit, &[app]);
    assert_completed_prefix_i32("JIT", jit, &[2, 2, 5]);
}

#[test]
fn jit_project_set_nothing_runs_class_terminate_before_next_statement() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nPublic initCount As Long\nPublic termCount As Long\nSub Main()\n  Dim w As Widget\n  Set w = New Widget\n  Set w = Nothing\n  r = termCount\nEnd Sub\n",
        ),
        (
            "Widget",
            Class,
            "Private Sub Class_Initialize()\n  Main.initCount = Main.initCount + 1\nEnd Sub\nPrivate Sub Class_Terminate()\n  Main.termCount = Main.termCount + 1\n  Err.Raise 77\nEnd Sub\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_prefix_i32("VM3", vm3, &[1, 1, 1]);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_prefix_i32("JIT", jit, &[1, 1, 1]);
}

#[test]
fn jit_project_local_object_terminates_after_callee_exit_before_caller_statement() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nPublic initCount As Long\nPublic termCount As Long\nSub Main()\n  MakeWidget\n  r = termCount\nEnd Sub\nSub MakeWidget()\n  Dim w As Widget\n  Set w = New Widget\nEnd Sub\n",
        ),
        (
            "Widget",
            Class,
            "Private Sub Class_Initialize()\n  Main.initCount = Main.initCount + 1\nEnd Sub\nPrivate Sub Class_Terminate()\n  Main.termCount = Main.termCount + 1\n  Err.Raise 77\nEnd Sub\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_prefix_i32("VM3", vm3, &[1, 1, 1]);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_prefix_i32("JIT", jit, &[1, 1, 1]);
}

#[test]
fn jit_project_initialize_failure_skips_terminate_and_retries() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nPublic initCount As Long\nPublic termCount As Long\nPublic firstErr As Long\nPublic failOnce As Boolean\nSub Main()\n  failOnce = True\n  On Error Resume Next\n  Dim w As Widget\n  Set w = New Widget\n  firstErr = Err.Number\n  Err.Clear\n  Set w = New Widget\n  Set w = Nothing\n  r = termCount\nEnd Sub\n",
        ),
        (
            "Widget",
            Class,
            "Private Sub Class_Initialize()\n  Main.initCount = Main.initCount + 1\n  If Main.failOnce Then\n    Main.failOnce = False\n    Err.Raise 5\n  End If\nEnd Sub\nPrivate Sub Class_Terminate()\n  Main.termCount = Main.termCount + 1\n  Err.Raise 77\nEnd Sub\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_prefix_i32("VM3", vm3, &[1, 2, 1, 5]);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_prefix_i32("JIT", jit, &[1, 2, 1, 5]);
}

#[test]
fn jit_project_class_terminate_field_release_cascades_to_child() {
    let modules = [
        (
            "Main",
            Procedural,
            "Public r As Long\nPublic ownerInit As Long\nPublic ownerTerm As Long\nPublic childInit As Long\nPublic childTerm As Long\nSub Main()\n  Dim o As Owner\n  Set o = New Owner\n  Set o = Nothing\n  r = childTerm\nEnd Sub\n",
        ),
        (
            "Owner",
            Class,
            "Private child As Child\nPrivate Sub Class_Initialize()\n  Main.ownerInit = Main.ownerInit + 1\n  Set child = New Child\nEnd Sub\nPrivate Sub Class_Terminate()\n  Main.ownerTerm = Main.ownerTerm + 1\nEnd Sub\n",
        ),
        (
            "Child",
            Class,
            "Private Sub Class_Initialize()\n  Main.childInit = Main.childInit + 1\nEnd Sub\nPrivate Sub Class_Terminate()\n  Main.childTerm = Main.childTerm + 1\n  Err.Raise 88\nEnd Sub\n",
        ),
    ];

    let vm3 = run_modules(Executor::Vm3, &modules, "VBAProject");
    assert_completed_prefix_i32("VM3", vm3, &[1, 1, 1, 1, 1]);

    let jit = run_modules(Executor::Jit, &modules, "VBAProject");
    assert_completed_prefix_i32("JIT", jit, &[1, 1, 1, 1, 1]);
}

#[test]
fn jit_referenced_project_new_class_property_call_matches_vm3_without_fallback() {
    let lib = referenced(
        "Lib",
        vec![exposed_class_module(
            "Widget",
            "Private m As Long\nPrivate Sub Class_Initialize()\n  m = 42\nEnd Sub\nPublic Property Get Value() As Long\n  Value = m\nEnd Property\n",
        )],
    );
    let app = project_with_refs(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\nPublic nameLen As Long\nPublic isWidget As Long\nSub Main()\n  Dim w As Lib.Widget\n  Dim b As Lib.Widget\n  Set w = New Lib.Widget\n  Set b = w\n  r = b.Value\n  nameLen = Len(TypeName(b))\n  If TypeOf b Is Lib.Widget Then\n    isWidget = 1\n  Else\n    isWidget = 2\n  End If\nEnd Sub\n",
        )],
        vec![lib.clone()],
    );
    let lib_project = library_project(&lib);

    let vm3 = run_project_closure(Executor::Vm3, &[lib_project.clone(), app.clone()]);
    assert_completed_prefix_i32("VM3", vm3, &[42, 6, 1]);

    let jit = run_project_closure(Executor::Jit, &[lib_project, app]);
    assert_completed_prefix_i32("JIT", jit, &[42, 6, 1]);
}

#[test]
fn jit_referenced_project_predeclared_singleton_matches_vm3_without_fallback() {
    let lib = referenced(
        "Lib",
        vec![predeclared_class_module(
            "Host",
            "Private m As Long\nPrivate Sub Class_Initialize()\n  m = 17\nEnd Sub\nPublic Sub Bump()\n  m = 18\nEnd Sub\nPublic Property Get Value() As Long\n  Value = m\nEnd Property\n",
        )],
    );
    let app = project_with_refs(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\nSub Main()\n  Host.Bump\n  r = Host.Value\nEnd Sub\n",
        )],
        vec![lib.clone()],
    );
    let lib_project = library_project(&lib);

    let vm3 = run_project_closure(Executor::Vm3, &[lib_project.clone(), app.clone()]);
    assert_completed_with_i32("VM3", vm3, 18);

    let jit = run_project_closure(Executor::Jit, &[lib_project, app]);
    assert_completed_with_i32("JIT", jit, 18);
}

#[test]
fn jit_referenced_project_incompatible_assignment_diagnostic_matches_vm3_without_fallback() {
    let lib = referenced(
        "Lib",
        vec![
            exposed_class_module(
                "Alpha",
                "Public Property Get Value() As Long\n  Value = 1\nEnd Property\n",
            ),
            exposed_class_module(
                "Beta",
                "Public Property Get Value() As Long\n  Value = 2\nEnd Property\n",
            ),
        ],
    );
    let app = project_with_refs(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\nPublic okErr As Long\nSub Main()\n  Dim a As Lib.Alpha\n  Dim b As Lib.Beta\n  Set b = New Lib.Beta\n  On Error Resume Next\n  Set a = b\n  r = Err.Number\n  Err.Clear\n  Set a = New Lib.Alpha\n  okErr = Err.Number\n  On Error GoTo 0\nEnd Sub\n",
        )],
        vec![lib.clone()],
    );
    let lib_project = library_project(&lib);

    let vm3 = run_project_closure(Executor::Vm3, &[lib_project.clone(), app.clone()]);
    assert_completed_prefix_i32("VM3", vm3, &[13, 0]);

    let jit = run_project_closure(Executor::Jit, &[lib_project, app]);
    assert_completed_prefix_i32("JIT", jit, &[13, 0]);
}

#[test]
fn getter_result_keeps_the_last_reference_and_its_events_alive() {
    let modules = [
        (
            "Main",
            Procedural,
            r#"
Public score As Long
Public finished As Long
Sub Main()
    Dim box As Holder, child As Listener, sender As Bell, i As Long
    Set box = New Holder
    Set sender = New Bell
    Set child = New Listener
    child.Wire sender
    box.Save child
    Set child = Nothing
    For i = 1 To 3
        Set child = box.Item
        If box.Title = "label" And box.Data() = 12 Then score = score + 1
    Next
    box.Save Nothing
    Set box = Nothing
    sender.Ring
    score = score + 100 * finished
    Set child = Nothing
    sender.Ring
    score = score + 10 * finished
    On Error Resume Next
    Set child = box.Item
    score = score + Err.Number
End Sub
"#,
        ),
        (
            "Holder",
            Class,
            r#"
Private saved As Listener
Private caption As String
Private number As Variant
Public Sub Save(ByVal value As Listener)
    Set saved = value
    caption = "label"
    number = 12
End Sub
Public Property Get Item() As Listener
    Set Item = saved
End Property
Public Property Get Title() As String
    Title = caption
End Property
Public Function Data() As Variant
    Data = number
End Function
"#,
        ),
        (
            "Bell",
            Class,
            "Public Event Rang()\nPublic Sub Ring()\n RaiseEvent Rang\nEnd Sub\n",
        ),
        (
            "Listener",
            Class,
            r#"
Private WithEvents source As Bell
Public Sub Wire(ByVal sender As Bell)
    Set source = sender
End Sub
Private Sub source_Rang()
    score = score + 1000
End Sub
Private Sub Class_Terminate()
    finished = finished + 1
End Sub
"#,
        ),
    ];
    for engine in [Executor::Vm3, Executor::Jit] {
        assert_completed_prefix_i32(
            "getter lifetime",
            run_modules(engine, &modules, "VBAProject"),
            &[1104, 1],
        );
    }
}

#[test]
fn getter_calls_charge_the_same_blocks_across_a_budget_boundary() {
    use calcvba_host::{Backend, Module, ProcedureKind};
    let manifest = project(vec![
        proc_module(
            "Entry",
            r#"
Public Function Work() As Long
    Dim x As New Label, i As Long
    For i = 1 To 80
        Work = Work + Len(x.Title)
    Next
End Function
"#,
        ),
        module(
            "Label",
            Class,
            r#"
Private text As String
Private Sub Class_Initialize()
    text = "abc"
End Sub
Public Property Get Title() As String
    Title = text
End Property
"#,
        ),
    ]);
    let module = Module::load_project(&manifest, &calcvba_symbol::CatalogTypeLibResolver).unwrap();
    let [vm3, jit] = [Backend::Interpreter, Backend::Jit].map(|backend| {
        let session = module.prepare(backend).unwrap();
        let work = session
            .bind("Entry", "Work", ProcedureKind::Function)
            .unwrap();
        let (mut short, mut enough) = (0, 10000);
        while enough - short > 1 {
            let budget = (short + enough) / 2;
            match session.call_bound(&work, &[], budget) {
                Ok(answer) => {
                    assert_eq!(answer.as_i32(), Some(240));
                    enough = budget;
                }
                Err(_) => short = budget,
            }
        }
        assert!(enough < 10000);
        enough
    });
    assert_eq!(vm3, jit);
}

#[test]
fn getter_dispatch_tracks_the_implementing_class() {
    let modules = [
        (
            "Main",
            Procedural,
            r#"
Public score As Long
Public finished As Long
Sub Main()
    Dim i As Long, item As Named
    For i = 1 To 4
        If i Mod 2 = 1 Then Set item = New ShortName Else Set item = New LongName
        score = score * 10 + Len(item.Title)
    Next
    Set item = Nothing
End Sub
"#,
        ),
        (
            "Named",
            Class,
            "Public Property Get Title() As String\nEnd Property\n",
        ),
        (
            "ShortName",
            Class,
            r#"
Implements Named
Private text As String
Private Sub Class_Initialize()
    text = "a"
End Sub
Private Property Get Named_Title() As String
    Named_Title = text
End Property
Private Sub Class_Terminate()
    finished = finished + 1
End Sub
"#,
        ),
        (
            "LongName",
            Class,
            r#"
Implements Named
Private other As Long
Private text As String
Private Sub Class_Initialize()
    text = "xyz"
End Sub
Private Property Get Named_Title() As String
    Named_Title = text
End Property
Private Sub Class_Terminate()
    finished = finished + 1
End Sub
"#,
        ),
    ];
    for engine in [Executor::Vm3, Executor::Jit] {
        assert_completed_prefix_i32(
            "interface getter",
            run_modules(engine, &modules, "VBAProject"),
            &[1313, 4],
        );
    }
}

#[test]
fn getter_in_a_library_returns_its_own_field() {
    let library = referenced(
        "Lib",
        vec![
            exposed_class_module(
                "Widget",
                r#"
Private text As String
Private Sub Class_Initialize()
    text = "library"
End Sub
Public Property Get Title() As String
    Title = text
End Property
Private Sub Class_Terminate()
    Counts.finished = Counts.finished + 1
End Sub
"#,
            ),
            proc_module(
                "Counts",
                "Public finished As Long\nPublic Function Ends() As Long\n Ends = finished\nEnd Function\n",
            ),
        ],
    );
    let app = project_with_refs(
        "App",
        vec![proc_module(
            "Main",
            r#"
Public score As Long
Sub Main()
    Dim w As Lib.Widget, i As Long
    Set w = New Lib.Widget
    For i = 1 To 3
        score = score + Len(w.Title)
    Next
    Set w = Nothing
    score = score + 100 * Lib.Counts.Ends()
End Sub
"#,
        )],
        vec![library.clone()],
    );
    let projects = [library_project(&library), app];
    for engine in [Executor::Vm3, Executor::Jit] {
        assert_completed_with_i32(
            "library getter",
            run_project_closure(engine, &projects),
            121,
        );
    }
}

#[test]
fn typed_set_checks_each_source_class_at_a_shared_site() {
    let modules = [
        (
            "Main",
            Procedural,
            r#"
Public score As Long
Public finished As Long
Private Sub TrySet(ByVal item As Object)
    Dim cell As Widget
    On Error Resume Next
    Err.Clear
    Set cell = item
    If Err.Number = 13 Then score = score + 10
    If Not cell Is Nothing Then score = score + 1
End Sub
Sub Main()
    Dim i As Long
    For i = 1 To 3
        TrySet New Widget
        TrySet New Other
        TrySet Nothing
    Next
End Sub
"#,
        ),
        (
            "Widget",
            Class,
            "Private Sub Class_Terminate()\n finished = finished + 1\nEnd Sub\n",
        ),
        (
            "Other",
            Class,
            "Private Sub Class_Terminate()\n finished = finished + 10\nEnd Sub\n",
        ),
    ];
    for engine in [Executor::Vm3, Executor::Jit] {
        assert_completed_prefix_i32(
            "typed Set",
            run_modules(engine, &modules, "VBAProject"),
            &[33, 33],
        );
    }
}

#[test]
fn frame_exit_counts_both_variant_and_typed_references_to_one_listener() {
    let modules = [
        (
            "Main",
            Procedural,
            r#"
Public score As Long
Public finished As Long
Private Sub Listen(ByVal sender As Bell)
    Dim value As Listener, twice As Variant, caption As String, i As Long
    Set value = New Listener
    value.Wire sender
    Set twice = value
    For i = 1 To 3
        caption = caption & i
    Next
    sender.Ring
End Sub
Sub Main()
    Dim sender As New Bell
    Listen sender
    score = score + finished * 10
    sender.Ring
End Sub
"#,
        ),
        (
            "Bell",
            Class,
            "Public Event Rang()\nPublic Sub Ring()\n RaiseEvent Rang\nEnd Sub\n",
        ),
        (
            "Listener",
            Class,
            r#"
Private WithEvents source As Bell
Public Sub Wire(ByVal sender As Bell)
    Set source = sender
End Sub
Private Sub source_Rang()
    score = score + 1
End Sub
Private Sub Class_Terminate()
    finished = finished + 1
End Sub
"#,
        ),
    ];
    for engine in [Executor::Vm3, Executor::Jit] {
        assert_completed_prefix_i32(
            "WithEvents frame exit",
            run_modules(engine, &modules, "VBAProject"),
            &[11, 1],
        );
    }
}

#[test]
fn interface_getters_can_return_different_constants() {
    let modules = [
        (
            "Main",
            Procedural,
            r#"
Public score As Long
Public finished As Long
Sub Main()
    Dim x As Flag, i As Long
    For i = 1 To 4
        If i Mod 2 = 1 Then Set x = New OnFlag Else Set x = New OffFlag
        If x.Active Then score = score + x.Weight()
    Next
    Set x = Nothing
End Sub
"#,
        ),
        (
            "Flag",
            Class,
            "Public Property Get Active() As Boolean\nEnd Property\nPublic Function Weight() As Long\nEnd Function\n",
        ),
        (
            "OnFlag",
            Class,
            r#"
Implements Flag
Private Property Get Flag_Active() As Boolean
    Flag_Active = True
End Property
Private Function Flag_Weight() As Long
    Flag_Weight = 70000
End Function
Private Sub Class_Terminate()
    finished = finished + 1
End Sub
"#,
        ),
        (
            "OffFlag",
            Class,
            r#"
Implements Flag
Private Property Get Flag_Active() As Boolean
    Flag_Active = False
End Property
Private Function Flag_Weight() As Long
    Flag_Weight = 80000
End Function
Private Sub Class_Terminate()
    finished = finished + 10
End Sub
"#,
        ),
    ];
    for engine in [Executor::Vm3, Executor::Jit] {
        assert_completed_prefix_i32(
            "interface constants",
            run_modules(engine, &modules, "VBAProject"),
            &[140000, 22],
        );
    }
}

#[test]
fn object_array_receiver_survives_replacement_during_a_call() {
    let modules = [
        (
            "Main",
            Procedural,
            r#"
Public score As Long
Public finished As Long
Public items(-2 To 0, 3 To 4) As Widget
Sub Main()
    Dim i As Long
    On Error Resume Next
    For i = -2 To 0
        Set items(i, 4) = New Widget
        score = score + items(i, 4).Remove(i)
        score = score + finished
        Err.Clear
        score = score + items(i, 4).Remove(i)
        score = score + Err.Number
    Next
    Err.Clear
    score = score + items(1, 4).Remove(1)
    score = score + Err.Number
End Sub
"#,
        ),
        (
            "Widget",
            Class,
            r#"
Public Function Remove(ByVal at As Long) As Long
    Set items(at, 4) = Nothing
    Remove = 100 * finished
End Function
Private Sub Class_Terminate()
    finished = finished + 1
End Sub
"#,
        ),
    ];
    for engine in [Executor::Vm3, Executor::Jit] {
        assert_completed_prefix_i32(
            "array receiver",
            run_modules(engine, &modules, "VBAProject"),
            &[588, 3],
        );
    }
}

/// The same getter can return different classes, or Nothing. A failed Set leaves
/// the old destination alive until the next successful assignment.
#[test]
fn typed_set_from_a_getter_keeps_the_old_value_on_mismatch() {
    let modules = [
        (
            "Main",
            Procedural,
            r#"
Public score As Long
Public finished As Long
Sub Main()
    Dim h As New Holder, item As Widget, i As Long, attempt As Long
    On Error Resume Next
    For i = 1 To 6
        If i Mod 3 = 1 Then
            Set h.saved = New Widget
        ElseIf i Mod 3 = 2 Then
            Set h.saved = New Other
        Else
            Set h.saved = Nothing
        End If
        For attempt = 1 To 2
            Err.Clear
            Set item = h.Child
            If (Err.Number = 13) <> (i Mod 3 = 2) Then score = -10000
        Next
        If Err.Number = 13 Then score = score + 10
        If Not item Is Nothing Then score = score + 1
        score = score + 100 * finished
    Next
End Sub
"#,
        ),
        (
            "Holder",
            Class,
            r#"
Public saved As Object
Public Property Get Child() As Object
    Set Child = saved
End Property
"#,
        ),
        (
            "Widget",
            Class,
            "Private Sub Class_Terminate()\n finished = finished + 1\nEnd Sub\n",
        ),
        (
            "Other",
            Class,
            "Private Sub Class_Terminate()\n finished = finished + 10\nEnd Sub\n",
        ),
    ];
    for engine in [Executor::Vm3, Executor::Jit] {
        assert_completed_prefix_i32(
            "typed Set from getter",
            run_modules(engine, &modules, "VBAProject"),
            &[5524, 22],
        );
    }
}
