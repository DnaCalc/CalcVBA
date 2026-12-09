//! End in a native executable (dc-p55vb), on each host with a bundled executable template.
#![cfg(all(
    target_arch = "x86_64",
    any(windows, all(target_os = "linux", target_env = "gnu"))
))]

use crate::run_written;
use calcvba_build::{BuildError, NativeExecutableBuildOptions, build_native_executable};
use std::{path::PathBuf, process::Command};

/// A module whose Sub Main holds a Tracer while a procedure it calls runs End (line 14).
const CODE: &str = "Attribute VB_Name = \"Code\"\r\n\
Private held As Tracer\r\n\
Public Sub Main()\r\n\
    Set held = New Tracer\r\n\
    Debug.Print \"start\"\r\n\
    Stopper\r\n\
    Debug.Print \"after Stopper\"\r\n\
End Sub\r\n\
Private Sub Stopper()\r\n\
    Dim t As Tracer\r\n\
    Set t = New Tracer\r\n\
    On Error GoTo Handler\r\n\
    Debug.Print \"stopping\"\r\n\
    End\r\n\
    Debug.Print \"after End\"\r\n\
    Exit Sub\r\n\
Handler:\r\n\
    Debug.Print \"handler\"\r\n\
End Sub\r\n";

/// A class whose Class_Terminate prints.
const TRACER: &str = "VERSION 1.0 CLASS\r\nBEGIN\r\n  MultiUse = -1  'True\r\nEND\r\n\
Attribute VB_Name = \"Tracer\"\r\n\
Private Sub Class_Terminate()\r\n\
    Debug.Print \"terminate\"\r\n\
End Sub\r\n";

struct Directory(PathBuf);

impl Directory {
    fn new(case: &str) -> Self {
        let path = std::env::temp_dir().join(format!("calcvba-end-{}-{case}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    /// The lines the program of [`CODE`] and the class `tracer` prints, built with `template`
    /// (the bundled one without it).
    fn run(&self, tracer: &str, template: Option<PathBuf>) -> Result<Vec<String>, BuildError> {
        for (file, text) in [
            ("Code.bas", CODE),
            ("Tracer.cls", tracer),
            (
                "Program.basproj",
                "<Project><PropertyGroup><OutputType>Exe</OutputType><ProjectName>Program</ProjectName></PropertyGroup><ItemGroup><Module Include=\"Code.bas\"/><ClassModule Include=\"Tracer.cls\"/></ItemGroup></Project>",
            ),
        ] {
            std::fs::write(self.0.join(file), text).unwrap();
        }
        let output = build_native_executable(&NativeExecutableBuildOptions {
            project_path: self.0.join("Program.basproj"),
            out_dir: self.0.join("out"),
            template_path: template,
        })?;
        let result = run_written::output(&mut Command::new(output.exe_path));
        assert!(result.status.success(), "{result:?}");
        Ok(String::from_utf8_lossy(&result.stderr)
            .lines()
            .map(|line| line.trim().to_string())
            .collect())
    }

    /// The bundled executable template without its record of End's Class_Terminate action
    /// (zeroed in its helper manifest): a template built before the action, as the Windows
    /// ones of ea54b723c are.
    fn template_without_end_action(&self) -> PathBuf {
        use object::{Object, ObjectSection};

        let bundled = if cfg!(windows) {
            "calcvba-native-x64.exe"
        } else {
            "calcvba-linux-x64"
        };
        let mut bytes = std::fs::read(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/native")
                .join(bundled),
        )
        .unwrap();
        let (start, size) = object::File::parse(&*bytes)
            .unwrap()
            .section_by_name(".cvbhlp")
            .and_then(|section| section.file_range())
            .expect("a finished template has a helper manifest");
        let manifest = &mut bytes[start as usize..(start + size) as usize];
        let record = b"CVBFEAT1";
        if let Some(at) = manifest
            .windows(record.len())
            .position(|window| window == record)
        {
            manifest[at..at + record.len() + 4].fill(0);
        }
        let path = self.0.join(format!("without-end-action-{bundled}"));
        std::fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// dc-p55vb: End in a native executable stops the program at once: it runs no On Error handler
/// (the End statement page: End stops code "without invoking the Unload, QueryUnload, or
/// Terminate event, or any other Visual Basic code"), no code after the call that reached it
/// and no Class_Terminate of the objects it destroys; the program exits normally.
///
/// cvr1 15:29 finding 18: the bundled template has to have End's Class_Terminate action. With
/// one built before it (no `cvb_template_features` record) this fails with the build's refusal,
/// and scripts/build-native-template.ps1 on that host builds the template again.
#[test]
fn a_native_executable_ends_at_end_without_class_terminate() {
    let directory = Directory::new("bundled");
    assert_eq!(directory.run(TRACER, None).unwrap(), ["start", "stopping"]);
}

/// cvr1 12:19 finding 2 (dc-5450l): a template that predates End's Class_Terminate action
/// refuses it and End goes on, so the objects End destroys would run Class_Terminate. A build
/// whose End can reach a Class_Terminate refuses such a template, the caller's own included;
/// without a Class_Terminate to suppress the old template's End is the same and builds.
#[test]
fn native_end_with_class_terminate_needs_a_template_with_the_end_action() {
    let directory = Directory::new("old-template");
    let template = directory.template_without_end_action();
    let error = directory
        .run(TRACER, Some(template.clone()))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Code:14:1:")
            && error.contains("Class_Terminate")
            && error.contains("predates it"),
        "{error}"
    );
    assert!(!directory.0.join("out").exists());
    let quiet = TRACER.replace("Private Sub Class_Terminate()", "Private Sub Report()");
    assert_eq!(
        directory.run(&quiet, Some(template)).unwrap(),
        ["start", "stopping"]
    );
}
