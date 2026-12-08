//! vm3 three-valued (`Null`) logic for `And`/`Or`/`Imp`/`Xor`/`Eqv`.
//!
//! These previously returned `Null` whenever EITHER operand was `Null`. VBA uses three-valued
//! logic: a result bit determined by the known operand survives (`False And Null` = False,
//! `True Or Null` = True), and only a result still depending on the unknown operand is `Null`.
//! Closes `and-or-imp-null-three-valued`. The `Null` operand is held in a variable so the
//! expression is evaluated at run time, not constant-folded.

use calcvba_differential::{Canon, Executor, canon, run};
use calcvba_runtime::Variant;

/// Run `Main` with a `Null` variable `n` and the given assignments to `Public` Variants,
/// returning the snapshot (globals in declaration order).
fn run_logic(decls: &str, body: &str) -> Vec<Canon> {
    let source = format!("{decls}Sub Main()\n    Dim n As Variant\n    n = Null\n{body}End Sub\n");
    let outcome = run(Executor::Vm3, &source);
    assert!(
        outcome.unsupported.is_none(),
        "unsupported: {:?}",
        outcome.unsupported
    );
    outcome
        .result
        .unwrap_or_else(|e| panic!("vm3 run failed: {e}\n{source}"))
}

fn b(v: bool) -> Canon {
    canon(&Variant::from_bool(v))
}
fn null() -> Canon {
    canon(&Variant::null())
}

#[test]
fn and_with_null_is_three_valued() {
    // False And Null = False; True And Null = Null; Null And Null = Null.
    let snap = run_logic(
        "Public a As Variant\nPublic b As Variant\nPublic c As Variant\n",
        "    a = (False And n)\n    b = (True And n)\n    c = (n And n)\n",
    );
    assert_eq!(snap.first(), Some(&b(false)), "False And Null: {snap:?}");
    assert_eq!(snap.get(1), Some(&null()), "True And Null: {snap:?}");
    assert_eq!(snap.get(2), Some(&null()), "Null And Null: {snap:?}");
}

#[test]
fn or_with_null_is_three_valued() {
    // True Or Null = True; False Or Null = Null.
    let snap = run_logic(
        "Public a As Variant\nPublic b As Variant\n",
        "    a = (True Or n)\n    b = (False Or n)\n",
    );
    assert_eq!(snap.first(), Some(&b(true)), "True Or Null: {snap:?}");
    assert_eq!(snap.get(1), Some(&null()), "False Or Null: {snap:?}");
}

#[test]
fn imp_with_null_is_three_valued() {
    // False Imp Null = True; True Imp Null = Null; Null Imp True = True; Null Imp False = Null.
    let snap = run_logic(
        "Public a As Variant\nPublic b As Variant\nPublic c As Variant\nPublic d As Variant\n",
        "    a = (False Imp n)\n    b = (True Imp n)\n    c = (n Imp True)\n    d = (n Imp False)\n",
    );
    assert_eq!(snap.first(), Some(&b(true)), "False Imp Null: {snap:?}");
    assert_eq!(snap.get(1), Some(&null()), "True Imp Null: {snap:?}");
    assert_eq!(snap.get(2), Some(&b(true)), "Null Imp True: {snap:?}");
    assert_eq!(snap.get(3), Some(&null()), "Null Imp False: {snap:?}");
}

#[test]
fn xor_and_eqv_with_null_are_always_null() {
    // Xor/Eqv with Null can never be determined → always Null.
    let snap = run_logic(
        "Public a As Variant\nPublic b As Variant\n",
        "    a = (True Xor n)\n    b = (True Eqv n)\n",
    );
    assert_eq!(snap.first(), Some(&null()), "True Xor Null: {snap:?}");
    assert_eq!(snap.get(1), Some(&null()), "True Eqv Null: {snap:?}");
}

/// `Not` of a typed variable that is not an integer type: the operand is Let to Long (half to
/// even) as for a Variant holding the same value, on both engines. The JIT declined the whole
/// module ("lowers only Long/Byte/Integer/Bool places") for `Not d` with `d As Double`; the
/// atlas's typed-shape rows `Not:D`, `Not:S` found it.
#[test]
fn not_of_typed_non_integer_variables_runs_on_both_engines() {
    let source = "Public r1 As Variant, r2 As Variant, r3 As Variant, r4 As Variant, r5 As Variant, r6 As Variant\n\
        Sub Main()\n\
        Dim d As Double, f As Single, c As Currency, t As Date, s As String, y As Byte\n\
        d = 2.5: f = 3.5: c = 1.5: t = 0.5: s = \"7.5\": y = 15\n\
        r1 = Not d: r2 = Not f: r3 = Not c: r4 = Not t: r5 = Not s: r6 = Not y\n\
        End Sub\n";
    let long = |n: i32| canon(&Variant::from_i32(n));
    let want = [
        long(!2),
        long(!4),
        long(!2),
        long(!0),
        long(!8),
        canon(&Variant::from_u8(!15u8)),
    ];
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run(executor, source);
        assert!(
            outcome.unsupported.is_none(),
            "{executor:?} unsupported: {:?}",
            outcome.unsupported
        );
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?} run failed: {e}"));
        assert_eq!(values.get(..want.len()), Some(&want[..]), "{executor:?}");
    }
}
