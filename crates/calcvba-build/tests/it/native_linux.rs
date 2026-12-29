#![cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]

use crate::run_written;
use calcvba_build::{NativeLibraryBuildOptions, build_native_executable, build_native_library};
use std::{path::PathBuf, process::Command};

struct Directory(PathBuf);

impl Directory {
    fn new(case: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("calcvba-linux-{}-{case}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn project(&self, output_type: &str, exports: &str, source: &str) -> NativeLibraryBuildOptions {
        self.project_modules(output_type, exports, &[("Code.bas", source)])
    }

    /// A project of several files: `.bas` standard modules and `.cls` class modules.
    fn project_modules(
        &self,
        output_type: &str,
        exports: &str,
        modules: &[(&str, &str)],
    ) -> NativeLibraryBuildOptions {
        let project_path = self.0.join("Project.basproj");
        let items: String = modules
            .iter()
            .map(|(file, _)| {
                if file.ends_with(".cls") {
                    format!("<ClassModule Include=\"{file}\"/>")
                } else {
                    format!("<Module Include=\"{file}\"/>")
                }
            })
            .collect();
        std::fs::write(
            &project_path,
            format!(
                "<Project><PropertyGroup><OutputType>{output_type}</OutputType>                 <ProjectName>LinuxFixture</ProjectName></PropertyGroup>                 <ItemGroup>{items}{exports}</ItemGroup></Project>"
            ),
        )
        .unwrap();
        for (file, source) in modules {
            std::fs::write(self.0.join(file), source).unwrap();
        }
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
fn linux_library_exports_a_system_v_procedure_and_its_project_image() {
    use object::{Object, ObjectSection};

    let directory = Directory::new("library");
    let output = build_native_library(&directory.project(
        "NativeLibrary",
        "<NativeExport Include=\"Scale\"><Module>Code</Module><Procedure>Scale</Procedure>         <Ordinal>7</Ordinal></NativeExport>",
        r#"Private Declare PtrSafe Function ForeignPid Lib "libc" Alias "getpid" () As Long
Private Function Unused() As Long
    Unused = ForeignPid()
End Function
Public Function Scale(ByVal value As Double, ByRef factor As Long) As Double
    factor = factor + 1
    Scale = Sqr(value) * CDbl(factor)
End Function"#,
    ))
    .unwrap();
    assert_eq!(output.dll_path.extension().unwrap(), "so");
    let bytes = std::fs::read(&output.dll_path).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(file.format(), object::BinaryFormat::Elf);
    let mut names: Vec<_> = file
        .exports()
        .unwrap()
        .into_iter()
        .map(|export| std::str::from_utf8(export.name()).unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "CalcVbaFreeBstr",
            "CalcVbaGetLastError",
            "CalcVbaGetLastErrorHelp",
            "CalcVbaShutdown",
            "Scale"
        ]
    );
    assert!(file.section_by_name(".cvbframe").is_some());
    assert!(file.section_by_name(".eh_frame_hdr").is_some());
    let image = file.section_by_name(".cvbimg").unwrap().data().unwrap();
    assert_eq!(
        calcvba_ir::CalcImage::from_bytes(image)
            .unwrap()
            .programs
            .len(),
        1
    );
    let map = std::fs::read_to_string(&output.map_path).unwrap();
    assert!(map.contains("Scale\t7\tCode.Scale\t"), "{map}");

    use calcvba_com::windows_ffi_bridge::{OwnedLibrary, get_proc_address};
    let library = OwnedLibrary::load(output.dll_path.to_str().unwrap()).unwrap();
    let handle = library.handle();
    let scale = get_proc_address(handle, "Scale").unwrap();
    let error = get_proc_address(handle, "CalcVbaGetLastError").unwrap();
    let free = get_proc_address(handle, "CalcVbaFreeBstr").unwrap();
    let shutdown = get_proc_address(handle, "CalcVbaShutdown").unwrap();
    for helper in [
        "cvb_sqr_f64",
        "cvb_template_abi",
        "rt_add_i16",
        "cvb_free_bstr",
    ] {
        assert!(get_proc_address(handle, helper).is_err(), "{helper}");
    }
    // SAFETY: the live library supplies C ABI functions with the declared signatures.
    unsafe {
        let scale = std::mem::transmute::<usize, extern "C" fn(f64, &mut i32) -> f64>(scale);
        let error =
            std::mem::transmute::<usize, extern "C" fn(*mut *mut u16, *mut *mut u16) -> i32>(error);
        let free = std::mem::transmute::<usize, extern "C" fn(*mut u16)>(free);
        let shutdown = std::mem::transmute::<usize, extern "C" fn() -> i32>(shutdown);
        let mut factor = 13;
        assert_eq!(scale(9.0, &mut factor).to_bits(), 42.0f64.to_bits());
        assert_eq!(factor, 14);
        std::thread::spawn(move || {
            let mut factor = 13;
            assert_eq!(scale(9.0, &mut factor).to_bits(), 0.0f64.to_bits());
            assert_eq!(factor, 13);
            assert_eq!(shutdown(), 1444);
        })
        .join()
        .unwrap();
        assert_eq!(scale(-1.0, &mut factor).to_bits(), 0.0f64.to_bits());
        let mut source = std::ptr::null_mut();
        assert_eq!(error(&mut source, std::ptr::null_mut()), 5);
        let name = "LinuxFixture".encode_utf16().collect::<Vec<_>>();
        assert_eq!(std::slice::from_raw_parts(source, name.len()), name);
        free(source);
        assert_eq!(shutdown(), 0);
    }
}

#[test]
fn linux_executable_runs_main_and_reports_unhandled_errors() {
    let directory = Directory::new("executable");
    let source = "Public observed As String\nPublic Sub Main()\n                  observed = \"Linux native\"\nDebug.Print observed\nEnd Sub\n";
    for config in [
        calcvba_engine::HostConfig::vm3(),
        calcvba_engine::HostConfig::jit(),
    ] {
        let values = calcvba_engine::Engine::new(config)
            .execute_source_with_variant_snapshot_clean(source)
            .unwrap();
        assert!(
            values
                .iter()
                .filter_map(|v| v.as_bstr())
                .any(|v| v.to_string() == "Linux native")
        );
    }
    let options = directory.project("Exe", "", source);
    let output = build_native_executable(&options).unwrap();
    assert!(output.exe_path.extension().is_none());
    let result = run_written::output(&mut Command::new(&output.exe_path));
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8_lossy(&result.stderr).trim(),
        "Linux native"
    );

    std::fs::write(
        directory.0.join("Code.bas"),
        "Public Sub Main()\nErr.Raise 13\nEnd Sub\n",
    )
    .unwrap();
    let output = build_native_executable(&options).unwrap();
    let result = run_written::output(&mut Command::new(output.exe_path));
    assert!(!result.status.success(), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("VBA error 13 (LinuxFixture)"),
        "{result:?}"
    );
}

/// Debug.Print in a native executable lays out its print list as Print # does (dc-kp82z): `;`
/// adjacent, `,` to the next 14-column zone, a number with its sign space and trailing space,
/// Spc, and a trailing `;` that keeps the line open for the next Debug.Print.
#[test]
fn linux_executable_prints_a_print_list() {
    let directory = Directory::new("print-list");
    let options = directory.project(
        "Exe",
        "",
        "Public Sub Main()\n    Debug.Print \"a\"; \"b\", 1; Spc(2); \"c\";\n    Debug.Print -3\nEnd Sub\n",
    );
    let output = build_native_executable(&options).unwrap();
    let result = run_written::output(&mut Command::new(&output.exe_path));
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8_lossy(&result.stderr),
        "ab             1   c-3 \n"
    );
}

#[test]
fn linux_executable_rejects_an_invalid_strconv_locale() {
    let directory = Directory::new("strconv-locale");
    // P_StrConv.44 records error 5 for this explicit LCID.
    let options = directory.project(
        "Exe",
        "",
        r#"Public Sub Main()
    Dim v As Variant
    On Error Resume Next
    v = StrConv("abc", vbUpperCase, 99999)
    Debug.Print Err.Number
End Sub
"#,
    );
    let output = build_native_executable(&options).unwrap();
    let result = run_written::output(&mut Command::new(output.exe_path));
    assert!(result.status.success(), "{result:?}");
    assert_eq!(String::from_utf8_lossy(&result.stderr).trim(), "5");
}

#[test]
fn linux_scalar_exports_match_win64_fixture_through_both_declare_backends() {
    let directory = Directory::new("parity");
    let output = build_native_library(&NativeLibraryBuildOptions {
        project_path: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/native/scalars/NativeScalars.basproj"),
        out_dir: directory.0.clone(),
        template_path: None,
    })
    .unwrap();
    declare_parity(
        &output.dll_path,
        include_str!("../support/native_scalar_client.bas"),
        include_str!("../support/native_scalar_expected.txt"),
    );
}

#[test]
fn linux_numeric_boundary_widths_match_win64_fixture_through_both_declare_backends() {
    let directory = Directory::new("widths");
    let output = build_native_library(&NativeLibraryBuildOptions {
        project_path: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/native/widths/NativeWide.basproj"),
        out_dir: directory.0.clone(),
        template_path: None,
    })
    .unwrap();
    // Keep the width cases and their expected values. Replace the Win32
    // allocation and copy calls used by the fixture's returned-BSTR reader.
    let source = include_str!("../support/native_wide_client.bas")
        .replace(
            "Private Declare PtrSafe Function BStrLength Lib \"oleaut32\" Alias \"SysStringLen\" (ByVal text As LongPtr) As Long",
            "Private Function BStrLength(ByVal text As LongPtr) As Long\n             Dim byteCount As Long\n             If text <> 0 Then CopyBytes VarPtr(byteCount), text - 4, 4\n             BStrLength = byteCount \\ 2\nEnd Function",
        )
        .replace(
            "Lib \"oleaut32\" Alias \"SysFreeString\"",
            "Lib \"__DLL__\" Alias \"CalcVbaFreeBstr\"",
        )
        .replace(
            "Lib \"kernel32\" Alias \"RtlMoveMemory\"",
            "Lib \"libc.so.6\" Alias \"memmove\"",
        );
    declare_parity(
        &output.dll_path,
        &source,
        include_str!("../support/native_wide_expected.txt"),
    );
}

fn declare_parity(library: &std::path::Path, source: &str, expected: &str) {
    let source = source.replace("__DLL__", library.to_str().unwrap());
    let expected = expected.trim();
    for config in [
        calcvba_engine::HostConfig::vm3(),
        calcvba_engine::HostConfig::jit(),
    ] {
        let mut engine = calcvba_engine::Engine::new(config);
        engine.set_host_policy(calcvba_hal::model::HostPolicy::native());
        let values = engine
            .execute_source_with_variant_snapshot_clean(&source)
            .unwrap();
        assert!(
            values
                .iter()
                .filter_map(|v| v.as_bstr())
                .any(|v| v.to_string() == expected),
            "Declare results: {values:?}"
        );
    }
}

#[test]
fn linux_utf16_and_hresult_descriptor_controls_the_c_abi() {
    use calcvba_com::windows_ffi_bridge::{OwnedLibrary, get_proc_address};

    let directory = Directory::new("descriptor");
    let output = build_native_library(&directory.project(
        "NativeLibrary",
        "<NativeExport Include=\"ReadLength\"><Module>Code</Module><Procedure>ReadLength</Procedure>         <CallingConvention>Cdecl</CallingConvention><StringEncoding>Utf16</StringEncoding>         <ErrorPolicy>HResult</ErrorPolicy></NativeExport>",
        "Public Function ReadLength(ByVal text As String) As Long\n         If Len(text) = 0 Then Err.Raise 5\n         ReadLength = Len(text)\nEnd Function\n",
    ))
    .unwrap();
    let library = OwnedLibrary::load(output.dll_path.to_str().unwrap()).unwrap();
    let read = get_proc_address(library.handle(), "ReadLength").unwrap();
    let stop = get_proc_address(library.handle(), "CalcVbaShutdown").unwrap();
    // SAFETY: the tests use both fixed signatures, terminated UTF-16 and a live out pointer.
    unsafe {
        let read = std::mem::transmute::<usize, extern "C" fn(*const u16, &mut i32) -> i32>(read);
        let stop = std::mem::transmute::<usize, extern "C" fn() -> i32>(stop);
        let mut result = -1;
        let text = [0x03bb, 0xd835, 0xdd18, 0];
        assert_eq!(read(text.as_ptr(), &mut result), 0);
        assert_eq!(result, 3);
        assert_eq!(read(std::ptr::null(), &mut result) as u32, 0x800a0005);
        assert_eq!(result, 0);
        assert_eq!(stop(), 0);
    }
}

#[test]
fn linux_ansi_inputs_use_the_project_codepage() {
    use calcvba_com::windows_ffi_bridge::{OwnedLibrary, get_proc_address};

    let bytes = [0x82, 0xa0, 0];
    for (codepage, expected_len) in [(1252, 2), (932, 1)] {
        let directory = Directory::new(&format!("ansi-{codepage}"));
        let options = directory.project(
            "NativeLibrary",
            r#"<NativeExport Include="ReadLength"><Module>Code</Module><Procedure>ReadLength</Procedure><StringEncoding>Ansi</StringEncoding></NativeExport>"#,
            "Public Function ReadLength(ByVal text As String) As Long\nReadLength = Len(text)\nEnd Function\n",
        );
        let manifest = std::fs::read_to_string(&options.project_path).unwrap();
        std::fs::write(
            &options.project_path,
            manifest.replace(
                "</PropertyGroup>",
                &format!("<Codepage>{codepage}</Codepage></PropertyGroup>"),
            ),
        )
        .unwrap();
        let output = build_native_library(&options).unwrap();
        let library = OwnedLibrary::load(output.dll_path.to_str().unwrap()).unwrap();
        let read = get_proc_address(library.handle(), "ReadLength").unwrap();
        let stop = get_proc_address(library.handle(), "CalcVbaShutdown").unwrap();
        // SAFETY: the fixture exports these exact C signatures and bytes is NUL-terminated.
        unsafe {
            let read = std::mem::transmute::<usize, extern "C" fn(*const u8) -> i32>(read);
            let stop = std::mem::transmute::<usize, extern "C" fn() -> i32>(stop);
            assert_eq!(read(bytes.as_ptr()), expected_len);
            assert_eq!(read(std::ptr::null()), 0);
            assert_eq!(stop(), 0);
        }
    }
}

#[test]
fn linux_native_executable_calls_system_v_declarations() {
    let directory = Directory::new("declarations");
    let options = directory.project(
        "Exe",
        "",
        r#"Private Declare PtrSafe Function Fraction Lib "libm.so.6" Alias "modf" (ByVal n As Double, ByRef whole As Double) As Double
Private Declare PtrSafe Function CloseDescriptor Lib "libc.so.6" Alias "close" (ByVal n As Long) As Long
Private Declare PtrSafe Function MissingLibrary Lib "libcalcvba-vc2-absent.so" () As Long
Private Declare PtrSafe Function MissingSymbol Lib "libc.so.6" Alias "calcvba_vc2_absent" () As Long
Private Function Split(ByVal inputValue As Double, ByRef whole As Double) As Double
    Split = Fraction(inputValue, whole)
End Function
Public Sub Main()
    Dim whole As Double, part As Double, code As Long
    part = Split(3.25, whole)
    Debug.Print CStr(part) & "|" & CStr(whole)
    part = Split(7.5, whole)
    Debug.Print CStr(part) & "|" & CStr(whole)
    code = CloseDescriptor(-1)
    Debug.Print CStr(code) & "|" & CStr(Err.LastDllError)
    On Error Resume Next
    code = MissingLibrary()
    Debug.Print Err.Number
    code = MissingSymbol()
    Debug.Print Err.Number
End Sub
"#,
    );
    let output = build_native_executable(&options).unwrap();
    let result = run_written::output(&mut Command::new(output.exe_path));
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8_lossy(&result.stderr)
            .lines()
            .map(str::trim)
            .collect::<Vec<_>>(),
        ["0.25|3", "0.5|7", "-1|9", "53", "453"]
    );
}

/// dc-gjggy: a program finds a library by its plain name in its own folder, wherever it is
/// started, and a library that is there and unloadable is error 48.
#[test]
fn linux_native_executable_finds_a_library_beside_itself() {
    let library = Directory::new("beside-library");
    let built = build_native_library(&library.project(
        "NativeLibrary",
        "<NativeExport Include=\"Twice\"><Module>Code</Module><Procedure>Twice</Procedure></NativeExport>",
        "Public Function Twice(ByVal value As Long) As Long\n    Twice = value * 2\nEnd Function\n",
    ))
    .unwrap();
    let directory = Directory::new("beside-program");
    let output = build_native_executable(&directory.project(
        "Exe",
        "",
        r#"Private Declare PtrSafe Function Plain Lib "Beside" Alias "Twice" (ByVal value As Long) As Long
Private Declare PtrSafe Function Windows Lib "Beside.dll" Alias "Twice" (ByVal value As Long) As Long
Private Declare PtrSafe Function Named Lib "Beside.so" Alias "Twice" (ByVal value As Long) As Long
Private Declare PtrSafe Function Prefixed Lib "Other" Alias "Twice" (ByVal value As Long) As Long
Private Declare PtrSafe Function Broken Lib "Broken" (ByVal value As Long) As Long
Private Declare PtrSafe Function Absent Lib "Absent" (ByVal value As Long) As Long
Public Sub Main()
    Dim n As Long
    Debug.Print Plain(1) & "|" & Windows(2) & "|" & Named(3) & "|" & Prefixed(4)
    On Error Resume Next
    n = Broken(1)
    Debug.Print Err.Number
    n = Absent(1)
    Debug.Print Err.Number
End Sub
"#,
    ))
    .unwrap();
    let folder = output.exe_path.parent().unwrap();
    std::fs::copy(&built.dll_path, folder.join("Beside.so")).unwrap();
    std::fs::copy(&built.dll_path, folder.join("libOther.so")).unwrap();
    std::fs::write(folder.join("Broken.so"), "not a library").unwrap();
    let result = run_written::output(Command::new(&output.exe_path).current_dir("/"));
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8_lossy(&result.stderr)
            .lines()
            .map(str::trim)
            .collect::<Vec<_>>(),
        ["2|4|6|8", "48", "53"]
    );
}

/// A class's Variant field is Empty until something assigns it, takes `ReDim` and keeps the
/// bounds of an array assigned to it.
#[test]
fn linux_native_executable_redims_a_variant_field_of_a_class() {
    let directory = Directory::new("variant-field");
    let output = build_native_executable(&directory.project_modules(
        "Exe",
        "",
        &[
            (
                "Box.cls",
                "VERSION 1.0 CLASS\nBEGIN\n  MultiUse = -1\nEND\nAttribute VB_Name = \"Box\"\n\
                 Public Items As Variant\n\
                 Public Sub Fill()\n    ReDim Items(1 To 2)\n    Items(2) = \"two\"\n    \
                 ReDim Preserve Items(1 To 3)\nEnd Sub\n",
            ),
            (
                "Code.bas",
                "Attribute VB_Name = \"Code\"\nPublic Sub Main()\n    \
                 Dim b As New Box, a(3 To 9) As Variant\n    \
                 Debug.Print IsEmpty(b.Items)\n    b.Fill\n    \
                 Debug.Print LBound(b.Items) & \"|\" & UBound(b.Items) & \"|\" & b.Items(2)\n    \
                 b.Items = a\n    \
                 Debug.Print LBound(b.Items) & \"|\" & UBound(b.Items)\nEnd Sub\n",
            ),
        ],
    ))
    .unwrap();
    let result = run_written::output(&mut Command::new(output.exe_path));
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8_lossy(&result.stderr)
            .lines()
            .map(str::trim)
            .collect::<Vec<_>>(),
        ["True", "1|3|two", "3|9"]
    );
}

/// Without a window MsgBox answers the button that Enter presses and InputBox its default, and
/// the text is shown where Debug.Print goes.
#[test]
fn linux_native_executable_answers_a_message_box_with_its_default_button() {
    let directory = Directory::new("msgbox");
    let output = build_native_executable(&directory.project(
        "Exe",
        "",
        r#"Public Sub Main()
    Debug.Print MsgBox("Go on?", vbYesNo) & "|" & MsgBox("Sure?", vbYesNoCancel + vbDefaultButton2)
    Debug.Print InputBox("Name?", "Title", "Ada") & "|" & VarType(InputBox("Name?"))
End Sub
"#,
    ))
    .unwrap();
    let result = run_written::output(&mut Command::new(output.exe_path));
    assert!(result.status.success(), "{result:?}");
    let text = String::from_utf8_lossy(&result.stderr);
    let lines: Vec<_> = text.lines().map(str::trim).collect();
    assert!(lines.contains(&"6|7"), "{lines:?}");
    assert!(lines.contains(&"Ada|8"), "{lines:?}");
    assert!(
        lines.contains(&"[calcvba-hal] msg_box prompt=Go on? style=4 answer=6"),
        "{lines:?}"
    );
}

/// dc-nk6k4: a Public Declare is a project-wide name; the native executable calls it from
/// another module, bare and qualified by its module, as VM3 and the JIT do.
#[test]
fn linux_native_executable_calls_a_public_declare_from_another_module() {
    let directory = Directory::new("public-declare");
    let options = directory.project_modules(
        "Exe",
        "",
        &[
            (
                "Decls.bas",
                "Attribute VB_Name = \"Decls\"\n\
Public Declare PtrSafe Function AbsL Lib \"libc.so.6\" Alias \"abs\" (ByVal a As Long) As Long\n\
Declare PtrSafe Sub CopyMemory Lib \"libc.so.6\" Alias \"memcpy\" (ByRef dst As Any, ByRef src As Any, ByVal n As LongPtr)\n",
            ),
            (
                "Code.bas",
                "Attribute VB_Name = \"Code\"\n\
Public Sub Main()\n\
    Dim a As Long, b As Long, c As Long\n\
    b = 42\n\
    CopyMemory a, b, 4\n\
    Decls.CopyMemory c, a, 4\n\
    Debug.Print CStr(AbsL(-5)) & \"|\" & CStr(Decls.AbsL(-6)) & \"|\" & CStr(a) & \"|\" & CStr(c)\n\
End Sub\n",
            ),
        ],
    );
    let output = build_native_executable(&options).unwrap();
    let result = run_written::output(&mut Command::new(output.exe_path));
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8_lossy(&result.stderr)
            .lines()
            .map(str::trim)
            .collect::<Vec<_>>(),
        ["5|6|42|42"]
    );
}

#[derive(Default)]
struct Printed(std::sync::Mutex<Vec<String>>);

impl calcvba_hal::callbacks::HostCallbacks for Printed {
    fn on_msg_box(&self, _prompt: &str, style: i32) -> i32 {
        style.max(1)
    }
    fn on_input_box(&self, _prompt: &str, default: &str) -> String {
        default.to_string()
    }
    fn on_status_bar(&self, _text: &str) {}
    fn on_debug_print(&self, text: &str) {
        self.0.lock().unwrap().push(text.trim_end().to_string());
    }
}

/// dc-p55vb: End inside a Class_Terminate behaves in a native executable as on VM3 and the JIT:
/// it ends that handler, and later objects still run their Class_Terminate. (Whether Excel ends
/// the whole run there is rtb1 RUN-ON-WINDOWS W3.)
#[test]
fn linux_native_end_in_class_terminate_matches_vm3_and_jit() {
    let directory = Directory::new("end-in-terminate");
    let options = directory.project_modules(
        "Exe",
        "",
        &[
            (
                "Code.bas",
                "Attribute VB_Name = \"Code\"\n\
Public Sub Main()\n\
    Debug.Print \"start\"\n\
    Caller\n\
    Debug.Print \"after Caller\"\n\
    Dim k As Tracer\n\
    Set k = New Tracer\n\
    Set k = Nothing\n\
    Debug.Print \"second released\"\n\
End Sub\n\
Private Sub Caller()\n\
    On Error GoTo Handler\n\
    Dim t As Tracer\n\
    Set t = New Tracer\n\
    Set t = Nothing\n\
    Debug.Print \"released\"\n\
    Exit Sub\n\
Handler:\n\
    Debug.Print \"handler\"\n\
End Sub\n",
            ),
            (
                "Tracer.cls",
                "VERSION 1.0 CLASS\nBEGIN\n  MultiUse = -1  'True\nEND\n\
Attribute VB_Name = \"Tracer\"\n\
Private Sub Class_Terminate()\n\
    Debug.Print \"terminate\"\n\
    End\n\
    Debug.Print \"after End\"\n\
End Sub\n",
            ),
        ],
    );
    executable_matches_the_engines(&options);
}

/// dc-8svfs.8: an item of another class than `For Each`'s variable is error 13; after it `Resume
/// Next` goes on in the body for the first item, after the loop for a later one
/// (portable-host-cpa1 c7b-xml).
#[test]
fn linux_native_for_each_with_a_class_variable_matches_vm3_and_jit() {
    let directory = Directory::new("for-each-class");
    let options = directory.project_modules(
        "Exe",
        "",
        &[
            (
                "Code.bas",
                "Attribute VB_Name = \"Code\"\n\
Public Sub Main()\n\
    Visit Array(New A, New A)\n\
    Visit Array(New B, New A, New B, New A)\n\
    Dim x As A\n\
    On Error GoTo Handler\n\
    For Each x In Items(Array(New A, New B))\n\
        Debug.Print \"item\"\n\
    Next\n\
Handler:\n\
    Debug.Print Err.Number; Err.Description\n\
End Sub\n\
Private Function Items(list As Variant) As Collection\n\
    Dim one As Variant\n\
    Set Items = New Collection\n\
    For Each one In list\n\
        Items.Add one\n\
    Next\n\
End Function\n\
Private Sub Visit(list As Variant)\n\
    Dim x As A\n\
    On Error Resume Next\n\
    For Each x In Items(list)\n\
        Debug.Print \"inside\"; Err.Number; TypeName(x)\n\
        Err.Clear\n\
    Next\n\
    Debug.Print \"after\"; Err.Number\n\
    Err.Clear\n\
    Dim o As Object\n\
    For Each o In Items(Array(5, New A, 6))\n\
        Debug.Print \"object\"; Err.Number; TypeName(o)\n\
        Err.Clear\n\
    Next\n\
    Debug.Print \"after\"; Err.Number\n\
End Sub\n",
            ),
            ("A.cls", FOR_EACH_A),
            ("B.cls", FOR_EACH_B),
        ],
    );
    assert_eq!(
        executable_matches_the_engines(&options),
        [
            "inside 0 A",
            "inside 0 A",
            "after 0",
            "object 13 Nothing",
            "object 0 A",
            "after 13",
            "inside 13 Nothing",
            "inside 0 A",
            "after 13",
            "object 13 Nothing",
            "object 0 A",
            "after 13",
            "item",
            "13 Type mismatch",
        ]
    );
}

/// A class's public variables answer through an Object variable too: they convert what they are
/// given, take only what fits, and hide what is private.
#[test]
fn linux_native_public_variables_are_late_bound() {
    let directory = Directory::new("late-field");
    let options = directory.project_modules(
        "Exe",
        "",
        &[
            (
                "Code.bas",
                "Attribute VB_Name = \"Code\"\n\
Public Sub Main()\n\
    Dim r As Object, v As Variant, n As Long\n\
    Set r = New Rec\n\
    Debug.Print \"start\"; r.Value; \"[\"; r.Name; \"]\"; IsEmpty(r.Anything); r.Other Is Nothing\n\
    r.Value = 3: r.Name = 12: r.Anything = \"text\"\n\
    r.value = r.Value + 1.5\n\
    Debug.Print \"set\"; r.Value; r.Name; \" \"; r.Anything; \" \"; TypeName(r.Value); \" \"; TypeName(r.Name)\n\
    Set r.Other = New Other\n\
    r.Other.Value = 7: n = r.Other.Value\n\
    Debug.Print \"nested\"; n; TypeName(r.Other)\n\
    Set v = r: v.Value = \"8\"\n\
    Debug.Print \"variant\"; v.Value\n\
    CallByName r, \"Value\", VbLet, 9\n\
    Debug.Print \"by name\"; CallByName(r, \"Value\", VbGet)\n\
    Set r.Items = New Collection: r.Items.Add \"first\"\n\
    Debug.Print \"index \"; r.Items(1); r.Items.Count\n\
    On Error Resume Next\n\
    r.Value = \"text\": Say r.Value\n\
    r.Hidden = 1: Say r.Value\n\
    n = r.Hidden: Say n\n\
    r.Missing = 1: Say 0\n\
    Set r.Value = New Rec: Say r.Value\n\
    n = r.Value(1): Say n\n\
    Set r = Nothing: r.Value = 1: Say 0\n\
End Sub\n\
Private Sub Say(ByVal value As Variant)\n\
    Debug.Print \"error\"; Err.Number; value\n\
    Err.Clear\n\
End Sub\n",
            ),
            (
                "Rec.cls",
                "VERSION 1.0 CLASS\nBEGIN\n  MultiUse = -1\nEND\nAttribute VB_Name = \"Rec\"\n\
Public Value As Double\nPublic Name As String\nPublic Anything As Variant\n\
Public Other As Object\nPublic Items As Collection\nPrivate Hidden As Long\n",
            ),
            (
                "Other.cls",
                "VERSION 1.0 CLASS\nBEGIN\n  MultiUse = -1\nEND\nAttribute VB_Name = \"Other\"\n\
Private held As Long\n\
Public Property Get Value() As Variant\nValue = held\nEnd Property\n\
Public Property Let Value(ByVal v As Variant)\nheld = v * 10\nEnd Property\n",
            ),
        ],
    );
    let lines = executable_matches_the_engines(&options);
    assert_eq!(
        lines,
        [
            "start 0 []TrueTrue",
            "set 4.5 12 text Double String",
            "nested 70 Other",
            "variant 8",
            "by name 9",
            "index first 1",
            "error 13  9",
            "error 438  9",
            "error 438  70",
            "error 438  0",
            "error 438  9",
            "error 451  70",
            "error 91  0"
        ]
    );
}

/// A typed variable passed to a ByRef Variant parameter is the callee's own storage: it reads the
/// variable's type, an assignment converts to it, and one that does not convert raises there and
/// leaves the variable as it was. Direct and class calls, arrays, objects, aliases and handlers.
#[test]
fn linux_native_byref_variants_refer_to_typed_variables() {
    let directory = Directory::new("byref-variant");
    let options = directory.project_modules(
        "Exe",
        "",
        &[
            (
                "Code.bas",
                include_str!("../support/byref-variant/Code.bas"),
            ),
            ("Rec.cls", include_str!("../support/byref-variant/Rec.cls")),
        ],
    );
    let printed = executable_matches_the_engines(&options);
    assert!(
        printed.contains(&"error 13 Long 17".to_string()),
        "{printed:?}"
    );
}

/// A late-bound call converts a Variant for a ByVal parameter, and refuses a variable of another
/// type for a ByRef one (13), as `run` does.
#[test]
fn linux_native_late_calls_convert_and_refuse_as_the_engines_do() {
    let directory = Directory::new("late-types");
    let options = directory.project_modules(
        "Exe",
        "",
        &[
            (
                "Code.bas",
                "Attribute VB_Name = \"Code\"\n\
Public Sub Main()\n\
Dim r As Object, v As Variant, n As Long, d As Double, s As String, i As Integer, b As Boolean\n\
Dim a(2) As Integer, w As Variant\n\
Set r = New Rec\n\
On Error Resume Next\n\
v = 5: r.Bump v: Say \"long variant\", v\n\
v = \"7\": r.Bump v: Say \"text variant\", v\n\
v = 2.5: r.Bump v: Say \"double variant\", v\n\
v = \"x\": r.Bump v: Say \"bad text\", v\n\
v = Empty: r.Bump v: Say \"empty\", v\n\
v = Null: r.Bump v: Say \"null\", IsNull(v)\n\
d = 4.6: r.Bump d: Say \"double\", d\n\
i = 3: r.Bump i: Say \"integer\", i\n\
i = 32767: r.Bump i: Say \"integer over\", i\n\
s = \"12\": r.Bump s: Say \"string\", s\n\
b = True: r.Bump b: Say \"boolean\", b\n\
n = 8: r.Text n: Say \"long as text\", n\n\
v = 8: r.Text v: Say \"variant as text\", v\n\
v = 3: r.Dbl v: Say \"variant as double\", v\n\
v = 1: r.Flag v: Say \"variant as boolean\", v\n\
v = 36526: r.Day v: Say \"variant as date\", v\n\
v = 5: r.Fails v: Say \"fails\", v\n\
v = 1: r.Two v, v: Say \"alias\", v\n\
v = \"21\": Say \"function\", r.Twice(v)\n\
v = \"5\": r.Level = v: Say \"let\", v\n\
v = 40000: r.Level = v: Say \"let over\", v\n\
Set v = r: r.Bump v: Say \"object\", TypeName(v)\n\
Set v = r: Say \"byval object\", r.Twice(v)\n\
v = Array(1): r.Bump v: Say \"array\", TypeName(v)\n\
v = 5: CallByName r, \"Bump\", VbMethod, v: Say \"by name\", v\n\
End Sub\n\
Private Sub Say(ByVal what As String, ByVal value As Variant)\n\
Debug.Print what; Err.Number; TypeName(value); \" \"; value\n\
Err.Clear\n\
End Sub\n",
            ),
            (
                "Rec.cls",
                "VERSION 1.0 CLASS\n\
BEGIN\n\
MultiUse = -1\n\
END\n\
Attribute VB_Name = \"Rec\"\n\
Public Sub Bump(n As Long)\n\
n = n + 1\n\
End Sub\n\
Public Sub Text(s As String)\n\
s = s & \"!\"\n\
End Sub\n\
Public Sub Dbl(d As Double)\n\
d = d * 1.5\n\
End Sub\n\
Public Sub Flag(b As Boolean)\n\
b = Not b\n\
End Sub\n\
Public Sub Day(d As Date)\n\
d = d + 1\n\
End Sub\n\
Public Sub Any1(v As Variant)\n\
v = v & \"?\"\n\
End Sub\n\
Public Function Twice(ByVal n As Long) As Long\n\
Twice = n * 2\n\
End Function\n\
Public Property Let Level(ByVal n As Integer)\n\
Debug.Print \"level\"; n\n\
End Property\n\
Public Sub Fails(n As Long)\n\
n = 99\n\
Err.Raise 1000\n\
End Sub\n\
Public Sub Two(a As Long, b As Long)\n\
a = a + 1: b = b + 10\n\
End Sub\n",
            ),
        ],
    );
    let lines = executable_matches_the_engines(&options);
    assert!(
        lines.contains(&"long variant 13 Integer  5".to_string()),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"function 0 Long  42".to_string()),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"let over 6 Long  40000".to_string()),
        "{lines:?}"
    );
}

/// The classes that the host stands in for take late-bound calls in a program too, and a
/// program's standard streams are its own.
#[test]
fn linux_native_file_system_object_works() {
    let directory = Directory::new("file-system");
    let options = directory.project_modules(
        "Exe",
        "",
        &[("Code.bas", "Attribute VB_Name = \"Code\"\n\
Public Sub Main()\n\
Dim fso As Object, t As Object, f As Object, dir As String, x As Variant, n As Long, s As String, v As Variant, d As Object\n\
Set fso = CreateObject(\"Scripting.FileSystemObject\")\n\
dir = Environ$(\"TMPDIR\") & \"/calcvba-fs\"\n\
If fso.FolderExists(dir) Then fso.DeleteFolder dir\n\
Set f = fso.CreateFolder(dir)\n\
Debug.Print TypeName(fso); TypeName(f); f.Name; fso.FolderExists(dir)\n\
s = dir & \"/\" & \"a.txt\"\n\
Set t = fso.CreateTextFile(s, True)\n\
t.WriteLine \"one\": t.Write \"two\": t.Close\n\
Set t = fso.OpenTextFile(FileName:=s, IOMode:=1)\n\
Do Until t.AtEndOfStream: Debug.Print t.Line; t.ReadLine: Loop\n\
t.Close\n\
fso.CopyFile s, dir & \"/\" & \"b.txt\"\n\
fso.GetFile(s).Name = \"c.txt\"\n\
For Each x In fso.GetFolder(dir).Files\n\
n = n + x.Size: Debug.Print x.Name; TypeName(x)\n\
Next\n\
Debug.Print n; f.Files.Count; f.Files(\"b.txt\").Name; fso.GetExtensionName(f.Files(\"b.txt\"))\n\
Set v = f: Debug.Print (f = dir); (v & \"\" = dir); Len(v) = Len(dir)\n\
CallByName fso, \"DeleteFile\", VbMethod, dir & \"/\" & \"b.txt\"\n\
Debug.Print CallByName(f.Files, \"Count\", VbGet)\n\
On Error Resume Next\n\
Debug.Print fso.GetFile(\"missing\").Name: Debug.Print Err.Number; Err.Description; Err.Source: Err.Clear\n\
fso.NoSuch 1: Debug.Print Err.Number; Err.Description: Err.Clear\n\
s = fso: Debug.Print Err.Number: Err.Clear\n\
fso.Drives = 1: Debug.Print Err.Number: Err.Clear\n\
Set d = CreateObject(\"Scripting.Dictionary\"): d.Add f.Path, 2: Debug.Print d.Exists(dir); d(f.Path): d.CompareMode = 1: Debug.Print Err.Number: Err.Clear\n\
Set d = CreateObject(\"WScript.Shell\"): Debug.Print Err.Number: Err.Clear\n\
fso.DeleteFolder dir: Debug.Print fso.FolderExists(dir); Err.Number\n\
fso.GetStandardStream(1).WriteLine \"out\"\n\
fso.GetStandardStream(1).WriteLine fso.GetStandardStream(0).ReadLine\n\
End Sub\n")],
    );
    let output = build_native_executable(&options).unwrap();
    let files = directory.0.join("files");
    std::fs::create_dir(&files).unwrap();
    let input = directory.0.join("input");
    std::fs::write(&input, "hello\n").unwrap();
    let result = run_written::output(
        Command::new(output.exe_path)
            .env("TMPDIR", &files)
            .stdin(std::fs::File::open(&input).unwrap()),
    );
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8_lossy(&result.stdout).replace('\r', ""),
        "out\nhello\n"
    );
    let errors = String::from_utf8_lossy(&result.stderr);
    let lines: Vec<_> = errors.lines().map(str::trim).collect();
    assert_eq!(lines, FILE_SYSTEM);
}

const FILE_SYSTEM: &[&str] = &[
    "FileSystemObjectFoldercalcvba-fsTrue",
    "1 one",
    "2 two",
    "b.txtFile",
    "c.txtFile",
    "16  2 b.txttxt",
    "TrueTrueTrue",
    "1",
    "53 File not foundLinuxFixture",
    "438 Object doesn't support this property or method",
    "438",
    "438",
    "True 2",
    "5",
    "429",
    "False 0",
];

/// Excel stores the infinity in the element or field and raises the error after that, so an
/// index out of range (9) comes before the error of the expression.
#[test]
fn linux_native_failed_results_are_stored_before_their_error() {
    let directory = Directory::new("stored-first");
    let options = directory.project_modules(
        "Exe",
        "",
        &[
            (
                "Code.bas",
                "Attribute VB_Name = \"Code\"\n\
Private Type Pair\n\
    d As Double\n\
    s As Single\n\
End Type\n\
Public Sub Main()\n\
    Dim z As Double, big As Double, one As Double, x As Double, g As Single\n\
    Dim r(1 To 3) As Double, f(1 To 3) As Single, p As Pair, c As New Cell, i As Long\n\
    On Error Resume Next\n\
    big = 1E+300: one = 1: i = 9\n\
    x = big * big: Say x > big\n\
    g = big * one: x = g: Say x > big\n\
    r(1) = one / z: Say r(1) > big\n\
    r(i) = one / z: Say r(1) > big\n\
    f(2) = big * big: x = f(2): Say x > big\n\
    f(i) = big * big: Say x > big\n\
    p.d = one / z: x = p.d: Say x > big\n\
    p.s = big * big: x = p.s: Say x > big\n\
    c.Held = big * big: x = c.Held: Say x > big\n\
    c.Scaled one, z: x = c.Held: Say x > big\n\
    x = 7: x = (one / z) ^ -one: Say x = 0\n\
    x = 7: x = 2 ^ (one / z): Say x = 7\n\
    x = 7: x = (z / z) ^ 2: Say x = 7\n\
    r(3) = 7: r(3) = big * one: Say r(3) = big\n\
End Sub\n\
Private Sub Say(ByVal stored As Boolean)\n\
    Debug.Print Err.Number; stored\n\
    Err.Clear\n\
End Sub\n",
            ),
            (
                "Cell.cls",
                "VERSION 1.0 CLASS\nBEGIN\n  MultiUse = -1  'True\nEND\nAttribute VB_Name = \"Cell\"\n\
Public Held As Double\n\
Public Sub Scaled(ByVal a As Double, ByVal b As Double)\n\
    Held = 0\n\
    Held = a / b\n\
End Sub\n",
            ),
        ],
    );
    assert_eq!(
        executable_matches_the_engines(&options),
        [
            "6 True", "6 True", "11 True", "9 True", "6 True", "9 True", "11 True", "6 True",
            "6 True", "11 True", "11 True", "6 True", "6 True", "0 True",
        ]
    );
}

const FOR_EACH_A: &str = "VERSION 1.0 CLASS\nBEGIN\n  MultiUse = -1  'True\nEND\nAttribute VB_Name = \"A\"\nPublic X As Long\n";
const FOR_EACH_B: &str = "VERSION 1.0 CLASS\nBEGIN\n  MultiUse = -1  'True\nEND\nAttribute VB_Name = \"B\"\nPublic X As Long\n";

/// The lines the project prints on VM3, the JIT and as a native executable, all the same.
fn executable_matches_the_engines(options: &NativeLibraryBuildOptions) -> Vec<String> {
    let closure = calcvba_project::load_project_closure(&options.project_path).unwrap();
    let mut expected = None;
    for config in [
        calcvba_engine::HostConfig::vm3(),
        calcvba_engine::HostConfig::jit(),
    ] {
        let printed = std::sync::Arc::new(Printed::default());
        let mut engine = calcvba_engine::Engine::new(config);
        engine.set_host_callbacks(Some(printed.clone()));
        let _ = engine.execute_project_closure_with_variant_snapshot(&closure);
        drop(engine);
        let lines: Vec<String> = printed
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|line| line.trim().to_string())
            .collect();
        assert_eq!(*expected.get_or_insert_with(|| lines.clone()), lines);
    }
    let expected = expected.unwrap();
    let output = build_native_executable(options).unwrap();
    let result = run_written::output(&mut Command::new(output.exe_path));
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8_lossy(&result.stderr)
            .lines()
            .map(str::trim)
            .collect::<Vec<_>>(),
        expected
    );
    expected
}

/// dc-p55vb: End in a native export ends the call and resets the project, as `Session::call_bound`
/// does for a hosted run: the caller gets 0x800A9C68 (Excel's `Application.Run` error for a
/// procedure that ran End) and no value, and the next call sees module-level and Static
/// variables reset and the file End closed (opening #1 again is not error 55).
#[test]
fn linux_native_export_ends_the_call_and_resets_the_project_at_end() {
    use calcvba_com::windows_ffi_bridge::{OwnedLibrary, get_proc_address};

    let directory = Directory::new("export-end");
    let log = directory.0.join("ended.txt");
    let output = build_native_library(&directory.project(
        "NativeLibrary",
        "<NativeExport Include=\"Accumulate\"><Module>Code</Module><Procedure>Accumulate</Procedure>         <CallingConvention>Cdecl</CallingConvention><ErrorPolicy>HResult</ErrorPolicy></NativeExport>",
        &format!(
            "Private total As Long\n\
Public Function Accumulate(ByVal n As Long) As Long\n\
    Static calls As Long\n\
    calls = calls + 1\n\
    If calls = 1 Then Open \"{}\" For Output As #1\n\
    If n = 0 Then Finish\n\
    total = total + n\n\
    Accumulate = total * 100 + calls\n\
End Function\n\
Private Sub Finish()\n\
    On Error Resume Next\n\
    End\n\
End Sub\n",
            log.display()
        ),
    ))
    .unwrap();
    let library = OwnedLibrary::load(output.dll_path.to_str().unwrap()).unwrap();
    let accumulate = get_proc_address(library.handle(), "Accumulate").unwrap();
    let stop = get_proc_address(library.handle(), "CalcVbaShutdown").unwrap();
    // SAFETY: both fixed signatures and a live out pointer.
    unsafe {
        let accumulate =
            std::mem::transmute::<usize, extern "C" fn(i32, &mut i32) -> i32>(accumulate);
        let stop = std::mem::transmute::<usize, extern "C" fn() -> i32>(stop);
        let mut result = -1;
        assert_eq!(accumulate(5, &mut result), 0);
        assert_eq!(result, 501);
        assert_eq!(accumulate(7, &mut result), 0);
        assert_eq!(result, 1202);
        assert_eq!(accumulate(0, &mut result) as u32, 0x800a9c68);
        assert_eq!(result, 0);
        assert_eq!(accumulate(3, &mut result), 0);
        assert_eq!(result, 301);
        assert_eq!(stop(), 0);
    }
}

#[test]
fn linux_system_v_variant_by_value_matches_c_abi() {
    use calcvba_com::windows_ffi_bridge::{OwnedLibrary, get_proc_address};

    #[derive(Clone, Copy, Debug, PartialEq)]
    #[repr(C)]
    struct CVariant {
        kind: u16,
        reserved: [u16; 3],
        data: [u64; 2],
    }
    let directory = Directory::new("variant-by-value");
    let output = build_native_library(&directory.project(
        "NativeLibrary",
        "<NativeExport Include=\"AddValue\"><Module>Code</Module><Procedure>AddValue</Procedure></NativeExport>",
        r#"Public Function AddValue(ByVal inputValue As Variant, ByVal scale As Double, ByVal offset As Long) As Variant
    AddValue = CDbl(inputValue) * scale + CDbl(offset)
End Function
"#,
    ))
    .unwrap();
    let library = OwnedLibrary::load(output.dll_path.to_str().unwrap()).unwrap();
    let address = get_proc_address(library.handle(), "AddValue").unwrap();
    // SAFETY: the export descriptor uses the platform C ABI for its exact declared types.
    let call = unsafe {
        std::mem::transmute::<usize, extern "C" fn(CVariant, f64, i32) -> CVariant>(address)
    };
    let input = CVariant {
        kind: 5,
        reserved: [0; 3],
        data: [1.25f64.to_bits(), 0],
    };
    assert_eq!(
        call(input, 8.0, 7),
        CVariant {
            kind: 5,
            reserved: [0; 3],
            data: [17.0f64.to_bits(), 0]
        }
    );
    assert_eq!(
        std::thread::spawn(move || call(input, 8.0, 7))
            .join()
            .unwrap(),
        CVariant {
            kind: 0,
            reserved: [0; 3],
            data: [0; 2]
        }
    );
    declare_parity(
        &output.dll_path,
        r#"Private Declare PtrSafe Function NativeAdd Lib "__DLL__" Alias "AddValue" (ByVal inputValue As Variant, ByVal scale As Double, ByVal offset As Long) As Variant
Public result As String
Public Sub Main()
    Dim v As Variant
    v = NativeAdd(1.25, 8, 7)
    result = TypeName(v) & "|" & CStr(v)
End Sub
"#,
        "Double|17",
    );
}

#[test]
fn linux_hresult_record_export_copies_owned_fields() {
    use calcvba_com::windows_ffi_bridge::{OwnedLibrary, get_proc_address};
    use std::ptr;

    #[repr(C)]
    struct Row {
        number: i32,
        text: *mut u16,
    }
    let directory = Directory::new("record-out");
    let output = build_native_library(&directory.project(
        "NativeLibrary",
        r#"<NativeExport Include="Adjust"><Module>Code</Module><Procedure>Adjust</Procedure><ErrorPolicy>HResult</ErrorPolicy></NativeExport><NativeExport Include="Label"><Module>Code</Module><Procedure>Label</Procedure></NativeExport>"#,
        r#"Public Type DataRow
    number As Long
    text As String
End Type
Public Function Adjust(ByRef row As DataRow) As DataRow
    Dim copy As DataRow
    copy = row
    copy.number = copy.number + 7
    copy.text = copy.text & "!"
    Adjust = copy
End Function
Public Function Label() As String
    Label = "alpha"
End Function
"#,
    ))
    .unwrap();
    let library = OwnedLibrary::load(output.dll_path.to_str().unwrap()).unwrap();
    let address = |name| get_proc_address(library.handle(), name).unwrap();
    // SAFETY: the finalized exports use these C signatures, and the records
    // have initialized scalar and BSTR fields at the expected ABI offsets.
    unsafe {
        let adjust = std::mem::transmute::<usize, extern "C" fn(&mut Row, &mut Row) -> i32>(
            address("Adjust"),
        );
        let label = std::mem::transmute::<usize, extern "C" fn() -> *mut u16>(address("Label"));
        let free =
            std::mem::transmute::<usize, extern "C" fn(*mut u16)>(address("CalcVbaFreeBstr"));
        let mut input = Row {
            number: 10,
            text: label(),
        };
        let mut result = Row {
            number: 0,
            text: ptr::null_mut(),
        };
        assert_eq!(adjust(&mut input, &mut result), 0);
        assert_eq!((input.number, result.number), (10, 17));
        assert!(!input.text.is_null() && !result.text.is_null());
        assert_ne!(input.text, result.text);
        assert_eq!(
            String::from_utf16_lossy(std::slice::from_raw_parts(input.text, 5)),
            "alpha"
        );
        assert_eq!(
            String::from_utf16_lossy(std::slice::from_raw_parts(result.text, 6)),
            "alpha!"
        );
        free(input.text);
        free(result.text);
    }
}

#[test]
fn linux_record_results_follow_system_v_register_and_memory_classes() {
    use calcvba_com::windows_ffi_bridge::{OwnedLibrary, get_proc_address};

    #[repr(C)]
    #[derive(Debug, PartialEq)]
    struct Mixed {
        count: i32,
        amount: f64,
    }
    #[repr(C)]
    #[derive(Debug, PartialEq)]
    struct Pair {
        first: i64,
        second: i64,
    }
    #[repr(C)]
    #[derive(Debug, PartialEq)]
    struct Wide {
        first: i64,
        second: i64,
        third: i64,
    }
    let directory = Directory::new("record-by-value");
    let output = build_native_library(&directory.project(
        "NativeLibrary",
        r#"<NativeExport Include="MakeMixed"><Module>Code</Module><Procedure>MakeMixed</Procedure></NativeExport><NativeExport Include="MakePair"><Module>Code</Module><Procedure>MakePair</Procedure></NativeExport><NativeExport Include="MakeWide"><Module>Code</Module><Procedure>MakeWide</Procedure></NativeExport>"#,
        r#"Public Type MixedResult
    count As Long
    amount As Double
End Type
Public Type PairResult
    first As LongLong
    second As LongLong
End Type
Public Type WideResult
    first As LongLong
    second As LongLong
    third As LongLong
End Type
Public Function MakeMixed(ByVal amount As Double) As MixedResult
    Dim value As MixedResult
    value.count = 7
    value.amount = amount
    MakeMixed = value
End Function
Public Function MakePair(ByVal second As LongLong) As PairResult
    Dim value As PairResult
    value.first = -9
    value.second = second
    MakePair = value
End Function
Public Function MakeWide(ByVal third As LongLong) As WideResult
    Dim value As WideResult
    value.first = 3
    value.second = -4
    value.third = third
    MakeWide = value
End Function
"#,
    ))
    .unwrap();
    let library = OwnedLibrary::load(output.dll_path.to_str().unwrap()).unwrap();
    let address = |name| get_proc_address(library.handle(), name).unwrap();
    // SAFETY: these C structs match the exported VBA layouts and calling convention.
    let (mixed, pair, wide) = unsafe {
        (
            std::mem::transmute::<usize, extern "C" fn(f64) -> Mixed>(address("MakeMixed")),
            std::mem::transmute::<usize, extern "C" fn(i64) -> Pair>(address("MakePair")),
            std::mem::transmute::<usize, extern "C" fn(i64) -> Wide>(address("MakeWide")),
        )
    };
    assert_eq!(
        mixed(1.25),
        Mixed {
            count: 7,
            amount: 1.25
        }
    );
    assert_eq!(
        pair(2147483648),
        Pair {
            first: -9,
            second: 2147483648
        }
    );
    assert_eq!(
        wide(2147483648),
        Wide {
            first: 3,
            second: -4,
            third: 2147483648
        }
    );
    assert_eq!(
        std::thread::spawn(move || wide(2147483648)).join().unwrap(),
        Wide {
            first: 0,
            second: 0,
            third: 0
        }
    );
    declare_parity(
        &output.dll_path,
        r#"Public Type MixedResult
    count As Long
    amount As Double
End Type
Private Declare PtrSafe Function MakeMixed Lib "__DLL__" (ByVal amount As Double) As MixedResult
Public observation As String
Public Sub Main()
    Dim value As MixedResult
    value = MakeMixed(1.25)
    observation = CStr(value.count) & "|" & CStr(value.amount)
End Sub
"#,
        "7|1.25",
    );
}

#[test]
fn linux_native_byref_safearray_retains_rank_and_element_storage() {
    use calcvba_com::windows_ffi_bridge::{OwnedLibrary, get_proc_address};
    use calcvba_runtime::{
        Variant,
        safe_array::{SafeArray, SafeArrayBound},
    };
    use std::ffi::c_void;

    let directory = Directory::new("ranked-array");
    let output = build_native_library(&directory.project(
        "NativeLibrary",
        r#"<NativeExport Include="AddItem"><Module>Code</Module><Procedure>AddItem</Procedure></NativeExport>"#,
        r#"Public Function AddItem(ByRef items() As Long) As Long
    Dim first As Long, second As Long
    first = LBound(items, 1)
    second = LBound(items, 2)
    items(first, second) = items(first, second) + 7
    AddItem = UBound(items, 1) * 10 + UBound(items, 2)
End Function
"#,
    ))
    .unwrap();
    let library = OwnedLibrary::load(output.dll_path.to_str().unwrap()).unwrap();
    let address = get_proc_address(library.handle(), "AddItem").unwrap();
    // SAFETY: the exported function takes an initialized SAFEARRAY* cell for Long().
    let call =
        unsafe { std::mem::transmute::<usize, extern "C" fn(&mut *mut c_void) -> i32>(address) };
    let array = SafeArray::from_typed_variants_nd(
        vec![
            SafeArrayBound {
                lower: -2,
                count: 2,
            },
            SafeArrayBound { lower: 4, count: 3 },
        ],
        3,
        (10..16).map(Variant::from_i32).collect(),
    )
    .unwrap();
    let original = array.raw_safearray_ptr();
    let mut argument = original;
    assert_eq!(call(&mut argument), -4);
    assert_eq!(argument, original);
    assert_eq!(array.i32_element(0).unwrap(), Some(17));
    assert_eq!(array.i32_element(1).unwrap(), Some(11));
    declare_parity(
        &output.dll_path,
        r#"Private Declare PtrSafe Function AddItem Lib "__DLL__" (ByRef items() As Long) As Long
Public observation As String
Public Sub Main()
    Dim items() As Long, bounds As Long
    ReDim items(-2 To -1, 4 To 6)
    items(-2, 4) = 10
    bounds = AddItem(items)
    observation = CStr(bounds) & "|" & CStr(items(-2, 4))
End Sub
"#,
        "-4|17",
    );
}

#[test]
fn linux_native_redim_preserve_keeps_descriptor_and_payload() {
    use calcvba_com::windows_ffi_bridge::{OwnedLibrary, get_proc_address};
    use calcvba_runtime::safe_array::{SafeArray, SafeArrayBound};
    use std::ffi::c_void;

    let directory = Directory::new("redim");
    let output = build_native_library(&directory.project(
        "NativeLibrary",
        r#"<NativeExport Include="Grow"><Module>Code</Module><Procedure>Grow</Procedure></NativeExport><NativeExport Include="LocalArray"><Module>Code</Module><Procedure>LocalArray</Procedure></NativeExport>"#,
        r#"Public Function Grow(ByRef items() As Long) As Long
    ReDim Preserve items(-2 To -1, 4 To 7)
    items(-1, 7) = items(-1, 6) + 2
    Grow = items(-1, 7)
End Function
Public Function LocalArray() As Long
    Dim values() As Long
    ReDim values(0 To 2)
    values(2) = 40
    ReDim Preserve values(0 To 3)
    values(3) = 2
    LocalArray = values(2) + values(3)
End Function
"#,
    ))
    .unwrap();
    let library = OwnedLibrary::load(output.dll_path.to_str().unwrap()).unwrap();
    let address = |name| get_proc_address(library.handle(), name).unwrap();
    // SAFETY: the function descriptors expose these exact native signatures.
    let (grow, local) = unsafe {
        (
            std::mem::transmute::<usize, extern "C" fn(&mut *mut c_void) -> i32>(address("Grow")),
            std::mem::transmute::<usize, extern "C" fn() -> i32>(address("LocalArray")),
        )
    };
    let mut array = SafeArray::from_zeroed_typed_scalars_nd(
        vec![
            SafeArrayBound {
                lower: -2,
                count: 2,
            },
            SafeArrayBound { lower: 4, count: 3 },
        ],
        3,
    )
    .unwrap();
    assert!(array.set_i32_element(5, 40).unwrap());
    let original = array.raw_safearray_ptr();
    let mut argument = original;
    assert_eq!(grow(&mut argument), 42);
    assert_eq!(argument, original);
    assert_eq!(array.i32_element(5).unwrap(), Some(40));
    assert_eq!(array.i32_element(7).unwrap(), Some(42));
    assert_eq!(local(), 42);
}

#[test]
fn linux_native_executable_can_be_rebuilt_while_the_old_image_runs() {
    use std::{
        io::{BufRead, BufReader, Write},
        process::Stdio,
    };

    let directory = Directory::new("republish-executable");
    let options = directory.project(
        "Exe",
        "",
        r#"Private Declare PtrSafe Function ReadByte Lib "libc.so.6" Alias "read" (ByVal fd As Long, ByRef value As Byte, ByVal count As LongPtr) As LongPtr
Public Sub Main()
    Dim value As Byte, received As LongPtr
    Debug.Print "running"
    received = ReadByte(0, value, 1)
    Debug.Print "old"
End Sub
"#,
    );
    let output = build_native_executable(&options).unwrap();
    let mut old_image = run_written::spawn(
        Command::new(&output.exe_path)
            .stdin(Stdio::piped())
            .stderr(Stdio::piped()),
    );
    let mut stderr = BufReader::new(old_image.stderr.take().unwrap());
    let mut ready = String::new();
    stderr.read_line(&mut ready).unwrap();
    assert_eq!(ready.trim(), "running");
    std::fs::write(
        directory.0.join("Code.bas"),
        "Public Sub Main()\nDebug.Print \"new\"\nEnd Sub\n",
    )
    .unwrap();
    let rebuilt = build_native_executable(&options);
    old_image.stdin.take().unwrap().write_all(&[0]).unwrap();
    let mut old_result = String::new();
    stderr.read_line(&mut old_result).unwrap();
    assert!(old_image.wait().unwrap().success());
    assert_eq!(old_result.trim(), "old");
    let rebuilt = rebuilt.unwrap();
    let new_image = run_written::output(&mut Command::new(rebuilt.exe_path));
    assert!(new_image.status.success(), "{new_image:?}");
    assert_eq!(String::from_utf8_lossy(&new_image.stderr).trim(), "new");
}

/// The project of `native_projects.rs`: two references that share one leaf project, whose text
/// results reach a Variant.
#[test]
fn a_project_diamond_shares_its_leaf_and_error_sources() {
    use calcvba_com::windows_ffi_bridge::{OwnedLibrary, get_proc_address};

    let directory = Directory::new("diamond");
    let output = build_native_library(&NativeLibraryBuildOptions {
        project_path: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/support/native_projects/Root.basproj"),
        out_dir: directory.0.join("out"),
        template_path: None,
    })
    .unwrap();
    let library = OwnedLibrary::load(output.dll_path.to_str().unwrap()).unwrap();
    let entry = |name| get_proc_address(library.handle(), name).unwrap();
    // SAFETY: the live library supplies C ABI functions with these signatures; `Probe` returns
    // a BSTR this test frees.
    unsafe {
        let probe = std::mem::transmute::<usize, extern "C" fn() -> *mut u16>(entry("Probe"));
        let error = std::mem::transmute::<usize, extern "C" fn(*mut *mut u16, *mut *mut u16) -> i32>(
            entry("CalcVbaGetLastError"),
        );
        let free = std::mem::transmute::<usize, extern "C" fn(*mut u16)>(entry("CalcVbaFreeBstr"));
        let shutdown =
            std::mem::transmute::<usize, extern "C" fn() -> i32>(entry("CalcVbaShutdown"));
        for _ in 0..2 {
            let text = probe();
            assert_eq!(error(std::ptr::null_mut(), std::ptr::null_mut()), 0);
            assert!(!text.is_null());
            let units = text.cast::<u32>().sub(1).read() as usize / 2;
            assert_eq!(
                String::from_utf16_lossy(std::slice::from_raw_parts(text, units)),
                "1:2:0:9|3:2:11:Token:False:True:1:6:Leaf#7:4:11:Token:False:True:2:6:Leaf"
            );
            free(text);
        }
        assert_eq!(shutdown(), 0);
    }
}
