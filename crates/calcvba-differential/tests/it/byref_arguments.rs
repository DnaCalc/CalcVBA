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

/// An argument that VBA passes as a copy goes back to the place it came from, whatever the
/// callee did to the variables that named the place.
#[test]
fn a_copied_byref_argument_returns_to_its_own_element() {
    let lines = said(
        r#"Public i As Long
Private Type Row
    Item As Collection
    Loose As Object
End Type
Private rows(1) As Row
Sub Main()
    Dim a(1) As Collection, b(1) As Object, m(1, 1) As Collection, k, o As New Rec
    Assign a(i): Pair "class", a(0), a(1)
    i = 0: Assign b(i): Pair "Object", b(0), b(1)
    i = 0: Assign m(i, 1 - i): Pair "two indexes", m(0, 1), m(1, 0)
    i = 0: Assign rows(i).Item: Pair "field", rows(0).Item, rows(1).Item
    i = 0: Assign rows(i).Loose: Pair "Object field", rows(0).Loose, rows(1).Loose
    o.Own
    Erase a: i = 0: o.Take a(i): Pair "member", a(0), a(1)
    Erase b: i = 0: o.Take b(i): Pair "member, Object", b(0), b(1)
    Erase a: i = 0: Assign x:=a(i): Pair "named", a(0), a(1)
    Erase a: i = 0: Assign a(Index()): Pair "function", a(0), a(1)
    Erase a: k = 0: AssignLocal a(k), k: Pair "Variant index", a(0), a(1)
    Set a(1) = New Collection: a(1).Add 42
    i = 0: Assign a(i): Say "the other keeps its item", a(1).Count
End Sub
Private Function Index() As Long
    Say "once"
    Index = i
End Function
Public Sub Assign(ByRef x As Collection)
    Set x = New Collection
    i = 1
End Sub
Private Sub AssignLocal(ByRef x As Collection, k)
    Set x = New Collection
    k = 1
End Sub
Public Sub Pair(ByVal what As String, x As Object, y As Object)
    Say what & ":", TypeName(x), TypeName(y)
End Sub
"#,
        r#"Private held(1) As Collection
Public Sub Own()
    i = 0
    Assign held(i)
    Pair "own array", held(0), held(1)
End Sub
Public Sub Take(ByRef x As Collection)
    Set x = New Collection
    i = 1
End Sub
"#,
    );
    assert_eq!(
        lines,
        [
            "class: Collection Nothing",
            "Object: Collection Nothing",
            "two indexes: Collection Nothing",
            "field: Collection Nothing",
            "Object field: Collection Nothing",
            "own array: Collection Nothing",
            "member: Collection Nothing",
            "member, Object: Collection Nothing",
            "named: Collection Nothing",
            "once",
            "function: Collection Nothing",
            "Variant index: Collection Nothing",
            "the other keeps its item 1",
        ]
    );
}

/// A late-bound call converts its arguments one after the other: after one that fails, no
/// default property of a later one is read. Each line has the error and the number of reads.
#[test]
fn a_failed_member_argument_stops_the_reads_after_it() {
    let lines = said(
        r#"Public reads As Long, changes As Long
Sub Main()
    Dim p As Object, missing As Object, s As String, n As Long
    Set p = New Rec
    On Error Resume Next
    p.Take "bad", p: Told "later"
    p.Take p, "bad": Told "earlier"
    p.Take 7, p: Told "good"
    p.Take p, p: Told "both"
    p.Take "bad", missing: Told "Nothing later"
    p.Take 7, missing: Told "Nothing"
    CallByName p, "Take", VbMethod, "bad", p: Told "by name"
    p.Take y:=p, x:="bad": Told "named"
    p.Cell("bad") = p: Told "Let"
    changes = 3: p.Take changes, p: Told "variable before"
    changes = 3: p.Take p, changes: Told "variable after"
    p.Three n, "bad", p: Told "ByRef"
    s = "1": p.Three s, 2, p: Told "other ByRef type"
    p.Three n, p, s: Told "other ByRef type later"
    CallByName p, "Three", VbMethod, n, p, s: Told "the same by name"
End Sub
Private Sub Told(ByVal what As String)
    Say what & ":", Err.Number, reads
    Err.Clear: reads = 0
End Sub
"#,
        r#"Public Sub Take(ByVal x As Long, ByVal y As Long)
    Say x, y
End Sub
Public Sub Three(x As Long, ByVal y As Long, z As Double)
End Sub
Public Property Let Cell(ByVal row As Long, ByVal value As Long)
End Property
Public Property Get Amount() As Long
    reads = reads + 1
    changes = 40
    Amount = 1
End Property
Attribute Amount.VB_UserMemId = 0
"#,
    );
    assert_eq!(
        lines,
        [
            "later: 13 0",
            "earlier: 13 1",
            "7 1",
            "good: 0 1",
            "1 1",
            "both: 0 2",
            "Nothing later: 13 0",
            "Nothing: 91 0",
            "by name: 13 0",
            "named: 13 0",
            "Let: 13 0",
            "3 1",
            "variable before: 0 1",
            "1 40",
            "variable after: 0 1",
            "ByRef: 13 0",
            "other ByRef type: 13 0",
            "other ByRef type later: 13 1",
            "the same by name: 13 1",
        ]
    );
}

/// A late-bound call finds a ByRef argument of another type only after every other argument is
/// worked out, and named arguments are worked out in the order written (Excel 16.0.20729,
/// 29 December 2026).
#[test]
fn a_wrong_byref_type_is_found_after_every_argument_is_worked_out() {
    let lines = said(
        r#"Private trace As String
Sub Main()
    Dim o As Object, s As String, v As Variant
    Set o = New Rec
    s = "text": v = "text"
    On Error Resume Next
    o.Take s, Seen("a"), Seen("b"): Told "first"
    o.TakeLast Seen("a"), Seen("b"), s: Told "last"
    o.Take v, Seen("a"), Seen("b"): Told "Variant"
    o.Take n:=s, b:=Seen("b"), a:=Seen("a"): Told "named first"
    o.TakeLast b:=Seen("b"), n:=s, a:=Seen("a"): Told "named middle"
    CallByName o, "Take", VbMethod, s, Seen("a"), Seen("b"): Told "by name first"
    CallByName o, "TakeLast", VbMethod, Seen("a"), Seen("b"), s: Told "by name last"
End Sub
Private Function Seen(ByVal what As String) As Variant
    trace = trace & what
    Seen = what
End Function
Private Sub Told(ByVal what As String)
    Say what & ":", Err.Number, trace
    Err.Clear: trace = ""
End Sub
"#,
        r#"Public Sub Take(ByRef n As Long, ByVal a As Variant, ByVal b As Variant)
End Sub
Public Sub TakeLast(ByVal a As Variant, ByVal b As Variant, ByRef n As Long)
End Sub
"#,
    );
    assert_eq!(
        lines,
        [
            "first: 13 ab",
            "last: 13 ab",
            "Variant: 13 ab",
            "named first: 13 ba",
            "named middle: 13 ba",
            "by name first: 13 ab",
            "by name last: 13 ab",
        ]
    );
}

/// An element or field of fixed length passed to a ByRef String parameter: the callee gets a String
/// of any length, and what it leaves is stored at the element's length. VM3 stored the whole text
/// in an array, and the JIT refused the call.
#[test]
fn a_fixed_length_element_keeps_its_length_after_a_call() {
    let lines = said(
        r#"Private Type Part
    Code As String * 4
End Type
Sub Main()
    Dim a(2) As String * 3, p As Part, q(1) As Part
    a(1) = "ab": Longer a(1): Say "<" & a(1) & ">"
    p.Code = "q": Longer p.Code: Say "<" & p.Code & ">"
    q(1).Code = "w": Longer q(1).Code: Say "<" & q(1).Code & ">"
End Sub
Private Sub Longer(ByRef s As String)
    Say Len(s)
    s = RTrim$(s) & "12345"
End Sub
"#,
        "",
    );
    assert_eq!(lines, ["3", "<ab1>", "4", "<q123>", "4", "<w123>"]);
}

/// A class's own variables passed to a ByRef Variant parameter change as a module's do; through
/// `Me.` a public one is a property, whose value is a copy.
#[test]
fn a_classes_own_variables_change_through_a_byref_variant() {
    let lines = said(
        "Sub Main()\nDim k As New Rec\nk.Go\nEnd Sub",
        r#"Private n As Long, f As String * 4, s As String, o As Object, c As Collection, a(2) As Long
Public p As Long
Public Sub Go()
    n = 1: SetTo n, "5": Say n, TypeName(n)
    f = "ab": SetTo f, "longer": Say f
    SetTo s, 12: Say s, TypeName(s)
    SetTo a(1), 5: Say a(1)
    Set o = New Collection: Drop o: Say o Is Nothing
    Set c = New Collection: Drop c: Say c Is Nothing
    SetTo p, 5: SetTo Me.p, 6: Say p
    On Error Resume Next
    SetTo n, "x": Say Err.Number, n
End Sub
Private Sub SetTo(ByRef v As Variant, ByVal value As Variant)
    v = value
End Sub
Private Sub Drop(ByRef v As Variant)
    Set v = Nothing
End Sub
"#,
    );
    let expected = [
        "5 Long",
        "long",
        "12 String",
        "5",
        "True",
        "True",
        "5",
        "13 5",
    ];
    assert_eq!(lines, expected);
}
