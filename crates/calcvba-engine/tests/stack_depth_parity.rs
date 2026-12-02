//! dc-unljy: both runtimes raise error 28 for runaway recursion; the depth they reach is
//! recorded here so a change to either budget is visible.
//!
//! Excel's own depth (Excel 16.0.20625, x64, 2026-12-02, ww32; VBE Debug > Compile, then Application.Run
//! of `On Error Resume Next: Rec 1`, `depth` set at each entry, error 28 "Out of stack space" every time):
//!   Private Sub Rec(ByVal n As Long) (no locals)                      2557
//!   Private Function Rec(ByVal n As Long) As Long, no locals          2554, 2555
//!   Function with `Dim buf(1 To 64) As Double`                         1918
//!   Function with three Variant locals and a String local              959
//! Excel's limit is a stack-byte budget, so it falls with the frame's size (Variant and String locals cost far
//! more than their byte size); a few frames of jitter between runs. Both runtimes here use a frame count, deeper
//! than Excel's in every case, so a program Excel can run recurses at least as deep here. The assertion below is
//! that, for the plain Sub (our `Recurse`).
use calcvba_engine::{Engine, HostConfig};
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, SymbolProjectManifest,
};

/// Excel's depth for the plain recursive Sub (see the header).
const EXCEL_PLAIN_SUB_DEPTH: i32 = 2557;

fn depth_and_error(config: HostConfig, locals: &str) -> (i32, i32) {
    let manifest = SymbolProjectManifest {
        project_name: "Depth".into(),
        project_kind: ProjectKind::Source,
        modules: vec![ModuleUnit {
            module_name: "Main".into(),
            module_kind: ModuleKind::Procedural,
            attributes: ModuleAttributes::named("Main"),
            source: format!(
                "Public Depth As Long\nPublic Failure As Long\nSub Recurse()\n{locals}\nDepth = Depth + 1\nRecurse\nEnd Sub\nSub Main()\nOn Error Resume Next\nRecurse\nFailure = Err.Number\nEnd Sub\n"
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
fn runaway_recursion_raises_error_28_on_both_runtimes() {
    for locals in ["", "Dim a As Long, b As Double, s As String"] {
        for (name, config) in [("vm3", HostConfig::vm3()), ("jit", HostConfig::jit())] {
            let (depth, failure) = depth_and_error(config, locals);
            assert_eq!(failure, 28, "{name} {locals:?}: depth {depth}");
            assert!(
                depth >= EXCEL_PLAIN_SUB_DEPTH,
                "{name} {locals:?}: only {depth} frames, Excel reaches {EXCEL_PLAIN_SUB_DEPTH}"
            );
            eprintln!("depth {name} locals={locals:?}: {depth}");
        }
    }
}
