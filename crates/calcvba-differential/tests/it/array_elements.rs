//! Elements of typed arrays held in a Variant, of fixed-length strings and of a class's own
//! arrays, against Excel's answers in `conformance/array-elements`.

use calcvba_differential::{Canon, Executor, run_modules};
use calcvba_symbol::manifest::ModuleKind;

const PROBE: &str = include_str!("../../../../conformance/array-elements/ArrayProbe.bas");
const CLASS: &str = include_str!("../../../../conformance/array-elements/ArrayProbeClass.cls");

pub(crate) fn answers(main: &str, modules: &[(&str, ModuleKind, &str)]) -> [String; 2] {
    [Executor::Vm3, Executor::Jit].map(|executor| {
        let mut all = vec![("Main", ModuleKind::Procedural, main)];
        all.extend_from_slice(modules);
        let outcome = run_modules(executor, &all, "Main");
        assert!(outcome.unsupported.is_none(), "{:?}", outcome.unsupported);
        let values = outcome
            .result
            .unwrap_or_else(|error| panic!("{executor:?}: {error}"));
        match values.first() {
            Some(Canon::Str(answer)) => answer.clone(),
            Some(Canon::StringBytes(bytes)) => {
                let units: Vec<_> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| u16::from_le_bytes(*pair))
                    .collect();
                String::from_utf16(&units).expect("UTF-16 text")
            }
            other => panic!("{executor:?}: {other:?}"),
        }
    })
}

fn compare(probe: &str, excel: &str) {
    let main = format!("Public r As String\nPublic Sub Main()\n    r = {probe}()\nEnd Sub\n");
    let class = &CLASS[CLASS.find("Option Explicit").expect("class source")..];
    let modules = [
        ("ArrayProbe", ModuleKind::Procedural, PROBE),
        ("ArrayProbeClass", ModuleKind::Class, class),
    ];
    // Dates are written in the region of the machine: compare the error only.
    let line = |line: &str| {
        let line = line.trim_end();
        match line.rsplit_once(": ") {
            Some((_, answer)) if line.contains("Date") => {
                let from = line.split(['<', ' ']).next().unwrap_or_default();
                let to = line.split(' ').nth(2).unwrap_or_default();
                let error = answer.split(' ').next().unwrap_or_default();
                format!("{from} {to} {error}")
            }
            _ => line.to_string(),
        }
    };
    let expected: Vec<_> = excel
        .lines()
        .filter(|text| !text.is_empty() && !text.starts_with("LongLong()"))
        .map(line)
        .collect();
    assert!(expected.len() > 8);
    for answer in answers(&main, &modules) {
        let actual: Vec<_> = answer
            .lines()
            .filter(|text| !text.is_empty() && !text.starts_with("LongLong()"))
            .map(line)
            .collect();
        assert_eq!(actual, expected);
    }
}

#[test]
fn a_value_is_converted_to_the_type_of_the_array_a_variant_holds() {
    compare(
        "ProbeElements",
        include_str!("../../../../conformance/array-elements/excel-elements.txt"),
    );
}

#[test]
fn fixed_length_strings_in_arrays_start_at_full_length() {
    compare(
        "ProbeFixedStrings",
        include_str!("../../../../conformance/array-elements/excel-fixed-strings.txt"),
    );
}

#[test]
fn an_element_passed_byref_locks_the_array_of_a_module_and_of_a_class() {
    compare(
        "ProbeLock",
        include_str!("../../../../conformance/array-elements/excel-lock.txt"),
    );
}

/// `As String * N` and `b(1 To N)` mean the same with a constant as with its value, wherever the
/// constant is declared.
#[test]
fn a_named_constant_sizes_strings_and_record_fields() {
    let program = |n: &str, m: &str, k: &str| {
        format!(
            "Public r As String\n\
             Private Type Rec\n    s As String * {n}\n    b(1 To {m}) As Byte\n    c As Byte\nEnd Type\n\
             Private held As String * {m}\n\
             Private Sub Note(ByVal v As Variant)\n    r = r & v & \";\"\nEnd Sub\n\
             Public Sub Main()\n\
             Const K As Long = 3\n\
             Dim a As String * {n}, c(2) As String * {n}, z As String * {k}, x As Rec, y(2) As Rec\n\
             Note Len(a): Note Len(c(1)): Note Len(z): Note Len(held): Note Len(x.s): Note LenB(x)\n\
             a = \"abcdefgh\": Note a: c(1) = \"x\": Note c(1) & \"|\"\n\
             y(1).s = \"q\": y(1).b({m}) = 7: Note y(1).s & \"|\": Note y(1).b({m}): Note UBound(y(2).b)\n\
             ReDim w(2) As String * {k}: Note Len(w(1))\n\
             Dim v As Variant: ReDim v(1) As String * {n}: Note Len(v(0))\n\
             End Sub\n"
        )
    };
    let sizes = [(
        "Sizes",
        ModuleKind::Procedural,
        "Public Const N As Long = 5\nPublic Enum Size\n    M = 4\nEnd Enum\n",
    )];
    let expected = "5;5;3;4;5;15;abcde;x    |;q    |;7;4;3;5;";
    for source in [
        program("5", "4", "3"),
        program("N", "Size.M", "K"),
        program("N", "(M)", "K"),
    ] {
        for answer in answers(&source, &sizes) {
            assert_eq!(answer, expected);
        }
    }
}

/// The variable is as long as declared before anything is assigned to it, wherever it is declared.
#[test]
fn fixed_length_strings_of_modules_classes_and_static_variables_start_at_full_length() {
    let class = "Private Const N As Long = 4\n\
                 Private s As String * 4\nPrivate t As String * N\n\
                 Public Function Ask() As String\n\
                 Static u As String * 5\n\
                 Ask = Len(s) & Len(t) & Len(u) & AscW(s) & AscW(u) & \";\"\n\
                 s = \"a\": t = \"b\": u = \"c\"\n\
                 Ask = Ask & s & t & u & \"|\"\n\
                 End Function\n";
    let main = "Public r As String\nPrivate g As String * 3\n\
                Private Function Again() As String\n\
                Static u As String * 5\n    Again = Len(u) & AscW(u) & \";\": u = \"ab\"\nEnd Function\n\
                Public Sub Main()\n\
                Dim o As New Holder\n\
                r = Len(g) & AscW(g) & \";\": g = \"z\": r = r & g & \"|\" & Again() & Again()\n\
                r = r & o.Ask() & o.Ask()\n\
                End Sub\n";
    let expected = "30;z  |50;597;44500;a   b   c    |4459799;a   b   c    |";
    for answer in answers(main, &[("Holder", ModuleKind::Class, class)]) {
        assert_eq!(answer, expected);
    }
}
