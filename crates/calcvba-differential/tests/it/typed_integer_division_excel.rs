//! `\` and `Mod` on typed operands, from Excel VBA's answers to the runtime atlas's
//! typed-shape set (vra1-r1, Excel 16.0.20625, 2026-12-09; dc-759hh.4).

use calcvba_differential::{Canon, Executor, canon, run};
use calcvba_runtime::Variant;

/// `r` after `Main` on each backend, or the error number it raised.
fn answers(body: &str) -> [Result<Canon, i32>; 2] {
    let source = format!("Public r As Variant\nSub Main()\n{body}End Sub\n");
    [Executor::Vm3, Executor::Jit].map(|exec| {
        let outcome = run(exec, &source);
        assert!(
            outcome.unsupported.is_none(),
            "{exec:?} declined: {:?}\n{source}",
            outcome.unsupported
        );
        if outcome.raised {
            Err(outcome.err.number)
        } else {
            let snap = outcome
                .result
                .unwrap_or_else(|e| panic!("{exec:?} run failed: {e}\n{source}"));
            Ok(snap[0].clone())
        }
    })
}

/// Typed `Long` and `Integer` minimum `Mod -1` is Overflow (typed-shape Mod:LL, Mod:II and
/// their `Mod=` forms); held in Variants the same values give 0 (maths-edges.1632).
#[test]
fn typed_minimum_mod_minus_one_overflows_as_excel_vba() {
    for body in [
        "    Dim l1 As Long, l2 As Long\n    l1 = -2147483647 - 1: l2 = -1\n    r = l1 Mod l2\n",
        "    Dim l1 As Long, l2 As Long\n    l1 = -2147483647 - 1: l2 = -1\n    l1 = l1 Mod l2\n    r = l1\n",
        "    Dim i1 As Integer, i2 As Integer\n    i1 = -32767 - 1: i2 = -1\n    r = i1 Mod i2\n",
        "    Dim i1 As Integer, i2 As Integer\n    i1 = -32767 - 1: i2 = -1\n    i1 = i1 Mod i2\n    r = i1\n",
    ] {
        assert_eq!(answers(body), [Err(6), Err(6)], "{body}");
    }
    let zero = canon(&Variant::from_i32(0));
    for body in [
        "    Dim l1 As Long, l2 As Long\n    l1 = -2147483647 - 1: l2 = 1\n    r = l1 Mod l2\n",
        "    Dim l1 As Long, l2 As Long\n    l1 = -2147483647: l2 = -1\n    r = l1 Mod l2\n",
    ] {
        assert_eq!(
            answers(body),
            [Ok(zero.clone()), Ok(zero.clone())],
            "{body}"
        );
    }
    let izero = canon(&Variant::from_i16(0));
    let body = "    Dim v1 As Variant, v2 As Variant\n    v1 = CInt(-32767) - 1: v2 = CInt(-1)\n    r = v1 Mod v2\n";
    assert_eq!(answers(body), [Ok(izero.clone()), Ok(izero)], "{body}");
}

/// `Boolean \ String` and `Boolean Mod String` read the String as CBool does and answer a
/// Boolean (typed-shape \:BS, Mod:BS and their `\=` and `Mod=` forms): True \ "2.5" is
/// -1 \ -1, so True. `String \ Boolean` stays a Long (\:SB).
#[test]
fn boolean_by_text_reads_the_text_as_cbool_as_excel_vba() {
    let t = Ok(canon(&Variant::from_bool(true)));
    let f = Ok(canon(&Variant::from_bool(false)));
    let cases = [
        ("True", "\\", "\"2.5\"", t.clone()),
        ("False", "\\", "\"2.5\"", f.clone()),
        ("True", "Mod", "\"2.5\"", f.clone()),
        ("True", "\\", "\"True\"", t.clone()),
        ("False", "\\", "\"2147483648\"", f),
        ("True", "\\", "\"0.1\"", t),
        ("False", "\\", "\"-0\"", Err(11)),
        ("False", "\\", "\"x\"", Err(13)),
        ("True", "Mod", "vbNullString", Err(5)),
    ];
    for (b, op, s, want) in cases {
        let decl = "    Dim b1 As Boolean, s2 As String\n";
        let body = format!("{decl}    b1 = {b}: s2 = {s}\n    r = b1 {op} s2\n");
        assert_eq!(answers(&body), [want.clone(), want.clone()], "{body}");
        let body = format!("{decl}    b1 = {b}: s2 = {s}\n    b1 = b1 {op} s2\n    r = b1\n");
        assert_eq!(answers(&body), [want.clone(), want], "{body}");
    }
    let long = Ok(canon(&Variant::from_i32(-2)));
    let body =
        "    Dim s1 As String, b2 As Boolean\n    s1 = \"2.5\": b2 = True\n    r = s1 \\ b2\n";
    assert_eq!(answers(body), [long.clone(), long], "{body}");
}
