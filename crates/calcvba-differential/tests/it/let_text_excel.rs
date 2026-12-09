//! Let of text into typed variables, from Excel VBA's answers to the runtime atlas's
//! conv-edges set (vra1-r1, Excel 16.0.20625, 2026-12-09; dc-759hh.4).

use calcvba_differential::{Canon, Executor, canon, run};
use calcvba_runtime::Variant;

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

/// Hex and octal text of up to 16 bits Let into an Integer is that Integer's two's complement,
/// as CInt reads it (conv-edges.5412 and 5414: "&HFFFF" is -1, "&H8000" -32768); a Long keeps
/// the unsigned value ("&HFFFF" is 65535) and wider text past Integer is Overflow.
#[test]
fn hex_text_let_into_an_integer_reads_as_cint_as_excel_vba() {
    let int = |n: i16| Ok(canon(&Variant::from_i16(n)));
    for (text, want) in [
        ("&HFFFF", int(-1)),
        ("&H8000", int(-32768)),
        ("&H7FFF", int(32767)),
        ("&HFFFFFFFF", int(-1)),
        ("&H7FFFFFFF", Err(6)),
    ] {
        for body in [
            format!("    Dim i As Integer\n    i = \"{text}\"\n    r = i\n"),
            format!(
                "    Dim i As Integer, v As Variant\n    v = \"{text}\"\n    i = v\n    r = i\n"
            ),
            format!("    r = CInt(\"{text}\")\n"),
        ] {
            assert_eq!(answers(&body), [want.clone(), want.clone()], "{body}");
        }
    }
    let long = Ok(canon(&Variant::from_i32(65535)));
    let body = "    Dim l As Long\n    l = \"&HFFFF\"\n    r = l\n";
    assert_eq!(answers(body), [long.clone(), long], "{body}");
}
