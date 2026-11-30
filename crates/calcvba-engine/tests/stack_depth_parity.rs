//! dc-unljy: both runtimes raise error 28 for runaway recursion; the depth they reach is
//! recorded here so a change to either budget is visible. Excel's own depth is a Windows
//! question (RUN-ON-WINDOWS.txt), so no Excel number is asserted yet.
use calcvba_engine::{Engine, HostConfig};
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, SymbolProjectManifest,
};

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
            assert!(depth > 1000, "{name} {locals:?}: only {depth} frames");
            eprintln!("depth {name} locals={locals:?}: {depth}");
        }
    }
}
