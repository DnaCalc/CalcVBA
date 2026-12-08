//! dc-a7niy: OxIR lowering bugs claimed by the architecture review (dc-qgjfq), each run on
//! VM3 and the JIT.

use calcvba_differential::{Canon, Executor, canon, run, run_modules};
use calcvba_runtime::Variant;
use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};

fn check(source: &str, expected: &str) {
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

#[test]
fn double_assignment_of_string_plus_string_concatenates() {
    check(
        "Public r As Variant\nSub Main()\n    Dim a As String, b As String, d As Double\n    a = \"1\"\n    b = \"2\"\n    d = a + b\n    r = CStr(d)\nEnd Sub\n",
        "12",
    );
}

#[test]
fn double_assignment_of_variant_string_plus_string_concatenates() {
    check(
        "Public r As Variant\nSub Main()\n    Dim a As Variant, b As Variant, d As Double\n    a = \"1\"\n    b = \"2\"\n    d = a + b\n    r = CStr(d)\nEnd Sub\n",
        "12",
    );
}

#[test]
fn fixed_string_compares_as_text_with_a_variant() {
    check(
        "Public r As Variant\nSub Main()\n    Dim s As String * 2, v As Variant\n    s = \"10\"\n    v = \"2\"\n    r = CStr(s < v)\nEnd Sub\n",
        "True",
    );
}

fn class_counter_case(body: &str, want: &str) {
    let cls = format!(
        "Private i As Long\nPublic Function Run() As Long\n    Dim t As Long\n{body}End Function\n"
    );
    let main = "Public r As Variant\nSub Main()\n    Dim o As New Counter\n    r = CStr(o.Run())\nEnd Sub\n";
    for executor in [Executor::Vm3, Executor::Jit] {
        let modules = [("Counter", Class, cls.as_str()), ("Main", Procedural, main)];
        let outcome = run_modules(executor, &modules, "VBAProject");
        assert!(
            outcome.unsupported.is_none(),
            "{executor:?} unsupported: {:?}",
            outcome.unsupported
        );
        let values = outcome
            .result
            .unwrap_or_else(|e| panic!("{executor:?} run failed: {e}"));
        assert_eq!(
            values.first(),
            Some(&canon(&Variant::from_string(want))),
            "{executor:?} {values:?}"
        );
    }
}

#[test]
fn for_loop_over_a_class_field_counter() {
    class_counter_case(
        "    For i = 1 To 5\n        t = t + i\n    Next i\n    Run = t * 100 + i\n",
        "1506",
    );
}

#[test]
fn for_loop_over_a_class_field_counter_changed_by_the_body() {
    class_counter_case(
        "    For i = 1 To 5\n        t = t + i\n        i = i + 1\n    Next i\n    Run = t * 100 + i\n",
        "907",
    );
}

#[test]
fn for_loop_over_a_class_field_counter_counts_down() {
    class_counter_case(
        "    For i = 5 To 1 Step -2\n        t = t + i\n    Next i\n    Run = t * 100 + i\n",
        "899",
    );
}

#[test]
fn udts_with_different_names_assign_nested_member() {
    check(
        "Type Alpha\n    x As Long\nEnd Type\nType Beta\n    y As Long\nEnd Type\nType Outer\n    b As Beta\nEnd Type\nPublic r As Variant\nSub Main()\n    Dim a As Alpha, o As Outer, v As Beta\n    o.b.y = 4\n    v = o.b\n    a.x = 1\n    r = CStr(v.y)\nEnd Sub\n",
        "4",
    );
}
