//! Excel 16.0.20625 x64 (ww32, 2026-12-02) reached these depths before error 28.
//! Each procedure was compiled in the VBE, then invoked from an error-handling Sub.
use calcvba_engine::{Engine, HostConfig};
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, SymbolProjectManifest,
};

fn depth_and_error(config: HostConfig, procedure: &str) -> (i32, i32) {
    let manifest = SymbolProjectManifest {
        project_name: "Depth".into(),
        project_kind: ProjectKind::Source,
        modules: vec![ModuleUnit {
            module_name: "Main".into(),
            module_kind: ModuleKind::Procedural,
            attributes: ModuleAttributes::named("Main"),
            source: format!(
                "Public Depth As Long\nPublic Failure As Long\n{procedure}\nSub Main()\nOn Error Resume Next\nRecurse 1\nFailure = Err.Number\nEnd Sub\n"
            ),
        }],
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let values = Engine::new(config)
        .execute_manifest_with_variant_snapshot(&manifest)
        .unwrap_or_else(|err| panic!("run failed: {err}"));
    (
        values[0].as_i32().expect("Depth"),
        values[1].as_i32().expect("Failure"),
    )
}

#[test]
fn runaway_recursion_reaches_excel_depth_for_each_frame_shape() {
    let mut cases = vec![(
        "Sub",
        "Private Sub Recurse(ByVal n As Long)\nDepth = n\nRecurse n + 1\nEnd Sub".into(),
        2557..=2557,
    )];
    for (name, locals, expected) in [
        ("Function", "", 2554..=2555),
        ("Double array", "Dim buf(1 To 64) As Double", 1918..=1918),
        (
            "Variant and String",
            "Dim a As Variant, b As Variant, c As Variant, s As String",
            959..=959,
        ),
    ] {
        cases.push((name, format!(
            "Private Function Recurse(ByVal n As Long) As Long\n{locals}\nDepth = n\nRecurse = Recurse(n + 1)\nEnd Function"
        ), expected));
    }
    let mut mismatches = Vec::new();
    for (name, procedure, expected) in cases {
        for (backend, config) in [("VM3", HostConfig::vm3()), ("JIT", HostConfig::jit())] {
            let (depth, failure) = depth_and_error(config, &procedure);
            eprintln!("{backend} {name}: depth {depth}, error {failure}");
            if failure != 28 || !expected.contains(&depth) {
                mismatches.push((backend, name, depth, failure, expected.clone()));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "Excel error 28 differences: {mismatches:?}"
    );
}

/// wh1 (Excel 16.0.20625 x64 via Application.Run) measured 1919 for
/// every length in two sessions. ww32 reached 1918 for 64 elements.
/// Keep the original depth calibration and test length independence.
#[test]
fn fixed_double_array_length_does_not_change_recursion_depth() {
    for (backend, config) in [("VM3", HostConfig::vm3()), ("JIT", HostConfig::jit())] {
        let answers = [16, 32, 64, 128, 256].map(|size| {
            let procedure = format!(
                "Private Function Recurse(ByVal n As Long) As Long\nDim buf(1 To {size}) As Double\nDepth = n\nRecurse = Recurse(n + 1)\nEnd Function"
            );
            depth_and_error(config.clone(), &procedure)
        });
        assert_eq!(answers, [(1918, 28); 5], "{backend}");
    }
}
