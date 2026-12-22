//! Where VBA rounds a Double expression (dc-77u9b, dc-tey4.12).
//!
//! `conformance/excel-measurements/extended-precision/gen.py` writes the VBA modules and works
//! every answer out in exact arithmetic (`predictions.tsv`). Excel's answers are in `excel.tsv`
//! (`id<TAB>answer`); until it exists the expected answer is the `double` column, which is how
//! CalcVBA evaluates today: every operation rounded once to a Double. Cases that still differ
//! from Excel are listed in `known-differences.txt` as `<backend> <id>`.

use calcvba_differential::{Canon, Executor, run_modules};
use calcvba_symbol::manifest::ModuleKind::{Class, Procedural};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/excel-measurements/extended-precision")
}

fn read(name: &str) -> String {
    std::fs::read_to_string(dir().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

struct Case {
    id: String,
    module: String,
    double: String,
    others: Vec<String>,
}

fn cases() -> Vec<Case> {
    read("predictions.tsv")
        .lines()
        .skip(1)
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            Case {
                id: f[0].to_string(),
                module: f[1].to_string(),
                double: f[6].to_string(),
                others: f[7]
                    .split(';')
                    .filter_map(|o| o.split_once('='))
                    .map(|(_, a)| a.to_string())
                    .collect(),
            }
        })
        .collect()
}

fn answers(executor: Executor, module: &str) -> BTreeMap<String, String> {
    run(
        executor,
        &format!("{module}.Run()"),
        module,
        &["VPrecCore"],
        "VPrecBox",
    )
}

fn run(
    executor: Executor,
    entry: &str,
    module: &str,
    shared: &[&str],
    class: &str,
) -> BTreeMap<String, String> {
    let main = format!("Public result As String\nSub Main()\n    result = {entry}\nEnd Sub\n");
    let mut sources = vec![
        ("Main", Procedural, main),
        (module, Procedural, read(&format!("{module}.bas"))),
        (class, Class, read(&format!("{class}.cls"))),
    ];
    for name in shared {
        sources.push((name, Procedural, read(&format!("{name}.bas"))));
    }
    let modules: Vec<_> = sources
        .iter()
        .map(|(name, kind, text)| (*name, *kind, text.as_str()))
        .collect();
    let outcome = run_modules(executor, &modules, "VBAProject");
    assert!(
        outcome.unsupported.is_none(),
        "{executor:?} declined {module}: {:?}",
        outcome.unsupported
    );
    let values = outcome
        .result
        .unwrap_or_else(|e| panic!("{executor:?} {module} failed: {e}"));
    let text = values
        .iter()
        .find_map(|v| match v {
            Canon::Str(s) if s.contains('\t') => Some(s.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{executor:?} {module}: no answers in {values:?}"));
    text.lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(id, a)| (id.to_string(), a.to_string()))
        .collect()
}

fn check(executor: Executor, module: &str) {
    let backend = match executor {
        Executor::Vm3 => "vm3 ",
        Executor::Jit => "jit ",
    };
    let excel: Option<BTreeMap<String, String>> = std::fs::read_to_string(dir().join("excel.tsv"))
        .ok()
        .map(|t| {
            t.lines()
                .filter(|l| !l.starts_with('#'))
                .filter_map(|l| l.split_once('\t'))
                .map(|(id, a)| (id.to_string(), a.to_string()))
                .collect()
        });
    let known: BTreeSet<String> = std::fs::read_to_string(dir().join("known-differences.txt"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.strip_prefix(backend))
        .map(|id| id.trim().to_string())
        .collect();
    let mut cases = cases();
    cases.retain(|c| c.module == module);
    let ours = answers(executor, module);
    assert!(!cases.is_empty(), "no cases for {module}");
    assert_eq!(ours.len(), cases.len(), "{executor:?} {module}: answers");
    let (mut wrong, mut fixed) = (Vec::new(), Vec::new());
    for case in &cases {
        let have = ours.get(&case.id).map_or("<missing>", String::as_str);
        let want = match &excel {
            Some(e) => e
                .get(&case.id)
                .unwrap_or_else(|| panic!("excel.tsv has no {}", case.id))
                .as_str(),
            None if case.double == "-" => {
                if !case.others.iter().any(|o| o == have) {
                    wrong.push(format!("{}: {:?}, ours {have}", case.id, case.others));
                }
                continue;
            }
            None => case.double.as_str(),
        };
        match (want == have, known.contains(&case.id)) {
            (false, false) => wrong.push(format!("{}: want {want}, ours {have}", case.id)),
            (true, true) => fixed.push(case.id.as_str()),
            _ => {}
        }
    }
    assert!(
        wrong.is_empty() && fixed.is_empty(),
        "{executor:?}: {} of {} differ\n{}\nlisted in known-differences.txt but matching: {fixed:?}",
        wrong.len(),
        cases.len(),
        wrong.join("\n")
    );
}

/// One test per module and backend, so they run side by side.
macro_rules! modules {
    ($($name:ident $module:literal),*) => {$(
        mod $name {
            #[test]
            fn vm3() {
                super::check(super::Executor::Vm3, $module);
            }
            #[test]
            fn jit() {
                super::check(super::Executor::Jit, $module);
            }
        }
    )*};
}

modules!(base "VPrecBase", store "VPrecStore", call "VPrecCall", test "VPrecTest", conv "VPrecConv",
    mixed "VPrecMixed", deep "VPrecDeep", deepest "VPrecDeepest");

#[test]
fn every_module_is_tested() {
    let modules: BTreeSet<String> = cases().into_iter().map(|c| c.module).collect();
    assert_eq!(modules.len(), 8, "{modules:?}");
}

/// `order.py`'s questions: the order of the calls in an expression, how deep one may nest, and
/// precision cases the first run left open (dc-ocdkd). Excel's answers are in `order-excel.tsv`
/// (id, answer when run, answer when calculated from a cell; the last two never differ).
fn check_order(executor: Executor, module: &str) {
    let ours = run(
        executor,
        &format!("{module}.{module}Answers()"),
        module,
        &["VPrecCore", "VOrderCore"],
        "VOrderBox",
    );
    let backend = match executor {
        Executor::Vm3 => "vm3",
        Executor::Jit => "jit",
    };
    let known = read("known-differences.txt");
    let known: BTreeSet<&str> = known
        .lines()
        .filter_map(|l| l.strip_prefix(backend))
        .map(str::trim)
        .collect();
    let excel = read("order-excel.tsv");
    let excel: BTreeMap<&str, &str> = excel
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (f[0], f[1])
        })
        .collect();
    let (mut wrong, mut fixed) = (Vec::new(), Vec::new());
    for (id, have) in &ours {
        let Some(&want) = excel.get(id.as_str()) else {
            println!("no answer from Excel yet: {id}\t{have}");
            continue;
        };
        match (want == have, known.contains(id.as_str())) {
            (false, false) => wrong.push(format!("{id}: want {want}, ours {have}")),
            (true, true) => fixed.push(id),
            _ => {}
        }
    }
    assert!(
        wrong.is_empty() && fixed.is_empty(),
        "{executor:?}: {} of {} differ\n{}\nlisted in known-differences.txt but matching: {fixed:?}",
        wrong.len(),
        ours.len(),
        wrong.join("\n")
    );
}

macro_rules! order_modules {
    ($($name:ident $module:literal),*) => {
        $(mod $name {
            #[test]
            fn vm3() {
                super::check_order(super::Executor::Vm3, $module);
            }
            #[test]
            fn jit() {
                super::check_order(super::Executor::Jit, $module);
            }
        })*
    };
}

order_modules!(order_calls "VOrderCalls", order_values "VOrderValues",
    order_depths "VOrderDepths", order_rest "VOrderRest", order_more "VOrderMore", order_last "VOrderLast");

/// `Sgn` gives a whole number, which does not wait: like a Long variable (`More.read.long.compare`)
/// it is worked out before a call on its right changes what it reads.
#[test]
fn a_whole_number_on_the_left_is_worked_out_before_a_call() {
    let source = "Public result As Boolean\nPrivate gX As Double\n\
        Private Function Up() As Double\n    gX = -5: Up = 0\nEnd Function\n\
        Sub Main()\n    gX = 5\n    result = Sgn(gX) > Up()\nEnd Sub\n";
    for executor in [Executor::Vm3, Executor::Jit] {
        let outcome = run_modules(executor, &[("Main", Procedural, source)], "VBAProject");
        let values = outcome.result.expect("runs");
        assert!(
            values.contains(&Canon::Bool(true)),
            "{executor:?}: {values:?}"
        );
    }
}

/// A place that is read and then stored runs the calls in it once.
#[test]
fn the_calls_in_a_place_run_once() {
    let declarations = "Public log As String\n\
        Private Type Point\n    x As Double\n    n As Long\n    t As String\nEnd Type\n\
        Private p(5) As Point\nPrivate box1 As New Box\n\
        Private Function At(ByVal c As String, ByVal i As Long) As Long\n    log = log & c: At = i\nEnd Function\n\
        Private Function Which(ByVal c As String) As Box\n    log = log & c: Set Which = box1\nEnd Function\n\
        Private Sub Change(ByRef v As Variant)\n    log = log & \"x\": v = v + 1\nEnd Sub\n\
        Private Sub ChangeLong(ByRef v As Long)\n    log = log & \"x\": v = v + 1\nEnd Sub\n";
    let class = "Public arr As Variant\nPublic n As Long\nPrivate Sub Class_Initialize()\n    ReDim arr(5)\nEnd Sub\n";
    for (statement, want) in [
        ("p(At(\"a\", 1)).x = 2", "a"),
        ("p(At(\"a\", 1)).n = At(\"b\", 2)", "ba"),
        ("p(At(\"a\", 1)).t = \"t\"", "a"),
        ("p(At(\"a\", 1) + At(\"b\", 1)).n = 3", "ab"),
        ("Which(\"a\").arr(At(\"b\", 1)) = 5", "ab"),
        ("Change Which(\"a\").arr(At(\"b\", 1))", "abx"),
        ("ChangeLong Which(\"a\").n", "ax"),
        ("ChangeLong p(At(\"a\", 1)).n", "ax"),
    ] {
        let main = format!("{declarations}Sub Main()\n    {statement}\nEnd Sub\n");
        for executor in [Executor::Vm3, Executor::Jit] {
            let modules = [("Main", Procedural, main.as_str()), ("Box", Class, class)];
            let outcome = run_modules(executor, &modules, "VBAProject");
            let values = outcome.result.expect(statement);
            assert!(
                values.contains(&Canon::Str(want.into())),
                "{executor:?} {statement}: want {want}, {values:?}"
            );
        }
    }
}
