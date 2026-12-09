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
        self.0.lock().unwrap().push(text.to_string());
    }
}

/// dc-gp951: `End` runs no `Class_Terminate`. The End statement page: End stops code
/// "without invoking the Unload, QueryUnload, or Terminate event, or any other Visual Basic
/// code"; "objects created from class modules are destroyed". Neither the callee's local, the
/// caller's local nor the module-level object prints.
#[test]
fn end_runs_no_class_terminate_on_both_runtimes() {
    let manifest = SymbolProjectManifest {
        project_name: "Ender".into(),
        project_kind: ProjectKind::Source,
        modules: vec![
            ModuleUnit {
                module_name: "Main".into(),
                module_kind: ModuleKind::Procedural,
                attributes: ModuleAttributes::named("Main"),
                source: "Private held As Tracer\nSub Main()\nDim t As Tracer\nSet t = New Tracer\nSet held = New Tracer\nDebug.Print \"before\"\nInner\nDebug.Print \"after\"\nEnd Sub\nSub Inner()\nDim u As Tracer\nSet u = New Tracer\nEnd\nEnd Sub\n".into(),
            },
            ModuleUnit {
                module_name: "Tracer".into(),
                module_kind: ModuleKind::Class,
                attributes: ModuleAttributes::named("Tracer"),
                source: "Private Sub Class_Terminate()\nDebug.Print \"terminate\"\nEnd Sub\n".into(),
            },
        ],
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    for (name, config) in [("vm3", HostConfig::vm3()), ("jit", HostConfig::jit())] {
        let printed = std::sync::Arc::new(Printed::default());
        let mut engine = Engine::new(config);
        engine.set_host_callbacks(Some(printed.clone()));
        let _ = engine.execute_manifest_with_variant_snapshot(&manifest);
        drop(engine);
        assert_eq!(*printed.0.lock().unwrap(), ["before"], "{name}");
    }
}
