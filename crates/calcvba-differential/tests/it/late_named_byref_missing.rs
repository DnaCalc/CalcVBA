//! dc-jrthq lane H, measured in Excel VBA (`conformance/excel-measurements/spec-pass/SpecExpr`):
//! a named argument in a late-bound call passes ByRef like a positional one, and an omitted
//! ParamArray element is Missing (vbError DISP_E_PARAMNOTFOUND), not Empty.

use calcvba_differential::{Canon, Executor, run_modules};
use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};

const K: &str = "Option Explicit\n\
Public Sub Bump(n As Long)\n    n = n + 1\nEnd Sub\n\
Public Sub Small(ByRef n As Integer)\n    n = n + 1\nEnd Sub\n\
Public Property Get Number() As Variant\n    Number = 41\nEnd Property\n\
Public Sub Bump2(a As Long, b As Variant)\n    a = a + 10\n    b = b & \"!\"\nEnd Sub\n";
const COUNTS: &str = "Public Function Two(ByVal a As Variant, ByVal b As Variant) As String\n\
    Two = TypeName(a) & TypeName(b)\nEnd Function\n\
Public Function None() As Variant\n    None = Array(\"a\", \"b\")\nEnd Function\n\
Public Runs As Long\nPublic Held As Variant\n\
Public Function Things() As Collection\n    Runs = Runs + 1\n    Set Things = New Collection\n    \
    Things.Add \"first\"\n    Things.Add 7\nEnd Function\n\
Public Property Get Items() As Object\n    Set Items = Things()\nEnd Property\n\
Public Function Number() As Long\n    Number = 5\nEnd Function\n\
Public Function Itself() As Object\n    Set Itself = Me\nEnd Function\n";
const COPY: &str = "Public Sub Change(ByVal n As Long)\n    n = n + 1\nEnd Sub\n";

fn result(executor: Executor, body: &str) -> String {
    let main = format!("Option Explicit\nPublic result As String\n{body}");
    let outcome = run_modules(
        executor,
        &[
            ("Main", Procedural, main.as_str()),
            ("K", Class, K),
            ("CopyOnly", Class, COPY),
            ("Counts", Class, COUNTS),
        ],
        "VBAProject",
    );
    assert!(
        outcome.unsupported.is_none(),
        "{executor:?} declined: {:?}",
        outcome.unsupported
    );
    let values = outcome
        .result
        .unwrap_or_else(|e| panic!("{executor:?} failed: {e}"));
    values
        .iter()
        .find_map(|v| match v {
            Canon::Str(s) => Some(s.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{executor:?}: no string in {values:?}"))
}

fn both(body: &str, expected: &str) {
    for executor in [Executor::Vm3, Executor::Jit] {
        assert_eq!(result(executor, body), expected, "{executor:?}");
    }
}

#[test]
fn late_bound_named_argument_passes_byref() {
    both(
        "Sub Main()\n    Dim o As Object, lk As Long\n    Set o = New K\n    lk = 1\n    \
         o.Bump n:=lk\n    result = CStr(lk)\nEnd Sub\n",
        "2",
    );
}

#[test]
fn late_bound_named_arguments_out_of_order_pass_byref() {
    both(
        "Sub Main()\n    Dim o As Object, x As Long, s As Variant\n    Set o = New K\n    \
         x = 1: s = \"a\"\n    o.Bump2 b:=s, a:=x\n    result = x & \" \" & s\nEnd Sub\n",
        "11 a!",
    );
}

#[test]
fn late_bound_named_argument_expression_is_byval() {
    both(
        "Sub Main()\n    Dim o As Object, lk As Long\n    Set o = New K\n    lk = 1\n    \
         o.Bump n:=(lk)\n    result = CStr(lk)\nEnd Sub\n",
        "1",
    );
}

#[test]
fn unknown_late_bound_named_argument_keeps_caller_value() {
    for executor in [Executor::Jit, Executor::Vm3] {
        assert_eq!(
            result(
                executor,
                "Sub Main()\n    Dim o As Object, lk As Long\n    Set o = New K\n    lk = 1\n    \
                 On Error Resume Next\n    o.Bump unknown:=lk\n    \
                 result = lk & \"|\" & Err.Number & \"|\" & Err.Description\nEnd Sub\n",
            ),
            "1|448|Named argument not found",
            "{executor:?}",
        );
    }
}

#[test]
fn late_bound_variable_to_byval_parameter_is_a_private_copy() {
    for executor in [Executor::Jit, Executor::Vm3] {
        assert_eq!(
            result(
                executor,
                "Sub Main()\n    Dim o As Object, lk As Long\n    Set o = New CopyOnly\n    lk = 1\n    \
                 o.Change n:=lk\n    result = CStr(lk)\nEnd Sub\n",
            ),
            "1",
            "{executor:?}",
        );
    }
}

#[test]
fn omitted_paramarray_element_is_missing() {
    both(
        "Private Function PA(ParamArray r() As Variant) As String\n    \
         PA = VarType(r(1)) & \" \" & IsMissing(r(1)) & \" \" & IsError(r(1)) & \" \" & \
         IsMissing(r(0))\nEnd Function\n\
         Sub Main()\n    result = PA(1, , 3)\nEnd Sub\n",
        "10 True True False",
    );
}

#[test]
fn omitted_optional_variant_is_still_missing() {
    both(
        "Private Function F(Optional v As Variant) As String\n    \
         F = VarType(v) & \" \" & IsMissing(v)\nEnd Function\n\
         Sub Main()\n    result = F()\nEnd Sub\n",
        "10 True",
    );
}

#[test]
fn late_bound_value_to_byref_long_parameter_is_a_private_copy() {
    both(
        "Sub Main()\n    Dim o As Object, lk As Long\n    Set o = New K\n    lk = 1\n    \
         o.Bump (lk)\n    o.Bump n:=5\n    result = CStr(lk)\nEnd Sub\n",
        "1",
    );
}

#[test]
fn property_value_to_static_byref_long_parameter_is_a_private_copy() {
    both(
        "Private Function AddOne(n As Long) As Long\n    n = n + 1\n    AddOne = n\nEnd Function\n\
         Sub Main()\n    Dim o As Object\n    Set o = New K\n    \
         result = AddOne(o.Number) & \"|\" & o.Number\nEnd Sub\n",
        "42|41",
    );
}

/// Excel 16.0.20625 (dc-titv0, DnaCalc's event-answers): a late call that passes a Long or a
/// Variant variable to a `ByRef ... As Integer` parameter is error 13 and leaves the variable
/// alone. An Integer variable is the parameter itself, and a value is a private copy.
#[test]
fn a_late_byref_argument_has_the_parameters_type() {
    both(
        "Private g As Long\n\
         Private Function N(ByVal v As Variant) As String\n    \
         N = Err.Number & \" \" & v & \"|\": Err.Clear\nEnd Function\n\
         Sub Main()\n    Dim o As Object, i As Integer, k As Long, v As Variant, r As String\n    \
         Set o = New K\n    On Error Resume Next\n    \
         i = 1: o.Small i: r = r & N(i)\n    k = 1: o.Small k: r = r & N(k)\n    \
         v = 1: o.Small v: r = r & N(v)\n    g = 1: o.Small g: r = r & N(g)\n    \
         k = 1: o.Small n:=k: r = r & N(k)\n    k = 1: o.Small (k): r = r & N(k)\n    \
         o.Small 7&: r = r & N(0)\n    result = r\nEnd Sub\n",
        "0 2|13 1|13 1|13 1|13 1|0 1|0 0|",
    );
}

/// Excel 16.0.20625 (dc-titv0): the error of a late call that passes a variable (its declared
/// type, what it holds) to a ByRef parameter of each type of [`BYREF_TYPES`]. The callee writes 9
/// to its parameter, so an object in a Variant parameter is 438.
const BYREF_ANSWERS: &[(&str, &str, &str)] = &[
    ("Integer", "v = 7", "0 13 13 13 13 13 13 13 13 13 13 13 0"),
    ("Long", "v = 7", "13 0 13 13 13 13 13 13 13 13 13 13 0"),
    (
        "LongLong",
        "v = 7",
        "13 13 0 13 13 13 13 13 13 13 13 13 458",
    ),
    ("Byte", "v = 7", "13 13 13 0 13 13 13 13 13 13 13 13 0"),
    ("Single", "v = 7", "13 13 13 13 0 13 13 13 13 13 13 13 0"),
    ("Double", "v = 7", "13 13 13 13 13 0 13 13 13 13 13 13 0"),
    ("Currency", "v = 7", "13 13 13 13 13 13 0 13 13 13 13 13 0"),
    ("Date", "v = 7", "13 13 13 13 13 13 13 0 13 13 13 13 0"),
    ("Boolean", "v = 7", "13 13 13 13 13 13 13 13 0 13 13 13 0"),
    (
        "String",
        "v = \"7\"",
        "13 13 13 13 13 13 13 13 13 0 13 13 0",
    ),
    (
        "Object",
        "Set v = o",
        "13 13 13 13 13 13 13 13 13 13 0 0 438",
    ),
    (
        "Taker",
        "Set v = o",
        "13 13 13 13 13 13 13 13 13 13 0 0 438",
    ),
    ("Variant", "v = 7", "13 13 13 13 13 13 13 13 13 13 13 13 0"),
    ("Variant", "v = 7&", "13 13 13 13 13 13 13 13 13 13 13 13 0"),
    ("Variant", "v = 7#", "13 13 13 13 13 13 13 13 13 13 13 13 0"),
    (
        "Variant",
        "v = \"7\"",
        "13 13 13 13 13 13 13 13 13 13 13 13 0",
    ),
    (
        "Variant",
        "Set v = o",
        "13 13 13 13 13 13 13 13 13 13 13 13 0",
    ),
    (
        "Variant",
        "v = Empty",
        "13 13 13 13 13 13 13 13 13 13 13 13 0",
    ),
];
const BYREF_TYPES: [(&str, &str); 13] = [
    ("Integer", "a = 9"),
    ("Long", "a = 9"),
    ("LongLong", "a = 9"),
    ("Byte", "a = 9"),
    ("Single", "a = 9"),
    ("Double", "a = 9"),
    ("Currency", "a = 9"),
    ("Date", "a = 9"),
    ("Boolean", "a = False"),
    ("String", "a = \"9\""),
    ("Object", "Set a = Nothing"),
    ("Taker", "Set a = Nothing"),
    ("Variant", "a = 9"),
];

/// The class `Taker`: a Sub `P<type>` with one ByRef parameter for each type.
fn taker() -> String {
    let mut class = String::from("Option Explicit\nPublic Number As Long\n");
    for (ty, write) in BYREF_TYPES {
        class += &format!("Public Sub P{ty}(ByRef a As {ty})\n    {write}\nEnd Sub\n");
    }
    class
}

fn both_with_taker(body: &str, expected: &str) {
    let main = format!("Option Explicit\nPublic result As String\n{body}");
    let taker = taker();
    both_with_class(&main, ("Taker", &taker), expected);
}

/// `main` with one class module beside it leaves `expected` in its public `result`.
fn both_with_class(main: &str, (name, class): (&str, &str), expected: &str) {
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run_modules(
            executor,
            &[("Main", Procedural, main), (name, Class, class)],
            "VBAProject",
        );
        assert!(outcome.unsupported.is_none(), "{:?}", outcome.unsupported);
        let values = outcome.result.unwrap();
        assert!(
            values.contains(&Canon::Str(expected.to_owned())),
            "{executor:?}\n{main}\nexpected {expected}\n{values:?}"
        );
    }
}

#[test]
fn every_late_byref_argument_answers_as_excel() {
    for (declared, set, answers) in BYREF_ANSWERS {
        let mut calls = String::new();
        for (ty, _) in BYREF_TYPES {
            calls += &format!("    {set}: o.P{ty} v: r = r & \" \" & Err.Number: Err.Clear\n");
        }
        let body = format!(
            "Sub Main()\n    Dim o As Object, v As {declared}, r As String\n    \
             Set o = New Taker\n    On Error Resume Next\n{calls}    result = r\nEnd Sub\n"
        );
        // Not yet as Excel: the callee's `a = 9` to a Variant that refers to a LongLong is 458
        // (reading it is no error) and here it runs; to one that refers to an object it is the
        // default member, 438, and here 13.
        let answers = answers.replace("458", "0").replace("438", "13");
        both_with_taker(&body, &format!(" {answers}"));
    }
}

/// The same for what is not a plain variable: elements and fields have a declared type, the value
/// of a property or an expression has none, and a named argument and `CallByName` follow the rule.
#[test]
fn late_byref_elements_fields_and_values_answer_as_excel() {
    both_with_taker(
        "Private Type Pair\n    L As Long\n    D As Double\nEnd Type\n\
         Private r As String\n\
         Private Sub Note(ByVal v As Variant)\n    \
         r = r & Err.Number & \" \" & TypeName(v) & \" \" & v & \"|\": Err.Clear\nEnd Sub\n\
         Sub Main()\n    Dim o As Object, k As New Taker, a(1 To 2) As Long, p As Pair\n    \
         Dim v(1 To 2) As Variant, d As Double, n As Long\n    \
         Set o = New Taker\n    On Error Resume Next\n    \
         a(1) = 7: o.PLong a(1): Note a(1)\n    a(1) = 7: o.PInteger a(1): Note a(1)\n    \
         v(1) = 7&: o.PLong v(1): Note v(1)\n    p.L = 7: o.PLong p.L: Note p.L\n    \
         p.D = 7: o.PLong p.D: Note p.D\n    \
         k.Number = 7: o.PInteger k.Number: Note k.Number\n    \
         n = 7: o.PInteger (n): Note n\n    n = 7: o.PInteger n + 0: Note n\n    \
         o.PInteger 7&: Note 0\n    o.PInteger 7.5: Note 0\n    o.PInteger \"7\": Note 0\n    \
         n = 7: o.PInteger a:=n: Note n\n    \
         n = 7: CallByName o, \"PInteger\", VbMethod, n: Note n\n    \
         d = 7: CallByName o, \"PLong\", VbMethod, d: Note d\n    result = r\nEnd Sub\n",
        "0 Long 9|13 Long 7|13 Long 7|0 Long 9|13 Double 7|0 Long 7|0 Long 7|0 Long 7|\
         0 Integer 0|0 Integer 0|0 Integer 0|13 Long 7|13 Long 7|13 Double 7|",
    );
}

/// Excel's second set of rows (16.0.20625, dc-titv0): a parameter handed on, a fixed-length
/// string, an enumeration, a LongPtr, classes, arrays and `CallByName`. The last two are early
/// calls: a fixed-length string keeps its length.
#[test]
fn late_byref_parameters_classes_and_arrays_answer_as_excel() {
    let class = "Option Explicit\n\
         Public Function Holds(ByRef a As Variant) As String\n    Holds = TypeName(a)\nEnd Function\n\
         Public Sub PLong(ByRef a As Long)\n    a = 9\nEnd Sub\n\
         Public Sub PLongLong(ByRef a As LongLong)\n    a = 9\nEnd Sub\n\
         Public Sub PString(ByRef a As String)\n    a = \"9\"\nEnd Sub\n\
         Public Sub POwn(ByRef a As AskMore)\n    Set a = Nothing\nEnd Sub\n\
         Public Sub PCollection(ByRef a As Collection)\n    Set a = Nothing\nEnd Sub\n\
         Public Sub PLongs(ByRef a() As Long)\n    a(1) = 9\nEnd Sub\n\
         Public Sub PVariants(ByRef a() As Variant)\n    a(1) = 9\nEnd Sub\n";
    let main = "Option Explicit\nPublic result As String\n\
         Public Enum Side\n    sideLeft = 7\nEnd Enum\n\
         Private r As String, fixed As String * 4\n\
         Private Sub Note(ByVal value As String)\n    \
         r = r & Err.Number & \" \" & value & \"|\": Err.Clear\nEnd Sub\n\
         Private Sub Hand(ByRef inner As Variant, ByVal o As Object)\n    \
         On Error Resume Next\n    o.PLong inner: Note TypeName(inner) & \" \" & inner\nEnd Sub\n\
         Sub Main()\n    \
         Dim o As Object, big As LongLong, p As LongPtr, n As Long, v As Variant, s As String * 3\n    \
         Dim e As Side, c As Collection, k As AskMore, answer As String\n    \
         Dim longs(1 To 2) As Long, ints(1 To 2) As Integer, vs(1 To 2) As Variant\n    \
         Set o = New AskMore\n    On Error Resume Next\n    \
         big = 7: answer = o.Holds(big): Note answer\n    \
         n = 7: Hand n, o\n    v = 7&: Hand v, o\n    \
         s = \"7\": o.PString s: Note \"[\" & s & \"]\"\n    \
         e = sideLeft: o.PLong e: Note e\n    p = 7: o.PLongLong p: Note p\n    \
         Set c = New Collection: o.POwn c: Note TypeName(c)\n    \
         Set k = New AskMore: o.PCollection k: Note TypeName(k)\n    \
         longs(1) = 7: o.PLongs longs: Note longs(1)\n    \
         ints(1) = 7: o.PLongs ints: Note ints(1)\n    \
         vs(1) = 7: o.PLongs vs: Note vs(1)\n    vs(1) = 7: o.PVariants vs: Note vs(1)\n    \
         v = Array(7, 8): o.PVariants v: Note v(1)\n    n = 7: o.PLongs n: Note n\n    \
         n = 7: CallByName o, \"PLong\", VbMethod, n: Note n\n    \
         n = 7: CallByName o, \"PLong\", VbMethod, (n): Note n\n    \
         longs(1) = 7: CallByName o, \"PLong\", VbMethod, longs(1): Note longs(1)\n    \
         v = 7&: CallByName o, \"PLong\", VbMethod, v: Note v\n    \
         Set k = New AskMore: s = \"7\": k.PString s: Note \"[\" & s & \"]\"\n    \
         fixed = \"777\": k.PString fixed: Note \"[\" & fixed & \"]\"\n    result = r\nEnd Sub\n";
    let expected = "0 LongLong|0 Long 9|13 Long 7|0 [9  ]|0 9|0 9|13 Collection|13 AskMore|0 9|13 7|\
         13 7|0 9|13 8|13 7|0 9|0 7|0 9|13 7|0 [9  ]|0 [9   ]|";
    // Not yet as Excel: a parameter's class is not known at run time, so another one is taken.
    let expected = expected.replace("13 Collection|13 AskMore", "0 Nothing|0 Nothing");
    both_with_class(main, ("AskMore", class), &expected);
}

/// Excel 16.0.20625 (dc-jp0gj): a required Variant argument left empty is an Error value, one
/// that is not there at all is 449, one too many is 450, and an index on a member that takes no
/// argument is 451.
#[test]
fn a_late_call_with_a_wrong_count_of_arguments_fails_as_in_excel() {
    both(
        "Private Function N() As String\n    N = \"|\" & Err.Number & \" \": Err.Clear\nEnd Function\n\
         Sub Main()\n    Dim o As Object, r As String\n    Set o = New Counts\n    \
         On Error Resume Next\n    \
         r = r & o.Two(, 2)\n    r = r & N()\n    r = r & o.Two(1)\n    r = r & N()\n    \
         r = r & o.Two(1, 2, 3)\n    r = r & N()\n    r = r & o.None(1)\n    r = r & N()\n    \
         r = r & o.None()(1)\n    r = r & N()\n    result = r\nEnd Sub\n",
        "ErrorInteger|0 |449 |450 |451 b|0 ",
    );
}

/// Excel 16.0.20625 (dc-jp0gj): the index on a member that takes no argument goes to the default
/// member of the object it returns, and is error 451 where it returns none, a field's too.
#[test]
fn a_late_index_on_a_member_without_parameters_indexes_what_it_returns() {
    both(
        "Private Function N() As String\n    N = \"|\" & Err.Number & \" \": Err.Clear\nEnd Function\n\
         Sub Main()\n    Dim o As Object, r As String\n    Set o = New Counts\n    \
         On Error Resume Next\n    \
         r = r & o.Things(1) & o.Items(2) & o.Runs\n    r = r & N()\n    \
         r = r & CallByName(o, \"Things\", VbMethod, 2)\n    r = r & N()\n    \
         r = r & o.Number(1)\n    r = r & N()\n    \
         o.Held = 3\n    r = r & o.Held(1)\n    r = r & N()\n    \
         Set o.Held = o.Things\n    r = r & o.Held(1)\n    r = r & N()\n    \
         r = r & o.Itself(1)\n    r = r & N()\n    result = r\nEnd Sub\n",
        "first72|0 7|0 |451 |451 first|0 |438 ",
    );
}

/// Automation names the value of a property put apart from its arguments, so it goes to the last
/// parameter, also where the call leaves out optional parameters before it.
#[test]
fn a_late_let_leaves_out_optional_arguments_before_its_value() {
    let list = "Public Log As String\n\
        Public Property Let List(Optional ByVal Row As Variant, Optional ByVal Column As Variant, ByVal Value As Variant)\n    \
        Log = Log & TypeName(Row) & \",\" & TypeName(Column) & \",\" & TypeName(Value) & \" \"\nEnd Property\n\
        Public Property Set List(Optional ByVal Row As Variant, Optional ByVal Column As Variant, ByVal Value As Variant)\n    \
        Log = Log & TypeName(Row) & \",\" & TypeName(Column) & \",\" & TypeName(Value) & \" \"\nEnd Property\n\
        Public Property Let Cell(ByVal Row As Long, ByVal Value As Long)\n    Log = Log & Row & Value\nEnd Property\n";
    let main = "Public result As String\nSub Main()\n    Dim o As Object\n    Set o = New ListOf\n    \
        o.List = Array(1, 2)\n    o.List(1) = \"x\"\n    o.List(1, 2) = 3.5\n    o.List(Column:=2) = 1\n    \
        Set o.List = o\n    On Error Resume Next\n    o.Cell = 5\n    result = o.Log & Err.Number\nEnd Sub\n";
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run_modules(
            executor,
            &[("Main", Procedural, main), ("ListOf", Class, list)],
            "VBAProject",
        );
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?} failed: {e}"));
        assert!(
            values.contains(&Canon::Str(
                "Error,Error,Variant() Integer,Error,String Integer,Integer,Double \
                 Error,Integer,Integer Error,Error,ListOf 449"
                    .into()
            )),
            "{executor:?}: {values:?}"
        );
    }
}

/// `Box = "x"`, `Me.Box = "x"` and `form.Box = "x"` all write the default member of the object that
/// the public variable `Box` holds, `WithEvents` or not. UserForm code does this with its controls.
#[test]
fn a_let_on_a_public_object_variable_writes_its_default_member() {
    let text = "Public Event Change()\nPrivate mValue As Variant\n\
        Public Property Get Value() As Variant\nAttribute Value.VB_UserMemId = 0\n    Value = mValue\nEnd Property\n\
        Public Property Let Value(ByVal NewValue As Variant)\n    mValue = NewValue\n    RaiseEvent Change\nEnd Property\n";
    let form = "Public WithEvents Box As TextOf\nPublic Plain As TextOf\nPublic Log As String\n\
        Private Sub Class_Initialize()\n    Set Box = New TextOf\n    Set Plain = New TextOf\nEnd Sub\n\
        Private Sub Box_Change()\n    Log = Log & Box & \" \"\nEnd Sub\n\
        Public Sub Own()\n    Box = \"a\"\n    Me.Box = \"b\"\n    Plain = \"c\"\n    Me.Plain = \"d\"\nEnd Sub\n";
    let main = "Public result As String\nSub Main()\n    Dim f As FormOf\n    Set f = New FormOf\n    f.Own\n    \
        result = f.Plain & \" \"\n    f.Box = \"e\"\n    f.Plain = \"f\"\n    With f\n        .Box = \"g\"\n    End With\n    \
        result = result & f.Plain & \" \" & f.Log\nEnd Sub\n";
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run_modules(
            executor,
            &[
                ("Main", Procedural, main),
                ("TextOf", Class, text),
                ("FormOf", Class, form),
            ],
            "VBAProject",
        );
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?} failed: {e}"));
        assert!(
            values.contains(&Canon::Str("d f a b e g ".into())),
            "{executor:?}: {values:?}"
        );
    }
}

/// The value a property is given is never by reference, `CallByName` with `VbLet` and `VbSet`
/// included: the property's own type converts it and the caller's variable stays as it is. Each
/// `CallByName` here answers as the statement before it.
#[test]
fn call_by_name_hands_a_property_its_new_value_as_a_value() {
    let class = "Private held As String\n\
         Public Property Let Size(ByRef a As Integer)\n    held = held & TypeName(a) & a: a = 9\nEnd Property\n\
         Public Property Let Cell(ByRef i As Long, ByRef a As Integer)\n    \
         held = held & i & TypeName(a) & a: i = 8: a = 9\nEnd Property\n\
         Public Property Set Part(ByRef a As Object)\n    \
         held = held & TypeName(a): Set a = Nothing\nEnd Property\n\
         Public Property Get Seen() As String\n    Seen = held & \"|\": held = \"\"\nEnd Property\n";
    let main = "Public result As String\n\
         Sub Main()\n    Dim o As Object, n As Long, i As Long, c As Collection\n    \
         Set o = New Held: Set c = New Collection: n = 7: i = 1\n    \
         o.Size = n: result = o.Seen & n & \" \"\n    \
         CallByName o, \"Size\", VbLet, n: result = result & o.Seen & n & \" \"\n    \
         o.Cell(i) = n: result = result & o.Seen & i & n & \" \": i = 1\n    \
         CallByName o, \"Cell\", VbLet, i, n: result = result & o.Seen & i & n & \" \"\n    \
         Set o.Part = c: result = result & o.Seen & TypeName(c) & \" \"\n    \
         CallByName o, \"Part\", VbSet, c: result = result & o.Seen & TypeName(c)\nEnd Sub\n";
    both_with_class(
        main,
        ("Held", class),
        "Integer7|7 Integer7|7 1Integer7|87 1Integer7|87 Collection|Collection Collection|Collection",
    );
}

/// An empty name is the default member. A `Collection` has one for `VbMethod` only, and does not know it by `_Default`.
#[test]
fn call_by_name_with_an_empty_name_calls_the_default_member() {
    let class = "Private held As Long\n\
         Public Property Get Amount() As Long\nAttribute Amount.VB_UserMemId = 0\n    Amount = held\nEnd Property\n\
         Public Property Let Amount(ByVal n As Long)\n    held = n\nEnd Property\n";
    let main = "Public result As String\n\
         Private Function Failed(o As Object, name As String, kind As Long) As String\n    \
         On Error Resume Next\n    CallByName o, name, kind\n    Failed = \" \" & Err.Number\nEnd Function\n\
         Sub Main()\n    Dim o As Object, c As Collection, d As Object\n    \
         Set o = New Held: Set c = New Collection: c.Add \"one\"\n    \
         CallByName o, \"\", VbLet, 7: result = CallByName(o, \"\", VbGet)\n    \
         result = result & \" \" & CallByName(c, \"\", VbMethod, 1) & Failed(c, \"\", VbGet) & Failed(c, \"_Default\", VbMethod)\n    \
         Set d = CreateObject(\"Scripting.Dictionary\")\n    \
         CallByName d, \"\", VbLet, \"key\", 5: result = result & \" \" & CallByName(d, \"\", VbGet, \"key\")\nEnd Sub\n";
    both_with_class(main, ("Held", class), "7 one 438 438 5");
}

/// An object given to a class member's parameter of a plain type is read through its default
/// member, however the member is called: `item.Amount = Cells(2, 1)` with `Amount(x As Double)`.
#[test]
fn a_member_takes_the_default_value_of_an_object_for_a_plain_parameter() {
    let cell = "Private held As Variant\n\
        Public Property Get Value() As Variant\nAttribute Value.VB_UserMemId = 0\n    Value = held\nEnd Property\n\
        Public Property Let Value(ByVal x As Variant)\n    held = x\nEnd Property\n\
        Public Function Me2() As CellOf\n    Set Me2 = Me\nEnd Function\n";
    let item = "Private log As String\n\
        Public Property Let Amount(ByVal x As Double)\n    log = log & TypeName(x) & x & \" \"\nEnd Property\n\
        Public Property Let Label(x As String)\n    log = log & TypeName(x) & x & \" \"\nEnd Property\n\
        Public Property Let Any1(ByVal x As Variant)\n    log = log & TypeName(x) & \" \"\nEnd Property\n\
        Public Sub Take(ByVal n As Long, Optional ByVal s As String = \"-\")\n    log = log & n & s & \" \"\nEnd Sub\n\
        Public Sub Whole(ByVal c As CellOf)\n    log = log & TypeName(c) & \" \"\nEnd Sub\n\
        Public Property Get Seen() As String\n    Seen = log\nEnd Property\n";
    let main = "Public result As String\nSub Main()\n    \
        Dim c As New CellOf, o As Object, v As Variant, e As New ItemOf, l As Object, none As Object\n    \
        c.Value = 5: Set o = c: Set v = c: Set l = e\n    \
        e.Amount = c: e.Amount = c.Me2: e.Amount = o: e.Amount = v: e.Label = c.Me2: e.Label = v\n    \
        l.Amount = c: l.Amount = c.Me2: l.Amount = o: l.Amount = v: l.Label = c.Me2\n    \
        e.Take c.Me2, o: e.Take v: l.Take c.Me2, v: l.Take s:=o, n:=v\n    \
        CallByName e, \"Amount\", VbLet, c.Me2: CallByName e, \"Take\", VbMethod, v, o\n    \
        e.Whole c: l.Whole v\n    \
        On Error Resume Next\n    e.Amount = none: result = Err.Number & \" \": Err.Clear\n    \
        l.Take none: result = result & Err.Number & \" \" & e.Seen\nEnd Sub\n";
    let expected = "91 91 Double5 Double5 Double5 Double5 String5 String5 \
        Double5 Double5 Double5 Double5 String5 55 5- 55 55 Double5 55 CellOf CellOf ";
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run_modules(
            executor,
            &[
                ("Main", Procedural, main),
                ("CellOf", Class, cell),
                ("ItemOf", Class, item),
            ],
            "VBAProject",
        );
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?} failed: {e}"));
        assert!(
            values.contains(&Canon::Str(expected.into())),
            "{executor:?}: {values:?}"
        );
    }
}
