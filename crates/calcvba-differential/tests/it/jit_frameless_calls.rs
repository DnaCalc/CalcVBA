//! Procedures that only compute with numbers run without a frame. Whatever goes wrong in one is
//! left to the ordinary form, so the caller sees the same results, errors and stack limit as on
//! VM3.

use calcvba_differential::{Executor, run};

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

/// Every call is made several times: the first runs the ordinary form.
#[test]
fn arguments_and_results_of_every_number_type_match_vm3() {
    for (ty, values, body) in [
        ("Double", "0.1, 2.5, -7", "a * b + a / 3"),
        ("Single", "0.1!, 2.5!, -7!", "a * b"),
        ("Long", "3, 70000, -9", "a \\ 2 + b Mod 7"),
        ("Integer", "3, 170, -9", "a * b"),
        ("Byte", "3, 17, 9", "a + b"),
        ("LongLong", "3^, 5000000000^, -9^", "a * b"),
        ("Currency", "3.1234@, 5.5@, -9@", "a + b"),
        ("Date", "#1/2/2026#, #3:30:00 PM#, #12/31/1899#", "a"),
        ("Boolean", "True, False, True", "a And Not b"),
    ] {
        let mut calls = String::new();
        let mut declarations = String::new();
        let values: Vec<_> = values.split(", ").collect();
        for (row, a) in values.iter().chain(&values).enumerate() {
            let b = values[(row + 1) % values.len()];
            declarations += &format!("Public r{row} As {ty}\nPublic s{row} As Variant\n");
            calls += &format!(
                "    x = {a}\n    y = {b}\n    r{row} = Named(x, y)\n    s{row} = Given({a}, y)\n"
            );
        }
        assert_jit_matches_vm3(&format!(
            "{declarations}\
             Function Named(a As {ty}, b As {ty}) As {ty}\n    Named = {body}\nEnd Function\n\
             Function Given(ByVal a As {ty}, ByVal b As {ty}) As {ty}\n\
             \x20   a = {body}\n    If a <> b Then Given = Named(a, b)\nEnd Function\n\
             Sub Main()\n    Dim x As {ty}, y As {ty}\n    On Error Resume Next\n{calls}End Sub\n"
        ));
    }
}

#[test]
fn an_error_inside_runs_the_ordinary_form_and_reaches_the_caller() {
    for (value, inner) in [
        ("2000000000", "n + n"),
        ("0", "10 \\ n"),
        ("0", "CLng(1 / n)"),
        ("-4", "CLng(Sqr(n))"),
        ("100000", "CInt(n)"),
        ("2147483647", "Deeper(n)"),
    ] {
        assert_jit_matches_vm3(&format!(
            "Public r As Variant\n\
             Public left As Long\n\
             Function Deeper(ByVal n As Long) As Long\n    Deeper = n - 5\n    Deeper = n + 5\nEnd Function\n\
             Function Inner(n As Long) As Long\n    Inner = 7\n    Inner = {inner}\nEnd Function\n\
             Function Outer(ByVal n As Long) As Long\n    Outer = Inner(n) + 1\nEnd Function\n\
             Sub Main()\n\
             \x20   Dim i As Long, x As Long\n\
             \x20   On Error Resume Next\n\
             \x20   For i = 1 To 4\n\
             \x20       x = i\n\
             \x20       x = Outer(1)\n\
             \x20       r = r & x & \"/\" & Err.Number & \" \"\n\
             \x20       x = Outer({value})\n\
             \x20       r = r & x & \"/\" & Err.Number & Err.Description & Err.Source & \" \"\n\
             \x20       Err.Clear\n\
             \x20       Outer {value}\n\
             \x20       r = r & Err.Number & \" \"\n\
             \x20       Err.Clear\n\
             \x20   Next\n\
             \x20   left = x\n\
             \x20   On Error GoTo 0\n\
             \x20   x = Outer({value})\n\
             End Sub\n"
        ));
    }
}

/// VBA's stack holds the same number of calls whichever form runs.
#[test]
fn recursion_stops_at_the_same_depth() {
    for depth in [100, 2400, 2550, 2552, 2553, 2554, 2555, 2556, 2560, 100_000] {
        assert_jit_matches_vm3(&format!(
            "Public r As Variant\n\
             Function Down(ByVal n As Long) As Long\n\
             \x20   If n > 0 Then Down = Down(n - 1) + 1\n\
             End Function\n\
             Sub Main()\n\
             \x20   On Error Resume Next\n\
             \x20   r = Down(3)\n\
             \x20   r = r & \" \" & Down({depth})\n\
             \x20   r = r & \" \" & Err.Number\n\
             End Sub\n"
        ));
    }
}

/// Procedures that write what a caller can see, or read a module variable, keep their frame.
#[test]
fn calls_with_effects_match_vm3() {
    assert_jit_matches_vm3(
        "Public r As Variant\n\
         Public total As Double\n\
         Function Bump(x As Double) As Double\n    x = x + 1\n    Bump = x * 2\nEnd Function\n\
         Function ViaRef(x As Double) As Double\n    ViaRef = Bump(x)\nEnd Function\n\
         Function Adds(ByVal x As Double) As Double\n    total = total + x\n    Adds = total\nEnd Function\n\
         Function Reads(ByVal x As Double) As Double\n    Reads = total * x\nEnd Function\n\
         Function Counts() As Long\n    Static n As Long\n    n = n + 1\n    Counts = n\nEnd Function\n\
         Function Twice(x As Double) As Double\n    Twice = x + x\nEnd Function\n\
         Sub Main()\n\
         \x20   Dim v As Double, i As Long\n\
         \x20   v = 1.5\n\
         \x20   For i = 1 To 3\n\
         \x20       r = r & Bump(v) & \" \" & ViaRef(v) & \" \" & v & \" \" & Adds(v) & \" \" & Reads(v)\n\
         \x20       r = r & \" \" & Counts() & \" \" & Twice(v) & \" \" & Twice((v)) & \" \" & Twice(total) & \" \"\n\
         \x20   Next\n\
         End Sub\n",
    );
}

/// A deep call that cannot finish is not tried again at each level on the way.
#[test]
fn giving_up_does_not_repeat_the_work_at_every_level() {
    assert_jit_matches_vm3(
        "Public r As Variant\n\
         Function Work(ByVal n As Long) As Long\n\
         \x20   Dim i As Long\n\
         \x20   For i = 1 To 200000\n        Work = (Work + i) Mod 1000\n    Next\n\
         \x20   If n = 0 Then Work = 1 \\ n\n\
         End Function\n\
         Function Down(ByVal n As Long) As Long\n\
         \x20   If n > 0 Then Down = Down(n - 1) + 1 Else Down = Work(n)\n\
         End Function\n\
         Sub Main()\n\
         \x20   Dim i As Long\n\
         \x20   On Error Resume Next\n\
         \x20   For i = 1 To 3\n\
         \x20       r = r & Down(1500) & \" \" & Err.Number & \" \"\n\
         \x20       Err.Clear\n\
         \x20       r = r & Work(i) & \" \" & Err.Number & \" \"\n\
         \x20   Next\n\
         End Sub\n",
    );
}
