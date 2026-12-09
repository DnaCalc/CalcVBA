//! dc-a7niy: medium-severity claims of the architecture review (dc-qgjfq), run on VM3 and the JIT.

use calcvba_differential::{Canon, Executor, canon, run, run_modules};
use calcvba_runtime::Variant;
use calcvba_symbol::manifest::ModuleKind::Procedural;

/// The HAL profile whose adapter really touches this machine.
fn native_profile() -> calcvba_hal::HalProfileId {
    if cfg!(target_os = "windows") {
        calcvba_hal::HalProfileId::Windows
    } else if cfg!(target_os = "macos") {
        calcvba_hal::HalProfileId::MacOs
    } else {
        calcvba_hal::HalProfileId::Linux
    }
}

fn expect(source: &str, expected: &str) {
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

fn expect_modules(modules: &[(&str, calcvba_symbol::manifest::ModuleKind, &str)], expected: &str) {
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run_modules(executor, modules, "VBAProject");
        assert!(
            outcome.unsupported.is_none(),
            "{executor:?} unsupported: {:?}",
            outcome.unsupported
        );
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?} run failed: {e}"));
        assert!(
            values.contains(&canon(&Variant::from_string(expected))),
            "{executor:?} {values:?}"
        );
    }
}

#[test]
fn row19_qualified_module_indexed_property_let() {
    let m1 = "Dim store(1 To 3) As Long\nPublic Property Let Items(i As Long, v As Long)\n    store(i) = v\nEnd Property\nPublic Property Get Items(i As Long) As Long\n    Items = store(i)\nEnd Property\n";
    let main = "Public r As Variant\nSub Main()\n    Module1.Items(2) = 5\n    r = CStr(Module1.Items(2))\nEnd Sub\n";
    expect_modules(
        &[("Module1", Procedural, m1), ("Main", Procedural, main)],
        "5",
    );
}

#[test]
fn row20_same_module_qualified_private_access() {
    let m1 = "Public r As Variant\nPrivate Function Helper() As Long\n    Helper = 4\nEnd Function\nSub Main()\n    r = CStr(Module1.Helper())\nEnd Sub\n";
    expect_modules(&[("Module1", Procedural, m1)], "4");
}

#[test]
fn row26_trailing_decimal_float() {
    expect(
        "Public r As Variant\nSub Main()\n    Dim x As Double\n    x = 1.\n    r = CStr(x + 2.)\nEnd Sub\n",
        "3",
    );
}

#[test]
fn row26_property_type_suffix_and_bracketed_declaration() {
    let src = "Public r As Variant\nPublic Property Get Foo%()\n    Foo = 7\nEnd Property\nSub Main()\n    Dim [my var] As Long\n    [my var] = Foo\n    r = CStr([my var])\nEnd Sub\n";
    expect(src, "7");
}

#[test]
fn row26_array_returning_function() {
    let src = "Public r As Variant\nFunction Make() As Long()\n    Dim a(1 To 2) As Long\n    a(2) = 9\n    Make = a\nEnd Function\nSub Main()\n    Dim b() As Long\n    b = Make()\n    r = CStr(b(2))\nEnd Sub\n";
    expect(src, "9");
}

#[test]
fn row61_ubound_at_i32_max() {
    let src = "Public r As Variant\nSub Main()\n    Dim a(2147483646 To 2147483647) As Byte\n    r = CStr(UBound(a)) & \",\" & CStr(LBound(a))\nEnd Sub\n";
    expect(src, "2147483647,2147483646");
}

#[test]
fn row41_int_of_currency_minimum_does_not_panic() {
    let src = "Public r As Variant\nSub Main()\n    Dim c As Currency\n    c = -922337203685477.5807@\n    c = c - 0.0001@\n    On Error Resume Next\n    c = Int(c)\n    r = CStr(Err.Number)\nEnd Sub\n";
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run(executor, src);
        assert!(outcome.unsupported.is_none(), "{:?}", outcome.unsupported);
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?} run failed: {e}"));
        // Int(-922337203685477.5808) rounds below the Currency range: Overflow.
        assert_eq!(
            values.first(),
            Some(&canon(&Variant::from_string("6"))),
            "{executor:?} {values:?}"
        );
    }
}

#[test]
fn row43_malformed_date_strings_are_rejected() {
    let src = "Public r As Variant\nSub Main()\n    On Error Resume Next\n    Dim d As Date\n    d = CDate(\"2020-01-101\")\n    r = CStr(Err.Number)\nEnd Sub\n";
    expect(src, "13");
}

#[test]
fn row44_numeric_string_overflow_is_error_6() {
    let src = "Public r As Variant\nSub Main()\n    On Error Resume Next\n    Dim n As Long\n    n = CLng(\"99999999999\")\n    r = CStr(Err.Number)\nEnd Sub\n";
    expect(src, "6");
}

#[test]
fn row38_cdec_of_a_tiny_number() {
    // Whether Excel rounds to 0 or 1E-28 is not recorded; this only checks it neither panics nor errors.
    let src = "Public r As Variant\nSub Main()\n    Dim d As Variant\n    d = CDec(9E-30)\n    r = TypeName(d)\nEnd Sub\n";
    expect(src, "Decimal");
}

#[test]
fn row40_decimal_arithmetic_with_a_huge_double_does_not_panic() {
    let src = "Public r As Variant\nSub Main()\n    On Error Resume Next\n    Dim d As Variant\n    d = CDec(1) + 1E+120\n    r = CStr(Err.Number)\nEnd Sub\n";
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run(executor, src);
        assert!(outcome.unsupported.is_none(), "{:?}", outcome.unsupported);
        outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?} run failed: {e}"));
    }
}

#[test]
fn row38_cdec_of_tiny_numbers_rounds_to_the_nearest_decimal() {
    // 9E-30 is below half of the smallest Decimal step (5E-29): it rounds to 0; 9E-29 to 1E-28.
    let src = "Public r As Variant\nSub Main()\n    r = CStr(CDec(9E-30)) & \",\" & CStr(CDec(9E-29)) & \",\" & CStr(CDec(9E-300))\nEnd Sub\n";
    expect(src, "0,0.0000000000000000000000000001,0");
}

#[test]
fn row20_private_member_is_not_visible_from_another_module() {
    let m1 = "Private Function Helper() As Long\n    Helper = 4\nEnd Function\n";
    let main = "Public r As Variant\nSub Main()\n    r = CStr(Module1.Helper())\nEnd Sub\n";
    for executor in [Executor::Vm3, Executor::Jit] {
        let modules = [("Module1", Procedural, m1), ("Main", Procedural, main)];
        let outcome = run_modules(executor, &modules, "VBAProject");
        assert!(
            outcome.unsupported.is_some() || outcome.result.is_err(),
            "{executor:?} bound a private member of another module"
        );
    }
}

#[test]
fn row123_integer_minimum_literal_forms() {
    // The udf generator wrote -32768% / -2147483648& / -9223372036854775808^ for the minimum of
    // each type; the form it writes now must bind and keep the type.
    let ok = "Public r As Variant\nSub Main()\n    Dim a As Variant, b As Variant, c As Variant\n    a = (-32767% - 1%)\n    b = (-2147483647& - 1&)\n    c = (-9223372036854775807^ - 1^)\n    r = TypeName(a) & TypeName(b) & TypeName(c) & CStr(a) & CStr(b)\nEnd Sub\n";
    expect(ok, "IntegerLongLongLong-32768-2147483648");
    let overflowing = "Public r As Variant\nSub Main()\n    Dim a As Integer\n    a = -32768%\n    r = CStr(a)\nEnd Sub\n";
    let outcome = run(Executor::Vm3, overflowing);
    assert!(
        outcome.unsupported.is_some() || outcome.result.is_err(),
        "the literal -32768% should not bind in this compiler (the generator avoids it)"
    );
}

#[test]
fn row98_name_onto_an_existing_file_raises_58() {
    let dir = std::env::temp_dir().join(format!("calcvba-name-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    std::fs::write(&a, "A").unwrap();
    std::fs::write(&b, "B").unwrap();
    let src = format!(
        "Public r As Variant\nSub Main()\n    On Error Resume Next\n    Name \"{}\" As \"{}\"\n    r = CStr(Err.Number)\nEnd Sub\n",
        a.display(),
        b.display()
    );
    let outcome = calcvba_differential::run_with_engine_setup(Executor::Vm3, &src, &|engine| {
        engine.set_hal_profile(native_profile());
        engine.set_host_policy(calcvba_hal::model::HostPolicy::native());
    });
    let kept = std::fs::read_to_string(&b).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(outcome.unsupported.is_none(), "{:?}", outcome.unsupported);
    let values = outcome.result.unwrap();
    assert_eq!(
        values.first(),
        Some(&canon(&Variant::from_string("58"))),
        "{values:?}"
    );
    assert_eq!(kept, "B", "the destination was overwritten");
}

#[test]
fn row39_cdec_accepts_the_numeric_strings_cdbl_accepts() {
    let src = "Public r As Variant\nSub Main()\n    Dim s As Variant, out As String\n    For Each s In Array(\"1D5\", \"(5)\", \"5-\", \"- 5\", \"1E2\", \" 7 \")\n        On Error Resume Next\n        Dim a As String, b As String\n        a = \"x\": b = \"y\"\n        Err.Clear\n        a = CStr(CDbl(s))\n        If Err.Number <> 0 Then a = \"err\" & Err.Number\n        Err.Clear\n        b = CStr(CDec(s))\n        If Err.Number <> 0 Then b = \"err\" & Err.Number\n        out = out & s & \"=\" & a & \"/\" & b & \";\"\n    Next s\n    r = out\nEnd Sub\n";
    let outcome = run(Executor::Vm3, src);
    let values = outcome.result.unwrap();
    let Some(Canon::Str(text)) = values.first() else {
        panic!("{values:?}");
    };
    let mismatched: Vec<_> = text
        .split(';')
        .filter(|row| !row.is_empty())
        .filter(|row| {
            let (_, answers) = row.split_once('=').unwrap();
            let (a, b) = answers.split_once('/').unwrap();
            a != b
        })
        .collect();
    assert!(mismatched.is_empty(), "CDbl and CDec disagree: {text}");
}

#[test]
fn row22_get_into_a_fixed_size_byte_array() {
    let dir = std::env::temp_dir().join(format!("calcvba-get-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("f.bin");
    std::fs::write(&file, [1u8, 2, 3, 4]).unwrap();
    let src = format!(
        "Public r As Variant\nSub Main()\n    Dim fixedBuf(1 To 4) As Byte\n    Dim dynBuf() As Byte\n    ReDim dynBuf(1 To 4)\n    Open \"{0}\" For Binary As #1\n    Get #1, , fixedBuf\n    Seek #1, 1\n    Get #1, , dynBuf\n    Close #1\n    r = CStr(fixedBuf(1)) & CStr(fixedBuf(4)) & \"/\" & CStr(dynBuf(1)) & CStr(dynBuf(4))\nEnd Sub\n",
        file.display()
    );
    let outcome = calcvba_differential::run_with_engine_setup(Executor::Vm3, &src, &|engine| {
        engine.set_hal_profile(native_profile());
        engine.set_host_policy(calcvba_hal::model::HostPolicy::native());
    });
    let _ = std::fs::remove_dir_all(&dir);
    assert!(outcome.unsupported.is_none(), "{:?}", outcome.unsupported);
    let values = outcome.result.unwrap_or_else(|e| panic!("run failed: {e}"));
    assert_eq!(
        values.first(),
        Some(&canon(&Variant::from_string("14/14"))),
        "{values:?}"
    );
}

#[test]
fn put_writes_array_data() {
    // Put statement: in Binary mode "for any array other than an array in a user-defined type,
    // Put writes only the data. No descriptor is written"; in Random mode "if the variable being
    // written is a fixed-size array, Put writes only the data". Before, Put wrote no bytes for
    // any array.
    for executor in [Executor::Vm3, Executor::Jit] {
        let dir = std::env::temp_dir().join(format!(
            "calcvba-put-array-{executor:?}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("b.bin");
        let random = dir.join("r.bin");
        let src = format!(
            "Public r As Variant\nSub Main()\n    Dim dynBuf() As Byte\n    Dim fixedInts(1 To 2) As Integer\n    Dim longs() As Long\n    dynBuf = ChrB(65) & ChrB(66) & ChrB(67)\n    fixedInts(1) = 258: fixedInts(2) = -1\n    ReDim longs(0 To 1): longs(0) = 1: longs(1) = 16909060\n    Open \"{0}\" For Binary As #1\n    Put #1, , dynBuf\n    Put #1, , fixedInts\n    Put #1, , longs\n    Close #1\n    Open \"{1}\" For Random As #1 Len = 4\n    Put #1, 2, fixedInts\n    Close #1\n    r = \"done\"\nEnd Sub\n",
            binary.display(),
            random.display()
        );
        let outcome = calcvba_differential::run_with_engine_setup(executor, &src, &|engine| {
            engine.set_hal_profile(native_profile());
            engine.set_host_policy(calcvba_hal::model::HostPolicy::native());
        });
        let written = (std::fs::read(&binary), std::fs::read(&random));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            outcome.unsupported.is_none(),
            "{executor:?}: {:?}",
            outcome.unsupported
        );
        outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?}: run failed: {e}"));
        assert_eq!(
            written.0.unwrap(),
            [65, 66, 67, 2, 1, 255, 255, 1, 0, 0, 0, 4, 3, 2, 1],
            "{executor:?} Binary"
        );
        assert_eq!(
            written.1.unwrap(),
            [0, 0, 0, 0, 2, 1, 255, 255],
            "{executor:?} Random"
        );
    }
}

#[test]
fn row23_missing_required_argument_is_refused_in_a_value_context() {
    let src = "Public r As Variant\nSub Main()\n    Dim c As New Collection\n    Dim x As Variant\n    x = c.Add\n    r = \"compiled\"\nEnd Sub\n";
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run(executor, src);
        assert!(
            outcome.unsupported.is_some() || outcome.result.is_err(),
            "{executor:?} compiled x = c.Add (Item is required)"
        );
    }
}

/// MS-VBAL 5.6.9.5: a comparison with an array is error 13, whatever the other operand. A Byte
/// array is the text of its bytes.
#[test]
fn comparing_an_array_is_a_type_mismatch() {
    expect(
        "Public r As Variant\n\
Sub Main()\n\
    Dim v As Variant, w As Variant, b() As Byte, out As String, x As Variant\n\
    v = Array(1, 2): b = \"ab\": w = b\n\
    On Error Resume Next\n\
    x = (v = 1): out = out & Err.Number & \" \": Err.Clear\n\
    x = (v < 1): out = out & Err.Number & \" \": Err.Clear\n\
    x = (1 >= v): out = out & Err.Number & \" \": Err.Clear\n\
    x = (v = v): out = out & Err.Number & \" \": Err.Clear\n\
    x = (v <> Empty): out = out & Err.Number & \" \": Err.Clear\n\
    x = (v = \"\"): out = out & Err.Number & \" \": Err.Clear\n\
    x = (w = \"ab\"): out = out & Err.Number & x\n\
    r = out\n\
End Sub\n",
        "13 13 13 13 13 13 0True",
    );
}
