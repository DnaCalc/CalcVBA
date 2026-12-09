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
