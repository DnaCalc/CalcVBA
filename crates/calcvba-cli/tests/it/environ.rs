#![cfg(target_os = "linux")]
use std::{fs, process::Command};

#[test]
fn environ_uses_host_order_and_windows_names_in_faithful_mode() {
    let root = std::env::temp_dir().join(format!("calcvba-environ-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let temp = root.join("Tmp");
    let config = root.join("Config");
    fs::create_dir(&temp).unwrap();
    fs::create_dir(&config).unwrap();
    let source = root.join("main.bas");
    fs::write(
        &source,
        r#"
Sub Main()
Debug.Print Environ$(1)
Debug.Print Environ$("zFIRST")
Debug.Print Environ$("temp")
Debug.Print Environ$("tmp")
Debug.Print Environ$("userprofile")
Debug.Print Environ$("appdata")
Debug.Print Environ$("computername")
Debug.Print Environ$("username")
End Sub
"#,
    )
    .unwrap();
    let results = ["vm3", "jit"].map(|backend| {
        // `env` provides a known insertion order for the child environment.
        Command::new("env")
            .arg("-i")
            .args([
                "Zfirst=one",
                "Asecond=two",
                "USER=probeuser",
                "HOSTNAME=probehost",
            ])
            .arg(format!("TMPDIR={}", temp.display()))
            .arg(format!("HOME={}", root.display()))
            .arg(format!("XDG_CONFIG_HOME={}", config.display()))
            .arg(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                "linux-stdio",
                "--portability-mode",
                "windows-faithful",
                "--pass-env",
                "Zfirst",
                "--pass-env",
                "Asecond",
            ])
            .arg(&source)
            .current_dir(&root)
            .output()
            .unwrap()
    });
    fs::remove_dir_all(root).unwrap();
    for output in results {
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{text}");
        assert_eq!(
            text.lines().map(str::trim).collect::<Vec<_>>(),
            [
                "Zfirst=one",
                "one",
                r"C:\Tmp",
                r"C:\Tmp",
                "C:\\",
                r"C:\Config",
                // Windows gives a computer's name in capitals (Excel, portable-host-shm1 wshnet).
                "PROBEHOST",
                "probeuser"
            ]
        );
    }
}

#[test]
fn environ_handles_integer_overflow_non_ascii_folding_and_outside_root_aliases() {
    let root = std::env::temp_dir().join(format!("calcvba-environ-edge-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let source = root.join("main.bas");
    fs::write(
        &source,
        r#"
Function ErrCode(ByVal idx As Variant) As Long
    On Error Resume Next
    Dim s As String
    s = Environ$(idx)
    ErrCode = Err.Number
    Err.Clear
End Function

Sub Main()
    Dim tempDir As String, probePath As String, back As String
    tempDir = Environ$("TEMP")
    probePath = tempDir & "\probe.txt"
    Open probePath For Output As #1
    Print #1, "ok"
    Close #1
    Open probePath For Input As #1
    Line Input #1, back
    Close #1

    Debug.Print CStr(ErrCode(40000)) & "|" & CStr(ErrCode(-40000)) & "|" & CStr(ErrCode(32000)) & "|" & CStr(ErrCode(0)) & "|" & CStr(ErrCode(256))
    Debug.Print Environ$("café_var") & "|" & Environ$("STRAßE") & "|" & Environ$("STRASSE")
    Debug.Print tempDir & "|" & Environ$("TMP") & "|" & Environ$("USERPROFILE") & "|" & Environ$("APPDATA") & "|" & back
End Sub
"#,
    )
    .unwrap();

    let results = ["vm3", "jit"].map(|backend| {
        Command::new("env")
            .arg("-i")
            .args([
                "CAFÉ_VAR=latte",
                "Straße=road",
                "USER=probeuser",
                "HOSTNAME=probehost",
                // Deliberately outside `root` (the mapped C: drive root).
                "TMPDIR=/tmp",
                "HOME=/outside-home-dir",
                "XDG_CONFIG_HOME=/outside-config-dir",
            ])
            .arg(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                "linux-stdio",
                "--portability-mode",
                "windows-faithful",
                "--pass-env",
                "CAFÉ_VAR",
                "--pass-env",
                "Straße",
            ])
            .arg(&source)
            .current_dir(&root)
            .output()
            .unwrap()
    });
    fs::remove_dir_all(&root).unwrap();

    for (backend, output) in ["vm3", "jit"].into_iter().zip(results) {
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {text}");
        let lines: Vec<_> = text.lines().map(str::trim).collect();
        assert_eq!(
            lines,
            ["6|6|5|5|5", "latte|road|", r"C:\|C:\|C:\|C:\|ok"],
            "{backend}"
        );
    }
}

#[test]
fn faithful_environment_synthesizes_windows_names_and_requires_pass_through() {
    let root = std::env::temp_dir().join(format!("calcvba-environ-persona-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let source = root.join("main.bas");
    fs::write(
        &source,
        r#"Public Sub Main()
    Debug.Print "[" & Environ$("px1_private_marker") & "]|" & Environ$("OS") & "|" & Environ$("PROCESSOR_ARCHITECTURE")
End Sub
"#,
    )
    .unwrap();

    for backend in ["vm3", "jit"] {
        for explicit in [false, true] {
            let mut command = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"));
            command
                .env_clear()
                .env("PX1_PRIVATE_MARKER", "fixture-marker");
            command.args([
                "run",
                "--backend",
                backend,
                "--profile",
                "linux-stdio",
                "--portability-mode",
                "windows-faithful",
            ]);
            if explicit {
                command.args(["--pass-env", "PX1_PRIVATE_MARKER"]);
            }
            let output = command.arg(&source).output().unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{backend}: {stderr}");
            let value = if explicit { "fixture-marker" } else { "" };
            assert_eq!(
                stderr.trim(),
                format!("[{value}]|Windows_NT|AMD64"),
                "{backend}"
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}

/// Excel's answer line for a ww33 probe (`conformance/.../portable-host-ww33/excel-answers.tsv`).
fn ww33_excel_answer(probe: &str) -> &'static str {
    include_str!("../../../../conformance/excel-measurements/portable-host-ww33/excel-answers.tsv")
        .lines()
        .find_map(|line| {
            let mut fields = line.splitn(3, '\t');
            (fields.next() == Some(probe) && fields.next() == Some("compile=ok"))
                .then(|| fields.next().unwrap())
        })
        .unwrap()
}

/// Runs a ww33 probe (`Public Function Main() As String`) in windows-faithful mode on both
/// backends and returns what `Main` gave on each.
fn run_ww33_probe(name: &str, source: &str) -> Vec<String> {
    run_ww33_probe_with(name, source, &[])
}

/// [`run_ww33_probe`] with extra environment variables for the CLI.
fn run_ww33_probe_with(name: &str, source: &str, envs: &[(&str, &str)]) -> Vec<String> {
    let root = std::env::temp_dir().join(format!("calcvba-ww33-{name}-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let path = root.join("Probe.bas");
    let source = source
        .replace(
            "Public Function Main() As String",
            "Public Function Probe() As String",
        )
        .replace("    Main = out", "    Probe = out");
    fs::write(
        &path,
        format!("{source}\r\nPublic Sub Main()\r\n    Debug.Print Probe()\r\nEnd Sub\r\n"),
    )
    .unwrap();
    let outputs = ["vm3", "jit"].map(|backend| {
        Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                "linux-stdio",
                "--portability-mode",
                "windows-faithful",
            ])
            .arg(&path)
            .envs(envs.iter().copied())
            .current_dir(&root)
            .output()
            .unwrap()
    });
    fs::remove_dir_all(root).unwrap();
    outputs
        .into_iter()
        .map(|output| {
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            assert!(output.status.success(), "{stderr}");
            stderr.trim_end().to_owned()
        })
        .collect()
}

#[test]
fn ucase_lcase_and_text_compare_match_excel_ww33_env2() {
    // Excel 16.0.20625 (ww33): UCase keeps U+017F (long s), U+0131 and U+0130; the whole line is
    // Excel's, with an Environ name no Linux or Windows environment carries.
    let expected = ww33_excel_answer("env2");
    for line in run_ww33_probe(
        "env2",
        include_str!("../../../../conformance/excel-measurements/portable-host-ww33/env2.bas"),
    ) {
        assert_eq!(line, expected);
    }
}

#[test]
fn get_time_zone_information_into_a_byte_buffer_matches_excel_ww33_win32() {
    // Excel 16.0.20625 (ww33, South Africa Standard Time): r=0 and Bias -120 through a 172-byte
    // Byte array. Its StandardName ("South ...") is a Windows display name CalcVBA leaves empty
    // (dc-8svfs.7), so the comparison stops at the name.
    let field = |line: &str| {
        let start = line.find("|TZ r=").expect("TZ field");
        line[start..line.find(" std=").expect("std field")].to_owned()
    };
    let expected = field(ww33_excel_answer("win32"));
    assert_eq!(expected, "|TZ r=0 bias=2147483528");
    for line in run_ww33_probe_with(
        "win32",
        include_str!("../../../../conformance/excel-measurements/portable-host-ww33/win32.bas"),
        &[("TZ", "SAST-2")],
    ) {
        assert_eq!(field(&line), expected);
    }
}
