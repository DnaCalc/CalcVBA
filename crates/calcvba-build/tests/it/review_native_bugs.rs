#![cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
//! dc-a7niy: native (AOT) build bugs claimed by the architecture review (dc-qgjfq).

use crate::run_written;
use calcvba_build::{NativeLibraryBuildOptions, build_native_executable};
use std::path::PathBuf;

struct Directory(PathBuf);

impl Directory {
    fn new(case: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("calcvba-review-{}-{case}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn run(&self, source: &str) -> std::process::Output {
        let output = build_native_executable(&self.options(source)).unwrap();
        run_written::output(&mut std::process::Command::new(output.exe_path))
    }

    fn options(&self, source: &str) -> NativeLibraryBuildOptions {
        let project_path = self.0.join("Project.basproj");
        std::fs::write(
            &project_path,
            "<Project><PropertyGroup><OutputType>Exe</OutputType><ProjectName>ReviewFixture</ProjectName></PropertyGroup><ItemGroup><Module Include=\"Code.bas\"/></ItemGroup></Project>",
        )
        .unwrap();
        std::fs::write(self.0.join("Code.bas"), source).unwrap();
        NativeLibraryBuildOptions {
            project_path,
            out_dir: self.0.join("out"),
            template_path: None,
        }
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn omitted_paramarray_element_does_not_panic_the_native_build() {
    let directory = Directory::new("paramarray-missing");
    let options = directory.options(
        "Public Sub PA(ParamArray a() As Variant)\n    Debug.Print UBound(a)\nEnd Sub\nPublic Sub Main()\n    PA 1, , 3\nEnd Sub\n",
    );
    // The omitted element is a Missing constant; building the program must either succeed or
    // report an error, never panic in the AOT lowering.
    let built = std::panic::catch_unwind(|| build_native_executable(&options).map(|_| ()));
    assert!(built.is_ok(), "the native build panicked");
}

#[test]
fn native_arrays_copy_box_and_return() {
    let directory = Directory::new("arrays");
    let result = directory.run(
        "Public Function MakeA() As Long()\n    Dim a(1 To 3) As Long\n    a(2) = 7\n    MakeA = a\nEnd Function\nPublic Function Boxed() As Variant\n    Dim a(1 To 2) As Long\n    a(1) = 5\n    Boxed = a\nEnd Function\nPublic Sub Main()\n    Dim b() As Long\n    b = MakeA()\n    Dim c() As Long\n    c = b\n    Dim v As Variant\n    v = Boxed()\n    Debug.Print b(2) & \",\" & c(2) & \",\" & IsArray(v) & \",\" & UBound(c)\nEnd Sub\n",
    );
    assert!(result.status.success(), "{result:?}");
    assert_eq!(String::from_utf8_lossy(&result.stderr).trim(), "7,7,True,3");
}

#[test]
fn native_paramarray_collects_arguments_and_writes_through_byref_aliases() {
    let directory = Directory::new("paramarray");
    let result = directory.run(
        "Public Function Sum(ParamArray a() As Variant) As Long\n    Dim i As Long, t As Long\n    For i = LBound(a) To UBound(a)\n        t = t + a(i)\n    Next i\n    Sum = t\nEnd Function\nPublic Sub Bump(ParamArray a() As Variant)\n    a(0) = a(0) + 1\nEnd Sub\nPublic Function Count(ParamArray a() As Variant) As Long\n    Count = UBound(a) - LBound(a) + 1\nEnd Function\nPublic Sub Main()\n    Dim x As Long\n    x = 5\n    Bump x\n    Debug.Print Sum(1, 2, 3) & \",\" & x & \",\" & Count() & \",\" & Count(7, 8)\nEnd Sub\n",
    );
    assert!(result.status.success(), "{result:?}");
    assert_eq!(String::from_utf8_lossy(&result.stderr).trim(), "6,6,0,2");
}
