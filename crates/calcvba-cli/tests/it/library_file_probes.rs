//! The vba-library file-system probes (the modules `vba_library_excel.rs` runs only on Windows)
//! on Linux in windows-faithful mode, through `calcvba-cli run-project`: C: is the project
//! folder and TEMP a folder under it, as the probes keep their files under %TEMP%\cvp-lib. Each
//! answer line is compared with Excel's `<Module>.excel.txt` on VM3 and the JIT.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::{fs, path::Path, process::Command};

/// The file-system probe modules (`WINDOWS_ONLY_PREFIX` in vba_library_excel.rs).
const MODULES: &[&str] = &[
    "P_ChDir",
    "P_ChDrive",
    "P_CurDir",
    "P_Dir",
    "P_EOF",
    "P_FileAttr",
    "P_FileCopy",
    "P_FileDateTime",
    "P_FileLen",
    "P_FreeFile",
    "P_GetAttr",
    "P_Kill",
    "P_Loc",
    "P_LOF",
    "P_MkDir",
    "P_Reset",
    "P_RmDir",
    "P_Seek",
    "P_SetAttr",
    "P_Input",
    "P_InputB",
    "P_Width",
];

/// Folder attributes of the machine the library was captured on: its %TEMP% folders read
/// 268435472 (0x10000010), where a fresh NTFS folder reads 16 (ww28, Excel 16.0.20625) as a
/// mapped Linux folder does. Windows captures of the high bit: dc-2r0xe.
const MACHINE_SPECIFIC: &[&str] = &[
    "P_GetAttr: GetAttr.6=Long:268435472",
    "P_GetAttr: GetAttr.16=Long:268435472",
    "P_MkDir: MkDir.1=String:[n1,268435472]",
];

fn case_number(line: &str) -> Option<u32> {
    line.split('=').next()?.rsplit('.').next()?.parse().ok()
}

fn run_module(probes: &Path, module: &str, backend: &str) -> String {
    let root = std::env::temp_dir().join(format!(
        "calcvba-file-probe-{module}-{backend}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("Temp")).unwrap();
    fs::write(
        root.join("Main.bas"),
        format!("Public Sub Main()\r\n    Debug.Print {module}.Run()\r\nEnd Sub\r\n"),
    )
    .unwrap();
    fs::copy(probes.join("ProbeFmt.bas"), root.join("ProbeFmt.bas")).unwrap();
    fs::copy(
        probes.join(format!("{module}.bas")),
        root.join(format!("{module}.bas")),
    )
    .unwrap();
    let project = root.join("Probe.basproj");
    fs::write(
        &project,
        format!(
            r#"<Project Sdk="CalcVBA.Sdk/0.1.0"><PropertyGroup><ProjectName>VBAProject</ProjectName><OutputType>Exe</OutputType></PropertyGroup><ItemGroup><Module Include="Main.bas" /><Module Include="ProbeFmt.bas" /><Module Include="{module}.bas" /></ItemGroup></Project>"#
        ),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args([
            "run-project",
            "--backend",
            backend,
            "--profile",
            crate::PROFILE,
            "--portability-mode",
            "windows-faithful",
        ])
        .arg(&project)
        .env("TMPDIR", root.join("Temp"))
        .env("HOME", &root)
        .current_dir(&root)
        .output()
        .unwrap();
    fs::remove_dir_all(&root).unwrap();
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn file_system_library_probes_match_excel_in_windows_faithful_mode() {
    let probes = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/excel-measurements/vba-library/probes");
    let mut wrong = Vec::new();
    let mut rows = 0;
    for backend in ["vm3", "jit"] {
        for module in MODULES {
            let answer = fs::read_to_string(probes.join(format!("{module}.excel.txt"))).unwrap();
            let text = run_module(&probes, module, backend);
            for (index, want) in answer.lines().enumerate() {
                rows += 1;
                let case = case_number(want).unwrap_or(index as u32 + 1);
                let have = text
                    .lines()
                    .find(|line| case_number(line) == Some(case))
                    .unwrap_or("<missing>");
                let entry = format!("{module}: {want}");
                let listed = MACHINE_SPECIFIC.contains(&entry.as_str());
                if (have != want) != listed {
                    // A listed row that now matches is reported too, so the list stays true.
                    wrong.push(format!("{backend} {entry} -- {have} (listed: {listed})"));
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {rows} file probe rows differ from Excel:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}
