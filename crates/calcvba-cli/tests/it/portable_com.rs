#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::{
    fs,
    process::Command,
    sync::{Arc, Mutex},
};

/// Runs a probe on both backends here and in a browser worker, which has a C: drive of its own.
fn assert_probe(case: &str, source: &str, expected: &str) {
    assert_desktop_probe(case, source, expected);
    assert_eq!(browser_output(source).trim(), expected, "browser");
}

/// What a probe prints in a browser worker whose C: drive holds `Data\Note.txt`.
fn browser_output(source: &str) -> String {
    use calcvba_hal::{callbacks::HostCallbacks, model};
    use calcvba_symbol::manifest;

    #[derive(Default)]
    struct Page(Mutex<Vec<String>>);
    impl HostCallbacks for Page {
        fn on_msg_box(&self, _prompt: &str, style: i32) -> i32 {
            style.max(1)
        }
        fn on_input_box(&self, _prompt: &str, default: &str) -> String {
            default.to_string()
        }
        fn on_status_bar(&self, _text: &str) {}
        fn on_debug_print(&self, text: &str) {
            self.0.lock().unwrap().push(text.to_string());
        }
        fn on_local_time_serial(&self) -> Option<f64> {
            let now = std::time::UNIX_EPOCH.elapsed().unwrap();
            Some(25569.0 + now.as_secs_f64() / 86_400.0)
        }
        fn fill_secure_random(&self, bytes: &mut [u8]) -> bool {
            use std::io::Read;

            fs::File::open("/dev/urandom")
                .and_then(|mut source| source.read_exact(bytes))
                .is_ok()
        }
    }

    let manifest = manifest::SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: manifest::ProjectKind::Source,
        modules: vec![manifest::ModuleUnit {
            module_name: "Probe".into(),
            module_kind: manifest::ModuleKind::Procedural,
            attributes: manifest::ModuleAttributes::named("Probe"),
            source: source.into(),
        }],
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let (core, procedures) = calcvba_bind::bind_program_with_procedures(
        &manifest,
        &calcvba_symbol::CatalogTypeLibResolver,
    )
    .unwrap();
    let program = calcvba_ir::elaborate::elaborate(&core).unwrap();
    let entry = procedures.iter().find(|proc| proc.name == "Main").unwrap();
    let page = Arc::new(Page::default());
    let host = calcvba_hal::adapters::BrowserWorkerHost::new(
        model::HostPolicy {
            allow_interaction: true,
            windows_faithful: true,
            ui_virtualization: model::UiVirtualizationMode::HostCallback,
            ..model::HostPolicy::native()
        },
        page.clone(),
        None,
    )
    .unwrap()
    .with_files([("C:\\Data\\Note.txt".into(), Some(b"portable".to_vec()))].into())
    .unwrap();
    let mut vm = calcvba_vm3::Vm3::activate(&program, host.services()).unwrap();
    let ran = vm.invoke_function_values(calcvba_ir::FuncId(entry.index), Vec::new());
    let mut printed = std::mem::take(&mut *page.0.lock().unwrap());
    if let Err(error) = ran {
        printed.push(error.to_string());
    }
    printed.join("\n")
}

fn assert_desktop_probe(case: &str, source: &str, expected: &str) {
    let root = std::env::temp_dir().join(format!("calcvba-{case}-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let dir = root.join("Data");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("Note.txt"), "portable").unwrap();
    let path = root.join("Probe.bas");
    fs::write(&path, source).unwrap();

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
    fs::remove_dir_all(root).unwrap();
    for (backend, output) in ["vm3", "jit"].into_iter().zip(outputs) {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(stderr.trim(), expected, "{backend}");
    }
}

/// `assert_probe` for a project that references the Scripting runtime (early-bound code).
fn assert_scripting_project_probe(case: &str, source: &str, expected: &str) {
    assert_project_probe(
        case,
        ("Scripting", "420B2830-E718-11CF-893D-00A0C9054228", 1),
        source,
        expected,
    );
}

/// `assert_probe` for a project that references a type library: its name, id and major version.
fn assert_project_probe(
    case: &str,
    (library, id, major): (&str, &str, u16),
    source: &str,
    expected: &str,
) {
    let root = std::env::temp_dir().join(format!("calcvba-{case}-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let dir = root.join("Data");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("Note.txt"), "portable").unwrap();
    fs::write(root.join("Probe.bas"), source).unwrap();
    let project = root.join("Probe.basproj");
    fs::write(
        &project,
        format!(
            "<Project><PropertyGroup><ProjectName>Probe</ProjectName><OutputType>Exe</OutputType>\
             </PropertyGroup><ItemGroup><Module Include=\"Probe.bas\"/>\
             <COMReference Include=\"{library}\"><Guid>{{{id}}}</Guid>\
             <VersionMajor>{major}</VersionMajor><VersionMinor>0</VersionMinor><Lcid>0</Lcid>\
             </COMReference></ItemGroup></Project>"
        ),
    )
    .unwrap();

    let outputs = ["vm3", "jit"].map(|backend| {
        Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args(["run-project"])
            .arg(&project)
            .args([
                "--entry",
                "Probe.Main",
                "--backend",
                backend,
                "--profile",
                crate::PROFILE,
                "--portability-mode",
                "windows-faithful",
            ])
            .output()
            .unwrap()
    });
    fs::remove_dir_all(root).unwrap();
    for (backend, output) in ["vm3", "jit"].into_iter().zip(outputs) {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(stderr.trim(), expected, "{backend}");
    }
}

#[test]
fn faithful_mode_runs_early_bound_file_system_object_code() {
    // With no Scripting type library, the reference's classes and constants are the portable
    // FileSystemObject's (PORTABLE_EXECUTION.md 5.2, implemented).
    assert_scripting_project_probe(
        "fso-early",
        include_str!("../fixtures/portable-fso-early-bound.bas"),
        "early|True|Early.txt|Note.txt|2|8|-1|False",
    );
}

#[test]
fn early_bound_scripting_code_has_the_type_library_s_enums_and_default_members() {
    // The Scripting type library (scrrun.dll 6.2.26100, portable-host-shm1's Windows export):
    // its enumerations as types and qualifiers, Drive, and Path as the default member of File,
    // Folder and Drive (dc-8svfs.8).
    assert_scripting_project_probe(
        "fso-type-library",
        include_str!("../fixtures/portable-fso-type-library.bas"),
        "8|-1|2|1|-2|C:|True|C|C:\\|Note.txt|C:\\Data|C:\\Data\\Note.txt|2",
    );
}

/// MSXML, ADO and the Windows Script Host, whose classes early-bound code names through the
/// reference (dc-8svfs.8). Members and default members are the type libraries'.
const MSXML: &str = "F5078F18-C551-11D3-89B9-0000F81FE221";
const ADO: &str = "B691E011-1797-432E-907A-4D8C69339129";
const WSH: &str = "F935DC20-1CF0-11D0-ADB9-00C04FD58A0B";

#[test]
fn early_bound_msxml_code_runs_on_the_portable_document() {
    assert_project_probe(
        "msxml-early",
        ("MSXML2", MSXML, 6),
        include_str!("../fixtures/portable-msxml-early-bound.bas"),
        "7|0|element:i,comment:b,element:i,|2|c|text:a|True|<j>d</j>|True|True|False|True|13",
    );
}

#[test]
fn early_bound_ado_stream_code_runs_on_the_portable_stream() {
    assert_project_probe(
        "ado-early",
        ("ADODB", ADO, 6),
        include_str!("../fixtures/portable-ado-stream-early-bound.bas"),
        "caf\u{e9}|False|1|11|10|True",
    );
}

#[test]
fn early_bound_script_host_code_runs_on_the_portable_shell() {
    assert_project_probe(
        "wsh-early",
        ("IWshRuntimeLibrary", WSH, 1),
        include_str!("../fixtures/portable-wsh-early-bound.bas"),
        "C:\\Data|True|True|portable",
    );
}

#[test]
fn early_bound_dotnet_code_runs_on_the_portable_classes() {
    assert_project_probe(
        "mscorlib-early",
        ("mscorlib", "BED7F4EA-1A96-11D2-8F08-00A0C9A6186D", 2),
        include_str!("../fixtures/portable-mscorlib-early-bound.bas"),
        "3|az|True|True|False|13|438|16|429",
    );
}

/// The classes of a library that the engine does not serve are unavailable, as all of the
/// library is when the engine serves none of it.
#[test]
fn an_early_bound_class_the_engine_does_not_serve_is_unavailable() {
    assert_project_probe(
        "ado-unserved",
        ("ADODB", ADO, 6),
        "Sub Main()\nOn Error Resume Next\nConnect\nDebug.Print Err.Number & \"|\" & adTypeText\n\
         End Sub\nSub Connect()\nDim c As ADODB.Connection\nEnd Sub\n",
        "429|2",
    );
}

/// A variable of one of the library's types takes only an object that is one.
#[test]
fn setting_a_portable_object_to_a_variable_of_another_class_is_a_type_mismatch() {
    assert_scripting_project_probe(
        "fso-set",
        "Sub Main()\nDim fso As New Scripting.FileSystemObject, f As Scripting.File\n\
         Dim v As Variant, o As Object\nOn Error Resume Next\n\
         Set f = fso.GetFolder(\"C:\\Data\")\nv = Err.Number: Err.Clear\n\
         Set f = fso.GetFile(\"C:\\Data\\Note.txt\")\nv = v & \"|\" & Err.Number & \"|\" & f.Name\n\
         Set o = f: Set f = Nothing: Set f = o\nDebug.Print v & \"|\" & Err.Number\nEnd Sub\n",
        "13|0|Note.txt|0",
    );
}

#[test]
fn faithful_mode_uses_the_portable_regexp() {
    assert_probe(
        "regexp",
        include_str!("../fixtures/portable-regexp.bas"),
        "True|False",
    );
}

/// MSForms's DataObject (dc-8svfs.8), by the class moniker code without a reference uses and
/// through the reference. With no clipboard of the host's, one is kept for the run.
#[test]
fn data_object_is_portable_by_moniker_and_early_bound() {
    assert_probe(
        "data-object",
        include_str!("../fixtures/portable-data-object.bas"),
        "IDataAutoWrapper|caf\u{e9}|TrueFalse|False|caf\u{e9}|custom|False|-2147221404|\
         DataObject:GetText Invalid FORMATETC structure\n\0",
    );
    assert_project_probe(
        "data-object-early",
        ("MSForms", "0D452EE1-E08F-101A-852E-02608C4D0BB4", 2),
        "Sub Main()\nDim d As New MSForms.DataObject\nd.SetText \"a\"\nd.PutInClipboard\n\
         d.SetText \"b\"\nd.GetFromClipboard\nDebug.Print d.GetText\nEnd Sub\n",
        "a",
    );
}

/// The .NET Framework's hash, text and list classes (dc-8svfs.8): RFC 1321, RFC 2202, RFC 4231
/// and FIPS 180-4 test values, and the members VBA code names.
#[test]
fn dotnet_hash_text_and_list_classes_are_portable() {
    assert_probe(
        "dotnet",
        include_str!("../fixtures/portable-dotnet.bas"),
        &[
            "900150983cd24fb0d6963f7d28e17f72",
            "a9993e364706816aba3e25717850c26c9cd0d89d",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
             2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
            "750c783e6ab0b503eaa86e310a5db738",
            "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79",
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843",
            "SHA384Managed|384|cb00753f45a35e8bb5a03d699ac65007272c32ab0eded163\
             1a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7",
            "636166c3a9|True|5|-1",
            "6100|613f",
            r">1 two!\|9|StringBuilder",
            ">1|1",
            "0123|4",
            "apple,Apple,fig,pear,",
            "pear,fig,Apple,apple,|pear|apple",
            "kiwi,Apple,apple,|TrueFalse|0",
            "0|0:2|kiwi|Variant()",
            "1,2,3,3,|2-1",
            "ArrayList|True",
            "-2146233079|mscorlib|Failed to compare two elements in the array.",
            "-2146233086|mscorlib|Index was out of range. Must be non-negative and less than the \
             size of the collection.\\Parameter name: index",
        ]
        .join("\n"),
    );
}

#[test]
fn faithful_mode_parses_xml_with_independent_document_instances() {
    assert_probe(
        "xml",
        include_str!("../fixtures/portable-xml.bas"),
        "True|False|True|root|hello & world|True|False|True|root|independent",
    );
}

#[test]
fn faithful_mode_file_system_object_uses_mapped_paths() {
    assert_probe(
        "fso",
        include_str!("../fixtures/portable-fso.bas"),
        "True|True|False|False|False",
    );
}

#[test]
fn browser_report_serves_the_classes_that_need_no_files() {
    let root = std::env::temp_dir().join(format!("calcvba-browser-xml-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let path = root.join("Probe.bas");
    fs::write(
        &path,
        concat!(
            include_str!("../fixtures/portable-xml.bas"),
            "Private Sub Files()\nDebug.Print CreateObject(\"Scripting.FileSystemObject\") Is Nothing\nEnd Sub\n"
        ),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args(["check", "--portability", "--host", "browser"])
        .arg(&path)
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let findings = report["findings"].as_array().unwrap();
    for (feature, verdict) in [
        ("CreateObject", "replace"),
        ("GetObject", "replace"),
        ("CreateObject", "reject"),
    ] {
        assert!(
            findings
                .iter()
                .any(|finding| finding["feature"] == feature && finding["verdict"] == verdict),
            "{feature} {verdict}: {report}"
        );
    }
}

#[test]
fn faithful_file_system_path_helpers_use_windows_text_without_a_file() {
    assert_probe(
        "fso-path-names",
        include_str!("../fixtures/portable-fso-path-names.bas"),
        "Missing.tar.GZ|GZ|||Leaf.log",
    );
}

#[test]
fn faithful_file_system_object_builds_paths_and_copies_moves_deletes_files() {
    assert_probe(
        "fso-files",
        include_str!("../fixtures/portable-fso-files.bas"),
        "C:\\Data\\a.txt|C:\\Data\\a.txt|Missing.tar|NoExt|C:\\Data|C:\\||c:\nTrue|False|True|False|53|58",
    );
}

#[test]
fn faithful_file_system_object_creates_and_gets_folders_and_files() {
    assert_probe(
        "fso-objects",
        include_str!("../fixtures/portable-fso-objects.bas"),
        "C:\\Data\\Made|Made|True|Data|Folder|Note.txt|8|C:\\Data\\Note.txt|File|58|53|76|False",
    );
}

#[test]
fn faithful_file_system_object_lists_folder_files_and_subfolders() {
    // Files and SubFolders list in Dir's name order; DateLastModified and Attributes read as
    // FileDateTime and GetAttr do (Attributes as a Long, the FileAttribute enum).
    assert_probe(
        "fso-collections",
        include_str!("../fixtures/portable-fso-collections.bas"),
        "3|2|A.csv:C:\\Data\\A.csv,b.txt:C:\\Data\\b.txt,Note.txt:C:\\Data\\Note.txt,\
         |Alpha:Folder:0,beta:Folder:0,|Files|Folders|C:\\Data|Folder|True|7|32|3|True",
    );
}

#[test]
fn faithful_mode_file_system_object_reads_and_writes_mapped_text() {
    assert_probe(
        "fso-stream",
        include_str!("../fixtures/portable-fso-stream.bas"),
        "12|True",
    );
}

#[test]
fn faithful_mode_text_stream_reads_skips_and_counts_lines_and_columns() {
    // Read, Skip, SkipLine, WriteBlankLines, AtEndOfLine, Line and Column as the VBA language
    // reference pages describe them; edge cases are asked of Excel (shm1 RUN-ON-WINDOWS 6).
    assert_probe(
        "fso-stream-members",
        include_str!("../fixtures/portable-fso-stream-members.bas"),
        "1:1|1:4|2:1|4:1|ab:1:3|False:de|2:True|4:xyz:True",
    );
}

#[test]
fn faithful_mode_get_special_folder_answers_the_temporary_folder() {
    // TemporaryFolder is the session's TEMP; the Windows and System folders are the persona's
    // (dc-8svfs.8).
    assert_probe(
        "fso-special-folder",
        include_str!("../fixtures/portable-fso-special-folder.bas"),
        "Folder|True|True|0|0|5",
    );
}

#[test]
fn faithful_mode_file_and_folder_objects_copy_move_rename_and_delete() {
    // File.Copy/Move/Delete, Folder.Move/Delete, Name writes and Folders.Add act like the
    // FileSystemObject's CopyFile, MoveFile, DeleteFile, DeleteFolder and CreateFolder, and the
    // object follows its file (dc-8svfs.8).
    assert_probe(
        "fso-entry-methods",
        include_str!("../fixtures/portable-fso-entry-methods.bas"),
        "5|True|Three.txt:C:\\Data\\Three.txt:False|C:\\Data\\Box:True\
         |C:\\Data\\Box\\Three.txt:True|C:\\Data\\Crate:True|False:False",
    );
}

#[test]
fn faithful_mode_will_not_copy_or_move_a_file_onto_a_folder() {
    // CopyFile and MoveFile (and File.Copy/Move) take a destination without a trailing
    // separator as the file to create; "If destination is a directory, an error occurs" (VBA
    // reference). Only a trailing separator copies into the folder (dc-8svfs.8).
    assert_probe(
        "fso-file-onto-folder",
        include_str!("../fixtures/portable-fso-file-onto-folder.bas"),
        "True:False|True:True|True:True|True:False|True",
    );
}

#[test]
fn faithful_mode_file_system_object_takes_wildcards_in_the_last_component() {
    // CopyFile, MoveFile, CopyFolder, MoveFolder, DeleteFile and DeleteFolder take wildcards in
    // the source's last path component; the destination is then the folder that receives each
    // match, and a wildcard that matches nothing is an error (VBA reference; dc-8svfs.8).
    assert_probe(
        "fso-wildcards",
        include_str!("../fixtures/portable-fso-wildcards.bas"),
        "2:True:False|2|0:2|2|1|0|53|76|53",
    );
}

#[test]
fn faithful_mode_deletes_a_read_only_file_only_with_force() {
    // DeleteFile and File.Delete: "force: True if files with the read-only attribute set are to
    // be deleted; False (default) if they are not" (VBA reference; dc-8svfs.8).
    assert_probe(
        "fso-delete-read-only",
        include_str!("../fixtures/portable-fso-delete-read-only.bas"),
        "True:True|True:True|False|False",
    );
}

#[test]
fn faithful_mode_get_absolute_path_name_follows_the_reference_table() {
    // GetAbsolutePathName (dc-8svfs.8): the VBA reference's table of pathspecs against a current
    // directory, a drive-relative path taking that drive's current directory, `.` and `..`
    // resolved but not past the root, wildcards kept, and a trailing separator only on a root.
    assert_probe(
        "fso-absolute-path",
        include_str!("../fixtures/portable-fso-absolute-path.bas"),
        "C:\\Data\\Reports|C:\\Data|C:\\|C:\\Data\\Reports\\*.*\\may97\
         |C:\\Data\\Reports\\region1|C:\\Data|C:\\Data\\y",
    );
}

#[test]
fn faithful_mode_folder_size_root_and_file_times() {
    // Folder.Size ("the size, in bytes, of all files and subfolders contained in the folder"),
    // IsRootFolder, DateCreated and DateLastAccessed (VBA reference; dc-8svfs.8).
    assert_probe(
        "fso-entry-details",
        include_str!("../fixtures/portable-fso-entry-details.bas"),
        "8:Long|False:True:True|Date:Date:Date:True:True",
    );
}

#[test]
fn faithful_mode_file_opens_as_a_text_stream() {
    // File.OpenAsTextStream is OpenTextFile on the file's path (VBA reference example; reading
    // by default, ASCII when the format is omitted; dc-8svfs.8).
    assert_probe(
        "fso-open-as-text-stream",
        include_str!("../fixtures/portable-fso-open-as-text-stream.bas"),
        "Hello World|Hello World!|TextStream",
    );
}

#[test]
fn faithful_mode_copies_and_moves_folders() {
    // CopyFolder, MoveFolder and Folder.Copy (dc-8svfs.8), as the VBA language reference
    // describes them: a destination ending in a separator receives the folder by name; one
    // without names the copy, and an existing folder of that name receives the contents;
    // Overwrite False stops at an existing file (58); moving onto an existing folder fails; a
    // copy into the source's own subfolder is refused.
    assert_probe(
        "fso-copy-folder",
        include_str!("../fixtures/portable-fso-copy-folder.bas"),
        "True|True|True|58|True|False:True|True|58:True|True:False",
    );
}

#[test]
fn portable_array_list_ranges_update_the_source_and_invalidate_other_views() {
    assert_probe(
        "array-list-range",
        r#"Option Explicit
Public Sub Main()
    Dim root As Object, view As Object, child As Object, sibling As Object
    Set root = CreateObject("System.Collections.ArrayList")
    root.Add 10
    root.Add 20
    root.Add 30
    root.Add 40
    Set sibling = root.GetRange(0, 1)
    Set view = root.GetRange(1, 2)
    Set child = view.GetRange(1, 1)
    child.Item(0) = 77
    child.Add 88

    Dim item As Variant, total As Long
    For Each item In view
        total = total + item
    Next
    Debug.Print root.Count & "|" & view.Count & "|" & child.Count & "|" & root.Item(2) & "|" & root.Item(3) & "|" & total

    Dim count As Long
    On Error Resume Next
    count = sibling.Count
    Debug.Print CStr(Err.Number)
    Err.Clear
    root.Item(0) = 11
    count = child.Count
    Debug.Print CStr(Err.Number)
End Sub
"#,
        "5|3|2|77|88|185\n-2146233079\n-2146233079",
    );
}

#[test]
fn portable_array_list_refuses_an_argument_that_is_no_number_as_dotnet_does() {
    // Excel 16.0.20625, ExcelQuestions3 NetArguments.
    assert_probe(
        "array-list-arguments",
        r#"Option Explicit
Public Sub Main()
    Dim o As Object, v As Variant, r
    On Error Resume Next
    Set o = CreateObject("System.Collections.ArrayList")
    o.Add "a": o.Add "b"
    o.RemoveAt "two": Debug.Print CStr(Err.Number): Err.Clear
    Set v = o: v.RemoveAt "two": Debug.Print CStr(Err.Number): Err.Clear
    r = CallByName(o, "RemoveAt", VbMethod, "two"): Debug.Print CStr(Err.Number): Err.Clear
    o.RemoveAt "1": Debug.Print o.Count & " " & Err.Number: Err.Clear
    o.RemoveAt Null: Debug.Print CStr(Err.Number): Err.Clear
    o.RemoveAt 1E+20: Debug.Print CStr(Err.Number): Err.Clear
    r = o.GetRange("x", 1): Debug.Print CStr(Err.Number)
End Sub
"#,
        "430\n430\n430\n1 0\n430\n6\n430",
    );
}

#[test]
fn faithful_mode_adodb_stream_saves_utf8_and_reads_binary() {
    assert_probe(
        "ado-stream",
        include_str!("../fixtures/portable-adodb-stream.bas"),
        "0|8\n239|187|191\nTrue",
    );
}

#[test]
fn faithful_mode_adodb_stream_copies_text_to_binary_and_skips_lines() {
    // ADO API reference: Mode is adModeUnknown (0) for an in-memory stream and read/write while
    // closed; CopyTo copies from the source's position, and a text stream can be copied into a
    // binary one, leaving the destination's Position after the last byte copied (the
    // UTF-8-without-BOM idiom); Flush has nothing to flush for an in-memory stream;
    // LineSeparator defaults to adCRLF (-1); SkipLine skips up to and including the next
    // separator and stays at EOS. ReadText with nothing left returns an empty string, where the
    // reference says Null (Excel, portable-host-shm1 adocopy; dc-8svfs.8).
    assert_probe(
        "ado-stream-copy",
        include_str!("../fixtures/portable-adodb-stream-copy.bas"),
        // `Debug.Print text.Mode` prints the number as " 0 "; the probe trims the output.
        "0 \n3|-1\n5|5\n5|99|195|169\n10|two\nTrue|False",
    );
}

#[test]
fn faithful_mode_adodb_stream_charsets_lines_and_errors() {
    // The errors' numbers, source and text are Excel's (ww27 for 3219, 3004 and 3704); 3002 is
    // the ADO reference's, as are the line separator that adWriteLine writes and the charsets
    // of the Windows code pages (dc-8svfs.8).
    assert_probe(
        "ado-stream-charsets",
        include_str!("../fixtures/portable-adodb-stream-charsets.bas"),
        "iso-8859-1:636166E9:True\nWindows-1252:8031:True\nus-ascii:63616665:False\n\
         shift_jis:93FA61:True\n8\none|t|5\n\
         type:3219:ADODB.Stream:Operation is not allowed in this context.\n\
         save:3004:ADODB.Stream:Write to file failed.\n\
         load:3002:ADODB.Stream:File could not be opened.\n\
         close:3704:ADODB.Stream:Operation is not allowed when the object is closed.\n3001",
    );
}

#[test]
fn faithful_mode_adodb_stream_advances_past_the_original_bytes() {
    // Excel 16.0.20625: the bad GB2312 trail is read separately, and the valid one
    // is part of U+4E02. ReadText and CopyTo advance by the same number of bytes.
    assert_probe(
        "ado-stream-partial",
        include_str!("../fixtures/portable-adodb-stream-partial.bas"),
        "3F|1\n21|2\n41|3\n42|4\n3F|1\n21|2\n41|3\n42|4\n\
         4E02|2\n41|3\n42|4\n|4\n4E02|2\n41|3\n42|4\n|4",
    );
}

#[test]
fn faithful_mode_wscript_network_answers_the_session_identity() {
    // WSH reference: WshNetwork's UserName, ComputerName and UserDomain name the user, the
    // computer and the user's domain: the session's USERNAME, COMPUTERNAME and USERDOMAIN, as
    // Environ and the GetUserNameW/GetComputerNameW shims answer them. Mapping drives and
    // printers is refused (dc-8svfs.8).
    assert_desktop_probe(
        "wscript-network",
        include_str!("../fixtures/portable-wscript-network.bas"),
        "True|True|True|True\nTrue",
    );
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "macos-headless prints no message boxes")]
fn faithful_mode_wscript_shell_uses_session_directory_and_environment() {
    assert_desktop_probe(
        "wscript-environment",
        include_str!("../fixtures/portable-wscript-shell.bas"),
        "True|True\nTrue\nTrue|True|0|True\n\
         [calcvba-hal] msg_box prompt=finished style=68 answer=6\n\
         [calcvba-hal] msg_box prompt=finished style=1 answer=1\n6|1\nFalse\nTrue\nTrue",
    );
    assert_eq!(
        browser_output(include_str!("../fixtures/portable-wscript-shell.bas")),
        "True|True\nTrue\nTrue|True|0|True\n68|1\nFalse\nTrue\nTrue",
    );
}

#[test]
fn portable_dom_selects_the_first_matching_element() {
    assert_probe(
        "xml-path",
        include_str!("../fixtures/portable-xml-path.bas"),
        "item|first|first|True|True",
    );
}

#[test]
fn portable_dom_selects_node_lists_and_reads_attributes() {
    // MSXML reference: selectNodes returns every match ("if no nodes are selected, returns an
    // empty collection"); IXMLDOMNodeList.item is zero-based and "returns Null if the index is
    // out of range"; getAttribute "returns Null if the named attribute does not have a
    // specified value". Attribute steps and [@a], [@a='v'] predicates (dc-8svfs.8).
    assert_probe(
        "xml-select-nodes",
        include_str!("../fixtures/portable-xml-select-nodes.bas"),
        "3:first:c:True:a:b:c|True:String|2:second|a:2|0:3|4:2",
    );
}

#[test]
fn portable_dom_queries_namespaces_moves_nodes_and_saves() {
    // XPath 1.0 and XML namespaces as their recommendations have them, the members and default
    // members of MSXML's type library, and from Excel (portable-host-shm1 xml1 and xml3) that
    // XSLPattern counts from 0, that a node moves between documents and keeps its document
    // alive, and that an error's text ends in CR LF (dc-8svfs.8).
    assert_probe(
        "dom",
        include_str!("../fixtures/portable-dom.bas"),
        "0|a=1;p:a=2;|u\np|a|<p:a xmlns:p=\"v\">2</p:a>\n\
         <r xmlns=\"u\" xmlns:p=\"v\"><a>1</a><p:a>2</p:a><b xmlns=\"\"/><c/></r>\n\
         i=y;i=z;|i=y;|i=x;i=z;|i=x;i=z;|i=y;|k=2;|#text=y;#text=z;|r=xyz;j=z;\n1|y|1\n\
         i=x;i=z;i=y;i=x;i=y;|i=x;\ny|z|True\nb1|DOMDocument\ntop|top\n\
         <old><kid/></old>|True|<new/>\n<new><old><kid/></old></new>|True\n\
         <old><kid/></old>\n<new/>\nTrue|True|True\n2|two\n25|old|2\n\
         -2147467259|True\nFalse|True|-1072896762",
    );
}

#[test]
fn portable_dom_loads_a_file() {
    // DOMDocument.load: "Returns True if the load succeeded; False if the load failed", and a
    // failed load "sets the documentElement property of the DOMDocument to Null" (MSXML
    // reference). The file's UTF-8 byte order mark and declaration are honoured (dc-8svfs.8).
    assert_probe(
        "xml-load",
        include_str!("../fixtures/portable-xml-load.bas"),
        "True:cfg:True|False:True",
    );
}

#[test]
fn portable_dom_walks_the_node_tree() {
    // MSXML reference: childNodes, firstChild, lastChild, nextSibling, previousSibling and
    // parentNode ("Attribute, Document ... nodes return Null"; a root element's parent is the
    // document); nodeType 1/2/3/8/9 with nodeName "#text", "#comment", "#document"; nodeValue
    // Null for elements and the document; "If there are no children, this property returns an
    // empty node list"; attributes as an IXMLDOMNamedNodeMap; getElementsByTagName("*") for
    // every element; with preserveWhiteSpace False (the default) white space alone between
    // elements is stripped (dc-8svfs.8).
    assert_probe(
        "xml-tree",
        include_str!("../fixtures/portable-xml-tree.bas"),
        "3:True:a:b|8:#comment:note:IXMLDOMComment|3:#text:two:two:IXMLDOMText|True:1:True:c:three\
|True:True:True:True|9:#document:1:True:True|2:y:2:1:True:2:IXMLDOMNamedNodeMap|4:1:one\
|0:True:False|True:3:1",
    );
}

#[test]
fn portable_dom_parse_error_is_clear_after_a_good_load() {
    // MSXML reference: parseError always gives an IXMLDOMParseError object, and the
    // reference's examples treat `errorCode <> 0` as a failed load. After a good load (or
    // none) it reads 0 with an empty reason, no position and, with no file, no url
    // (dc-8svfs.8).
    assert_probe(
        "xml-parse-error",
        include_str!("../fixtures/portable-xml-parse-error.bas"),
        "0:[]|True:0:[]:0:0:0:[]:[]|False",
    );
}

#[test]
fn faithful_file_system_object_matches_excel_ww33_fso1() {
    // Excel 16.0.20625 (ww33, portable-host-ww33/fso1.bas): BuildPath joins with one separator
    // and keeps a path alone for an empty name; GetBaseName and GetParentFolderName read past a
    // trailing separator; CopyFile onto itself leaves the file; DeleteFile of a folder does
    // nothing; File and Folder paths and names come back in the disk's case; errors carry VBA's
    // descriptions. The probe's scratch folder is made under the mapped C: root.
    let answers = include_str!(
        "../../../../conformance/excel-measurements/portable-host-ww33/excel-answers.tsv"
    );
    let expected = answers
        .lines()
        .find_map(|line| line.strip_prefix("fso1\tcompile=ok\t"))
        .unwrap();
    let source =
        include_str!("../../../../conformance/excel-measurements/portable-host-ww33/fso1.bas")
            .replace(
                "Public Function Main() As String",
                "Public Function Probe() As String",
            )
            .replace("    Main = out", "    Probe = out");
    for backend in ["vm3", "jit"] {
        let root = std::env::temp_dir().join(format!(
            "calcvba-ww33-fso1-{backend}-{}",
            std::process::id()
        ));
        fs::create_dir_all(root.join("Work/DnaCalc/codex-runs/ww33/scratch/fso")).unwrap();
        let path = root.join("Probe.bas");
        fs::write(
            &path,
            format!("{source}\r\nPublic Sub Main()\r\n    Debug.Print Probe()\r\nEnd Sub\r\n"),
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
            ])
            .arg(&path)
            .current_dir(&root)
            .output()
            .unwrap();
        fs::remove_dir_all(&root).unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(stderr.trim_end(), expected, "{backend}");
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn native_dom_load_reads_an_absolute_file_url() {
    // RFC 8089 file URLs: "file:///tmp/x.xml" and "file://localhost/tmp/x.xml" name the
    // absolute path /tmp/x.xml, with %20 an escaped space. A same-named file below the current
    // directory is not the one named (cvr1 review finding 11, dc-bkkka).
    let root = std::env::temp_dir().join(format!("calcvba-xml-url-{}", std::process::id()));
    let cwd = root.join("cwd");
    let decoy = cwd.join(root.strip_prefix("/").unwrap());
    fs::create_dir_all(&decoy).unwrap();
    for (folder, element) in [(&root, "real"), (&decoy, "decoy")] {
        fs::write(folder.join("data.xml"), format!("<{element}/>")).unwrap();
        fs::write(folder.join("a b.xml"), format!("<{element}2/>")).unwrap();
    }
    let folder = root.to_str().unwrap();
    let source = format!(
        "Public Sub Main()\r\n\
         Dim d As Object\r\n\
         Set d = CreateObject(\"MSXML2.DOMDocument.6.0\")\r\n\
         d.async = False\r\n\
         Debug.Print d.Load(\"file://{folder}/data.xml\") & \" \" & d.documentElement.nodeName\r\n\
         Debug.Print d.Load(\"file://localhost{folder}/data.xml\") & \" \" & d.documentElement.nodeName\r\n\
         Debug.Print d.Load(\"file://{folder}/a%20b.xml\") & \" \" & d.documentElement.nodeName\r\n\
         End Sub\r\n"
    );
    let path = root.join("Probe.bas");
    fs::write(&path, source).unwrap();
    let outputs = ["vm3", "jit"].map(|backend| {
        Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args(["run", "--backend", backend, "--profile", crate::PROFILE])
            .arg(&path)
            .current_dir(&cwd)
            .output()
            .unwrap()
    });
    fs::remove_dir_all(&root).unwrap();
    for (backend, output) in ["vm3", "jit"].into_iter().zip(outputs) {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.trim_end(),
            "True real\nTrue real\nTrue real2",
            "{backend}"
        );
    }
}

#[test]
fn faithful_delete_folder_keeps_a_read_only_folder_without_force() {
    // VBA reference, DeleteFolder: "force: True if folders with the read-only attribute set
    // are to be deleted; False (default) if they are not"; Folder.Delete has the same force.
    // Force also deletes a read-only subfolder with files in it (cvr1 review finding 6,
    // dc-bkkka; Excel's error number is in portable_com_excel's fsoargs).
    assert_probe(
        "fso-delete-read-only-folder",
        include_str!("../fixtures/portable-fso-delete-read-only-folder.bas"),
        "True|True|True|True|True|True|True\n0|False|0|False|0|False",
    );
}

#[test]
#[cfg(unix)]
fn faithful_folder_copies_and_wildcards_stay_inside_the_mapped_drive() {
    // A link below C: to a folder or file outside it is not followed by CopyFolder (source or
    // destination tree) or reached through a wildcard match; a link cycle is not copied
    // without end. Nothing outside the mapped drive is read or written (cvr1 review finding
    // 1, dc-bkkka).
    use std::os::unix::fs::symlink;
    let base = std::env::temp_dir().join(format!("calcvba-fso-links-{}", std::process::id()));
    let root = base.join("root");
    let outside = base.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.txt"), "secret").unwrap();
    for folder in ["Src", "Src2/Out", "Dst2", "Files", "Loop"] {
        fs::create_dir_all(root.join("Data").join(folder)).unwrap();
    }
    fs::write(root.join("Data/Src/a.txt"), "a").unwrap();
    symlink(&outside, root.join("Data/Src/Out")).unwrap();
    fs::write(root.join("Data/Src2/Out/b.txt"), "b").unwrap();
    symlink(&outside, root.join("Data/Dst2/Out")).unwrap();
    fs::write(root.join("Data/Files/a.txt"), "a").unwrap();
    symlink(outside.join("secret.txt"), root.join("Data/Files/leak.txt")).unwrap();
    symlink(root.join("Data/Loop"), root.join("Data/Loop/Self")).unwrap();
    let source = "Public Sub Main()\r\n\
        Dim fso As Object, out As String\r\n\
        Set fso = CreateObject(\"Scripting.FileSystemObject\")\r\n\
        On Error Resume Next\r\n\
        fso.CopyFolder \"C:\\Data\\Src\", \"C:\\Data\\Dst\"\r\n\
        out = (Err.Number <> 0) & \"|\" & fso.FileExists(\"C:\\Data\\Dst\\Out\\secret.txt\")\r\n\
        Err.Clear\r\n\
        fso.CopyFolder \"C:\\Data\\Src2\", \"C:\\Data\\Dst2\"\r\n\
        out = out & \"|\" & (Err.Number <> 0)\r\n\
        Err.Clear\r\n\
        fso.CreateFolder \"C:\\Data\\Got\"\r\n\
        fso.CopyFile \"C:\\Data\\Files\\*.txt\", \"C:\\Data\\Got\\\"\r\n\
        out = out & \"|\" & (Err.Number <> 0) & \"|\" & fso.FileExists(\"C:\\Data\\Got\\leak.txt\")\r\n\
        Err.Clear\r\n\
        fso.CopyFolder \"C:\\Data\\Loop\", \"C:\\Data\\LoopCopy\"\r\n\
        Debug.Print out & \"|\" & (Err.Number <> 0)\r\n\
        End Sub\r\n";
    let path = root.join("Probe.bas");
    fs::write(&path, source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args(["run", "--profile", crate::PROFILE])
        .args(["--portability-mode", "windows-faithful"])
        .arg(&path)
        .output()
        .unwrap();
    let written = fs::read_dir(&outside).unwrap().count();
    let deep = root.join("Data/LoopCopy/Self/Self/Self").exists();
    fs::remove_dir_all(&base).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert_eq!(stderr.trim_end(), "True|False|True|True|False|True");
    assert_eq!(written, 1, "nothing written outside the mapped drive");
    assert!(!deep, "the link cycle was copied");
}

/// `run` gives a program its own streams. A host that did not offer them, such as a page or an
/// editor's service, answers as Microsoft's class does without a console.
#[test]
fn standard_streams_belong_to_programs_with_a_command_line() {
    let source = "Attribute VB_Name = \"Probe\"\nSub Main()\nOn Error Resume Next\n\
         CreateObject(\"Scripting.FileSystemObject\").GetStandardStream(1).Write \"out\"\n\
         Debug.Print Hex$(Err.Number)\nEnd Sub\n";
    assert_eq!(browser_output(source).trim(), "80070006");
    let path = std::env::temp_dir().join(format!("calcvba-streams-{}.bas", std::process::id()));
    fs::write(&path, source).unwrap();
    for backend in ["vm3", "jit"] {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args(["run", path.to_str().unwrap(), "--backend", backend])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), "out", "{backend}");
    }
    fs::remove_file(path).unwrap();
}

/// The streams are UTF-8 with the line ends every TextStream writes. A last line without an end
/// counts, reading on is error 62 and reading from an output is 54.
#[test]
fn standard_input_is_read_as_it_comes() {
    use std::io::Write;

    let source = r#"Attribute VB_Name = "Probe"
Sub Main()
    Dim fso As Object, source As Object, target As Object
    Set fso = CreateObject("Scripting.FileSystemObject")
    Set source = fso.GetStandardStream(0)
    Set target = fso.GetStandardStream(1)
    target.Write source.Read(2) & "|"
    target.WriteLine source.ReadLine & "|" & source.Line
    Do Until source.AtEndOfStream
        target.WriteLine "[" & source.ReadLine & "]"
    Loop
    fso.GetStandardStream(2).Write "to error" & vbLf
    On Error Resume Next
    source.ReadLine
    target.Write Err.Number & "|"
    Err.Clear
    target.ReadLine
    target.Write Err.Number & "|" & target.Line
End Sub
"#;
    let path = std::env::temp_dir().join(format!("calcvba-stdin-{}.bas", std::process::id()));
    fs::write(&path, source).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args(["run", path.to_str().unwrap()])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input
        .write_all("first\r\nZoë €\n\nlast".as_bytes())
        .unwrap();
    drop(input);
    let result = child.wait_with_output().unwrap();
    fs::remove_file(path).unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "fi|rst|2\r\n[Zoë €]\r\n[]\r\n[last]\r\n62|54|5"
    );
    assert_eq!(String::from_utf8_lossy(&result.stderr), "to error\n");
}
