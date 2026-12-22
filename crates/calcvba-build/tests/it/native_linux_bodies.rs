#![cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
//! Sub Main bodies compiled into the Linux PIE template print the same text
//! that VM3 and the JIT leave in `observed`.

use crate::run_written;
use calcvba_build::{NativeLibraryBuildOptions, build_native_executable};
use std::{path::PathBuf, process::Command};

struct Directory(PathBuf);

impl Directory {
    fn new(case: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "calcvba-linux-bodies-{}-{case}",
            std::process::id()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `body` fills `observed`; the executable prints it.
fn agrees(case: &str, declarations: &str, body: &str, expected: &str) {
    let source = format!(
        "Option Explicit\nPublic observed As String\n{declarations}\nPublic Sub Main()\n{body}\nDebug.Print observed\nEnd Sub\n"
    );
    for config in [
        calcvba_engine::HostConfig::vm3(),
        calcvba_engine::HostConfig::jit(),
    ] {
        let values = calcvba_engine::Engine::new(config)
            .execute_source_with_variant_snapshot_clean(&source)
            .unwrap_or_else(|error| panic!("{case}: {error:?}"));
        let strings: Vec<_> = values
            .iter()
            .filter_map(|v| v.as_bstr())
            .map(|v| v.to_string())
            .collect();
        assert!(
            strings.iter().any(|v| v == expected),
            "{case}: interpreter and JIT must give {expected:?}, got {strings:?}"
        );
    }
    let directory = Directory::new(case);
    let project_path = directory.0.join("Project.basproj");
    std::fs::write(
        &project_path,
        "<Project><PropertyGroup><OutputType>Exe</OutputType><ProjectName>LinuxBodies</ProjectName></PropertyGroup><ItemGroup><Module Include=\"Code.bas\"/></ItemGroup></Project>",
    )
    .unwrap();
    std::fs::write(directory.0.join("Code.bas"), &source).unwrap();
    let output = build_native_executable(&NativeLibraryBuildOptions {
        project_path,
        out_dir: directory.0.join("out"),
        template_path: None,
    })
    .unwrap_or_else(|error| panic!("{case}: {error}"));
    let result = run_written::output(&mut Command::new(&output.exe_path));
    assert!(result.status.success(), "{case}: {result:?}");
    assert_eq!(
        String::from_utf8_lossy(&result.stderr).trim(),
        expected,
        "{case}"
    );
}

/// Nothing where an operator or a conversion wants a value: error 13 in arithmetic, 91 in
/// every other operator and value-reading function, before Null is looked at.
#[test]
fn nothing_in_operators_and_conversions() {
    agrees(
        "nothing",
        "",
        "Dim z As Variant, o As Object, n As Variant, s As String\nSet z = Nothing\nOn Error Resume Next\nn = z + 1: observed = CStr(Err.Number): Err.Clear\nn = 1 - z: observed = observed & \":\" & CStr(Err.Number): Err.Clear\nn = z * 2: observed = observed & \":\" & CStr(Err.Number): Err.Clear\nn = z / 2: observed = observed & \":\" & CStr(Err.Number): Err.Clear\nn = z \\ 2: observed = observed & \":\" & CStr(Err.Number): Err.Clear\nn = z Mod 2: observed = observed & \":\" & CStr(Err.Number): Err.Clear\nn = z ^ 2: observed = observed & \":\" & CStr(Err.Number): Err.Clear\ns = z & \"x\": observed = observed & \"|\" & CStr(Err.Number): Err.Clear\ns = \"x\" & z: observed = observed & \":\" & CStr(Err.Number): Err.Clear\nn = (z < 1): observed = observed & \"|\" & CStr(Err.Number): Err.Clear\nn = (z = \"a\"): observed = observed & \":\" & CStr(Err.Number): Err.Clear\nn = z And 1: observed = observed & \"|\" & CStr(Err.Number): Err.Clear\nn = z Or 1: observed = observed & \":\" & CStr(Err.Number): Err.Clear\nn = Not z: observed = observed & \":\" & CStr(Err.Number): Err.Clear\nn = -z: observed = observed & \":\" & CStr(Err.Number): Err.Clear\ns = CStr(z): observed = observed & \"|\" & CStr(Err.Number): Err.Clear\ns = CStr(o): observed = observed & \":\" & CStr(Err.Number): Err.Clear\nn = Len(z): observed = observed & \":\" & CStr(Err.Number): Err.Clear\nn = Abs(z): observed = observed & \":\" & CStr(Err.Number): Err.Clear\nn = z Like \"x\": observed = observed & \":\" & CStr(Err.Number): Err.Clear\nn = o + 1: observed = observed & \"|\" & CStr(Err.Number): Err.Clear\nn = z + Null: observed = observed & \":\" & CStr(Err.Number): Err.Clear\nn = Null + z: observed = observed & \":\" & CStr(Err.Number): Err.Clear\nn = Null & z: observed = observed & \":\" & CStr(Err.Number): Err.Clear\nOn Error GoTo 0",
        "13:13:13:13:13:13:13|91:91|91:91|91:91:91:91|91:91:91:91:91|91:13:13:91",
    );
}

/// Excel's base.mul and Calls.sum.3 (conformance/excel-measurements/extended-precision), and the
/// errors of typed Double expressions.
#[test]
fn typed_doubles_keep_64_bits_until_they_are_stored() {
    agrees(
        "typed-doubles",
        "Private Function Say(ByVal c As String, ByVal x As Double) As Double\nobserved = observed & c\nSay = x\nEnd Function",
        "Dim a As Double, b As Double, s As Double, z As Double, n As Long\na = 1.820847835770768: b = 1.605556478670375\ns = a * b\ns = a * b - s\nobserved = CStr(s) & \":\"\nz = Say(\"A\", 1) + Say(\"B\", 2) + Say(\"C\", 3)\nn = 7: a = -0.5\nn = n * 1.5 + Abs(a) + Int(a)\nobserved = observed & \":\" & CStr(z) & \":\" & CStr(n)\nOn Error Resume Next\na = 1E+300: b = 0\nz = a * a: observed = observed & \":\" & CStr(Err.Number) & CStr(z > a): Err.Clear\nz = 3: z = a / b: observed = observed & \":\" & CStr(Err.Number) & CStr(z): Err.Clear\nz = b / b: observed = observed & \":\" & CStr(Err.Number) & CStr(z): Err.Clear\nOn Error GoTo 0",
        "1.40512601554121E-16:BCA:6:10:6True:11inf:6-nan(ind)",
    );
}

/// `More.infinity.add` and `More.zero.pow`, and `CDbl` within an expression: the steps a template
/// from before them does not know.
#[test]
fn typed_doubles_past_their_range() {
    agrees(
        "typed-doubles-range",
        "",
        "Dim a As Double, b As Double, z As Double\na = 1E+300\nOn Error Resume Next\nz = a * a: Err.Clear\nz = z + 1: observed = CStr(Err.Number)\nz = 1 / CDbl(a * a): observed = observed & \":\" & CStr(Err.Number) & \":\" & CStr(z): Err.Clear\nz = (a / b) ^ 2: observed = observed & \":\" & CStr(Err.Number): Err.Clear\nOn Error GoTo 0",
        "0:6:0:6",
    );
}

#[test]
fn for_each_over_a_typed_array() {
    agrees(
        "each-array",
        "",
        "Dim a(1 To 3) As Long, v As Variant\na(1) = 4: a(2) = 5: a(3) = 6\nFor Each v In a\nobserved = observed & CStr(v) & \";\"\nNext",
        "4;5;6;",
    );
}

#[test]
fn for_each_over_a_variant_array() {
    agrees(
        "each-variant",
        "",
        "Dim v As Variant, item As Variant\nv = Array(\"a\", 2, 3.5)\nFor Each item In v\nobserved = observed & CStr(item) & \";\"\nNext",
        "a;2;3.5;",
    );
}

#[test]
fn for_each_over_a_collection_with_early_exit() {
    agrees(
        "each-collection",
        "",
        "Dim c As New Collection, item As Variant\nc.Add 1: c.Add \"two\": c.Add 3\nFor Each item In c\nIf item = 3 Then Exit For\nobserved = observed & CStr(item) & \";\"\nNext",
        "1;two;",
    );
}

#[test]
fn gosub_returns_to_the_statement_after_the_call() {
    agrees(
        "gosub",
        "",
        "Dim i As Long\nFor i = 1 To 3\nGoSub tally\nNext\nGoTo done\ntally:\nobserved = observed & CStr(i * i) & \";\"\nReturn\ndone:",
        "1;4;9;",
    );
}

#[test]
fn erase_resets_fixed_arrays_and_releases_dynamic_ones() {
    agrees(
        "erase",
        "",
        "Dim fixed(1 To 2) As String, dynamic() As Long\nfixed(1) = \"x\": fixed(2) = \"y\"\nReDim dynamic(0 To 4)\nErase fixed, dynamic\nobserved = CStr(Len(fixed(1))) & \";\" & CStr(UBound(fixed))\nOn Error Resume Next\nobserved = observed & \";\" & CStr(UBound(dynamic))\nobserved = observed & \";\" & CStr(Err.Number)",
        "0;2;9",
    );
}

#[test]
fn is_compares_object_identity() {
    agrees(
        "is",
        "",
        "Dim a As Collection, b As Collection, c As Collection\nSet a = New Collection\nSet b = a\nSet c = New Collection\nobserved = CStr(a Is b) & \";\" & CStr(a Is c) & \";\" & CStr(a Is Nothing)\nSet a = Nothing\nobserved = observed & \";\" & CStr(a Is Nothing)",
        "True;False;False;True",
    );
}

#[test]
fn fixed_length_strings_pad_and_truncate() {
    agrees(
        "fixed-string",
        "",
        "Dim s As String * 5\ns = \"ab\"\nobserved = \"[\" & s & \"]\" & CStr(Len(s))\ns = \"abcdefgh\"\nobserved = observed & \"[\" & s & \"]\"",
        "[ab   ]5[abcde]",
    );
}

#[test]
fn arrays_of_records_keep_their_fields() {
    agrees(
        "record-array",
        "Private Type Pair\nname As String\ncount As Long\nEnd Type",
        "Dim pairs() As Pair, i As Long\nReDim pairs(1 To 2)\npairs(1).name = \"one\": pairs(1).count = 1\npairs(2).name = \"two\": pairs(2).count = 2\nReDim Preserve pairs(1 To 3)\npairs(3) = pairs(1)\npairs(3).count = 30\nFor i = 1 To 3\nobserved = observed & pairs(i).name & CStr(pairs(i).count) & \";\"\nNext",
        "one1;two2;one30;",
    );
}

#[test]
fn variant_arrays_index_and_report_bounds() {
    agrees(
        "variant-index",
        "",
        "Dim v As Variant, m() As String\nv = Array(10, 20, 30)\nv(1) = v(0) + v(2)\nReDim m(1 To 2, 1 To 2)\nm(2, 1) = \"q\"\nv = Array(v(1), m)\nobserved = CStr(v(0)) & \";\" & CStr(LBound(v)) & \";\" & CStr(UBound(v)) & \";\" & v(1)(2, 1) & CStr(UBound(v(1), 2))",
        "40;0;1;q2",
    );
}

#[test]
fn let_of_an_unset_object_raises_object_variable_not_set() {
    agrees(
        "let-validation",
        "",
        "Dim o As Object, v As Variant\nOn Error Resume Next\nv = o\nobserved = CStr(Err.Number) & \";\" & CStr(IsEmpty(v))",
        "91;True",
    );
}

#[test]
fn redim_gives_a_variant_an_array_and_preserve_keeps_it() {
    agrees(
        "variant-redim",
        "",
        "Dim v As Variant, i As Long\nv = 5\nReDim v(1 To 2)\nv(1) = \"a\": v(2) = 2\nReDim Preserve v(1 To 3)\nv(3) = 3.5\nFor i = 1 To 3\nobserved = observed & CStr(v(i)) & \";\"\nNext\nReDim v(0 To 1, 0 To 1)\nobserved = observed & CStr(IsEmpty(v(1, 1))) & CStr(UBound(v, 2)) & TypeName(v)",
        "a;2;3.5;True1Variant()",
    );
}

#[test]
fn scripting_dictionary_runs_in_the_executable() {
    agrees(
        "dictionary",
        "",
        "Dim d As Object, k As Variant\nSet d = CreateObject(\"Scripting.Dictionary\")\nd.Add \"one\", 1\nd.Add \"two\", 2\nd(\"three\") = 3\nd(\"one\") = d(\"one\") + 10\nFor Each k In d.Keys\nobserved = observed & k & \"=\" & CStr(d(k)) & \";\"\nNext\nd.Remove \"two\"\nobserved = observed & CStr(d.Count) & CStr(d.Exists(\"two\")) & CStr(d.Exists(\"three\"))",
        "one=11;two=2;three=3;2FalseTrue",
    );
}
