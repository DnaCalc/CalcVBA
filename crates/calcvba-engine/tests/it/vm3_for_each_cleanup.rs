//! dc-a7niy row 59: the vm3 For Each iterator state dies with the frame that owns it.
use calcvba_engine::{Engine, HostConfig, Vm3Snapshot};

fn engine() -> Engine {
    Engine::new(HostConfig::vm3())
}

#[test]
fn vm3_for_each_state_is_dropped_when_the_loop_is_left_by_exit_sub() {
    use calcvba_symbol::manifest::{
        ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, SymbolProjectManifest,
    };
    let unit = |name: &str, kind, source: &str| ModuleUnit {
        module_name: name.into(),
        module_kind: kind,
        attributes: ModuleAttributes::named(name),
        source: source.into(),
    };
    let manifest = SymbolProjectManifest {
        project_name: "ForEachExit".into(),
        project_kind: ProjectKind::Source,
        modules: vec![
            unit(
                "Main",
                ModuleKind::Procedural,
                "Public Terminated As Long\nSub Helper(ByVal col As Collection)\nDim x As Variant\nFor Each x In col\nExit Sub\nNext x\nEnd Sub\nSub Main()\nDim col As New Collection\ncol.Add New Tracer\nHelper col\nSet col = Nothing\nEnd Sub\n",
            ),
            unit(
                "Tracer",
                ModuleKind::Class,
                "Private Sub Class_Terminate()\nTerminated = Terminated + 1\nEnd Sub\n",
            ),
        ],
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    match engine().execute_manifest_with_variant_snapshot_vm3(&manifest) {
        Vm3Snapshot::Ran(snapshot) => {
            assert!(
                snapshot.iter().any(|v| v.as_i32() == Some(1)),
                "the Tracer must terminate after Set col = Nothing: {snapshot:?}"
            );
        }
        other => panic!("did not run: {other:?}"),
    }
}
