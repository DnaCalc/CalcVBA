//! Scripting.FileSystemObject with the paths of Linux and macOS themselves, without a mapped drive.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::{fs, process::Command};

/// The path that BuildPath makes is the one a file is then made at.
#[test]
fn build_path_joins_as_the_host_does() {
    let root = std::env::temp_dir().join(format!("calcvba-build-path-{}", std::process::id()));
    let work = root.join("work");
    fs::create_dir_all(&work).unwrap();
    let source = root.join("main.bas");
    let folder = work.to_str().unwrap();
    fs::write(
        &source,
        format!(
            "Sub Main()\n\
             Dim fso As Object, made As String\n\
             Set fso = CreateObject(\"Scripting.FileSystemObject\")\n\
             made = fso.BuildPath(\"{folder}\", \"new.txt\")\n\
             fso.CreateTextFile(made).Close\n\
             Debug.Print made & \"|\" & fso.BuildPath(\"{folder}/\", \"new.txt\") & \"|\" & fso.GetParentFolderName(made)\n\
             End Sub\n"
        ),
    )
    .unwrap();
    let profile = if cfg!(target_os = "macos") {
        "macos-headless"
    } else {
        "linux-stdio"
    };
    let shown = ["vm3", "jit"].map(|backend| {
        let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args(["run", "--backend", backend, "--profile", profile])
            .arg(&source)
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stderr).trim().to_owned()
    });
    let mut names: Vec<_> = fs::read_dir(&work)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    fs::remove_dir_all(&root).unwrap();
    let expected = format!("{folder}/new.txt|{folder}/new.txt|{folder}");
    assert_eq!(shown, [expected.clone(), expected]);
    assert_eq!(names, ["new.txt"]);
}
