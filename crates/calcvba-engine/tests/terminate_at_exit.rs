//! dc-a7niy row 57: Class_Terminate of a local object runs when its procedure exits, on both runtimes
//! (VM3 drains the termination queue at procedure exit; the JIT used to wait for the next statement boundary).
use calcvba_engine::{Engine, HostConfig};
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, SymbolProjectManifest,
};

fn log(config: HostConfig) -> i32 {
    let manifest = SymbolProjectManifest {
        project_name: "Terminate".into(),
        project_kind: ProjectKind::Source,
        modules: vec![
            ModuleUnit {
                module_name: "Main".into(),
                module_kind: ModuleKind::Procedural,
                attributes: ModuleAttributes::named("Main"),
                source: "Public Log As Long\nFunction MakeAndDrop() As Long\nDim t As Tracer\nSet t = New Tracer\nMakeAndDrop = 1\nEnd Function\nFunction Observe() As Long\nLog = Log * 10 + 2\nObserve = 2\nEnd Function\nSub Main()\nDim x As Long\nx = MakeAndDrop() + Observe()\nEnd Sub\n".into(),
            },
            ModuleUnit {
                module_name: "Tracer".into(),
                module_kind: ModuleKind::Class,
                attributes: ModuleAttributes::named("Tracer"),
                source: "Private Sub Class_Terminate()\nLog = Log * 10 + 1\nEnd Sub\n".into(),
            },
        ],
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let values = Engine::new(config)
        .execute_manifest_with_variant_snapshot(&manifest)
        .unwrap_or_else(|err| panic!("run failed: {err}"));
    values[0].as_i32().expect("Log")
}

#[test]
fn a_local_objects_class_terminate_runs_at_procedure_exit_on_both_runtimes() {
    // 1 = Terminate, 2 = Observe: Excel (and VM3) log Terminate first: 12.
    assert_eq!(log(HostConfig::vm3()), 12, "vm3");
    assert_eq!(log(HostConfig::jit()), 12, "jit");
}
