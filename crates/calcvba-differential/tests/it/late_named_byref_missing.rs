//! dc-jrthq lane H, measured in Excel VBA (`conformance/excel-measurements/spec-pass/SpecExpr`):
//! a named argument in a late-bound call passes ByRef like a positional one, and an omitted
//! ParamArray element is Missing (vbError DISP_E_PARAMNOTFOUND), not Empty.

use calcvba_differential::{Canon, Executor, run_modules};
use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};

const K: &str = "Option Explicit\n\
Public Sub Bump(n As Long)\n    n = n + 1\nEnd Sub\n\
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
