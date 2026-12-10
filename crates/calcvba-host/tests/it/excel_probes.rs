//! `scripts/host-probes.py --host native` on Linux: the Excel-answered probes (spec-pass and
//! the vba-library probes, file-system probes included) run through `calcvba-run-modules` as a
//! host runs a project, in windows-faithful mode, and every line must be Excel's.
#![cfg(target_os = "linux")]

use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

const COMPILE_REFUSALS: u64 = 11;

/// Folder attributes of the machine the library was captured on (dc-2r0xe): a fresh NTFS folder
/// reads 16 (ww28, Excel 16.0.20625), as a mapped Linux folder does.
const MACHINE_SPECIFIC: &str = "\
library-file\tP_GetAttr\tGetAttr.6=Long:268435472\tGetAttr.6=Long:16
library-file\tP_GetAttr\tGetAttr.16=Long:268435472\tGetAttr.16=Long:16
library-file\tP_MkDir\tMkDir.1=String:[n1,268435472]\tMkDir.1=String:[n1,16]
";

/// Run the probes of `suite`; (summary.json, differences.tsv).
fn probes(backend: &str, suite: &str) -> (String, String) {
    probes_with_runner(
        backend,
        suite,
        backend,
        Path::new(env!("CARGO_BIN_EXE_calcvba-run-modules")),
    )
}

fn probes_with_runner(backend: &str, suite: &str, name: &str, runner: &Path) -> (String, String) {
    let out = std::env::temp_dir().join(format!(
        "calcvba-excel-probes-{name}-{}",
        std::process::id()
    ));
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/host-probes.py");
    let run = Command::new("python3")
        .arg("-I")
        .arg(script)
        .args(["--host", "native", "--backend", backend, "--suite", suite])
        .arg("--runner")
        .arg(runner)
        .env(
            "CALCVBA_PROBE_REAL_RUNNER",
            env!("CARGO_BIN_EXE_calcvba-run-modules"),
        )
        .arg("--out")
        .arg(&out)
        .output()
        .expect("python3");
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let summary = fs::read_to_string(out.join("summary.json")).unwrap();
    let differences = fs::read_to_string(out.join("differences.tsv")).unwrap();
    fs::remove_dir_all(&out).unwrap();
    (summary, differences)
}

#[test]
fn vm3_answers_the_probes_as_excel() {
    let (summary, differences) = probes("vm3", "all");
    assert_eq!(differences, MACHINE_SPECIFIC, "{summary}");
    let summary: serde_json::Value = serde_json::from_str(&summary).unwrap();
    assert_eq!(summary["spec"]["refusals"], COMPILE_REFUSALS);
    assert_eq!(summary["spec"]["refused"], COMPILE_REFUSALS);
    assert!(summary["spec"]["rows"].as_u64().unwrap() >= 333);
    assert!(summary["library"]["rows"].as_u64().unwrap() >= 5753);
}

/// The library on the JIT takes minutes of a debug build's time: vba_library_excel.rs has it.
#[test]
fn jit_answers_the_spec_probes_as_excel() {
    let (summary, differences) = probes("jit", "spec");
    assert_eq!(differences, "", "{summary}");
    let summary: serde_json::Value = serde_json::from_str(&summary).unwrap();
    assert_eq!(summary["spec"]["refusals"], COMPILE_REFUSALS);
    assert_eq!(summary["spec"]["refused"], COMPILE_REFUSALS);
}

#[test]
fn host_defects_do_not_count_as_compile_refusals() {
    let dir = std::env::temp_dir().join(format!("calcvba-probe-runner-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let runner = dir.join("runner");
    fs::write(
        &runner,
        r#"#!/bin/sh
for path do
    case "$path" in
        */CmpCallByVal.bas) echo 'calcvba-run-modules: execution: fixture error' >&2; exit 3;;
        */CmpCatBytes.bas) echo 'calcvba-run-modules: usage: fixture error' >&2; exit 2;;
        */CmpCcDup.bas) echo 'calcvba-run-modules: compile: fixture ended before reporting' >&2; kill -KILL "$$";;
        */CmpByRefVariantElem.bas) echo 'calcvba-run-modules: compile: error [bind:BIND-E-TYPE-MISMATCH]: Type mismatch' >&2; exit 2;;
        */CmpEnumFwd.bas) echo 'calcvba-run-modules: portability: fixture refusal' >&2; exit 4;;
    esac
done
exec "$CALCVBA_PROBE_REAL_RUNNER" "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&runner, fs::Permissions::from_mode(0o700)).unwrap();
    let (summary, differences) = probes_with_runner("vm3", "spec", "failures", &runner);
    fs::remove_dir_all(dir).unwrap();
    let summary: serde_json::Value = serde_json::from_str(&summary).unwrap();
    assert_eq!(summary["spec"]["refusals"], COMPILE_REFUSALS);
    assert_eq!(summary["spec"]["refused"], COMPILE_REFUSALS - 5);
    assert_eq!(differences.lines().count(), 5, "{differences}");
    for (module, stage) in [
        ("CmpCallByVal", "execution"),
        ("CmpCatBytes", "infrastructure"),
        ("CmpCcDup", "infrastructure"),
        ("CmpByRefVariantElem", "compile"),
        ("CmpEnumFwd", "portability"),
    ] {
        assert!(
            differences.lines().any(|line| {
                let mut fields = line.split('\t');
                fields.nth(1) == Some(module)
                    && fields.nth(1).is_some_and(|field| field.starts_with(stage))
            }),
            "{module} {stage}: {differences}"
        );
    }
}
