//! Comparison of two Variants that both hold a NaN, from Excel VBA's answers to the runtime
//! atlas (vra1-r1, Excel 16.0.20625, 2026-12-09; conv-edges 3461-3611, dc-759hh.4): they are
//! equal, where two typed Doubles holding a NaN raise Overflow (Excel, 2026-11-07).

use calcvba_differential::{Canon, Executor, run};

const TYPES: &str = "Private Type TWords\n    lo As Long\n    hi As Long\nEnd Type\n\
    Private Type TDouble\n    v As Double\nEnd Type\n\
    Public r As Variant\n";

/// `r` after `body` (with `a` and `b` two Variants holding the Double NaN 7FF8000000000000), or
/// the error number raised.
fn answer(exec: Executor, body: &str) -> Result<Canon, i32> {
    let source = format!(
        "{TYPES}Sub Main()\n    Dim w As TWords, x As TDouble, a As Variant, b As Variant\n\
         \x20   w.hi = &H7FF80000\n    LSet x = w\n    a = x.v\n    b = x.v\n{body}End Sub\n"
    );
    let outcome = run(exec, &source);
    assert!(outcome.unsupported.is_none(), "{exec:?} declined\n{source}");
    if outcome.raised {
        Err(outcome.err.number)
    } else {
        Ok(outcome.result.expect("completed run")[0].clone())
    }
}

#[test]
fn two_variant_nans_compare_equal_as_excel_vba() {
    for exec in [Executor::Vm3, Executor::Jit] {
        for (op, want) in [
            ("=", true),
            ("<>", false),
            ("<", false),
            (">", false),
            ("<=", true),
            (">=", true),
        ] {
            let body = format!("    r = (a {op} b)\n");
            assert_eq!(answer(exec, &body), Ok(Canon::Bool(want)), "{exec:?} {op}");
        }
        // Two typed Doubles holding a NaN raise Overflow (Excel, 2026-11-07:
        // native_execution_regressions' DisagreementSuite).
        let body = "    r = (x.v <> x.v)\n";
        assert_eq!(answer(exec, body), Err(6), "{exec:?} typed Doubles");
    }
}
