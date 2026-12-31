//! The computer's name on Linux and macOS, where no variable of the environment gives it.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::{fs, process::Command};

#[test]
fn the_computers_name_is_known_without_a_variable() {
    let root = std::env::temp_dir().join(format!("calcvba-computer-name-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let source = root.join("main.bas");
    fs::write(
        &source,
        r#"
Sub Main()
Dim net As Object
Debug.Print Environ$("COMPUTERNAME")
Debug.Print Environ$("USERDOMAIN")
Set net = CreateObject("WScript.Network")
Debug.Print net.ComputerName
Debug.Print net.UserDomain
End Sub
"#,
    )
    .unwrap();
    let profile = if cfg!(target_os = "macos") {
        "macos-headless"
    } else {
        "linux-stdio"
    };
    let results = ["vm3", "jit"].map(|backend| {
        Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args(["run", "--backend", backend, "--profile", profile])
            .args(["--portability-mode", "windows-faithful"])
            .arg(&source)
            .env_remove("HOSTNAME")
            .env("USER", "probeuser")
            .current_dir(&root)
            .output()
            .unwrap()
    });
    fs::remove_dir_all(root).unwrap();
    let host = Command::new("uname").arg("-n").output().unwrap().stdout;
    let host = String::from_utf8(host).unwrap().trim().to_uppercase();
    // A Mac's own name for itself ends in `.local` or in its network's domain.
    let name = if cfg!(target_os = "macos") {
        host.split('.').next().unwrap()
    } else {
        host.as_str()
    };
    assert!(!name.is_empty());
    for output in results {
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{text}");
        assert_eq!(text.lines().map(str::trim).collect::<Vec<_>>(), [name; 4]);
    }
}
