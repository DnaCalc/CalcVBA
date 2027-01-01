//! MSForms's DataObject on a Windows PC: Microsoft's where Office is installed, else CalcVBA's own.
//! Both answer alike, and the text goes by the Windows clipboard.
#![cfg(windows)]

use std::{fs, process::Command};

const EARLY: &str = "Public Sub Main()
    Dim d As New MSForms.DataObject
    d.SetText \"a\"
    d.PutInClipboard
    d.SetText \"b\"
    d.GetFromClipboard
    Debug.Print TypeName(d) & \"|\" & d.GetText
End Sub
";

fn output(arguments: &[&str]) -> [String; 2] {
    ["vm3", "jit"].map(|backend| {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args(arguments)
            .args(["--backend", backend, "--profile", crate::PROFILE])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stderr).trim().to_owned()
    })
}

/// One test, because the clipboard is the whole machine's.
#[test]
fn a_data_object_uses_the_windows_clipboard() {
    let root = std::env::temp_dir().join(format!("calcvba-data-object-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let late = root.join("Late.bas");
    fs::write(&late, include_str!("../fixtures/portable-data-object.bas")).unwrap();
    fs::write(root.join("Early.bas"), EARLY).unwrap();
    let project = root.join("Early.basproj");
    fs::write(
        &project,
        "<Project><PropertyGroup><ProjectName>Early</ProjectName><OutputType>Exe</OutputType>\
         </PropertyGroup><ItemGroup><Module Include=\"Early.bas\"/><COMReference Include=\"MSForms\">\
         <Guid>{0D452EE1-E08F-101A-852E-02608C4D0BB4}</Guid><VersionMajor>2</VersionMajor>\
         <VersionMinor>0</VersionMinor><Lcid>0</Lcid></COMReference></ItemGroup></Project>",
    )
    .unwrap();

    let late = output(&["run", late.to_str().unwrap()]);
    let early = output(&[
        "run-project",
        project.to_str().unwrap(),
        "--entry",
        "Early.Main",
    ]);
    fs::remove_dir_all(root).unwrap();
    let expected = "IDataAutoWrapper|caf\u{e9}|TrueFalse|False|caf\u{e9}|custom|False|-2147221404|\
                    DataObject:GetText Invalid FORMATETC structure\r\n\0";
    assert_eq!(
        late.map(|text| text.replace("\r\n", "\n")),
        [(); 2].map(|()| expected.replace("\r\n", "\n"))
    );
    assert_eq!(early, ["IDataAutoWrapper|a"; 2]);
}
