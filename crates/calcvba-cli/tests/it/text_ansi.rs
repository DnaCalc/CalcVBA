#![cfg(any(target_os = "linux", target_os = "macos"))]
use std::{fs, process::Command};

#[test]
fn sequential_vba_files_use_ansi_bytes_for_print_write_and_input() {
    let root = std::env::temp_dir().join(format!("calcvba-ansi-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let source = root.join("main.bas");
    fs::write(
        &source,
        r#"
Sub Main()
Dim printed As String, first As String, second As String
Open "out.txt" For Output As #1
Print #1, "é€"
Write #1, "£€""é"
Close #1
Open "out.txt" For Input As #1
Line Input #1, printed
Input #1, first, second
Close #1
Debug.Print printed, first, second
End Sub
"#,
    )
    .unwrap();
    let results = ["vm3", "jit"].map(|backend| {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args(["run", "--backend", backend, "--profile", crate::PROFILE])
            .arg(&source)
            .current_dir(&root)
            .output()
            .unwrap();
        let bytes = fs::read(root.join("out.txt")).unwrap();
        (output, bytes)
    });
    fs::remove_dir_all(root).unwrap();
    for (output, bytes) in results {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(bytes, b"\xe9\x80\r\n\"\xa3\x80\"\"\xe9\"\r\n");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr)
                .split_whitespace()
                .collect::<Vec<_>>(),
            ["é€", "£€", "é"]
        );
    }
}

#[test]
fn basproj_codepage_drives_text_files_and_ansi_library_functions_on_both_backends() {
    let root = std::env::temp_dir().join(format!("calcvba-cp1251-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("Main.bas"),
        r#"
Public Sub Main()
    Dim printed As String, quoted As String, two As String, binRead As String
    Open "out.txt" For Output As #1
    Print #1, "Привет"
    Write #1, "Мир"
    Close #1

    Open "out.txt" For Input As #1
    Line Input #1, printed
    Input #1, quoted
    Close #1

    Open "out.txt" For Input As #1
    two = Input(2, #1)
    Close #1

    Open "bin.dat" For Binary As #2
    Dim binWrite As String
    binWrite = "Ж"
    Put #2, 1, binWrite
    binRead = Space$(1)
    Get #2, 1, binRead
    Close #2

    Dim rawBytes As String
    rawBytes = StrConv("Привет", vbFromUnicode)
    Debug.Print Chr$(208) & "|" & CStr(Asc("Я")) & "|" & String$(2, 208) & "|" & CStr(LenB(rawBytes)) & "|" & StrConv(rawBytes, vbUnicode) & "|" & printed & "|" & quoted & "|" & two & "|" & binRead
End Sub
"#,
    )
    .unwrap();
    let project = root.join("Cyrillic.basproj");
    fs::write(
        &project,
        r#"<Project Sdk="CalcVBA.Sdk/0.1.0">
<PropertyGroup>
  <ProjectName>Cyrillic</ProjectName>
  <OutputType>Exe</OutputType>
  <Codepage>1251</Codepage>
</PropertyGroup>
<ItemGroup><Module Include="Main.bas" /></ItemGroup>
</Project>"#,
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
            .current_dir(&root)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        let out_bytes = fs::read(root.join("out.txt")).unwrap();
        // Windows-1251: "Привет" = CF F0 E8 E2 E5 F2, "Мир" = CC E8 F0
        assert_eq!(
            out_bytes, b"\xcf\xf0\xe8\xe2\xe5\xf2\r\n\"\xcc\xe8\xf0\"\r\n",
            "{backend}: out.txt bytes"
        );
        let bin_bytes = fs::read(root.join("bin.dat")).unwrap();
        // Windows-1251: "Ж" = C6
        assert_eq!(bin_bytes, b"\xc6", "{backend}: bin.dat bytes");
        assert_eq!(
            stderr.trim(),
            "Р|223|РР|6|Привет|Привет|Мир|Пр|Ж",
            "{backend}"
        );
    }

    // Unsupported code page is rejected at project load.
    let bad_project = root.join("BadCp.basproj");
    fs::write(
        &bad_project,
        r#"<Project Sdk="CalcVBA.Sdk/0.1.0">
<PropertyGroup>
  <ProjectName>BadCp</ProjectName>
  <OutputType>Exe</OutputType>
  <Codepage>65000</Codepage>
</PropertyGroup>
<ItemGroup><Module Include="Main.bas" /></ItemGroup>
</Project>"#,
    )
    .unwrap();
    let bad = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args(["run-project", "--profile", crate::PROFILE])
        .arg(&bad_project)
        .current_dir(&root)
        .output()
        .unwrap();
    fs::remove_dir_all(&root).unwrap();
    assert!(!bad.status.success(), "expected invalid codepage rejection");
}

/// Runs `body` as Sub Main under `--codepage` on both backends, in a folder holding `files`.
fn run_under_codepage(
    name: &str,
    codepage: &str,
    files: &[(&str, &[u8])],
    body: &str,
) -> Vec<(String, std::path::PathBuf)> {
    ["vm3", "jit"]
        .map(|backend| {
            let root = std::env::temp_dir().join(format!(
                "calcvba-ansi-{name}-{backend}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            for (file, bytes) in files {
                fs::write(root.join(file), bytes).unwrap();
            }
            let source = root.join("main.bas");
            fs::write(&source, format!("Sub Main()\n{body}\nEnd Sub\n")).unwrap();
            let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
                .args(["run", "--backend", backend, "--profile", crate::PROFILE])
                .args(["--codepage", codepage])
                .arg(&source)
                .current_dir(&root)
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            assert!(output.status.success(), "{backend}: {stderr}");
            (stderr.trim().to_owned(), root)
        })
        .into_iter()
        .collect()
}

#[test]
fn every_byte_of_a_single_byte_code_page_survives_a_text_file_round_trip() {
    // Microsoft's published tables (unicode.org .../VENDORS/MICSFT/WindowsBestFit) give every
    // byte of a single-byte Windows code page a code unit, the undefined ones a private-use
    // unit, so Line Input followed by Print keeps the file's bytes (dc-8svfs.5's 128-255 sweep).
    let high: Vec<u8> = (128..=255).collect();
    for codepage in [
        "874", "1250", "1251", "1252", "1253", "1254", "1255", "1256", "1257", "1258",
    ] {
        for (line, root) in run_under_codepage(
            "sweep",
            codepage,
            &[("in.txt", &high)],
            r#"
    Dim text As String, i As Long, same As Long
    Open "in.txt" For Input As #1
    Line Input #1, text
    Close #1
    Open "out.txt" For Output As #1
    Print #1, text;
    Close #1
    For i = 128 To 255
        If Asc(Chr$(i)) = i And Mid$(text, i - 127, 1) = Chr$(i) Then same = same + 1
    Next
    Debug.Print CStr(Len(text)) & "|" & CStr(same) & "|" & CStr(LenB(StrConv(text, vbFromUnicode)))
"#,
        ) {
            let written = fs::read(root.join("out.txt")).unwrap();
            fs::remove_dir_all(root).unwrap();
            assert_eq!(written, high, "cp{codepage}");
            assert_eq!(line, "128|128|128", "cp{codepage}");
        }
    }
}

#[test]
fn a_letter_the_code_page_lacks_is_written_as_its_windows_best_fit() {
    // bestfit1251.txt: U+00E9 -> "e", U+00C0 -> "A"; U+4E00 has no best fit and stays "?".
    for (line, root) in run_under_codepage(
        "bestfit",
        "1251",
        &[],
        r#"
    Open "out.txt" For Output As #1
    Print #1, ChrW(233) & ChrW(192) & ChrW(1046) & ChrW(&H4E00)
    Close #1
    Debug.Print CStr(Asc(ChrW(233))) & "|" & CStr(Asc(ChrW(192))) & "|" & CStr(Asc(ChrW(&H4E00))) & "|" & CStr(AscB(StrConv(ChrW(233), vbFromUnicode)))
"#,
    ) {
        let written = fs::read(root.join("out.txt")).unwrap();
        fs::remove_dir_all(root).unwrap();
        assert_eq!(written, b"eA\xC6?\r\n");
        assert_eq!(line, "101|65|63|101");
    }
}

#[test]
fn strconv_locale_id_selects_that_locales_code_page() {
    // The VBA reference: StrConv's LCID is "the LocaleID, if different than the system
    // LocaleID". Each locale has an ANSI code page (Windows' LOCALE_IDEFAULTANSICODEPAGE):
    // Russian 1049 -> 1251, Japanese 1041 -> 932, Greek 1032 -> 1253, US English 1033 -> 1252.
    let body = r#"
    Dim b() As Byte, s As String
    b = StrConv(ChrW(1055) & ChrW(1088), vbFromUnicode, 1049)
    s = CStr(UBound(b)) & ":" & CStr(b(0)) & ":" & CStr(b(1))
    b = StrConv(ChrW(&H3042), vbFromUnicode, 1041)
    s = s & "|" & CStr(UBound(b)) & ":" & CStr(b(0)) & ":" & CStr(b(1))
    b = StrConv(ChrW(233) & ChrW(937), vbFromUnicode, 1032)
    s = s & "|" & CStr(UBound(b)) & ":" & CStr(b(0)) & ":" & CStr(b(1))
    b = StrConv(ChrW(233), vbFromUnicode, 1033)
    s = s & "|" & CStr(UBound(b)) & ":" & CStr(b(0))
    b = StrConv(ChrW(233), vbFromUnicode)
    s = s & "|" & CStr(UBound(b)) & ":" & CStr(b(0))
    s = s & "|" & CStr(AscW(StrConv(ChrB(207) & ChrB(240), vbUnicode, 1049)))
    s = s & ":" & CStr(Len(StrConv(ChrB(207) & ChrB(240), vbUnicode, 1049)))
    s = s & "|" & CStr(AscW(StrConv(ChrB(&H82) & ChrB(&HA0), vbUnicode, 1041)))
    s = s & ":" & CStr(Len(StrConv(ChrB(&H82) & ChrB(&HA0), vbUnicode, 1041)))
    s = s & "|" & CStr(AscW(StrConv(ChrW(1087), vbUpperCase, 1049)))
    s = s & ":" & CStr(AscW(StrConv(ChrW(1055), vbLowerCase, 1049)))
    Debug.Print s
"#;
    for (codepage, expected) in [
        (
            "1252",
            "1:207:240|1:130:160|1:101:217|0:233|0:233|1055:2|12354:1|1055:1087",
        ),
        (
            "1251",
            "1:207:240|1:130:160|1:101:217|0:233|0:101|1055:2|12354:1|1055:1087",
        ),
    ] {
        for (line, root) in run_under_codepage("strconv-lcid", codepage, &[], body) {
            fs::remove_dir_all(root).unwrap();
            assert_eq!(line, expected, "cp{codepage}");
        }
    }
}

/// Excel 16.0.20625's line for cp1.bas (lane vbe2, 2026-12-09, ANSI code page 1252): every
/// Windows ANSI code page through StrConv's LocaleID, as checksums over all its bytes and all
/// code units, with the lead-byte, surrogate and no-ANSI-page cases beside them (dc-8svfs.5).
#[test]
fn cp1_code_pages_convert_as_excel() {
    let folder = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../conformance/excel-measurements/portable-host-fb1"
    );
    let answers = fs::read_to_string(format!("{folder}/excel-answers.tsv")).unwrap();
    let excel = answers
        .lines()
        .find_map(|line| line.strip_prefix("cp1\tcompile=ok\t"))
        .and_then(|rest| rest.split('\t').next())
        .unwrap();
    let probe = fs::read_to_string(format!("{folder}/cp1.bas"))
        .unwrap()
        .replace(
            "Public Function Main() As String",
            "Public Function Probe() As String",
        )
        .replace("\n    Main = ", "\n    Probe = ");
    let root = std::env::temp_dir().join(format!("calcvba-ansi-cp1-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let source = root.join("Probe.bas");
    fs::write(
        &source,
        format!("{probe}\nPublic Sub Main()\n    Debug.Print Probe()\nEnd Sub\n"),
    )
    .unwrap();
    let fields = |line: &str| -> Vec<String> { line.split(',').map(str::to_owned).collect() };
    // The probe converts about a million characters for each of fourteen pages: one backend
    // runs it whole. Both backends convert through the same runtime functions, which
    // strconv_locale_id_selects_that_locales_code_page shows on each.
    let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args(["run", "--backend", "jit", "--profile", crate::PROFILE])
        .args(["--codepage", "1252"])
        .arg(&source)
        .current_dir(&root)
        .output()
        .unwrap();
    fs::remove_dir_all(&root).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let (ours, theirs) = (fields(stderr.trim()), fields(excel));
    let differing: Vec<String> = theirs
        .iter()
        .zip(&ours)
        .filter(|(excel, ours)| excel != ours)
        .map(|(excel, ours)| format!("  Excel:   {excel}\n  CalcVBA: {ours}"))
        .collect();
    assert!(
        differing.is_empty() && ours.len() == theirs.len(),
        "{} of {} fields differ from Excel\n{}",
        differing.len(),
        theirs.len(),
        differing.join("\n")
    );
}
