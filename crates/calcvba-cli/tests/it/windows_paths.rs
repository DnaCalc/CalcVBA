#![cfg(any(target_os = "linux", target_os = "macos"))]
use std::{fs, process::Command};

#[test]
fn windows_paths_resolve_per_project_and_preserve_disk_case() {
    let root = std::env::temp_dir().join(format!("calcvba-paths-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let data = root.join("Data");
    fs::create_dir(&data).unwrap();
    fs::write(data.join("Notes.txt"), b"notes").unwrap();
    let source = root.join("entry.bas");
    fs::write(
        &source,
        r#"
Sub Main()
Dim size As Long, folder As String, listing As String, missing As Long
size = FileLen("c:\DATA\notes.TXT")
ChDir "C:\dAta"
folder = CurDir$
listing = Dir$("*.TXT")
On Error Resume Next
ChDrive "Q:"
missing = Err.Number
Err.Clear
ChDrive "1"
Debug.Print size, folder, listing, missing, Err.Number
End Sub
"#,
    )
    .unwrap();
    let outputs = ["vm3", "jit"].map(|backend| run_mapped_path_probe(&source, backend));
    fs::remove_dir_all(root).unwrap();
    for output in outputs {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert_eq!(
            stderr.split_whitespace().collect::<Vec<_>>(),
            ["5", "C:\\dAta", "Notes.txt", "68", "5"]
        );
    }
}

#[test]
fn mapped_paths_match_directory_suffix_rules() {
    let root = std::env::temp_dir().join(format!("calcvba-path-suffix-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let source = r#"
Sub Main()
    MkDir "C:\dot."
    Debug.Print Dir$("C:\dot", vbDirectory)
    MkDir "C:\sub"
    ChDir "C:\sub "
    Debug.Print Right$(CurDir$, 4)
    On Error Resume Next
    Dim stamp As Date, size As Long
    stamp = FileDateTime(PathName:="C:\sub\")
    Debug.Print Err.Number
    Err.Clear
    ChDir ""
    Debug.Print Err.Number
    Err.Clear
    MkDir "C:\a<b"
    Debug.Print Err.Number
    Err.Clear
    MkDir "C:\a?b"
    Debug.Print Err.Number
    Err.Clear
    RmDir "C:\sub"
    Debug.Print Err.Number
    Err.Clear
    size = FileLen("C:\*.bas")
    Debug.Print Err.Number
End Sub
"#;
    let runs = ["vm3", "jit"].map(|backend| {
        let drive = root.join(backend);
        fs::create_dir(&drive).unwrap();
        let entry = drive.join("entry.bas");
        fs::write(&entry, source).unwrap();
        run_mapped_path_probe(&entry, backend)
    });
    fs::remove_dir_all(root).unwrap();
    for output in runs {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert_eq!(
            stderr.split_whitespace().collect::<Vec<_>>(),
            ["dot", "\\sub", "53", "76", "76", "76", "75", "52"]
        );
    }
}

#[test]
fn mapped_read_only_file_can_change_attributes_and_clear_read_only() {
    let root = std::env::temp_dir().join(format!("calcvba-attr-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let entry = root.join("entry.bas");
    fs::write(
        &entry,
        r#"
Sub Main()
    Open "C:\Notes.txt" For Output As #1
    Print #1, "keep"
    Close #1
    SetAttr "C:\notes.txt", vbReadOnly
    Debug.Print GetAttr("C:\Notes.txt")
    On Error Resume Next
    Open "C:\NOTES.txt" For Output As #1
    Debug.Print Err.Number
    Debug.Print Err.Description
    On Error GoTo 0
    Open "C:\Notes.txt" For Input As #1
    Dim contents As String
    Line Input #1, contents
    Close #1
    Debug.Print contents
    SetAttr "C:\NOTES.txt", vbReadOnly + vbHidden
    Debug.Print GetAttr("C:\Notes.txt")
    SetAttr "C:\Notes.txt", vbNormal
    Debug.Print GetAttr("C:\Notes.txt")
    Open "C:\Notes.txt" For Append As #1
    Print #1, "more"
    Close #1
    Debug.Print GetAttr("C:\Notes.txt")
    Kill "C:\Notes.txt"
End Sub
"#,
    )
    .unwrap();
    let runs = ["vm3", "jit"].map(|backend| run_mapped_path_probe(&entry, backend));
    fs::remove_dir_all(root).unwrap();
    for output in runs {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert_eq!(
            stderr.lines().collect::<Vec<_>>(),
            // Excel 16.0.20625 (portable-host-ww33): ReadOnly sets bit 1 and
            // Opening for Output raises 75 without truncating the file.
            [
                " 1 ",
                " 75 ",
                "Path/File access error",
                "keep",
                " 3 ",
                " 0 ",
                " 32 "
            ]
        );
    }
}

#[test]
fn mapped_filelen_uses_windows_directory_size_and_missing_parent_errors() {
    let root = std::env::temp_dir().join(format!("calcvba-dirlen-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("Data")).unwrap();
    let entry = root.join("entry.bas");
    fs::write(
        &entry,
        r#"
Sub Main()
    Debug.Print FileLen("C:\DATA")
    On Error Resume Next
    Debug.Print FileLen("C:\missing\Notes.txt")
    Debug.Print Err.Number
    Err.Clear
    Debug.Print GetAttr("C:\missing\Notes.txt")
    Debug.Print Err.Number
End Sub
"#,
    )
    .unwrap();
    let runs = ["vm3", "jit"].map(|backend| run_mapped_path_probe(&entry, backend));
    fs::remove_dir_all(root).unwrap();
    for output in runs {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert_eq!(
            stderr.split_whitespace().collect::<Vec<_>>(),
            ["0", "76", "76"]
        );
    }
}

#[test]
fn mapped_name_preserves_the_requested_case() {
    let root = std::env::temp_dir().join(format!("calcvba-case-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let entry = root.join("entry.bas");
    fs::write(
        &entry,
        r#"
Sub Main()
    Open "C:\Notes.txt" For Output As #1
    Print #1, "notes"
    Close #1
    SetAttr "C:\Notes.txt", vbHidden + vbSystem + vbArchive
    Name "c:\NOTES.txt" As "C:\notes.TXT"
    Debug.Print Dir$("C:\*.txt", vbHidden + vbSystem), GetAttr("C:\NOTES.txt")
    SetAttr "C:\notes.TXT", vbNormal
    Open "C:\other.bin" For Output As #1
    Close #1
    On Error Resume Next
    Name "C:\notes.TXT" As "C:\OTHER.BIN"
    Debug.Print Err.Number
    On Error GoTo 0
    Kill "C:\other.bin"
    Kill "C:\notes.TXT"
End Sub
"#,
    )
    .unwrap();
    let runs = ["vm3", "jit"].map(|backend| run_mapped_path_probe(&entry, backend));
    fs::remove_dir_all(root).unwrap();
    for output in runs {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert_eq!(
            stderr.split_whitespace().collect::<Vec<_>>(),
            ["notes.TXT", "38", "58"]
        );
    }
}

fn run_mapped_path_probe(path: &std::path::Path, backend: &str) -> std::process::Output {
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
        .arg(path)
        .output()
        .unwrap()
}

#[test]
fn mapped_getattr_matches_excel_nul_and_literal_prefix_errors() {
    // Excel 20625 on NTFS (ww28): GetAttr of a directory's NUL raises 5, of CON raises 53,
    // and a \\?\ literal-prefix path raises 52. A bare CON raises 5, and a
    // missing file's 53 reads "File not found" (ww33, unc1.bas).
    let root = std::env::temp_dir().join(format!("calcvba-attr-dev-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let entry = root.join("entry.bas");
    fs::write(
        &entry,
        r#"
Sub Main()
    Open "C:\Fresh.Txt" For Output As #1
    Close #1
    On Error Resume Next
    GetAttr "NUL"
    Debug.Print Err.Number
    Debug.Print Err.Description
    Err.Clear
    GetAttr "C:\NUL"
    Debug.Print Err.Number
    Debug.Print Err.Description
    Err.Clear
    GetAttr "C:\CON"
    Debug.Print Err.Number
    Debug.Print Err.Description
    Err.Clear
    GetAttr "CON"
    Debug.Print Err.Number
    Debug.Print Err.Description
    Err.Clear
    GetAttr "\\?\C:\Fresh.Txt"
    Debug.Print Err.Number
End Sub
"#,
    )
    .unwrap();
    let runs = ["vm3", "jit"].map(|backend| run_mapped_path_probe(&entry, backend));
    fs::remove_dir_all(root).unwrap();
    for output in runs {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert_eq!(
            stderr.lines().collect::<Vec<_>>(),
            [
                " 5 ",
                "Invalid procedure call or argument",
                " 5 ",
                "Invalid procedure call or argument",
                " 53 ",
                "File not found",
                " 5 ",
                "Invalid procedure call or argument",
                " 52 ",
            ]
        );
    }
}

#[test]
fn faithful_declare_set_current_directory_moves_the_mapped_current_directory() {
    // The ChDirNet idiom (one corpus workbook is rejected on Linux only for it). Win32
    // reference: SetCurrentDirectory changes the process's current directory, a drive and a
    // directory, and returns nonzero on success; CurDir and relative names follow it. What a
    // failing call returns and leaves in LastDllError is Excel's (vpt1 RUN-ON-WINDOWS 9), so a
    // failing call is refused until then (dc-8svfs.7).
    let root = std::env::temp_dir().join(format!("calcvba-setcurdir-{}", std::process::id()));
    let source = r#"
Private Declare PtrSafe Function SetCurrentDirectoryA Lib "kernel32" (ByVal lpPathName As String) As Long
Private Declare PtrSafe Function SetCurrentDirectoryW Lib "kernel32" (ByVal lpPathName As LongPtr) As Long

Sub ChDirNet(ByVal szPath As String)
    If SetCurrentDirectoryA(szPath) = 0 Then Err.Raise vbObjectError + 1, , "Error setting path."
End Sub

Sub Main()
    Dim r As Long
    ChDirNet "C:\Data"
    Debug.Print CurDir$, Dir$("*.txt")
    r = SetCurrentDirectoryA("Sub")
    Open "Made.txt" For Output As #1
    Close #1
    Debug.Print r, CurDir$
    r = SetCurrentDirectoryW(StrPtr("C:\"))
    Debug.Print r, CurDir$
    On Error Resume Next
    r = SetCurrentDirectoryA("C:\Nope")
    Debug.Print Err.Number <> 0, CurDir$
End Sub
"#;
    let runs = ["vm3", "jit"].map(|backend| {
        let drive = root.join(backend);
        fs::create_dir_all(drive.join("Data").join("Sub")).unwrap();
        fs::write(drive.join("Data").join("Notes.txt"), b"notes").unwrap();
        let entry = drive.join("entry.bas");
        fs::write(&entry, source).unwrap();
        let output = run_mapped_path_probe(&entry, backend);
        let made = drive.join("Data").join("Sub").join("Made.txt").is_file();
        (backend, output, made)
    });
    fs::remove_dir_all(root).unwrap();
    for (backend, output, made) in runs {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.split_whitespace().collect::<Vec<_>>(),
            [
                "C:\\Data",
                "Notes.txt",
                "1",
                "C:\\Data\\Sub",
                "1",
                "C:\\",
                "True",
                "C:\\"
            ],
            "{backend}"
        );
        assert!(made, "{backend}: Open followed the current directory");
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_delete_file_removes_a_mapped_file() {
    // Win32 reference, DeleteFile: nonzero on success; "If an application attempts to delete
    // a file that does not exist, the DeleteFile function fails with ERROR_FILE_NOT_FOUND";
    // "If the file is a read-only file, the function fails with ERROR_ACCESS_DENIED". Excel
    // 16.0.20625 (vbe2, decl3.bas) for what the reference leaves open: a folder fails with 5,
    // and a file named with a trailing backslash is deleted (dc-8svfs.7).
    let root = std::env::temp_dir().join(format!("calcvba-deletefile-{}", std::process::id()));
    let source = r#"
Private Declare PtrSafe Function DeleteFileW Lib "kernel32" (ByVal lpFileName As LongPtr) As Long
Private Declare PtrSafe Function DeleteFileA Lib "kernel32" (ByVal lpFileName As String) As Long

Sub Main()
    Dim r As Long
    Open "C:\Data\Gone.txt" For Output As #1
    Close #1
    r = DeleteFileW(StrPtr("C:\Data\gone.TXT"))
    Debug.Print r <> 0, Dir$("C:\Data\Gone.txt") = ""
    r = DeleteFileW(StrPtr("C:\Data\Gone.txt"))
    Debug.Print r, Err.LastDllError
    SetAttr "C:\Data\Keep.txt", vbReadOnly
    r = DeleteFileA("C:\Data\Keep.txt")
    Debug.Print r, Err.LastDllError, Dir$("C:\Data\Keep.txt") <> ""
    SetAttr "C:\Data\Keep.txt", vbNormal
    r = DeleteFileA("C:\Data\Keep.txt")
    Debug.Print r <> 0, Dir$("C:\Data\Keep.txt") = ""
    On Error Resume Next
    r = DeleteFileW(StrPtr("C:\Data\Sub"))
    Debug.Print r, Err.LastDllError, Err.Number <> 0, Dir$("C:\Data\Sub", vbDirectory) <> ""
    Err.Clear
    Open "C:\Data\Slash.txt" For Output As #1
    Close #1
    r = DeleteFileW(StrPtr("C:\Data\Slash.txt\"))
    Debug.Print r, Err.Number <> 0, Dir$("C:\Data\Slash.txt") <> ""
End Sub
"#;
    let runs = ["vm3", "jit"].map(|backend| {
        let drive = root.join(backend);
        fs::create_dir_all(drive.join("Data").join("Sub")).unwrap();
        fs::write(drive.join("Data").join("Keep.txt"), b"keep").unwrap();
        let entry = drive.join("entry.bas");
        fs::write(&entry, source).unwrap();
        (backend, run_mapped_path_probe(&entry, backend))
    });
    fs::remove_dir_all(root).unwrap();
    for (backend, output) in runs {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.split_whitespace().collect::<Vec<_>>(),
            [
                "True", "True", "0", "2", "0", "5", "True", "True", "True", "0", "5", "False",
                "True", "1", "False", "False"
            ],
            "{backend}"
        );
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_declare_private_profile_strings_read_and_write_ini_files() {
    // Win32 reference, GetPrivateProfileString/WritePrivateProfileString: a missing file or key
    // gives the default with its trailing blanks stripped (LastDllError 2 for a missing file);
    // names are not case-sensitive; enclosing quotes are discarded; a NULL section or key lists
    // the names, each followed by a NUL and the last by a second; a short buffer truncates and
    // returns nSize - 1 (nSize - 2 for a list); a write creates the file and the key, replaces
    // a value, and a NULL string or key deletes the key or the whole section. Excel 16.0.20625
    // (vbe2, ini1v.bas): a new section goes to the end of an existing file. Writing to a
    // relative file name (a file of the Windows directory) is refused (dc-8svfs.7).
    let root = std::env::temp_dir().join(format!("calcvba-profile-{}", std::process::id()));
    let source = r##"
Private Declare PtrSafe Function GetPrivateProfileString Lib "kernel32" Alias "GetPrivateProfileStringA" (ByVal lpApplicationName As String, ByVal lpKeyName As Any, ByVal lpDefault As String, ByVal lpReturnedString As String, ByVal nSize As Long, ByVal lpFileName As String) As Long
Private Declare PtrSafe Function WritePrivateProfileString Lib "kernel32" Alias "WritePrivateProfileStringA" (ByVal lpApplicationName As String, ByVal lpKeyName As Any, ByVal lpString As Any, ByVal lpFileName As String) As Long
Private Declare PtrSafe Function GetPrivateProfileStringW Lib "kernel32" (ByVal lpAppName As LongPtr, ByVal lpKeyName As LongPtr, ByVal lpDefault As LongPtr, ByVal lpReturnedString As LongPtr, ByVal nSize As Long, ByVal lpFileName As LongPtr) As Long
Private Declare PtrSafe Function WritePrivateProfileStringW Lib "kernel32" (ByVal lpAppName As LongPtr, ByVal lpKeyName As LongPtr, ByVal lpString As LongPtr, ByVal lpFileName As LongPtr) As Long
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)

Function Shown(ByVal text As String) As String
    Shown = Replace(Replace(text, vbCrLf, "/"), vbNullChar, "|")
End Function

Function ReadIni(ByVal section As String, ByVal key As String, ByVal file As String, Optional ByVal size As Long = 64) As String
    Dim buffer As String, n As Long
    buffer = String$(64, "#")
    n = GetPrivateProfileString(section, key, "none  ", buffer, size, file)
    ReadIni = n & ":" & Shown(Left$(buffer, n + 1))
End Function

Function Bytes(ByVal file As String) As String
    Dim f As Integer, text As String
    f = FreeFile
    Open file For Binary As #f
    text = Space$(LOF(f))
    Get #f, , text
    Close #f
    Bytes = Shown(text)
End Function

Sub Main()
    Dim r As Long, buffer As String, n As Long, ini As String, two As String, f As Integer
    ini = "C:\Data\app.ini"
    two = "C:\Data\two.ini"
    SetLastError 5
    Debug.Print ReadIni("Main", "Name", ini), Err.LastDllError
    r = WritePrivateProfileString("Main", "Name", "Ann", ini)
    Debug.Print r <> 0, Bytes(ini)
    r = WritePrivateProfileString("Main", "Size", "12", ini)
    r = WritePrivateProfileString("Main", "Name", "Bob", ini)
    Debug.Print Bytes(ini), ReadIni("MAIN", "name", ini), ReadIni("Main", "Gone", ini)
    r = WritePrivateProfileString("Main", "Size", vbNullString, ini)
    Debug.Print r <> 0, Bytes(ini)

    f = FreeFile
    Open two For Output As #f
    Print #f, "[One]"
    Print #f, "a=""quoted"""
    Print #f, "b='x'"
    Print #f, "[Two]"
    Print #f, "c=1"
    Close #f
    buffer = String$(64, "#")
    n = GetPrivateProfileString(vbNullString, 0&, "", buffer, 64, two)
    Debug.Print n & ":" & Shown(Left$(buffer, n + 1))
    buffer = String$(64, "#")
    n = GetPrivateProfileString("One", 0&, "", buffer, 64, two)
    Debug.Print n & ":" & Shown(Left$(buffer, n + 1))
    Debug.Print ReadIni("One", "a", two), ReadIni("One", "b", two), ReadIni("One", "a", two, 4)
    buffer = String$(64, "#")
    n = GetPrivateProfileString(vbNullString, 0&, "", buffer, 5, two)
    Debug.Print n & ":" & Shown(Left$(buffer, n + 2))
    r = WritePrivateProfileString("Two", 0&, 0&, two)
    Debug.Print r <> 0, Bytes(two)

    buffer = String$(16, "#")
    n = GetPrivateProfileStringW(StrPtr("one"), StrPtr("A"), StrPtr(""), StrPtr(buffer), 16, StrPtr(two))
    Debug.Print n & ":" & Shown(Left$(buffer, n + 1))
    r = WritePrivateProfileStringW(StrPtr("One"), StrPtr("c"), StrPtr(ChrW(233)), StrPtr(two))
    Debug.Print r <> 0, Bytes(two) = "[One]/a=""quoted""/b='x'/c=" & ChrW(233) & "/"

    On Error Resume Next
    r = WritePrivateProfileString("New", "k", "v", ini)
    Debug.Print Err.Number <> 0, Bytes(ini)
    Err.Clear
    r = WritePrivateProfileString("Main", "k", "v", "app.ini")
    Debug.Print Err.Number <> 0
End Sub
"##;
    let runs = ["vm3", "jit"].map(|backend| {
        let drive = root.join(backend);
        fs::create_dir_all(drive.join("Data")).unwrap();
        let entry = drive.join("entry.bas");
        fs::write(&entry, source).unwrap();
        (backend, run_mapped_path_probe(&entry, backend))
    });
    fs::remove_dir_all(root).unwrap();
    for (backend, output) in runs {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.split_whitespace().collect::<Vec<_>>(),
            [
                "4:none|",
                "2",
                "True",
                "[Main]/Name=Ann/",
                "[Main]/Name=Bob/Size=12/",
                "3:Bob|",
                "4:none|",
                "True",
                "[Main]/Name=Bob/",
                "8:One|Two||",
                "4:a|b||",
                "6:quoted|",
                "1:x|",
                "3:quo|",
                "3:One||",
                "True",
                "[One]/a=\"quoted\"/b='x'/",
                "6:quoted|",
                "True",
                "True",
                "False",
                "[Main]/Name=Bob/[New]/k=v/",
                "True",
            ],
            "{backend}"
        );
    }
}

#[test]
fn open_access_read_reads_a_read_only_file() {
    // VBA reference, Open: access names "the operations permitted on the open file: Read,
    // Write, or Read Write". A Binary or Random file opened Access Read is only read, so the
    // read-only attribute does not stop it (it raised 70); Access Read Write still writes
    // (bd-vms39).
    let root = std::env::temp_dir().join(format!("calcvba-open-access-{}", std::process::id()));
    let source = r#"
Sub Main()
    Dim s As String, b As Byte
    Open "C:\Data\ro.txt" For Output As #1
    Print #1, "abc"
    Close #1
    SetAttr "C:\Data\ro.txt", vbReadOnly
    Open "C:\Data\ro.txt" For Binary Access Read As #1
    s = Space$(3)
    Get #1, , s
    Debug.Print s, LOF(1), FileAttr(1, 1)
    Close #1
    Open "C:\Data\ro.txt" For Random Access Read As #2 Len = 1
    Get #2, 2, b
    Debug.Print b, FileAttr(2, 1)
    Close #2
    Debug.Print GetAttr("C:\Data\ro.txt") And vbReadOnly, FileLen("C:\Data\ro.txt")
    SetAttr "C:\Data\ro.txt", vbNormal
    Open "C:\Data\rw.txt" For Binary Access Read Write As #3
    Put #3, , "xyz"
    Close #3
    Open "C:\Data\rw.txt" For Input Access Read As #3
    Line Input #3, s
    Close #3
    Debug.Print s
End Sub
"#;
    let runs = ["vm3", "jit"].map(|backend| {
        let drive = root.join(backend);
        fs::create_dir_all(drive.join("Data")).unwrap();
        let entry = drive.join("entry.bas");
        fs::write(&entry, source).unwrap();
        (backend, run_mapped_path_probe(&entry, backend))
    });
    fs::remove_dir_all(root).unwrap();
    for (backend, output) in runs {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.split_whitespace().collect::<Vec<_>>(),
            ["abc", "5", "32", "98", "4", "1", "5", "xyz"],
            "{backend}"
        );
    }
}

#[test]
fn faithful_declare_move_create_and_attribute_entries_use_the_path_map() {
    // Win32 reference: MoveFileExW renames a file or folder on its volume and, with
    // MOVEFILE_REPLACE_EXISTING, replaces an existing file; CreateDirectoryW fails with
    // ERROR_ALREADY_EXISTS (183) or ERROR_PATH_NOT_FOUND (3, a missing intermediate folder);
    // GetFileAttributesW gives the FILE_ATTRIBUTE_* bits (NORMAL, 0x80, alone) or
    // INVALID_FILE_ATTRIBUTES. A move onto an existing name without the flag, a missing source
    // and other flags are refused until Excel answers (dc-8svfs.7).
    let root = std::env::temp_dir().join(format!("calcvba-movefile-{}", std::process::id()));
    let source = r#"
Private Declare PtrSafe Function MoveFileExW Lib "kernel32" (ByVal lpExistingFileName As LongPtr, ByVal lpNewFileName As LongPtr, ByVal dwFlags As Long) As Long
Private Declare PtrSafe Function CreateDirectoryW Lib "kernel32" (ByVal lpPathName As LongPtr, ByVal lpSecurityAttributes As LongPtr) As Long
Private Declare PtrSafe Function GetFileAttributesW Lib "kernel32" (ByVal lpFileName As LongPtr) As Long
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)

Sub Main()
    Dim r As Long
    Open "C:\Data\a.txt" For Output As #1
    Print #1, "a"
    Close #1
    Open "C:\Data\b.txt" For Output As #1
    Print #1, "bb"
    Close #1
    r = MoveFileExW(StrPtr("C:\Data\a.txt"), StrPtr("C:\Data\c.txt"), 0)
    Debug.Print r <> 0, Dir$("C:\Data\a.txt") = "", FileLen("C:\Data\c.txt")
    r = MoveFileExW(StrPtr("C:\Data\c.txt"), StrPtr("C:\Data\b.txt"), 1)
    Debug.Print r <> 0, Dir$("C:\Data\c.txt") = "", FileLen("C:\Data\b.txt")
    ' Excel (decl4 created=1:5): the call follows SetLastError at once, with no string built
    ' in between, and leaves the 5.
    Dim folder As String
    folder = "C:\Data\Sub"
    SetLastError 5
    r = CreateDirectoryW(StrPtr(folder), 0)
    Debug.Print r <> 0, GetAttr("C:\Data\Sub") And vbDirectory, Err.LastDllError
    r = CreateDirectoryW(StrPtr("C:\Data\Sub"), 0)
    Debug.Print r, Err.LastDllError
    r = CreateDirectoryW(StrPtr("C:\Data\No\Deeper"), 0)
    Debug.Print r, Err.LastDllError
    r = MoveFileExW(StrPtr("C:\Data\Sub"), StrPtr("C:\Data\Moved"), 0)
    Debug.Print r <> 0, Dir$("C:\Data\Moved", vbDirectory)
    SetAttr "C:\Data\b.txt", vbReadOnly
    Debug.Print Hex$(GetFileAttributesW(StrPtr("C:\Data\b.txt"))), Hex$(GetFileAttributesW(StrPtr("C:\Data\Moved")))
    SetAttr "C:\Data\b.txt", vbNormal
    Debug.Print Hex$(GetFileAttributesW(StrPtr("C:\Data\b.txt")))
    SetLastError 5
    Debug.Print GetFileAttributesW(StrPtr("C:\Data\none.txt")), Err.LastDllError
    ' Excel (decl4 fileOntoFolder=0:5:yy): a file does not replace a folder.
    On Error Resume Next
    r = MoveFileExW(StrPtr("C:\Data\b.txt"), StrPtr("C:\Data\Moved"), 1)
    Debug.Print r, Err.LastDllError, Err.Number <> 0, Dir$("C:\Data\b.txt") <> ""
End Sub
"#;
    let runs = ["vm3", "jit"].map(|backend| {
        let drive = root.join(backend);
        fs::create_dir_all(drive.join("Data")).unwrap();
        let entry = drive.join("entry.bas");
        fs::write(&entry, source).unwrap();
        (backend, run_mapped_path_probe(&entry, backend))
    });
    fs::remove_dir_all(root).unwrap();
    for (backend, output) in runs {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.split_whitespace().collect::<Vec<_>>(),
            [
                "True", "True", "3", "True", "True", "3", "True", "16", "5", "0", "183", "0", "3",
                "True", "Moved", "1", "10", "80", "-1", "2", "0", "5", "False", "True"
            ],
            "{backend}"
        );
    }
}

#[test]
fn faithful_declare_move_file_replace_that_fails_keeps_the_destination() {
    // MoveFileExW with MOVEFILE_REPLACE_EXISTING either replaces the destination or leaves it
    // alone (Win32 reference). Here the host rename fails after every check passed: the source
    // sits in a folder the process may not change, as a source on another Linux mount fails
    // with EXDEV. The refused move must keep b.txt (cvr1 06:00 finding 1).
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("calcvba-movefail-{}", std::process::id()));
    let source = r#"
Private Declare PtrSafe Function MoveFileExW Lib "kernel32" (ByVal lpExistingFileName As LongPtr, ByVal lpNewFileName As LongPtr, ByVal dwFlags As Long) As Long

Sub Main()
    Dim r As Long
    On Error Resume Next
    r = MoveFileExW(StrPtr("C:\Data\Locked\in.txt"), StrPtr("C:\Data\b.txt"), 1)
    Debug.Print Err.Number <> 0, Dir$("C:\Data\b.txt") = "b.txt", Dir$("C:\Data\Locked\in.txt") = "in.txt"
    Debug.Print FileLen("C:\Data\b.txt")
End Sub
"#;
    let runs = ["vm3", "jit"].map(|backend| {
        let drive = root.join(backend);
        let locked = drive.join("Data").join("Locked");
        fs::create_dir_all(&locked).unwrap();
        fs::write(locked.join("in.txt"), "incoming\r\n").unwrap();
        fs::write(drive.join("Data").join("b.txt"), "bb\r\n").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        // A process that may still change the folder (root) cannot see the failure.
        let privileged = fs::write(locked.join("probe"), b"").is_ok();
        let entry = drive.join("entry.bas");
        fs::write(&entry, source).unwrap();
        let output = run_mapped_path_probe(&entry, backend);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        (backend, privileged, output)
    });
    fs::remove_dir_all(root).unwrap();
    for (backend, privileged, output) in runs {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        if privileged {
            continue;
        }
        assert_eq!(
            stderr.split_whitespace().collect::<Vec<_>>(),
            ["True", "True", "True", "4"],
            "{backend}"
        );
    }
}

#[test]
fn faithful_declare_find_files_lists_a_mapped_folder() {
    // Win32 reference: FindFirstFile returns a search handle and the first matching entry
    // (WIN32_FIND_DATA: attributes, three FILETIMEs, size, name), or INVALID_HANDLE_VALUE with
    // ERROR_FILE_NOT_FOUND when nothing matches; FindNextFile returns the next or 0 with
    // ERROR_NO_MORE_FILES; FindClose closes the handle. The listing is Dir's (dc-8svfs.7).
    let root = std::env::temp_dir().join(format!("calcvba-findfile-{}", std::process::id()));
    let source = r#"
Private Type FILETIME
    dwLowDateTime As Long
    dwHighDateTime As Long
End Type
Private Type WIN32_FIND_DATA
    dwFileAttributes As Long
    ftCreationTime As FILETIME
    ftLastAccessTime As FILETIME
    ftLastWriteTime As FILETIME
    nFileSizeHigh As Long
    nFileSizeLow As Long
    dwReserved0 As Long
    dwReserved1 As Long
    cFileName As String * 260
    cAlternate As String * 14
End Type
Private Type WIN32_FIND_DATAW
    dwFileAttributes As Long
    ftCreationTime As FILETIME
    ftLastAccessTime As FILETIME
    ftLastWriteTime As FILETIME
    nFileSizeHigh As Long
    nFileSizeLow As Long
    dwReserved0 As Long
    dwReserved1 As Long
    cFileName(0 To 259) As Integer
    cAlternate(0 To 13) As Integer
End Type
Private Declare PtrSafe Function FindFirstFile Lib "kernel32" Alias "FindFirstFileA" (ByVal lpFileName As String, lpFindFileData As WIN32_FIND_DATA) As LongPtr
Private Declare PtrSafe Function FindNextFile Lib "kernel32" Alias "FindNextFileA" (ByVal hFindFile As LongPtr, lpFindFileData As WIN32_FIND_DATA) As Long
Private Declare PtrSafe Function FindFirstFileW Lib "kernel32" (ByVal lpFileName As LongPtr, lpFindFileData As WIN32_FIND_DATAW) As LongPtr
Private Declare PtrSafe Function FindNextFileW Lib "kernel32" (ByVal hFindFile As LongPtr, lpFindFileData As WIN32_FIND_DATAW) As Long
Private Declare PtrSafe Function FindClose Lib "kernel32" (ByVal hFindFile As LongPtr) As Long
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal dwErrCode As Long)

Function NameA(d As WIN32_FIND_DATA) As String
    NameA = Left$(d.cFileName, InStr(d.cFileName, vbNullChar) - 1)
End Function

Function NameW(d As WIN32_FIND_DATAW) As String
    Dim i As Long
    Do While d.cFileName(i) <> 0
        NameW = NameW & ChrW(d.cFileName(i))
        i = i + 1
    Loop
End Function

Sub Main()
    Dim h As LongPtr, d As WIN32_FIND_DATA, w As WIN32_FIND_DATAW, out As String, r As Long
    Open "C:\Data\b.txt" For Output As #1
    Print #1, "12345678"
    Close #1
    Open "C:\Data\a.log" For Output As #1
    Close #1
    MkDir "C:\Data\Sub"
    h = FindFirstFile("C:\Data\*", d)
    out = NameA(d) & ":" & Hex$(d.dwFileAttributes)
    Do While FindNextFile(h, d) <> 0
        out = out & "|" & NameA(d) & ":" & Hex$(d.dwFileAttributes) & ":" & d.nFileSizeLow
    Loop
    Debug.Print out, Err.LastDllError, FindClose(h) <> 0
    h = FindFirstFileW(StrPtr("C:\Data\*.txt"), w)
    Debug.Print NameW(w), w.nFileSizeLow, (w.ftLastWriteTime.dwHighDateTime <> 0), FindNextFileW(h, w), Err.LastDllError
    r = FindClose(h)
    SetLastError 5
    h = FindFirstFile("C:\Data\*.none", d)
    Debug.Print h, Err.LastDllError
End Sub
"#;
    let runs = ["vm3", "jit"].map(|backend| {
        let drive = root.join(backend);
        fs::create_dir_all(drive.join("Data")).unwrap();
        let entry = drive.join("entry.bas");
        fs::write(&entry, source).unwrap();
        (backend, run_mapped_path_probe(&entry, backend))
    });
    fs::remove_dir_all(root).unwrap();
    for (backend, output) in runs {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.split_whitespace().collect::<Vec<_>>(),
            [
                ".:10|..:10:0|a.log:20:0|b.txt:20:10|Sub:10:0",
                "18",
                "True",
                "b.txt",
                "10",
                "True",
                "0",
                "18",
                "-1",
                "2"
            ],
            "{backend}"
        );
    }
}

#[test]
fn faithful_declare_short_path_name_gives_the_generated_8_3_name() {
    // Win32 reference (GetShortPathNameW): the result is the short path's length without the
    // terminator, or the buffer size needed (terminator included) for a short or NULL buffer;
    // the output buffer may be the input's. Excel 16.0.20625 (vbe2, short1.bas): a name that is
    // no 8.3 name comes back as the one Windows generates, in whatever case the caller spelt
    // it; a missing name is 0 with LastDllError 2. Windows opens an entry by its 8.3 name too
    // (Win32 reference, Naming Files). ShortAliases measures the first four
    // aliases numbered in creation order (dc-8svfs.7).
    let root = std::env::temp_dir().join(format!("calcvba-shortpath-{}", std::process::id()));
    let source = r#"
Private Declare PtrSafe Function GetShortPathNameW Lib "kernel32" (ByVal lpszLongPath As LongPtr, ByVal lpszShortPath As LongPtr, ByVal cchBuffer As Long) As Long

Sub Main()
    Dim buffer As String, longPath As String, r As Long, text As String
    longPath = "C:\Data\Long File Name.text"
    Open longPath For Output As #1
    Print #1, "by its long name"
    Close #1
    r = GetShortPathNameW(StrPtr(longPath), 0, 0)
    Debug.Print r
    buffer = String$(r, "x")
    r = GetShortPathNameW(StrPtr(longPath), StrPtr(buffer), Len(buffer))
    Debug.Print r; Left$(buffer, r); " "; Mid$(buffer, r + 1) = vbNullChar
    Open Left$(buffer, r) For Input As #1
    Line Input #1, text
    Close #1
    Debug.Print text
    buffer = String$(20, "x")
    Debug.Print GetShortPathNameW(StrPtr(longPath), StrPtr(buffer), Len(buffer))
    buffer = "C:\Data" & vbNullChar & Space$(10)
    r = GetShortPathNameW(StrPtr(buffer), StrPtr(buffer), Len(buffer))
    Debug.Print r; Left$(buffer, 8) = "C:\Data" & vbNullChar
    On Error Resume Next
    longPath = "C:\Data\none.txt"
    r = GetShortPathNameW(StrPtr(longPath), 0, 0)
    Debug.Print r; Err.Number; Err.LastDllError
    longPath = "C:\data\long file name.text"
    Debug.Print GetShortPathNameW(StrPtr(longPath), 0, 0); Err.Number
    Open "C:\Data\Long File Nam2.text" For Output As #1
    Close #1
    longPath = "C:\Data\Long File Name.text"
    buffer = String$(21, "x")
    r = GetShortPathNameW(StrPtr(longPath), StrPtr(buffer), Len(buffer))
    Debug.Print r; Left$(buffer, r); " "; Err.Number
    longPath = "C:\Data\Long File Nam2.text"
    r = GetShortPathNameW(StrPtr(longPath), StrPtr(buffer), Len(buffer))
    Debug.Print r; Left$(buffer, r); " "; Err.Number
End Sub
"#;
    let runs = ["vm3", "jit"].map(|backend| {
        let drive = root.join(backend);
        fs::create_dir_all(drive.join("Data")).unwrap();
        let entry = drive.join("entry.bas");
        fs::write(&entry, source).unwrap();
        (backend, run_mapped_path_probe(&entry, backend))
    });
    fs::remove_dir_all(root).unwrap();
    for (backend, output) in runs {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.lines().map(str::trim).collect::<Vec<_>>(),
            [
                "21",
                r"20 C:\Data\LONGFI~1.TEX True",
                "by its long name",
                "21",
                "7 True",
                "0  0  2",
                "21  0",
                r"20 C:\Data\LONGFI~1.TEX  0",
                r"20 C:\Data\LONGFI~2.TEX  0",
            ],
            "{backend}"
        );
    }
}

#[test]
fn faithful_declare_make_sure_directory_path_exists_creates_each_folder() {
    // Win32 reference (MakeSureDirectoryPathExists, dbghelp; imagehlp exports it too): each
    // directory in DirPath is created if it does not already exist; the last component is a
    // file name unless DirPath ends with a backslash; TRUE on success. Excel 16.0.20625 (vbe2,
    // mkpath1.bas): a file in the way returns 0, with no error code and no run-time error
    // (dc-8svfs.7).
    let root = std::env::temp_dir().join(format!("calcvba-makesure-{}", std::process::id()));
    let source = r#"
Private Declare PtrSafe Function MakeSureDirectoryPathExists Lib "imagehlp.dll" (ByVal DirPath As String) As Long
Private Declare PtrSafe Function MakeSurePath Lib "dbghelp" Alias "MakeSureDirectoryPathExists" (ByVal DirPath As String) As Long

Sub Main()
    Dim r As Long
    r = MakeSureDirectoryPathExists("C:\Data\One\Two\file.txt")
    Debug.Print r, Dir$("C:\Data\One\Two", vbDirectory), Dir$("C:\Data\One\Two\*.*") = ""
    Debug.Print MakeSurePath("C:\Data\One\Two\Three\"), Dir$("C:\Data\One\Two\Three", vbDirectory)
    Debug.Print MakeSurePath("C:\data\one\two\"), MakeSurePath("C:\Data\top.txt")
    Open "C:\Data\Block" For Output As #1
    Close #1
    On Error Resume Next
    r = MakeSurePath("C:\Data\Block\Inner\")
    Debug.Print r; Err.Number; Err.LastDllError
End Sub
"#;
    let runs = ["vm3", "jit"].map(|backend| {
        let drive = root.join(backend);
        fs::create_dir_all(drive.join("Data")).unwrap();
        let entry = drive.join("entry.bas");
        fs::write(&entry, source).unwrap();
        (backend, run_mapped_path_probe(&entry, backend))
    });
    fs::remove_dir_all(root).unwrap();
    for (backend, output) in runs {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.split_whitespace().collect::<Vec<_>>(),
            ["1", "Two", "True", "1", "Three", "1", "1", "0", "0", "0"],
            "{backend}"
        );
    }
}

#[test]
fn faithful_declare_wnet_get_connection_reports_a_mapped_drive_as_local() {
    // Win32 reference (WNetGetConnectionW): the return value is the error code, and
    // ERROR_NOT_CONNECTED (2250) means "the device specified by lpLocalName is not a redirected
    // device". The path map's drives are host folders, never network redirections, so a mapped
    // drive answers 2250 and leaves the buffer and its length alone. Excel 16.0.20625 (vbe2,
    // wnet1.bas): a UNC name is 1200 (ERROR_BAD_DEVICE), with no run-time error (dc-8svfs.7).
    let root = std::env::temp_dir().join(format!("calcvba-wnet-{}", std::process::id()));
    let source = r#"
Private Declare PtrSafe Function WNetGetConnectionW Lib "mpr.dll" (ByVal lpszLocalName As LongPtr, ByVal lpszRemoteName As LongPtr, cbRemoteName As Long) As Long

Sub Main()
    Dim buffer As String, size As Long, r As Long
    buffer = String$(260, "x")
    size = 260
    r = WNetGetConnectionW(StrPtr("C:"), StrPtr(buffer), size)
    Debug.Print r, size, buffer = String$(260, "x")
    Debug.Print WNetGetConnectionW(StrPtr("c:"), StrPtr(buffer), size)
    On Error Resume Next
    r = WNetGetConnectionW(StrPtr("\\server\share"), StrPtr(buffer), size)
    Debug.Print r, Err.Number
End Sub
"#;
    let runs = ["vm3", "jit"].map(|backend| {
        let drive = root.join(backend);
        fs::create_dir_all(&drive).unwrap();
        let entry = drive.join("entry.bas");
        fs::write(&entry, source).unwrap();
        (backend, run_mapped_path_probe(&entry, backend))
    });
    fs::remove_dir_all(root).unwrap();
    for (backend, output) in runs {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        assert_eq!(
            stderr.split_whitespace().collect::<Vec<_>>(),
            ["2250", "260", "True", "2250", "1200", "0"],
            "{backend}"
        );
    }
}
