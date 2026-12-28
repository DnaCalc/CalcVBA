//! A subscript of any type is rounded to a Long, also for an array inside a record or an object.

use calcvba_differential::{Executor, run};

fn assert_jit_matches_vm3(source: &str) {
    let [vm3, jit] = [Executor::Vm3, Executor::Jit].map(|engine| {
        let outcome = run(engine, source);
        assert!(
            outcome.unsupported.is_none(),
            "{:?}\n{source}",
            outcome.unsupported
        );
        outcome
    });
    assert_eq!(jit.raised, vm3.raised, "raised mismatch\n{source}");
    assert_eq!(jit.err, vm3.err, "Err mismatch\n{source}");
    assert_eq!(jit.result, vm3.result, "snapshot mismatch\n{source}");
    assert!(!vm3.raised, "{:?}\n{source}", vm3.err);
}

const DECLARATIONS: &str = "
Private Type Row
    Cells(1 To 9) As Double
    Grid(4, 4) As Integer
    Words() As String
End Type
Private One As Row, Many(3) As Row
Private Plain(9) As Long
";

#[test]
fn subscripts_that_are_no_whole_numbers_match_vm3() {
    for ty in [
        "Double", "Single", "Currency", "Date", "String", "Variant", "Boolean", "Byte", "LongLong",
    ] {
        for index in ["3", "2.5", "3.5", "40000", "0"] {
            if index.contains('.') && matches!(ty, "Byte" | "Boolean" | "LongLong") {
                continue;
            }
            assert_jit_matches_vm3(&format!(
                "{DECLARATIONS}Public r As String\nPublic e As Long
Private Function At(ByVal n As {ty}) As String
    On Error GoTo Failed
    Dim own As Row
    ReDim own.Words(6)
    One.Cells(n + 1) = 7: own.Cells(n) = 8: Many(n - 1).Cells(n) = 9
    One.Grid(n, n - 1) = 5: own.Words(n) = \"w\": Plain(n) = 6
    At = One.Cells(n + 1) & own.Cells(n) & Many(n - 1).Cells(n) & One.Grid(n, n - 1) & own.Words(n) & Plain(n)
    One.Cells(n) = One.Cells(n + 1) + 1: At = At & One.Cells(3) & One.Cells(4)
    Exit Function
Failed:
    At = \"error \" & Err.Number
End Function
Sub Main()
    On Error Resume Next
    r = At({index})
    e = Err.Number
End Sub
"
            ));
        }
    }
}
