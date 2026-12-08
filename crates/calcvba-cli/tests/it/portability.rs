use std::{fs, process::Command};

#[test]
fn check_reports_host_shims_and_windows_dependencies_at_source_lines() {
    let path = std::env::temp_dir().join(format!("calcvba-portability-{}.bas", std::process::id()));
    fs::write(
        &path,
        "Private Declare PtrSafe Sub Sleep Lib \"kernel32\" (ByVal ms As Long)\n\
         Sub Example()\n\
         Debug.Print Left$(\"abc\", 1), Now, Dir(\"C:\\temp\\*\")\n\
         Set obj = CreateObject(\"Scripting.Dictionary\")\n\
         Set other = CreateObject(\"Excel.Application\")\n\
         End Sub\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args(["check", "--portability", "--host", "linux"])
        .arg(&path)
        .output()
        .unwrap();
    fs::remove_file(path).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["verdict"], "needs Windows");
    let uses = report["findings"].as_array().unwrap();
    for (feature, line, verdict) in [
        ("Declare", 1, "replace"),
        ("Left", 3, "native"),
        ("Now", 3, "host"),
        ("Dir", 3, "shim"),
        ("Windows path", 3, "shim"),
        ("CreateObject", 4, "replace"),
        ("CreateObject", 5, "reject"),
    ] {
        assert!(
            uses.iter().any(|use_| {
                use_["feature"] == feature && use_["line"] == line && use_["verdict"] == verdict
            }),
            "{feature} {line} {verdict}: {report}"
        );
    }
}

#[test]
fn a_host_flag_given_twice_with_different_values_is_refused() {
    let path = std::env::temp_dir().join(format!("calcvba-flags-{}.bas", std::process::id()));
    fs::write(&path, "Sub Main()\nEnd Sub\n").unwrap();
    let run = |flags: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .arg("run")
            .arg(&path)
            .args(flags)
            .output()
            .unwrap()
    };
    let conflicting = run(&["--policy", "full", "--policy", "safe"]);
    let same = run(&["--policy", "safe", "--policy", "safe"]);
    fs::remove_file(&path).unwrap();
    assert_eq!(conflicting.status.code(), Some(2), "{conflicting:?}");
    assert!(
        String::from_utf8_lossy(&conflicting.stderr).contains("more than once"),
        "{conflicting:?}"
    );
    assert!(same.status.success(), "{same:?}");
}

#[test]
fn an_unreadable_run_source_is_a_diagnostic_not_a_usage_error() {
    let path = std::env::temp_dir().join(format!("calcvba-bad-{}.oxi", std::process::id()));
    fs::write(&path, [0xFFu8, 0xFE]).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .arg("run-image")
        .arg(&path)
        .args(["--diagnostic-format", "json"])
        .output()
        .unwrap();
    fs::remove_file(&path).unwrap();
    let text = String::from_utf8_lossy(&output.stderr).to_string()
        + &String::from_utf8_lossy(&output.stdout);
    assert!(!text.contains("usage:"), "{text}");
    assert!(text.contains("HOST-E-READ"), "{text}");
    assert_eq!(output.status.code(), Some(1), "{text}");
}

#[test]
fn check_counts_record_declares_with_a_portable_implementation_as_replaced() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-time-zone.bas"
    );
    let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args(["check", "--portability", "--host", "linux", path])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let declares: Vec<_> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|finding| finding["feature"] == "Declare")
        .map(|finding| {
            (
                finding["line"].as_u64().unwrap(),
                finding["verdict"].clone(),
            )
        })
        .collect();
    // A UDT parameter binds as a ByRef `Any`, in the report as in the compiled Declare.
    assert_eq!(
        declares,
        (28..=34)
            .map(|line| (line, "replace".into()))
            .collect::<Vec<_>>(),
        "{report}"
    );
}

#[test]
fn a_userform_workbook_needs_the_form_host_not_windows() {
    let workbook = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../calcvba-office/tests/formats/FormsWorkbook.xlsm");
    for (host, verdict, msforms) in [
        ("windows", "host-dependent values", "host"),
        ("linux", "host-dependent values", "host"),
        ("wasi", "needs Windows", "reject"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args(["check", "--portability", "--host", host])
            .arg(&workbook)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["verdict"], verdict, "{host}: {report}");
        let reference = report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|finding| {
                finding["feature"] == "Early-bound reference"
                    && finding["detail"]
                        .as_str()
                        .is_some_and(|detail| detail.starts_with("MSForms"))
            })
            .unwrap();
        assert_eq!(reference["verdict"], msforms, "{host}: {report}");
    }
}
