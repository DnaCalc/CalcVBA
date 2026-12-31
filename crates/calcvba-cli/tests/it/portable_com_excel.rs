//! The portable COM classes against Excel's answers to the same probes: each probe in
//! `conformance/excel-measurements/portable-host-shm1` runs off Windows on both engines and
//! every field of its line must read as Excel's does (`excel-answers.json`, dc-8svfs.8).
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::{fs, process::Command};

/// One field of a probe's answer: its label and the whole `label=value` text.
fn fields(answer: &str) -> Vec<(String, String)> {
    let label = |text: &str| {
        let end = text.find(['=', ':', ',']).unwrap_or(text.len());
        let name = &text[..end];
        (text[end..].starts_with('=') && name.chars().all(|c| c.is_ascii_alphanumeric()))
            .then(|| name.to_owned())
    };
    let mut found: Vec<(String, String)> = Vec::new();
    for part in answer.split(['|', '\n']) {
        for (index, piece) in part.split(',').enumerate() {
            match label(piece) {
                Some(name) => found.push((name, piece.to_owned())),
                // A comma inside the last field's value.
                None if index > 0 => {
                    let (_, value) = found.last_mut().unwrap();
                    value.push(',');
                    value.push_str(piece);
                }
                None => found.push((piece.to_owned(), piece.to_owned())),
            }
        }
    }
    found
}

/// Runs the probe `case` with C: and its Temp folder in a scratch folder, and compares it with
/// Excel field by field. `own` names the fields that read the PC rather than the class.
fn assert_matches_excel(case: &str, own: &[&str]) {
    let folder = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../conformance/excel-measurements/portable-host-shm1"
    );
    let answers = fs::read_to_string(format!("{folder}/excel-answers.json")).unwrap();
    let answers: serde_json::Value = serde_json::from_str(&answers).unwrap();
    let expected = answers["answers"][case]
        .as_str()
        .unwrap_or_else(|| panic!("no Excel answer for {case}"))
        .replace("%TEMP%", "C:\\Temp")
        // Debug.Print writes a line feed here for a carriage return and a line feed.
        .replace("\r\n", "\n");
    // The probes are Windows-1252 text.
    let source: String = fs::read(format!("{folder}/{case}.bas"))
        .map(|bytes| match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(error) => error.into_bytes().into_iter().map(char::from).collect(),
        })
        .unwrap();
    let source = if source.contains("Sub Main()") {
        source
    } else {
        source
            .replace("Public Function Main()", "Public Function Probe()")
            .replace("    Main = ", "    Probe = ")
            + "\r\nPublic Sub Main()\r\n    Debug.Print Probe()\r\nEnd Sub\r\n"
    };
    for backend in ["vm3", "jit"] {
        let root = std::env::temp_dir().join(format!(
            "calcvba-excel-{case}-{backend}-{}",
            std::process::id()
        ));
        fs::create_dir_all(root.join("Temp")).unwrap();
        // The file Environ("ComSpec") names.
        fs::create_dir_all(root.join("Windows/System32")).unwrap();
        fs::write(root.join("Windows/System32/cmd.exe"), "").unwrap();
        let path = root.join("Probe.bas");
        fs::write(&path, &source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args(["run", "--backend", backend, "--profile", crate::PROFILE])
            .args(["--portability-mode", "windows-faithful"])
            .arg(&path)
            .current_dir(&root)
            .output()
            .unwrap();
        fs::remove_dir_all(&root).unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{case} {backend}: {stderr}");
        let (ours, excel) = (fields(stderr.trim_end()), fields(&expected));
        let names = |list: &[(String, String)]| -> Vec<String> {
            list.iter().map(|(name, _)| name.clone()).collect()
        };
        assert_eq!(
            names(&ours),
            names(&excel),
            "{case} {backend}: {stderr}\nExcel: {expected}"
        );
        let different: Vec<String> = ours
            .iter()
            .zip(&excel)
            .filter(|((name, ours), (_, excel))| ours != excel && !own.contains(&name.as_str()))
            .map(|((_, ours), (_, excel))| format!("Excel {excel}\n ours {ours}"))
            .collect();
        assert!(
            different.is_empty(),
            "{case} {backend}: {} of {} fields differ\n{}",
            different.len(),
            excel.len(),
            different.join("\n")
        );
    }
}

#[test]
fn text_stream_matches_excel() {
    assert_matches_excel("tstream", &[]);
}

#[test]
fn folder_collections_match_excel() {
    // `modified` ends in the time of day.
    assert_matches_excel("fso2", &["modified"]);
}

#[test]
fn file_and_folder_objects_match_excel() {
    assert_matches_excel("fso3", &[]);
}

#[test]
fn folder_copies_wildcards_and_paths_match_excel() {
    // `dateCreated` asks whether a date of whole seconds survives a multiplication and a division
    // by 86400, which depends on the time of day.
    assert_matches_excel("fso4", &["dateCreated"]);
}

#[test]
fn drives_match_excel() {
    // `temp` is five random names.
    assert_matches_excel("fso5", &["temp"]);
}

#[test]
fn file_system_argument_names_match_excel() {
    assert_matches_excel("fsoargs", &[]);
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "macOS gives no computer name yet")]
fn windows_script_host_classes_match_excel() {
    // `guidTailCodes` starts with the code of the GUID's last digit.
    assert_matches_excel("wshnet", &["guidTailCodes"]);
}

#[test]
fn ado_stream_matches_excel() {
    assert_matches_excel("adocopy", &[]);
}

#[test]
fn xml_queries_match_excel() {
    assert_matches_excel("xml1", &[]);
}

#[test]
fn xml_node_tree_matches_excel() {
    assert_matches_excel("xml2", &[]);
}

#[test]
fn xml_writing_matches_excel() {
    assert_matches_excel("xml3", &[]);
}

#[test]
fn xml_parse_errors_match_excel() {
    assert_matches_excel("xmlerr", &[]);
}

/// Runs the probe `case` of `portable-host-cpa1` off Windows on both engines and compares every
/// line with Excel's. `own` names the lines that read the PC rather than the class.
fn assert_lines_match_excel(case: &str, own: &[&str]) {
    assert_probe_matches_excel(case, &[], own, None);
}

/// A type library a probe's project refers to: its name, LIBID and major version.
type Reference = (&'static str, &'static str, u32);

/// As [`assert_lines_match_excel`], with each of `edits` (from, to) made to the source first (a
/// probe that also uses Excel's objects does not compile without them), in a project with
/// `reference` when there is one.
fn assert_probe_matches_excel(
    case: &str,
    edits: &[(&str, &str)],
    own: &[&str],
    reference: Option<Reference>,
) {
    let folder = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../conformance/excel-measurements/portable-host-cpa1"
    );
    let answers = fs::read_to_string(format!("{folder}/excel-answers.json")).unwrap();
    let answers: serde_json::Value = serde_json::from_str(&answers).unwrap();
    let excel: Vec<&str> = answers["answers"][case]
        .as_array()
        .unwrap_or_else(|| panic!("no Excel answer for {case}"))
        .iter()
        .map(|line| line.as_str().unwrap())
        .collect();
    let mut source = fs::read_to_string(format!("{folder}/{case}.bas")).unwrap()
        + "\nPublic Sub Main()\n    Debug.Print Run()\nEnd Sub\n";
    for (from, to) in edits {
        source = source.replace(from, to);
    }
    for backend in ["vm3", "jit"] {
        let root = std::env::temp_dir().join(format!(
            "calcvba-excel-{case}-{backend}-{}",
            std::process::id()
        ));
        fs::create_dir_all(root.join("Scratch")).unwrap();
        let path = root.join("Probe.bas");
        let mut command = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"));
        if let Some((name, libid, major)) = reference {
            fs::write(&path, format!("Attribute VB_Name = \"Probe\"\n{source}")).unwrap();
            let project = format!(
                "<Project><PropertyGroup><OutputType>Exe</OutputType>\
                 <ProjectName>VBAProject</ProjectName></PropertyGroup><ItemGroup>\
                 <Module Include=\"Probe.bas\"/><COMReference Include=\"{name}\">\
                 <Guid>{{{libid}}}</Guid><VersionMajor>{major}</VersionMajor>\
                 <VersionMinor>0</VersionMinor><Lcid>0</Lcid></COMReference></ItemGroup></Project>"
            );
            fs::write(root.join("Probe.basproj"), project).unwrap();
            command
                .args(["run-project", "--entry", "Probe.Main"])
                .arg(root.join("Probe.basproj"));
        } else {
            fs::write(&path, &source).unwrap();
            command.arg("run").arg(&path);
        }
        let output = command
            .args(["--backend", backend, "--profile", crate::PROFILE])
            .args(["--portability-mode", "windows-faithful"])
            // The answers have the dates of the United States.
            .env("CALCVBA_LOCALE", "en-US")
            .current_dir(&root)
            .output()
            .unwrap();
        fs::remove_dir_all(&root).unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{case} {backend}: {stderr}");
        // The host shows a message box as a line of its own.
        let ours = stderr.trim_end().lines();
        let ours: Vec<&str> = ours
            .filter(|line| !line.starts_with("[calcvba-hal]"))
            .collect();
        assert_eq!(ours.len(), excel.len(), "{case} {backend}: {stderr}");
        let different: Vec<String> = ours
            .iter()
            .zip(&excel)
            .filter(|(ours, excel)| {
                ours != excel && !own.iter().any(|label| excel.starts_with(label))
            })
            .map(|(ours, excel)| format!("Excel {excel}\n ours {ours}"))
            .collect();
        assert!(
            different.is_empty(),
            "{case} {backend}: {} of {} lines differ\n{}",
            different.len(),
            excel.len(),
            different.join("\n")
        );
    }
}

#[test]
fn type_of_nothing_matches_excel() {
    assert_lines_match_excel("d10", &[]);
}

#[test]
fn text_stream_edges_match_excel() {
    assert_lines_match_excel("c1", &[]);
}

#[test]
fn file_system_edges_match_excel() {
    assert_probe_matches_excel(
        "c2",
        &[
            (" As Range", " As Object"),
            ("ThisWorkbook.Worksheets(1)", "c"),
        ],
        &["fso.FileExists(Range)", "fso.FileExists(two-cell Range)"],
        None,
    );
}

#[test]
fn byte_array_text_matches_excel() {
    assert_lines_match_excel("c7d", &[]);
}

#[test]
fn ado_stream_edges_match_excel() {
    assert_lines_match_excel("c4", &[]);
}

#[test]
fn xml_parse_error_kinds_match_excel() {
    assert_lines_match_excel("c6a", &[]);
}

#[test]
fn xml_documents_match_excel() {
    assert_lines_match_excel("c6b", &[]);
}

#[test]
fn dotnet_classes_match_excel() {
    assert_lines_match_excel("c8", &[]);
}

#[test]
fn dotnet_results_match_excel() {
    assert_lines_match_excel("c8b", &[]);
}

#[test]
fn data_object_and_shell_match_excel() {
    // No program runs off Windows, missing or not.
    assert_lines_match_excel("d9", &["Run nosuchprogram_calcvba.exe"]);
}

#[test]
fn early_bound_classes_match_excel() {
    const MSXML: &str = "F5078F18-C551-11D3-89B9-0000F81FE221";
    const ADODB: Reference = ("ADODB", "B691E011-1797-432E-907A-4D8C69339129", 6);
    for (case, reference) in [
        ("c7b-xml", ("MSXML2", MSXML, 6)),
        ("c7b-xml-noresume", ("MSXML2", MSXML, 6)),
        ("c7b-xml30", ("MSXML2", MSXML, 3)),
        (
            "c7b-scr",
            ("Scripting", "420B2830-E718-11CF-893D-00A0C9054228", 1),
        ),
        ("c7c-ado-nonsense", ADODB),
        ("c7c-ado-ok", ADODB),
        (
            "d7e1",
            ("mscorlib", "BED7F4EA-1A96-11D2-8F08-00A0C9A6186D", 2),
        ),
    ] {
        assert_probe_matches_excel(case, &[], &[], Some(reference));
    }
}
