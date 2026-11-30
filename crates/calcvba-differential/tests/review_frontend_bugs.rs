//! dc-a7niy: front-end bugs claimed by the architecture review (dc-qgjfq), each reproduced on
//! VM3 and the JIT. Expected values are VBA's documented behaviour.

use calcvba_differential::{Canon, Executor, canon, run};
use calcvba_runtime::Variant;

fn check(source: &str, expected: &str) {
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run(executor, source);
        assert!(
            outcome.unsupported.is_none(),
            "{executor:?} unsupported: {:?}",
            outcome.unsupported
        );
        let snap = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?} run failed: {e}"));
        let want: Canon = canon(&Variant::from_string(expected));
        assert_eq!(snap.first(), Some(&want), "{executor:?} {snap:?}");
    }
}

#[test]
fn select_case_is_after_comma_is_not_widened() {
    check(
        "Public r As Variant\nSub Main()\n    Dim x As Long\n    x = 5\n    Select Case x\n    Case 1, Is > 10\n        r = \"hit\"\n    Case Else\n        r = \"else\"\n    End Select\nEnd Sub\n",
        "else",
    );
}

#[test]
fn select_case_second_is_clause_is_kept() {
    check(
        "Public r As Variant\nSub Main()\n    Dim x As Long\n    x = 200\n    Select Case x\n    Case Is < 0, Is > 100\n        r = \"hit\"\n    Case Else\n        r = \"else\"\n    End Select\nEnd Sub\n",
        "hit",
    );
}
