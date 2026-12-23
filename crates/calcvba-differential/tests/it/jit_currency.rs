//! Currency arithmetic, comparisons and conversions, which the JIT does itself where 64 bits are
//! enough and leaves to the shared code elsewhere: the limits, and values halfway between two.

use calcvba_differential::{Executor, run};

const SOURCE: &str = r#"
Public seen As String
Private Sub Note(ByVal v As Variant)
    seen = seen & TypeName(v) & " " & v & " " & Err.Number & "|"
    Err.Clear
End Sub
Private Function Amounts() As Variant
    Amounts = Array("0", "0.0001", "-0.0001", "0.00005", "1", "-1", "0.5", "1.5", "2.5", "-2.5", _
        "0.0003", "12.35", "-7.7777", "32767.5", "-32768.5", "2147483647.5", "-2147483648.4999", _
        "900719925474.0992", "900719925474.0993", "-900719925474.0993", "30000000", "9999999.9999", _
        "922337203685477.5807", "-922337203685477.5808")
End Function
Private Sub Pair(ByVal a As Currency, ByVal b As Currency)
    Dim c As Currency, d As Double
    On Error Resume Next
    c = 7: c = a + b: Note c
    c = 7: c = a - b: Note c
    c = 7: c = a * b: Note c
    c = 7: c = a / b: Note c
    d = 7: d = a / b: Note d
    d = 7: d = a * 1.15 + b: Note d
    Note a < b: Note a >= b: Note a = b
End Sub
Private Sub Mixed(ByVal a As Currency, ByVal n As Long, ByVal i As Integer, ByVal x As Double)
    Dim c As Currency, k As Long, m As Integer, d As Double, s As Single
    On Error Resume Next
    c = 7: c = a + n: Note c
    c = 7: c = i - a: Note c
    c = 7: c = a * n: Note c
    c = 7: c = a * x: Note c
    c = 7: c = a / i: Note c
    c = 7: c = n / 7: Note c
    c = 7: c = a * 0.5: Note c
    c = 7: c = x: Note c
    s = x: c = 7: c = s: Note c
    c = 7: c = n: Note c
    c = 7: c = -a: Note c
    d = 7: d = a: Note d
    k = 7: k = a: Note k
    m = 7: m = a: Note m
    s = 7: s = a * x: Note s
    k = 7: k = a * x: Note k
    Note a > n: Note i <= a: Note n = a: Note a <> i
End Sub
Private Sub ThroughARef(c As Currency, ByVal n As Long)
    On Error Resume Next
    c = c * n: Note c
    c = c + 0.5@: Note c
End Sub
Private Function Total(ByVal n As Long, ByVal price As Currency, ByVal rate As Double) As Currency
    Dim i As Long
    For i = 1 To n
        Total = Total + price * i
        If Total > 1000 Then Total = Total - 1000
        Total = Total * rate
    Next
End Function
Sub Main()
    Dim all As Variant, i As Long, j As Long, n As Variant, v As Variant
    all = Amounts()
    For i = 0 To UBound(all)
        For j = 0 To UBound(all)
            Pair CCur(all(i)), CCur(all(j))
        Next
    Next
    n = Array(0, 1, -1, 3, 32767, -32768, 100000, 2147483647, -2147483647)
    For i = 0 To UBound(all)
        For j = 0 To UBound(n)
            Mixed CCur(all(i)), n(j), IIf(Abs(n(j)) < 32768, n(j), 9), Val(all(j + 10)) * 1.1
        Next
        Dim c As Currency
        c = CCur(all(i)): ThroughARef c, 3: Note c
        v = CCur(all(i)): ThroughARef CCur(v), 30000
    Next
    Note Total(500, 1.35, 0.9971)
    Note Total(50, -0.0001, 1.5)
End Sub
"#;

#[test]
fn currency_is_the_same_on_both_engines() {
    let vm3 = run(Executor::Vm3, SOURCE);
    let jit = run(Executor::Jit, SOURCE);
    for outcome in [&vm3, &jit] {
        assert!(outcome.unsupported.is_none(), "{:?}", outcome.unsupported);
        assert!(!outcome.raised, "{:?}", outcome.err);
    }
    let [vm3, jit] = [&vm3, &jit].map(|outcome| format!("{:?}", outcome.result));
    for (at, (vm3, jit)) in vm3.split('|').zip(jit.split('|')).enumerate() {
        assert_eq!(jit, vm3, "value {at}");
    }
    assert_eq!(jit, vm3);
    assert!(vm3.matches('|').count() > 9_000, "{}", vm3.len());
    // An overflow leaves the variable alone.
    assert!(vm3.contains("Currency 7 6|"));
}
