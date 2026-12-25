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
use calcvba_ir::CalcProgram;
use calcvba_ir::source_map::{SourceMap, SourceResolution, SourceSlot};
use calcvba_runtime::Variant;
use calcvba_symbol::manifest as sym;
use calcvba_vm3::Vm3;
use calcvba_vm3::debug::{CodeLocation, DebugHost, DebugResume, DebugStep, DebugStop};

const SOURCE: &str = "Public Function Scale(ByVal x As Double) As Double\n    Dim factor As Double\n    factor = 3\n    Scale = x * factor\nEnd Function\n\nPublic Function Count() As Long\n    Static calls As Long\n    calls = calls + 1\n    Count = calls\nEnd Function\n";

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
    /// The IDE asked for the VBE's Reset (what the agent's `take_reset` reports).
    reset: bool,
    /// Answer the next stop with Terminate (the VBE's Reset at a stop).
    terminate: bool,
    /// Continue the next stop with this module text (edit and continue).
    edit: Option<(&'static str, String)>,
}

struct Host<'a> {
    target: DebugTarget<'a>,
    seen: Rc<RefCell<Seen>>,
    /// The project as the run continues with it after an edit.
    edited: Option<(CalcProgram, SourceMap)>,
}

impl<'a> DebugHost<'a> for Host<'a> {
    fn stopped(&mut self, vm: &mut Vm3<'a>, stop: DebugStop) -> DebugResume {
        let unit = stop.at.unit;
        let (program, map) = match &self.edited {
            Some((program, map)) => (program, map),
            None => (
                self.target.programs[unit],
                self.target.maps[unit].expect("the project's map"),
            ),
        };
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
        let name = program.funcs[stop.at.func.0].name.clone();
        let code = self
            .target
            .compiler
            .compile_in_frame(
                unit,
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
        if let Some((module, text)) = seen.edit.take() {
            let edits = [(module, text.as_str())];
            let (program, map) = self
                .target
                .compiler
                .compile_edit(unit, &edits, program)
                .expect("the edit compiles");
            vm.debug_replace_program(unit, program.clone(), &map)
                .expect("the run takes the edit");
            self.target.compiler.edited(unit, &edits);
            self.edited = Some((program, map));
        }
        if std::mem::take(&mut seen.terminate) {
            return DebugResume::Terminate;
        }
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
        let asked = Rc::clone(&self.seen);
        DebugInstall {
            host: Box::new(Host {
                target,
                seen: Rc::clone(&self.seen),
                edited: None,
            }),
            idle: Box::new(move |vm: &mut Vm3<'a>| {
                assert!(vm.set_breakpoint(at));
                seen.borrow_mut().idle += 1;
            }),
            take_reset: Box::new(move || std::mem::take(&mut asked.borrow_mut().reset)),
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
fn a_reset_the_ide_asks_for_starts_static_state_again_and_keeps_the_breakpoints() {
    let session = debug_module().into_session(Backend::Interpreter).unwrap();
    let count = session
        .bind("Udfs", "Count", ProcedureKind::Function)
        .unwrap();
    let scale = session
        .bind("Udfs", "Scale", ProcedureKind::Function)
        .unwrap();
    let seen = Rc::new(RefCell::new(Seen::default()));
    session
        .attach_debugger(Box::new(Installer {
            line: 4,
            seen: Rc::clone(&seen),
        }))
        .unwrap();
    session.debug_idle().unwrap();
    let calls = || {
        session
            .call_bound(&count, &[], 10_000)
            .unwrap()
            .as_i32()
            .unwrap()
    };
    assert_eq!((calls(), calls()), (1, 2));
    // Asked during a call (DAP terminate at a stop): the call returns, then the project resets.
    seen.borrow_mut().reset = true;
    assert_eq!(calls(), 3);
    assert!(!seen.borrow().reset, "asked once");
    assert_eq!(calls(), 1, "Static state starts again");
    // Asked while no VBA runs: the idle handler resets.
    calls();
    seen.borrow_mut().reset = true;
    session.debug_idle().unwrap();
    assert_eq!(calls(), 1);
    // A host's own reset keeps the debugger too.
    session.reset().unwrap();
    assert!(session.debugger_attached());
    // The breakpoint set before the resets still stops.
    let value = session
        .call_bound(&scale, &[Variant::from_f64(7.0)], 10_000)
        .unwrap();
    assert_eq!(value.as_f64(), Some(21.0));
    assert_eq!(seen.borrow().stops.len(), 1);
    // Reset at a stop: the call ends with no value of its own, then the project resets.
    assert_eq!((calls(), calls()), (1, 2));
    {
        let mut seen = seen.borrow_mut();
        seen.terminate = true;
        seen.reset = true;
    }
    assert!(matches!(
        session.call_bound(&scale, &[Variant::from_f64(7.0)], 10_000),
        Err(Error::Ended)
    ));
    assert_eq!(seen.borrow().stops.len(), 2);
    assert_eq!(calls(), 1);
    // The next call stops and returns as before.
    let value = session
        .call_bound(&scale, &[Variant::from_f64(8.0)], 10_000)
        .unwrap();
    assert_eq!(value.as_f64(), Some(24.0));
    assert_eq!(seen.borrow().stops.len(), 3);
    session.detach_debugger().unwrap();
    assert!(!session.debugger_attached());
    session.reset().unwrap();
}

#[test]
fn an_edit_at_a_stop_runs_from_the_procedures_next_call_and_watches_see_it() {
    let session = debug_module().into_session(Backend::Interpreter).unwrap();
    let count = session
        .bind("Udfs", "Count", ProcedureKind::Function)
        .unwrap();
    let scale = session
        .bind("Udfs", "Scale", ProcedureKind::Function)
        .unwrap();
    let seen = Rc::new(RefCell::new(Seen::default()));
    session
        .attach_debugger(Box::new(Installer {
            line: 4,
            seen: Rc::clone(&seen),
        }))
        .unwrap();
    session.debug_idle().unwrap();
    let calls = || {
        session
            .call_bound(&count, &[], 10_000)
            .unwrap()
            .as_i32()
            .unwrap()
    };
    let scaled = |x: f64| {
        session
            .call_bound(&scale, &[Variant::from_f64(x)], 10_000)
            .unwrap()
            .as_f64()
            .unwrap()
    };
    assert_eq!(calls(), 1);
    // At the stop in Scale, Count (not on the stack) gets a new body.
    seen.borrow_mut().edit = Some((
        "Udfs",
        SOURCE.replace("calls = calls + 1", "calls = calls + 10"),
    ));
    assert_eq!(scaled(7.0), 21.0);
    // Its next call runs the new code; its Static state stays.
    assert_eq!(calls(), 11);
    // A watch at the next stop compiles against the edited project.
    assert_eq!(scaled(8.0), 24.0);
    assert_eq!(seen.borrow().watches, [Some(21.0), Some(24.0)]);
}

/// The idle handler runs VBA too (the Immediate window and Watches in design mode,
/// dc-jz14k.3), so a host's COM policy covers it as it covers a call: native COM is refused
/// there under a host that denies it.
#[test]
fn the_idle_handler_runs_under_the_hosts_com_policy() {
    struct Continue;
    impl<'a> DebugHost<'a> for Continue {
        fn stopped(&mut self, _vm: &mut Vm3<'a>, _stop: DebugStop) -> DebugResume {
            DebugResume::Step(DebugStep::Continue)
        }
    }
    struct Probe(Rc<RefCell<Option<bool>>>);
    impl DebugInstaller for Probe {
        fn install<'a>(self: Box<Self>, _target: DebugTarget<'a>) -> DebugInstall<'a> {
            let refused = self.0;
            DebugInstall {
                host: Box::new(Continue),
                idle: Box::new(move |_vm: &mut Vm3<'a>| {
                    *refused.borrow_mut() =
                        Some(calcvba_com::authorize_native_com("com.dispatch", "idle").is_err());
                }),
                take_reset: Box::new(|| false),
            }
        }
    }
    let safe =
        calcvba_hal::PolicyHost::safe(calcvba_hal::adapters::builder::HostBuilder::new().build());
    let session = debug_module()
        .with_host(safe.into_host())
        .into_session(Backend::Interpreter)
        .unwrap();
    let refused = Rc::new(RefCell::new(None));
    session
        .attach_debugger(Box::new(Probe(Rc::clone(&refused))))
        .unwrap();
    session.debug_idle().unwrap();
    assert_eq!(*refused.borrow(), Some(true));
}

/// A document module's event handler under the debugger (dc-95pu4): it has no typed entry, so
/// the session attaches the document and runs the handler in VM3 frames, where it stops at a
/// breakpoint like any call. Linux-runnable: the document type is the stand-in
/// `AlphaLib.SheetDoc` (service_early_binding.rs), whose `Changed` event passes an `Item`.
mod document_events {
    use super::*;
    use crate::service_early_binding::{NodeKind, TwoLibResolver, World, make_object};
    use calcvba_host_api as api;

    const API: &str = "Public Counter As Long\nPublic Function ReadCounter() As Long\n    ReadCounter = Counter\nEnd Function\n";
    /// Line 3 is the breakpoint's.
    const DOC: &str = "Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)\n    If Target Is Nothing Then Exit Sub\n    Counter = Counter + 1\nEnd Sub\n";

    fn manifest() -> sym::SymbolProjectManifest {
        let mut document = sym::ModuleAttributes::named("Doc1");
        document.host_document_type = Some("AlphaLib.SheetDoc".into());
        document.vb_predeclared_id = true;
        let library = |name: &str| sym::ProjectReference::TypeLibrary {
            name: name.into(),
            guid: None,
            version_major: Some(1),
            version_minor: Some(0),
            lcid: None,
            import_lib: None,
        };
        sym::SymbolProjectManifest {
            project_name: "VBAProject".into(),
            project_kind: sym::ProjectKind::Library,
            modules: vec![
                sym::ModuleUnit {
                    module_name: "Api".into(),
                    module_kind: sym::ModuleKind::Procedural,
                    attributes: sym::ModuleAttributes::named("Api"),
                    source: API.into(),
                },
                sym::ModuleUnit {
                    module_name: "Doc1".into(),
                    module_kind: sym::ModuleKind::Document,
                    attributes: document,
                    source: DOC.into(),
                },
            ],
            references: vec![library("AlphaLib"), library("BetaLib")],
            reference_projects: vec![],
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        }
    }

    /// Records the procedure of each stop and continues.
    struct Stops(Rc<RefCell<Vec<String>>>);
    impl<'a> DebugHost<'a> for Stops {
        fn stopped(&mut self, vm: &mut Vm3<'a>, stop: DebugStop) -> DebugResume {
            let frame = vm.debug_frames().last().cloned().expect("a frame");
            assert_eq!(frame.at.func, stop.at.func);
            self.0.borrow_mut().push(format!("{:?}", stop.at.func));
            DebugResume::Step(DebugStep::Continue)
        }
    }

    /// Sets a breakpoint at `line` of Doc1 while no VBA runs.
    struct AtLine {
        line: u32,
        stops: Rc<RefCell<Vec<String>>>,
        handler: Rc<RefCell<Option<String>>>,
    }
    impl DebugInstaller for AtLine {
        fn install<'a>(self: Box<Self>, target: DebugTarget<'a>) -> DebugInstall<'a> {
            let map = target.maps.last().copied().flatten().expect("a source map");
            let module = &map.modules[map.module_index("Doc1").expect("module Doc1") as usize];
            let SourceResolution::Bound(bound) =
                map.resolve_line("Doc1", module.revision, self.line)
            else {
                panic!("line {} has no statement", self.line);
            };
            let unit = target.programs.len() - 1;
            *self.handler.borrow_mut() = Some(format!("{:?}", bound.at.func));
            let at = CodeLocation {
                unit,
                func: bound.at.func,
                block: bound.entry,
            };
            DebugInstall {
                host: Box::new(Stops(self.stops)),
                idle: Box::new(move |vm: &mut Vm3<'a>| {
                    vm.set_breakpoint(at);
                }),
                take_reset: Box::new(|| false),
            }
        }
    }

    #[test]
    fn a_document_with_a_fixed_length_string_field_attaches_and_runs() {
        // mac1 (3 projects): a fixed-length String field made every owning attachment fail
        // ("typed source class field has no owning carrier"). The field keeps its length.
        let mut project = manifest();
        project.modules[1].source = "Private label As String * 5\n\
Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)\n    label = \"abcdefg\"\n    Counter = Len(label) * 10 + Len(Trim$(label))\n    label = \"ab\"\n    If label = \"ab   \" Then Counter = Counter + 100\nEnd Sub\n"
            .into();
        let module = Module::load_project_with_portability(
            &project,
            &TwoLibResolver,
            portability::Mode::WindowsFaithful,
        )
        .unwrap();
        for backend in [Backend::Interpreter, Backend::Jit] {
            let session = module.clone().into_session(backend).unwrap();
            let world = Rc::new(World::default());
            let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
            session
                .attach_document("Doc1", &sheet)
                .unwrap_or_else(|error| panic!("{backend:?}: {error:?}"));
            let callback = world.callbacks.borrow().last().cloned().unwrap();
            let fired = callback(&mut [api::Value::Object(None)]);
            assert!(
                fired.is_ok(),
                "{backend:?}: {fired:?} {:?}",
                session.take_event_error()
            );
            let read = session
                .bind("Api", "ReadCounter", ProcedureKind::Function)
                .unwrap();
            assert_eq!(
                session.call_bound(&read, &[], 10_000).unwrap().as_i32(),
                Some(155),
                "{backend:?}"
            );
        }
    }

    #[test]
    fn a_document_handler_runs_do_events_as_the_dynamic_route_does() {
        // dc-d9sx1: the handler reaches the same DoEvents as a module procedure called
        // through the dynamic route, with the session's host.
        let mut project = manifest();
        project.modules[0].source = format!("{API}Public Sub Pump()\n    DoEvents\nEnd Sub\n");
        project.modules[1].source = "Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)\n    DoEvents\n    Counter = Counter + 1\nEnd Sub\n".into();
        let module = Module::load_project_with_portability(
            &project,
            &TwoLibResolver,
            portability::Mode::WindowsFaithful,
        )
        .unwrap();
        for backend in [Backend::Interpreter, Backend::Jit] {
            let session = module.clone().into_session(backend).unwrap();
            let pump = session.bind("Api", "Pump", ProcedureKind::Sub).unwrap();
            let dynamic = session.call_bound(&pump, &[], 10_000).map(|_| ());
            let world = Rc::new(World::default());
            let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
            session
                .attach_document("Doc1", &sheet)
                .unwrap_or_else(|error| panic!("{backend:?}: {error:?}"));
            let callback = world.callbacks.borrow().last().cloned().unwrap();
            let fired = callback(&mut [api::Value::Object(None)]);
            let handler = session.take_event_error();
            match &dynamic {
                Ok(()) => assert!(
                    fired.is_ok() && handler.is_none(),
                    "{backend:?}: {handler:?}"
                ),
                Err(calcvba_host::Error::Runtime { number, .. }) => assert!(
                    matches!(handler, Some(calcvba_host::Error::Runtime { number: n, .. }) if n == *number),
                    "{backend:?}: dynamic {dynamic:?}, handler {handler:?}"
                ),
                other => panic!("{backend:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn a_document_handler_calls_procedures_with_narrow_numeric_parameters() {
        // frm1 (DNA Calc forms): a procedure a handler reaches with Integer, Byte, Single,
        // Date or Currency parameters, ByVal or ByRef, attaches and runs as in Excel.
        for ty in ["Integer", "Byte", "Single", "Date", "Currency"] {
            let mut project = manifest();
            project.modules[1].source = format!(
                "Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)\n    Dim v As {ty}\n    v = 2\n    Bump v\n    Counter = Counter + Twice(v)\nEnd Sub\n\
Private Sub Bump(ByRef n As {ty})\n    n = n + 1\nEnd Sub\n\
Private Function Twice(ByVal n As {ty}) As Long\n    Twice = CLng(n) * 2\nEnd Function\n"
            );
            let module = Module::load_project_with_portability(
                &project,
                &TwoLibResolver,
                portability::Mode::WindowsFaithful,
            )
            .unwrap();
            for backend in [Backend::Interpreter, Backend::Jit] {
                let session = module.clone().into_session(backend).unwrap();
                let world = Rc::new(World::default());
                let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
                session
                    .attach_document("Doc1", &sheet)
                    .unwrap_or_else(|error| panic!("{backend:?} {ty}: {error:?}"));
                let callback = world.callbacks.borrow().last().cloned().unwrap();
                let fired = callback(&mut [api::Value::Object(None)]);
                assert!(fired.is_ok(), "{backend:?} {ty}: {fired:?}");
                let read = session
                    .bind("Api", "ReadCounter", ProcedureKind::Function)
                    .unwrap();
                assert_eq!(
                    session.call_bound(&read, &[], 10_000).unwrap().as_i32(),
                    Some(6),
                    "{backend:?} {ty}"
                );
            }
        }
    }

    #[test]
    fn a_document_handler_runs_library_calls_the_dynamic_route_accepts() {
        // ans1 dc-9zeyv: an attached handler with Debug.Print (and the library calls mac1's
        // cohort reaches) attaches and runs, as Excel runs it when the event fires.
        for statement in [
            "Debug.Print \"activate probe\"",
            "Debug.Print \"a\"; 1, Target Is Nothing",
            "Dim d As Date: d = Date",
            "Dim n As Date: n = Now",
            "Dim t As Single: t = Timer",
            "Dim s As String: s = Format(1.5, \"0.00\") & Left$(\"abc\", 1)",
            "Dim v As Variant: v = Array(1, 2): Counter = Counter + UBound(v) - 1",
            "Dim s As String: s = \"abcd\": Mid$(s, 2, 1) = \"X\": LSet s = \"ab\": RSet s = s & \"\"",
            "On Error Resume Next: Err.Raise 5: Dim t As String: t = Error$: If t <> Error(5) Then Exit Sub",
            "Dim s As String: s = Left(\"abc\", Length:=2) & Format(Expression:=1.5, Format:=\"0.0\")",
            "Dim s As String: s = Replace(\"aXbX\", \"X\", \"-\", Count:=1)",
        ] {
            let mut project = manifest();
            project.modules[1].source = format!(
                "Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)\n    {statement}\n    Counter = Counter + 1\nEnd Sub\n"
            );
            let module = Module::load_project_with_portability(
                &project,
                &TwoLibResolver,
                portability::Mode::WindowsFaithful,
            )
            .unwrap();
            for backend in [Backend::Interpreter, Backend::Jit] {
                let session = module.clone().into_session(backend).unwrap();
                let world = Rc::new(World::default());
                let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
                session
                    .attach_document("Doc1", &sheet)
                    .unwrap_or_else(|error| panic!("{backend:?} {statement}: {error:?}"));
                let callback = world.callbacks.borrow().last().cloned().unwrap();
                let fired = callback(&mut [api::Value::Object(None)]);
                assert!(
                    fired.is_ok(),
                    "{backend:?} {statement}: {fired:?} {:?}",
                    session.take_event_error()
                );
                let read = session
                    .bind("Api", "ReadCounter", ProcedureKind::Function)
                    .unwrap();
                assert_eq!(
                    session.call_bound(&read, &[], 10_000).unwrap().as_i32(),
                    Some(1),
                    "{backend:?} {statement}"
                );
            }
        }
    }

    #[test]
    fn a_document_with_a_compile_error_attaches_and_faults_on_the_event() {
        // mac1 case 46, Excel 16.0.20625.20174. The in-process document model
        // makes the event observable without requiring Office or a UI.
        let mut project = manifest();
        project.modules[1].source = "Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)\n    Counter = 99\n    Doc1.Mac1NoSuchMember\nEnd Sub\n".into();
        let module = Module::load_project_with_portability(
            &project,
            &TwoLibResolver,
            portability::Mode::WindowsFaithful,
        )
        .unwrap();
        for backend in [Backend::Interpreter, Backend::Jit] {
            let session = module.clone().into_session(backend).unwrap();
            let world = Rc::new(World::default());
            let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
            session.attach_document("Doc1", &sheet).unwrap();
            let read = session
                .bind("Api", "ReadCounter", ProcedureKind::Function)
                .unwrap();
            assert_eq!(
                session.call_bound(&read, &[], 10_000).unwrap().as_i32(),
                Some(0)
            );

            let callback = world.callbacks.borrow().last().cloned().unwrap();
            assert!(callback(&mut [api::Value::Object(None)]).is_err());
            let Some(calcvba_host::Error::Compile(message)) = session.take_event_error() else {
                panic!("expected a deferred compile error from {backend:?}");
            };
            assert!(
                message.contains("Method or data member not found"),
                "{message}"
            );
            assert!(message.contains("Mac1NoSuchMember"), "{message}");
            // The host can also deliver the lifecycle notification directly, as
            // it does for Workbook_Open after attaching its documents.
            let outcome = session.deliver_document_event(
                "Doc1",
                crate::service_early_binding::IID_SHEET_EVENTS,
                1545,
                &mut [api::Value::Object(None)],
                &mut api::TypedContext {
                    remaining_blocks: 10_000,
                },
            );
            let Err(calcvba_host::Error::Compile(delivered)) = outcome else {
                panic!("expected a compile error from direct delivery on {backend:?}: {outcome:?}");
            };
            assert_eq!(delivered, message);
            assert_eq!(
                session.call_bound(&read, &[], 10_000).unwrap().as_i32(),
                Some(0)
            );
            session.reset().unwrap();
            assert_eq!(
                session.call_bound(&read, &[], 10_000).unwrap().as_i32(),
                Some(0)
            );
        }
    }

    #[test]
    fn a_document_event_handler_runs_in_frames_and_stops_at_its_breakpoint() {
        let module = Module::load_project_for_debugging(
            &manifest(),
            Arc::new(TwoLibResolver),
            portability::Mode::Native,
        )
        .unwrap();
        let session = module.into_session(Backend::Interpreter).unwrap();
        let world = Rc::new(World::default());
        let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
        // The typed route refused this: no handler of a session under the debugger has a typed
        // entry.
        session.attach_document("Doc1", &sheet).unwrap();
        assert_eq!(world.callbacks.borrow().len(), 1);
        let stops = Rc::new(RefCell::new(Vec::new()));
        let handler = Rc::new(RefCell::new(None));
        session
            .attach_debugger(Box::new(AtLine {
                line: 3,
                stops: Rc::clone(&stops),
                handler: Rc::clone(&handler),
            }))
            .unwrap();
        session.debug_idle().unwrap();
        let read = session
            .bind("Api", "ReadCounter", ProcedureKind::Function)
            .unwrap();
        let counter = || {
            session
                .call_bound(&read, &[], 10_000)
                .unwrap()
                .as_i32()
                .unwrap()
        };
        let fire = |target: Option<api::HostObject>| {
            let callback = world.callbacks.borrow().last().cloned().unwrap();
            callback(&mut [api::Value::Object(target)])
        };
        // The host's event while no VBA runs: the handler is the run, and stops at line 3.
        let item = make_object(world.clone(), NodeKind::Item("A1".into()));
        fire(Some(item.clone())).unwrap();
        assert_eq!(counter(), 1);
        let stopped_in = handler.borrow().clone().expect("the handler's function");
        assert_eq!(*stops.borrow(), std::slice::from_ref(&stopped_in));
        // Nothing for Target: the handler leaves before the breakpoint.
        fire(None).unwrap();
        assert_eq!(counter(), 1);
        assert_eq!(stops.borrow().len(), 1);
        // A host's reset re-attaches the document in frames, and the breakpoint stays.
        session.reset().unwrap();
        assert_eq!(counter(), 0);
        fire(Some(item)).unwrap();
        assert_eq!(counter(), 1);
        assert_eq!(*stops.borrow(), [stopped_in.clone(), stopped_in]);
    }

    /// cvr1 06:00 finding 4: `End` in a handler of a host-originated event (fired while no VBA
    /// runs, as DNA Calc's document events are) ends the run as a host call's `End` does: the
    /// project resets its module-level variables and the files `Open` opened are closed (the
    /// End statement page). The source sees the event handled, as a WithEvents source does (Excel
    /// probe events8end) and as a handler nested on a macro's run gives it.
    #[test]
    #[cfg_attr(target_family = "wasm", ignore = "needs a temporary folder")]
    fn end_in_an_idle_document_event_resets_the_project_and_closes_its_files() {
        let directory =
            std::env::temp_dir().join(format!("calcvba-event-end-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("ended.txt");
        let mut manifest = manifest();
        manifest.modules[0].source =
            format!("{API}Public Function Free() As Long\n    Free = FreeFile\nEnd Function\n");
        manifest.modules[1].source = format!(
            "Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)\n    Counter = Counter + 1\n    If Target Is Nothing Then Exit Sub\n    Open \"{}\" For Output As #1\n    Print #1, \"kept\"\n    End\nEnd Sub\n",
            path.display()
        );
        let host = calcvba_hal::adapters::builder::HostBuilder::new()
            .profile(calcvba_hal::model::native_host_profile())
            .policy(calcvba_hal::HostPolicy::native())
            .build();
        let session = Module::load_project_for_debugging(
            &manifest,
            Arc::new(TwoLibResolver),
            portability::Mode::Native,
        )
        .unwrap()
        .with_host(host)
        .into_session(Backend::Interpreter)
        .unwrap();
        let world = Rc::new(World::default());
        let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
        session.attach_document("Doc1", &sheet).unwrap();
        let call = |name: &str| {
            let handle = session.bind("Api", name, ProcedureKind::Function).unwrap();
            session
                .call_bound(&handle, &[], 10_000)
                .unwrap()
                .as_i32()
                .unwrap()
        };
        let fire = |target: Option<api::HostObject>| {
            let callback = world.callbacks.borrow().last().cloned().unwrap();
            callback(&mut [api::Value::Object(target)])
        };
        // Without End the handler's assignment stays.
        fire(None).unwrap();
        assert_eq!(call("ReadCounter"), 1);
        let item = make_object(world.clone(), NodeKind::Item("A1".into()));
        assert_eq!(fire(Some(item.clone())), Ok(()));
        assert!(session.take_event_error().is_none());
        assert_eq!(call("ReadCounter"), 0, "End resets module-level variables");
        assert_eq!(call("Free"), 1, "End closes the files Open opened");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "kept\r\n");
        // The reset project's document still raises its events.
        fire(None).unwrap();
        assert_eq!(call("ReadCounter"), 1);
        std::fs::remove_dir_all(&directory).unwrap();
    }
}

/// Between calls (the VBE's design mode, dc-jz14k.3) the host's compiler compiles a watch for
/// no procedure and the idle handler runs it: Count's Static keeps counting across the calls
/// and the watch.
#[test]
fn a_watch_runs_between_calls_through_the_hosts_compiler() {
    struct Continue;
    impl<'a> DebugHost<'a> for Continue {
        fn stopped(&mut self, _vm: &mut Vm3<'a>, _stop: DebugStop) -> DebugResume {
            DebugResume::Step(DebugStep::Continue)
        }
    }
    struct Watcher(Rc<RefCell<Vec<Option<i32>>>>);
    impl DebugInstaller for Watcher {
        fn install<'a>(self: Box<Self>, target: DebugTarget<'a>) -> DebugInstall<'a> {
            let seen = self.0;
            let unit = target.compiler.unit();
            let program = target.programs[unit];
            let compiler = target.compiler;
            DebugInstall {
                host: Box::new(Continue),
                idle: Box::new(move |vm: &mut Vm3<'a>| {
                    let code = compiler
                        .compile_in_project(unit, program, FrameInput::Watch("Count() * 10"))
                        .expect("the watch compiles for no procedure");
                    let value = vm
                        .debug_execute_idle(unit, code, None)
                        .expect("the watch runs between calls")
                        .and_then(|value| value.as_i32());
                    seen.borrow_mut().push(value);
                }),
                take_reset: Box::new(|| false),
            }
        }
    }
    let session = debug_module().into_session(Backend::Interpreter).unwrap();
    let count = session
        .bind("Udfs", "Count", ProcedureKind::Function)
        .unwrap();
    let seen = Rc::new(RefCell::new(Vec::new()));
    session
        .attach_debugger(Box::new(Watcher(Rc::clone(&seen))))
        .unwrap();
    assert_eq!(
        session.call_bound(&count, &[], 10_000).unwrap().as_i32(),
        Some(1)
    );
    session.debug_idle().unwrap();
    assert_eq!(
        session.call_bound(&count, &[], 10_000).unwrap().as_i32(),
        Some(3)
    );
    assert_eq!(*seen.borrow(), [Some(20)]);
}

/// dc-k7ic2: a watch or Immediate line names a library member the project does not use. The
/// VBE evaluates it at a stop (dah1 saw it refused for `Application.CalculationState` in DNA
/// Calc); the project here uses only `Lookup(..).Value`, in a procedure after the stopped one.
mod library_members {
    use super::*;
    use crate::service_early_binding::{NodeKind, TestHost, TwoLibResolver, World, make_object};

    /// Line 3 is the breakpoint's.
    const API: &str = "Public Function Probe() As Long\n    Dim n As Long\n    Probe = n + 1\nEnd Function\nPublic Function ReadA1() As Variant\n    ReadA1 = Lookup(\"A1\").Value\nEnd Function\n";

    fn manifest() -> sym::SymbolProjectManifest {
        let library = |name: &str| sym::ProjectReference::TypeLibrary {
            name: name.into(),
            guid: None,
            version_major: Some(1),
            version_minor: Some(0),
            lcid: None,
            import_lib: None,
        };
        sym::SymbolProjectManifest {
            project_name: "VBAProject".into(),
            project_kind: sym::ProjectKind::Library,
            modules: vec![sym::ModuleUnit {
                module_name: "Api".into(),
                module_kind: sym::ModuleKind::Procedural,
                attributes: sym::ModuleAttributes::named("Api"),
                source: API.into(),
            }],
            references: vec![library("AlphaLib"), library("BetaLib")],
            reference_projects: vec![],
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        }
    }

    /// A watch's numeric value (`Place` gives a Single).
    fn number(value: Variant) -> Option<f64> {
        value
            .as_f64()
            .or_else(|| value.as_f32().map(f64::from))
            .or_else(|| value.as_i32().map(f64::from))
    }

    /// Each watch's value, or why it did not compile or run.
    type Values = Rc<RefCell<Vec<Result<Option<f64>, String>>>>;

    /// What the stop and the idle handler evaluated.
    #[derive(Default)]
    struct Evaluated {
        /// The watch `Lookup("A1").Place(1, 2)` at the stop.
        at_stop: Vec<Result<Option<f64>, String>>,
        /// The Immediate line at the stop.
        immediate: Vec<Result<(), String>>,
        /// The watch `Lookup("C3").Panel.Content.Text` after it: the Content type and its
        /// library appear nowhere in the project.
        text: Vec<Result<Option<String>, String>>,
        /// The watch `Lookup("A1").Place(2, 3) + Len(Lookup("A1").Panel.Content.Text)` while
        /// no VBA runs.
        idle: Vec<Result<Option<f64>, String>>,
    }

    struct AtStop<'a> {
        target: Rc<DebugTarget<'a>>,
        seen: Rc<RefCell<Evaluated>>,
    }
    impl<'a> DebugHost<'a> for AtStop<'a> {
        fn stopped(&mut self, vm: &mut Vm3<'a>, stop: DebugStop) -> DebugResume {
            let unit = stop.at.unit;
            let program = self.target.programs[unit];
            let map = self.target.maps[unit].expect("the project's map");
            let frame = vm.debug_frames().last().cloned().expect("a frame");
            let compile = |input| {
                self.target
                    .compiler
                    .compile_in_frame(unit, program, map, frame.at.func, input)
                    .map_err(|error| error.to_string())
            };
            let watch = compile(FrameInput::Watch("Lookup(\"A1\").Place(1, 2)")).and_then(|code| {
                vm.debug_execute(&frame, code)
                    .map(|value| value.and_then(number))
                    .map_err(|error| error.to_string())
            });
            let immediate = compile(FrameInput::Immediate(
                "Lookup(\"B2\").Value = Lookup(\"A1\").Place(n, 4): Lookup(\"A1\").Panel.Content.Text = \"n=\" & n",
            ))
            .and_then(|code| {
                vm.debug_execute(&frame, code)
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            });
            let text =
                compile(FrameInput::Watch("Lookup(\"C3\").Panel.Content.Text")).and_then(|code| {
                    vm.debug_execute(&frame, code)
                        .map(|value| {
                            value.and_then(|value| {
                                value.as_bstr().map(|text| text.as_str().to_owned())
                            })
                        })
                        .map_err(|error| error.to_string())
                });
            let mut seen = self.seen.borrow_mut();
            seen.at_stop.push(watch);
            seen.immediate.push(immediate);
            seen.text.push(text);
            DebugResume::Step(DebugStep::Continue)
        }
    }

    struct Installer(Rc<RefCell<Evaluated>>);
    impl DebugInstaller for Installer {
        fn install<'a>(self: Box<Self>, target: DebugTarget<'a>) -> DebugInstall<'a> {
            let map = target.maps.last().copied().flatten().expect("a source map");
            let module = &map.modules[map.module_index("Api").expect("module Api") as usize];
            let SourceResolution::Bound(bound) = map.resolve_line("Api", module.revision, 3) else {
                panic!("line 3 has no statement");
            };
            let unit = target.compiler.unit();
            let at = CodeLocation {
                unit,
                func: bound.at.func,
                block: bound.entry,
            };
            let program = target.programs[unit];
            let target = Rc::new(target);
            let idle_target = Rc::clone(&target);
            let idle_seen = Rc::clone(&self.0);
            DebugInstall {
                host: Box::new(AtStop {
                    target,
                    seen: self.0,
                }),
                idle: Box::new(move |vm: &mut Vm3<'a>| {
                    vm.set_breakpoint(at);
                    let value = idle_target
                        .compiler
                        .compile_in_project(
                            unit,
                            program,
                            FrameInput::Watch(
                                "Lookup(\"A1\").Place(2, 3) + Len(Lookup(\"A1\").Panel.Content.Text)",
                            ),
                        )
                        .map_err(|error| error.to_string())
                        .and_then(|code| {
                            vm.debug_execute_idle(unit, code, None)
                                .map(|value| value.and_then(number))
                                .map_err(|error| error.to_string())
                        });
                    idle_seen.borrow_mut().idle.push(value);
                }),
                take_reset: Box::new(|| false),
            }
        }
    }

    #[test]
    fn a_watch_and_an_immediate_line_call_a_member_the_project_does_not_use() {
        let world = Rc::new(World::default());
        world
            .cells
            .borrow_mut()
            .insert("A1".into(), Variant::from_i32(42));
        let root = make_object(world.clone(), NodeKind::Root);
        let host = Arc::new(TestHost {
            base: calcvba_hal::adapters::builder::HostBuilder::new().build(),
            root: std::sync::Mutex::new(Some(Variant::from_object_ref(root.object_ref()))),
        });
        let session = Module::load_project_for_debugging(
            &manifest(),
            Arc::new(TwoLibResolver),
            portability::Mode::Native,
        )
        .unwrap()
        .with_host(host)
        .into_session(Backend::Interpreter)
        .unwrap();
        let seen = Rc::new(RefCell::new(Evaluated::default()));
        session
            .attach_debugger(Box::new(Installer(Rc::clone(&seen))))
            .unwrap();
        // Design mode: the watch compiles for no procedure and calls Place.
        session.debug_idle().unwrap();
        assert_eq!(seen.borrow().idle, [Ok(Some(5.0))]);
        let probe = session
            .bind("Api", "Probe", ProcedureKind::Function)
            .unwrap();
        let value = session.call_bound(&probe, &[], 10_000).unwrap();
        assert_eq!(value.as_i32(), Some(1));
        {
            let seen = seen.borrow();
            assert_eq!(seen.at_stop, [Ok(Some(3.0))]);
            assert_eq!(seen.immediate, [Ok(())]);
            assert_eq!(seen.text, [Ok(Some("n=0".to_owned()))]);
        }
        // The Immediate line wrote B2 through Value's Let, which the project never calls.
        assert_eq!(
            world.cells.borrow().get("B2").cloned().and_then(number),
            Some(4.0)
        );
        // The project's own library calls run as compiled.
        let read = session
            .bind("Api", "ReadA1", ProcedureKind::Function)
            .unwrap();
        let value = session.call_bound(&read, &[], 10_000).unwrap();
        assert_eq!(value.as_i32(), Some(42));
    }

    /// At the nested stop: the watch `Lookup("A1").Place(n, 2)`, which needs only what the
    /// project uses, then `Len(Lookup("A1").Panel.Content.Text) + n`, which needs what the line
    /// it is nested in added.
    struct Nested<'a> {
        target: Rc<DebugTarget<'a>>,
        seen: Values,
    }
    impl<'a> DebugHost<'a> for Nested<'a> {
        fn stopped(&mut self, vm: &mut Vm3<'a>, stop: DebugStop) -> DebugResume {
            let unit = stop.at.unit;
            let frame = vm.debug_frames().last().cloned().expect("a frame");
            for watch in [
                "Lookup(\"A1\").Place(n, 2)",
                "Len(Lookup(\"A1\").Panel.Content.Text) + n",
            ] {
                let value = self
                    .target
                    .compiler
                    .compile_in_frame(
                        unit,
                        self.target.programs[unit],
                        self.target.maps[unit].expect("the project's map"),
                        frame.at.func,
                        FrameInput::Watch(watch),
                    )
                    .map_err(|error| error.to_string())
                    .and_then(|code| {
                        vm.debug_execute(&frame, code)
                            .map(|value| value.and_then(number))
                            .map_err(|error| error.to_string())
                    });
                self.seen.borrow_mut().push(value);
            }
            DebugResume::Step(DebugStep::Continue)
        }
    }

    /// At the first stop: an Immediate line that sets the panel's text through members the
    /// project does not use, then calls Probe, which stops again at the breakpoint.
    struct Outer<'a> {
        target: Rc<DebugTarget<'a>>,
        seen: Values,
        line: Rc<RefCell<Option<Result<(), String>>>>,
    }
    impl<'a> DebugHost<'a> for Outer<'a> {
        fn stopped(&mut self, vm: &mut Vm3<'a>, stop: DebugStop) -> DebugResume {
            let unit = stop.at.unit;
            let frame = vm.debug_frames().last().cloned().expect("a frame");
            let outcome = self
                .target
                .compiler
                .compile_in_frame(
                    unit,
                    self.target.programs[unit],
                    self.target.maps[unit].expect("the project's map"),
                    frame.at.func,
                    FrameInput::Immediate("Lookup(\"A1\").Panel.Content.Text = \"abc\": Probe"),
                )
                .map_err(|error| error.to_string())
                .and_then(|code| {
                    let nested = Nested {
                        target: Rc::clone(&self.target),
                        seen: Rc::clone(&self.seen),
                    };
                    vm.debug_execute_nested(&frame, code, Box::new(nested))
                        .map(|_| ())
                        .map_err(|error| error.to_string())
                });
            *self.line.borrow_mut() = Some(outcome);
            DebugResume::Step(DebugStep::Continue)
        }
    }

    /// A stop nested in an Immediate line that called library members the project does not
    /// use: a watch there compiles against the project and runs with the line's members.
    #[test]
    fn a_watch_at_a_stop_nested_in_an_immediate_line_runs_with_its_library_members() {
        struct Install {
            seen: Values,
            line: Rc<RefCell<Option<Result<(), String>>>>,
        }
        impl DebugInstaller for Install {
            fn install<'a>(self: Box<Self>, target: DebugTarget<'a>) -> DebugInstall<'a> {
                let map = target.maps.last().copied().flatten().expect("a source map");
                let module = &map.modules[map.module_index("Api").expect("module Api") as usize];
                let SourceResolution::Bound(bound) = map.resolve_line("Api", module.revision, 3)
                else {
                    panic!("line 3 has no statement");
                };
                let at = CodeLocation {
                    unit: target.compiler.unit(),
                    func: bound.at.func,
                    block: bound.entry,
                };
                DebugInstall {
                    host: Box::new(Outer {
                        target: Rc::new(target),
                        seen: self.seen,
                        line: self.line,
                    }),
                    idle: Box::new(move |vm: &mut Vm3<'a>| {
                        vm.set_breakpoint(at);
                    }),
                    take_reset: Box::new(|| false),
                }
            }
        }
        let world = Rc::new(World::default());
        let root = make_object(world.clone(), NodeKind::Root);
        let host = Arc::new(TestHost {
            base: calcvba_hal::adapters::builder::HostBuilder::new().build(),
            root: std::sync::Mutex::new(Some(Variant::from_object_ref(root.object_ref()))),
        });
        let session = Module::load_project_for_debugging(
            &manifest(),
            Arc::new(TwoLibResolver),
            portability::Mode::Native,
        )
        .unwrap()
        .with_host(host)
        .into_session(Backend::Interpreter)
        .unwrap();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let line = Rc::new(RefCell::new(None));
        session
            .attach_debugger(Box::new(Install {
                seen: Rc::clone(&seen),
                line: Rc::clone(&line),
            }))
            .unwrap();
        session.debug_idle().unwrap();
        let probe = session
            .bind("Api", "Probe", ProcedureKind::Function)
            .unwrap();
        let value = session.call_bound(&probe, &[], 10_000).unwrap();
        assert_eq!(value.as_i32(), Some(1));
        assert_eq!(*line.borrow(), Some(Ok(())));
        assert_eq!(*seen.borrow(), [Ok(Some(2.0)), Ok(Some(3.0))]);
    }

    /// cvr1 12:19 finding 8, at the nested stop: watches compiled against the numbering the
    /// unit runs with there (`Vm3::debug_input_base`, the line's library interfaces after the
    /// project's), as the agent compiles them.
    struct NestedOther<'a> {
        target: Rc<DebugTarget<'a>>,
        seen: Values,
    }
    impl<'a> DebugHost<'a> for NestedOther<'a> {
        fn stopped(&mut self, vm: &mut Vm3<'a>, stop: DebugStop) -> DebugResume {
            let unit = stop.at.unit;
            let frame = vm.debug_frames().last().cloned().expect("a frame");
            let program = vm.debug_input_base(unit, self.target.programs[unit]);
            for watch in [
                "Lookup(\"A1\").Place(n, 2)",
                "Len(Lookup(\"A1\").Panel.Content.Text) + n",
            ] {
                let value = self
                    .target
                    .compiler
                    .compile_in_frame(
                        unit,
                        &program,
                        self.target.maps[unit].expect("the project's map"),
                        frame.at.func,
                        FrameInput::Watch(watch),
                    )
                    .map_err(|error| error.to_string())
                    .and_then(|code| {
                        vm.debug_execute(&frame, code)
                            .map(|value| value.and_then(number))
                            .map_err(|error| error.to_string())
                    });
                self.seen.borrow_mut().push(value);
            }
            DebugResume::Step(DebugStep::Continue)
        }
    }

    /// At the first stop: an Immediate line that sets n and the panel's text through members the
    /// project does not use, then calls Probe, which stops again at the breakpoint.
    struct OuterPanel<'a> {
        target: Rc<DebugTarget<'a>>,
        seen: Values,
        line: Rc<RefCell<Option<Result<(), String>>>>,
    }
    impl<'a> DebugHost<'a> for OuterPanel<'a> {
        fn stopped(&mut self, vm: &mut Vm3<'a>, stop: DebugStop) -> DebugResume {
            let unit = stop.at.unit;
            let frame = vm.debug_frames().last().cloned().expect("a frame");
            let outcome = self
                .target
                .compiler
                .compile_in_frame(
                    unit,
                    self.target.programs[unit],
                    self.target.maps[unit].expect("the project's map"),
                    frame.at.func,
                    FrameInput::Immediate(
                        "n = 5: Lookup(\"A1\").Panel.Content.Text = \"abc\": Probe",
                    ),
                )
                .map_err(|error| error.to_string())
                .and_then(|code| {
                    let nested = NestedOther {
                        target: Rc::clone(&self.target),
                        seen: Rc::clone(&self.seen),
                    };
                    vm.debug_execute_nested(&frame, code, Box::new(nested))
                        .map(|_| ())
                        .map_err(|error| error.to_string())
                });
            *self.line.borrow_mut() = Some(outcome);
            DebugResume::Step(DebugStep::Continue)
        }
    }

    /// cvr1 12:19 finding 8: input at a stop nested in an Immediate line compiles against the
    /// import and library interface tables the unit runs with there, the line's members after
    /// the project's (`Vm3::debug_input_base`, which the agent uses): a watch through the
    /// project's member and one through the line's run there. The agent's test
    /// (`input_at_a_nested_stop_calls_a_member_the_outer_line_does_not`) has input that names
    /// what neither the project nor the line uses, refused before.
    #[test]
    fn a_nested_stop_compiles_input_against_the_tables_the_unit_runs_with() {
        struct Install {
            seen: Values,
            line: Rc<RefCell<Option<Result<(), String>>>>,
        }
        impl DebugInstaller for Install {
            fn install<'a>(self: Box<Self>, target: DebugTarget<'a>) -> DebugInstall<'a> {
                let map = target.maps.last().copied().flatten().expect("a source map");
                let module = &map.modules[map.module_index("Api").expect("module Api") as usize];
                let SourceResolution::Bound(bound) = map.resolve_line("Api", module.revision, 3)
                else {
                    panic!("line 3 has no statement");
                };
                let at = CodeLocation {
                    unit: target.compiler.unit(),
                    func: bound.at.func,
                    block: bound.entry,
                };
                DebugInstall {
                    host: Box::new(OuterPanel {
                        target: Rc::new(target),
                        seen: self.seen,
                        line: self.line,
                    }),
                    idle: Box::new(move |vm: &mut Vm3<'a>| {
                        vm.set_breakpoint(at);
                    }),
                    take_reset: Box::new(|| false),
                }
            }
        }
        let world = Rc::new(World::default());
        let root = make_object(world.clone(), NodeKind::Root);
        let host = Arc::new(TestHost {
            base: calcvba_hal::adapters::builder::HostBuilder::new().build(),
            root: std::sync::Mutex::new(Some(Variant::from_object_ref(root.object_ref()))),
        });
        let session = Module::load_project_for_debugging(
            &manifest(),
            Arc::new(TwoLibResolver),
            portability::Mode::Native,
        )
        .unwrap()
        .with_host(host)
        .into_session(Backend::Interpreter)
        .unwrap();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let line = Rc::new(RefCell::new(None));
        session
            .attach_debugger(Box::new(Install {
                seen: Rc::clone(&seen),
                line: Rc::clone(&line),
            }))
            .unwrap();
        session.debug_idle().unwrap();
        let probe = session
            .bind("Api", "Probe", ProcedureKind::Function)
            .unwrap();
        let value = session.call_bound(&probe, &[], 10_000).unwrap();
        assert_eq!(value.as_i32(), Some(6));
        assert_eq!(*line.borrow(), Some(Ok(())));
        assert_eq!(*seen.borrow(), [Ok(Some(7.0)), Ok(Some(8.0))]);
    }

    /// At the first stop: ReadA1, which is not on the stack, edited to read the panel's text
    /// through members the project does not use (Panel, Content.Text), and the run continues
    /// with the edit.
    struct EditAtStop<'a> {
        target: DebugTarget<'a>,
        outcome: Rc<RefCell<Option<Result<(), String>>>>,
    }
    impl<'a> DebugHost<'a> for EditAtStop<'a> {
        fn stopped(&mut self, vm: &mut Vm3<'a>, stop: DebugStop) -> DebugResume {
            let unit = stop.at.unit;
            let program = self.target.programs[unit];
            let text = API.replace(
                "    ReadA1 = Lookup(\"A1\").Value\n",
                "    ReadA1 = Len(Lookup(\"A1\").Panel.Content.Text) + Lookup(\"A1\").Value + 100\n",
            );
            let edits = [("Api", text.as_str())];
            let outcome = self
                .target
                .compiler
                .compile_edit(unit, &edits, program)
                .and_then(|(program, map)| {
                    vm.debug_replace_program(unit, program, &map)
                        .map(|_| ())
                        .map_err(|error| error.to_string())
                });
            if outcome.is_ok() {
                self.target.compiler.edited(unit, &edits);
            }
            *self.outcome.borrow_mut() = Some(outcome);
            DebugResume::Step(DebugStep::Continue)
        }
    }

    /// An edit at a stop that calls library members the project does not use is a body-only
    /// edit, which the VBE takes without a reset (RUN-ON-WINDOWS Q8 b, c, h; rvf4 W2 asks for
    /// this case): the run continues with it.
    #[test]
    fn an_edit_at_a_stop_can_call_a_member_the_project_does_not_use() {
        struct Install(Rc<RefCell<Option<Result<(), String>>>>);
        impl DebugInstaller for Install {
            fn install<'a>(self: Box<Self>, target: DebugTarget<'a>) -> DebugInstall<'a> {
                let map = target.maps.last().copied().flatten().expect("a source map");
                let module = &map.modules[map.module_index("Api").expect("module Api") as usize];
                let SourceResolution::Bound(bound) = map.resolve_line("Api", module.revision, 3)
                else {
                    panic!("line 3 has no statement");
                };
                let at = CodeLocation {
                    unit: target.compiler.unit(),
                    func: bound.at.func,
                    block: bound.entry,
                };
                DebugInstall {
                    host: Box::new(EditAtStop {
                        target,
                        outcome: self.0,
                    }),
                    idle: Box::new(move |vm: &mut Vm3<'a>| {
                        vm.set_breakpoint(at);
                    }),
                    take_reset: Box::new(|| false),
                }
            }
        }
        let world = Rc::new(World::default());
        world
            .cells
            .borrow_mut()
            .insert("A1".into(), Variant::from_i32(42));
        let root = make_object(world.clone(), NodeKind::Root);
        let host = Arc::new(TestHost {
            base: calcvba_hal::adapters::builder::HostBuilder::new().build(),
            root: std::sync::Mutex::new(Some(Variant::from_object_ref(root.object_ref()))),
        });
        let session = Module::load_project_for_debugging(
            &manifest(),
            Arc::new(TwoLibResolver),
            portability::Mode::Native,
        )
        .unwrap()
        .with_host(host)
        .into_session(Backend::Interpreter)
        .unwrap();
        let outcome = Rc::new(RefCell::new(None));
        session
            .attach_debugger(Box::new(Install(Rc::clone(&outcome))))
            .unwrap();
        session.debug_idle().unwrap();
        let probe = session
            .bind("Api", "Probe", ProcedureKind::Function)
            .unwrap();
        let value = session.call_bound(&probe, &[], 10_000).unwrap();
        assert_eq!(value.as_i32(), Some(1));
        assert_eq!(*outcome.borrow(), Some(Ok(())));
        let read = session
            .bind("Api", "ReadA1", ProcedureKind::Function)
            .unwrap();
        let value = session.call_bound(&read, &[], 10_000).unwrap();
        assert_eq!(number(value), Some(142.0));
    }
}
