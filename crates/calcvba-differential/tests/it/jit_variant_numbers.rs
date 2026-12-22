//! Compiled code computes on the numbers in Variants itself. The results, their types and the
//! errors are VM3's, whatever the Variants hold and wherever the result goes.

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

const VALUES: [&str; 27] = [
    "0",
    "7",
    "-32768",
    "32767",
    "0&",
    "2147483647",
    "-2147483647 - 1",
    "70000",
    "0#",
    "2.5",
    "3.5",
    "-0.5",
    "32767.5",
    "2147483647.5",
    "1E+308",
    "-1E+308",
    "Empty",
    "Null",
    "True",
    "False",
    "\"3\"",
    "\"x\"",
    "CByte(200)",
    "CCur(1.5)",
    "CSng(0.1)",
    "CDate(2)",
    "CVErr(5)",
];

fn program(left: &str, right: &str, body: &str) -> String {
    let choose: String = VALUES
        .iter()
        .enumerate()
        .map(|(index, value)| format!("    Case {index}: Pick = {value}\n"))
        .collect();
    let last = VALUES.len() - 1;
    format!(
        "Public r As String\nPublic keep As Variant\n\
         Function Pick(ByVal k As Long) As Variant\n    Select Case k\n{choose}    End Select\nEnd Function\n\
         Sub Note(ByVal v As Variant)\n\
         \x20   If IsError(v) Then r = r & \"err\" Else r = r & Left$(TypeName(v), 3) & v\n\
         \x20   If Err.Number <> 0 Then r = r & \"!\" & Err.Number\n\
         \x20   r = r & \" \"\n    Err.Clear\nEnd Sub\n\
         Sub Main()\n    Dim a As {left}, b As {right}, i As Long, j As Long\n\
         \x20   Dim v As Variant, d As Double, l As Long, n As Integer, t As Boolean\n\
         \x20   On Error Resume Next\n\
         \x20   For i = 0 To {last}\n        For j = 0 To {last}\n\
         \x20           a = Pick(i): b = Pick(j): Err.Clear\n{body}\
         \x20       Next j\n    Next i\nEnd Sub\n"
    )
}

#[test]
fn arithmetic_matches_vm3() {
    let body = "\
        v = \"old\": v = a + b: Note v\n\
        v = a - b: Note v: v = a * b: Note v: v = a / b: Note v\n\
        d = 9: d = a + b: Note d: d = d + a: Note d: d = a * 2: Note d\n\
        l = 9: l = a - b: Note l: l = l + a: Note l\n\
        n = 9: n = a * b: Note n: n = b: Note n\n\
        v = a: v = v + 1: Note v: v = 1.5 - v: Note v: v = v + b: Note v\n\
        keep = a: keep = keep * b: Note keep\n";
    for (left, right) in [
        ("Variant", "Variant"),
        ("Variant", "Long"),
        ("Integer", "Variant"),
        ("Variant", "Double"),
    ] {
        assert_jit_matches_vm3(&program(left, right, body));
    }
}

#[test]
fn comparisons_and_conditions_match_vm3() {
    let mut body = String::new();
    for op in ["=", "<>", "<", "<=", ">", ">="] {
        body +=
            &format!("        v = 1: v = (a {op} b): Note v: t = False: t = (a {op} b): Note t\n");
        body += &format!("        l = 0: If a {op} b Then l = 1 Else l = 2\n        Note l\n");
    }
    body += "        l = 0: If a Then l = 1 Else l = 2\n        Note l\n\
             \x20       l = 0: If a > 2 Then l = 1 Else l = 2\n        Note l\n\
             \x20       l = 0: If a = \"3\" Then l = 1 Else l = 2\n        Note l\n";
    for (left, right) in [
        ("Variant", "Variant"),
        ("Variant", "Long"),
        ("Double", "Variant"),
        ("String", "Variant"),
    ] {
        assert_jit_matches_vm3(&program(left, right, &body));
    }
}

#[test]
fn conversions_and_questions_match_vm3() {
    let body = "\
        If j = 0 Then\n\
        d = 9: d = a: Note d: l = 9: l = a: Note l: n = 9: n = a: Note n\n\
        Note CDbl(a): Note CLng(a): Note CInt(a)\n\
        v = CLng(a): Note v: v = \"s\": v = VarType(a): Note v\n\
        l = VarType(a): Note l: Note IsEmpty(a): Note IsNull(a): Note IsNumeric(a)\n\
        Note IsObject(a): Note IsArray(a): Note IsError(a): t = IsNumeric(a): Note t\n\
        If VarType(a) = vbDouble Then Note 1\n\
        If IsEmpty(a) Or IsNull(a) Then Note 2\n\
        End If\n";
    assert_jit_matches_vm3(&program("Variant", "Variant", body));
    let source = "Public r As String\nSub Main()\n    Dim v As Variant, i As Long\n\
        \x20   On Error Resume Next\n    For i = 1 To 5\n\
        \x20       Select Case i\n        Case 1: Set v = New Collection\n        Case 2: Set v = Nothing\n\
        \x20       Case 3: v = Array(1)\n        Case 4: v = Array()\n        Case 5: v = CDec(4)\n        End Select\n\
        \x20       r = r & VarType(v) & IsEmpty(v) & IsNull(v) & IsNumeric(v) & IsObject(v) & IsArray(v) & IsError(v)\n\
        \x20       r = r & Err.Number & \" \"\n        Err.Clear\n\
        \x20       r = r & (v + 1) & (v = 2) & CLng(v) & Err.Number & \" \"\n        Err.Clear\n\
        \x20   Next i\nEnd Sub\n";
    assert_jit_matches_vm3(source);
}

/// A Double against an Integer or Long, also one that is not a number.
#[test]
fn a_double_compares_with_whole_numbers_as_vm3_does() {
    let ops = ["=", "<>", "<", "<=", ">", ">="];
    let tests: String = ops
        .iter()
        .flat_map(|op| {
            [
                format!("d {op} n"),
                format!("l {op} d"),
                format!("d {op} 2"),
                format!("-1 {op} d"),
            ]
        })
        .map(|test| format!("        t = \"-\": t = ({test}): If {test} Then t = t & 1\n        r = r & t & Err.Number & \" \": Err.Clear\n"))
        .collect();
    assert_jit_matches_vm3(&format!(
        "Public r As String\nPrivate Function Above(ByVal d As Double) As Boolean\n    Above = d > 2\nEnd Function\n\
         Sub Main()\n    Dim d As Double, n As Integer, l As Long, i As Long, big As Double, t As String\n\
         \x20   On Error Resume Next\n    big = 1E+308\n    For i = 0 To 6\n\
         \x20       n = i - 2: l = 2147483647 - i\n\
         \x20       Select Case i\n        Case 0: d = 2\n        Case 1: d = 2.5\n        Case 2: d = -1\n\
         \x20       Case 3: d = 2147483644.5\n        Case 4: d = 2147483643\n        Case 5: d = 3\n\
         \x20       Case 6: d = big * 10: d = d - d\n        End Select\n        Err.Clear\n\
         \x20       r = r & Above(d) & \" \"\n{tests}    Next i\nEnd Sub\n"
    ));
}

/// Without a declared type, the smallest number divided by -1 is no error.
#[test]
fn the_smallest_numbers_divided_by_minus_one_match_vm3() {
    assert_jit_matches_vm3(
        "Public r As String\nPrivate Function One(ByVal n As Integer) As Integer\n    One = n\nEnd Function\n\
         Sub Main()\n    Dim i As Integer, d As Integer, l As Long, m As Long, v As Variant, k As Long\n\
         \x20   On Error Resume Next\n    For k = -2 To 1\n\
         \x20       i = -32768: d = k: l = -2147483647 - 1: m = k\n\
         \x20       v = \"-\": v = i \\ d: r = r & TypeName(v) & v & \" \" & Err.Number & \" \": Err.Clear\n\
         \x20       v = \"-\": v = i Mod d: r = r & TypeName(v) & v & \" \" & Err.Number & \" \": Err.Clear\n\
         \x20       v = \"-\": v = l \\ m: r = r & TypeName(v) & v & \" \" & Err.Number & \" \": Err.Clear\n\
         \x20       v = \"-\": v = l Mod m: r = r & TypeName(v) & v & \" \" & Err.Number & \" \": Err.Clear\n\
         \x20       v = CLng(-2147483648#) Mod m: r = r & v & \" \" & Err.Number & \" \": Err.Clear\n\
         \x20       v = One(-32768) \\ d: r = r & v & \" \" & Err.Number & \" \": Err.Clear\n\
         \x20       l = 5: l = CLng(-2147483648#) Mod -1: r = r & l & \" \" & Err.Number & \" \": Err.Clear\n\
         \x20       l = 5: l = CLng(-2147483648#) \\ -1: r = r & l & \" \" & Err.Number & \";\": Err.Clear\n\
         \x20       l = 5: l = One(-32768) \\ -1: r = r & l & \" \" & Err.Number & \";\": Err.Clear\n\
         \x20   Next k\nEnd Sub\n",
    );
}
