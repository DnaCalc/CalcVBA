#![cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
//! dc-a7niy: native (AOT) build bugs claimed by the architecture review (dc-qgjfq).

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
