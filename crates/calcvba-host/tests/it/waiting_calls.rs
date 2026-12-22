//! A host call that waits for its answer (a MsgBox on a page) parks the run and continues it once.
// A session takes its host in an `Arc`, also one of a single thread.
#![allow(clippy::arc_with_non_send_sync)]

use calcvba_hal::adapters::builder::HostBuilder;
use calcvba_hal::error::{HalError, HalResult};
use calcvba_hal::model::{CapabilityId, HalDescriptor, HalProfileId, HostPolicy};
use calcvba_hal::traits::*;
use calcvba_host::{
    Backend, DebugInstall, DebugInstaller, DebugTarget, Error, Module, OwnedSession, ProcedureKind,
    portability,
};
use calcvba_host_api::CallProgress;
use calcvba_ir::source_map::SourceResolution;
use calcvba_runtime::Variant;
use calcvba_symbol::manifest as sym;
use calcvba_vm3::Vm3;
use calcvba_vm3::debug::{CodeLocation, DebugHost, DebugResume, DebugStep, DebugStop};
use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

struct PromptHost {
    base: Arc<dyn HostServices>,
    /// What VBA did, in order: `Debug.Print` text and the prompts it showed.
    log: Arc<Mutex<Vec<String>>>,
    answers: Mutex<VecDeque<i32>>,
}

struct Prints(Arc<Mutex<Vec<String>>>);

impl calcvba_hal::callbacks::HostCallbacks for Prints {
    fn on_msg_box(&self, _: &str, _: i32) -> i32 {
        1
    }
    fn on_input_box(&self, _: &str, default: &str) -> String {
        default.into()
    }
    fn on_status_bar(&self, _: &str) {}
    fn on_debug_print(&self, text: &str) {
        self.0.lock().unwrap().push(text.trim_end().into());
    }
}

impl HostServices for PromptHost {
    fn profile(&self) -> HalProfileId {
        self.base.profile()
    }
    fn descriptor(&self) -> HalDescriptor {
        self.base.descriptor()
    }
    fn policy(&self) -> &HostPolicy {
        self.base.policy()
    }
    fn console(&self) -> &dyn ConsoleHal {
        self.base.console()
    }
    fn ui(&self) -> &dyn UiInteractionHal {
        self
    }
    fn events(&self) -> &dyn EventPumpHal {
        self.base.events()
    }
    fn fs(&self) -> &dyn FileSystemHal {
        self.base.fs()
    }
    fn process(&self) -> &dyn ProcessEnvHal {
        self.base.process()
    }
    fn com(&self) -> &dyn ComHal {
        self.base.com()
    }
    fn time_locale(&self) -> &dyn TimeLocaleHal {
        self.base.time_locale()
    }
    fn dynlink(&self) -> &dyn DynamicLinkHal {
        self.base.dynlink()
    }
    fn diag(&self) -> &dyn DiagnosticsHal {
        self.base.diag()
    }
}

impl UiInteractionHal for PromptHost {
    fn msg_box(&self, call: calcvba_hal::MsgBoxCall) -> HalResult<Variant> {
        let text = |value: &Variant| value.as_bstr().map(|p| p.to_string()).unwrap_or_default();
        let prompt = match text(&call.title) {
            title if title.is_empty() => text(&call.prompt),
            title => format!("{title}: {}", text(&call.prompt)),
        };
        let again = calcvba_hal::wait::take_repeated();
        assert_eq!(again, !self.answers.lock().unwrap().is_empty(), "{prompt}");
        if let Some(answer) = self.answers.lock().unwrap().pop_front() {
            return Ok(Variant::from_i32(answer));
        }
        let what = if calcvba_hal::wait::request() {
            "asked"
        } else {
            "refused"
        };
        self.log.lock().unwrap().push(format!("{what} {prompt}"));
        Err(HalError::adapter_fault(
            self.profile(),
            CapabilityId::UiInteraction,
            "msg_box",
            "no answer yet",
        ))
    }
}

struct Run {
    session: OwnedSession,
    host: Arc<PromptHost>,
}

impl Run {
    fn new(source: &str, backend: Backend) -> Self {
        Self::load(Module::load("Main", source).unwrap(), backend)
    }
    fn load(module: Module, backend: Backend) -> Self {
        let log = Arc::new(Mutex::new(Vec::new()));
        let base = HostBuilder::new()
            .profile(HalProfileId::Linux)
            .callbacks(Arc::new(Prints(log.clone())))
            .build();
        let host = Arc::new(PromptHost {
            base,
            log,
            answers: Mutex::default(),
        });
        let session = module
            .with_host(host.clone())
            .into_session(backend)
            .unwrap();
        Self { session, host }
    }
    fn start_with(&self, name: &str, steps: u64) -> Result<CallProgress, Error> {
        let bound = self
            .session
            .bind("Main", name, ProcedureKind::Function)
            .unwrap();
        self.session.call_bound_waiting(&bound, &[], steps)
    }
    fn start(&self, name: &str) -> Result<CallProgress, Error> {
        self.start_with(name, 100_000)
    }
    fn answer(&self, value: i32) -> Result<CallProgress, Error> {
        self.host.answers.lock().unwrap().push_back(value);
        self.session.resume_waiting()
    }
    fn call(&self, name: &str) -> Result<Variant, Error> {
        let bound = self
            .session
            .bind("Main", name, ProcedureKind::Function)
            .unwrap();
        self.session.call_bound(&bound, &[], 100_000)
    }
    fn log(&self) -> Vec<String> {
        std::mem::take(&mut self.host.log.lock().unwrap())
    }
}

fn returned(progress: Result<CallProgress, Error>) -> i32 {
    match progress.unwrap() {
        CallProgress::Returned(value) => value.as_i32().unwrap(),
        CallProgress::Waiting => panic!("still waiting"),
    }
}

fn waits(progress: Result<CallProgress, Error>) {
    assert!(
        matches!(progress, Ok(CallProgress::Waiting)),
        "{progress:?}"
    );
}

const TWO: &str = r#"
Private count As Long
Private Function NextText() As String
    count = count + 1
    NextText = "p" & count
End Function
Private Function Ask(ByVal prefix As String) As Long
    Dim i As Long
    For i = 1 To 1
        Debug.Print "before " & prefix
        Ask = i * 10 + MsgBox(prefix & NextText(), 4)
        Debug.Print "after " & prefix
    Next
End Function
Public Function Two() As Long
    Two = Ask("a") * 100 + Ask("b")
End Function
Public Function Counted() As Long
    Counted = count
End Function
"#;

#[test]
fn each_statement_runs_once_around_two_prompts() {
    let run = Run::new(TWO, Backend::Interpreter);
    waits(run.start("Two"));
    // Nothing else of the project runs while it waits.
    assert!(matches!(run.call("Counted"), Err(Error::Reentry)));
    assert!(matches!(run.start("Counted"), Err(Error::Reentry)));
    waits(run.answer(6));
    assert_eq!(returned(run.answer(7)), 1617);
    assert_eq!(
        run.log(),
        [
            "before a",
            "asked ap1",
            "after a",
            "before b",
            "asked bp2",
            "after b"
        ]
    );
    assert_eq!(run.call("Counted").unwrap().as_i32(), Some(2));
    assert!(matches!(run.session.resume_waiting(), Err(Error::Reentry)));
}

#[test]
fn an_error_handler_never_sees_the_wait() {
    let run = Run::new(
        r#"
Public Function Guarded() As Long
    On Error Resume Next
    Guarded = MsgBox("one")
    If Err.Number <> 0 Then Guarded = -1
    On Error GoTo Failed
    Guarded = Guarded + MsgBox("two", 0, "Title")
    Err.Raise 5
Failed:
    Guarded = Guarded * 10 + Err.Number
End Function
"#,
        Backend::Interpreter,
    );
    waits(run.start("Guarded"));
    waits(run.answer(1));
    assert_eq!(returned(run.answer(2)), 35);
    assert_eq!(run.log(), ["asked one", "asked Title: two"]);
}

#[test]
fn a_cancelled_run_runs_nothing_more() {
    let run = Run::new(TWO, Backend::Interpreter);
    waits(run.start("Two"));
    run.session.cancel_waiting();
    run.session.cancel_waiting();
    assert_eq!(run.log(), ["before a", "asked ap1"]);
    assert!(matches!(run.session.resume_waiting(), Err(Error::Reentry)));
    // The project is usable again, with what the run had done.
    assert_eq!(run.call("Counted").unwrap().as_i32(), Some(1));
    waits(run.start("Two"));
    waits(run.answer(6));
    assert_eq!(returned(run.answer(6)), 1616);
}

#[test]
fn the_budget_covers_the_whole_run() {
    let source = r#"
Public Function Spin() As Long
    Dim i As Long, answer As Long
    For i = 1 To 300: Next
    answer = MsgBox("half")
    For i = 1 To 300: Next
    Spin = answer
End Function
"#;
    let run = Run::new(source, Backend::Interpreter);
    let half = (0..20)
        .map(|n| 200 << n)
        .find(|&steps| matches!(run.start_with("Spin", steps), Ok(CallProgress::Waiting)))
        .unwrap();
    run.session.cancel_waiting();
    // Enough for the first loop leaves too little for the second.
    let enough = (half / 2..=half)
        .find(|&steps| {
            let waiting = matches!(run.start_with("Spin", steps), Ok(CallProgress::Waiting));
            run.session.cancel_waiting();
            waiting
        })
        .unwrap();
    waits(run.start_with("Spin", enough + 10));
    assert!(matches!(run.answer(1), Err(Error::BudgetExceeded)));
    run.host.answers.lock().unwrap().clear();
    waits(run.start_with("Spin", enough * 3));
    assert_eq!(returned(run.answer(3)), 3);
}

/// A plain call has nobody to resume it, so its prompt is refused as before; nor can a JIT run
/// park.
#[test]
fn a_call_that_cannot_wait_gets_the_hosts_error() {
    let run = Run::new(TWO, Backend::Interpreter);
    assert!(run.call("Two").is_err());
    assert_eq!(run.log(), ["before a", "refused ap1"]);
    if cfg!(feature = "jit") {
        let run = Run::new(TWO, Backend::Jit);
        assert!(run.start("Two").is_err());
        assert_eq!(run.log(), ["before a", "refused ap1"]);
        assert_eq!(run.call("Counted").unwrap().as_i32(), Some(1));
    }
}

#[test]
fn end_after_a_prompt_resets_the_project() {
    let run = Run::new(
        r#"
Private kept As Long
Public Function Ender() As Long
    kept = 5
    If MsgBox("end?") = 6 Then End
    Ender = kept
End Function
Public Function Kept_() As Long
    Kept_ = kept
End Function
"#,
        Backend::Interpreter,
    );
    waits(run.start("Ender"));
    assert_eq!(returned(run.answer(7)), 5);
    assert_eq!(run.call("Kept_").unwrap().as_i32(), Some(5));
    waits(run.start("Ender"));
    assert!(matches!(run.answer(6), Err(Error::Ended)));
    assert_eq!(run.call("Kept_").unwrap().as_i32(), Some(0));
}

/// Stops at a line of module Main and continues from there.
struct StopAt {
    line: u32,
    stops: Rc<Cell<usize>>,
}

struct Continue(Rc<Cell<usize>>);

impl<'a> DebugHost<'a> for Continue {
    fn stopped(&mut self, _: &mut Vm3<'a>, _: DebugStop) -> DebugResume {
        self.0.set(self.0.get() + 1);
        DebugResume::Step(DebugStep::Continue)
    }
}

impl DebugInstaller for StopAt {
    fn install<'a>(self: Box<Self>, target: DebugTarget<'a>) -> DebugInstall<'a> {
        let map = target.maps.last().copied().flatten().expect("a source map");
        let module = &map.modules[map.module_index("Main").expect("module Main") as usize];
        let SourceResolution::Bound(bound) = map.resolve_line("Main", module.revision, self.line)
        else {
            panic!("line {} has no statement", self.line);
        };
        let at = CodeLocation {
            unit: target.programs.len() - 1,
            func: bound.at.func,
            block: bound.entry,
        };
        DebugInstall {
            host: Box::new(Continue(self.stops)),
            idle: Box::new(move |vm: &mut Vm3<'a>| assert!(vm.set_breakpoint(at))),
            take_reset: Box::new(|| false),
        }
    }
}

/// A run that stopped at a breakpoint and continued waits at a prompt like any other, and the
/// answer does not stop it at the prompt's own statement again.
#[test]
fn a_run_waits_under_the_debugger_after_continue() {
    let source = TWO.trim_start();
    let line = |text: &str| source.lines().position(|l| l.contains(text)).unwrap() as u32 + 1;
    let manifest = sym::SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: sym::ProjectKind::Library,
        modules: vec![sym::ModuleUnit {
            module_name: "Main".into(),
            module_kind: sym::ModuleKind::Procedural,
            attributes: sym::ModuleAttributes::named("Main"),
            source: source.into(),
        }],
        references: vec![],
        reference_projects: vec![],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    for at in ["Debug.Print \"before", "MsgBox(", "Debug.Print \"after"] {
        let module = Module::load_project_for_debugging(
            &manifest,
            Arc::new(calcvba_symbol::CatalogTypeLibResolver),
            portability::Mode::Native,
        )
        .unwrap();
        let run = Run::load(module, Backend::Interpreter);
        let stops = Rc::new(Cell::new(0));
        run.session
            .attach_debugger(Box::new(StopAt {
                line: line(at),
                stops: Rc::clone(&stops),
            }))
            .unwrap();
        run.session.debug_idle().unwrap();
        waits(run.start("Two"));
        waits(run.answer(6));
        assert_eq!(returned(run.answer(7)), 1617, "{at}");
        assert_eq!(stops.get(), 2, "{at}");
        assert_eq!(run.log().len(), 6, "{at}");
    }
}

/// The policy records the dialog once, however often the run comes back to it.
#[test]
fn the_audit_has_one_record_for_each_prompt() {
    let run = Run::new(TWO, Backend::Interpreter);
    let policy = Arc::new(calcvba_hal::PolicyHost::safe(run.host.clone()));
    let session = Module::load("Main", TWO)
        .unwrap()
        .with_host(policy.clone())
        .into_session(Backend::Interpreter)
        .unwrap();
    let bound = session
        .bind("Main", "Two", ProcedureKind::Function)
        .unwrap();
    waits(session.call_bound_waiting(&bound, &[], 100_000));
    for answer in [6, 7] {
        run.host.answers.lock().unwrap().push_back(answer);
        session.resume_waiting().unwrap();
    }
    assert_eq!(policy.audit().drain().total, 2);
}
