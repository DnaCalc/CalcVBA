//! ByRef String parameters: the JIT gives its helpers the caller's own text to read, which must
//! survive a write to the variable it stands in.

use calcvba_differential::{Executor, canon, run, run_modules};
use calcvba_runtime::Variant;
use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};

const SOURCE: &str = r#"
Public seen As String
Private Type Part
    S As String
    N As Long
End Type
Private g As String
Private list(2) As String
Private p As Part
Private Sub Note(ByVal v As Variant)
    seen = seen & v & "|"
End Sub
Private Function Own(s As String) As String
    Dim t As String, u As String, v As Variant
    t = s: u = t & s: v = s
    Own = u & Len(s) & Left$(s, 1) & UCase$(s) & v & (s = t) & (s & "x" > t)
End Function
Private Function Twice(ByVal s As String) As String
    s = s & s: Twice = s
End Function
Private Sub Named(s As String)
    g = s: g = s & "1": g = s
    list(1) = s: list(1) = s & "2": list(1) = s
    p.S = s: p.S = s & "3": p.S = s
    Note s: Note Twice(s): Note g: Note list(1): Note p.S
End Sub
Private Sub Both(s As String, u As String)
    s = u & s: u = s: s = u & "!": Note s: Note u
End Sub
Private Function Grown(s As String) As Long
    Dim i As Long, t As String
    For i = 1 To 5: t = t & s: s = s & "a": t = t & s: Next
    Note t: Grown = Len(t)
End Function
Private Function Unset(s As String, Optional w As String, Optional ByVal x As String = "dx") As String
    Dim t As String
    Unset = "[" & s & t & w & x & "]" & StrPtr(t)
    If Len(s) = 0 Then Exit Function
    t = "k": Unset = Unset & t
End Function
Private Function Nothing1() As String
End Function
Private Sub Pointers(ByVal n As Long)
    Dim s As String, t As String, u As String
    s = "Hello": s = vbNullString: Note StrPtr(s)
    t = vbNullString: Note StrPtr(t)
    u = t: Note StrPtr(u): u = "": t = u: Note StrPtr(t) <> 0
    Note Pointer(u) <> 0: Note Pointer(vbNullString): Note Pointer("") <> 0
    Note StrPtr(Twice("")) <> 0: Note StrPtr(Nothing1())
    If n > 0 Then Pointers n - 1
End Sub
Private Function Pointer(ByVal s As String) As LongPtr
    Pointer = StrPtr(s)
End Function
Private Function Depth(s As String, ByVal n As Long) As String
    Dim t As String
    t = s & n
    If n > 0 Then Depth = Depth(t, n - 1) & t Else Depth = s
End Function
Sub Main()
    Dim a As String, b As String, i As Long
    Pointers 1
    a = "ab": b = "c"
    For i = 1 To 2
        Note Own(a): Note Own(b & "q")
        g = "gg": Named g: list(1) = "li": Named list(1): p.S = "ps": Named p.S: Named a
        Both a, b: Both a, a: Both g, list(1)
        a = "z": Note Grown(a): Note a
        Note Unset(a): Note Unset(Nothing1()): Note Unset(a, b, a): Note Len(Nothing1() & Nothing1())
        Note Depth(a, 3)
    Next
    Dim n As Long: n = 7
    Note Own(CStr(n))
End Sub
"#;

#[test]
fn the_callers_text_is_read_where_it_is() {
    let [vm3, jit] = [Executor::Vm3, Executor::Jit].map(|engine| {
        let outcome = run(engine, SOURCE);
        assert!(outcome.unsupported.is_none(), "{:?}", outcome.unsupported);
        outcome.result.expect("no error")
    });
    assert_eq!(jit, vm3);
    let start = "0|0|0|True|True|0|True|True|0|0|0|0|True|True|0|True|True|0|abab2aABabTrueTrue|cqcq2cCQcqTrueTrue|gg1|gg1gg1|gg1|gg1|gg1|li2|li2li2|li|li2|li2|ps3|ps3ps3|ps|ps|ps3|ab|abab|ab|ab|ab|cab!|cab|";
    let calcvba_differential::Canon::Str(seen) = &vm3[0] else {
        panic!("{:?}", vm3[0]);
    };
    assert!(seen.starts_with(start), "{seen}");
}

#[test]
fn an_object_keeps_the_text_it_already_has() {
    let class = r#"
Public Text As String
Private inner As String
Public Sub Init(s As String)
    inner = s: Text = s: Text = s & "+": inner = inner & Text
    Take inner: Take Text
End Sub
Private Sub Take(s As String)
    inner = s: inner = s & "i": Text = s: Text = s
End Sub
Public Function All() As String
    All = inner & "/" & Text
End Function
"#;
    let main = r#"
Public r As String
Sub Main()
    Dim o As New Holder, i As Long, s As String
    s = "s"
    For i = 1 To 3
        o.Init s: r = r & o.All & " ": s = o.Text: o.Init o.Text: r = r & o.All & " "
    Next
End Sub
"#;
    let [vm3, jit] = [Executor::Vm3, Executor::Jit].map(|engine| {
        let modules = [("Holder", Class, class), ("Main", Procedural, main)];
        let outcome = run_modules(engine, &modules, "Main");
        assert!(outcome.unsupported.is_none(), "{:?}", outcome.unsupported);
        outcome.result.expect("no error")
    });
    assert_eq!(jit, vm3);
    assert_ne!(vm3[0], canon(&Variant::from_string("")));
}
