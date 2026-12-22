//! Double expressions, whose intermediate results compiled code keeps in registers: the same
//! bits, the same errors and the same variables after an error as VM3.

use calcvba_differential::{Executor, run};

const VALUES: [&str; 12] = [
    "0#",
    "1#",
    "-1#",
    "0.1",
    "-2.5",
    "3#",
    "1E+308",
    "-1E+308",
    "1E-308",
    "4.94065645841247E-324",
    "9007199254740993#",
    "1.7976931348623157E+308",
];

const EXPRESSIONS: [&str; 22] = [
    "a + b * c",
    "a * b - c",
    "(a + b) * (b - c)",
    "a / b",
    "a / b + c",
    "a * a / b",
    "-(a * b)",
    "-a / -b",
    "Sqr(a)",
    "Sqr(a * a + b * b)",
    "Sqr(a) * Sqr(b)",
    "n + a",
    "n * a - k",
    "n / k",
    "a / n",
    "(n + k) * a",
    "n * k + a",
    "a ^ b * c",
    "a - Int(a)",
    "Abs(a * b) + c",
    "CDbl(n) * b",
    "IIf(a * b > c, a / b, b)",
];

fn assert_jit_matches_vm3(source: &str) {
    let vm3 = run(Executor::Vm3, source);
    let jit = run(Executor::Jit, source);
    for outcome in [&vm3, &jit] {
        assert!(
            outcome.unsupported.is_none(),
            "{:?}\n{source}",
            outcome.unsupported
        );
    }
    assert_eq!(jit.raised, vm3.raised, "raised mismatch\n{source}");
    assert_eq!(jit.err, vm3.err, "Err mismatch\n{source}");
    assert_eq!(jit.result, vm3.result, "snapshot mismatch\n{source}");
}

/// Every expression on many operands. An error leaves its number and what the variable holds.
#[test]
fn double_expressions_match_vm3_bit_for_bit() {
    for (index, expression) in EXPRESSIONS.iter().enumerate() {
        let mut declarations = String::new();
        let mut calls = String::new();
        for (row, a) in VALUES.iter().enumerate() {
            let b = VALUES[(row * 5 + index) % VALUES.len()];
            let c = VALUES[(row * 7 + 3) % VALUES.len()];
            declarations += &format!("Public d{row} As Double\nPublic e{row} As Long\n");
            calls += &format!(
                "    d{row} = Compute({a}, {b}, {c}, {}, {}, e{row})\n",
                row as i32 - 4,
                (row * 3) % 5
            );
        }
        assert_jit_matches_vm3(&format!(
            "{declarations}\
             Function Compute(ByVal a As Double, ByVal b As Double, ByVal c As Double, \
             ByVal n As Long, ByVal k As Integer, failed As Long) As Double\n\
             \x20   Dim x As Double\n\
             \x20   On Error Resume Next\n\
             \x20   x = 7.25\n\
             \x20   x = {expression}\n\
             \x20   failed = Err.Number\n\
             \x20   Compute = x\n\
             End Function\n\
             Sub Main()\n{calls}End Sub\n"
        ));
    }
}

/// The value a failed store leaves is the one the next statement reads.
#[test]
fn a_failed_result_is_still_in_the_variable() {
    for expression in [
        "a * a",
        "a / 1E-10",
        "a / z",
        "z / z",
        "Sqr(-a)",
        "a * a / a",
    ] {
        assert_jit_matches_vm3(&format!(
            "Public r As Variant\n\
             Public s As Double\n\
             Sub Main()\n\
             \x20   Dim a As Double, z As Double, x As Double\n\
             \x20   On Error GoTo Failed\n\
             \x20   a = 1E+300\n\
             \x20   x = 3\n\
             \x20   x = {expression}\n\
             \x20   r = r & \"done\"\n\
             \x20   Exit Sub\n\
             Failed:\n\
             \x20   r = r & Err.Number & \";\"\n\
             \x20   s = x\n\
             \x20   Resume Next\n\
             End Sub\n"
        ));
    }
}

#[test]
fn loops_calls_and_known_tests_on_doubles_match_vm3() {
    for body in [
        // A Double counter, and values carried round a loop.
        "    Dim t As Double, i As Long\n    For t = 0 To 1 Step 0.1\n        x = x * 0.5 + t\n        i = i + 1\n    Next\n    r = i\n",
        "    Dim t As Double\n    For t = 1 To 0.25 Step -0.125\n        x = x + Sqr(t) / (t + 1)\n    Next\n",
        // A Variant can still become anything.
        "    Dim v As Variant, i As Long\n    v = 1.5\n    For i = 1 To 5\n        If i = 3 Then v = \"2\"\n        x = x + v * 2\n        v = v + 1\n    Next\n    r = v\n",
        // Null, Empty and objects in Variants beside Doubles.
        "    Dim v As Variant\n    On Error Resume Next\n    x = x * 2 + v\n    v = Null\n    x = x + v * 2\n    r = Err.Number & IsNull(x + v)\n",
        "    r = IsObject(x * 2) & IsNull(x * 2) & IsNumeric(x + 1) & VarType(x * 2) & TypeName(x / 2)\n",
        // Results given by a function, an array element and a ByRef argument.
        "    Dim d(3) As Double, i As Long\n    For i = 0 To 3\n        d(i) = Half(i + 0.5) + x\n        Bump x\n        x = x + d(i) * Half(x)\n    Next\n    r = d(2) & d(3)\n",
        // Control that jumps between statements.
        "    Dim i As Long\n    On Error GoTo Failed\n    GoSub Add\n    x = x / i\n    GoSub Add\n    r = r & x\n    Exit Sub\nAdd:\n    x = x * 1.5 + 1\n    Return\nFailed:\n    i = i + 2\n    Resume\n",
    ] {
        assert_jit_matches_vm3(&format!(
            "Public r As Variant\n\
             Public x As Double\n\
             Function Half(ByVal v As Double) As Double\n    Half = v / 2\nEnd Function\n\
             Sub Bump(v As Double)\n    v = v * 2 + 1\nEnd Sub\n\
             Sub Main()\n    Dim r1 As Double\n    x = 1.25\n{body}    r1 = x * 2\n    x = r1\nEnd Sub\n"
        ));
        // The same with the value in a local variable.
        assert_jit_matches_vm3(&format!(
            "Public r As Variant\n\
             Public g As Double\n\
             Function Half(ByVal v As Double) As Double\n    Half = v / 2\nEnd Function\n\
             Sub Bump(v As Double)\n    v = v * 2 + 1\nEnd Sub\n\
             Sub Main()\n    Dim x As Double\n    x = 1.25\n    g = 0\n{}    g = x * 2\nEnd Sub\n",
            body.replace("Exit Sub", "g = x\n    Exit Sub")
        ));
    }
}

/// Rounding to a whole type, by assignment and by the conversion functions: halves, the limits
/// of each type and the errors past them.
#[test]
fn conversions_to_whole_numbers_match_vm3() {
    let values = [
        "0.5",
        "1.5",
        "2.5",
        "-0.5",
        "-1.5",
        "-2.5",
        "0.49999999999999994",
        "-0.2",
        "32767.4",
        "32767.5",
        "-32768.5",
        "-32768.51",
        "2147483647.4",
        "2147483647.5",
        "-2147483648.5",
        "-2147483648.51",
        "1E+300",
        "-1E+300",
    ];
    for ty in ["Double", "Single"] {
        for (whole, function) in [("Integer", "CInt"), ("Long", "CLng"), ("Double", "CDbl")] {
            let calls: String = values
                .iter()
                .map(|value| {
                    let value = match (ty, value.contains("300")) {
                        ("Single", true) => "1E+30",
                        _ => value,
                    };
                    format!(
                        "    x = {value}\n    For i = 1 To 3\n\
                         \x20       n = 7: n = x: Note n\n        n = 7: n = {function}(x): Note n\n\
                         \x20       n = 7: n = Whole(x): Note n\n        v = {function}(x): Note v\n\
                         \x20       n = 7: n = {function}(n): Note n\n        v = {function}(i): Note v\n\
                         \x20       n = {function}(x * 2 - x) + 1: Note n\n    Next i\n"
                    )
                })
                .collect();
            assert_jit_matches_vm3(&format!(
                "Public r As String\n\
                 Function Whole(ByVal x As {ty}) As {whole}\n\
                 \x20   Whole = 3\n    Whole = {function}(x)\n    Whole = x\nEnd Function\n\
                 Sub Note(ByVal v As Variant)\n\
                 \x20   r = r & TypeName(v) & v & \"/\" & Err.Number & Err.Source & \" \"\n    Err.Clear\nEnd Sub\n\
                 Sub Main()\n    Dim x As {ty}, n As {whole}, v As Variant, i As Long\n\
                 \x20   On Error Resume Next\n{calls}End Sub\n"
            ));
        }
    }
}
