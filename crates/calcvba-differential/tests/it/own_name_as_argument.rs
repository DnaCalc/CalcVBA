//! In a function its own name with arguments is a call of it, also where a ByRef parameter takes
//! the value. VBA-JSON 2.0 writes an object so: `Append text, ToJson(values(key)), ...`.

use calcvba_differential::{Canon, Executor, canon, run};
use calcvba_runtime::Variant;

fn prints(source: &str, expected: &str) {
    for engine in [Executor::Vm3, Executor::Jit] {
        let outcome = run(engine, source);
        assert!(
            outcome.unsupported.is_none(),
            "{engine:?}: {:?}",
            outcome.unsupported
        );
        assert!(!outcome.raised, "{engine:?}: {:?}", outcome.err);
        let values: Vec<Canon> = outcome.result.unwrap();
        let expected = canon(&Variant::from_string(expected.to_string()));
        assert!(values.contains(&expected), "{engine:?}: {values:?}");
    }
}

#[test]
fn a_function_passes_its_own_value_by_reference() {
    prints(
        r#"
Public result As Variant

Private Sub Append(ByRef text As String, ByRef piece As Variant, ByRef pieces As Long)
    text = text & piece
    pieces = pieces + 1
End Sub

Private Function ToJson(ByVal value As Variant) As String
    Dim text As String, pieces As Long, item As Variant
    If IsArray(value) Then
        Append text, "[", pieces
        For Each item In value
            If pieces > 1 Then Append text, ",", pieces
            Append text, ToJson(item), pieces
        Next item
        Append text, "]", pieces
        ToJson = text
    Else
        ToJson = """" & value & """"
    End If
End Function

Sub Main()
    result = ToJson(Array(1, Array(2, "x"), 3))
End Sub
"#,
        r#"["1",["2","x"],"3"]"#,
    );
}

#[test]
fn a_function_of_any_result_type_does() {
    prints(
        r#"
Public result As Variant

Private Function Same(ByRef value As Variant) As Variant
    Same = value
End Function

Private Function PlusOne(ByRef value As Long) As Long
    PlusOne = value + 1
End Function

Private Function Depth(ByVal n As Long) As Variant
    If n = 0 Then Depth = 0 Else Depth = 1 + Same(Depth(n - 1))
End Function

Private Function Down(ByVal n As Long) As Long
    If n = 0 Then Down = 0 Else Down = PlusOne(Down(n - 1))
End Function

Private Function Numbers(ByVal n As Long) As Long()
    Dim made() As Long, before As Variant
    ReDim made(0 To n)
    If n > 0 Then
        before = Same(Numbers(n - 1))
        made(0) = UBound(before) + 1
        made(n) = Same(Numbers(n - 1)(0))
    End If
    Numbers = made
End Function

Private Function List(ByVal n As Long) As Variant
    If n = 0 Then List = Array(7) Else List = Array(Same(List(n - 1)(0)) + 1)
End Function

Sub Main()
    result = Depth(3) & " " & Down(4) & " " & Numbers(3)(0) & " " & Numbers(3)(3) & " " & List(2)(0)
End Sub
"#,
        "3 4 3 2 9",
    );
}
