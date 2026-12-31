use std::{fs, process::Command};

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_mode_runs_unrelated_procedures_and_delivers_conditional_faults() {
    let path = std::env::temp_dir().join(format!(
        "calcvba-portability-optional-{}.bas",
        std::process::id()
    ));
    fs::write(
        &path,
        r#"Private Declare PtrSafe Sub Absent Lib "calcvba_missing_library_for_probe.dll" ()
Public Sub Main()
    Probe False
    Probe True
End Sub
Private Sub Probe(ByVal reach As Boolean)
    On Error Resume Next
    If reach Then Absent
    Debug.Print Err.Number
    Err.Clear
    If reach Then Shell "true"
    Debug.Print Err.Number
End Sub
"#,
    )
    .unwrap();
    let runs = ["vm3", "jit"].map(|backend| {
        Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
            ])
            .arg(&path)
            .output()
            .unwrap()
    });
    fs::remove_file(path).unwrap();
    for (backend, output) in ["vm3", "jit"].into_iter().zip(runs) {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.split_whitespace().collect::<Vec<_>>(),
            ["0", "0", "53", "53"]
        );
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_mode_reports_an_absent_class_when_activation_is_reached() {
    let path = std::env::temp_dir().join(format!(
        "calcvba-portability-absent-class-{}.bas",
        std::process::id()
    ));
    fs::write(
        &path,
        r#"Public Sub Main()
    Probe False
    Probe True
End Sub
Private Sub Probe(ByVal reach As Boolean)
    Dim value As Object
    On Error Resume Next
    If reach Then Set value = CreateObject("CalcVBA.Portability.Absent")
    Debug.Print Err.Number
End Sub
"#,
    )
    .unwrap();
    let outputs = ["vm3", "jit"].map(|backend| {
        Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
            ])
            .arg(&path)
            .output()
            .unwrap()
    });
    fs::remove_file(&path).unwrap();
    for (backend, output) in ["vm3", "jit"].into_iter().zip(outputs) {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(stderr.split_whitespace().collect::<Vec<_>>(), ["0", "429"]);
    }
}

#[test]
fn strict_refuses_dormant_declarations_and_faithful_runs_on_both_backends() {
    let path = std::env::temp_dir().join(format!(
        "calcvba-portability-modes-{}.bas",
        std::process::id()
    ));
    // The Windows declaration is unreachable. The report must still identify it
    // before executing Main, independent of which backend would run it.
    fs::write(
        &path,
        "Private Declare PtrSafe Sub Sleep Lib \"kernel32\" (ByVal ms As Long)\n\
         Private Declare PtrSafe Sub Absent Lib \"kernel32\" ()\n\
         Sub Main()\n\
         Debug.Print \"entered Main\"\n\
         End Sub\n",
    )
    .unwrap();
    let results = ["vm3", "jit"].map(|backend| {
        ["strict", "windows-faithful"].map(|mode| {
            Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
                .args([
                    "run",
                    "--backend",
                    backend,
                    "--profile",
                    crate::PROFILE,
                    "--portability-mode",
                    mode,
                    "--diagnostic-format",
                    "json",
                ])
                .arg(&path)
                .output()
                .unwrap()
        })
    });
    fs::remove_file(path).unwrap();
    for [strict, faithful] in results {
        assert!(!strict.status.success());
        let stderr = String::from_utf8_lossy(&strict.stderr);
        assert!(!stderr.contains("entered Main"));
        for expected in [
            "PORT-E-UNSUPPORTED",
            "Declare",
            "kernel32",
            "\"line\": 1",
            std::env::consts::OS,
        ] {
            assert!(
                stderr.contains(expected),
                "{expected:?} missing from {stderr}"
            );
        }
        assert!(faithful.status.success(), "{faithful:?}");
        assert_eq!(
            String::from_utf8_lossy(&faithful.stderr).trim(),
            "entered Main"
        );
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_mode_executes_supported_kernel32_declares() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-declare.bas"
    );
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
                path,
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.trim(),
            "True|True|True|True|3|0|41|41|42",
            "{backend}"
        );
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_decodes_multibyte_buffers_and_reports_dll_errors() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-multibyte-to-wide.bas"
    );
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
                path,
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        // Excel 20625, portable-host-ww33, and the Win32 length-query contract.
        assert_eq!(
            stderr.lines().collect::<Vec<_>>(),
            // `Debug.Print a, b, …`: each `,` moves to the next 14-column print zone.
            [
                " 2             0             0             228 ", // UTF-8
                " 3             0             0 ",                 // NUL-terminated length query
                " 0             0             122 ",               // short UTF-16 buffer
                " 2             0             0             228 ", // Windows-1252
                " 2             0             0            -3 ",   // replacement U+FFFD
                " 0             0             1113 ",              // strict UTF-8
                " 0             0             87 ",                // invalid code page
                " 2             0             0            -10179        -8704 ", // supplementary character
            ],
            "{backend}"
        );
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_encodes_wide_buffers_and_reports_dll_errors() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-wide-to-multibyte.bas"
    );
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
                path,
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        // Excel 20625 records the two byte sequences in portable-host-ww33.
        assert_eq!(
            stderr.lines().collect::<Vec<_>>(),
            // `Debug.Print a; b; …`: each number with its sign space and a trailing space.
            [
                " 6  0  0  72  195  164  226  130  172 ",
                " 3  0  0  72  228  128 ",
                " 7  0  0 ",                // NUL-terminated length query
                " 0  0  1113 ",             // strict UTF-8 rejects an unpaired surrogate
                " 3  0  0  239  191  189 ", // replacement U+FFFD
                " 2  0  0  65  42  1 ",     // caller-supplied default without best fit
                " 0  0  122 ",              // insufficient byte capacity
            ],
            "{backend}"
        );
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declares_write_windows_identity_buffers_and_counts() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-identity.bas"
    );
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
                path,
            ])
            .env("USER", "CvbIdentity")
            .env("HOSTNAME", "CVB-PORTABLE")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        // Excel 20625 records both success counts and the short user-name buffer.
        // GetComputerNameW documents ERROR_BUFFER_OVERFLOW for the short buffer.
        assert_eq!(
            stderr
                .lines()
                .map(|line| line.split_whitespace().collect::<String>())
                .collect::<Vec<_>>(),
            [
                "user|True|True|True|True|0",
                "user-short|True|True|122|0",
                "computer|True|True|True|True|0",
                "computer-short|True|True|111|0",
            ],
            "{backend}"
        );
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_get_temp_path_writes_the_mapped_utf16_path() {
    let root = std::env::temp_dir().join(format!("calcvba-declare-temp-{}", std::process::id()));
    let temp = root.join("Témp");
    fs::create_dir_all(&temp).unwrap();
    let source = root.join("probe.bas");
    fs::write(
        &source,
        r#"
Private Declare PtrSafe Function TempPath Lib "kernel32.dll" Alias "GetTempPathW" (ByVal capacity As Long, ByVal buffer As LongPtr) As Long

Sub Main()
    Dim buffer As String, required As Long, shortCount As Long, count As Long, filename As String
    buffer = String$(16, "x")
    required = TempPath(0, 0)
    shortCount = TempPath(8, StrPtr(buffer))
    count = TempPath(16, StrPtr(buffer))
    Debug.Print required, shortCount, count, AscW(Mid$(buffer, count + 1, 1)), Mid$(buffer, count + 2, 1)
    Debug.Print Left$(buffer, count)
    filename = Left$(buffer, count) & "probe.txt"
    Open filename For Output As #1
    Close #1
End Sub
"#,
    )
    .unwrap();
    let runs = ["vm3", "jit"].map(|backend| {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .env("TMPDIR", &temp)
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
            ])
            .arg(&source)
            .output()
            .unwrap();
        let probe = temp.join("probe.txt");
        (output, fs::remove_file(probe).is_ok())
    });
    fs::remove_dir_all(root).unwrap();
    for (output, created_file) in runs {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert_eq!(
            stderr.split_whitespace().collect::<Vec<_>>(),
            ["9", "9", "8", "0", "x", "C:\\Témp\\"]
        );
        assert!(created_file);
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_get_temp_path_leaves_excel_last_dll_error_126() {
    // Excel 20625 reads LastDllError 126 after every GetTempPathW call (size query, short
    // buffer, full buffer), whatever the error was before.
    let path = std::env::temp_dir().join(format!(
        "calcvba-declare-temp-error-{}.bas",
        std::process::id()
    ));
    fs::write(
        &path,
        r#"
Private Declare PtrSafe Function TempPath Lib "kernel32.dll" Alias "GetTempPathW" (ByVal capacity As Long, ByVal buffer As LongPtr) As Long

Sub Main()
    Dim buffer As String, a As Long, b As Long, c As Long
    buffer = String$(300, "x")
    a = TempPath(0, 0)
    Debug.Print Err.LastDllError
    b = TempPath(8, StrPtr(buffer))
    Debug.Print Err.LastDllError
    c = TempPath(300, StrPtr(buffer))
    Debug.Print Err.LastDllError
End Sub
"#,
    )
    .unwrap();
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
            ])
            .arg(&path)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.split_whitespace().collect::<Vec<_>>(),
            ["126", "126", "126"],
            "{backend}"
        );
    }
    fs::remove_file(path).unwrap();
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_mode_refuses_known_entry_with_wrong_signature() {
    let path = std::env::temp_dir().join(format!(
        "calcvba-portability-abi-{}.bas",
        std::process::id()
    ));
    fs::write(
        &path,
        "Private Declare PtrSafe Function Sleep Lib \"kernel32\" (ByVal ms As Double) As Long\nSub Main()\nOn Error Resume Next\nDebug.Print Sleep(0)\nDebug.Print Err.Number\nEnd Sub\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args([
            "run",
            "--profile",
            crate::PROFILE,
            "--portability-mode",
            "windows-faithful",
        ])
        .arg(&path)
        .output()
        .unwrap();
    fs::remove_file(path).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert_eq!(stderr.trim(), "53");
}

#[test]
fn strict_reports_host_values_and_native_preserves_source_execution() {
    let path = std::env::temp_dir().join(format!(
        "calcvba-portability-host-{}.bas",
        std::process::id()
    ));
    fs::write(
        &path,
        "Sub Main()\nDim value As Date\nvalue = Now\nEnd Sub\n",
    )
    .unwrap();
    let strict = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args([
            "run",
            "--profile",
            crate::PROFILE,
            "--portability-mode",
            "strict",
            "--dump-values",
        ])
        .arg(&path)
        .output()
        .unwrap();
    fs::write(&path, "Private Declare PtrSafe Sub Sleep Lib \"kernel32\" (ByVal ms As Long)\nSub Main()\nEnd Sub\n").unwrap();
    let native = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args([
            "run",
            "--profile",
            crate::PROFILE,
            "--portability-mode",
            "native",
            "--dump-values",
        ])
        .arg(&path)
        .output()
        .unwrap();
    fs::remove_file(path).unwrap();

    assert!(strict.status.success(), "{strict:?}");
    let warning = String::from_utf8_lossy(&strict.stderr);
    assert!(
        warning.contains("PORT-W-HOST-DEPENDENT") && warning.contains("Now"),
        "{warning}"
    );
    assert!(native.status.success(), "{native:?}");
}

#[test]
fn faithful_mode_allows_empty_path_getobject_for_the_portable_dictionary() {
    let path = std::env::temp_dir().join(format!(
        "calcvba-portability-dict-{}.bas",
        std::process::id()
    ));
    fs::write(
        &path,
        r#"
Sub Main()
Dim value As Object
Set value = GetObject("", "Scripting.Dictionary")
Debug.Print TypeName(value)
End Sub
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args([
            "run",
            "--profile",
            crate::PROFILE,
            "--portability-mode",
            "windows-faithful",
        ])
        .arg(&path)
        .output()
        .unwrap();
    fs::remove_file(path).unwrap();
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}");
    assert_eq!(text.trim(), "Dictionary");
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn basproj_dialect_selects_conditional_constants_on_both_backends() {
    let root = std::env::temp_dir().join(format!("calcvba-dialect-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("Entry.bas"),
        r#"Public Sub Main()
#If Mac And VBA7 And Not (Win32 Or Win64) Then
    Debug.Print "mac"
#ElseIf Not Mac And Win32 And Win64 And VBA7 Then
    Debug.Print "windows"
#Else
    Debug.Print "unexpected constants"
#End If
    Debug.Print MacLibraryValue()
End Sub
"#,
    )
    .unwrap();
    fs::write(
        root.join("Library.bas"),
        "#If Mac Then\nPublic Function MacLibraryValue() As Long\n\
         MacLibraryValue = 42\nEnd Function\n#End If\n",
    )
    .unwrap();
    fs::write(
        root.join("Library.basproj"),
        r#"<Project Sdk="CalcVBA.Sdk/0.1.0">
<PropertyGroup>
  <ProjectName>Library</ProjectName><OutputType>Library</OutputType><Dialect>mac</Dialect>
</PropertyGroup>
<ItemGroup><Module Include="Library.bas" /></ItemGroup>
</Project>"#,
    )
    .unwrap();
    let mut results = Vec::new();
    for (property, expected) in [
        ("<Dialect>mac</Dialect>", "mac"),
        ("<Dialect>windows</Dialect>", "windows"),
        ("", "windows"),
    ] {
        let project = root.join("Probe.basproj");
        fs::write(
            &project,
            format!(
                r#"<Project Sdk="CalcVBA.Sdk/0.1.0">
<PropertyGroup><ProjectName>Probe</ProjectName><OutputType>Exe</OutputType>{property}</PropertyGroup>
<ItemGroup>
  <Module Include="Entry.bas" />
  <ProjectReference Include="Library.basproj" />
</ItemGroup>
</Project>"#
            ),
        )
        .unwrap();
        for backend in ["vm3", "jit"] {
            let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
                .args([
                    "run-project",
                    "--backend",
                    backend,
                    "--profile",
                    crate::PROFILE,
                ])
                .arg(&project)
                .output()
                .unwrap();
            results.push((backend, expected, output));
        }
    }
    fs::remove_dir_all(root).unwrap();
    for (backend, expected, output) in results {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        let lines: Vec<_> = stderr.lines().map(str::trim).collect();
        assert_eq!(lines, [expected, "42"], "{backend}");
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run_image_enforces_portability_modes_without_source_on_both_backends() {
    let root = std::env::temp_dir().join(format!("calcvba-oxi-portability-{}", std::process::id()));
    let out_dir = root.join("out");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let src = root.join("Main.bas");
    fs::write(
        &src,
        "Private Declare PtrSafe Sub Sleep Lib \"kernel32\" (ByVal ms As Long)\n\
         Private Declare PtrSafe Sub Absent Lib \"kernel32\" ()\n\
         Public Sub Main()\n\
             Debug.Print \"entered Main\"\n\
         End Sub\n",
    )
    .unwrap();
    let proj = root.join("Probe.basproj");
    fs::write(
        &proj,
        r#"<Project Sdk="CalcVBA.Sdk/0.1.0">
<PropertyGroup><ProjectName>Probe</ProjectName><OutputType>Exe</OutputType></PropertyGroup>
<ItemGroup><Module Include="Main.bas" /></ItemGroup>
</Project>"#,
    )
    .unwrap();

    let build = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args(["build"])
        .arg(&proj)
        .args(["--target", "OxImage", "--out-dir"])
        .arg(&out_dir)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    // Delete sources so only the compiled .oxi remains.
    fs::remove_file(&src).unwrap();
    fs::remove_file(&proj).unwrap();
    let image = out_dir.join("Probe.oxi");

    // Static check on the source-less image.
    let check = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args(["check", "--portability", "--host", "linux"])
        .arg(&image)
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "check failed: {}",
        String::from_utf8_lossy(&check.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
    assert_eq!(report["verdict"], "needs Windows", "{report}");
    let findings = report["findings"].as_array().unwrap();
    assert!(
        findings
            .iter()
            .any(|f| f["feature"] == "Declare" && f["verdict"] == "reject"),
        "{report}"
    );

    // Strict rejects the image at load; faithful can run its independent entry.
    for backend in ["vm3", "jit"] {
        for mode in ["windows-faithful", "strict"] {
            let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
                .args([
                    "run-image",
                    "--backend",
                    backend,
                    "--profile",
                    crate::PROFILE,
                    "--portability-mode",
                    mode,
                    "--diagnostic-format",
                    "json",
                ])
                .arg(&image)
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            if mode == "strict" {
                assert!(!output.status.success(), "{backend}/{mode}: {stderr}");
                assert!(
                    !stderr.contains("entered Main"),
                    "{backend}/{mode}: {stderr}"
                );
                assert!(
                    stderr.contains("PORT-E-UNSUPPORTED")
                        && stderr.contains("Declare")
                        && stderr.contains("kernel32"),
                    "{backend}/{mode}: {stderr}"
                );
            } else {
                assert!(output.status.success(), "{backend}/{mode}: {stderr}");
                assert_eq!(stderr.trim(), "entered Main");
            }
        }
    }

    // Native mode skips portability rejection and runs the image.
    let native = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args([
            "run-image",
            "--backend",
            "vm3",
            "--profile",
            crate::PROFILE,
            "--portability-mode",
            "native",
        ])
        .arg(&image)
        .output()
        .unwrap();
    fs::remove_dir_all(&root).unwrap();
    let stderr = String::from_utf8_lossy(&native.stderr);
    assert!(native.status.success(), "{stderr}");
    assert_eq!(stderr.trim(), "entered Main");
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[cfg_attr(target_os = "macos", ignore = "settings are not kept on macOS yet")]
fn faithful_mac_project_uses_posix_paths_on_both_backends() {
    let root = std::env::temp_dir().join(format!("calcvba-mac-dialect-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    for backend in ["vm3", "jit"] {
        let directory = root.join(backend);
        fs::create_dir(&directory).unwrap();
        let project = directory.join("Fixture.basproj");
        fs::write(&project, r#"<Project><PropertyGroup><OutputType>Exe</OutputType><ProjectName>MacFixture</ProjectName><Dialect>mac</Dialect></PropertyGroup><ItemGroup><Module Include="Entry.bas"/></ItemGroup></Project>"#).unwrap();
        fs::write(
            directory.join("Entry.bas"),
            r#"Option Explicit
#If Mac And VBA7 And Not Win32 And Not Win64 Then
Private Const Persona As String = "Mac"
#Else
Private Const Persona As String = "Other"
#End If
Private Declare PtrSafe Function MissingDylib Lib "libcalcvba_vc2_absent.dylib" () As Long
Public Sub Main()
    Debug.Print Persona & "|" & CurDir$ & "|" & MacID("TEXT")
    MkDir "/Sub"
    ChDir "/sub"
    Open "probe.txt" For Output As #1
    Print #1, "data"
    Close #1
    Debug.Print CurDir$ & "|" & FileLen("/SUB/PROBE.TXT")
    SaveSetting "CalcVBAProbe", "Mac", "Text", "saved"
    Dim missing As Long
    On Error Resume Next
    missing = MissingDylib()
    Debug.Print Err.Number
    ActivationProbe
End Sub
Public Sub ActivationProbe()
    Dim obj As Object
    On Error Resume Next
    Set obj = CreateObject("Scripting.Dictionary")
    Debug.Print Err.Number
    Err.Clear
    Set obj = CreateObject("VBScript.RegExp")
    Debug.Print Err.Number
End Sub
Public Sub ReadSetting()
    Debug.Print GetSetting("CalcVBAProbe", "mac", "text", "missing")
End Sub
"#,
        )
        .unwrap();
        let run = |entry, mode| {
            Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
                .args([
                    "run-project",
                    "--backend",
                    backend,
                    "--profile",
                    crate::PROFILE,
                    "--portability-mode",
                    mode,
                    "--entry",
                    entry,
                ])
                .arg(&project)
                .env("XDG_CONFIG_HOME", directory.join("config"))
                .output()
                .unwrap()
        };
        let output = run("Entry.Main", "windows-faithful");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.lines().collect::<Vec<_>>(),
            ["Mac|/|1413830740", "/Sub|6", " 53 ", " 429 ", " 429 "]
        );
        let native = run("Entry.ActivationProbe", "native");
        assert!(native.status.success(), "{native:?}");
        assert_eq!(String::from_utf8_lossy(&native.stderr), " 429 \n 429 \n");
        let stored = run("Entry.ReadSetting", "windows-faithful");
        assert!(stored.status.success(), "{stored:?}");
        assert_eq!(String::from_utf8_lossy(&stored.stderr).trim(), "saved");
        assert_eq!(
            fs::read(directory.join("Sub/probe.txt")).unwrap(),
            b"data\r\n"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

/// A Mac project in the faithful mode finds none of Windows: its environment is POSIX's, under
/// names in their own case, and kernel32 is a missing library.
#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_mac_project_has_no_windows_environment_or_libraries() {
    let root = std::env::temp_dir().join(format!("calcvba-mac-host-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let project = root.join("Fixture.basproj");
    fs::write(&project, r#"<Project><PropertyGroup><OutputType>Exe</OutputType><ProjectName>MacFixture</ProjectName><Dialect>mac</Dialect></PropertyGroup><ItemGroup><Module Include="Entry.bas"/></ItemGroup></Project>"#).unwrap();
    fs::write(
        root.join("Entry.bas"),
        r#"Option Explicit
Private Declare PtrSafe Function GetTickCount Lib "kernel32" () As Long
Public Sub Main()
    Dim name As Variant, ticks As Long
    For Each name In Array("HOME", "USER", "home", "OS", "SystemRoot", "TEMP", "COMPUTERNAME", "PRIVATE")
        Debug.Print Environ$(name) & "|";
    Next
    Debug.Print Environ$(1) Like "*=*"
    On Error Resume Next
    ticks = GetTickCount()
    Debug.Print Err.Number
End Sub
"#,
    )
    .unwrap();
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run-project",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
            ])
            .args(["--portability-mode", "windows-faithful"])
            .args(["--entry", "Entry.Main"])
            .arg(&project)
            .env("HOME", "/Users/probe")
            .env("USER", "probe")
            .env("PRIVATE", "kept from the project")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.lines().collect::<Vec<_>>(),
            ["/Users/probe|probe|||||||True", " 53 "],
            "{backend}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

/// A compiled image runs as its project does: in the project's dialect and code page.
#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run_image_keeps_the_projects_dialect_and_code_page() {
    let root = std::env::temp_dir().join(format!("calcvba-oxi-dialect-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("Entry.bas"),
        r#"Option Explicit
Private Declare PtrSafe Function GetTickCount Lib "kernel32" () As Long
Public Sub Main()
    Dim ticks As Long
    Debug.Print CurDir & "|" & Environ("OS") & "|" & AscW(Chr$(230))
    On Error Resume Next
    ticks = GetTickCount()
    Debug.Print Err.Number
    CreateObject "Scripting.FileSystemObject"
    Debug.Print Err.Number
End Sub
"#,
    )
    .unwrap();
    for (dialect, expected) in [
        ("mac", ["/||1078", " 53 ", " 429 "]),
        ("windows", [r"C:\|Windows_NT|1078", " 0 ", " 0 "]),
    ] {
        let project = root.join(format!("{dialect}.basproj"));
        fs::write(
            &project,
            format!(
                r#"<Project><PropertyGroup><OutputType>Exe</OutputType><ProjectName>{dialect}</ProjectName><Dialect>{dialect}</Dialect><Codepage>1251</Codepage></PropertyGroup><ItemGroup><Module Include="Entry.bas"/></ItemGroup></Project>"#
            ),
        )
        .unwrap();
        let build = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .arg("build")
            .arg(&project)
            .args(["--target", "OxImage", "--out-dir"])
            .arg(&root)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{dialect}: {}",
            String::from_utf8_lossy(&build.stderr)
        );
        for backend in ["vm3", "jit"] {
            for (command, file) in [("run-project", "basproj"), ("run-image", "oxi")] {
                let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
                    .args([command, "--backend", backend, "--profile", crate::PROFILE])
                    .args(["--portability-mode", "windows-faithful"])
                    .arg(root.join(format!("{dialect}.{file}")))
                    .output()
                    .unwrap();
                let stderr = String::from_utf8_lossy(&output.stderr);
                assert!(output.status.success(), "{dialect}/{command}: {stderr}");
                assert_eq!(
                    stderr.lines().collect::<Vec<_>>(),
                    expected,
                    "{dialect}/{backend}/{command}"
                );
            }
        }
    }
    fs::remove_dir_all(root).unwrap();
}

/// VBA for Mac's own functions, and its version constant, exist in a Mac project only.
#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn mac_functions_exist_only_in_the_mac_dialect() {
    let root = std::env::temp_dir().join(format!("calcvba-mac-only-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("Entry.bas"),
        r#"Option Explicit
Public Sub Main()
#If MAC_OFFICE_VERSION >= 15 Then
    Debug.Print "sandboxed"
#Else
    Debug.Print "not sandboxed"
#End If
    Dim files As Variant, granted As Boolean, answer As String
    files = Array("/a.txt", "/b.txt")
    granted = GrantAccessToMultipleFiles(files)
    Debug.Print granted
    Debug.Print GrantAccessToMultipleFiles(fileArray:=files)
    On Error Resume Next
    granted = GrantAccessToMultipleFiles("/a.txt")
    Debug.Print Err.Number
    Err.Clear
    answer = AppleScriptTask("probe.applescript", "handler", "parameter")
    Debug.Print Err.Number & "|" & answer
End Sub
"#,
    )
    .unwrap();
    let run = |dialect: &str, backend: &str| {
        let project = root.join(format!("{dialect}-{backend}.basproj"));
        fs::write(
            &project,
            format!(
                r#"<Project><PropertyGroup><OutputType>Exe</OutputType><ProjectName>MacOnly</ProjectName><Dialect>{dialect}</Dialect></PropertyGroup><ItemGroup><Module Include="Entry.bas"/></ItemGroup></Project>"#
            ),
        )
        .unwrap();
        Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run-project",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
            ])
            .args(["--entry", "Entry.Main"])
            .arg(&project)
            .output()
            .unwrap()
    };
    for backend in ["vm3", "jit"] {
        let mac = run("mac", backend);
        let stderr = String::from_utf8_lossy(&mac.stderr);
        assert!(mac.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.lines().collect::<Vec<_>>(),
            ["sandboxed", "True", "True", " 13 ", "5|"],
            "{backend}"
        );
        let windows = run("windows", backend);
        let stderr = String::from_utf8_lossy(&windows.stderr);
        assert!(!windows.status.success(), "{backend}: {stderr}");
        assert!(
            stderr.contains("GrantAccessToMultipleFiles"),
            "{backend}: {stderr}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_get_current_thread_id_is_stable_and_nonzero() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-thread-id.bas"
    );
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
                path,
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(stderr.trim(), "True", "{backend}");
    }
}

/// The kernel32 time-zone family over the host's POSIX rule (dc-8svfs.7). The conversions take
/// the rule the caller supplies, so their rows do not depend on the host zone; they follow the
/// documented `TIME_ZONE_INFORMATION` contract (relative dates, 5 = the last occurrence,
/// `UTC = local + bias`). The ambiguous and skipped local hours and the invalid dates are
/// CalcVBA's reading and await Excel's answer (shm1 RUN-ON-WINDOWS).
#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_time_zone_family_converts_with_the_supplied_and_host_rules() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-time-zone.bas"
    );
    let conversions = [
        "us\t2026-03-08 01:59:59.000 0\t2026-03-08 03:00:00.000 0\t2026-11-01 01:59:59.000 0\t2026-11-01 01:00:00.000 0\t2025-12-31 22:30:15.250 3",
        "us-utc\t2026-07-04 16:00:00.000 6\t2026-01-04 17:00:00.000 0\t2026-03-08 06:59:59.999 0\t2026-11-01 07:00:00.000 0",
        "eu\t2026-03-29 01:59:59.000 0\t2026-03-29 03:00:00.000 0\t2026-10-25 02:59:59.000 0\t2026-10-25 02:00:00.000 0",
        "au\t2026-01-15 11:00:00.000 4\t2026-06-15 10:00:00.000 1\t2026-04-05 02:59:59.000 0\t2026-04-05 02:00:00.000 0\t2026-12-24 22:00:00.000 4",
        "za\t2026-06-02 00:30:00.000 2\t2025-12-31 23:00:00.000 3",
        "bad\t0:87\t0:87",
    ];
    let mut zones = vec![
        // ww33 (Excel 16.0.20625, South Africa Standard Time) read r=0 and Bias -120; vbe2 the
        // whole structure: no transition dates, and DaylightBias -60 all the same.
        (
            "SAST-2",
            "0",
            "-120\t0\t-60\t0/0/0/0/0/0/0/0\t0/0/0/0/0/0/0/0",
        ),
        (
            "CET-1CEST,M3.5.0,M10.5.0/3",
            "12",
            "-60\t0\t-60\t0/10/0/5/3/0/0/0\t0/3/0/5/2/0/0/0",
        ),
        (
            "AEST-10AEDT,M10.1.0,M4.1.0/3",
            "12",
            "-600\t0\t-60\t0/4/0/1/3/0/0/0\t0/10/0/1/2/0/0/0",
        ),
    ];
    // A zone name reads the rule from the TZif file's footer, as libc does.
    if std::path::Path::new("/usr/share/zoneinfo/America/New_York").exists() {
        zones.push((
            "America/New_York",
            "12",
            "300\t0\t-60\t0/11/0/1/2/0/0/0\t0/3/0/2/2/0/0/0",
        ));
    }
    for (tz, results, zone) in zones {
        for backend in ["vm3", "jit"] {
            let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
                .env("TZ", tz)
                .args([
                    "run",
                    "--backend",
                    backend,
                    "--profile",
                    crate::PROFILE,
                    "--portability-mode",
                    "windows-faithful",
                    path,
                ])
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{tz} {backend}: {stderr}");
            let lines: Vec<_> = stderr.lines().collect();
            let (result, fields) = lines[0]
                .strip_prefix("zone\t")
                .and_then(|line| line.split_once('\t'))
                .unwrap_or_else(|| panic!("{tz} {backend}: {stderr}"));
            assert!(results.contains(result), "{tz} {backend}: {stderr}");
            assert_eq!(fields, zone, "{tz} {backend}");
            assert_eq!(
                lines[1..3],
                ["clocks\t1\tTrue\tTrue\tTrue\tTrue", "small\t53"],
                "{tz} {backend}"
            );
            assert_eq!(lines[3..], conversions, "{tz} {backend}");
        }
    }
}

/// RtlZeroMemory, CoCreateGuid (into a GUID record and a byte buffer) and lstrlenA over the
/// ANSI copy VBA passes for a String (dc-8svfs.7; documented contracts: a version 4 GUID with
/// the RFC 4122 variant, S_OK).
#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_zero_memory_guid_and_ansi_length() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-declare-memory-guid.bas"
    );
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
                path,
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.trim(),
            "1|0|0|4|0|True|True|True|0|True|True|3|1|2|0",
            "{backend}"
        );
    }
}

/// GetTempPathA (Win32 reference): the path TMP names (TEMP, USERPROFILE after it), fully
/// qualified and ending with a backslash; its length, or the size needed when the buffer is too
/// small (dc-8svfs.7).
#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_temp_path_reads_tmp_with_a_trailing_backslash() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-declare-temp-path.bas"
    );
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
                path,
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.split_whitespace().collect::<Vec<_>>(),
            ["True", "True", "0", "True", "True", "True"],
            "{backend}"
        );
    }
}

/// FileTimeToSystemTime and SystemTimeToFileTime (Win32 reference): 100-nanosecond intervals
/// since 1601-01-01 UTC, the weekday filled on the way out and ignored on the way in; a file
/// time from 0x8000000000000000 up, or a date that does not exist, returns 0 with LastDllError
/// 87 (Excel 16.0.20625, vbe2, time1.bas; dc-8svfs.7).
#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_file_time_converts_to_and_from_system_time() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-declare-file-time.bas"
    );
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
                path,
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        let lines: Vec<String> = stderr
            .lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();
        assert_eq!(
            lines,
            [
                "epoch 1 1601-1-1/1 0:0:0.0",
                "toFile 1 1657404496 29328049",
                "back 1 2000-2-29/2 12:34:56.789",
                "top 0 87 0",
                "invalid 0 87 0",
            ],
            "{backend}"
        );
    }
}

/// winmm timeGetTime: milliseconds since the system started (Win32 reference), the clock
/// GetTickCount reads (dc-8svfs.7).
#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_time_get_time_counts_milliseconds_since_start() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-declare-time-get-time.bas"
    );
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
                path,
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(stderr.trim(), "True|True", "{backend}");
    }
}

/// RtlFillMemory fills Length bytes at Destination with the Fill byte (Win32 reference,
/// FillMemory); a zero length writes nothing (dc-8svfs.7).
#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_fill_memory_fills_bytes() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-declare-fill-memory.bas"
    );
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
                path,
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.trim(),
            "0|171|171|171|0|0|5A5A5A5A|5A5A5A5A|0",
            "{backend}"
        );
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_lstrcpy_copies_terminated_strings() {
    // Win32 reference: lstrcpy copies a string, its terminating null included, to a buffer and
    // returns a pointer to the buffer; lstrcpyA copies bytes, lstrcpyW UTF-16 units. VBA copies
    // a ByVal String's ANSI buffer back after the call (dc-8svfs.7).
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-declare-string-copy.bas"
    );
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
                path,
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.trim(),
            "True|hello|xx|5\nTrue|caf\u{e9}|0|y\nTrue|0|ab|z",
            "{backend}"
        );
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_get_environment_variable_reads_the_session_environment() {
    // Win32 reference: GetEnvironmentVariableW returns the characters stored, not counting the
    // terminating null; with a buffer too small, the size needed including it; 0 with
    // ERROR_ENVVAR_NOT_FOUND (203) for a missing variable. Names match without case, and the
    // values are the session's, as Environ answers them (dc-8svfs.7).
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-declare-environment.bas"
    );
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
                path,
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(stderr.trim(), "True|True|True|True|0\n0|203", "{backend}");
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_bstr_functions_share_the_string_allocator() {
    // OLE Automation reference: SysAllocString copies a string into a new BSTR (NULL for a NULL
    // pointer, a zero-length BSTR for ""), SysStringLen counts its characters (0 for NULL),
    // SysReAllocString replaces *pbstr with a new copy and returns TRUE, SysFreeString frees one
    // (NULL allowed). The BSTRs are VBA's own strings', so one handed to a String variable is
    // owned and freed by it (dc-8svfs.7).
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-declare-bstr.bas"
    );
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
                path,
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.trim(),
            "True|True|4|0|3\n1|11\nlonger text|11\n0|0\n 0 \n 0",
            "{backend}"
        );
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_global_heap_allocates_locks_and_frees() {
    // The Win32 reference: GlobalAlloc gives a handle, which GlobalLock turns into an address
    // (a fixed object is its own address); a movable object counts its locks, and
    // GlobalUnlock answers nonzero while one is left, zero with NO_ERROR when the last is
    // gone and zero with ERROR_NOT_LOCKED (158) when there was none; GlobalSize gives the
    // bytes, GlobalFree NULL. A movable object of no bytes is discarded: it has no address.
    // Excel is asked the same in heap1.bas (dc-8svfs.7).
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-declare-global-heap.bas"
    );
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
                path,
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.trim(),
            "True|True|True|12|5\nTrue|1|0|0|0|158\nTrue|1|8|True\nHello|0|True\n\
             True|True|157|0|True",
            "{backend}"
        );
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_guid_strings_parse_to_guid_records() {
    // COM reference: IIDFromString and CLSIDFromString turn "{XXXXXXXX-XXXX-XXXX-XXXX-
    // XXXXXXXXXXXX}" into a GUID and return S_OK. Excel 16.0.20625 (vbe2, decl3.bas):
    // CLSIDFromString gives a ProgID's class (Scripting.Dictionary), and CO_E_CLASSSTRING with a
    // zeroed GUID for one nobody registered (dc-8svfs.7).
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-declare-guid-parse.bas"
    );
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
                path,
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.trim(),
            "0|20400|0|0|C0|46\n0|D452EE1|E08F|101A|85|B4\n0|EE09B103|6F|0\n800401F3|0|0",
            "{backend}"
        );
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_set_last_error_sets_last_dll_error() {
    // Win32 reference: SetLastError "sets the last-error code for the calling thread"; the VBA
    // reference: LastDllError is filled after each DLL call from that code (dc-8svfs.7).
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-declare-set-last-error.bas"
    );
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
                path,
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(stderr.trim(), "5|0|1234|-536870911", "{backend}");
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_crypt_base64_round_trips() {
    // Win32 reference, CryptBinaryToStringW/CryptStringToBinaryW with CRYPT_STRING_BASE64: a NULL
    // output asks for the size (the string's including its NUL, the bytes needed); a written
    // string's count excludes the NUL; CRYPT_STRING_NOCRLF leaves out the new-line sequence;
    // cchString 0 reads to the NUL; pdwSkip reads 0 with no header and pdwFlags the format
    // used. Excel 16.0.20625 (vbe2, b64.bas): without NOCRLF each line of 64 characters ends
    // with CR LF; a decode buffer too small is 0 with ERROR_INVALID_DATA and the count left;
    // white space is passed over. ProbeBase64 measures one extra output byte
    // for a trailing one-character group (dc-8svfs.7).
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/portable-declare-base64.bas"
    );
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([
                "run",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
                path,
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.trim(),
            "1|21|1|20|SGVsbG8sIFdvcmxkIQ==|1|13|0|1|1|13|Hello, World!\n\
             344|AAECAwQF|/P3+/w==|1|256|True|1|3|Hel\n\
             1 7 False|0 1 13 False|1 5 False|1 4 Hell False",
            "{backend}"
        );
    }
}
