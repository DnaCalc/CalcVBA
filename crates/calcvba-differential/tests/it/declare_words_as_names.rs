//! Excel 16.0.20625 (dc-ji7oo): the words of a `Declare` and of a `For` name procedures and
//! variables, and such a procedure is called as a statement like any other.

use calcvba_differential::{Canon, Executor, run_modules};
use calcvba_symbol::manifest::ModuleKind::Procedural;

fn both(source: &str, expected: &str) {
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run_modules(executor, &[("Main", Procedural, source)], "VBAProject");
        assert!(
            outcome.unsupported.is_none(),
            "{executor:?} declined: {:?}",
            outcome.unsupported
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

#[test]
fn procedures_named_alias_lib_text_and_step_are_called_as_statements() {
    both(
        "Option Explicit\nPublic result As String\n\
         Private Sub Alias(ByVal n As Long)\n    result = result & \"a\" & n\nEnd Sub\n\
         Private Sub Lib(ByVal n As Long)\n    result = result & \"l\" & n\nEnd Sub\n\
         Private Sub Text(ByVal n As Long)\n    result = result & \"t\" & n\nEnd Sub\n\
         Private Sub Step(ByVal n As Long)\n    result = result & \"s\" & n\nEnd Sub\n\
         Sub Main()\n    Dim g As Long\n    g = 2\n    Alias 1\n    Alias g\n    Call Alias(3)\n    \
         Lib 1\n    Text 2\n    Step 3\nEnd Sub\n",
        "a1a2a3l1t2s3",
    );
}

#[test]
fn alias_alone_is_a_call_and_a_variable() {
    both(
        "Option Explicit\nPublic result As String\n\
         Private Sub Alias()\n    result = result & \"called\"\nEnd Sub\n\
         Private Function Doubled(ByVal n As Long) As Long\n    Dim Alias As Long\n    \
         Alias = n\n    Alias = Alias * 2\n    Doubled = Alias\nEnd Function\n\
         Sub Main()\n    Alias\n    result = result & Doubled(4)\nEnd Sub\n",
        "called8",
    );
}
