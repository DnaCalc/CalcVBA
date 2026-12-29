//! What a ByRef argument refers to, and in which order a call works its arguments out: the same
//! on both engines, and as VBA has it.

use calcvba_differential::{Canon, Executor, run_modules};
use calcvba_symbol::manifest::ModuleKind;

/// The lines `Say` collected, the same on both engines.
fn said(main: &str, class: &str) -> Vec<String> {
    let main = format!(
        "Public r As String\n{main}\nPublic Sub Say(ParamArray parts())\nDim part\n\
         For Each part In parts\nr = r & part & \" \"\nNext\nr = RTrim$(r) & \"|\"\nEnd Sub\n"
    );
    let modules = [
        ("Main", ModuleKind::Procedural, main.as_str()),
        ("Rec", ModuleKind::Class, class),
    ];
    let [vm3, jit] =
        [Executor::Vm3, Executor::Jit].map(|executor| run_modules(executor, &modules, "Survey"));
    assert_eq!(jit.unsupported, None);
    assert_eq!((&vm3.raised, &vm3.result), (&jit.raised, &jit.result));
    let Some(Canon::Str(text)) = vm3.result.as_ref().ok().and_then(|globals| globals.first())
    else {
        panic!("{vm3:?}");
    };
    text.trim_end_matches('|')
        .split('|')
        .map(str::to_owned)
        .collect()
}

/// `For v = …` on a ByRef Variant parameter steps the caller's typed variable. The JIT's step
/// wrote over the reference, so the variable kept the first value.
#[test]
fn a_for_counter_that_refers_to_a_typed_variable_steps_it() {
    let lines = said(
        r#"Private g As Long
Sub Main()
    Dim n As Long, i As Integer, b As Byte, d As Double, s As Single, c As Currency, t As Date
    Dim q As LongLong, v, a(2) As Long
    Up n, 1, 4, 1: Say "Long", n
    Up i, 1, 4, 1: Say "Integer", i
    Up b, 1, 4, 1: Say "Byte", b
    Up d, 1, 2, 0.5: Say "Double", d
    Up s, 1, 2, 0.25: Say "Single", s
    Up c, 1, 2, 0.5: Say "Currency", c
    Up t, 1, 3, 1: Say "Date", CDbl(t)
    Up q, 1, 4, 1: Say "LongLong", q
    Up v, 1, 4, 1: Say "Variant", v
    Up a(1), 1, 4, 1: Say "element", a(1)
    Up g, 1, 4, 1: Say "module", g
    Up n, 10, 1, -3: Say "down", n
    Up n, 5, 1, 1: Say "no round", n
    Up n, 1, 4, 1.4: Say "rounded", n
    Early n: Say "Exit For", n
    Nested n, i: Say "nested", n, i
    Body n: Say "body", n
    PassOn n: Say "passed on", n
    Same n, n: Say "twice", n
    n = 0: Handled i: Say "handled", i
    On Error Resume Next
    Up i, 32766, 32767, 1: Say "overflow", Err.Number, i
End Sub
Private Sub Up(v, ByVal first, ByVal last, ByVal by)
    For v = first To last Step by: Next
End Sub
Private Sub Early(v)
    For v = 1 To 10
        If v = 6 Then Exit For
    Next
End Sub
Private Sub Nested(v, w)
    For v = 1 To 3
        For w = v To 5: Next
    Next
End Sub
Private Sub Body(v)
    For v = 1 To 20
        v = v + 2
    Next
End Sub
Private Sub PassOn(v)
    Early v
    For v = v To 8: Next
End Sub
Private Sub Same(v, w)
    For v = 1 To 5
        If w = 3 Then w = 5
    Next
End Sub
Private Sub Handled(v)
    On Error GoTo bad
    For v = 250 To 40000 Step 5000: Next
    Exit Sub
bad:
    Say Err.Number, v
    v = 3
End Sub
"#,
        "",
    );
    assert_eq!(
        lines,
        [
            "Long 5",
            "Integer 5",
            "Byte 5",
            "Double 2.5",
            "Single 2.25",
            "Currency 2.5",
            "Date 4",
            "LongLong 5",
            "Variant 5",
            "element 5",
            "module 5",
            "down -2",
            "no round 5",
            "rounded 5",
            "Exit For 6",
            "nested 4 6",
            "body 22",
            "passed on 9",
            "twice 6",
            "6 30250",
            "handled 3",
            "overflow 6 32767",
        ]
    );
}
