//! `And Or Xor Eqv Imp Not` over the text "True" or "False", from Excel VBA's answers to the
//! runtime atlas's logic-edges set (vra1-r1, Excel 16.0.20625, 2026-12-09; dc-759hh.4).

use calcvba_differential::{Canon, Executor, canon, run};
use calcvba_runtime::Variant;

/// `expr` over the Variants `s = "True"`, `f = "False"`, `e` (Empty) and `n` (Null) on each
/// backend: the value, or the error number raised.
fn answers(expr: &str) -> [Result<Canon, i32>; 2] {
    let source = format!(
        "Public r As Variant\nSub Main()\n    Dim s As Variant, f As Variant, e As Variant, n As Variant\n    s = \"True\": f = \"False\": n = Null\n    r = {expr}\nEnd Sub\n"
    );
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

/// The text reads as that Boolean, and the result takes the type a Boolean would give:
/// Boolean with a Boolean, Integer with Empty, a Byte or an Integer, Long with a Double or
/// numeric text (logic-edges.18-378, 741-747, 818-1178, 1338-1547, 1638-1943, 2018, 2037).
#[test]
fn logical_operators_read_true_and_false_text_as_booleans_as_excel_vba() {
    let ok = |v: Variant| Ok(canon(&v));
    let cases = [
        ("e And s", ok(Variant::from_i16(0))),
        ("n And s", ok(Variant::null())),
        ("False And s", ok(Variant::from_bool(false))),
        ("s And CInt(32767)", ok(Variant::from_i16(32767))),
        ("CByte(15) And s", ok(Variant::from_i16(15))),
        ("2.5 And s", ok(Variant::from_i32(2))),
        ("\"3\" And s", ok(Variant::from_i32(3))),
        ("s And s", ok(Variant::from_bool(true))),
        ("s Xor s", ok(Variant::from_bool(false))),
        ("e Xor s", ok(Variant::from_i16(-1))),
        ("n Or s", ok(Variant::from_bool(true))),
        ("s Imp e", ok(Variant::from_i16(0))),
        ("n Imp s", ok(Variant::from_bool(true))),
        ("s Eqv False", ok(Variant::from_bool(false))),
        ("CInt(32767) Eqv s", ok(Variant::from_i16(32767))),
        ("Not s", ok(Variant::from_bool(false))),
        ("Not f", ok(Variant::from_bool(true))),
        ("\"x\" And s", Err(13)),
        ("s And 2147483647.5", Err(6)),
    ];
    for (expr, want) in cases {
        assert_eq!(answers(expr), [want.clone(), want], "{expr}");
    }
}

/// A typed String operand reads as a Long, so its "True" is 13 (typed-shape Not:S, And:SD and
/// the other `<op>:S?` and `<op>:?S` rows), and its numbers stay Long.
#[test]
fn a_typed_string_operand_reads_as_a_long_as_excel_vba() {
    let run_typed = |body: &str| {
        let source = format!(
            "Public r As Variant\nSub Main()\n    Dim s1 As String, d1 As Double\n{body}End Sub\n"
        );
        [Executor::Vm3, Executor::Jit].map(|exec| {
            let outcome = run(exec, &source);
            assert!(outcome.unsupported.is_none(), "{exec:?} declined\n{source}");
            if outcome.raised {
                Err(outcome.err.number)
            } else {
                Ok(outcome.result.expect("completed run")[0].clone())
            }
        })
    };
    let long = |n: i32| Ok(canon(&Variant::from_i32(n)));
    for (body, want) in [
        ("    s1 = \"True\": d1 = 1.5\n    r = s1 And d1\n", Err(13)),
        ("    s1 = \"True\": d1 = 0\n    r = d1 Or s1\n", Err(13)),
        ("    s1 = \"True\"\n    r = Not s1\n", Err(13)),
        ("    s1 = \"2.5\": d1 = 1.5\n    r = s1 And d1\n", long(2)),
        ("    s1 = \"2.5\"\n    r = Not s1\n", long(-3)),
    ] {
        assert_eq!(run_typed(body), [want.clone(), want], "{body}");
    }
}

/// `If s1 Then` on a String variable reads it as CBool does (typed-shape If:S beside CBool:S):
/// "True" is True, "2.5" True, "-0" False, "x" 13 and vbNullString 5.
#[test]
fn if_on_a_typed_string_reads_it_as_cbool_as_excel_vba() {
    for (text, want) in [
        ("\"True\"", Ok(true)),
        ("\"2.5\"", Ok(true)),
        ("\"-0\"", Ok(false)),
        ("\"x\"", Err(13)),
        ("vbNullString", Err(5)),
    ] {
        for form in [
            "    If s1 Then r = True Else r = False\n",
            "    If False Then\n        r = 0\n    ElseIf s1 Then\n        r = True\n    Else\n        r = False\n    End If\n",
        ] {
            let source = format!(
                "Public r As Variant\nSub Main()\n    Dim s1 As String\n    s1 = {text}\n{form}End Sub\n"
            );
            for exec in [Executor::Vm3, Executor::Jit] {
                let outcome = run(exec, &source);
                assert!(outcome.unsupported.is_none(), "{exec:?} declined\n{source}");
                let got = if outcome.raised {
                    Err(outcome.err.number)
                } else {
                    Ok(outcome.result.expect("completed run")[0].clone())
                };
                let want = want.map(|b| canon(&Variant::from_bool(b)));
                assert_eq!(got, want, "{exec:?}\n{source}");
            }
        }
    }
}
