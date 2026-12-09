//! `scripts/host-probes.py --host native` on Linux: the Excel-answered probes (spec-pass and
//! the vba-library probes, file-system probes included) run through `calcvba-run-modules` as a
//! host runs a project, in windows-faithful mode, and every line must be Excel's.
#![cfg(target_os = "linux")]

use std::{fs, path::Path, process::Command};

/// Folder attributes of the machine the library was captured on (dc-2r0xe): a fresh NTFS folder
/// reads 16 (ww28, Excel 16.0.20625), as a mapped Linux folder does.
const MACHINE_SPECIFIC: &str = "\
library-file\tP_GetAttr\tGetAttr.6=Long:268435472\tGetAttr.6=Long:16
library-file\tP_GetAttr\tGetAttr.16=Long:268435472\tGetAttr.16=Long:16
library-file\tP_MkDir\tMkDir.1=String:[n1,268435472]\tMkDir.1=String:[n1,16]
";

/// Run the probes of `suite`; (summary.json, differences.tsv).
fn probes(backend: &str, suite: &str) -> (String, String) {
    let out = std::env::temp_dir().join(format!(
        "calcvba-excel-probes-{backend}-{}",
        std::process::id()
    ));
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/host-probes.py");
    let run = Command::new("python3")
        .arg("-I")
        .arg(script)
        .args(["--host", "native", "--backend", backend, "--suite", suite])
        .args(["--runner", env!("CARGO_BIN_EXE_calcvba-run-modules")])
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
    assert_eq!(summary["spec"]["refused"], summary["spec"]["refusals"]);
    assert!(summary["spec"]["rows"].as_u64().unwrap() >= 333);
    assert!(summary["library"]["rows"].as_u64().unwrap() >= 5753);
}

/// The library on the JIT takes minutes of a debug build's time: vba_library_excel.rs has it.
#[test]
fn jit_answers_the_spec_probes_as_excel() {
    let (summary, differences) = probes("jit", "spec");
    assert_eq!(differences, "", "{summary}");
}
