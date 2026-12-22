//! `ReDim Preserve` keeps the elements whose subscripts stay and gives the others their default,
//! for every element type and wherever the array is held: a variable, a parameter, a Variant, a
//! UDT field or a class's own array. Each program checks itself, so both engines answer to the
//! same text.

use calcvba_differential::{Canon, Executor, run_modules};
use calcvba_symbol::manifest::ModuleKind;

fn answer(classes: &[(&str, &str)], main: &str) -> [String; 2] {
    let mut modules: Vec<_> = classes
        .iter()
        .map(|(name, source)| (*name, ModuleKind::Class, *source))
        .collect();
    modules.push(("Main", ModuleKind::Procedural, main));
    [Executor::Vm3, Executor::Jit].map(|engine| {
        let outcome = run_modules(engine, &modules, "Main");
        assert!(
            outcome.unsupported.is_none(),
            "{:?}\n{main}",
            outcome.unsupported
        );
        assert!(!outcome.raised, "{:?}\n{main}", outcome.err);
        match &outcome.result.as_ref().expect("a snapshot")[0] {
            Canon::Str(text) => text.clone(),
            other => panic!("the first variable is the answer, not {other:?}"),
        }
    })
}

/// Grow, shrink and grow again; then the same with two dimensions, and what is refused.
#[test]
fn elements_stay_wherever_the_array_is_held() {
    for (ty, value, default) in [
        ("Double", "k / 4", "0"),
        ("Single", "k / 4", "0"),
        ("Long", "k * 70000", "0"),
        ("Integer", "k * 9", "0"),
        ("Byte", "k", "0"),
        ("LongLong", "k * 5000000000^", "0"),
        ("Currency", "CCur(k / 8)", "0"),
        ("Date", "CDate(k + 0.5)", "0"),
        ("Boolean", "((k Mod 2) = 1)", "False"),
        ("String", "\"text\" & k", "\"\""),
        ("Variant", "\"text\" & k", "Empty"),
    ] {
        for (holder, line, grid) in [
            ("variable", "line", "grid"),
            ("field", "h.line", "h.grid"),
            ("variant", "line", "grid"),
        ] {
            let (declare, make) = match holder {
                "variable" => (format!("Dim line() As {ty}, grid() As {ty}"), String::new()),
                "field" => ("Dim h As Holder".to_string(), String::new()),
                _ => (
                    "Dim line As Variant, grid As Variant".into(),
                    format!(" As {ty}"),
                ),
            };
            let body = format!(
                "\x20   {declare}\n    Dim i As Long, j As Long, k As Long\n    On Error GoTo Failed\n\
                 \x20   ReDim {line}(1 To 2){make}\n\
                 \x20   k = 1: {line}(1) = {value}: k = 2: {line}(2) = {value}\n\
                 \x20   ReDim Preserve {line}(1 To 9)\n\
                 \x20   For k = 3 To 9: Check {line}(k), {default}: {line}(k) = {value}: Next k\n\
                 \x20   ReDim Preserve {line}(1 To 4)\n    ReDim Preserve {line}(1 To 6)\n\
                 \x20   For k = 1 To 4: Check {line}(k), {value}: Next k\n\
                 \x20   Check {line}(5), {default}: Check {line}(6), {default}: Check UBound({line}), 6\n\
                 \x20   ReDim {grid}(-1 To 1, 2 To 3){make}\n\
                 \x20   For i = -1 To 1: For j = 2 To 3: k = 20 + i + 3 * j: {grid}(i, j) = {value}: Next j: Next i\n\
                 \x20   ReDim Preserve {grid}(-1 To 1, 2 To 5)\n\
                 \x20   For i = -1 To 1: For j = 2 To 3: k = 20 + i + 3 * j: Check {grid}(i, j), {value}: Next j: Next i\n\
                 \x20   For i = -1 To 1: For j = 4 To 5: Check {grid}(i, j), {default}: Next j: Next i\n\
                 \x20   On Error Resume Next\n\
                 \x20   ReDim Preserve {grid}(-1 To 2, 2 To 5): Check Err.Number, 9: Err.Clear\n\
                 \x20   ReDim Preserve {grid}(-1 To 1, 1 To 5): Check Err.Number, 9: Err.Clear\n\
                 \x20   ReDim Preserve {grid}(1 To 3): Check Err.Number, 9: Err.Clear\n\
                 \x20   i = 1: j = 3: k = 30: Check {grid}(i, j), {value}\n\
                 \x20   Exit Sub\nFailed:\n    r = r & \"error\" & Err.Number & \" \"\n"
            );
            let main = format!(
                "Public r As String\n\
                 Private Type Holder\n    line() As {ty}\n    grid() As {ty}\nEnd Type\n\
                 Private Sub Check(ByVal found As Variant, ByVal wanted As Variant)\n\
                 \x20   If found = wanted Then r = r & \".\" Else r = r & \"[\" & found & \"/\" & wanted & \"]\"\n\
                 End Sub\nSub Main()\n{body}End Sub\n"
            );
            let wanted = ".".repeat(30);
            for found in answer(&[], &main) {
                assert_eq!(found, wanted, "{ty} in a {holder}\n{main}");
            }
        }
    }
}

/// A class's own array is resized where it is: what it holds, what an unallocated one starts
/// with, and the objects a smaller array lets go.
#[test]
fn a_class_resizes_its_own_arrays() {
    let class = "Private names() As String\nPrivate things() As Variant\nPrivate parts() As Part\nPrivate count As Long\n\
         Public Sub Add(ByVal name As String, ByVal number As Long)\n\
         \x20   ReDim Preserve names(0 To count)\n    ReDim Preserve things(0 To count)\n\
         \x20   ReDim Preserve parts(0 To count)\n    names(count) = name\n\
         \x20   Set parts(count) = New Part\n    parts(count).Number = number\n\
         \x20   If number Mod 2 = 0 Then Set things(count) = parts(count) Else things(count) = Array(name, number)\n\
         \x20   count = count + 1\nEnd Sub\n\
         Public Sub Cut(ByVal left As Long)\n    count = left\n\
         \x20   ReDim Preserve names(0 To left - 1)\n    ReDim Preserve things(0 To left - 1)\n\
         \x20   ReDim Preserve parts(0 To left - 1)\nEnd Sub\n\
         Public Sub Clear()\n    Erase names\n    Erase things\n    Erase parts\n    count = 0\nEnd Sub\n\
         Public Function Show() As String\n    Dim i As Long\n    For i = 0 To count - 1\n\
         \x20       Show = Show & names(i) & parts(i).Number\n\
         \x20       If IsObject(things(i)) Then Show = Show & \"o\" & things(i).Number Else Show = Show & \"a\" & things(i)(1)\n\
         \x20   Next i\nEnd Function\n";
    let part = "Public Number As Long\n\
         Private Sub Class_Terminate()\n    r = r & \"-\" & Number\nEnd Sub\n";
    let main = "Public r As String\n\
         Sub Main()\n    Dim h As New Holder, i As Long\n    h.Clear\n\
         \x20   For i = 1 To 4\n        h.Add \"n\" & i, i\n    Next i\n    r = r & h.Show & \" \"\n\
         \x20   h.Cut 2\n    r = r & \" \" & h.Show & \" \"\n\
         \x20   h.Clear\n    h.Add \"new\", 7\n    r = r & \" \" & h.Show & \" \"\n    Set h = Nothing\nEnd Sub\n";
    let [vm3, jit] = answer(&[("Holder", class), ("Part", part)], main);
    assert_eq!(vm3, "n11a1n22o2n33a3n44o4 -3-4 n11a1n22o2 -1-2 new7a7 -7");
    assert_eq!(jit, vm3);
}

/// A class's array that is not allocated yet is an array of its type, and `Erase` takes it.
#[test]
fn an_unallocated_array_of_a_class_has_its_type() {
    let class = "Private numbers() As Long\nPrivate names() As String\nPrivate parts() As Collection\n\
         Private things() As Variant\n\
         Public Function Work() As String\n    Dim v As Variant\n\
         \x20   Work = TypeName(numbers) & VarType(numbers) & IsArray(numbers) & \" \"\n\
         \x20   v = names\n    Work = Work & TypeName(v) & TypeName(things) & \" \"\n\
         \x20   Erase numbers\n    Erase names\n    Erase parts\n    Erase things\n\
         \x20   ReDim numbers(1 To 2)\n    Erase numbers\n    Work = Work & TypeName(numbers)\nEnd Function\n";
    let main = "Public r As String\nSub Main()\n    Dim h As New Holder\n    r = h.Work\nEnd Sub\n";
    for found in answer(&[("Holder", class)], main) {
        assert_eq!(found, "Long()8195True String()Variant() Long()");
    }
}
