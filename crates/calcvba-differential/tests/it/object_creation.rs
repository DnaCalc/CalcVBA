use calcvba_differential::{Canon, Executor, run};

#[test]
fn computed_dictionary_creation_uses_fresh_initialized_objects_on_both_backends() {
    let source = r#"
Option Explicit
Public result As String
Sub Main()
    Dim class As String, server As String, path As String
    Dim o As Object, other As Object, v As Variant, number As Long
    class = "Scripting." & "Dictionary"
    Set o = CreateObject(class, server)
    o.Add "a", 7
    Set other = GetObject(path, class)
    result = TypeName(o) & ";" & VarType(o) & ";" & o("a") & ";" & other.Count & ";" & (o Is other)
    v = class
    Set other = CreateObject(Class:=v)
    result = result & ";" & other.Count & ";" & (o Is other)
    On Error Resume Next
    number = 123
    Set other = CreateObject(number)
    result = result & ";" & Err.Number
    Err.Clear
    Set other = GetObject()
    result = result & ";" & Err.Number
End Sub
"#;
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run(executor, source);
        assert!(
            outcome.unsupported.is_none(),
            "{executor:?}: {:?}",
            outcome.unsupported
        );
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?}: {e}"));
        assert!(
            values.contains(&Canon::Str("Dictionary;9;7;0;False;0;False;429;13".into())),
            "{executor:?}: {values:?}"
        );
    }
}

/// Excel 16.0.20625 (dc-8bgdx): the empty name and this computer's create the object; another
/// computer, or "localhost", fails. Both texts end in a line break.
#[test]
fn create_object_takes_only_this_computer_as_its_server() {
    let source = r#"
Option Explicit
Public result As String
Private Function Made(ByVal server As Variant) As String
    Dim o As Object
    On Error Resume Next
    Set o = CreateObject("Scripting.Dictionary", server)
    Made = TypeName(o) & Err.Number & Err.Description & ";"
End Function
Sub Main()
    result = Made("") & Made(vbNullString) & Made(Environ("COMPUTERNAME"))
    result = result & Made("localhost") & Made("no-such-computer") & Made(5)
End Sub
"#;
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run(executor, source);
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?}: {e}"));
        let away = "Nothing-2147023174The RPC server is unavailable.\r\n;";
        assert!(
            values.contains(&Canon::Str(format!(
                "Dictionary0;Dictionary0;Dictionary0;Nothing-2147221164Class not registered\r\n;{away}{away}"
            ))),
            "{executor:?}: {values:?}"
        );
    }
}

#[test]
fn project_creation_functions_shadow_library_names_even_for_dictionary_literals() {
    let source = r#"
Option Explicit
Public result As String
Private Function CreateObject(ByVal Class As Variant) As Long
    CreateObject = 41
End Function
Private Function GetObject(ByVal PathName As Variant, ByVal Class As Variant) As Long
    GetObject = 42
End Function
Sub Main()
    result = CreateObject("Scripting.Dictionary") & "," & GetObject("", "Scripting.Dictionary")
End Sub
"#;
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run(executor, source);
        assert!(
            outcome.unsupported.is_none(),
            "{executor:?}: {:?}",
            outcome.unsupported
        );
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?}: {e}"));
        assert!(
            values.contains(&Canon::Str("41,42".into())),
            "{executor:?}: {values:?}"
        );
    }
}

#[test]
fn a_public_project_factory_shadows_only_unqualified_library_calls() {
    use calcvba_differential::run_modules;
    use calcvba_symbol::manifest::ModuleKind::Procedural;
    let main = r#"
Public result As String
Sub Main()
    result = CreateObject("Scripting.Dictionary") & "," & TypeName(VBA.CreateObject("Scripting.Dictionary"))
End Sub
"#;
    let factory = r#"
Public Function CreateObject(ByVal Class As Variant) As Long
    CreateObject = 41
End Function
"#;
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run_modules(
            executor,
            &[("Main", Procedural, main), ("Factory", Procedural, factory)],
            "Main",
        );
        assert!(
            outcome.unsupported.is_none(),
            "{executor:?}: {:?}",
            outcome.unsupported
        );
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?}: {e}"));
        assert!(
            values.contains(&Canon::Str("41,Dictionary".into())),
            "{executor:?}: {values:?}"
        );
    }
}

#[test]
fn creation_functions_run_as_statements() {
    let source = r#"
Option Explicit
Public result As String
Sub Main()
    Dim class As String
    class = "Scripting." & "Dictionary"
    CreateObject class
    CreateObject "Scripting.Dictionary"
    GetObject "", class
    On Error Resume Next
    CreateObject "No.Such"
    result = CStr(Err.Number <> 0)
    Err.Clear
    GetObject , "No.Such"
    result = result & "," & (Err.Number <> 0)
End Sub
"#;
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run(executor, source);
        assert!(
            outcome.unsupported.is_none(),
            "{executor:?}: {:?}",
            outcome.unsupported
        );
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?}: {e}"));
        assert!(
            values.contains(&Canon::Str("True,True".into())),
            "{executor:?}: {values:?}"
        );
    }
}
