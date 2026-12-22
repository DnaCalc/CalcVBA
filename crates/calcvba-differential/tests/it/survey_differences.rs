//! Differences between VM3 and the JIT that `source_parity survey` found.

use calcvba_differential::{Canon, Executor, RunOutcome, run_modules, run_with_project};
use calcvba_symbol::manifest::ModuleKind;

/// Run on both engines, which must agree, and return the one outcome.
fn both(source: &str) -> RunOutcome {
    let [vm3, jit] =
        [Executor::Vm3, Executor::Jit].map(|executor| run_with_project(executor, source, "Survey"));
    assert_eq!(jit.unsupported, None, "{source}");
    assert_eq!(vm3.raised, jit.raised, "{source}");
    assert_eq!(vm3.err, jit.err, "{source}");
    assert_eq!(vm3.result, jit.result, "{source}");
    vm3
}

fn text(outcome: &RunOutcome) -> String {
    match outcome.result.as_ref().map(|values| &values[0]) {
        Ok(Canon::Str(text)) => text.clone(),
        other => panic!("no text: {other:?} {:?}", outcome.err),
    }
}

#[test]
fn for_each_over_nothing_is_error_91() {
    for declared in ["Object", "Collection", "Variant"] {
        let outcome = both(&format!(
            "Public r As Variant\nSub Main()\nDim o As {declared}, v As Variant\n\
             Set o = Nothing\nFor Each v In o\nNext\nEnd Sub\n"
        ));
        assert_eq!(outcome.err.number, 91, "{declared}");
    }
    let scalar =
        both("Sub Main()\nDim x As Variant, v As Variant\nx = 5\nFor Each v In x\nNext\nEnd Sub\n");
    assert_eq!(scalar.err.number, 13);
}

#[test]
fn a_failed_concatenation_names_the_project_as_source() {
    let outcome = both(
        "Public r As String\nSub Main()\nOn Error Resume Next\nDim v As Variant\n\
         v = Array(1, 2)\nr = v & \"\"\nr = Err.Number & \" \" & Err.Source\nEnd Sub\n",
    );
    assert_eq!(text(&outcome), "13 Survey");
}

/// A standard module `Main` and one class, on both engines.
fn both_with_class(main: &str, class: &str, class_source: &str) -> RunOutcome {
    let modules = [
        ("Main", ModuleKind::Procedural, main),
        (class, ModuleKind::Class, class_source),
    ];
    let [vm3, jit] =
        [Executor::Vm3, Executor::Jit].map(|executor| run_modules(executor, &modules, "Survey"));
    assert_eq!(jit.unsupported, None, "{main}{class_source}");
    assert_eq!(vm3.raised, jit.raised, "{main}{class_source}");
    assert_eq!(vm3.err, jit.err, "{main}{class_source}");
    assert_eq!(vm3.result, jit.result, "{main}{class_source}");
    vm3
}

#[test]
fn class_initialize_reads_an_as_new_field_through_its_own_property() {
    let outcome = both_with_class(
        "Public r As String\nSub Main()\nDim o As K\nSet o = New K\nr = o.Count & \"\"\nEnd Sub\n",
        "K",
        "Private items As New Collection\nPrivate Sub Class_Initialize()\n\
         If Me.Count = 0 Then items.Add 5\nEnd Sub\n\
         Property Get Count() As Long\nCount = items.Count\nEnd Property\n",
    );
    assert_eq!(text(&outcome), "1");
}

#[test]
fn class_initialize_adds_to_an_as_new_field() {
    let outcome = both_with_class(
        "Public r As String\nSub Main()\nDim o As K\nSet o = New K\nr = o.Count & \"\"\nEnd Sub\n",
        "K",
        "Private items As New Collection\nPrivate Sub Class_Initialize()\n\
         Dim i As Long\nFor i = 1 To 3\nitems.Add i\nNext\nEnd Sub\n\
         Property Get Count() As Long\nCount = items.Count\nEnd Property\n",
    );
    assert_eq!(text(&outcome), "3");
}

#[test]
fn class_fields_pass_by_reference_to_typed_parameters() {
    let outcome = both_with_class(
        "Public r As String\nSub Main()\nDim o As New K\nr = o.Run()\nEnd Sub\n",
        "K",
        "Private s As String, n As Long, d As Double, texts() As String, fixed(1 To 3) As Long\n\
         Private Sub Text(x As String, ParamArray rest())\nx = x & \"!\" & (UBound(rest) + 1)\nEnd Sub\n\
         Private Sub Whole(x As Long, ParamArray rest())\nx = x + 7\nEnd Sub\n\
         Private Sub Half(x As Double, ParamArray rest())\nx = x / 2\nEnd Sub\n\
         Private Sub Fill(x() As String)\nReDim Preserve x(1 To 2)\nx(1) = x(1) & \"q\"\nEnd Sub\n\
         Private Sub Same(x() As String, y() As String)\ny(2) = x(1) & \"z\"\nEnd Sub\n\
         Public Function Run() As String\n\
         s = \"a\": n = 5: d = 3: fixed(2) = 40000\n\
         Text s, 1, 2: Text s\nWhole n, 1: Whole fixed(2)\nHalf d\n\
         Fill texts: Fill texts: Same texts, texts: Text texts(1), 1\n\
         Run = s & \" \" & n & \" \" & fixed(2) & \" \" & d & \" \" & Join(texts, \",\")\nEnd Function\n",
    );
    assert_eq!(text(&outcome), "a!2!0 12 40007 1.5 qq!1,qqz");
}
