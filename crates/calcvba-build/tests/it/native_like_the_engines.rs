//! Native executables print what the same project prints on VM3 and the JIT, on Windows and Linux.
#![cfg(any(
    all(windows, target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")
))]

use crate::run_written;
use calcvba_build::{NativeLibraryBuildOptions, build_native_executable};
use std::{path::PathBuf, process::Command};

struct Directory(PathBuf);

impl Directory {
    fn new(case: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("calcvba-alike-{}-{case}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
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
                "<Project><PropertyGroup><OutputType>{output_type}</OutputType>                 <ProjectName>Fixture</ProjectName></PropertyGroup>                 <ItemGroup>{items}{exports}</ItemGroup></Project>"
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
fn native_end_in_class_terminate_matches_vm3_and_jit() {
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
fn native_for_each_with_a_class_variable_matches_vm3_and_jit() {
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
fn native_public_variables_are_late_bound() {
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
fn native_byref_variants_refer_to_typed_variables() {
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

/// An element or a record's field passed to a ByRef Variant parameter: the callee converts what it
/// assigns to the element's type, and an error is the callee's.
#[test]
fn native_byref_variants_have_the_type_of_an_element_or_field() {
    let directory = Directory::new("byref-fields");
    let options = directory.project_modules(
        "Exe",
        "",
        &[(
            "Code.bas",
            include_str!("../support/byref-variant/Fields.bas"),
        )],
    );
    let printed = executable_matches_the_engines(&options);
    assert!(
        printed.contains(&"error in callee 13 Long  12".to_string()),
        "{printed:?}"
    );
}

/// What a fixed-length string, element or field holds after a call that changes it through a
/// ByRef Variant parameter, and one variable passed twice, as Excel 16.0.20729 answers.
#[test]
fn native_fixed_length_strings_change_through_a_byref_variant_as_in_excel() {
    let directory = Directory::new("fixed-text");
    let options = directory.project_modules(
        "Exe",
        "",
        &[
            ("Code.bas", include_str!("../support/fixed-text/Code.bas")),
            (
                "Setter.cls",
                include_str!("../support/fixed-text/Setter.cls"),
            ),
        ],
    );
    let excel: Vec<_> = include_str!("../support/fixed-text/excel.tsv")
        .lines()
        .collect();
    assert_eq!(executable_matches_the_engines(&options), excel);
}

/// Fixed-length strings in arrays and records: null characters at first, and the variable's length
/// after a ByRef String parameter gave them a longer text.
#[test]
fn native_fixed_length_strings_keep_their_length() {
    let directory = Directory::new("fixed-strings");
    let options = directory.project_modules(
        "Exe",
        "",
        &[(
            "Code.bas",
            include_str!("../support/native_fixed_strings.bas"),
        )],
    );
    let printed = executable_matches_the_engines(&options);
    for line in ["[ab xyz]", "<ab >", "<q   >", "3  4  4", "2  0", "<k > 2"] {
        assert!(printed.contains(&line.to_string()), "{line}: {printed:?}");
    }
}

/// Texts, numbers and other values assigned to a variable of each type: the value or the error.
#[test]
fn native_assignments_convert_as_the_engines_do() {
    let directory = Directory::new("conversions");
    let options = directory.project_modules(
        "Exe",
        "",
        &[(
            "Code.bas",
            include_str!("../support/native_conversions.bas"),
        )],
    );
    let printed = executable_matches_the_engines(&options);
    assert!(
        printed.contains(&"'1d3' Long  1000  0".to_string()),
        "{printed:?}"
    );
}

/// MSForms's DataObject, which the engine answers for where Microsoft's is not installed, goes
/// through a program's own cells as its project's objects do.
#[test]
fn native_data_object_goes_through_the_clipboard() {
    let directory = Directory::new("data-object");
    let options = directory.project_modules(
        "Exe",
        "<COMReference Include=\"MSForms\"><Guid>{0D452EE1-E08F-101A-852E-02608C4D0BB4}</Guid>\
         <VersionMajor>2</VersionMajor><VersionMinor>0</VersionMinor><Lcid>0</Lcid></COMReference>",
        &[(
            "Code.bas",
            "Attribute VB_Name = \"Code\"\n\
Public Sub Main()\n\
Dim d As New MSForms.DataObject, o As Object, v\n\
d.SetText \"caf\" & ChrW$(233)\n\
d.PutInClipboard\n\
Set o = CreateObject(\"new:{1C3B4210-F441-11CE-B9EA-00AA006B1A69}\")\n\
o.GetFromClipboard\n\
Set v = o\n\
Debug.Print TypeName(v) & \"|\" & v.GetText & \"|\" & v.GetFormat(1) & \"|\" & (d Is v) & (o Is v)\n\
Set o = GetObject(\"New:{1C3B4210-F441-11CE-B9EA-00AA006B1A69}\")\n\
On Error Resume Next\n\
v = o.GetText\n\
Debug.Print Err.Number\n\
End Sub\n",
        )],
    );
    assert_eq!(
        executable_matches_the_engines(&options),
        ["IDataAutoWrapper|caf\u{e9}|True|FalseTrue", "-2147221404"]
    );
}

/// A late-bound call converts a Variant for a ByVal parameter, and refuses a variable of another
/// type for a ByRef one (13), as `run` does.
#[test]
fn native_late_calls_convert_and_refuse_as_the_engines_do() {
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

/// Excel stores the infinity in the element or field and raises the error after that, so an
/// index out of range (9) comes before the error of the expression.
#[test]
fn native_failed_results_are_stored_before_their_error() {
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
