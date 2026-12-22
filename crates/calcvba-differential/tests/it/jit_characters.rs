//! `Mid$(text, index, 1)` that is only compared or passed to `Asc`, and `Len`, read the text in
//! place. The results, their types and the errors are VM3's.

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
}

const LOOKS: &str = "\
    v = Asc(Mid$(s, i, 1)): Note v
    v = AscW(Mid$(s, i, 1)): Note v
    v = AscW(Mid(s, i, 1)) + 1: Note v
    v = CLng(AscW(Mid$(s, i, 1))) And &HFFFF&: Note v
    v = (Mid$(s, i, 1) = \"b\"): Note v
    v = (\"B\" <> Mid$(s, i, 1)): Note v
    v = (Mid$(s, i, 1) = ChrW(955)): Note v
    v = (Mid$(s, i, 1) = \"\"): Note v
    v = (Mid$(s, i, 1) > \"a\"): Note v
    v = (Mid$(s, i, 1) = 1): Note v
    v = (Mid$(s, i, 2) = \"b\"): Note v
    v = AscW(Mid$(s, i)): Note v
    If Mid$(s, i, 1) = \"b\" Then n = n + 1 Else n = n + 2
    Select Case Mid$(s, i, 1)
    Case \"b\", \"c\": n = n * 2
    Case \"1\" To \"9\": n = n * 3
    End Select
    v = Len(s): Note v
    n = n + Len(s): v = n: Note v
    k = 7: k = AscW(Mid$(s, i, 1)): v = k: Note v
";

#[test]
fn looking_at_characters_matches_vm3() {
    for option in ["", "Option Compare Text\n"] {
        for (parameter, name) in [
            ("s As String", "by reference"),
            ("ByVal s As String", "by value"),
            ("ByVal s As Variant", "in a Variant"),
        ] {
            assert_jit_matches_vm3(&format!(
                "{option}Public r As String\n\
                 Sub Note(v As Variant)\n\
                 \x20   r = r & TypeName(v) & v & \"/\" & Err.Number & Err.Source & \" \"\n\
                 \x20   Err.Clear\n    v = \"unset\"\nEnd Sub\n\
                 ' {name}\n\
                 Sub Look({parameter}, ByVal i As Long)\n\
                 \x20   Dim v As Variant, n As Long, k As Integer\n    On Error Resume Next\n{LOOKS}End Sub\n\
                 Sub Main()\n    Dim t As String, i As Long\n\
                 \x20   For i = -1 To 6\n        t = \"aBb1\"\n        Look t, i\n    Next i\n\
                 \x20   t = \"\"\n    Look t, 1\n    t = vbNullString\n    Look t, 1\n\
                 \x20   t = ChrW(955) & Chr(233) & ChrW(&HD83D) & ChrW(0) & \"b\"\n\
                 \x20   For i = 1 To 5\n        Look t, i\n    Next i\n\
                 \x20   Look t, 2147483647\n    Look t, -2147483647 - 1\nEnd Sub\n"
            ));
        }
    }
}

/// The text can change between two looks, also through another name.
#[test]
fn a_changed_text_is_read_again() {
    assert_jit_matches_vm3(
        "Public r As String\nPublic g As String\n\
         Sub Change(s As String, ByVal i As Long)\n\
         \x20   Dim n As Long\n    n = AscW(Mid$(s, i, 1))\n    g = g & \"zyx\"\n\
         \x20   n = n * 1000 + AscW(Mid$(s, Len(s), 1))\n    s = Mid$(s, 2)\n\
         \x20   If Mid$(g, i, 1) = \"b\" Then n = -n\n    r = r & n & \"/\" & Len(s) & Len(g) & \" \"\nEnd Sub\n\
         Sub Main()\n    Dim t As String, u() As String, i As Long, b() As Byte\n\
         \x20   ReDim u(1 To 2)\n    g = \"abcde\"\n    t = \"bcd\"\n    u(1) = \"abab\"\n\
         \x20   For i = 1 To 3\n        Change g, i\n        Change t, 1\n        t = t & \"bq\"\n\
         \x20       Change u(1), 1\n        Change \"abc\" & i, 4\n    Next i\n\
         \x20   ReDim b(0 To 2)\n    b(0) = 98\n    b(2) = 99\n    t = b\n\
         \x20   r = r & Len(t) & LenB(t) & AscW(Mid$(t, 1, 1)) & (Mid$(t, 1, 1) = \"b\")\nEnd Sub\n",
    );
}
