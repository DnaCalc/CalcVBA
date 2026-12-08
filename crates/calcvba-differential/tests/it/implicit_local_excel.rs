//! dc-tsz91: implicit-local indexing, measured on Excel 16.0.20625 (ww36, en-ZA). Each module is compiled
//! through the visible VBE (Debug > Compile) and `Main(True)` / `Main(False)` run when it compiles.
//! Excel: P_ImplLocal2 compiles (`a` is a procedure-wide Variant local) and answers
//! `ImplLocal2.1=ERR13`, `ImplLocal2.2=Integer:20`. P_ImplLocal1, 3, 5 and 6 are refused with
//! "Compile error: Sub or Function not defined" (the indexed read of an unassigned `a` is a call);
//! P_ImplLocal4 (`a = 12` then `a(1)`) is refused with "Compile error: Expected array".

use calcvba_differential::{Canon, Executor, run_modules};
use calcvba_symbol::manifest::ModuleKind::Procedural;

const FMT: &str = include_str!("../fixtures/implicit_local/ProbeFmt.bas");
const MODULES: [(&str, &str); 6] = [
    (
        "P_ImplLocal1",
        include_str!("../fixtures/implicit_local/P_ImplLocal1.bas"),
    ),
    (
        "P_ImplLocal2",
        include_str!("../fixtures/implicit_local/P_ImplLocal2.bas"),
    ),
    (
        "P_ImplLocal3",
        include_str!("../fixtures/implicit_local/P_ImplLocal3.bas"),
    ),
    (
        "P_ImplLocal4",
        include_str!("../fixtures/implicit_local/P_ImplLocal4.bas"),
    ),
    (
        "P_ImplLocal5",
        include_str!("../fixtures/implicit_local/P_ImplLocal5.bas"),
    ),
    (
        "P_ImplLocal6",
        include_str!("../fixtures/implicit_local/P_ImplLocal6.bas"),
    ),
];

fn run(executor: Executor, module: &str, source: &str) -> Result<String, String> {
    let main =
        format!("Public result As String\nSub Main()\n    result = {module}.Run()\nEnd Sub\n");
    let modules = [
        ("Main", Procedural, main.as_str()),
        ("ProbeFmt", Procedural, FMT),
        (module, Procedural, source),
    ];
    let outcome = run_modules(executor, &modules, "VBAProject");
    match (&outcome.unsupported, &outcome.result) {
        (Some(why), _) => Err(format!("declined: {why:?}")),
        (None, Err(e)) => Err(format!("failed: {e}")),
        (None, Ok(values)) => values
            .iter()
            .find_map(|v| match v {
                Canon::Str(s) if s.contains('=') => Some(s.clone()),
                _ => None,
            })
            .ok_or_else(|| "no result".to_string()),
    }
}

fn check(executor: Executor) {
    let mut wrong = Vec::new();
    for (name, source) in MODULES {
        let got = run(executor, name, source);
        eprintln!("{executor:?} {name}: {got:?}");
        let ok = if name == "P_ImplLocal4" {
            // Open difference (dc-tsz91): Excel refuses this module ("Expected array", `a` is an Integer under
            // DefInt A). CalcVBA binds it: VM3 runs it (ERR13 twice) and the JIT declines at lowering.
            match executor {
                Executor::Vm3 => got.as_deref() == Ok("ImplLocal4.1=ERR13\nImplLocal4.2=ERR13\n"),
                Executor::Jit => got.as_ref().is_err_and(|e| e.starts_with("declined")),
            }
        } else if name == "P_ImplLocal2" {
            got.as_deref().map(|s| s.replace("\r\n", "\n"))
                == Ok("ImplLocal2.1=ERR13\nImplLocal2.2=Integer:20\n".to_string())
        } else {
            got.is_err()
        };
        if !ok {
            wrong.push(format!("{name}: {got:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{executor:?} differs from Excel: {wrong:#?}"
    );
}

#[test]
fn vm3_implicit_local_indexing_matches_excel() {
    check(Executor::Vm3);
}

#[test]
fn jit_implicit_local_indexing_matches_excel() {
    check(Executor::Jit);
}
