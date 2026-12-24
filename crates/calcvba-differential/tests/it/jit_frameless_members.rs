//! Class members that only use numbers, in variables and in fields of their own object, run
//! without a frame and write their fields when they return. Every caller sees what VM3 shows.

use calcvba_differential::{Executor, run_modules};
use calcvba_symbol::manifest::ModuleKind;

fn assert_jit_matches_vm3(classes: &[(&str, &str)], main: &str) {
    let mut modules: Vec<_> = classes
        .iter()
        .map(|(name, source)| (*name, ModuleKind::Class, *source))
        .collect();
    modules.push(("Main", ModuleKind::Procedural, main));
    let [vm3, jit] = [Executor::Vm3, Executor::Jit].map(|engine| {
        let outcome = run_modules(engine, &modules, "Main");
        assert!(
            outcome.unsupported.is_none(),
            "{:?}\n{main}",
            outcome.unsupported
        );
        outcome
    });
    assert_eq!(jit.raised, vm3.raised, "raised mismatch\n{main}");
    assert_eq!(jit.err, vm3.err, "Err mismatch\n{main}");
    assert_eq!(jit.result, vm3.result, "snapshot mismatch\n{main}");
}

#[test]
fn fields_of_every_number_type_match_vm3() {
    for (ty, values) in [
        ("Double", ["0.1", "2.5", "-7"]),
        ("Single", ["0.1!", "2.5!", "-7!"]),
        ("Long", ["3", "70000", "-9"]),
        ("Integer", ["3", "170", "-9"]),
        ("Byte", ["3", "17", "9"]),
        ("LongLong", ["3^", "5000000000^", "-9^"]),
        ("Currency", ["3.1234@", "5.5@", "-9@"]),
        ("Date", ["#1/2/2026#", "#3:30:00 PM#", "#12/31/1899#"]),
        ("Boolean", ["True", "False", "True"]),
    ] {
        let class = format!(
            "Private held As {ty}\nPrivate older As {ty}\nPrivate calls As Long\n\
             Public Sub Take(ByVal value As {ty})\n\
             \x20   older = held\n    held = value\n    calls = calls + 1\nEnd Sub\n\
             Public Property Get Value() As {ty}\n    Value = held\nEnd Property\n\
             Public Property Let Value(ByVal given As {ty})\n    held = given\nEnd Property\n\
             Public Function Before(ByVal swap As Boolean) As {ty}\n\
             \x20   Dim kept As {ty}\n    kept = older\n\
             \x20   If swap Then older = held: held = kept\n    Before = kept\nEnd Function\n\
             Public Function Calls3() As Long\n    Calls3 = calls * 3\nEnd Function\n"
        );
        let steps: String = values
            .iter()
            .chain(&values)
            .enumerate()
            .map(|(row, value)| {
                format!(
                    "    x = {value}\n    a.Take x\n    r = r & a.Value & \"/\" & a.Before(True) & \" \"\n\
                     \x20   y = a.Value\n    a.Value = {value}\n    v{row} = a.Before(False)\n\
                     \x20   r = r & y & \"/\" & a.Value & \"/\" & a.Calls3 & TypeName(a.Value) & \" \"\n"
                )
            })
            .collect();
        let main = format!(
            "Public r As String\n\
             Public v0 As Variant, v1 As Variant, v2 As Variant\n\
             Public v3 As Variant, v4 As Variant, v5 As Variant\n\
             Sub Main()\n    Dim a As Holder, x As {ty}, y As {ty}\n    Set a = New Holder\n\
             {steps}End Sub\n"
        );
        assert_jit_matches_vm3(&[("Holder", &class)], &main);
    }
}

/// What a member wrote before its error stays written, once.
#[test]
fn an_error_after_a_write_leaves_the_object_as_on_vm3() {
    let class = "Private total As Double\nPrivate count As Integer\n\
         Public Sub Add(ByVal x As Double)\n\
         \x20   total = total + x\n    count = count * 2 + 1\n    total = total + 0.5\nEnd Sub\n\
         Public Function Share(ByVal parts As Long) As Double\n\
         \x20   count = count + 1\n    Share = total / parts\n    count = count + 1\nEnd Function\n\
         Public Property Get Total1() As Double\n    Total1 = total\nEnd Property\n\
         Public Property Get Count1() As Integer\n    Count1 = count\nEnd Property\n";
    let main = "Public r As String\n\
         Sub Main()\n    Dim a As New Tally, i As Long, s As Double\n    On Error Resume Next\n\
         \x20   For i = 1 To 20\n        Err.Clear\n        a.Add i\n\
         \x20       r = r & a.Total1 & \"/\" & a.Count1 & \"/\" & Err.Number & Err.Source & \" \"\n\
         \x20       Err.Clear\n        s = -1\n        s = a.Share(i Mod 3)\n\
         \x20       r = r & s & \"/\" & a.Count1 & \"/\" & Err.Number & Err.Description & \" \"\n\
         \x20   Next i\nEnd Sub\n";
    assert_jit_matches_vm3(&[("Tally", class)], main);
}

#[test]
fn the_receiver_decides_which_member_runs() {
    let shape = "Public Function Area(ByVal side As Double) As Double\nEnd Function\n\
         Public Function Kind() As Long\n    Kind = 1\nEnd Function\n";
    let square = "Implements Shape\nPrivate calls As Long\n\
         Private Function Shape_Area(ByVal side As Double) As Double\n\
         \x20   Shape_Area = side * side\nEnd Function\n\
         Private Function Shape_Kind() As Long\n    Shape_Kind = 2\nEnd Function\n\
         Public Function Area(ByVal side As Double) As Double\n\
         \x20   calls = calls + 1\n    Area = calls\nEnd Function\n\
         Public Function OnlyHere(ByVal n As Long) As Long\n\
         \x20   calls = calls + n\n    OnlyHere = calls\nEnd Function\n";
    let other = "Public Total As Double\n\
         Public Function OnlyHere2(ByVal n As Long) As Long\n    OnlyHere2 = -n\nEnd Function\n\
         Public Function Area(ByVal side As Double) As Double\n\
         \x20   Total = Total + side\n    Area = Total\nEnd Function\n";
    let main = "Public r As String\n\
         Function Ask(s As Shape, late As Object, ByVal side As Double) As String\n\
         \x20   Dim n As Long\n    n = side\n    On Error Resume Next\n\
         \x20   Ask = s.Area(side) & \",\" & s.Kind & \",\" & Err.Number & \",\"\n    Err.Clear\n\
         \x20   Ask = Ask & late.Area(side) & \",\"\n    Ask = Ask & Err.Number & \",\"\n    Err.Clear\n\
         \x20   Ask = Ask & late.OnlyHere(n) & \",\"\n    Ask = Ask & Err.Number & \" \"\n\
         End Function\n\
         Sub Main()\n    Dim plain As New Shape, a As New Square, b As New Square, c As New Other\n\
         \x20   Dim i As Long, none As Shape, nobody As Object\n\
         \x20   For i = 1 To 4\n\
         \x20       r = r & Ask(plain, plain, i) & Ask(a, a, i) & Ask(b, a, i) & Ask(a, c, i)\n\
         \x20       r = r & Ask(none, nobody, i) & Ask(b, b, i)\n\
         \x20   Next i\nEnd Sub\n";
    assert_jit_matches_vm3(
        &[("Shape", shape), ("Square", square), ("Other", other)],
        main,
    );
}

/// A ByRef argument may be a field of the object the member writes.
#[test]
fn a_by_ref_argument_that_is_the_field_itself_sees_the_write() {
    let class = "Private held As Double\nPublic Shown As Double\n\
         Public Function Twice(x As Double) As Double\n\
         \x20   held = held + 1\n    Shown = held\n    Twice = x + x\nEnd Function\n\
         Public Function Through(ByVal start As Double) As Double\n\
         \x20   held = start\n    Through = Relay(Me, held)\nEnd Function\n";
    let main = "Public r As String\n\
         Public Function Relay(a As Holder, x As Double) As Double\n    Relay = a.Twice(x)\nEnd Function\n\
         Sub Main()\n    Dim a As New Holder, i As Long, x As Double\n\
         \x20   For i = 1 To 5\n        x = i\n\
         \x20       r = r & a.Twice(x) & \"/\" & a.Through(i) & \"/\" & a.Twice(a.Shown) & \"/\" & a.Shown & \" \"\n\
         \x20   Next i\nEnd Sub\n";
    assert_jit_matches_vm3(&[("Holder", class)], main);
}

#[test]
fn objects_that_are_waiting_or_gone_match_vm3() {
    let class = "Private held As Long\n\
         Public Function Bump(ByVal by As Long) As Long\n    held = held + by\n    Bump = held\nEnd Function\n\
         Private Sub Class_Terminate()\n    r = r & \"end\" & Bump(1) & \" \"\nEnd Sub\n";
    let main = "Public r As String\n\
         Function Make() As Counter\n    Set Make = New Counter\nEnd Function\n\
         Sub Main()\n    Dim a As Counter, i As Long\n    On Error Resume Next\n\
         \x20   For i = 1 To 4\n        Set a = New Counter\n\
         \x20       r = r & a.Bump(i) & \" \" & a.Bump(i) & \" \" & Make().Bump(i) & \" \"\n\
         \x20       Set a = Nothing\n        r = r & \"now \"\n\
         \x20       r = r & a.Bump(i)\n        r = r & Err.Number & \" \"\n        Err.Clear\n\
         \x20   Next i\nEnd Sub\n";
    assert_jit_matches_vm3(&[("Counter", class)], main);
}

/// A member reads and writes the elements of its own array fields in place, whatever happened
/// to the array since the member started.
#[test]
fn elements_of_array_fields_match_vm3() {
    for (ty, value, fixed) in [
        ("Double", "i / 4", false),
        ("Single", "i / 4", true),
        ("Long", "i * 70000", false),
        ("Integer", "i * 9", true),
        ("Byte", "i + 1", false),
        ("LongLong", "i * 5000000000^", false),
        ("Currency", "i / 8", true),
        ("Date", "i + 0.5", false),
        ("Boolean", "(i Mod 2 = 0)", false),
        ("String", "\"s\" & i", false),
        ("Variant", "i / 4", false),
    ] {
        let bounds = if fixed { "-1 To 6" } else { "" };
        let resize = if fixed {
            "Erase items"
        } else {
            "ReDim Preserve items(-1 To UBound(items) + 1)"
        };
        let make = if fixed { "" } else { "ReDim items(-1 To 6)" };
        let class = format!(
            "Private items({bounds}) As {ty}\nPrivate count As Long\n\
             Public Sub Make()\n    {make}\n    count = 0\nEnd Sub\n\
             Public Sub Fill()\n    Dim i As Long, x As {ty}\n\
             \x20   For i = LBound(items) To UBound(items)\n\
             \x20       x = {value}\n        items(i) = x\n        count = count + 1\n    Next i\nEnd Sub\n\
             Private Sub Resize()\n    {resize}\nEnd Sub\n\
             Public Function Read(ByVal at As Long, ByVal change As Boolean) As String\n\
             \x20   Dim x As {ty}\n    x = items(at)\n    Read = x & \",\"\n\
             \x20   If change Then Resize\n\
             \x20   items(at) = items(at - 1)\n    x = items(at)\n\
             \x20   Read = Read & x & \",\" & items(at + 1) & \",\" & TypeName(items(at)) & count\nEnd Function\n"
        );
        let main = "Public r As String\n\
             Sub Main()\n    Dim a As New Holder, b As New Holder, i As Long, s As String\n\
             \x20   On Error Resume Next\n\
             \x20   r = a.Read(1, False) & Err.Number & \" \"\n    Err.Clear\n\
             \x20   a.Fill\n    r = r & Err.Number & \" \"\n    Err.Clear\n    a.Make\n    b.Make\n\
             \x20   For i = 1 To 3\n        a.Fill\n        b.Fill\n\
             \x20       r = r & a.Read(i, False) & b.Read(i, True) & a.Read(i + 1, i = 2) & \" \"\n\
             \x20       s = \"none\"\n        s = a.Read(-1, False)\n        r = r & s & Err.Number & \" \"\n\
             \x20       Err.Clear\n        s = \"none\"\n        s = a.Read(40, False)\n\
             \x20       r = r & s & Err.Number & Err.Description & \" \"\n        Err.Clear\n\
             \x20   Next i\nEnd Sub\n";
        assert_jit_matches_vm3(&[("Holder", &class)], main);
    }
}

/// The same where the elements own what they hold: texts, null strings, objects and arrays
/// replace each other, and an element is stored in itself.
#[test]
fn owning_elements_of_array_fields_match_vm3() {
    let class = "Private texts() As String\nPrivate things() As Variant\n\
         Private Sub Class_Initialize()\n    ReDim texts(0 To 3)\n    ReDim things(0 To 3, 1 To 2)\nEnd Sub\n\
         Private Function Describe(ByVal v As Variant) As String\n\
         \x20   If IsObject(v) Then\n        Describe = \"obj\" & v.Count\n\
         \x20   ElseIf IsArray(v) Then\n        Describe = \"arr\" & UBound(v)\n\
         \x20   Else\n        Describe = TypeName(v) & v\n    End If\nEnd Function\n\
         Private Sub Join2(ByRef a() As String, ByRef s As String)\n\
         \x20   Dim i As Long\n    For i = LBound(a) To UBound(a)\n\
         \x20       s = s & a(i)\n        a(i) = a(i) & \"+\"\n        s = a(i)\n    Next i\nEnd Sub\n\
         Public Function Work(ByVal at As Long, ByVal value As Variant) As String\n\
         \x20   Dim s As String, v As Variant\n    On Error Resume Next\n\
         \x20   s = texts(at)\n    Work = s & (StrPtr(s) = 0) & (StrPtr(texts(at)) = 0) & Err.Number\n    Err.Clear\n\
         \x20   texts(at) = value\n    texts(at) = texts(at)\n    v = texts(at)\n\
         \x20   Work = Work & TypeName(v) & v & Err.Number\n    Err.Clear\n\
         \x20   texts(0) = texts(at) & at\n    texts(1) = vbNullString\n    s = texts(0)\n\
         \x20   Join2 texts, texts(2)\n    Join2 texts, s\n    Work = Work & s & Len(texts(1)) & Err.Number\n    Err.Clear\n\
         \x20   If IsObject(value) Then Set things(at, 1) = value Else things(at, 1) = value\n\
         \x20   Work = Work & Describe(things(at, 1)) & Err.Number\n    Err.Clear\n\
         \x20   things(at, 2) = things(at, 1)\n    things(at, 1) = things(at, 1)\n\
         \x20   Work = Work & Describe(things(at, 2)) & Err.Number\n    Err.Clear\n\
         \x20   things(at - 1, 2) = s\n    s = things(at, 2)\n    v = things(at, 2)\n\
         \x20   Work = Work & s & Describe(v) & Err.Number & \" \"\nEnd Function\n";
    let main = "Public r As String\n\
         Sub Main()\n    Dim a As New Holder, i As Long, c As New Collection\n    c.Add 7\n\
         \x20   For i = 0 To 5\n\
         \x20       r = r & a.Work(i Mod 5, \"t\" & i) & a.Work(1, i) & a.Work(2, Null) & a.Work(1, c)\n\
         \x20       r = r & a.Work(1, Array(1, 2)) & a.Work(2, c) & a.Work(1, vbNullString) & a.Work(1, Empty)\n\
         \x20   Next i\nEnd Sub\n";
    assert_jit_matches_vm3(&[("Holder", class)], main);
}

/// A result that fails reaches its field, element or record before the error does.
#[test]
fn a_failed_result_is_stored_before_its_error_as_on_vm3() {
    for ty in ["Double", "Single", "Date"] {
        for expression in [
            "x * y",
            "x / y",
            "x / (y - y)",
            "x + y * x",
            "(x / y) ^ -x",
            "1 / (x / (y - y))",
        ] {
            let class = format!(
                "Private held As {ty}\nPrivate older As {ty}\nPrivate calls As Long\n\
                 Public Sub Take(ByVal x As Double, ByVal y As Double)\n\
                 \x20   calls = calls + 1\n    held = {expression}\n    calls = calls + 100\n\
                 \x20   older = held * held\n    calls = calls + 1000\nEnd Sub\n\
                 Public Property Get Before() As {ty}\n    Before = older\nEnd Property\n\
                 Public Property Get Value() As {ty}\n    Value = held\nEnd Property\n\
                 Public Property Get Count() As Long\n    Count = calls\nEnd Property\n"
            );
            let main = format!(
                "Public r As String\nPublic v0 As {ty}, v1 As {ty}, v2 As {ty}\n\
                 Private Type Pair\n    d As {ty}\nEnd Type\n\
                 Sub Main()\n    Dim a As New Cell, e(1 To 6) As {ty}, p As Pair\n\
                 \x20   Dim i As Long, x As Double, y As Double\n    On Error Resume Next\n\
                 \x20   For i = 1 To 6\n\
                 \x20       x = Choose(i, 3, 1E+300, 1, 0, -2, 1E+20)\n\
                 \x20       y = Choose(i, 2, 1E+300, 0, 0, 1E-300, 1E+20)\n\
                 \x20       Err.Clear\n        a.Take x, y\n        v0 = a.Value\n\
                 \x20       r = r & Err.Number & \"/\" & a.Count & \"/\" & a.Before & \" \"\n\
                 \x20       Err.Clear\n        e(i) = {expression}\n        v1 = e(i)\n\
                 \x20       r = r & Err.Number & \" \"\n\
                 \x20       Err.Clear\n        e(i + 6) = {expression}\n\
                 \x20       r = r & Err.Number & \" \"\n\
                 \x20       Err.Clear\n        p.d = {expression}\n        v2 = p.d\n\
                 \x20       r = r & Err.Number & (v0 = v1) & (v1 = v2) & (v2 = 0) & \"; \"\n\
                 \x20   Next i\nEnd Sub\n"
            );
            assert_jit_matches_vm3(&[("Cell", &class)], &main);
        }
    }
}

/// Frameless code reads through the table of field cells. A large class can
/// have both inputs in that table, or one beyond it in the sparse store.
#[test]
fn a_member_can_read_distant_fields_of_a_large_class() {
    for count in [80, 300] {
        let fields: String = (0..count)
            .map(|i| format!("Private f{i} As Single\n"))
            .collect();
        let source = format!(
            r#"
{fields}
Private offset As Single
Public Sub Move(ByVal delta As Single)
    offset = delta
    f0 = 1.5
End Sub
Public Property Get Position() As Single
    Position = f0 + offset
End Property
Private Sub Class_Terminate()
    trace = trace & Position
End Sub
"#
        );
        assert_jit_matches_vm3(
            &[("Large", &source)],
            r#"
Public trace As String
Sub Main()
    Dim item As New Large, i As Long
    For i = 1 To 4
        item.Move i
        trace = trace & item.Position
    Next
    Set item = Nothing
End Sub
"#,
        );
    }
}
