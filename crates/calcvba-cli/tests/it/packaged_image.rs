//! Product CLI path: compile the top-level Exe extension once, remove source,
//! then execute the same artifact through each real backend in another process.
use std::{
    path::PathBuf,
    process::{Command, Output},
};

struct Workspace(PathBuf);
impl Workspace {
    fn new() -> Self {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("calcvba-image-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn top_level_exe_package_runs_without_source_and_rejects_corruption() {
    let workspace = Workspace::new();
    let project = workspace.0.join("Script.basproj");
    let source = workspace.0.join("Script.bas");
    let out = workspace.0.join("out");
    std::fs::write(&project, r#"<Project><PropertyGroup><ProjectName>Script</ProjectName><OutputType>Exe</OutputType></PropertyGroup><ItemGroup><Module Include="Script.bas" /></ItemGroup></Project>"#).unwrap();
    std::fs::write(&source, "Public result As Long\nresult = 42\n").unwrap();
    let build = cli(&[
        "build",
        project.to_str().unwrap(),
        "--target",
        "OxImage",
        "--out-dir",
        out.to_str().unwrap(),
    ]);
    assert!(
        build.status.success(),
        "build: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let image = out.join("Script.oxi");
    assert!(image.exists());
    std::fs::remove_file(source).unwrap();
    std::fs::remove_file(project).unwrap();
    for backend in ["vm3", "jit"] {
        let run = cli(&[
            "run-image",
            image.to_str().unwrap(),
            "--backend",
            backend,
            "--dump-values",
        ]);
        assert!(
            run.status.success(),
            "{backend}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert!(
            String::from_utf8_lossy(&run.stdout).contains("42"),
            "{backend}: {run:?}"
        );
    }
    std::fs::write(
        &image,
        br#"{"format":"bad","version":2,"entry":0,"programs":[]}"#,
    )
    .unwrap();
    for backend in ["vm3", "jit"] {
        let run = cli(&[
            "run-image",
            image.to_str().unwrap(),
            "--backend",
            backend,
            "--diagnostic-format",
            "json",
        ]);
        assert!(!run.status.success());
        assert!(String::from_utf8_lossy(&run.stderr).contains("RUN-E-IMAGE"));
    }
}

/// dc-gjggy: a library that lies beside the project, or beside the package, is found by its
/// plain name from any current folder.
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
fn a_declared_library_is_found_beside_the_project_and_the_package() {
    let workspace = Workspace::new();
    let path = |name: &str| workspace.0.join(name);
    let write = |name: &str, text: &str| std::fs::write(path(name), text).unwrap();
    write(
        "Beside.basproj",
        r#"<Project><PropertyGroup><ProjectName>Beside</ProjectName><OutputType>NativeLibrary</OutputType></PropertyGroup><ItemGroup><Module Include="Beside.bas" /><NativeExport Include="Twice"><Module>Beside</Module><Procedure>Twice</Procedure></NativeExport></ItemGroup></Project>"#,
    );
    write(
        "Beside.bas",
        "Public Function Twice(ByVal value As Long) As Long\n    Twice = value * 2\nEnd Function\n",
    );
    write(
        "Caller.basproj",
        r#"<Project><PropertyGroup><ProjectName>Caller</ProjectName><OutputType>Exe</OutputType></PropertyGroup><ItemGroup><Module Include="Caller.bas" /></ItemGroup></Project>"#,
    );
    write(
        "Caller.bas",
        "Private Declare PtrSafe Function Twice Lib \"Beside\" (ByVal value As Long) As Long\nPublic Sub Main()\n    Debug.Print \"twice \" & Twice(21)\nEnd Sub\n",
    );
    let folder = workspace.0.to_str().unwrap();
    for (project, target) in [
        ("Beside.basproj", "NativeLibrary"),
        ("Caller.basproj", "OxImage"),
    ] {
        let build = cli(&[
            "build",
            path(project).to_str().unwrap(),
            "--target",
            target,
            "--out-dir",
            folder,
        ]);
        assert!(build.status.success(), "{build:?}");
    }
    for (command, file) in [
        ("run-project", "Caller.basproj"),
        ("run-image", "Caller.oxi"),
    ] {
        let run = Command::new(env!("CARGO_BIN_EXE_calcvba-cli"))
            .args([command, path(file).to_str().unwrap()])
            .current_dir("/")
            .output()
            .unwrap();
        assert!(run.status.success(), "{command}: {run:?}");
        assert!(
            String::from_utf8_lossy(&run.stderr).contains("twice 42"),
            "{command}: {run:?}"
        );
    }
}
