//! dc-a7niy review rows decided by Excel (lane ww30, 2026-12-01).
//!
//! Every expected value was read from Excel 16.0.20625.20142 on GOVERT-OMEN: one owned instance on
//! a private desktop, the case added to a fresh workbook's standard module, VBE Debug > Compile
//! (command 578), then `Application.Run`. Sources and raw results: the lane folder
//! `codex-runs/ww30/vba` (cases/*.bas, results.jsonl). Each test runs on VM3 and the JIT.

use calcvba_differential::{Canon, Executor, run};

/// The `result` string of `Public result As String` after `Sub Main`, on both executors.
fn result_of(program: &str) -> String {
    let source = format!("Public result As String\n{program}");
    let mut seen: Vec<String> = Vec::new();
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run(executor, &source);
        assert!(
            outcome.unsupported.is_none(),
            "{executor:?} unsupported: {:?}\n{source}",
            outcome.unsupported
        );
        let values = outcome
            .result
            .unwrap_or_else(|err| panic!("{executor:?} failed: {err}\n{source}"));
        match values.first() {
            Some(Canon::Str(text)) => seen.push(text.clone()),
            other => panic!("{executor:?}: expected a string, got {other:?}\n{source}"),
        }
    }
    assert_eq!(seen[0], seen[1], "VM3 and the JIT differ\n{source}");
    seen.remove(0)
}

#[test]
fn optional_variant_defaults_empty_null_and_nothing_compile() {
    // Row 11. Excel: TypeName of the omitted argument is "Empty", "Null" and "Nothing".
    for (default, expected) in [("Empty", "Empty"), ("Null", "Null"), ("Nothing", "Nothing")] {
        let program = format!(
            "Private Function Foo(Optional v As Variant = {default}) As String\n    Foo = TypeName(v)\nEnd Function\n\
             Sub Main()\n    result = Foo()\nEnd Sub\n"
        );
        assert_eq!(result_of(&program), expected, "{default}");
    }
}

#[test]
fn optional_long_default_empty_is_zero() {
    // Row 11. Excel compiles `Optional v As Long = Empty`; the omitted argument is the Long 0.
    let program = "Private Function Foo(Optional v As Long = Empty) As String\n    Foo = TypeName(v) & \":\" & v\nEnd Function\n\
                   Sub Main()\n    result = Foo()\nEnd Sub\n";
    assert_eq!(result_of(program), "Long:0");
}

#[test]
fn redim_of_an_undeclared_name_with_as_long_declares_a_long_array() {
    // Row 12. Excel: TypeName "Long()" and the element 7, with and without Option Explicit.
    for option in ["", "Option Explicit\n"] {
        let program = format!(
            "{option}Sub Main()\n    ReDim a(1 To 5) As Long\n    a(2) = 7\n    result = TypeName(a) & \":\" & a(2)\nEnd Sub\n"
        );
        assert_eq!(result_of(&program), "Long():7", "{option:?}");
    }
}

#[test]
fn ampersand_h_with_no_hex_digit_after_an_operand_is_a_concatenation() {
    // Row 6. Excel compiles `"x" &hz` and `"x" &h` (variables hz and h) as concatenations.
    let program = "Sub Main()\n    Dim hz As String, h As String\n    hz = \"Z\"\n    h = \"Y\"\n    result = \"x\" &hz & \"x\" &h\nEnd Sub\n";
    assert_eq!(result_of(program), "xZxY");
}

#[test]
fn ampersand_h_with_a_hex_digit_after_an_operand_is_a_compile_error() {
    // Row 6. Excel refuses `s = "x" &hello` and `s = "x" &h10` (Compile VBAProject selects the
    // line; the project does not run): a hex literal follows the operand.
    for line in ["s = \"x\" &hello", "s = \"x\" &h10"] {
        let source = format!("Sub Main()\n    Dim s As String\n    {line}\nEnd Sub\n");
        let outcome = run(Executor::Vm3, &source);
        let err = outcome
            .result
            .expect_err("a syntax error stops the program");
        assert!(err.contains("expected end of statement"), "{line}: {err}");
    }
}

#[test]
fn cstr_of_cdec_rounds_half_even_at_the_28th_decimal() {
    // Row 38. Excel: 9E-30 -> 0, 9E-29 -> 1E-28 (written out), 4E-29 -> 0, 5E-29 -> 0, 1E-300 -> 0.
    let program = "Sub Main()\n    result = CStr(CDec(9E-30)) & \"|\" & CStr(CDec(9E-29)) & \"|\" & CStr(CDec(4E-29)) & \"|\" & CStr(CDec(5E-29)) & \"|\" & CStr(CDec(1E-300))\nEnd Sub\n";
    assert_eq!(result_of(program), "0|0.0000000000000000000000000001|0|0|0");
}

#[test]
fn cdec_overflow_and_underflow_match_excel() {
    // Row 40. Excel: CDec(1) + 1E+120 raises Overflow (6) and leaves the variable Empty;
    // CDec(1E-150) is the Decimal 0.
    let overflow = "Sub Main()\n    Dim d As Variant\n    On Error Resume Next\n    d = CDec(1) + 1E+120\n    result = \"err=\" & Err.Number & \" \" & Err.Description & \" v=\" & TypeName(d)\nEnd Sub\n";
    assert_eq!(result_of(overflow), "err=6 Overflow v=Empty");
    let tiny = "Sub Main()\n    Dim d As Variant\n    d = CDec(1E-150)\n    result = TypeName(d) & \":\" & CStr(d) & \":\" & (d = 0)\nEnd Sub\n";
    assert_eq!(result_of(tiny), "Decimal:0:True");
}

const HANDLER_PROGRAM: &str = "Private n As Long\nPrivate Sub Inner()\n    On Error GoTo H\n    Err.Raise 11\n    Exit Sub\nH:\n    n = n + 1\n    If n > 5 Then Exit Sub\n{reset}    Err.Raise 13\nEnd Sub\n\
Sub Main()\n    n = 0\n    On Error Resume Next\n    Inner\n    result = \"handler_entries=\" & n & \" err=\" & Err.Number\nEnd Sub\n";

#[test]
fn error_in_a_handler_after_on_error_goto_minus_1_enters_the_handler_again() {
    // Row 37. Excel: the second error re-enters H (six entries until the guard leaves it).
    let program = HANDLER_PROGRAM.replace("{reset}", "    On Error GoTo -1\n");
    assert_eq!(result_of(&program), "handler_entries=6 err=0");
}

#[test]
fn error_in_a_handler_without_a_reset_or_after_goto_0_propagates() {
    // Row 37, the two controls: one handler entry, then Err.Raise 13 reaches the caller.
    for reset in ["", "    On Error GoTo 0\n"] {
        let program = HANDLER_PROGRAM.replace("{reset}", reset);
        assert_eq!(result_of(&program), "handler_entries=1 err=13", "{reset:?}");
    }
}

#[test]
fn format_of_a_negative_serial_uses_the_time_of_its_magnitude() {
    // Row 42. Excel: -1.25 -> 06:00, #12/29/1899 6:00:00 PM# (-1.75) -> 18:00, -0.75 -> 18:00:00.
    let program = "Sub Main()\n    result = Format(CDate(-1.25), \"hh:nn\") & \"|\" & Format(#12/29/1899 6:00:00 PM#, \"hh:nn\") & \"|\" & Format(-0.75, \"hh:nn:ss\") & \"|\" & CDbl(#12/29/1899 6:00:00 PM#)\nEnd Sub\n";
    assert_eq!(result_of(program), "06:00|18:00|18:00:00|-1.75");
}

/// A module `Main` (with `Public result As String`) and a class `Thing` run on both executors.
fn class_result(main: &str, thing: &str) -> String {
    use calcvba_differential::run_modules;
    use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};
    let mut seen = Vec::new();
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run_modules(
            executor,
            &[("Main", Procedural, main), ("Thing", Class, thing)],
            "VBAProject",
        );
        assert!(
            outcome.unsupported.is_none(),
            "{executor:?}: {:?}",
            outcome.unsupported
        );
        let values = outcome
            .result
            .unwrap_or_else(|err| panic!("{executor:?}: {err}"));
        match values.iter().find_map(|v| match v {
            Canon::Str(text) => Some(text.clone()),
            _ => None,
        }) {
            Some(text) => seen.push(text),
            None => panic!("{executor:?}: no string in {values:?}"),
        }
    }
    assert_eq!(seen[0], seen[1], "VM3 and the JIT differ");
    seen.remove(0)
}

#[test]
fn class_terminate_errors_are_the_one_global_err_object() {
    // Row 70. Excel 16.0.20625.20142 (ww31/vba/cases r4a, r4b): Err is not saved and restored
    // around Class_Terminate. After `Set x = Nothing` Err holds what Terminate left: 0 when it
    // ended with Err.Clear, 77 when it did not (not the 123 raised before).
    let main = "Public result As String\nSub Main()\n    Dim x As Thing\n    Set x = New Thing\n    On Error Resume Next\n    Err.Raise 123\n    Set x = Nothing\n    result = CStr(Err.Number)\nEnd Sub\n";
    let cleared = "Private Sub Class_Terminate()\n    On Error Resume Next\n    Err.Raise 77\n    Err.Clear\nEnd Sub\n";
    let left =
        "Private Sub Class_Terminate()\n    On Error Resume Next\n    Err.Raise 77\nEnd Sub\n";
    assert_eq!(class_result(main, cleared), "0");
    assert_eq!(class_result(main, left), "77");
}
