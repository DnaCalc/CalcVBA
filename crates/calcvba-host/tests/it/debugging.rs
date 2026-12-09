//! A host session under the debugger (dc-jz14k.16): a project compiled for the debugger runs
//! every call in VM3 frames, and a call the host makes stops in place at a breakpoint in the
//! debug host the session installed, where a watch expression compiles in the stopped procedure.
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use calcvba_bind::frame_code::FrameInput;
use calcvba_host::{
    Backend, DebugInstall, DebugInstaller, DebugTarget, Error, Module, ProcedureKind, portability,
};
use calcvba_ir::source_map::{SourceResolution, SourceSlot};
use calcvba_runtime::Variant;
use calcvba_symbol::manifest as sym;
use calcvba_vm3::Vm3;
use calcvba_vm3::debug::{CodeLocation, DebugHost, DebugResume, DebugStep, DebugStop};

const SOURCE: &str = "Public Function Scale(ByVal x As Double) As Double\n    Dim factor As Double\n    factor = 3\n    Scale = x * factor\nEnd Function\n";

fn manifest() -> sym::SymbolProjectManifest {
    sym::SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: sym::ProjectKind::Library,
        modules: vec![sym::ModuleUnit {
            module_name: "Udfs".into(),
            module_kind: sym::ModuleKind::Procedural,
            attributes: sym::ModuleAttributes::named("Udfs"),
            source: SOURCE.into(),
        }],
        references: vec![],
        reference_projects: vec![],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

fn debug_module() -> Module {
    Module::load_project_for_debugging(
        &manifest(),
        Arc::new(calcvba_symbol::CatalogTypeLibResolver),
        portability::Mode::Native,
    )
    .unwrap()
}

/// A stop's procedure and its named locals.
type Stop = (String, Vec<(String, Option<f64>)>);

/// What the test's debug host saw at each stop.
#[derive(Default)]
struct Seen {
    stops: Vec<Stop>,
    /// The watch `x * factor` at each stop.
    watches: Vec<Option<f64>>,
    idle: usize,
}

struct Host<'a> {
    target: DebugTarget<'a>,
    seen: Rc<RefCell<Seen>>,
}

impl<'a> DebugHost<'a> for Host<'a> {
    fn stopped(&mut self, vm: &mut Vm3<'a>, stop: DebugStop) -> DebugResume {
        let map = self.target.maps[stop.at.unit].expect("the project's map");
        let frame = vm.debug_frames().last().cloned().expect("a frame");
        let source = map.func(frame.at.func).expect("a source procedure");
        let locals = source
            .proc
            .variables
            .iter()
            .filter_map(|variable| match variable.slot {
                SourceSlot::Local(slot) => Some((
                    variable.name.clone(),
                    vm.debug_local(&frame, slot).and_then(Variant::as_f64),
                )),
                SourceSlot::Global(_) => None,
            })
            .collect();
        let program = self.target.programs[stop.at.unit];
        let name = program.funcs[stop.at.func.0].name.clone();
        let code = self
            .target
            .compiler
            .compile_in_frame(
                stop.at.unit,
                program,
                map,
                frame.at.func,
                FrameInput::Watch("x * factor"),
            )
            .expect("the watch compiles in the stopped procedure");
        let watch = vm
            .debug_execute(&frame, code)
            .expect("the watch runs")
            .and_then(|value| value.as_f64());
        let mut seen = self.seen.borrow_mut();
        seen.stops.push((name, locals));
        seen.watches.push(watch);
        DebugResume::Step(DebugStep::Continue)
    }
}

/// Sets a breakpoint at `line` of module Udfs when it installs, and counts idle calls.
struct Installer {
    line: u32,
    seen: Rc<RefCell<Seen>>,
}

impl DebugInstaller for Installer {
    fn install<'a>(self: Box<Self>, target: DebugTarget<'a>) -> DebugInstall<'a> {
        let map = target.maps.last().copied().flatten().expect("a source map");
        let module = &map.modules[map.module_index("Udfs").expect("module Udfs") as usize];
        let SourceResolution::Bound(bound) = map.resolve_line("Udfs", module.revision, self.line)
        else {
            panic!("line {} has no statement", self.line);
        };
        let at = CodeLocation {
            unit: target.programs.len() - 1,
            func: bound.at.func,
            block: bound.entry,
        };
        let seen = Rc::clone(&self.seen);
        DebugInstall {
            host: Box::new(Host {
                target,
                seen: Rc::clone(&self.seen),
            }),
            idle: Box::new(move |vm: &mut Vm3<'a>| {
                assert!(vm.set_breakpoint(at));
                seen.borrow_mut().idle += 1;
            }),
        }
    }
}

#[test]
fn a_bound_call_stops_in_place_at_a_breakpoint_and_returns_after_continue() {
    let session = debug_module().into_session(Backend::Interpreter).unwrap();
    assert!(session.debuggable());
    let handle = session
        .bind("Udfs", "Scale", ProcedureKind::Function)
        .unwrap();
    let seen = Rc::new(RefCell::new(Seen::default()));
    session
        .attach_debugger(Box::new(Installer {
            line: 4,
            seen: Rc::clone(&seen),
        }))
        .unwrap();
    assert!(session.debugger_attached());
    // The breakpoint is set while no VBA runs, as an adapter's request arrives between calls.
    session.debug_idle().unwrap();
    assert_eq!(seen.borrow().idle, 1);
    let value = session
        .call_bound(&handle, &[Variant::from_f64(7.0)], 10_000)
        .unwrap();
    assert_eq!(value.as_f64(), Some(21.0));
    let seen = seen.borrow();
    assert_eq!(seen.stops.len(), 1, "one stop at line 4");
    let (name, locals) = &seen.stops[0];
    assert!(name.eq_ignore_ascii_case("Scale"), "{name}");
    let local = |wanted: &str| {
        locals
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(wanted))
            .and_then(|(_, value)| *value)
    };
    // Stopped before `Scale = x * factor` runs.
    assert_eq!(local("x"), Some(7.0));
    assert_eq!(local("factor"), Some(3.0));
    assert_eq!(seen.watches, [Some(21.0)]);
}

#[test]
fn a_session_under_the_debugger_refuses_typed_entries_and_the_jit() {
    let module = debug_module();
    assert!(module.debuggable());
    let session = module.clone().into_session(Backend::Interpreter).unwrap();
    assert!(matches!(
        session.bind_typed::<(f64,), f64>("Udfs", "Scale"),
        Err(Error::UnsupportedSignature(_))
    ));
    assert!(matches!(
        module.into_session(Backend::Jit),
        Err(Error::UnsupportedBackend(_) | Error::BackendUnavailable)
    ));
    let ordinary = Module::load("Udfs", SOURCE)
        .unwrap()
        .into_session(Backend::Interpreter)
        .unwrap();
    assert!(!ordinary.debuggable());
    let refused = ordinary.attach_debugger(Box::new(Installer {
        line: 4,
        seen: Rc::default(),
    }));
    assert!(matches!(refused, Err(Error::UnsupportedBackend(_))));
}

#[test]
fn a_reset_waits_for_the_debugger_to_detach() {
    let session = debug_module().into_session(Backend::Interpreter).unwrap();
    session
        .attach_debugger(Box::new(Installer {
            line: 4,
            seen: Rc::default(),
        }))
        .unwrap();
    assert!(matches!(session.reset(), Err(Error::Backend(_))));
    session.detach_debugger().unwrap();
    assert!(!session.debugger_attached());
    session.reset().unwrap();
}
