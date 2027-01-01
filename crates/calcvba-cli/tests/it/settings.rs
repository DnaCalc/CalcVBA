#![cfg(any(target_os = "linux", target_os = "macos"))]
use std::{fs, path::Path, process::Command};

const PROFILE: &str = if cfg!(target_os = "macos") {
    "macos-headless"
} else {
    "linux-stdio"
};

fn run(root: &Path, body: &str, backend: &str) -> String {
    let source = root.join("main.bas");
    fs::write(&source, format!("Sub Main()\n{body}\nEnd Sub\n")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args(["run", "--backend", backend, "--profile", PROFILE])
        .arg(&source)
        .env("XDG_CONFIG_HOME", root)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    stderr.trim().to_string()
}

#[test]
fn native_settings_persist_and_delete_across_processes() {
    let root = std::env::temp_dir().join(format!("calcvba-settings-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let run = |body, backend| run(&root, body, backend);

    run(r#"SaveSetting "Probe", "Section", "Key", "stored""#, "vm3");
    let first = run(
        r#"Debug.Print GetSetting("probe", "SECTION", "key", "missing")"#,
        "jit",
    );
    let second = run(
        r#"Debug.Print GetSetting("probe", "SECTION", "key", "missing")"#,
        "vm3",
    );
    if second == "stored" {
        run(r#"DeleteSetting "PROBE", "section", "key""#, "jit");
    }
    let deleted = run(
        r#"Debug.Print GetSetting("probe", "section", "key", "missing")"#,
        "vm3",
    );
    fs::remove_dir_all(root).unwrap();
    assert_eq!(
        [first.as_str(), second.as_str(), deleted.as_str()],
        ["stored", "stored", "missing"]
    );
}

#[test]
fn native_app_delete_persists_the_partial_deletion_when_a_section_has_a_child() {
    // SS1 captured error 5 after deleting the first two empty sections.
    let actual = [("vm3", "jit"), ("jit", "vm3")].map(|(deleting, reading)| {
        let root = std::env::temp_dir().join(format!(
            "calcvba-settings-nested-{}-{deleting}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        run(
            &root,
            r#"
    Dim section As Variant
    For Each section In Array(" Space Section ", "MiXeD", "Outer\Inner", "Payload", "Slashes", "Text")
        SaveSetting "Probe", section, "seed", "seed"
        DeleteSetting "Probe", section, "seed"
    Next
"#,
            reading,
        );
        let error = run(
            &root,
            r#"
    On Error Resume Next
    DeleteSetting "PROBE"
    Debug.Print CStr(Err.Number)
"#,
            deleting,
        );
        let remaining = run(
            &root,
            r#"
    Dim section As Variant
    On Error Resume Next
    For Each section In Array(" Space Section ", "MiXeD", "outer\inner", "OUTER", "Payload", "Slashes", "Text")
        Err.Clear
        DeleteSetting "Probe", section
        Debug.Print CStr(Err.Number)
    Next
    Err.Clear
    DeleteSetting "Probe"
    Debug.Print CStr(Err.Number)
    Err.Clear
    DeleteSetting "Probe"
    Debug.Print CStr(Err.Number)
"#,
            reading,
        );
        fs::remove_dir_all(root).unwrap();
        (error, remaining)
    });
    let expected = ("5".to_owned(), "5\n5\n0\n0\n0\n0\n0\n0\n5".to_owned());
    assert_eq!(actual, [expected.clone(), expected]);
}

#[test]
fn native_settings_reads_legacy_rows_through_the_next_write() {
    let root = std::env::temp_dir().join(format!("calcvba-settings-legacy-{}", std::process::id()));
    fs::create_dir_all(root.join("calcvba")).unwrap();
    fs::write(
        root.join("calcvba/settings"),
        r#"[[["probe","outer\\inner","first"],{"key_name":"First","value":"legacy","seq":4}]]"#,
    )
    .unwrap();
    run(
        &root,
        r#"
    SaveSetting "Probe", "Outer\Inner", "FIRST", "updated"
    SaveSetting "Probe", "Outer\Inner", "Second", "new"
"#,
        "jit",
    );
    let values = run(
        &root,
        r#"
    Dim entries As Variant
    entries = GetAllSettings("PROBE", "outer\inner")
    Debug.Print entries(0, 0) & "=" & entries(0, 1)
    Debug.Print entries(1, 0) & "=" & entries(1, 1)
"#,
        "vm3",
    );
    fs::remove_dir_all(root).unwrap();
    assert_eq!(values, "First=updated\nSecond=new");
}

#[test]
fn native_settings_names_compare_without_case_beyond_ascii() {
    // Registry key and value names are not case sensitive, for every letter (Windows reference,
    // "Structure of the Registry"), so a name saved as "Ä..." is read back as "ä...".
    let root =
        std::env::temp_dir().join(format!("calcvba-settings-unicode-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    run(
        &root,
        r#"
    SaveSetting "Pr" & ChrW(214) & "be", ChrW(196) & "sec", ChrW(201) & "key", "stored"
    SaveSetting "Pr" & ChrW(214) & "be", ChrW(196) & "sec", ChrW(1046), "cyrillic"
"#,
        "vm3",
    );
    let read = run(
        &root,
        r#"
    Dim entries As Variant
    Debug.Print GetSetting("pr" & ChrW(246) & "BE", ChrW(228) & "SEC", ChrW(233) & "KEY", "missing")
    Debug.Print GetSetting("pr" & ChrW(246) & "BE", ChrW(228) & "SEC", ChrW(1078), "missing")
    SaveSetting "PR" & ChrW(246) & "BE", ChrW(228) & "SEC", ChrW(233) & "KEY", "again"
    entries = GetAllSettings("pr" & ChrW(246) & "be", ChrW(228) & "sec")
    Debug.Print CStr(UBound(entries, 1)) & ":" & CStr(AscW(entries(0, 0))) & ":" & entries(0, 1)
    DeleteSetting "PR" & ChrW(246) & "BE", ChrW(228) & "SEC", ChrW(233) & "key"
    Debug.Print GetSetting("Pr" & ChrW(214) & "be", ChrW(196) & "sec", ChrW(201) & "key", "missing")
"#,
        "jit",
    );
    fs::remove_dir_all(root).unwrap();
    // The first spelling of a value name stays (201 is the capital the name was created with).
    assert_eq!(read, "stored\ncyrillic\n1:201:again\nmissing");
}

#[test]
fn native_settings_matches_measured_registry_name_limits() {
    // Excel 20625 (settings1 and SettingsLengths) accepts up to 256 units in
    // app and section names and 16,383 units in value names.
    let root = std::env::temp_dir().join(format!("calcvba-settings-long-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let body = r#"
    On Error Resume Next
    SaveSetting "Probe", String(255, "s"), "K", "v": Debug.Print CStr(Err.Number): Err.Clear
    SaveSetting "Probe", String(256, "s"), "K", "v": Debug.Print CStr(Err.Number): Err.Clear
    SaveSetting "Probe", String(257, "s"), "K", "v": Debug.Print CStr(Err.Number): Err.Clear
    SaveSetting "Probe", "a\" & String(255, "s"), "K", "v": Debug.Print CStr(Err.Number): Err.Clear
    SaveSetting "Probe", "a\" & String(256, "s"), "K", "v": Debug.Print CStr(Err.Number): Err.Clear
    SaveSetting "Probe", "a\" & String(257, "s"), "K", "v": Debug.Print CStr(Err.Number): Err.Clear
    SaveSetting String(255, "p"), "S", "K", "v": Debug.Print CStr(Err.Number): Err.Clear
    SaveSetting String(256, "p"), "S", "K", "v": Debug.Print CStr(Err.Number): Err.Clear
    SaveSetting String(257, "p"), "S", "K", "v": Debug.Print CStr(Err.Number): Err.Clear
    SaveSetting "Probe", "S", String(16383, "k"), "v": Debug.Print CStr(Err.Number): Err.Clear
    SaveSetting "Probe", "S", String(16384, "k"), "v": Debug.Print CStr(Err.Number): Err.Clear
    Debug.Print GetSetting("Probe", String(256, "s"), "K", "missing") & CStr(Err.Number): Err.Clear
    Debug.Print GetSetting("Probe", "S", String(16384, "k"), "missing") & CStr(Err.Number): Err.Clear
"#;
    let actual = ["vm3", "jit"].map(|backend| run(&root, body, backend));
    fs::remove_dir_all(root).unwrap();
    let expected = "0\n0\n5\n0\n0\n5\n0\n0\n5\n0\n5\nv0\nmissing0".to_owned();
    assert_eq!(actual, [expected.clone(), expected]);
}

#[test]
fn native_settings_reads_names_an_older_store_folded_in_ascii_only() {
    // Before names folded beyond ASCII the store kept "Ä" and "ä" apart; both are one name now.
    let root = std::env::temp_dir().join(format!("calcvba-settings-refold-{}", std::process::id()));
    fs::create_dir_all(root.join("calcvba")).unwrap();
    fs::write(
        root.join("calcvba/settings"),
        concat!(
            r#"{"apps":{"probe":{"Äsec":{"Écle":{"key_name":"Écle","value":"first","seq":1}},"#,
            r#""äsec":{"écle":{"key_name":"écle","value":"second","seq":2},"#,
            r#""other":{"key_name":"Other","value":"third","seq":3}}}},"next_seq":3}"#
        ),
    )
    .unwrap();
    let values = run(
        &root,
        r#"
    Dim entries As Variant
    entries = GetAllSettings("Probe", ChrW(196) & "SEC")
    Debug.Print CStr(UBound(entries, 1))
    Debug.Print CStr(AscW(entries(0, 0))) & "=" & entries(0, 1)
    Debug.Print entries(1, 0) & "=" & entries(1, 1)
    Debug.Print GetSetting("Probe", ChrW(228) & "sec", ChrW(201) & "CLE", "missing")
"#,
        "vm3",
    );
    fs::remove_dir_all(root).unwrap();
    assert_eq!(values, "1\n201=second\nOther=third\nsecond");
}

#[test]
fn settings1_matches_excel_and_leaves_no_probe_setting() {
    let source =
        include_str!("../../../../conformance/excel-measurements/portable-host-fb1/settings1.bas")
            .replace(
                "Public Function Main() As String",
                "Public Function Probe() As String",
            )
            .replace("    Main = out", "    Probe = out")
            // The owned Excel capture omitted deletion of the parent registry key.
            .replace(
                "DelApp(\"\") & \":\" & DelSection",
                "\"notAsked\" & \":\" & DelSection",
            );
    let lines = ["vm3", "jit"].map(|backend| {
        let root = std::env::temp_dir().join(format!(
            "calcvba-settings1-{backend}-{}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        let path = root.join("Probe.bas");
        fs::write(
            &path,
            format!("{source}\r\nPublic Sub Main()\r\n    Debug.Print Probe()\r\nEnd Sub\r\n"),
        )
        .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args(["run", "--backend", backend, "--profile", PROFILE])
            .args(["--portability-mode", "windows-faithful"])
            .arg(&path)
            .env("XDG_CONFIG_HOME", &root)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{stderr}");
        let stored = fs::read_to_string(root.join("calcvba/settings")).unwrap();
        fs::remove_dir_all(root).unwrap();
        assert!(!stored.contains("CalcVbaFb1Probe"), "{stored}");
        stderr.trim_end().to_owned()
    });
    let answers = include_str!(
        "../../../../conformance/excel-measurements/portable-host-fb1/excel-answers.tsv"
    );
    let excel = answers
        .lines()
        .find_map(|line| line.strip_prefix("settings1\tcompile=ok\t"))
        .and_then(|line| line.split('\t').next())
        .unwrap();
    for (backend, actual) in ["vm3", "jit"].into_iter().zip(lines) {
        assert_eq!(actual, excel, "{backend}");
    }
}
