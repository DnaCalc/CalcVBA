//! Comparison of two Variants that both hold a NaN, from Excel VBA's answers to the runtime
//! atlas (vra1-r1, Excel 16.0.20625, 2026-12-09; conv-edges 3461-3611, dc-759hh.4): they are
//! equal, where two typed Doubles holding a NaN raise Overflow (Excel, 2026-11-07).

use calcvba_differential::{Canon, Executor, run, run_modules};
use calcvba_symbol::manifest::ModuleKind;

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

/// Class fields declared Double compare as typed Doubles: two holding a NaN raise Overflow,
/// read in the class (`x <> x`, and a UDT field's `t.v <> t.v`), through an object variable and
/// through an object field.
#[test]
fn two_double_class_fields_holding_a_nan_raise_overflow() {
    let types = "Private Type TWords\n    lo As Long\n    hi As Long\nEnd Type\n\
        Private Type TDouble\n    v As Double\nEnd Type\n";
    let class = format!(
        "{types}Public x As Double\n\
         Public inner As Holder\n\
         Private t As TDouble\n\
         Public Function Same() As Boolean\n\
         \x20   Same = (x <> x)\n\
         End Function\n\
         Public Function SameRecord() As Boolean\n\
         \x20   Dim w As TWords\n\
         \x20   w.hi = &H7FF80000\n\
         \x20   LSet t = w\n\
         \x20   SameRecord = (t.v <> t.v)\n\
         End Function\n"
    );
    for compare in [
        "c.Same()",
        "c.SameRecord()",
        "(c.x <> c.x)",
        "(c.inner.x = c.inner.x)",
    ] {
        let module = format!(
            "{types}Public r As Variant\n\
             Sub Main()\n\
             \x20   Dim w As TWords, x As TDouble, c As New Holder\n\
             \x20   Set c.inner = c\n\
             \x20   w.hi = &H7FF80000\n\
             \x20   LSet x = w\n\
             \x20   c.x = x.v\n\
             \x20   r = {compare}\n\
             End Sub\n"
        );
        for exec in [Executor::Vm3, Executor::Jit] {
            let outcome = run_modules(
                exec,
                &[
                    ("Main", ModuleKind::Procedural, module.as_str()),
                    ("Holder", ModuleKind::Class, class.as_str()),
                ],
                "VBAProject",
            );
            assert!(outcome.unsupported.is_none(), "{exec:?} declined {compare}");
            assert!(outcome.raised, "{exec:?} {compare} did not raise");
            assert_eq!(outcome.err.number, 6, "{exec:?} {compare}");
        }
    }
}
