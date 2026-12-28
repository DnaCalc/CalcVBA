//! Defects found by DNA Calc's VBA validation corpus (dc-2z5n), round 4: the built-in
//! Scripting.Dictionary (dc-6eey), a UDT scalar field passed ByRef (dc-9z6t), `TypeOf` on a
//! constant (dc-pye0), library-qualified calls (dc-8f3x). Both executors must agree.

use calcvba_differential::{Canon, Executor, RunOutcome, canon, run};
use calcvba_runtime::Variant;

fn outcome(executor: Executor, source: &str) -> RunOutcome {
    run(executor, source)
}

fn first(executor: Executor, source: &str) -> Canon {
    let outcome = outcome(executor, source);
    assert!(
        outcome.unsupported.is_none(),
        "{executor:?} unsupported: {:?}",
        outcome.unsupported
    );
    let snap = outcome
        .result
        .unwrap_or_else(|e| panic!("{executor:?} run failed: {e}"));
    snap.first()
        .cloned()
        .unwrap_or_else(|| panic!("{executor:?}: empty snapshot"))
}

fn both(source: &str, expected: &Canon) {
    for executor in [Executor::Vm3, Executor::Jit] {
        assert_eq!(&first(executor, source), expected, "{executor:?}");
    }
}

fn both_error(source: &str, number: i32) {
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = outcome(executor, source);
        assert!(outcome.raised, "{executor:?}: expected error {number}");
        assert_eq!(outcome.err.number, number, "{executor:?}");
    }
}

#[test]
fn dictionary_late_bound_basic_members() {
    both(
        "Public r As Variant
Sub Main()
    Dim d As Object, k, s As String
    Set d = CreateObject(\"Scripting.Dictionary\")
    d.Add \"b\", 2
    d.Add \"a\", 1
    d(\"c\") = 3
    d.Item(\"a\") = d.Item(\"a\") + 10
    For Each k In d
        s = s & k & d(k) & \";\"
    Next k
    s = s & d.Count & d.Exists(\"A\") & d.Exists(\"a\")
    d.Remove \"b\"
    s = s & d.Count & UBound(d.Keys) & UBound(d.Items)
    d.RemoveAll
    s = s & d.Count & UBound(d.Keys)
    r = s
End Sub
",
        &canon(&Variant::from_string("b2;a11;c3;3FalseTrue2110-1")),
    );
}

#[test]
fn dictionary_binary_index_preserves_utf16_keys_collisions_and_order() {
    both(
        r#"Public r As Variant
Sub Main()
    Dim d As Object, i As Long, keys As Variant
    Set d = CreateObject("Scripting.Dictionary")
    For i = 1 To 40
        d.Add "k" & i, i
    Next i
    d.Add "Aa", 1
    d.Add "BB", 2
    d.Add "aa", 3
    d.Add ChrW(&HD800), 4
    d.Add ChrW(&HD801), 5
    d.Add "a" & ChrW(0), 6
    r = d("Aa") & d("BB") & d("aa") & d(ChrW(&HD800)) & d(ChrW(&HD801)) & d("a" & ChrW(0))
    d.Key("Aa") = "new"
    d.Remove "k1"
    keys = d.Keys
    r = r & d.Exists("Aa") & d("new") & keys(0) & keys(39) & d.HashVal("BB")
    d.RemoveAll
    d.CompareMode = 1
    d.Add "Key", 7
    r = r & d("KEY")
End Sub

Public Function AscW(ByVal value As String) As Long
    Err.Raise 5
End Function
"#,
        &Canon::Str("123456False1k2new407".into()),
    );
}

#[test]
fn dictionary_early_bound_text_compare_and_missing_item() {
    both(
        "Public r As Variant
Sub Main()
    Dim d As New Scripting.Dictionary
    d.CompareMode = 1
    d.Add \"Key\", 5
    Dim v
    v = d(\"nothing\")
    r = d.Exists(\"KEY\") & d.Count & IsEmpty(v) & d(\"key\")
End Sub
",
        &canon(&Variant::from_string("True2True5")),
    );
}

#[test]
fn dictionary_duplicate_key_raises_457_and_missing_remove_32811() {
    both_error(
        "Sub Main()
    Dim d As Object
    Set d = CreateObject(\"Scripting.Dictionary\")
    d.Add 1, 1
    d.Add 1, 2
End Sub
",
        457,
    );
    both_error(
        "Sub Main()
    Dim d As Object
    Set d = CreateObject(\"Scripting.Dictionary\")
    d.Remove \"x\"
End Sub
",
        32811,
    );
}

#[test]
fn dictionary_holds_objects_and_numeric_keys() {
    both(
        "Public r As Variant
Sub Main()
    Dim d As Object, c As New Collection
    Set d = CreateObject(\"Scripting.Dictionary\")
    c.Add 7
    d.Add 1, \"one\"
    Set d(\"obj\") = c
    r = d.Exists(1&) & d.Exists(\"1\") & d(\"obj\").Count & d(1)
End Sub
",
        &canon(&Variant::from_string("TrueFalse1one")),
    );
}

#[test]
fn fixed_array_assigned_to_dynamic_array_function_result() {
    both(
        "Public r As Variant
Function G() As Double()
    Dim a(1 To 2, 1 To 3) As Double
    a(1, 1) = 1
    a(2, 3) = 6
    G = a
End Function
Sub Main()
    Dim v
    Dim d() As Double
    Dim a(1 To 2) As Double
    a(1) = 5
    d = a
    a(1) = 9
    v = G()
    r = v(2, 3) + 10 * UBound(v, 2) + d(1) * 1000
End Sub
",
        &canon(&Variant::from_f64(5036.0)),
    );
}

#[test]
fn udt_scalar_field_passed_byref_to_a_typed_scalar_parameter() {
    both(
        "Public r As Variant
Private Type VS
    Z As Single
    N As Long
End Type
Private Function Bump(ByVal x As Single, ByRef z As Single) As Single
    z = z + x
    Bump = z
End Function
Private Function Inc(ByRef n As Long) As Long
    n = n + 1
    Inc = n
End Function
Sub Main()
    Dim vs(1 To 2) As VS
    Dim t As VS
    vs(2).Z = 1
    t.N = 5
    r = Bump(1.5!, vs(2).Z) * 100 + Inc(t.N) * 10 + vs(2).Z + t.N
End Sub
",
        &canon(&Variant::from_f64(250.0 + 60.0 + 2.5 + 6.0)),
    );
}

#[test]
fn typeof_on_a_constant_is_false() {
    both(
        "Public r As Variant
Sub Main()
    If TypeOf 5 Is 5 Then
        r = 1
    Else
        r = 0
    End If
End Sub
",
        &canon(&Variant::from_i16(0)),
    );
}

#[test]
fn redim_of_an_indexed_and_a_with_field() {
    both(
        "Public r As Variant
Private Type Conn
    Buf() As Byte
End Type
Dim c(1 To 2) As Conn
Sub Main()
    Dim i As Long
    i = 2
    ReDim c(i).Buf(0 To 4)
    With c(1)
        ReDim .Buf(0 To 2)
    End With
    r = UBound(c(i).Buf) * 10 + UBound(c(1).Buf)
End Sub
",
        &canon(&Variant::from_i32(42)),
    );
}

#[test]
fn dictionary_compare_method_constants_resolve_unqualified() {
    both(
        "Public r As Variant
Sub Main()
    Dim d As Object
    Set d = CreateObject(\"Scripting.Dictionary\")
    d.CompareMode = TextCompare
    d.Add \"A\", 1
    r = d.Exists(\"a\") & d.CompareMode & BinaryCompare
End Sub
",
        &canon(&Variant::from_string("True10")),
    );
}

/// dc-tey4.3: VBA-JSON's `json_StringIsLargeNumber` selects on a `String` variable with numeric
/// `Case` values. Office converts the declared String to a number for each comparison (as it
/// does for `c = 49`), so "49" matches `Case 48 To 57`, `Case 49` and `Case Is >= 40`.
#[test]
fn select_case_on_a_string_variable_compares_numerically() {
    both(
        "Public r As Variant
Sub Main()
    Dim c As String, s As String
    c = 49
    Select Case c
    Case 46, 48 To 57
        s = s & \"a\"
    Case Else
        s = s & \"x\"
    End Select
    Select Case c
    Case 49
        s = s & \"b\"
    End Select
    Select Case c
    Case Is >= 40
        s = s & \"c\"
    End Select
    c = 7
    Select Case c
    Case 46, 48 To 57
        s = s & \"x\"
    Case Else
        s = s & \"d\"
    End Select
    r = s
End Sub",
        &Canon::Str("abcd".into()),
    );
}

#[test]
fn select_case_on_non_numeric_string_against_numbers_is_type_mismatch() {
    both_error(
        "Sub Main()
    Dim c As String
    c = \"abc\"
    Select Case c
    Case 49
    End Select
End Sub",
        13,
    );
}

/// A `Case` compares a Variant with the rules of `=`: text that is a number matches it, against
/// another Variant it doesn't (a number is less than any text). A real workbook's
/// `Select Case ListBox1.Value` / `Case 1` stopped here with error 13.
#[test]
fn select_case_on_a_variant_compares_as_the_operators_do() {
    let variants =
        "v = \"1\"|v = 1|v = 2.5|v = \"2\"|v = True|v = Empty|v = #1/1/2000#|v = \"abc\"";
    let mut body = String::from(
        "Public r As Variant\nSub Main()\nDim v As Variant, w As Variant, s As String\nw = 1\n",
    );
    let mut expected = String::new();
    for (value, answer) in variants
        .split('|')
        .zip(["ybn", "yby", "nbn", "nbn", "nnn", "nnn", "nnn", "nnn"])
    {
        body.push_str(&format!(
            "{value}\nSelect Case v\nCase 1: s = s & \"y\"\nCase Else: s = s & \"n\"\nEnd Select\n\
             Select Case v\nCase 1 To 3: s = s & \"b\"\nCase Else: s = s & \"n\"\nEnd Select\n\
             Select Case v\nCase w: s = s & \"y\"\nCase Else: s = s & \"n\"\nEnd Select\n"
        ));
        body.push_str(
            "If (v = 1) <> (Mid$(s, Len(s) - 2, 1) = \"y\") Or (v >= 1 And v <= 3) <> (Mid$(s, Len(s) - 1, 1) = \"b\") Or (v = w) <> (Right$(s, 1) = \"y\") Then s = s & \"!\"\n",
        );
        expected.push_str(answer);
    }
    body.push_str("r = s\nEnd Sub");
    both(&body, &Canon::Str(expected));
}

/// Text, numbers, truth values, dates, Null and errors as the selector and as a `Case`, as Excel
/// 16.0.20729 answers. `known.txt` has the answers of ours that differ.
#[test]
fn select_case_answers_as_in_excel() {
    let excel = include_str!("../fixtures/select-case/excel.tsv");
    let known = include_str!("../fixtures/select-case/known.txt");
    for executor in [Executor::Vm3, Executor::Jit] {
        let source = include_str!("../fixtures/select-case/Questions.bas");
        let Canon::Str(ours) = first(executor, source) else {
            panic!("{executor:?}: no text");
        };
        assert_eq!(ours.lines().count(), excel.lines().count(), "{executor:?}");
        for (own, held) in ours.lines().zip(excel.lines()) {
            assert!(
                own == held || known.lines().any(|line| line == own),
                "{executor:?}: {own}, Excel: {held}"
            );
        }
    }
}

/// dc-tey4.3: a late-bound call on a project class object passes a Variant variable as an alias;
/// a ByVal parameter takes a copy. The JIT used to fault ("FaultDispatch reached with no pending
/// fault") where the interpreter answered; VBA-Dictionary's `Exists(Key)` does exactly this.
#[test]
fn late_bound_call_passes_a_variant_variable_to_a_byval_parameter() {
    use calcvba_differential::run_modules;
    use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};
    let class = "Public Function M(ByVal K As Variant) As Boolean\n M = (K = \"a\")\nEnd Function\n\
                 Public Function V(ByVal K As Variant) As Variant\n V = VarType(K)\nEnd Function\n\
                 Public Function S(ByVal K As String) As String\n S = K & \"!\"\nEnd Function\n";
    let main = "Public r As Variant\nSub Main()\n Dim d As Object, k As Variant\n Set d = New Dict\n\
                 k = \"a\"\n r = d.M(k) & d.V(k) & d.S(k)\nEnd Sub";
    for executor in [Executor::Vm3, Executor::Jit] {
        let o = run_modules(
            executor,
            &[("Main", Procedural, main), ("Dict", Class, class)],
            "VBAProject",
        );
        assert!(o.unsupported.is_none(), "{executor:?}: {:?}", o.unsupported);
        let snap = o
            .result
            .unwrap_or_else(|e| panic!("{executor:?}: {e}; {:?}", o.err));
        assert_eq!(snap[0], Canon::Str("True8a!".into()), "{executor:?}");
    }
}

/// dc-tey4.3: a literal passed to a ByRef Variant parameter of a project class method is a private
/// copy. The JIT used to fault ("FaultDispatch reached with no pending fault"); VBA-Dictionary's
/// `d.Exists("a")` (`Exists(Key As Variant)`) does exactly this.
#[test]
fn literal_to_a_byref_variant_parameter_of_a_class_method() {
    use calcvba_differential::run_modules;
    use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};
    let class = "Public Function E1(Key As Variant) As Boolean\n E1 = (Key = \"a\")\nEnd Function\n\
                 Public Function E2(Key As Variant) As String\n Key = \"changed\"\n E2 = \"ok\"\nEnd Function\n";
    let main = "Public r As Variant\nSub Main()\n Dim d As New Dict, k As Variant\n k = \"a\"\n\
                 r = d.E1(\"a\") & d.E1(k) & d.E1(\"b\") & d.E2(\"x\") & d.E2(k) & k\nEnd Sub";
    for executor in [Executor::Vm3, Executor::Jit] {
        let o = run_modules(
            executor,
            &[("Main", Procedural, main), ("Dict", Class, class)],
            "VBAProject",
        );
        assert!(o.unsupported.is_none(), "{executor:?}: {:?}", o.unsupported);
        let snap = o
            .result
            .unwrap_or_else(|e| panic!("{executor:?}: {e}; {:?}", o.err));
        assert_eq!(
            snap[0],
            Canon::Str("TrueTrueFalseokokchanged".into()),
            "{executor:?}"
        );
    }
}

/// dc-tey4.3: `For Each` over a built-in Collection that never had an item added runs zero times.
/// The JIT raised 438 (no native state yet, so the enumerator lookup failed); VBA-JSON round-trips
/// `[]` through exactly this.
#[test]
fn for_each_over_an_empty_collection_runs_zero_times() {
    both(
        "Public r As Variant
Function F(j As Variant) As String
    Dim v As Variant, s As String
    For Each v In j
        s = s & \"x\"
    Next v
    F = \"n\" & s
End Function
Sub Main()
    Dim c As New Collection, w As Variant, t As String
    For Each w In c
        t = t & \"y\"
    Next w
    r = t & F(c)
    c.Add 1
    r = r & F(c)
End Sub",
        &Canon::Str("nnx".into()),
    );
}

/// Excel 16.0.20729 with `As Worksheet`: an `Object` variable goes to a typed ByRef parameter. Not
/// set, the procedure sees Nothing and the variable holds what it put there; another object is
/// error 13 and stays in the variable.
#[test]
fn an_object_variable_for_a_typed_byref_parameter() {
    both(
        r#"Public r As Variant
Sub Main()
    Dim held As Object, many(1) As Object
    Take held, 1
    Take held, 2
    Take many(1), 1
    r = r & many(1).Count & (many(0) Is Nothing)
    Set held = CreateObject("Scripting.Dictionary")
    On Error Resume Next
    Take held, 1
    r = r & " " & Err.Number & TypeName(held)
End Sub
Sub Take(ByRef c As Collection, ByVal times As Long)
    r = r & (c Is Nothing) & " "
    If c Is Nothing Then Set c = New Collection
    c.Add times
    If times = 2 Then r = r & c.Count & " ": Set c = Nothing
End Sub
"#,
        &canon(&Variant::from_string(
            "True False 2 True 1True 13Dictionary",
        )),
    );
}

/// The same for a method of a project class, and for a class of the project as the type.
#[test]
fn an_object_variable_for_a_typed_byref_parameter_of_a_method() {
    use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};
    let modules = [
        (
            "Main",
            Procedural,
            r#"Public r As Variant
Sub Main()
    Dim s As New Shelf, held As Object
    s.Take held
    s.Take held
    r = r & held.Count
    Set held = New Collection
    On Error Resume Next
    s.Take held
    r = r & " " & Err.Number & TypeName(held)
End Sub
"#,
        ),
        (
            "Shelf",
            Class,
            r#"Public Count As Long
Public Sub Take(ByRef other As Shelf)
    If other Is Nothing Then Set other = New Shelf
    other.Count = other.Count + 1
End Sub
"#,
        ),
    ];
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = calcvba_differential::run_modules(executor, &modules, "VBAProject");
        let snapshot = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?}: {e}"));
        assert_eq!(
            snapshot.first(),
            Some(&canon(&Variant::from_string("2 13Collection"))),
            "{executor:?}"
        );
    }
}

/// `Module.Variable.Member.Member`: the variable is typed as a class of the project, and so is what it holds.
#[test]
fn a_chain_from_another_modules_variable() {
    use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};
    let modules = [
        (
            "Main",
            Procedural,
            r#"Public r As Variant
Sub Main()
    Set Store.Held = New Shelf
    Set Store.Held.Inner = New Shelf
    Set Store.Held.List = New Collection
    Store.Held.List.Add 7
    Store.Held.Inner.Count = 3
    r = Store.Held.Inner.Count & Store.Made.Inner.Count & Store.Held.List.Count & Store.Held.List.Item(1) & " "
    If Not Store.Held.Flag Then r = r & "a_" & Store.Held.Inner.Count & "_" & Store.Held.List.Item(1) & "_"
End Sub
"#,
        ),
        (
            "Store",
            Procedural,
            "Public Held As Shelf\nFunction Made() As Shelf\n    Set Made = Held\nEnd Function\n",
        ),
        (
            "Shelf",
            Class,
            "Public Count As Long\nPublic Flag As Boolean\nPublic Inner As Shelf\nPublic List As Collection\n",
        ),
    ];
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = calcvba_differential::run_modules(executor, &modules, "VBAProject");
        let snapshot = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?}: {e}"));
        assert_eq!(
            snapshot.first(),
            Some(&canon(&Variant::from_string("3317 a_3_7_"))),
            "{executor:?}"
        );
    }
}
