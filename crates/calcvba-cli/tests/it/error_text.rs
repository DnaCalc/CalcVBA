//! `Err.Description` of a run-time error VBA raises is the text of its number (Excel:
//! `conformance/excel-measurements/portable-host-cpa1`), not what the engine says went wrong.

use std::{fs, process::Command};

const PROGRAM: &str = r#"
Private Sub Tell()
    If Err.Number <> 0 And Err.Description <> Error$(Err.Number) Then Debug.Print Err.Number; Err.Description
    If Err.Number = 0 Then Debug.Print "no error"
    Err.Clear
End Sub

Public Sub Main()
    Dim x As Long, o As Object, c As Collection, v As Variant, s As String, d As Date
    Dim a(3) As Long, i As Integer
    On Error Resume Next
    v = Array(1, 2)
    x = "abc": Tell
    s = v: Tell
    x = v: Tell
    d = "hello": Tell
    x = Len(v): Tell
    s = Left(v, 1): Tell
    s = Trim(v): Tell
    x = CLng(v): Tell
    x = v + 1: Tell
    s = "a" & v: Tell
    Set c = CreateObject("Scripting.Dictionary"): Tell
    Set o = 5: Tell
    i = 70000: Tell
    x = a(9): Tell
    s = Null: Tell
    x = InStr(v, "a"): Tell
    s = Format(v): Tell
    s = Replace(v, "a", "b"): Tell
    s = UCase(v): Tell
    s = Space(-1): Tell
    s = Mid("a", 0): Tell
    s = Chr(300): Tell
    x = Asc(""): Tell
    x = CDate("zz"): Tell
    s = String(-1, "a"): Tell
    s = Join(v, o): Tell
    s = StrConv("a", 99): Tell
    x = DateAdd("zz", 1, Now): Tell
    Kill "C:\nofile": Tell
    Open "C:\nofile" For Input As #1: Tell
    Print #9, "a": Tell
    ChDir "C:\nofolder": Tell
    x = o.Foo: Tell
    x = GetAttr("C:\nofile"): Tell
    x = FileLen("C:\nofile"): Tell
    Set c = New Collection: c.Add 1, "a": c.Add 2, "a": Tell
    x = c("zz"): Tell
    x = c(5): Tell
    x = CallByName(c, "foo", 1): Tell
    x = WeekDay("x"): Tell
    x = Choose(v, 1): Tell
End Sub
"#;

#[test]
fn a_run_time_error_is_described_by_its_number() {
    for backend in ["vm3", "jit"] {
        let root = std::env::temp_dir().join(format!(
            "calcvba-error-text-{backend}-{}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("Errors.bas");
        fs::write(&path, PROGRAM).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args(["run", "--backend", backend, "--profile", "linux-stdio"])
            .arg(&path)
            .current_dir(&root)
            .output()
            .unwrap();
        fs::remove_dir_all(&root).unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {said}");
        assert_eq!(said.trim(), "", "{backend}");
    }
}
