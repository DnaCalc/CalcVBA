//! A number past the Date range converted to a Date, from Excel VBA's answers to the runtime
//! atlas (vra1-r1, Excel 16.0.20625, 2026-12-09; dc-759hh.4): from a Variant it is a type
//! mismatch (13), as CVDate's is; from a typed number it is Overflow (6).

use calcvba_differential::{Canon, Executor, run};

/// `r` after `body` on each backend, or the error number raised.
fn answers(body: &str) -> [Result<Canon, i32>; 2] {
    let source = format!("Public r As Variant\nSub Main()\n{body}End Sub\n");
    [Executor::Vm3, Executor::Jit].map(|exec| {
        let outcome = run(exec, &source);
        assert!(outcome.unsupported.is_none(), "{exec:?} declined\n{source}");
        if outcome.raised {
            Err(outcome.err.number)
        } else {
            Ok(outcome.result.expect("completed run")[0].clone())
        }
    })
}

/// conv-edges LetDate rows 6396-6413 (a Variant holding 2147483647.5, 1E+300, the Long
/// 2147483647 Let into a Date is 13) and date-edges 3340-3344 (CDate of a Variant holding
/// -657435 or 2958466 is 13); typed-shape CDate:D rows 7585-7602 (CDate of a Double variable
/// holding 1E+300 is 6) and `d = 3000000` (6).
#[test]
fn a_variant_past_the_date_range_is_a_type_mismatch_and_a_typed_number_overflow() {
    for value in [
        "2147483647.5",
        "1E+300",
        "-2147483648.5",
        "CLng(2147483647)",
        "CCur(922337203685477@)",
    ] {
        let body =
            format!("    Dim v As Variant, d As Date\n    v = {value}\n    d = v\n    r = d\n");
        assert_eq!(answers(&body), [Err(13), Err(13)], "{body}");
        let body = format!("    Dim v As Variant\n    v = {value}\n    r = CDate(v)\n");
        assert_eq!(answers(&body), [Err(13), Err(13)], "{body}");
    }
    for value in ["-657435", "2958466"] {
        let body = format!("    Dim v As Variant\n    v = CDbl({value})\n    r = CDate(v)\n");
        assert_eq!(answers(&body), [Err(13), Err(13)], "{body}");
    }
    for body in [
        "    Dim x As Double\n    x = 1E+300\n    r = CDate(x)\n",
        "    Dim x As Double\n    x = 2147483647.5\n    r = CDate(x)\n",
        "    Dim x As Double, d As Date\n    x = 1E+300\n    d = x\n",
        "    Dim d As Date\n    d = 3000000\n",
        // An operator's result is typed (typed-shape 14370 and 15765: `t = t - s` with s
        // "2147483648", and `t = t * t` with t 2000-01-01, raise 6).
        "    Dim t As Date, s As String\n    s = \"2147483648\"\n    t = t - s\n",
        "    Dim t As Date\n    t = #1/1/2000#\n    t = t * t\n",
        "    Dim t As Date, s As String\n    s = \"2147483648\"\n    r = CDate(t - s)\n",
    ] {
        assert_eq!(answers(body), [Err(6), Err(6)], "{body}");
    }
    // Null is still Invalid use of Null (conv-edges.6406).
    let body = "    Dim v As Variant, d As Date\n    v = Null\n    d = v\n";
    assert_eq!(answers(body), [Err(94), Err(94)], "{body}");
}

/// CDate and CVDate of a Variant holding a NaN Double or Single are a NaN Date, which a Date
/// field takes (date-edges.3345, conv-edges 3807 and 3811: the atlas probe reads the result back
/// through a Date field, as here, and Excel answers date:7ff8000000000000).
#[test]
fn a_nan_date_stores_into_a_date_field_as_excel_vba() {
    for (load, convert) in [
        ("w.hi = &H7FF80000\n    LSet x = w\n    v = x.v\n", "CDate"),
        ("w.hi = &H7FF80000\n    LSet x = w\n    v = x.v\n", "CVDate"),
        (
            "one.v = &H7FC00000\n    LSet f = one\n    v = f.v\n",
            "CVDate",
        ),
    ] {
        let source = format!(
            "Private Type TWords\n    lo As Long\n    hi As Long\nEnd Type\n\
             Private Type TWord\n    v As Long\nEnd Type\n\
             Private Type TDouble\n    v As Double\nEnd Type\n\
             Private Type TSingle\n    v As Single\nEnd Type\n\
             Private Type TDate\n    v As Date\nEnd Type\n\
             Public r As Variant\n\
             Sub Main()\n\
             \x20   Dim w As TWords, one As TWord, x As TDouble, f As TSingle, t As TDate\n\
             \x20   Dim v As Variant, back As TWords\n\
             \x20   {load}\
             \x20   t.v = {convert}(v)\n\
             \x20   LSet back = t\n\
             \x20   r = Hex$(back.hi) & \" \" & Hex$(back.lo)\n\
             End Sub\n"
        );
        for exec in [Executor::Vm3, Executor::Jit] {
            let outcome = run(exec, &source);
            assert!(outcome.unsupported.is_none(), "{exec:?} declined\n{source}");
            assert!(
                !outcome.raised,
                "{exec:?} raised {}\n{source}",
                outcome.err.number
            );
            assert_eq!(
                outcome.result.expect("completed run")[0],
                Canon::Str("7FF80000 0".into()),
                "{exec:?}\n{source}"
            );
        }
    }
}
