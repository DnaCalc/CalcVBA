//! What `calcvba-cli build` says of a project it cannot build: the file and line of the code
//! at fault, and what code that only works inside Excel would need.
#![cfg(all(any(windows, target_os = "linux"), target_arch = "x86_64"))]

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Project(PathBuf);

impl Project {
    fn new(name: &str, items: &str, files: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir().join(format!(
            "calcvba-build-errors-{name}-{}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        for (file, text) in files {
            fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            fs::write(root.join(file), text).unwrap();
        }
        fs::write(
            root.join("P.basproj"),
            format!(
                "<Project Sdk=\"CalcVBA.Sdk\"><PropertyGroup><OutputType>Exe</OutputType>\
                 <ProjectName>P</ProjectName></PropertyGroup><ItemGroup>{items}</ItemGroup></Project>"
            ),
        )
        .unwrap();
        Self(root)
    }

    fn build(&self, target: &str, format: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .arg("build")
            .arg(self.0.join("P.basproj"))
            .args([
                "--target",
                target,
                "--diagnostic-format",
                format,
                "--out-dir",
            ])
            .arg(self.0.join("out"))
            .output()
            .unwrap()
    }

    fn error(&self, target: &str) -> serde_json::Value {
        let output = self.build(target, "json");
        assert_eq!(output.status.code(), Some(1));
        let report: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
        report["diagnostics"][0].clone()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn assert_place(error: &serde_json::Value, file: &Path, line: u32, column: u32) {
    let source = &error["source"];
    let found = fs::canonicalize(source["file"].as_str().unwrap()).unwrap();
    assert_eq!(found, fs::canonicalize(file).unwrap());
    assert_eq!(
        source["module"],
        file.file_stem().unwrap().to_str().unwrap()
    );
    assert_eq!(
        (&source["line"], &source["column"]),
        (&line.into(), &column.into()),
        "{error}"
    );
}

#[test]
fn a_compile_error_has_its_file_and_line_in_modules_and_classes() {
    let main = "Attribute VB_Name = \"Main\"\r\nOption Explicit\r\nSub Main()\r\n    Dim c As New Counter\r\n    c.Add\r\nEnd Sub\r\n";
    let class = "VERSION 1.0 CLASS\r\nBEGIN\r\n  MultiUse = -1  'True\r\nEND\r\nAttribute VB_Name = \"Counter\"\r\nOption Explicit\r\nPublic Sub Add()\r\n    total = 1\r\nEnd Sub\r\n";
    let items = "<Module Include=\"Main.bas\"/><ClassModule Include=\"Counter.cls\"/>";
    let project = Project::new(
        "class",
        items,
        &[("Main.bas", main), ("Counter.cls", class)],
    );
    for target in ["Exe", "OxImage"] {
        let error = project.error(target);
        assert_eq!(error["message"], "Variable not defined: total");
        assert_place(&error, &project.0.join("Counter.cls"), 8, 5);
    }
    let human = String::from_utf8(project.build("Exe", "human").stderr).unwrap();
    assert!(human.contains("Counter.cls:8:5"), "{human}");

    fs::write(
        project.0.join("Counter.cls"),
        class.replace("total", "Dim total: total"),
    )
    .unwrap();
    fs::write(
        project.0.join("Main.bas"),
        main.replace("c.Add", "missing = c"),
    )
    .unwrap();
    assert_place(&project.error("Exe"), &project.0.join("Main.bas"), 5, 5);
}

/// A Lib.basproj with Lib/Sheets.bas and `items`.
fn library(items: &str) -> String {
    format!(
        "<Project Sdk=\"CalcVBA.Sdk\"><PropertyGroup><OutputType>Library</OutputType>\
         <ProjectName>Lib</ProjectName></PropertyGroup><ItemGroup>\
         <Module Include=\"Lib/Sheets.bas\"/>{items}</ItemGroup></Project>"
    )
}

// Both projects have a module Sheets with a procedure Fill.
#[test]
fn an_error_with_a_referenced_project_is_in_the_file_of_the_project_that_has_it() {
    let excel = "<COMReference Include=\"Excel\"><Guid>00020813-0000-0000-C000-000000000046</Guid>\
        <Intrinsic>true</Intrinsic></COMReference>";
    let items = format!(
        "<Module Include=\"Main.bas\"/><Module Include=\"Sheets.bas\"/>\
         <ProjectReference Include=\"Lib.basproj\"/>{excel}"
    );
    let main = "Attribute VB_Name = \"Main\"\r\nSub Main()\r\n    P.Sheets.Show\r\n    Lib.Sheets.Show\r\nEnd Sub\r\n";
    let sheets = |comment: &str, fill: &str| {
        format!(
            "Attribute VB_Name = \"Sheets\"\r\nOption Explicit\r\n{comment}Public Sub Show()\r\n    Fill\r\nEnd Sub\r\n\
             Private Sub Fill()\r\n    {fill}\r\nEnd Sub\r\n"
        )
    };
    let fine = "Dim x As Long: x = 1";
    let needs_excel = "Range(\"A1\").Value = 1";
    for (name, own, referenced, bad, line) in [
        ("referenced", fine, needs_excel, "Lib/Sheets.bas", 7),
        ("referring", needs_excel, fine, "Sheets.bas", 6),
    ] {
        let project = Project::new(
            name,
            &items,
            &[
                ("Main.bas", main),
                ("Sheets.bas", &sheets("", own)),
                ("Lib/Sheets.bas", &sheets("' Shown last.\r\n", referenced)),
                ("Lib.basproj", &library(excel)),
            ],
        );
        let error = project.error("Exe");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("uses Excel's own objects"), "{message}");
        assert!(!message.contains("__OxVba"), "{message}");
        assert_place(&error, &project.0.join(bad), line, 1);

        fs::write(
            project.0.join("Lib/Sheets.bas"),
            sheets("' Shown last.\r\n", "total = 1"),
        )
        .unwrap();
        for target in ["Exe", "OxImage"] {
            let error = project.error(target);
            assert_eq!(error["message"], "Variable not defined: total");
            assert_place(&error, &project.0.join("Lib/Sheets.bas"), 8, 5);
        }
    }
}

// The error comes before the build makes or registers anything.
#[test]
fn a_com_servers_compile_error_has_its_file_and_line() {
    let class = "VERSION 1.0 CLASS\r\nBEGIN\r\n  MultiUse = -1  'True\r\nEND\r\nAttribute VB_Name = \"Counter\"\r\nOption Explicit\r\nPublic Sub Add()\r\n    total = 1\r\nEnd Sub\r\n";
    let project = Project::new("com-server", "", &[("Counter.cls", class)]);
    fs::write(
        project.0.join("P.basproj"),
        "<Project Sdk=\"CalcVBA.Sdk\"><PropertyGroup><OutputType>ComServer</OutputType>\
         <ProjectName>P</ProjectName></PropertyGroup>\
         <ItemGroup><ClassModule Include=\"Counter.cls\"/></ItemGroup></Project>",
    )
    .unwrap();
    let error = project.error("ComServer");
    assert_eq!(
        error["message"],
        "WrappedComServer build failed: Variable not defined: total"
    );
    assert_place(&error, &project.0.join("Counter.cls"), 8, 5);
}

#[test]
fn an_error_about_no_place_has_none() {
    let main = "Attribute VB_Name = \"Main\"\r\nSub Other()\r\nEnd Sub\r\n";
    let project = Project::new(
        "none",
        "<Module Include=\"Main.bas\"/>",
        &[("Main.bas", main)],
    );
    let error = project.error("Exe");
    assert!(error.get("source").is_none(), "{error}");
}

#[test]
fn code_that_needs_excel_around_it_is_told_so() {
    let main =
        "Attribute VB_Name = \"Main\"\r\nSub Main()\r\n    Range(\"A1\").Value = 1\r\nEnd Sub\r\n";
    let items = "<Module Include=\"Main.bas\"/><COMReference Include=\"Excel\">\
        <Guid>00020813-0000-0000-C000-000000000046</Guid><Intrinsic>true</Intrinsic></COMReference>";
    let project = Project::new("excel", items, &[("Main.bas", main)]);
    let error = project.error("Exe");
    let message = error["message"].as_str().unwrap();
    assert!(
        message.contains("uses Excel's own objects")
            && message.contains("CreateObject(\"Excel.Application\")"),
        "{message}"
    );
    assert_place(&error, &project.0.join("Main.bas"), 2, 1);
}

/// docs/reviews/codex/build-comment.md on branch codex/findings.
#[test]
fn a_refused_procedure_is_found_where_it_is_declared() {
    let excel = "<COMReference Include=\"Excel\"><Guid>00020813-0000-0000-C000-000000000046</Guid>\
        <Intrinsic>true</Intrinsic></COMReference>";
    let items = format!("<Module Include=\"Notes.bas\"/><Module Include=\"Sheets.bas\"/>{excel}");
    let sheets = "Attribute VB_Name = \"Sheets\"\r\n\
        Sub Main()\r\n    Fill\r\nEnd Sub\r\n\
        Private Sub _\r\n    Fill()\r\n    Range(\"A1\").Value = 1\r\nEnd Sub\r\n";
    for (at, other) in [
        "' Sub Fill updates the daily total.",
        "Rem Sub Fill updates the daily total.",
        "Private Const HelpText As String = \"Sub Fill updates the daily total.\"",
        "Private Sub Fill()\r\nEnd Sub",
    ]
    .into_iter()
    .enumerate()
    {
        let notes = format!("Attribute VB_Name = \"Notes\"\r\n{other}\r\n");
        let project = Project::new(
            &format!("declared-{at}"),
            &items,
            &[("Notes.bas", &notes), ("Sheets.bas", sheets)],
        );
        let error = project.error("Exe");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("procedure Fill:"),
            "{error}"
        );
        assert_place(&error, &project.0.join("Sheets.bas"), 5, 1);
    }
}
