//! Procedures that write their ByRef numbers, or read the arrays and records they are given, run
//! without a frame where nothing they write can be something else they use. The caller sees what
//! it sees on VM3 whether they do or not.

use calcvba_differential::{Executor, run};

/// `body` runs three times, so that every procedure has its machine code for the later ones, and
/// notes what it saw.
fn check(declarations: &str, body: &str, expected: &str) {
    let source = format!(
        "Private Type Pt\n    X As Double\n    N As Long\n    V() As Long\n    F(1 To 3) As Integer\n\
         \x20   S As String\nEnd Type\nPublic seen As String\nPrivate g As Long, gd As Double\n\
         Private Sub Note(ByVal v As Variant)\n    seen = seen & v & \" \"\nEnd Sub\n{declarations}\
         Private Sub Body()\n{body}End Sub\n\
         Sub Main()\n    Dim turn As Long\n    For turn = 1 To 3\n        seen = \"\": g = 0: gd = 0\n\
         \x20       Body\n    Next turn\nEnd Sub\n"
    );
    let vm3 = run(Executor::Vm3, &source);
    let jit = run(Executor::Jit, &source);
    for outcome in [&vm3, &jit] {
        assert!(outcome.unsupported.is_none(), "{:?}", outcome.unsupported);
        assert!(!outcome.raised, "{:?}\n{source}", outcome.err);
    }
    assert_eq!(jit.result, vm3.result, "snapshot mismatch\n{source}");
    let values = format!("{:?}", jit.result);
    assert!(values.contains(expected), "{values} has no {expected:?}");
}

const SWAP: &str = "Private Sub Sw(a As Long, b As Long)\n    Dim t As Long\n    t = a: a = b: b = t\n\
    End Sub\n";

#[test]
fn a_number_written_through_a_parameter_reaches_the_variable() {
    check(
        &format!(
            "{SWAP}Private Sub Add(total As Double, ByVal x As Double)\n    total = total + x\n\
             End Sub\n\
             Private Function Halve(n As Long) As Boolean\n    Halve = n Mod 2 = 0\n\
             \x20   If Halve Then n = n \\ 2\nEnd Function\n\
             Private Sub Both(a As Long, b As Long)\n    Sw a, b\n    a = a + 1\nEnd Sub\n\
             Private Sub Kinds(b As Byte, i As Integer, s As Single, c As Currency, d As Date, _\n\
             \x20       f As Boolean, q As LongLong)\n    b = b + 1: i = -i: s = s / 2: c = c * 2: d = d + 1\n\
             \x20   f = Not f: q = q + 1\nEnd Sub\n\
             Private Sub Through(a As Long, b As Long)\n    Sw a, b\n    Note a: Note b\nEnd Sub\n"
        ),
        "    Dim u As Long, w As Long, d As Double, n As Long, i As Long\n\
         \x20   Dim by As Byte, it As Integer, sg As Single, cu As Currency, da As Date, bo As Boolean, ll As LongLong\n\
         \x20   u = 1: w = 2\n    Sw u, w: Note u: Note w\n    Sw u, u: Note u\n    Sw (u), w: Note u: Note w\n\
         \x20   For i = 1 To 3: Add d, i: Next i: Note d\n\
         \x20   n = 40\n    Do While Halve(n): Note n: Loop\n\
         \x20   Both u, w: Note u: Note w\n    Both u, u: Note u\n    Through u, w: Note u\n    Through w, w: Note w\n\
         \x20   by = 7: it = 8: sg = 3: cu = 1.25: da = 5: ll = 9\n\
         \x20   Kinds by, it, sg, cu, da, bo, ll\n    Kinds by, it, sg, cu, da, bo, ll\n\
         \x20   Note by: Note it: Note sg: Note cu: Note CDbl(da): Note bo: Note ll\n",
        "2 1 2 2 2 6 20 10 5 3 2 4 2 4 2 4 4 4 9 8 0.75 5 7 False 11 ",
    );
}

#[test]
fn elements_and_fields_change_where_they_are() {
    check(
        SWAP,
        "    Dim l(1 To 3) As Long, p As Pt, q(1 To 2) As Pt, i As Long, v As Variant\n\
         \x20   l(1) = 1: l(2) = 2: l(3) = 3\n    Sw l(1), l(2): Note l(1): Note l(2)\n\
         \x20   i = 3: Sw l(i), l(i): Note l(3)\n    Sw l(3), i: Note l(3): Note i\n    i = 2: Sw i, l(i): Note i: Note l(2)\n\
         \x20   p.N = 5: q(2).N = 6\n    Sw p.N, q(2).N: Note p.N: Note q(2).N\n    Sw p.N, p.N: Note p.N\n\
         \x20   ReDim p.V(2): p.V(1) = 9\n    Sw p.V(0), p.V(1): Note p.V(0): Note p.V(1)\n\
         \x20   g = 4: Sw g, l(1): Note g: Note l(1)\n\
         \x20   ReDim v(2) As Long: v(0) = 8: Sw CLng(v(0)), l(3): Note v(0): Note l(3)\n",
        "2 1 3 3 3 1 2 6 5 6 9 0 2 4 8 8 ",
    );
}

#[test]
fn what_a_procedure_reads_twice_is_one_variable() {
    check(
        "Private Sub Same(a As Long, b As Long)\n    a = a + 1\n    b = b + a\n    a = a + b\nEnd Sub\n\
         Private Sub Reads(a As Long, b As Long)\n    a = a + 1\n    If b = a Then a = 100\nEnd Sub\n\
         Private Sub AndG(a As Long)\n    a = a + 1\n    a = a + g\nEnd Sub\n\
         Private Sub ToG(a As Long)\n    g = g + 1\n    g = g + a\nEnd Sub\n\
         Private Function First(a() As Long, x As Long) As Long\n    x = 50\n    First = a(1)\nEnd Function\n\
         Private Function Fld(p As Pt, x As Long) As Long\n    x = 60\n    Fld = p.N\nEnd Function\n\
         Private Sub Pass(a As Long, b As Long)\n    Same a, b\nEnd Sub\n\
         Private Sub PassG(a As Long)\n    AndG a\nEnd Sub\n",
        "    Dim u As Long, l(1 To 2) As Long, p As Pt, w As Long\n\
         \x20   u = 1: Same u, u: Note u\n    l(1) = 1: Same l(1), l(1): Note l(1)\n    Same l(1), l(2): Note l(1): Note l(2)\n\
         \x20   u = 1: Pass u, u: Note u\n    u = 1: w = 1: Pass u, w: Note u: Note w\n    l(2) = 1: Pass l(2), l(2): Note l(2)\n\
         \x20   u = 1: Reads u, u: Note u\n    l(1) = 1: Reads l(1), l(1): Note l(1)\n    u = 1: w = 2: Reads u, w: Note u\n\
         \x20   g = 5: AndG g: Note g\n    PassG g: Note g\n    u = 1: AndG u: Note u\n    ToG g: Note g\n    ToG u: Note g\n\
         \x20   Note First(l, l(1)): Note l(1)\n    Note First(l, u): Note u\n\
         \x20   Note Fld(p, p.N): Note p.N\n    p.N = 3: Note Fld(p, u): Note u\n",
        "8 8 18 9 8 5 3 8 100 100 100 12 26 28 54 83 50 50 50 50 60 60 3 60 ",
    );
}

#[test]
fn arrays_and_records_are_read_in_place() {
    check(
        "Private Function Total(a() As Double) As Double\n    Dim i As Long\n\
         \x20   For i = LBound(a) To UBound(a): Total = Total + a(i): Next i\nEnd Function\n\
         Private Function At(a() As Long, ByVal i As Long, ByVal j As Long) As Long\n    At = a(i, j)\nEnd Function\n\
         Private Function Inner(a() As Double, ByVal i As Long) As Double\n    Inner = Total(a) * a(i)\nEnd Function\n\
         Private Function Size(p As Pt) As Double\n    Size = p.X * p.N + p.F(2)\nEnd Function\n\
         Private Function Deep(p As Pt, ByVal i As Long) As Long\n    Deep = p.V(i) + UBound(p.V)\nEnd Function\n\
         Private Function Of(q() As Pt, ByVal i As Long) As Double\n    Of = q(i).X\nEnd Function\n\
         Private Function Twice(p As Pt) As Double\n    Twice = Size(p) * 2\nEnd Function\n",
        "    Dim a(1 To 3) As Double, b() As Double, m(1 To 2, 0 To 2) As Long, p As Pt, q(1 To 2) As Pt, v As Variant\n\
         \x20   a(1) = 0.5: a(2) = 1.5: a(3) = 4\n    Note Total(a): Note Inner(a, 3)\n\
         \x20   ReDim b(-1 To 1): b(-1) = 7: Note Total(b)\n    m(2, 1) = 21: m(1, 2) = 12: Note At(m, 2, 1): Note At(m, 1, 2)\n\
         \x20   p.X = 1.5: p.N = 4: p.F(2) = 3: Note Size(p): Note Twice(p)\n\
         \x20   ReDim p.V(5): p.V(4) = 8: Note Deep(p, 4)\n    q(2) = p: q(2).X = 2.5: Note Of(q, 2): Note Size(q(2)): Note Of(q, 1)\n",
        "6 24 7 21 12 9 18 13 2.5 13 0 ",
    );
}

#[test]
fn a_failure_leaves_what_the_ordinary_call_leaves() {
    check(
        "Private Function Total(a() As Double) As Double\n    Dim i As Long\n\
         \x20   For i = LBound(a) To UBound(a): Total = Total + a(i): Next i\nEnd Function\n\
         Private Function One(a() As Double, ByVal i As Long) As Double\n    One = a(i)\nEnd Function\n\
         Private Sub Two(n As Long, a() As Double, ByVal i As Long)\n    Dim x As Double\n    n = n + 1: x = a(i): n = n + 1\nEnd Sub\n\
         Private Sub Grow(n As Long)\n    n = n + 1\n    n = n * n * 100000\nEnd Sub\n\
         Private Function V(p As Pt, ByVal i As Long) As Long\n    V = p.V(i)\nEnd Function\n",
        "    Dim a(1 To 3) As Double, b() As Double, n As Long, l(1) As Long, p As Pt, x As Double\n\
         \x20   On Error Resume Next\n    x = One(a, 4): Note Err.Number: Err.Clear\n    x = Total(b): Note Err.Number: Err.Clear\n\
         \x20   x = One(b, 1): Note Err.Number: Err.Clear\n    Two n, a, 9: Note Err.Number: Note n: Err.Clear\n\
         \x20   n = 200: Grow n: Note Err.Number: Note n: Err.Clear\n    l(1) = 200: Grow l(1): Note Err.Number: Note l(1): Err.Clear\n\
         \x20   Grow l(2): Note Err.Number: Err.Clear\n    x = V(p, 0): Note Err.Number: Err.Clear\n",
        "9 9 9 9 1 6 201 6 201 9 9 ",
    );
}

#[test]
fn members_take_variables_too() {
    use calcvba_differential::run_modules;
    use calcvba_symbol::manifest::ModuleKind;
    let class = "Private mN As Long\nPublic Items As Long\n\
        Public Sub Take(n As Long)\n    mN = mN + n\n    n = mN\nEnd Sub\n\
        Public Function Pick(a() As Long, ByVal i As Long) As Long\n    mN = mN + 1\n    Pick = a(i) + mN\nEnd Function\n\
        Public Function Own() As Long\n    Take mN\n    Own = mN\nEnd Function\n";
    let main = "Public seen As String\nPublic Function Main() As String\n    Dim c As New Box, n As Long, l(1 To 2) As Long, turn As Long\n\
        \x20   For turn = 1 To 3\n        n = 3: c.Take n: seen = seen & n & \" \"\n        l(2) = 10: c.Take l(2): seen = seen & l(2) & \" \"\n\
        \x20       seen = seen & c.Pick(l, 2) & \" \" & c.Own() & \" \"\n        c.Items = 5: c.Take c.Items: seen = seen & c.Items & \" \"\n\
        \x20   Next turn\n    Main = seen\nEnd Function\n";
    let modules = [
        ("Box", ModuleKind::Class, class),
        ("Main", ModuleKind::Procedural, main),
    ];
    let [vm3, jit] =
        [Executor::Vm3, Executor::Jit].map(|engine| run_modules(engine, &modules, "Main"));
    assert!(jit.unsupported.is_none(), "{:?}", jit.unsupported);
    assert!(!vm3.raised, "{:?}", vm3.err);
    assert_eq!(jit.raised, vm3.raised);
    assert_eq!(jit.result, vm3.result);
}

#[test]
fn what_is_written_into_an_array_or_a_record_is_there() {
    check(
        "Private Sub SetA(a() As Long, ByVal i As Long)\n    a(i) = a(i) + 1\nEnd Sub\n\
         Private Sub SwapIn(a() As Long, ByVal i As Long, ByVal j As Long)\n    Dim t As Long\n\
         \x20   t = a(i): a(i) = a(j): a(j) = t\nEnd Sub\n\
         Private Sub Bump(p As Pt)\n    p.X = p.X + 0.5: p.N = p.N + 1: p.F(2) = p.F(2) - 1\nEnd Sub\n\
         Private Sub Copy(a As Pt, b As Pt)\n    a.N = a.N + 1\n    b.N = b.N + a.N\n    a.N = a.N + b.N\nEnd Sub\n\
         Private Sub Kinds(b() As Byte, i() As Integer, s() As Single, f() As Boolean, c() As Currency)\n\
         \x20   b(1) = b(1) + 1: i(1) = i(1) - 1: s(1) = s(1) / 2: f(1) = Not f(1): c(1) = c(1) * 2\nEnd Sub\n\
         Private Sub Both(a() As Long, n As Long)\n    a(1) = 70\n    n = n + a(1)\nEnd Sub\n\
         Private Sub Reads(a() As Long, n As Long)\n    a(1) = 80\n    a(2) = n\nEnd Sub\n\
         Private Sub Of(q() As Pt, ByVal i As Long)\n    q(i).N = q(i).N + 2\nEnd Sub\n\
         Private Sub OneOf(a() As Long, ByVal which As Boolean)\n    If which Then a(1) = 1 Else a(2) = 2\n    a(1) = a(1) + 10\nEnd Sub\n\
         Private Sub Outer(a() As Long)\n    SetA a, 1\n    a(2) = a(1)\nEnd Sub\n",
        "    Dim l(1 To 2) As Long, p As Pt, q(1 To 2) As Pt\n\
         \x20   Dim b(1) As Byte, i(1) As Integer, s(1) As Single, f(1) As Boolean, c(1) As Currency\n\
         \x20   SetA l, 2: SetA l, 2: Note l(2)\n    l(1) = 5: SwapIn l, 1, 2: Note l(1): Note l(2)\n    SwapIn l, 2, 2: Note l(2)\n\
         \x20   Bump p: Bump p: Note p.X: Note p.N: Note p.F(2)\n    Bump q(2): Note q(2).X: Note q(1).N\n\
         \x20   Copy p, q(2): Note p.N: Note q(2).N\n    Copy p, p: Note p.N\n\
         \x20   b(1) = 3: i(1) = 3: s(1) = 3: c(1) = 1.5\n    Kinds b, i, s, f, c: Note b(1): Note i(1): Note s(1): Note f(1): Note c(1)\n\
         \x20   Both l, l(1): Note l(1)\n    Both l, l(2): Note l(2)\n    Reads l, l(1): Note l(1): Note l(2)\n\
         \x20   Of q, 2: Of q, 2: Note q(2).N\n    OneOf l, True: Note l(1)\n    OneOf l, False: Note l(1): Note l(2)\n\
         \x20   Outer l: Note l(1): Note l(2)\n",
        "2 2 5 5 1 2 -2 0.5 0 7 4 32 4 2 1.5 True 3 140 75 80 80 8 11 21 2 22 22 ",
    );
}

#[test]
fn a_call_that_fails_is_done_once() {
    check(
        "Private Sub First(a() As Long, ByVal i As Long, ByVal j As Long)\n    a(i) = a(i) + 1\n    a(i) = a(i) + 1\n\
         \x20   a(j) = a(j) + 1\nEnd Sub\n\
         Private Sub Rec(p As Pt, ByVal by As Long)\n    p.N = p.N + 1: p.X = p.X + 1: p.F(1) = p.F(1) + 1\n    p.N = p.N \\ by\nEnd Sub\n\
         Private Sub Mixed(b() As Byte, f() As Boolean, ByVal i As Long)\n    b(1) = b(1) + 100: f(1) = Not f(1)\n    b(i) = b(i) + 100\nEnd Sub\n\
         Private Sub Calls(a() As Long, ByVal i As Long)\n    a(0) = a(0) + 1\n    a(1) = Inner(a, i)\nEnd Sub\n\
         Private Function Inner(a() As Long, ByVal i As Long) As Long\n    Inner = a(i) + a(0)\nEnd Function\n",
        "    Dim l(2) As Long, p As Pt, b(1) As Byte, f(1) As Boolean, n As Long\n    On Error Resume Next\n\
         \x20   For n = 1 To 3\n        First l, 1, 9: Note Err.Number: Err.Clear\n        First l, 9, 1: Note Err.Number: Err.Clear\n\
         \x20       First l, 1, 2\n    Next n\n    Note l(1): Note l(2)\n\
         \x20   For n = 0 To 2: Rec p, n: Note Err.Number: Err.Clear: Next n\n    Note p.N: Note p.X: Note p.F(1)\n\
         \x20   For n = 1 To 3: Mixed b, f, 0: Note Err.Number: Err.Clear: Next n\n    Note b(0): Note b(1): Note f(1)\n\
         \x20   For n = 1 To 3: Calls l, n: Note Err.Number: Err.Clear: Next n\n    Note l(0): Note l(1)\n",
        "9 9 9 9 9 9 12 3 11 0 0 1 3 3 0 0 6 200 200 False 0 0 9 3 5 ",
    );
}

#[test]
fn the_result_of_a_call_with_an_element_arrives_the_first_time_too() {
    check(
        "Private Function Less(ByVal a As Long, b As Long, c As Long) As Long\n    c = c + 1\n    Less = a - b\nEnd Function\n",
        "    Dim l(2) As Long, n As Long, d As Double\n    n = 2: d = Less(3, n, l(1)): Note d: Note l(1)\n    d = Less(5, l(1), l(2)): Note d\n",
        "1 1 4 ",
    );
}
