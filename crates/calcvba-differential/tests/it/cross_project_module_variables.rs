//! A referenced project's `Public` standard-module variables are the variables themselves in
//! the referencing project (dc-jz14k.15; the Public statement: available to all procedures in
//! all modules in all applications unless Option Private Module is in effect). Read, written
//! (Let and Set), passed ByRef, element-assigned (fixed and dynamic arrays) and `As New`, under VM3 and the JIT alike.

use std::collections::BTreeMap;

use calcvba_differential::{Canon, Executor, run_project_closure};
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, ProjectReference,
    ReferencedProjectManifest, SymbolProjectManifest,
};

const LIB: &str = "Public libCount As Long\n\
Public libName As String\n\
Public libSlots(1 To 3) As Long\n\
Public libList() As Long\n\
Public libItems As Collection\n\
Public libAuto As New Collection\n\
Public Function LibState() As String\n\
    LibState = libCount & \"|\" & libName & \"|\" & libSlots(2) & \",\" & libSlots(3) & \"|\" & UBound(libList) & \":\" & libList(1) & \"|\" & libItems.Count & \"|\" & libAuto.Count\n\
End Function\n\
Public Sub BumpLib()\n\
    libCount = libCount + 100\n\
End Sub\n\
Public Sub SizeList(ByVal n As Long)\n\
    ReDim libList(1 To n)\n\
End Sub\n";

const MAIN: &str = "Option Explicit\n\
Public result As String\n\
Private Sub AddTen(ByRef n As Long)\n\
    n = n + 10\n\
End Sub\n\
Private Sub Rename(ByRef s As String)\n\
    s = s & \"!\"\n\
End Sub\n\
Sub Main()\n\
    libCount = 1\n\
    LibMod.libCount = LibMod.libCount + 2\n\
    Lib.LibMod.libCount = Lib.LibMod.libCount + 4\n\
    AddTen libCount\n\
    BumpLib\n\
    libName = \"lib\"\n\
    Rename LibMod.libName\n\
    libSlots(2) = 7\n\
    AddTen libSlots(3)\n\
    SizeList 4\n\
    libList(1) = 9\n\
    Set libItems = New Collection\n\
    libItems.Add 1\n\
    libAuto.Add \"a\"\n\
    libAuto.Add \"b\"\n\
    result = libCount & \"/\" & TypeName(libCount) & \"/\" & TypeName(libName) & \"/\" & LibState()\n\
End Sub\n";

fn module(name: &str, source: &str) -> ModuleUnit {
    ModuleUnit {
        module_name: name.to_string(),
        module_kind: ModuleKind::Procedural,
        attributes: ModuleAttributes::named(name),
        source: source.to_string(),
    }
}

fn manifest(
    name: &str,
    modules: Vec<ModuleUnit>,
    reference_projects: Vec<ReferencedProjectManifest>,
) -> SymbolProjectManifest {
    let references = reference_projects
        .iter()
        .map(|r| ProjectReference::Project {
            referenced_project_name: r.project_name.clone(),
        })
        .collect();
    SymbolProjectManifest {
        project_name: name.to_string(),
        project_kind: ProjectKind::Source,
        modules,
        references,
        reference_projects,
        conditional_constants: BTreeMap::new(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

fn closure() -> [SymbolProjectManifest; 2] {
    let lib = manifest("Lib", vec![module("LibMod", LIB)], Vec::new());
    let app = manifest(
        "App",
        vec![module("Main", MAIN)],
        vec![ReferencedProjectManifest {
            conditional_constants: Default::default(),
            project_name: "Lib".to_string(),
            conditional_compilation_target: None,
            project_kind: ProjectKind::Library,
            modules: vec![module("LibMod", LIB)],
        }],
    );
    [lib, app]
}

#[test]
fn referenced_module_variables_are_shared_under_vm3_and_the_jit() {
    let expected = Canon::Str("117/Long/String/117|lib!|7,10|4:9|1|2".into());
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run_project_closure(executor, &closure());
        assert!(
            outcome.unsupported.is_none(),
            "{executor:?} declined: {outcome:?}"
        );
        assert!(!outcome.raised, "{executor:?}: {outcome:?}");
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?} failed: {e}"));
        assert_eq!(values.first(), Some(&expected), "{executor:?}: {values:?}");
        assert!(
            outcome
                .handle_balance
                .is_none_or(calcvba_runtime::HandleBalance::is_zero),
            "{executor:?}: handle imbalance {:?}",
            outcome.handle_balance
        );
    }
}

/// `As New` of a type outside the project, the VBA library's Collection and a referenced
/// project's class, in a class field and in a variable.
#[test]
fn a_class_field_as_new_of_an_outside_type_is_made_on_first_use() {
    let class = |name: &str, source: &str| ModuleUnit {
        module_kind: ModuleKind::Class,
        ..module(name, source)
    };
    let counter = || {
        let mut unit = class(
            "Counter",
            "Private n As Long\n\
             Private Sub Class_Initialize()\n    n = 10\nEnd Sub\n\
             Public Function Bump() As Long\n    n = n + 1: Bump = n\nEnd Function\n",
        );
        unit.attributes.vb_exposed = true;
        unit.attributes.vb_creatable = true;
        unit
    };
    let holder = "Private items As New Collection\n\
                  Private far As New Lib.Counter\n\
                  Public Function Use() As String\n\
                      items.Add 1: items.Add 2\n\
                      far.Bump\n\
                      Use = items.Count & \"|\" & far.Bump()\n\
                      Set items = Nothing: Set far = Nothing\n\
                      Use = Use & \"|\" & items.Count & \"|\" & far.Bump()\n\
                  End Function\n";
    let main = "Public result As String\n\
                Sub Main()\n    Dim h As New Holder\n    Dim near As New Lib.Counter\n\
                    result = h.Use() & \"|\" & near.Bump()\nEnd Sub\n";
    let closure = [
        manifest("Lib", vec![counter()], Vec::new()),
        manifest(
            "App",
            vec![module("Main", main), class("Holder", holder)],
            vec![ReferencedProjectManifest {
                conditional_constants: Default::default(),
                project_name: "Lib".to_string(),
                conditional_compilation_target: None,
                project_kind: ProjectKind::Library,
                modules: vec![counter()],
            }],
        ),
    ];
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run_project_closure(executor, &closure);
        assert!(outcome.unsupported.is_none(), "{executor:?}: {outcome:?}");
        let values = outcome
            .result
            .unwrap_or_else(|error| panic!("{executor:?}: {error}"));
        assert!(
            values.contains(&Canon::Str("2|12|0|11|11".into())),
            "{executor:?}: {values:?}"
        );
    }
}
