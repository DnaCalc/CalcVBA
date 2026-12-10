//! Calls a locally compiled C library through the usual native Declare route.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use calcvba_engine::{Engine, HostConfig};
use calcvba_hal::{AuditHandle, Capability, Decision, PolicyHost, PolicyMode, model::HostPolicy};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "calcvba-native-declare-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).expect("create native Declare test directory");
        Self(root)
    }

    fn build(&self, directory: &str, name: &str, marker: i32) -> PathBuf {
        self.compile("native_declare.c", directory, name, marker)
    }

    fn compile(&self, filename: &str, directory: &str, name: &str, marker: i32) -> PathBuf {
        let directory = self.0.join(directory);
        std::fs::create_dir_all(&directory).expect("create fixture library directory");
        let output = directory
            .join(name)
            .with_extension(std::env::consts::DLL_EXTENSION);
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/support")
            .join(filename);
        let compile = Command::new(std::env::var_os("CC").unwrap_or_else(|| "cc".into()))
            .args([
                "-shared", "-fPIC", "-pthread", "-std=c11", "-Wall", "-Wextra", "-Werror",
            ])
            .arg(format!("-DPROBE_MARKER={marker}"))
            .arg(source)
            .arg("-o")
            .arg(&output)
            .output()
            .expect("run the C compiler for the native Declare fixture");
        assert!(
            compile.status.success(),
            "fixture C compiler failed: {}",
            String::from_utf8_lossy(&compile.stderr)
        );
        output
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn assert_result(source: &str, policy: HostPolicy, mode: PolicyMode, expected: &str) {
    for (name, config) in [("vm3", HostConfig::vm3()), ("jit", HostConfig::jit())] {
        let mut engine = Engine::new(config);
        engine.set_host_policy(policy.clone());
        let audit = AuditHandle::default();
        engine.wrap_host_services(|host| {
            PolicyHost::with_mode(host, mode)
                .with_audit(audit.clone())
                .into_host()
        });
        let values = engine
            .execute_source_with_variant_snapshot_clean(source)
            .unwrap_or_else(|error| panic!("{name}: {error:?}"));
        let result = values
            .iter()
            .find_map(|value| value.as_bstr().map(|text| text.to_string()))
            .expect("result string");
        assert_eq!(result, expected, "{name}");
        if mode == PolicyMode::Safe {
            let records = audit.drain().records;
            assert!(
                records.iter().any(|record| {
                    record.capability == Capability::Ffi && record.decision == Decision::Denied
                }),
                "{name} audit: {records:?}"
            );
        }
    }
}

fn faithful_policy() -> HostPolicy {
    HostPolicy {
        windows_faithful: true,
        ..HostPolicy::native()
    }
}

fn probe_long(library: &str) -> String {
    format!(
        r#"Private Declare PtrSafe Function NativeLong Lib "{library}" Alias "ProbeLong" (ByVal x As Long) As Long
Public result As String
Public Sub Main()
    Dim n As Long, osError As Long
    On Error Resume Next
    n = NativeLong(41)
    osError = Err.LastDllError
    result = CStr(Err.Number) & ":" & CStr(n) & ":" & CStr(osError)
End Sub
"#
    )
}

#[test]
fn unguarded_faithful_declare_calls_the_given_native_library() {
    let fixture = Fixture::new();
    let library = fixture.build("", "nat1_declare", 0);
    assert_result(
        &probe_long(library.to_str().expect("fixture path")),
        faithful_policy(),
        PolicyMode::Full,
        "0:42:1234",
    );
}

#[test]
fn guarded_declare_refuses_the_same_native_library_and_audits_it() {
    let fixture = Fixture::new();
    let library = fixture.build("", "nat1_declare", 0);
    assert_result(
        &probe_long(library.to_str().expect("fixture path")),
        faithful_policy(),
        PolicyMode::Safe,
        "53:0:0",
    );
}

#[test]
fn windows_library_names_search_configured_directories_in_order() {
    let fixture = Fixture::new();
    fixture.build("workbook", "nat1_declare", 0);
    fixture.build("workbook", "libnat1_declare", 100);
    fixture.build("configured", "nat1_declare", 200);
    fixture.build("configured", "libnat1_fallback", 300);
    let policy = HostPolicy {
        native_library_dirs: vec![fixture.0.join("workbook"), fixture.0.join("configured")],
        ..faithful_policy()
    };
    for (name, expected) in [
        ("nat1_declare.DLL", "0:42:1234"),
        ("nat1_fallback", "0:342:1234"),
        ("nat1_missing.dll", "53:0:0"),
    ] {
        assert_result(
            &probe_long(name),
            policy.clone(),
            PolicyMode::Full,
            expected,
        );
    }
}

#[test]
fn native_declare_passes_vba_storage_and_keeps_native_results() {
    let fixture = Fixture::new();
    let library = fixture.build("workbook", "nat1_declare", 0);
    let missing = library.with_file_name("nat1_missing.so");
    let source = include_str!("../support/native_declare.bas")
        .replace("NAT1_LIBRARY", "nat1_declare.dll")
        .replace(
            "NAT1_MISSING_LIBRARY",
            missing.to_str().expect("fixture path"),
        );
    assert_result(
        &source,
        HostPolicy {
            native_library_dirs: vec![fixture.0.join("workbook")],
            ..faithful_policy()
        },
        PolicyMode::Full,
        "1|1:Abc:deF|1:21|1:77|True|3:19|42:1234|453|53",
    );
}

#[test]
fn native_callbacks_sort_enumerate_and_keep_the_caller_error() {
    let fixture = Fixture::new();
    let library = fixture.compile("native_callbacks.c", "", "nat1_callbacks", 0);
    let source = include_str!("../support/native_callbacks.bas")
        .replace("NAT1_LIBRARY", library.to_str().expect("fixture path"));
    assert_result(
        &source,
        faithful_policy(),
        PolicyMode::Full,
        "-2,1,4,4|3:-2:4294967303;-1:4294967303;0:4294967303;|17|0:0",
    );
}

#[test]
fn native_callback_on_another_thread_cannot_enter_vba() {
    let fixture = Fixture::new();
    let library = fixture.compile("native_callbacks.c", "", "nat1_callbacks", 0);
    let source = r#"Private Declare PtrSafe Function OtherThread Lib "NAT1_LIBRARY" Alias "ProbeOtherThread" (ByVal visit As LongPtr) As Long
Public result As String
Private calls As Long
Private Function VisitItem(ByVal item As Long, ByVal context As LongPtr) As Long
    calls = calls + 1
    VisitItem = item
End Function
Public Sub Main()
    Dim value As Long
    value = OtherThread(AddressOf VisitItem)
    result = CStr(value) & ":" & CStr(calls)
End Sub
"#;
    assert_result(
        &source.replace("NAT1_LIBRARY", library.to_str().expect("fixture path")),
        faithful_policy(),
        PolicyMode::Full,
        "0:0",
    );
}
