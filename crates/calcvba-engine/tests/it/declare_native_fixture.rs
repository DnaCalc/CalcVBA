//! Calls a locally compiled C library through the usual native Declare route.
#![cfg(any(all(target_os = "linux", target_arch = "x86_64"), target_os = "macos"))]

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

fn callback_policy(library: &Path) -> HostPolicy {
    let mut policy = faithful_policy();
    for (name, parameter) in [
        ("ProbeSort", 2),
        ("ProbeEnumerate", 0),
        ("ProbeFault", 0),
        ("ProbeNestOuter", 0),
        ("ProbeNestInner", 0),
        ("ProbeOtherThread", 0),
    ] {
        policy
            .synchronous_native_callbacks
            .insert((library.to_path_buf(), name.into(), parameter));
    }
    policy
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
    let missing = library
        .with_file_name("nat1_missing")
        .with_extension(std::env::consts::DLL_EXTENSION);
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

/// A record of floating-point fields alone comes back in other registers than the record of
/// `native_declare.bas`, and Apple's ARM convention packs small stack arguments that others
/// give eight bytes each.
#[test]
fn native_declare_returns_floating_records_and_passes_stack_arguments() {
    let fixture = Fixture::new();
    fixture.build("workbook", "nat1_declare", 0);
    let source = r#"Private Type PairRecord
    x As Double
    y As Double
End Type
Private Type QuadRecord
    a As Single
    b As Single
    c As Single
    d As Single
End Type
Private Type WideRecord
    a As Double
    b As Double
    c As Double
    d As Double
    e As Double
End Type
Private Declare PtrSafe Function NativePair Lib "nat1_declare.dll" Alias "ProbePairResult" (ByVal x As Double, ByVal y As Double) As PairRecord
Private Declare PtrSafe Function NativeQuad Lib "nat1_declare.dll" Alias "ProbeQuadResult" (ByVal first As Single) As QuadRecord
Private Declare PtrSafe Function NativeWide Lib "nat1_declare.dll" Alias "ProbeWideResult" (ByVal first As Double) As WideRecord
Private Declare PtrSafe Function NativeStack Lib "nat1_declare.dll" Alias "ProbeStack" (ByVal a As Long, ByVal b As Long, ByVal c As Long, ByVal d As Long, ByVal e As Long, ByVal f As Long, ByVal g As Long, ByVal h As Long, ByVal i As Byte, ByVal j As Integer, ByVal k As Byte, ByVal l As Long, ByVal m As Boolean, ByVal n As LongLong) As Long
Public result As String
Public Sub Main()
    Dim pair As PairRecord, quad As QuadRecord, wide As WideRecord
    pair = NativePair(1.5, -2.5)
    result = CStr(pair.x) & "," & CStr(pair.y)
    quad = NativeQuad(1.25)
    result = result & "|" & CStr(quad.a) & "," & CStr(quad.b) & "," & CStr(quad.c) & "," & CStr(quad.d)
    wide = NativeWide(3)
    result = result & "|" & CStr(wide.a) & "," & CStr(wide.e)
    result = result & "|" & CStr(NativeStack(1, 2, 3, 4, 5, 6, 7, 8, 250, -31000, 7, -2000000000, True, 9007199254740993^))
End Sub
"#;
    assert_result(
        source,
        HostPolicy {
            native_library_dirs: vec![fixture.0.join("workbook")],
            ..faithful_policy()
        },
        PolicyMode::Full,
        "1.5,-2.5|1.25,2.25,3.25,4.25|3,7|1",
    );
}

/// A library that is there and cannot be loaded, such as a Windows DLL or one for another
/// processor, is error 48; Windows says 53 for a library that is not there.
#[test]
fn a_library_that_cannot_be_loaded_is_error_48() {
    let fixture = Fixture::new();
    let directory = fixture.0.join("workbook");
    std::fs::create_dir(&directory).expect("create fixture library directory");
    let library = directory
        .join("nat1_broken")
        .with_extension(std::env::consts::DLL_EXTENSION);
    std::fs::write(library, b"MZ").expect("write the unloadable library");
    // A DLL beside the workbook is never tried.
    std::fs::write(directory.join("nat1_windows.dll"), b"MZ").expect("write the DLL");
    let policy = HostPolicy {
        native_library_dirs: vec![directory],
        ..faithful_policy()
    };
    for (name, expected) in [
        ("nat1_broken.dll", "48:0:0"),
        ("nat1_windows.dll", "53:0:0"),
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
fn native_callbacks_sort_enumerate_and_keep_the_caller_error() {
    let fixture = Fixture::new();
    let library = fixture.compile("native_callbacks.c", "", "nat1_callbacks", 0);
    let source = include_str!("../support/native_callbacks.bas")
        .replace("NAT1_LIBRARY", library.to_str().expect("fixture path"));
    assert_result(
        &source,
        callback_policy(&library),
        PolicyMode::Full,
        "-2,1,4,4|3:-2:4294967303;-1:4294967303;0:4294967303;|17|55:17:-2;-1;",
    );
}

/// A contract holds for the file that the Declare's Windows name finds, and for no other of that name.
#[test]
fn a_callback_contract_follows_the_library_that_a_windows_name_finds() {
    let fixture = Fixture::new();
    let library = fixture.compile("native_callbacks.c", "configured", "nat1_callbacks", 0);
    let source = include_str!("../support/native_callbacks.bas")
        .replace("NAT1_LIBRARY", "nat1_callbacks.dll");
    let mut policy = HostPolicy {
        native_library_dirs: vec![fixture.0.join("configured")],
        ..callback_policy(&library)
    };
    assert_result(
        &source,
        policy.clone(),
        PolicyMode::Full,
        "-2,1,4,4|3:-2:4294967303;-1:4294967303;0:4294967303;|17|55:17:-2;-1;",
    );
    fixture.compile("native_callbacks.c", "first", "nat1_callbacks", 0);
    policy
        .native_library_dirs
        .insert(0, fixture.0.join("first"));
    let probe = r#"Private Declare PtrSafe Function CallProbe Lib "nat1_callbacks.dll" Alias "ProbeFault" (ByVal visit As LongPtr) As Long
Public result As String

Private Function VisitItem(ByVal item As Long, ByVal context As LongPtr) As Long
    VisitItem = item
End Function

Public Sub Main()
    Dim value As Long
    value = 55
    On Error Resume Next
    value = CallProbe(AddressOf VisitItem)
    result = CStr(Err.Number) & ":" & CStr(value)
End Sub
"#;
    assert_result(probe, policy, PolicyMode::Full, "5:55");
}

/// A host can admit every function, as Excel does.
#[test]
fn a_host_can_let_every_function_take_address_of() {
    let fixture = Fixture::new();
    let library = fixture.compile("native_callbacks.c", "callbacks", "nat1_callbacks", 0);
    let source = include_str!("../support/native_callbacks.bas").replace(
        "NAT1_LIBRARY",
        library.to_str().expect("UTF-8 fixture path"),
    );
    let policy = HostPolicy {
        any_native_callback: true,
        ..faithful_policy()
    };
    assert_result(
        &source,
        policy,
        PolicyMode::Full,
        "-2,1,4,4|3:-2:4294967303;-1:4294967303;0:4294967303;|17|55:17:-2;-1;",
    );
}

#[test]
fn address_of_requires_a_synchronous_native_contract() {
    let fixture = Fixture::new();
    let library = fixture.compile("native_callbacks.c", "", "nat1_callbacks", 0);
    let source = r#"Private Declare PtrSafe Function CallProbe Lib "NAT1_LIBRARY" Alias "ProbeFault" (ByVal visit As LongPtr) As Long
Public result As String
Private visits As Long

Private Function VisitItem(ByVal item As Long, ByVal context As LongPtr) As Long
    visits = visits + 1
    VisitItem = item
End Function

Public Sub Main()
    Dim value As Long
    value = 55
    On Error Resume Next
    value = CallProbe(AddressOf VisitItem)
    result = CStr(Err.Number) & ":" & CStr(value) & ":" & CStr(visits)
End Sub
"#;
    assert_result(
        &source.replace("NAT1_LIBRARY", library.to_str().expect("fixture path")),
        faithful_policy(),
        PolicyMode::Full,
        "5:55:0",
    );
}

#[test]
fn nested_linked_callbacks_keep_their_own_signature() {
    use calcvba_symbol::manifest as sym;

    let fixture = Fixture::new();
    let library = fixture.compile("native_callbacks.c", "", "nat1_callbacks", 0);
    let project = |name: &str, kind, source: &str| sym::SymbolProjectManifest {
        project_name: name.into(),
        project_kind: kind,
        modules: vec![sym::ModuleUnit {
            module_name: "Callbacks".into(),
            module_kind: sym::ModuleKind::Procedural,
            attributes: sym::ModuleAttributes::named("Callbacks"),
            source: source.replace("NAT1_LIBRARY", library.to_str().expect("fixture path")),
        }],
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let inner = project(
        "Inner",
        sym::ProjectKind::Library,
        r#"Private Declare PtrSafe Function InnerCall Lib "NAT1_LIBRARY" Alias "ProbeNestInner" (ByVal visit As LongPtr) As LongLong
Private Function Callback(ByVal value As LongLong) As LongLong
    Callback = value + 1^
End Function

Public Function RunNested() As LongLong
    RunNested = InnerCall(AddressOf Callback)
End Function
"#,
    );
    let mut outer = project(
        "Outer",
        sym::ProjectKind::Source,
        r#"Private Declare PtrSafe Function OuterCall Lib "NAT1_LIBRARY" Alias "ProbeNestOuter" (ByVal visit As LongPtr) As Long
Public result As String
Private nested As LongLong

Private Function Callback(ByVal item As Long, ByVal context As LongPtr) As Long
    nested = RunNested()
    Callback = item
End Function

Public Sub Main()
    Dim value As Long
    value = OuterCall(AddressOf Callback)
    result = CStr(value) & ":" & CStr(nested)
End Sub
"#,
    );
    outer.references.push(sym::ProjectReference::Project {
        referenced_project_name: inner.project_name.clone(),
    });
    outer
        .reference_projects
        .push(sym::ReferencedProjectManifest {
            project_name: inner.project_name.clone(),
            project_kind: inner.project_kind,
            modules: inner.modules.clone(),
            conditional_constants: Default::default(),
            conditional_compilation_target: None,
        });
    let closure = [inner, outer];
    for (name, config) in [("vm3", HostConfig::vm3()), ("jit", HostConfig::jit())] {
        let mut engine = Engine::new(config);
        engine.set_host_policy(callback_policy(&library));
        let values = engine
            .execute_project_closure_with_variant_snapshot(&closure)
            .unwrap_or_else(|error| panic!("{name}: {error:?}"));
        let result = values
            .iter()
            .find_map(|value| value.as_bstr().map(|text| text.to_string()))
            .unwrap();
        assert_eq!(result, "9:4294967304", "{name}");
    }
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
        callback_policy(&library),
        PolicyMode::Full,
        "0:0",
    );
}
