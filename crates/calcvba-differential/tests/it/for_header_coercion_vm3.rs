//! vm3 `For` headers coerce start/end/step expressions to the declared counter type.
//!
//! Ordinary assignments already coerce values stored in declared scalar variables.
//! `For i = start To limit Step step` must do the same one-time header coercion,
//! otherwise string-valued numeric bounds or fractional Integer headers reach the
//! VM as raw Variants and diverge from VBA loop semantics.

use calcvba_differential::{Canon, Executor, RunOutcome, canon, run};
use calcvba_runtime::Variant;

fn run_main(decls: &str, body: &str) -> RunOutcome {
    let source = format!("Public r As Variant\nSub Main()\n{decls}{body}End Sub\n");
    run(Executor::Vm3, &source)
}

fn assert_first(decls: &str, body: &str, expected: &Canon) {
    let outcome = run_main(decls, body);
    assert!(
        outcome.unsupported.is_none(),
        "unsupported: {:?}",
        outcome.unsupported
    );
    let snap = outcome.result.unwrap_or_else(|e| panic!("run failed: {e}"));
    assert_eq!(snap.first(), Some(expected), "{snap:?}");
}

#[test]
fn long_counter_coerces_string_bound_and_default_step() {
    assert_first(
        "    Dim i As Long\n    Dim total As Long\n",
        "    For i = 1 To \"3\"\n        total = total + i\n    Next i\n    r = total\n",
        &canon(&Variant::from_i32(6)),
    );
}

#[test]
fn long_counter_coerces_string_start_limit_and_step() {
    assert_first(
        "    Dim i As Long\n    Dim total As Long\n",
        "    For i = \"1\" To \"5\" Step \"2\"\n        total = total + i\n    Next i\n    r = total\n",
        &canon(&Variant::from_i32(9)),
    );
}

#[test]
fn integer_counter_coerces_fractional_header_once() {
    assert_first(
        "    Dim i As Integer\n    Dim seen As String\n",
        "    For i = 1.6 To 5.4 Step 2.1\n        seen = seen & CStr(i) & \",\"\n    Next i\n    r = seen\n",
        &canon(&Variant::from_string("2,4,")),
    );
}

#[test]
fn double_single_currency_and_byte_counters_run_on_both_engines() {
    // A Double, Single or Currency counter steps in the runtime's widening arithmetic, and a
    // Byte counter without Step adds the Integer 1: the JIT declined each whole module.
    // `r` is the pass count and four times the final counter.
    let cases = [
        ("Double", "For k = 0 To 1 Step 0.25", "5:5"),
        ("Double", "For k = 1 To 3", "3:16"),
        ("Single", "For k = 0 To 1 Step 0.25", "5:5"),
        ("Single", "For k = 3 To 1 Step -1", "3:0"),
        ("Currency", "For k = 0 To 1 Step 0.25", "5:5"),
        ("Currency", "For k = 1 To 3", "3:16"),
        ("Byte", "For k = 1 To 3", "3:16"),
    ];
    for (ty, header, expected) in cases {
        let source = format!(
            "Public r As Variant\nSub Main()\n    Dim k As {ty}, n As Long\n    {header}\n        n = n + 1\n    Next\n    r = n & \":\" & (k * 4)\nEnd Sub\n"
        );
        for executor in [Executor::Vm3, Executor::Jit] {
            let outcome = run(executor, &source);
            assert!(
                outcome.unsupported.is_none(),
                "{executor:?} {ty} {header}: {:?}",
                outcome.unsupported
            );
            let snap = outcome
                .result
                .unwrap_or_else(|e| panic!("{executor:?} {ty} {header}: {e}"));
            assert_eq!(
                snap.first(),
                Some(&canon(&Variant::from_string(expected.to_string()))),
                "{executor:?} {ty} {header}"
            );
        }
    }
    // A Byte counter that passes 255 overflows at the increment, on both engines.
    let source = "Public r As Variant\nSub Main()\n    Dim k As Byte\n    For k = 254 To 255\n        r = k\n    Next\nEnd Sub\n";
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run(executor, source);
        assert!(outcome.unsupported.is_none(), "{executor:?}");
        assert_eq!(outcome.err.number, 6, "{executor:?}");
    }
}
