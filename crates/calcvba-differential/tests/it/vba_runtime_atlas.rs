//! The VBA runtime atlas (dc-759hh; `conformance/vba-runtime-atlas/README.md`).
//!
//! `AtlasProbe.bas` is the module Excel VBA runs for the atlas. Here the same file runs on VM3
//! and the JIT over the same rows, through the same restartable `RunList` batch driver, and every
//! answer (result subtype and stored bits, Err.Number) is compared with Excel's by row id.
//! Bit-exact is the only passing state.
//!
//! Rows come from `rows/<set>.rows` and Excel's answers from `excel/<set>.tsv`. The 9,600 words
//! `docs/research/math-shape/MathShape.bas` captured on 2026-11-20 are the set `mathshape`.
//! A set without Excel answers still runs: VM3 and the JIT must agree on it.
//! Rows that still differ are listed in `known-differences.txt` as `<backend> <set> <id>`.
//!
//! The ordinary check runs the canary and captured sets; `VBA_ATLAS_ALL=1` adds the bulk sets
//! (`mathshape` and every `*-shape`, whose words calcvba-lib's own tests also replay where they
//! exist). `VBA_ATLAS_ONLY=<set>,<set>` limits the run. With `VBA_ATLAS_REPORT=<dir>` every run's
//! answers go to `<dir>/<set>.<backend>.tsv`, which `atlas.py judge` turns into status lines,
//! digests and bank rows.
//!
//! The Excel answers come from the PC whose regional settings are South African (period
//! decimal, yyyy/MM/dd), as for the library probes; every run here uses that profile, or the
//! host's own with `VBA_ATLAS_USE_HOST_LOCALE=1`. `VBA_ATLAS_DIR=<clone>/conformance/vba-runtime-atlas`
//! points a test executable built elsewhere at a clone's atlas files.

use calcvba_differential::{Canon, Executor};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// Rows per batch file, as on the Excel side (`atlas.py spec`).
const BATCH_ROWS: usize = 2000;

/// The atlas folder of this clone, or `VBA_ATLAS_DIR` (a test executable built on another host
/// and run from a clone on this one, as the cross-built Windows runs are).
fn atlas_dir() -> PathBuf {
    std::env::var_os("VBA_ATLAS_DIR").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance/vba-runtime-atlas"),
        PathBuf::from,
    )
}

/// One input row: `id<TAB>function<TAB>args`.
#[derive(Clone, Debug)]
struct Row {
    id: String,
    function: String,
    args: String,
}

impl Row {
    fn line(&self) -> String {
        format!("{}\t{}\t{}", self.id, self.function, self.args)
    }
}

/// A row set and, when Excel has answered it, Excel's `result<TAB>err` per row id.
struct Set {
    name: String,
    rows: Vec<Row>,
    excel: Option<BTreeMap<String, String>>,
}

fn data_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
}

fn parse_rows(text: &str) -> Vec<Row> {
    data_lines(text)
        .filter(|l| !l.starts_with("id\t"))
        .map(|l| {
            let mut f = l.splitn(3, '\t');
            let id = f.next().unwrap_or_default().to_string();
            let function = f.next().unwrap_or_default().to_string();
            let args = f.next().unwrap_or_default().to_string();
            Row { id, function, args }
        })
        .collect()
}

/// `id<TAB>result<TAB>err` lines into a map from id to `result<TAB>err`.
fn parse_answers(text: &str) -> BTreeMap<String, String> {
    data_lines(text)
        .filter(|l| !l.starts_with("id\t"))
        .filter_map(|l| l.split_once('\t'))
        .map(|(id, answer)| (id.to_string(), answer.to_string()))
        .collect()
}

/// The words MathShape.bas captured (`sin <x> <y>` or `sin <x> ERR<n>`, upper-case hex) as a set.
fn mathshape() -> Set {
    let text = include_str!("../../../../docs/research/math-shape/MathShape.excel.txt");
    let (mut rows, mut excel) = (Vec::new(), BTreeMap::new());
    for (i, line) in text.lines().enumerate() {
        let f: Vec<&str> = line.split_whitespace().collect();
        let function = match f[0] {
            "sin" => "Sin",
            "cos" => "Cos",
            "tan" => "Tan",
            "atn" => "Atn",
            "exp" => "Exp",
            "log" => "Log",
            other => panic!("MathShape function {other}"),
        };
        let id = format!("mathshape.{}", i + 1);
        let answer = match f[2].strip_prefix("ERR") {
            Some(n) => format!("-\t{n}"),
            None => format!("r8:{}\t0", f[2].to_ascii_lowercase()),
        };
        rows.push(Row {
            id: id.clone(),
            function: function.to_string(),
            args: format!("r8:{}", f[1].to_ascii_lowercase()),
        });
        excel.insert(id, answer);
    }
    Set {
        name: "mathshape".to_string(),
        rows,
        excel: Some(excel),
    }
}

fn sets() -> Vec<Set> {
    let only: Option<BTreeSet<String>> = std::env::var("VBA_ATLAS_ONLY")
        .ok()
        .map(|s| s.split(',').map(str::to_string).collect());
    // The bulk sets (MathShape's words and the *-shape sets) run with VBA_ATLAS_ALL=1 or by name;
    // the ordinary check runs the canaries and the captured sets.
    let all = std::env::var("VBA_ATLAS_ALL").as_deref() == Ok("1");
    let wanted = |name: &str| match &only {
        Some(o) => o.contains(name),
        None => all || !(name == "mathshape" || name.ends_with("-shape")),
    };
    let mut out = Vec::new();
    if wanted("mathshape") {
        out.push(mathshape());
    }
    let mut paths: Vec<PathBuf> = std::fs::read_dir(atlas_dir().join("rows"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "rows"))
        .collect();
    paths.sort();
    for path in paths {
        let name = path.file_stem().unwrap().to_string_lossy().to_string();
        if !wanted(&name) {
            continue;
        }
        let rows = parse_rows(&std::fs::read_to_string(&path).expect("rows"));
        let excel = std::fs::read_to_string(atlas_dir().join("excel").join(format!("{name}.tsv")))
            .ok()
            .map(|t| parse_answers(&t));
        out.push(Set { name, rows, excel });
    }
    out
}

fn backend(executor: Executor) -> &'static str {
    match executor {
        Executor::Vm3 => "vm3",
        Executor::Jit => "jit",
    }
}

/// Run `AtlasProbe.RunList` over `rows` (written as batch files of `batch_rows` rows under a
/// fresh directory, `done` of them already answered) and return the probe's summary and every
/// answer line.
fn run_list(
    executor: Executor,
    tag: &str,
    rows: &[Row],
    batch_rows: usize,
    done: &[(usize, &str)],
) -> Result<(String, BTreeMap<String, String>), String> {
    // File numbers and the batch directory belong to one run at a time.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!(
        "calcvba-atlas-{}-{tag}-{}",
        std::process::id(),
        backend(executor)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut list = String::new();
    for (k, chunk) in rows.chunks(batch_rows).enumerate() {
        let path = dir.join(format!("{tag}-{:04}.rows", k + 1));
        let text: String = chunk.iter().map(|r| r.line() + "\n").collect();
        std::fs::write(&path, text).map_err(|e| e.to_string())?;
        if let Some((_, answers)) = done.iter().find(|(d, _)| *d == k) {
            std::fs::write(path.with_extension("out"), answers).map_err(|e| e.to_string())?;
        }
        list.push_str(&format!("{}\n", path.display()));
    }
    let list_path = dir.join("batches.txt");
    std::fs::write(&list_path, list).map_err(|e| e.to_string())?;
    let main = format!(
        "Public result As String\nSub Main()\n    result = AtlasProbe.RunList(\"{}\")\nEnd Sub\n",
        list_path.display().to_string().replace('"', "\"\"")
    );
    let probe = std::fs::read_to_string(atlas_dir().join("AtlasProbe.bas")).expect("probe");
    // AtlasText holds the Option Compare Text calls (Like, comparisons, InStr).
    let text = std::fs::read_to_string(atlas_dir().join("AtlasText.bas")).expect("text probe");
    let summary = run_native(
        executor,
        &[
            ("Main", &main),
            ("AtlasProbe", &probe),
            ("AtlasText", &text),
        ],
    );
    let mut answers = BTreeMap::new();
    if summary.is_ok() {
        for k in 0..rows.len().div_ceil(batch_rows) {
            let out = dir.join(format!("{tag}-{:04}.out", k + 1));
            let text = std::fs::read_to_string(&out)
                .map_err(|e| format!("{out:?}: {e} (summary {summary:?})"))?;
            answers.extend(parse_answers(&text));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    Ok((summary?, answers))
}

/// Run the modules with file access (the probe reads and writes its batch files).
fn run_native(executor: Executor, modules: &[(&str, &str)]) -> Result<String, String> {
    use calcvba_engine::{Engine, HostConfig, RuntimeProfileId, SnapshotOutcome};
    use calcvba_symbol::manifest as sym;
    let manifest = sym::SymbolProjectManifest {
        project_name: "VBAProject".to_string(),
        project_kind: sym::ProjectKind::Source,
        modules: modules
            .iter()
            .map(|(name, src)| sym::ModuleUnit {
                module_name: name.to_string(),
                module_kind: sym::ModuleKind::Procedural,
                attributes: sym::ModuleAttributes::named(*name),
                source: src.to_string(),
            })
            .collect(),
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: BTreeMap::new(),
        // Excel's answers are those of Windows, and a Mac's own target has `Mac` and not `Win64`.
        conditional_compilation_target:
            calcvba_symbol::cond_comp::ConditionalCompilationTarget::windows_64_vba7(),
        codepage: None,
    };
    let config = match executor {
        Executor::Vm3 => HostConfig::vm3(),
        Executor::Jit => HostConfig::jit(),
    };
    // The host's own profile: the probe reads and writes real files.
    let profile =
        RuntimeProfileId::default_for_hal_profile(calcvba_hal::model::native_host_profile());
    let mut engine = Engine::new(config).with_runtime_profile(profile);
    engine.set_host_policy(calcvba_hal::model::HostPolicy::native());
    let outcome = match executor {
        Executor::Vm3 => engine.execute_manifest_snapshot_with_err_vm3(&manifest),
        Executor::Jit => engine.execute_manifest_snapshot_with_err_jit(&manifest),
    };
    match outcome {
        SnapshotOutcome::Completed { values, .. } => values
            .iter()
            .map(calcvba_differential::canon)
            .find_map(|v| match v {
                Canon::Str(s) if s.starts_with("batches=") => Some(s),
                _ => None,
            })
            .ok_or_else(|| "no result".to_string()),
        SnapshotOutcome::Raised { err } => {
            Err(format!("VBA error {}: {}", err.number, err.description))
        }
        SnapshotOutcome::Unsupported(w) => Err(format!("declined: {w}")),
        SnapshotOutcome::Failed(m) => Err(format!("failed: {m}")),
    }
}

/// Run with the regional settings of the PC that answers the atlas (South African, as the
/// library probes' `vba_library_excel.rs`), unless `VBA_ATLAS_USE_HOST_LOCALE=1`.
fn with_excel_locale<T>(run: impl FnOnce() -> T) -> T {
    use calcvba_runtime::regional::{RegionalSettings, with_settings};
    if std::env::var("VBA_ATLAS_USE_HOST_LOCALE").as_deref() == Ok("1") {
        return run();
    }
    with_settings(RegionalSettings::en_za(), run)
}

/// CalcVBA's answers for a whole set on one backend.
fn answers(executor: Executor, set: &Set) -> BTreeMap<String, String> {
    let (summary, answers) =
        with_excel_locale(|| run_list(executor, &set.name, &set.rows, BATCH_ROWS, &[]))
            .unwrap_or_else(|e| panic!("{} on {executor:?}: {e}", set.name));
    let batches = set.rows.len().div_ceil(BATCH_ROWS);
    assert_eq!(
        summary,
        format!("batches={batches} ran={batches} rows={}", set.rows.len()),
        "{} on {executor:?}",
        set.name
    );
    if let Some(dir) = std::env::var_os("VBA_ATLAS_REPORT") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("report dir");
        let text: String = set
            .rows
            .iter()
            .map(|r| {
                format!(
                    "{}\t{}\n",
                    r.id,
                    answers.get(&r.id).map_or("<missing>", |a| a)
                )
            })
            .collect();
        let path = dir.join(format!("{}.{}.tsv", set.name, backend(executor)));
        std::fs::write(path, text).expect("report");
    }
    answers
}

/// `<set> <id>` of every known-differences line with this prefix (`vm3`, `jit` or `vm3-jit`).
fn known(prefix: &str) -> BTreeSet<String> {
    let text =
        std::fs::read_to_string(atlas_dir().join("known-differences.txt")).unwrap_or_default();
    data_lines(&text)
        .filter_map(|l| l.strip_prefix(prefix)?.strip_prefix(' '))
        .map(|rest| rest.trim().to_string())
        .collect()
}

fn check(executor: Executor) {
    let known = known(backend(executor));
    let (mut wrong, mut fixed, mut compared) = (Vec::new(), Vec::new(), 0usize);
    for set in sets() {
        let Some(excel) = &set.excel else { continue };
        // A date without a year is one of 2026, when Excel answered.
        let ours = calcvba_runtime::date::with_date_clock(
            || calcvba_runtime::date::DETERMINISTIC_DATE_SERIAL,
            || answers(executor, &set),
        );
        for row in &set.rows {
            let want = excel.get(&row.id).map(String::as_str);
            let have = ours.get(&row.id).map_or("<missing>", String::as_str);
            let key = format!("{} {}", set.name, row.id);
            let Some(want) = want else { continue };
            compared += 1;
            match (want == have, known.contains(&key)) {
                (false, false) => wrong.push(format!("{} {want} -- {have}", row.line())),
                (true, true) => fixed.push(key),
                _ => {}
            }
        }
    }
    assert!(compared > 0, "no rows with Excel answers");
    assert!(
        wrong.is_empty() && fixed.is_empty(),
        "{executor:?} against Excel ({} of {compared} wrong, {} fixed but still known):\n{}\nfixed:\n{}",
        wrong.len(),
        fixed.len(),
        wrong.join("\n"),
        fixed.join("\n")
    );
}

#[test]
fn vm3_matches_excel() {
    check(Executor::Vm3);
}

#[test]
fn jit_matches_excel() {
    check(Executor::Jit);
}

/// Sets Excel has not answered yet: both backends must give the same answers, less the
/// `vm3-jit` lines of known-differences.txt (which must still disagree).
#[test]
fn vm3_and_jit_agree_on_unanswered_sets() {
    let known = known("vm3-jit");
    let (mut differ, mut fixed) = (Vec::new(), Vec::new());
    for set in sets().into_iter().filter(|s| s.excel.is_none()) {
        let vm3 = answers(Executor::Vm3, &set);
        let jit = answers(Executor::Jit, &set);
        for r in &set.rows {
            let key = format!("{} {}", set.name, r.id);
            match (vm3.get(&r.id) == jit.get(&r.id), known.contains(&key)) {
                (false, false) => differ.push(format!(
                    "{} vm3={:?} jit={:?}",
                    r.line(),
                    vm3.get(&r.id),
                    jit.get(&r.id)
                )),
                (true, true) => fixed.push(key),
                _ => {}
            }
        }
    }
    assert!(
        differ.is_empty() && fixed.is_empty(),
        "VM3 against the JIT ({} differ, {} agree but still known):\n{}\nagree:\n{}",
        differ.len(),
        fixed.len(),
        differ.join("\n"),
        fixed.join("\n")
    );
}

fn rows(lines: &[&str]) -> Vec<Row> {
    parse_rows(&lines.join("\n"))
}

/// Every cell the probe reads comes back unchanged through `CVar`, and rows the probe cannot
/// run are refused rather than answered.
#[test]
fn atlas_probe_round_trips_cells_and_refuses_bad_rows() {
    let cells = [
        "empty",
        "null",
        "i2:0000",
        "i2:8000",
        "i2:ffff",
        "i4:80000000",
        "i4:7fffffff",
        "i8:8000000000000000",
        "i8:0000000100000000",
        "ui1:ff",
        "bool:ffff",
        "bool:0000",
        "error:000007d7",
        "r4:ff7fffff",
        "r4:80000000",
        "r4:00000001",
        "r8:8000000000000000",
        "r8:7fefffffffffffff",
        "r8:0000000000000001",
        "cy:8000000000000000",
        "cy:00000000000186a0",
        "date:c0f2d5a000000000",
        "bstr:",
        "bstr:0041d83dde00ffff",
    ];
    let mut lines: Vec<String> = cells
        .iter()
        .enumerate()
        .map(|(i, c)| format!("cell.{}\tCVar\t{c}", i + 1))
        .collect();
    lines.push("bad.1\tCVar\tr8:123".to_string());
    lines.push("bad.2\tCVar\tbool:0001".to_string());
    lines.push("bad.3\tNoSuchFunction\tr8:0000000000000000".to_string());
    lines.push("bad.4\tSin\tr8:0000000000000000 r8:0000000000000000".to_string());
    lines.push("err.1\tSin\tr8:4415af1d78b58c40".to_string());
    lines.push("neg.1\tSin\tr8:8000000000000000".to_string());
    // An infinite result: whatever reading it back does, the row is answered and the batch goes on.
    lines.push("inf.1\tAbs\tr8:fff0000000000000".to_string());
    let input = rows(&lines.iter().map(String::as_str).collect::<Vec<_>>());
    for executor in [Executor::Vm3, Executor::Jit] {
        let (_, out) = run_list(executor, "cells", &input, BATCH_ROWS, &[]).unwrap();
        for (i, c) in cells.iter().enumerate() {
            let id = format!("cell.{}", i + 1);
            assert_eq!(out[&id], format!("{c}\t0"), "{executor:?} {id}");
        }
        assert_eq!(out["bad.1"], "refused\t1001", "{executor:?}");
        assert_eq!(out["bad.2"], "refused\t1001", "{executor:?}");
        assert_eq!(out["bad.3"], "refused\t1002", "{executor:?}");
        assert_eq!(out["bad.4"], "refused\t1002", "{executor:?}");
        assert_eq!(out["err.1"], "-\t5", "{executor:?}");
        assert_eq!(out["neg.1"], "r8:8000000000000000\t0", "{executor:?}");
        assert!(
            ["r8:7ff0000000000000\t0", "unreadable\t6"].contains(&out["inf.1"].as_str()),
            "{executor:?} {}",
            out["inf.1"]
        );
    }
}

/// The probe's own plumbing for the later families: a String of an odd byte count answers as a
/// `bytes:` cell, one past 65,536 units as a `longbstr:` byte count, AtlasText compares in text mode where AtlasProbe compares in binary, arrays come
/// back as text, and NPV, IRR and MIRR get their Double arrays from the trailing arguments.
#[test]
fn atlas_probe_answers_byte_strings_text_compare_arrays_and_flows() {
    let r8 = |x: f64| format!("r8:{:016x}", x.to_bits());
    let lines = [
        "b.1\tChrB\tr8:4050400000000000".to_string(),
        "b.2\tLeftB\tbstr:00410042 r8:4008000000000000".to_string(),
        // Past 65,536 units a String answers by its byte count (Space and String at the Long
        // edges would otherwise be spelt out unit by unit).
        format!("b.3\tSpace\t{}", r8(65537.0)),
        format!("b.4\tSpace\t{}", r8(65536.0)),
        "t.1\tLike\tbstr:0041 bstr:0061".to_string(),
        "t.2\tLikeText\tbstr:0041 bstr:0061".to_string(),
        "t.3\t=Text\tbstr:0041 bstr:0061".to_string(),
        "t.4\tInStrText\tbstr:00610042 bstr:0062".to_string(),
        "a.1\tSplit\tbstr:0061002c0062 bstr:002c".to_string(),
        format!("f.1\tNPV\t{} {} {}", r8(0.0), r8(-1.0), r8(3.0)),
        format!("f.2\tIRR\t{} {}", r8(-100.0), r8(110.0)),
        format!(
            "f.3\tMIRR\t{} {} {} {}",
            r8(0.1),
            r8(0.1),
            r8(-100.0),
            r8(110.0)
        ),
    ];
    let input = rows(&lines.iter().map(String::as_str).collect::<Vec<_>>());
    for executor in [Executor::Vm3, Executor::Jit] {
        let (_, out) = run_list(executor, "plumbing", &input, BATCH_ROWS, &[]).unwrap();
        assert_eq!(out["b.1"], "bytes:41\t0", "{executor:?}");
        assert_eq!(out["b.2"], "bytes:410042\t0", "{executor:?}");
        assert_eq!(out["b.3"], "longbstr:00020002\t0", "{executor:?}");
        assert_eq!(
            out["b.4"],
            format!("bstr:{}\t0", "0020".repeat(65536)),
            "{executor:?}"
        );
        assert_eq!(out["t.1"], "bool:0000\t0", "{executor:?}");
        assert_eq!(out["t.2"], "bool:ffff\t0", "{executor:?}");
        assert_eq!(out["t.3"], "bool:ffff\t0", "{executor:?}");
        assert_eq!(out["t.4"], "i4:00000002\t0", "{executor:?}");
        // "0,1" then each element after U+0001.
        assert_eq!(
            out["a.1"], "bstr:0030002c00310001006100010062\t0",
            "{executor:?}"
        );
        assert_eq!(out["f.1"], format!("{}\t0", r8(2.0)), "{executor:?}");
        assert!(
            out["f.2"].starts_with("r8:3fb99999999999"),
            "{executor:?} {}",
            out["f.2"]
        );
        assert!(
            out["f.3"].starts_with("r8:3fb99999999999"),
            "{executor:?} {}",
            out["f.3"]
        );
    }
}

/// A batch whose answers already exist is not run again, so a stopped run resumes.
#[test]
fn run_list_resumes_at_the_first_unanswered_batch() {
    let input: Vec<Row> = (0..7)
        .map(|i| Row {
            id: format!("resume.{}", i + 1),
            function: "Abs".to_string(),
            args: format!("i4:{:08x}", (i * 1000i32).wrapping_neg() as u32),
        })
        .collect();
    // Batches of three rows; the second already has (stale) answers and is kept as it is.
    let second = "resume.4\tkept\t0\n";
    for executor in [Executor::Vm3, Executor::Jit] {
        let (summary, out) = run_list(executor, "resume", &input, 3, &[(1, second)]).unwrap();
        assert_eq!(summary, "batches=3 ran=2 rows=4", "{executor:?}");
        assert_eq!(out["resume.4"], "kept\t0", "{executor:?}");
        assert_eq!(out.len(), 5, "{executor:?}");
        assert_eq!(out["resume.7"], "i4:00001770\t0", "{executor:?}");
    }
}

#[test]
fn mathshape_set_reads_every_captured_word() {
    let set = mathshape();
    assert_eq!(set.rows.len(), 9600);
    let excel = set.excel.as_ref().unwrap();
    assert_eq!(excel.values().filter(|a| a.starts_with('-')).count(), 33);
}
