//! dc-a7niy row 62: passing an `As New` variable ByRef does not instantiate it; only a use does.
use calcvba_engine::{Engine, HostConfig};
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, SymbolProjectManifest,
};

fn run(config: HostConfig, main: &str) -> i32 {
    let unit = |name: &str, kind, source: &str| ModuleUnit {
        module_name: name.into(),
        module_kind: kind,
        attributes: ModuleAttributes::named(name),
        source: source.into(),
    };
    let manifest = SymbolProjectManifest {
        project_name: "AsNewByRef".into(),
        project_kind: ProjectKind::Source,
        modules: vec![
            unit(
                "Main",
                ModuleKind::Procedural,
                &format!(
                    "Public Inits As Long\nSub NoOp(ByRef f As Counter)\nEnd Sub\nSub Touch(ByRef f As Counter)\nf.Bump\nEnd Sub\nSub Main()\n{main}\nEnd Sub\n"
                ),
            ),
            unit(
                "Counter",
                ModuleKind::Class,
                "Private Sub Class_Initialize()\nInits = Inits + 1\nEnd Sub\nPublic Sub Bump()\nEnd Sub\n",
            ),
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
    values[0].as_i32().expect("Inits")
}

// The JIT instantiates at the call (ensure_object_places); vm3 waits for the first use. Which is
// Excel's behaviour is open (RUN-ON-WINDOWS row 62), so only vm3 is asserted until it is known.
#[test]
fn vm3_does_not_instantiate_an_as_new_variable_passed_byref_to_an_unused_parameter() {
    for (name, config) in [("vm3", HostConfig::vm3())] {
        assert_eq!(
            run(config, "Dim c As New Counter\nNoOp c"),
            0,
            "{name}: NoOp"
        );
    }
}

#[test]
fn a_callee_that_uses_the_as_new_variable_instantiates_it_once() {
    for (name, config) in [("vm3", HostConfig::vm3()), ("jit", HostConfig::jit())] {
        assert_eq!(
            run(config, "Dim c As New Counter\nTouch c\nTouch c"),
            1,
            "{name}: Touch"
        );
    }
}
