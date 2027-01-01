#![cfg(any(target_os = "linux", target_os = "macos"))]
//! Excel's answers to the Declare probes (vbe2: Excel 16.0.20625 64-bit, Windows 11, South Africa
//! Standard Time, 2026-12-09; `excel-answers-declare.tsv`) against CalcVBA's portable entry
//! points in windows-faithful mode, on both backends (dc-8svfs.7).
use std::{fs, process::Command};

const FOLDER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../conformance/excel-measurements/portable-host-shm1"
);

/// Excel's line for `case`.
fn excel(case: &str) -> String {
    let answers = fs::read_to_string(format!("{FOLDER}/excel-answers-declare.tsv")).unwrap();
    answers
        .lines()
        .find_map(|line| {
            let mut columns = line.split('\t');
            (columns.next() == Some(case)).then(|| columns.nth(1).unwrap().to_string())
        })
        .unwrap_or_else(|| panic!("no Excel answer for {case}"))
}

/// CalcVBA's line for the probe `case` on `backend`, with a temporary folder of its own. An
/// `env` value that begins `./` names a folder below it, which is created.
fn calcvba(case: &str, backend: &str, env: &[(&str, &str)]) -> String {
    let source = fs::read_to_string(format!("{FOLDER}/{case}.bas")).unwrap();
    run(case, &source, backend, env)
}

/// What `source`'s `Main` function answers on `backend`.
fn run(case: &str, source: &str, backend: &str, env: &[(&str, &str)]) -> String {
    static RUN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let root = std::env::temp_dir().join(format!(
        "calcvba-declare-excel-{case}-{backend}-{}-{}",
        std::process::id(),
        RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("tmp")).unwrap();
    let source = source
        .replace(
            "Public Function Main() As String",
            "Public Function Probe() As String",
        )
        .replace("\n    Main = ", "\n    Probe = ")
        .replace("= Main()", "= Probe()");
    fs::write(
        root.join("Probe.bas"),
        format!("{source}\nPublic Sub Main()\n    Debug.Print Probe()\nEnd Sub\n"),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args([
            "run",
            "--backend",
            backend,
            "--profile",
            crate::PROFILE,
            "--portability-mode",
            "windows-faithful",
            "Probe.bas",
        ])
        .current_dir(&root)
        .env("XDG_CONFIG_HOME", root.join("cfg"))
        .env("TMPDIR", root.join("tmp"))
        .env_remove("TMP")
        .env_remove("TEMP")
        .envs(
            env.iter()
                .map(|(name, value)| match value.strip_prefix("./") {
                    Some(folder) => {
                        fs::create_dir_all(root.join(folder)).unwrap();
                        (*name, root.join(folder).into_os_string())
                    }
                    None => (*name, value.into()),
                }),
        )
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{case} {backend}: {stderr}");
    fs::remove_dir_all(&root).unwrap();
    // The answers file separates its columns with tabs, so a tab in an answer is `\t` there.
    stderr.trim().replace('\t', "\\t")
}

/// The fields of a probe line, in order: a `name=value` after a comma, or a row between bars
/// (whose name ends at its first space or equals sign).
fn fields(line: &str) -> Vec<(String, String)> {
    let mut pieces = Vec::new();
    for row in line.split('|') {
        let mut start = 0;
        let bytes = row.as_bytes();
        for (at, _) in row.match_indices(',') {
            let name = bytes[at + 1..]
                .iter()
                .take_while(|byte| byte.is_ascii_alphanumeric())
                .count();
            if name > 0
                && bytes[at + 1].is_ascii_alphabetic()
                && bytes.get(at + 1 + name) == Some(&b'=')
            {
                pieces.push(&row[start..at]);
                start = at + 1;
            }
        }
        pieces.push(&row[start..]);
    }
    pieces
        .into_iter()
        .map(|piece| {
            let name = piece.split(['=', ' ']).next().unwrap_or_default();
            (name.to_string(), piece.to_string())
        })
        .collect()
}

/// Every field of Excel's line for `case` equals CalcVBA's on both backends, apart from the
/// fields named in `open` (each still to be built; the probe's bead owns them).
fn assert_matches_excel(case: &str, env: &[(&str, &str)], open: &[&str]) {
    let excel = excel(case);
    let expected = fields(&excel);
    for backend in ["vm3", "jit"] {
        let ours = calcvba(case, backend, env);
        let actual = fields(&ours);
        let mut differences = Vec::new();
        // A name that comes twice (decl4's `empty`) pairs in order.
        let mut taken = vec![false; actual.len()];
        for (name, field) in &expected {
            let found = (0..actual.len()).find(|&at| !taken[at] && actual[at].0 == *name);
            if let Some(at) = found {
                taken[at] = true;
            }
            if open.contains(&name.as_str()) {
                continue;
            }
            let answer = found.map(|at| actual[at].1.as_str());
            if answer != Some(field.as_str()) {
                differences.push(format!(
                    "  Excel:   {field}\n  CalcVBA: {}",
                    answer.unwrap_or("<no such field>")
                ));
            }
        }
        assert!(
            differences.is_empty() && (actual.len() == expected.len() || !open.is_empty()),
            "{case} on {backend}: {} of {} fields differ from Excel\n{}\nwhole line: {ours}",
            differences.len(),
            expected.len(),
            differences.join("\n")
        );
    }
}

/// RtlZeroMemory and CoCreateGuid leave the thread's last error alone (5 from SetLastError);
/// after the lstrlenA calls, which follow a string concatenation and pass strings, Excel reads
/// LastDllError 0.
#[test]
fn decl2_zero_memory_guid_and_ansi_length_answer_as_excel() {
    assert_matches_excel("decl2", &[], &[]);
}

/// The time-zone family under South Africa Standard Time. `setLast`: after `SetLastError 5` and
/// a concatenation, `GetLastError()` is 0; `dllAfterTz`, `dllAfterSystemTime`: a call straight
/// after `SetLastError 5` leaves 5. The host structure is tested with the configured
/// IANA zone below. Its first LastDllError depends on the state of Excel's thread.
#[test]
fn tz1_time_zone_family_answers_as_excel() {
    assert_matches_excel("tz1", &[("TZ", "SAST-2")], &["host"]);
}

/// Compare the entire returned TIME_ZONE_INFORMATION, including both UTF-16 names.
/// The last DLL error before the call depends on the state of the Excel thread.
#[test]
fn tz1_host_zone_information_matches_excel() {
    fn zone_bytes(line: &str) -> &str {
        let host = line.split('|').next().unwrap();
        host.split_once("bytes=").unwrap().1
    }
    let answer = excel("tz1");
    let expected = zone_bytes(&answer);
    for backend in ["vm3", "jit"] {
        let ours = calcvba("tz1", backend, &[("TZ", "Africa/Johannesburg")]);
        assert_eq!(zone_bytes(&ours), expected, "{backend}: {ours}");
    }
}

/// DeleteFileW straight after `SetLastError 5` succeeds with LastDllError 5, DeleteFileA (a
/// String argument) with 0. Failures: 2 a missing file, 3 a missing folder or an empty name,
/// 5 a read-only file or a folder, 123 a wildcard, 32 a file VBA has open; a file named with a
/// trailing backslash is deleted. IIDFromString: E_INVALIDARG and the GUID untouched for text
/// that is not 38 characters in braces, CO_E_IIDSTRING and the digits read so far for a bad
/// digit. CLSIDFromString: CO_E_CLASSSTRING, the GUID untouched for an empty string and zeroed
/// for a ProgID nobody registered; Scripting.Dictionary's CLSID.
#[test]
fn decl3_delete_file_and_guid_strings_answer_as_excel() {
    assert_matches_excel("decl3", &[], &[]);
}

/// MoveFileExW after a concatenation succeeds with LastDllError 0; CreateDirectoryW and
/// GetFileAttributesW straight after `SetLastError 5` with 5. MoveFileExW fails with 183 onto
/// an existing name, 5 onto a read-only file or a folder even when asked to replace, 2 and 3
/// for a missing source and a missing folder, 87 for a folder into itself; a case-only rename,
/// a move onto itself and a source folder named with a trailing backslash succeed.
/// CreateDirectoryW: 183 where a folder or a file has the name, 3 for an empty name or a
/// missing parent; a trailing backslash and a relative name are fine. GetFileAttributesW: 2, 3,
/// 123 (a wildcard) and 3 (an empty name); the drive root is 16 hex.
#[test]
fn decl4_move_create_and_attributes_answer_as_excel() {
    assert_matches_excel("decl4", &[], &[]);
}

/// SetEnvironmentVariableW and what GetEnvironmentVariableW and Environ see after it: a set,
/// replaced or removed variable is read back whatever the name's case, Environ and its count
/// never change, a name that is empty or holds "=" fails with 87, and removing a missing
/// variable succeeds. `before`: GetEnvironmentVariableW of a missing name leaves 203, and after
/// `Err.Clear` LastDllError reads 0.
#[test]
fn env1_environment_variables_answer_as_excel() {
    assert_matches_excel("env1", &[], &[]);
}

/// shlwapi's StrCmpLogicalW over 34 pairs: digit runs as numbers of any length, the one with
/// more leading zeros first, case ignored, a hyphen or apostrophe deciding only a tie, sharp s
/// equal to "ss".
#[test]
fn cmp1_logical_string_compare_answers_as_excel() {
    assert_matches_excel("cmp1", &[], &[]);
}

/// GetTempPathA leaves LastDllError 126 on every call, as GetTempPathW does. `nullSized`: the
/// call with a size and a null buffer ends Excel, so vbe2's variant makes none there and the
/// field only shows the TMP path's length.
#[test]
fn temp1v_temp_path_ansi_answers_as_excel() {
    assert_matches_excel("temp1v", &[], &["nullSized"]);
}

/// WNetGetConnectionW: 2250 for a drive of this PC (either case), 1200 for any name that is not
/// a letter and a colon, and LastDllError the same code; the buffer and length untouched.
/// `unusedFound`: Excel's PC had no unused drive letter, so that row has no answer and stays
/// refused here.
#[test]
fn wnet1_network_connection_answers_as_excel() {
    assert_matches_excel("wnet1", &[], &["unusedFound"]);
}

/// FileTimeToSystemTime: the last positive FILETIME is in year 30828; one with the top bit set
/// fails with 87 and leaves the SYSTEMTIME alone. SystemTimeToFileTime: a year outside
/// 1601-30827 or a field out of range fails with 87 and leaves the FILETIME alone. A success
/// straight after `SetLastError 5` leaves 5.
#[test]
fn time1_file_time_conversions_answer_as_excel() {
    assert_matches_excel("time1", &[], &[]);
}

/// MakeSureDirectoryPathExists: 1 with LastDllError 2 when it made a folder and 0 when all
/// were there; what follows the last backslash is not made, and a forward slash is no
/// separator; `..`, a doubled backslash, a trailing dot or space and a relative name are made
/// as Windows names them; a file in the way returns 0 with no error code, an empty name 0 with
/// 87; a drive alone is fine.
#[test]
fn mkpath1_make_sure_directory_path_answers_as_excel() {
    assert_matches_excel("mkpath1", &[], &[]);
}

/// GetShortPathNameW: a name that is no 8.3 name comes back as the one Windows generates
/// (`LONGFI~1.TEX`), whatever case the caller used; an 8.3 name, `..`, a doubled backslash, a
/// trailing dot and a forward slash stay as spelt; a missing name is 0 with 2, a missing folder
/// or an empty path 0 with 3; success reads LastDllError 0; a NULL buffer and one too small
/// answer the size needed. The probe prints lengths that take in the temporary folder's short
/// path, so CalcVBA gets one as long as Excel's (36 characters, of 8.3 names).
#[test]
fn short1_short_path_names_answer_as_excel() {
    let temp = [("TMPDIR", "./Users/PERSON~1/AppData/Local/Temp")];
    assert_matches_excel("short1", &temp, &[]);
}

/// CryptBinaryToStringW and CryptStringToBinaryW with CRYPT_STRING_BASE64: lines of 64
/// characters ending CR LF (LF under NOCR, none under NOCRLF); no bytes is 0 with 87; a short
/// string buffer is 0 with 234; white space and missing padding decode; a decode buffer too
/// small and URL-safe text with padding are 0 with 13; URL-safe text without padding decodes
/// with pdwFlags 13; an empty text is 0 with 87.
#[test]
fn b64_base64_conversions_answer_as_excel() {
    assert_matches_excel("b64", &[], &[]);
}

/// GetPrivateProfileString and WritePrivateProfileString (A and W): the default with
/// LastDllError 2 for a missing key, section or file (3 for a missing folder), also for the
/// keys of a missing section and the sections of a missing file; 234 for an answer cut short;
/// blanks around names and values, comments, lines without an equals sign, repeated keys and
/// sections, LF files and UTF-16 files read as Excel read them; a new key goes after the
/// section's last line, a new section to the end; deleting what is not there changes nothing,
/// and creates an empty file when there was none; a read-only file is 0 with 5.
#[test]
fn ini1v_profile_strings_answer_as_excel() {
    assert_matches_excel("ini1v", &[], &[]);
}

const PORTABLE_DECLARE_ANSWERS: &str =
    include_str!("../../../../conformance/excel-measurements/portable-host-fb1/excel-answers.tsv");

fn portable_declare_answer(case: &str) -> &'static str {
    PORTABLE_DECLARE_ANSWERS
        .lines()
        .find_map(|line| {
            let mut columns = line.split('\t');
            (columns.next() == Some(case) && columns.next() == Some("compile=ok"))
                .then(|| columns.next().unwrap())
        })
        .unwrap()
}

fn decl5_fields_match_excel(names: &[&str]) {
    let source =
        include_str!("../../../../conformance/excel-measurements/portable-host-fb1/decl5.bas");
    let select = |line: &str| {
        fields(line)
            .into_iter()
            .filter(|(name, _)| names.contains(&name.as_str()))
            .collect::<Vec<_>>()
    };
    let excel = select(portable_declare_answer("decl5safe"));
    assert_eq!(excel.len(), names.len());
    for backend in ["vm3", "jit"] {
        let output = run("decl5", source, backend, &[]);
        assert_eq!(select(&output), excel, "{backend}");
    }
}

#[test]
fn decl5_profile_strings_match_the_excel_capture() {
    decl5_fields_match_excel(&[
        "defaultCut",
        "defaultSize0",
        "spacedKeyAsked",
        "emptyKey",
        "noSections",
        "headerNote",
        "tabs",
        "noClose",
        "afterClose",
        "looseSections",
        "replaceSpaced",
        "afterComment",
        "noFinalBreak",
        "replaceLast",
        "emptySection",
        "wideFoundNoString",
    ]);
}

#[test]
fn decl5_base64_matches_the_excel_capture() {
    decl5_fields_match_excel(&[
        "bang",
        "five",
        "onePad",
        "extraPad",
        "afterPad",
        "mixed",
        "urlSpace",
        "onlyPad",
        "accent",
        "bothFlags",
    ]);
}

#[test]
fn decl5_last_error_and_path_arguments_match_the_excel_capture() {
    decl5_fields_match_excel(&[
        "strPtrLiteral",
        "declareNullString",
        "doEvents",
        "envEquals",
        "logical",
        "moveTrailing",
        "deleteNull",
    ]);
}

#[test]
fn decl5_guid_strings_match_the_excel_capture() {
    decl5_fields_match_excel(&[
        "iidNoBraces",
        "clsidBadDigit",
        "clsidNoClose",
        "clsidNull",
        "clsid1",
        "clsid2",
        "clsid3",
        "clsid4",
        "clsid5",
        "clsid6",
    ]);
}

#[test]
fn decl5_find_cursor_matches_the_excel_capture() {
    decl5_fields_match_excel(&["createdDuring", "findTrailingMissing", "findInFile"]);
}

#[test]
fn heap1_matches_the_excel_capture() {
    let source =
        include_str!("../../../../conformance/excel-measurements/portable-host-fb1/heap1.bas");
    for backend in ["vm3", "jit"] {
        assert_eq!(
            run("heap1", source, backend, &[]),
            portable_declare_answer("heap1"),
            "{backend}"
        );
    }
}

/// FindFirstFile, FindNextFile and FindClose (A, W and Ex): `.` and `..` come first and the
/// rest in NTFS order; `*.*` lists every name and `*.` those with no period; `*.htm` finds
/// page.html through its 8.3 name, which cAlternateFileName gives; a name ending in a
/// separator is -1 with 2, a missing folder or empty name -1 with 3; a drive's root has no `.`
/// or `..`. Dir lists the same names. The original `createdDuring` row includes a
/// separate error from the file creation. Decl5Safe and FindBlocks exercise the
/// search cursor with successful file insertions.
#[test]
fn find1v_file_searches_answer_as_excel() {
    assert_matches_excel("find1v", &[], &["createdDuring"]);
}

/// Between `SetLastError 5` and `GetLastError`, a statement that builds no string leaves the 5
/// and one that builds a string leaves 0 (Excel 16.0.20625, decl2 and Decl5Safe).
/// Check that corresponding string intrinsics preserve the same error on both
/// backends, including calls whose arguments are copied by the backend.
#[test]
fn the_last_error_survives_the_same_statements_on_vm3_and_jit() {
    const STATEMENTS: &[(&str, &str)] = &[
        ("add", "n = n + 1"),
        ("abs", "n = Abs(n)"),
        ("concat", "u = t & \"x\""),
        ("cstr", "u = CStr(n)"),
        ("left", "u = Left$(t, 1)"),
        ("len", "n = Len(t)"),
        ("lenB", "n = LenB(t)"),
        ("inStr", "n = InStr(t, u)"),
        ("inStrRev", "n = InStrRev(t, u)"),
        ("asc", "n = Asc(t)"),
        ("ascW", "n = AscW(t)"),
        ("val", "d = Val(t)"),
        ("strComp", "n = StrComp(t, u)"),
        ("isNumeric", "b = IsNumeric(t)"),
        ("like", "b = (t Like \"1*\")"),
        ("equal", "b = (t = u)"),
        ("varType", "n = VarType(t)"),
        ("lenLiteral", "n = Len(\"abc\")"),
        ("lenConcat", "n = Len(t & u)"),
    ];
    let mut source = String::from(
        "Option Explicit\n\
         Private Declare PtrSafe Sub SetLastError Lib \"kernel32\" (ByVal code As Long)\n\
         Private Declare PtrSafe Function GetLastError Lib \"kernel32\" () As Long\n\
         Public Function Main() As String\n\
         \x20   Dim t As String, u As String, n As Long, d As Double, b As Boolean\n\
         \x20   Dim r As Long, out As String\n\
         \x20   t = \"12\": u = \"2\"\n",
    );
    for (name, statement) in STATEMENTS {
        source.push_str(&format!(
            "    SetLastError 5: {statement}: r = GetLastError(): out = out & \",{name}=\" & r\n"
        ));
    }
    source.push_str("    Main = \"last\" & out\nEnd Function\n");
    let vm3 = run("last-error", &source, "vm3", &[]);
    let jit = run("last-error", &source, "jit", &[]);
    assert_eq!(vm3, jit);
    let answers: std::collections::BTreeMap<_, _> = vm3
        .split(',')
        .filter_map(|field| field.split_once('='))
        .collect();
    for (name, expected) in [("add", "5"), ("abs", "5"), ("concat", "0"), ("cstr", "0")] {
        assert_eq!(answers[name], expected, "{name}: {vm3}");
    }
    for (one, other) in [("len", "lenB"), ("inStr", "inStrRev"), ("asc", "ascW")] {
        assert_eq!(answers[one], answers[other], "{one} and {other}: {vm3}");
    }
    assert_eq!(answers["lenConcat"], "0", "{vm3}");
}

#[test]
fn find_blocks_match_the_excel_capture() {
    let source = include_str!("../fixtures/portable-declare-find-blocks.bas");
    let answer = include_str!(
        "../../../../conformance/excel-measurements/portable-host-fb1/find-blocks.excel.txt"
    );
    for backend in ["vm3", "jit"] {
        assert_eq!(
            run("find-blocks", source, backend, &[]),
            answer.trim(),
            "{backend}"
        );
    }
}

#[test]
fn decl5_short_path_names_match_the_excel_capture() {
    decl5_fields_match_excel(&[
        "leadingDot",
        "plusSpace",
        "first",
        "second",
        "fourth",
        "accents",
        "lowerShort",
        "shortSmall",
        "openByShort",
        "dirByShort",
    ]);
}

#[test]
fn a_bare_drive_uses_its_current_directory_attributes() {
    let source = include_str!("../fixtures/portable-declare-drive-attributes.bas");
    for backend in ["vm3", "jit"] {
        let output = run("drive-attributes", source, backend, &[]);
        let (before, measured) = output.split_once(",fresh=").unwrap();
        // Excel's own starting directory was read-only. Compare its two
        // spellings, and compare the probe's private directory exactly.
        let first = before.strip_prefix("before=").unwrap();
        let (bare_drive, current_directory) = first.split_once(':').unwrap();
        assert_eq!(bare_drive, current_directory, "{backend}");
        assert_eq!(measured, "10:10,readonly=11:11", "{backend}: {output}");
    }
}

#[test]
fn short_path_buffer_writes_match_excel() {
    let source = include_str!("../fixtures/portable-declare-short-buffers.bas");
    let expected = include_str!(
        "../../../../conformance/excel-measurements/portable-host-fb1/short-buffers.excel.txt"
    );
    for backend in ["vm3", "jit"] {
        let output = run(
            "short-buffers",
            source,
            backend,
            &[("TMPDIR", "./Work/DnaCalc/codex-runs/vbe2/smc8/tmpG")],
        );
        assert_eq!(output, expected.trim(), "{backend}");
    }
}

#[test]
fn short_path_numbers_stay_with_existing_files() {
    let source = include_str!("../fixtures/portable-declare-short-collisions.bas");
    let expected = "1=LONGFI~1.TEX\n2=LONGFI~2.TEX\n3=LONGFI~3.TEX\n4=LONGFI~4.TEX\n\
        after 1=LONGFI~1.TEX\nafter 2=LONGFI~2.TEX\nafter 3=LONGFI~3.TEX\nafter 4=LONGFI~4.TEX";
    for backend in ["vm3", "jit"] {
        assert_eq!(
            run("short-collisions", source, backend, &[]),
            expected,
            "{backend}"
        );
    }
}

/// Excel 16.0.20625 x64 (dc-nr1p6). GetTickCount samples the thread error
/// without changing it. Read Err.LastDllError before formatting each result.
#[test]
fn string_statements_leave_the_same_last_dll_error_as_excel() {
    let rows = [
        ("", 5),
        ("b = (t = u)", 5),
        ("b = (t = t)", 5),
        ("b = (t < u)", 5),
        (r#"b = (t = "abc")"#, 5),
        ("b = (v = t)", 5),
        ("b = (v = v2)", 0),
        (r#"b = (t Like "a*")"#, 5),
        ("If t = u Then n = 1", 5),
        ("b = (StrComp(t, u) = 0)", 5),
        ("n = Len(t)", 5),
        ("w = t", 0),
        (r#"w = "abc""#, 0),
        ("v3 = t", 0),
        ("w = t & u", 0),
        ("b = (t & u = w)", 0),
        ("w = CStr(v)", 0),
        ("w = Left$(t, 2)", 0),
        (r#"n = InStr(t, "b")"#, 5),
        (
            r#"Select Case t: Case "x": n = 1: Case "abd": n = 2: End Select"#,
            0,
        ),
    ];
    let mut source = String::from(
        r#"
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal n As Long)
Private Declare PtrSafe Function GetTickCount Lib "kernel32" () As Long
Public Function Main() As String
    Dim t As String, u As String, w As String, b As Boolean, n As Long
    Dim v As Variant, v2 As Variant, v3 As Variant, r As String, k As Long, e As Long
    t = "abc": u = "abd": v = "abc": v2 = "abd"
"#,
    );
    for (statement, _) in rows {
        source.push_str(&format!(
            "    SetLastError 5\n    {statement}\n    k = GetTickCount(): e = Err.LastDllError\n    r = r & e & \",\"\n"
        ));
    }
    source.push_str("    Main = r\nEnd Function\n");
    let mut differences = Vec::new();
    for backend in ["vm3", "jit"] {
        let answers = run("last-dll-error", &source, backend, &[]);
        let mut errors = answers.split_terminator(',');
        for (statement, expected) in rows {
            let actual = errors.next().unwrap();
            if actual != expected.to_string() {
                differences.push(format!(
                    "{backend} {statement:?} gave {actual}, Excel gave {expected}"
                ));
            }
        }
        assert_eq!(errors.next(), None);
    }
    assert!(differences.is_empty(), "{differences:?}");
}

/// The JIT appends to a text in place and gives a call's variables their first values. The first
/// is a string VBA builds and the second is not, whatever the procedure ran before.
#[test]
fn strings_built_before_a_call_are_the_same_on_both_engines() {
    let source = r#"
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal n As Long)
Private Declare PtrSafe Function GetTickCount Lib "kernel32" () As Long
Private Function Ticks() As String
    If GetTickCount() = 0 Then Ticks = "0" Else Ticks = "1"
End Function
Private Function Appended(ByVal n As Long) As String
    Dim text As String, seen As String, i As Long
    For i = 1 To n
        SetLastError 5
        text = text & "a" & Ticks()
        seen = seen & Err.LastDllError
    Next
    SetLastError 5
    text = text & "b" & Ticks()
    seen = seen & Err.LastDllError
    SetLastError 5
    text = text & "c" & Ticks()
    Appended = seen & Err.LastDllError
End Function
Private Function Unbuilt() As String
    Dim text As String, seen As String
    SetLastError 5
    text = "d" & Ticks()
    seen = Err.LastDllError
    SetLastError 5
    text = Ticks()
    seen = seen & Err.LastDllError
    text = text & "e"
    SetLastError 5
    text = text & Ticks()
    Unbuilt = seen & Err.LastDllError
End Function
Public Function Main() As String
    Main = Unbuilt() & " " & Appended(0) & " " & Appended(3) & " " & Unbuilt()
End Function
"#;
    for backend in ["vm3", "jit"] {
        assert_eq!(
            run("built", source, backend, &[]),
            "555 00 00000 555",
            "{backend}"
        );
    }
}

/// The window functions that forms use for their own look, off Windows: no window is found, a
/// handle belongs to none (ERROR_INVALID_WINDOW_HANDLE, the Win32 reference), and a pixel is
/// 1/96 inch. A function that would show text to a person is still refused. Not Excel's answers:
/// there are no Win32 windows here.
#[test]
fn window_functions_find_no_window_off_windows() {
    let source = r#"
Private Type RECT
    Left As Long
    Top As Long
    Right As Long
    Bottom As Long
End Type
Private Declare PtrSafe Function FindWindow Lib "user32" Alias "FindWindowA" (ByVal c As String, ByVal n As String) As Long
Private Declare PtrSafe Function GetStyle Lib "User32.dll" Alias "GetWindowLongPtrA" (ByVal h As LongPtr, ByVal i As Long) As LongPtr
Private Declare PtrSafe Function SetStyle Lib "user32" Alias "SetWindowLongA" (ByVal h As Long, ByVal i As Long, ByVal n As Long) As Long
Private Declare PtrSafe Function GetWindowRect Lib "user32" (ByVal h As LongPtr, r As RECT) As Long
Private Declare PtrSafe Function Layer Lib "user32" Alias "SetLayeredWindowAttributes" (ByVal h As Long, ByVal k As Long, ByVal a As Byte, ByVal f As Long) As Boolean
Private Declare PtrSafe Function GetDC Lib "user32" (ByVal h As LongPtr) As LongPtr
Private Declare PtrSafe Function ReleaseDC Lib "user32" (ByVal h As LongPtr, ByVal d As LongPtr) As Long
Private Declare PtrSafe Function GetDeviceCaps Lib "gdi32" (ByVal d As LongPtr, ByVal i As LongPtr) As LongPtr
Private Declare PtrSafe Function Ask Lib "user32" Alias "MessageBoxA" (ByVal h As LongPtr, ByVal t As String, ByVal c As String, ByVal b As Long) As Long
Public Function Main() As String
    Dim r As RECT, d As LongPtr, s As String
    r.Right = 7
    s = "find=" & FindWindow("ThunderDFrame", "Form")
    s = s & ",style=" & GetStyle(0, -16) & "/" & Err.LastDllError
    s = s & ",set=" & SetStyle(5, -16, 9) & ",rect=" & GetWindowRect(3, r) & "/" & r.Right
    s = s & ",layer=" & Layer(0, 0, 128, 2)
    d = GetDC(0)
    s = s & ",dpi=" & GetDeviceCaps(d, 88) & "/" & GetDeviceCaps(d, 90) & "/" & GetDeviceCaps(d, 8)
    s = s & ",released=" & ReleaseDC(0, d) & ",other=" & GetDC(4)
    On Error Resume Next
    Ask 0, "text", "title", 0
    s = s & ",ask=" & Err.Number
    Main = s
End Function
"#;
    for backend in ["vm3", "jit"] {
        assert_eq!(
            run("windows", source, backend, &[]),
            "find=0,style=0/1400,set=0,rect=0/7,layer=False,dpi=96/96/0,released=1,other=0,ask=53",
            "{backend}"
        );
    }
}
