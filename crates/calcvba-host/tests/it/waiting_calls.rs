//! A host call that waits for its answer (a MsgBox on a page) parks the run and continues it once.
// A session takes its host in an `Arc`, also one of a single thread.
#![allow(clippy::arc_with_non_send_sync)]

use crate::service_early_binding::World;
use calcvba_hal::adapters::builder::HostBuilder;
use calcvba_hal::error::{HalError, HalResult};
use calcvba_hal::model::{CapabilityId, HalDescriptor, HalProfileId, HostPolicy};
use calcvba_hal::traits::*;
use calcvba_hal::wait;
use calcvba_host::{
    Backend, DebugInstall, DebugInstaller, DebugTarget, Error, Module, OwnedSession, ProcedureKind,
    portability,
};
use calcvba_host_api::object::EventCallback;
use calcvba_host_api::{self as api, CallProgress};
use calcvba_ir::source_map::SourceResolution;
use calcvba_runtime::Variant;
use calcvba_symbol::manifest as sym;
use calcvba_vm3::Vm3;
use calcvba_vm3::debug::{CodeLocation, DebugHost, DebugResume, DebugStep, DebugStop};
use std::cell::{Cell, RefCell};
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
        match prompt.as_str() {
            "leave" => {
                // Answers without going on with the handler that waits.
                let _start = wait::deliver(wait::Delivery::Start);
                let _ = deliver();
                assert!(wait::take_paused());
                return Ok(Variant::from_i32(0));
            }
            "stray" => {
                // Goes on with what waits as if it were another kind of call.
                if wait::take_repeated() {
                    let _resume = wait::deliver(wait::Delivery::Resume);
                    return Ok(Variant::from_i32(run()));
                }
                let _start = wait::deliver(wait::Delivery::Start);
                let _ = deliver();
                assert!(wait::take_paused() && wait::request());
                return Err(self.unanswered());
            }
            "nobody" => {
                let _resume = wait::deliver(wait::Delivery::Resume);
                return Ok(Variant::from_i32(raise()));
            }
            _ => {}
        }
        if prompt == "raise" || prompt == "run" {
            return nested(if prompt == "run" { run } else { raise })
                .map(Variant::from_i32)
                .ok_or_else(|| self.unanswered());
        }
        let again = wait::take_repeated();
        assert_eq!(again, !self.answers.lock().unwrap().is_empty(), "{prompt}");
        if let Some(answer) = self.answers.lock().unwrap().pop_front() {
            return Ok(Variant::from_i32(answer));
        }
        let what = if wait::request() { "asked" } else { "refused" };
        self.log.lock().unwrap().push(format!("{what} {prompt}"));
        Err(self.unanswered())
    }
}

impl PromptHost {
    fn unanswered(&self) -> HalError {
        HalError::adapter_fault(
            self.profile(),
            CapabilityId::UiInteraction,
            "msg_box",
            "no answer yet",
        )
    }
}

thread_local! {
    /// The handler of the document's event, which `MsgBox "raise"` raises.
    static HANDLER: RefCell<Option<EventCallback>> = const { RefCell::new(None) };
    /// The project whose public function `Nested` `MsgBox "run"` runs.
    static PROJECT: RefCell<Option<Rc<OwnedSession>>> = const { RefCell::new(None) };
    /// How many of the raises and nested runs further out are parked.
    static PARKED: Cell<usize> = const { Cell::new(0) };
}

/// Raise an event or run a procedure as a host does from a call of a running procedure. `None` when it is
/// parked and the run with it.
fn nested(call: fn() -> i32) -> Option<i32> {
    let resumes = wait::take_repeated() && PARKED.get() > 0;
    let _delivery = if resumes {
        PARKED.set(PARKED.get() - 1);
        Some(wait::deliver(wait::Delivery::Resume))
    } else {
        wait::allowed().then(|| wait::deliver(wait::Delivery::Start))
    };
    let result = call();
    if wait::take_paused() {
        PARKED.set(PARKED.get() + 1);
        assert!(wait::request());
        return None;
    }
    Some(result)
}

/// Raise the document's event: 1 when the handler ended, 2 when it failed.
fn raise() -> i32 {
    if deliver().is_ok() { 1 } else { 2 }
}

fn deliver() -> Result<(), i32> {
    let handler = HANDLER.with_borrow(|handler| handler.clone().unwrap());
    let mut context = api::TypedContext {
        remaining_blocks: 100_000,
    };
    let result = api::with_native_call(&mut context, || handler(&mut [api::Value::Object(None)]));
    api::take_unhandled_event_fault(&context);
    result
}

/// Run `Nested` as `Application.Run` does: its result, or its error's number below zero.
fn run() -> i32 {
    let session = PROJECT.with_borrow(|session| session.clone().unwrap());
    let nested = session
        .bind("Main", "Nested", ProcedureKind::Function)
        .unwrap();
    match session.call_bound_reentrant(&nested, &[]) {
        Ok(value) => value.as_i32().unwrap_or(0),
        Err(Error::Runtime { number, .. }) => -number,
        Err(error) => panic!("{error:?}"),
    }
}

struct Run {
    session: Rc<OwnedSession>,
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
        let session = Rc::new(session);
        PROJECT.set(Some(session.clone()));
        PARKED.set(0);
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

fn each_statement_runs_once_around_two_prompts(backend: Backend) {
    let run = Run::new(TWO, backend);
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

fn an_error_handler_never_sees_the_wait(backend: Backend) {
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
        backend,
    );
    waits(run.start("Guarded"));
    waits(run.answer(1));
    assert_eq!(returned(run.answer(2)), 35);
    assert_eq!(run.log(), ["asked one", "asked Title: two"]);
}

fn a_cancelled_run_runs_nothing_more(backend: Backend) {
    let run = Run::new(TWO, backend);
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

fn the_budget_covers_the_whole_run(backend: Backend) {
    let source = r#"
Public Function Spin() As Long
    Dim i As Long, answer As Long
    For i = 1 To 300: Next
    answer = MsgBox("half")
    For i = 1 To 300: Next
    Spin = answer
End Function
"#;
    let run = Run::new(source, backend);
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

/// A plain call has nobody to resume it, so its prompt is refused as before.
fn a_call_that_cannot_wait_gets_the_hosts_error(backend: Backend) {
    let run = Run::new(TWO, backend);
    assert!(run.call("Two").is_err());
    assert_eq!(run.log(), ["before a", "refused ap1"]);
    assert_eq!(run.call("Counted").unwrap().as_i32(), Some(1));
}

fn end_after_a_prompt_resets_the_project(backend: Backend) {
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
        backend,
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
fn the_audit_has_one_record_for_each_prompt(backend: Backend) {
    let run = Run::new(TWO, backend);
    let policy = Arc::new(calcvba_hal::PolicyHost::safe(run.host.clone()));
    let session = Module::load("Main", TWO)
        .unwrap()
        .with_host(policy.clone())
        .into_session(backend)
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

/// A module with `main` and the document `Doc1`, whose `Changed` event runs `handler`.
fn with_document(main: &str, handler: &str, backend: Backend) -> Run {
    with_modules(main, handler, "", backend).0
}

/// [`with_document`] and the class module `Watcher`, with the world that keeps each subscribed handler.
fn with_modules(main: &str, handler: &str, class: &str, backend: Backend) -> (Run, Rc<World>) {
    use crate::service_early_binding::{NodeKind, TwoLibResolver, make_object};
    let unit = |name: &str, kind, attributes, source: &str| sym::ModuleUnit {
        module_name: name.into(),
        module_kind: kind,
        attributes,
        source: source.into(),
    };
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
    let project = sym::SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: sym::ProjectKind::Library,
        modules: vec![
            unit(
                "Main",
                sym::ModuleKind::Procedural,
                sym::ModuleAttributes::named("Main"),
                main,
            ),
            unit("Doc1", sym::ModuleKind::Document, document, handler),
            unit(
                "Watcher",
                sym::ModuleKind::Class,
                sym::ModuleAttributes::named("Watcher"),
                class,
            ),
        ],
        references: vec![library("AlphaLib"), library("BetaLib")],
        reference_projects: vec![],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let module = Module::load_project_with_portability(
        &project,
        &TwoLibResolver,
        portability::Mode::WindowsFaithful,
    )
    .unwrap();
    let run = Run::load(module, backend);
    let world = Rc::new(World::default());
    let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
    run.session.attach_document("Doc1", &sheet).unwrap();
    HANDLER.set(world.callbacks.borrow().last().cloned());
    PARKED.set(0);
    (run, world)
}

const RAISES: &str = r#"
Public Level As Long
Public Function Write() As Long
    Dim i As Long
    On Error GoTo Failed
    For i = 1 To 2
        Debug.Print "write " & i
        Write = Write * 10 + MsgBox("raise")
    Next
    Write = Write * 10 + MsgBox("own")
    Exit Function
Failed:
    Write = -Err.Number
End Function
Public Function Levels() As Long
    Levels = Level
End Function
"#;

/// Asks, and raises its own event once while it runs.
const NESTS: &str = r#"
Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)
    Dim depth As Long, i As Long
    Level = Level + 1
    depth = Level
    For i = 1 To 1
        Debug.Print "in " & depth
        If depth = 1 Then Debug.Print "nested " & MsgBox("raise")
        Debug.Print depth & " got " & MsgBox("handler " & depth)
    Next
End Sub
"#;

fn a_handler_a_statement_raised_waits_with_its_run(backend: Backend) {
    let run = with_document(RAISES, NESTS, backend);
    waits(run.start("Write"));
    assert_eq!(run.log(), ["write 1", "in 1", "in 2", "asked handler 2"]);
    assert!(matches!(run.call("Levels"), Err(Error::Reentry)));
    // The handler of the nested raise ends, and the one that raised it asks its own question.
    waits(run.answer(6));
    assert_eq!(run.log(), ["2 got 6", "nested 1", "asked handler 1"]);
    // The statement that raised the event goes on once, and raises the next one.
    waits(run.answer(7));
    assert_eq!(run.log(), ["1 got 7", "write 2", "in 3", "asked handler 3"]);
    waits(run.answer(1));
    assert_eq!(run.log(), ["3 got 1", "asked own"]);
    assert_eq!(returned(run.answer(4)), 114);
    assert_eq!(run.call("Levels").unwrap().as_i32(), Some(3));
}

fn a_run_given_up_in_a_handler_runs_nothing_more(backend: Backend) {
    let run = with_document(RAISES, NESTS, backend);
    waits(run.start("Write"));
    run.session.cancel_waiting();
    PARKED.set(0);
    assert_eq!(run.log(), ["write 1", "in 1", "in 2", "asked handler 2"]);
    assert_eq!(run.call("Levels").unwrap().as_i32(), Some(2));
    waits(run.start("Write"));
    assert_eq!(run.log(), ["write 1", "in 3", "asked handler 3"]);
}

fn a_handler_keeps_its_own_error_state_while_it_waits(backend: Backend) {
    let run = with_document(
        RAISES,
        r#"
Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)
    On Error Resume Next
    Err.Raise 11
    Debug.Print "error " & Err.Number & " " & MsgBox("ask") & " " & Err.Number
    Err.Raise 13
    Debug.Print "error " & Err.Number
End Sub
"#,
        backend,
    );
    waits(run.start("Write"));
    waits(run.answer(3));
    waits(run.answer(3));
    assert_eq!(returned(run.answer(4)), 114);
    let once = ["error 11 3 11", "error 13"];
    assert_eq!(
        run.log(),
        [
            &["write 1", "asked ask"][..],
            &once,
            &["write 2", "asked ask"],
            &once,
            &["asked own"]
        ]
        .concat()
    );
}

fn end_in_a_handler_that_waited_ends_the_run(backend: Backend) {
    let run = with_document(
        RAISES,
        "Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)\n    MsgBox \"ask\"\n    End\nEnd Sub\n",
        backend,
    );
    waits(run.start("Write"));
    assert!(matches!(run.answer(1), Err(Error::Ended)));
    assert_eq!(run.log(), ["write 1", "asked ask"]);
}

/// A person's edit raises the event: no procedure encloses the handler.
fn a_handler_the_host_raised_waits_by_itself(backend: Backend) {
    let run = with_document(RAISES, NESTS, backend);
    let raise = |delivery| {
        let _delivery = wait::deliver(delivery);
        let result = deliver();
        (wait::take_paused(), result)
    };
    assert!(raise(wait::Delivery::Start).0);
    assert_eq!(run.log(), ["in 1", "in 2", "asked handler 2"]);
    assert!(matches!(run.call("Levels"), Err(Error::Reentry)));
    assert!(matches!(run.session.resume_waiting(), Err(Error::Reentry)));
    // Another event finds the project busy, and leaves the parked one alone.
    let (paused, result) = raise(wait::Delivery::Start);
    assert!(!paused && result.is_err());
    run.host.answers.lock().unwrap().push_back(6);
    assert!(raise(wait::Delivery::Resume).0);
    run.host.answers.lock().unwrap().push_back(7);
    assert_eq!(raise(wait::Delivery::Resume), (false, Ok(())));
    assert_eq!(
        run.log(),
        ["2 got 6", "nested 1", "asked handler 1", "1 got 7"]
    );
    assert_eq!(run.call("Levels").unwrap().as_i32(), Some(2));
    // Given up, it leaves the project usable.
    assert!(raise(wait::Delivery::Start).0);
    run.session.cancel_waiting();
    assert_eq!(run.call("Levels").unwrap().as_i32(), Some(3));
    assert_eq!(run.log(), ["in 3", "asked handler 3"]);
}

/// Long handlers park between two instructions as a run does (`wait::slices`).
#[test]
fn a_handler_takes_the_slices_of_its_host() {
    let handler = r#"
Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)
    Dim i As Long, sum As Long
    For i = 1 To 100
        If i Mod 2 = 0 Then sum = sum + i
    Next
    Level = Level + 1
    Debug.Print "sum " & sum & " got " & MsgBox("ask")
End Sub
"#;
    let run = with_document(RAISES, handler, Backend::Interpreter);
    let asked = |parks: &mut u32| {
        let sliced = wait::take_sliced();
        *parks += u32::from(sliced);
        !sliced
    };

    // An event the host raises by itself.
    let _slices = wait::slices(20, 1_000_000);
    let mut parks = 0;
    let mut how = wait::Delivery::Start;
    loop {
        let delivery = wait::deliver(how);
        let result = deliver();
        drop(delivery);
        if !wait::take_paused() {
            assert_eq!(result, Ok(()));
            break;
        }
        how = wait::Delivery::Resume;
        if asked(&mut parks) {
            run.host.answers.lock().unwrap().push_back(6);
        }
    }
    assert!(parks > 5, "{parks}");
    assert_eq!(run.log(), ["asked ask", "sum 2550 got 6"]);

    // Two events that a run raises, which parks with them.
    parks = 0;
    let mut progress = run.start_with("Write", 20);
    while let Ok(CallProgress::Waiting) = progress {
        progress = if asked(&mut parks) {
            run.answer(7)
        } else {
            run.session.resume_waiting()
        };
    }
    assert_eq!(returned(progress), 117);
    assert!(parks > 10, "{parks}");
    let once = ["asked ask", "sum 2550 got 7"];
    assert_eq!(
        run.log(),
        [&["write 1"][..], &once, &["write 2"], &once, &["asked own"]].concat()
    );
    assert_eq!(run.call("Levels").unwrap().as_i32(), Some(3));
}

/// A run that may wait sets its WithEvents variables in frames; their handlers wait as a document's do.
fn a_withevents_variable_set_by_a_waiting_run_hears_the_hosts_object(backend: Backend) {
    let main = r#"
Private held As Watcher
Public Function Watch() As Long
    Set held = New Watcher
    Set held.Source = Doc1
    Watch = IIf(held.Source Is Nothing, 0, 1) + MsgBox("own")
End Function
Public Function Forget() As Long
    Set held.Source = Nothing
    Forget = IIf(held.Source Is Nothing, 1, 0)
End Function
Public Function Release() As Long
    Set held = Nothing
End Function
"#;
    let class = r#"
Public WithEvents Source As AlphaLib.SheetDoc
Private Sub Source_Changed(ByVal Target As AlphaLib.Item)
    Debug.Print "heard " & MsgBox("handler")
End Sub
Private Sub Class_Terminate()
    Debug.Print "gone"
End Sub
"#;
    let (run, world) = with_modules(main, "", class, backend);
    let watch = || {
        waits(run.start("Watch"));
        assert_eq!(returned(run.answer(4)), 5);
        HANDLER.set(world.callbacks.borrow().last().cloned());
        run.log()
    };
    let raise = |delivery| {
        let _delivery = wait::deliver(delivery);
        let result = deliver();
        (wait::take_paused(), result)
    };
    assert_eq!(watch(), ["asked own"]);
    assert_eq!(world.callbacks.borrow().len(), 1);
    assert!(raise(wait::Delivery::Start).0);
    run.host.answers.lock().unwrap().push_back(6);
    assert_eq!(raise(wait::Delivery::Resume), (false, Ok(())));
    assert_eq!(run.log(), ["asked handler", "heard 6"]);

    assert_eq!(returned(run.start("Forget")), 1);
    assert_eq!(raise(wait::Delivery::Start), (false, Ok(())));
    assert!(run.log().is_empty());

    // Its subscription does not keep the owner alive.
    assert_eq!(watch(), ["gone", "asked own"]);
    assert_eq!(returned(run.start("Release")), 0);
    assert_eq!(run.log(), ["gone"]);
    assert_eq!(raise(wait::Delivery::Start), (false, Ok(())));
    assert!(run.log().is_empty());
}

/// A handler goes on after its answer though it cleared or set its own variable before it asked.
fn a_handler_goes_on_though_its_variable_changed(backend: Backend) {
    let main = r#"
Private held As Watcher
Public Function Watch(ByVal again As Boolean) As Long
    Set held = New Watcher
    held.Again = again
    Set held.Source = Doc1
End Function
Public Function Forget() As Long
    Set held = Nothing
End Function
"#;
    let class = r#"
Public WithEvents Source As AlphaLib.SheetDoc
Public Again As Boolean
Private Sub Source_Changed(ByVal Target As AlphaLib.Item)
    Set Source = Nothing
    If Again Then Set Source = Doc1
    Debug.Print "heard " & MsgBox("handler")
End Sub
Private Sub Class_Terminate()
    Debug.Print "gone"
End Sub
"#;
    let raise = |delivery| {
        let _delivery = wait::deliver(delivery);
        let result = deliver();
        (wait::take_paused(), result)
    };
    for again in [false, true] {
        let (run, world) = with_modules(main, "", class, backend);
        let watch = run
            .session
            .bind("Main", "Watch", ProcedureKind::Function)
            .unwrap();
        (run.session)
            .call_bound(&watch, &[Variant::from_bool(again)], 100_000)
            .unwrap();
        HANDLER.set(world.callbacks.borrow().last().cloned());
        assert!(raise(wait::Delivery::Start).0);
        run.host.answers.lock().unwrap().push_back(6);
        assert_eq!(raise(wait::Delivery::Resume), (false, Ok(())), "{again}");
        assert_eq!(run.log(), ["asked handler", "heard 6"], "{again}");
        // Given up, the handler holds its instance no longer.
        if again {
            HANDLER.set(world.callbacks.borrow().last().cloned());
            assert!(raise(wait::Delivery::Start).0);
            run.session.cancel_waiting();
            assert_eq!(run.log(), ["asked handler"]);
        }
        run.call("Forget").unwrap();
        assert_eq!(run.log(), ["gone"], "{again}");
    }
}

/// `Application.Run` of a procedure that asks, which runs itself again and raises an event.
fn a_procedure_the_host_runs_for_the_run_waits_with_it(backend: Backend) {
    let main = r#"
Private depth As Long
Public Function Outer() As Long
    Debug.Print "outer"
    On Error Resume Next
    Err.Raise 11
    Outer = MsgBox("run") * 10
    Debug.Print "still " & Err.Number
    Outer = Outer + MsgBox("own")
End Function
Public Function Nested() As Long
    Dim mine As Long
    depth = depth + 1
    mine = depth
    Debug.Print "nested " & mine & " " & Err.Number
    If mine = 1 Then Nested = MsgBox("run") * 10
    If mine = 2 Then Debug.Print "event " & MsgBox("raise")
    Nested = Nested + MsgBox("ask " & mine)
End Function
Public Function Depth_() As Long
    Depth_ = depth
End Function
"#;
    let handler = r#"
Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)
    Debug.Print "handler " & MsgBox("in handler")
End Sub
"#;
    let run = with_document(main, handler, backend);
    waits(run.start("Outer"));
    assert_eq!(
        run.log(),
        ["outer", "nested 1 11", "nested 2 11", "asked in handler"]
    );
    assert!(matches!(run.call("Depth_"), Err(Error::Reentry)));
    waits(run.answer(5));
    assert_eq!(run.log(), ["handler 5", "event 1", "asked ask 2"]);
    waits(run.answer(2));
    assert_eq!(run.log(), ["asked ask 1"]);
    waits(run.answer(3));
    assert_eq!(run.log(), ["still 11", "asked own"]);
    assert_eq!(returned(run.answer(4)), 234);
    assert_eq!(run.call("Depth_").unwrap().as_i32(), Some(2));
    // Given up inside, it leaves the project usable.
    waits(run.start("Outer"));
    assert_eq!(run.log(), ["outer", "nested 3 11", "asked ask 3"]);
    run.session.cancel_waiting();
    assert_eq!(run.log(), [""; 0]);
    assert_eq!(run.call("Depth_").unwrap().as_i32(), Some(3));
}

fn a_nested_procedure_that_waited_fails_or_ends_as_one_that_did_not(backend: Backend) {
    let nested = |body: &str| {
        Run::new(
            &format!(
                "Public Function Outer() As Long\n Outer = MsgBox(\"run\")\nEnd Function\n\
                 Public Function Nested() As Long\n MsgBox \"ask\"\n {body}\nEnd Function\n"
            ),
            backend,
        )
    };
    let run = nested("Err.Raise 13");
    waits(run.start("Outer"));
    assert_eq!(returned(run.answer(1)), -13);
    let run = nested("End");
    waits(run.start("Outer"));
    assert!(matches!(run.answer(1), Err(Error::Ended)));
    // Nobody can go on with the outer run, so the nested one may not wait either.
    let run = nested("Nested = 1");
    assert_eq!(
        run.call("Outer").unwrap().as_i32().map(i32::signum),
        Some(-1)
    );
    assert_eq!(run.log(), ["refused ask"]);
}

/// The project's own events, and methods called through `As Object`, wait with the run that makes
/// them. Each handler of a raise runs once, and later ones after the answer.
fn the_projects_own_events_and_late_calls_wait_with_the_run(backend: Backend) {
    let class = |name: &str, source: &str| sym::ModuleUnit {
        module_name: name.into(),
        module_kind: sym::ModuleKind::Class,
        attributes: sym::ModuleAttributes::named(name),
        source: source.into(),
    };
    let main = sym::ModuleUnit {
        module_name: "Main".into(),
        module_kind: sym::ModuleKind::Procedural,
        attributes: sym::ModuleAttributes::named("Main"),
        source: r#"
Private first As Ear, second As Ear
Private bell As Bell
Public Function Ring() As Long
    Dim late As Object
    Set bell = New Bell
    Set first = New Ear: first.Name = "one": Set first.Source = bell
    Set second = New Ear: second.Name = "two": Set second.Source = bell
    Set late = bell
    Ring = late.Press(3)
    Debug.Print "rang"
End Function
Public Function Failing() As Long
    On Error GoTo Failed
    first.Fails = True
    bell.Press 1
    Exit Function
Failed:
    Failing = Err.Number
End Function
"#
        .into(),
    };
    let bell = r#"
Public Event Rung(ByRef Total As Long)
Public Function Press(ByVal Start As Long) As Long
    Dim total As Long
    total = Start
    Debug.Print "press"
    RaiseEvent Rung(total)
    Press = total
End Function
"#;
    let ear = r#"
Public WithEvents Source As Bell
Public Name As String
Public Fails As Boolean
Private Sub Source_Rung(ByRef Total As Long)
    Dim me_too As Object
    Set me_too = Me
    Total = Total * 10 + me_too.Hear(Name)
    Debug.Print Name & " heard"
    If Fails Then Err.Raise 1234
End Sub
Public Function Hear(ByVal What As String) As Long
    Hear = MsgBox(What) + MsgBox(What & " again")
End Function
"#;
    let manifest = sym::SymbolProjectManifest {
        project_name: "Bells".into(),
        project_kind: sym::ProjectKind::Library,
        modules: vec![main, class("Bell", bell), class("Ear", ear)],
        references: vec![],
        reference_projects: vec![],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let module =
        Module::load_project_graph(&[manifest], &calcvba_symbol::CatalogTypeLibResolver).unwrap();
    let run = Run::load(module, backend);
    waits(run.start("Ring"));
    waits(run.answer(1));
    waits(run.answer(2));
    waits(run.answer(3));
    assert_eq!(returned(run.answer(4)), 337);
    assert_eq!(
        run.log(),
        [
            "press",
            "asked one",
            "asked one again",
            "one heard",
            "asked two",
            "asked two again",
            "two heard",
            "rang"
        ]
    );
    // A handler that fails after its answer fails the raise; the other handler does not run.
    waits(run.start("Failing"));
    waits(run.answer(1));
    assert_eq!(returned(run.answer(1)), 1234);
    assert_eq!(
        run.log(),
        ["press", "asked one", "asked one again", "one heard"]
    );
    // Given up at any depth, the project is usable again.
    waits(run.start("Failing"));
    run.session.cancel_waiting();
    run.log();
    waits(run.start("Failing"));
    waits(run.answer(1));
    assert_eq!(returned(run.answer(1)), 1234);
}

/// The end of the stack is an error 28 on the stack of a run that may wait too, before and after
/// the wait, and in a handler.
fn a_run_that_waits_can_use_up_its_stack(backend: Backend) {
    let main = r#"
Private depth As Long
Public Sub Deeper(ByVal text As String)
    depth = depth + 1
    Deeper text & "x"
End Sub
Public Function Fill() As Long
    On Error Resume Next
    depth = 0
    Deeper ""
    Debug.Print Err.Number & " " & (depth > 500)
    Err.Clear
End Function
Public Function Outer() As Long
    Fill
    Outer = MsgBox("raise")
    Fill
End Function
"#;
    let handler = r#"
Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)
    Fill
    MsgBox "ask"
    Fill
End Sub
"#;
    let run = with_document(main, handler, backend);
    waits(run.start_with("Outer", u64::MAX));
    assert_eq!(run.log(), ["28 True", "28 True", "asked ask"]);
    assert_eq!(returned(run.answer(1)), 1);
    assert_eq!(run.log(), ["28 True", "28 True"]);
}

/// Dropped with its session or given up, a run lets go of its objects without `Class_Terminate`.
fn a_run_given_up_lets_go_of_its_objects(backend: Backend) {
    let main = r#"
Public Function Hold() As Long
    Dim mine As Watcher
    Set mine = New Watcher
    Set mine.Held = Doc1
    Hold = MsgBox("ask")
End Function
"#;
    let class = r#"
Public Held As AlphaLib.SheetDoc
Private Sub Class_Terminate()
    Debug.Print "gone"
End Sub
"#;
    let (run, world) = with_modules(main, "", class, backend);
    waits(run.start("Hold"));
    run.session.cancel_waiting();
    assert_eq!(run.log(), ["asked ask"]);
    waits(run.start("Hold"));
    assert_eq!(returned(run.answer(1)), 1);
    assert_eq!(run.log(), ["asked ask", "gone"]);
    waits(run.start("Hold"));
    let host = run.host.clone();
    let held = Rc::downgrade(&world);
    PROJECT.set(None);
    HANDLER.set(None);
    drop((run, world));
    assert_eq!(*host.log.lock().unwrap(), ["asked ask"]);
    assert!(held.upgrade().is_none());
}

/// `Class_Initialize` waits with the statement that makes the object: `New`, the first use of an
/// `As New` variable, and the first use of a default instance. Each object is made once.
fn class_initialize_waits_with_the_statement_that_makes_the_object(backend: Backend) {
    let class = r#"
Public Answer As Long
Private Sub Class_Initialize()
    Made = Made + 1
    Debug.Print "making " & Made
    Answer = MsgBox("first")
    Answer = Answer * 10 + MsgBox("second")
    If Answer = 99 Then Err.Raise 1234
End Sub
"#;
    let main = r#"
Public Made As Long
Public Function Makes() As Long
    Dim plain As Asker, lazy As New Asker
    Set plain = New Asker
    Debug.Print "made"
    Makes = plain.Answer * 100 + lazy.Answer
End Function
Public Function Default() As Long
    On Error GoTo Failed
    Default = Asker.Answer + Asker.Answer
    Exit Function
Failed:
    Default = -Err.Number
End Function
Public Function Count() As Long
    Count = Made
End Function
"#;
    let mut attributes = sym::ModuleAttributes::named("Asker");
    attributes.vb_predeclared_id = true;
    let unit = |name: &str, module_kind, attributes, source: &str| sym::ModuleUnit {
        module_name: name.into(),
        module_kind,
        attributes,
        source: source.into(),
    };
    let manifest = sym::SymbolProjectManifest {
        project_name: "Askers".into(),
        project_kind: sym::ProjectKind::Library,
        modules: vec![
            unit(
                "Main",
                sym::ModuleKind::Procedural,
                sym::ModuleAttributes::named("Main"),
                main,
            ),
            unit("Asker", sym::ModuleKind::Class, attributes, class),
        ],
        references: vec![],
        reference_projects: vec![],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let module =
        Module::load_project_graph(&[manifest], &calcvba_symbol::CatalogTypeLibResolver).unwrap();
    let run = Run::load(module, backend);
    waits(run.start("Makes"));
    waits(run.answer(1));
    waits(run.answer(2));
    waits(run.answer(3));
    assert_eq!(returned(run.answer(4)), 1234);
    assert_eq!(
        run.log(),
        [
            "making 1",
            "asked first",
            "asked second",
            "made",
            "making 2",
            "asked first",
            "asked second"
        ]
    );
    // A default instance that a cancelled run was making is made anew, and so is one that failed.
    waits(run.start("Default"));
    run.session.cancel_waiting();
    waits(run.start("Default"));
    waits(run.answer(9));
    assert_eq!(returned(run.answer(9)), -1234);
    waits(run.start("Default"));
    waits(run.answer(1));
    assert_eq!(returned(run.answer(2)), 24);
    assert_eq!(returned(run.start("Default")), 24);
    assert_eq!(run.call("Count").unwrap().as_i32(), Some(5));
}

/// A host that answers without going on with the handler that waits, or goes on with another one,
/// has given that handler up: the run goes on, and nothing of the handler runs any more.
fn a_handler_that_its_host_forgets_is_given_up(backend: Backend) {
    let main = r#"
Private Function Both(ByVal how As String) As Long
    Both = 5
    Debug.Print "answer " & (MsgBox(how) < 1)
    Debug.Print "raised " & MsgBox("raise")
End Function
Public Function Leaves() As Long
    Leaves = Both("leave")
End Function
Public Function Strays() As Long
    Strays = Both("stray")
End Function
Public Function Nobody() As Long
    Nobody = MsgBox("nobody")
End Function
Public Function Nested() As Long
    Debug.Print "nested"
End Function
"#;
    let handler = r#"
Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)
    Debug.Print "got " & MsgBox("ask")
End Sub
"#;
    let run = with_document(main, handler, backend);
    waits(run.start("Leaves"));
    assert_eq!(run.log(), ["asked ask", "answer True", "asked ask"]);
    assert_eq!(returned(run.answer(1)), 5);
    assert_eq!(run.log(), ["got 1", "raised 1"]);
    waits(run.start("Strays"));
    waits(run.session.resume_waiting());
    assert_eq!(run.log(), ["asked ask", "answer True", "asked ask"]);
    assert_eq!(returned(run.answer(2)), 5);
    assert_eq!(run.log(), ["got 2", "raised 1"]);
    // Nothing waits, and nothing starts.
    assert_eq!(returned(run.start("Nobody")), 2);
    assert_eq!(run.log(), [""; 0]);
}

/// `Class_Terminate` runs where the last reference goes away, also between statements.
fn class_terminate_cannot_wait(backend: Backend) {
    let main = r#"
Public Function Outer() As Long
    Dim mine As New Watcher
    mine.Name = "a"
    Set mine = Nothing
    Debug.Print "after"
    Outer = MsgBox("own")
End Function
"#;
    let class = r#"
Public Name As String
Private Sub Class_Terminate()
    MsgBox "end " & Name
    Debug.Print "never"
End Sub
"#;
    let run = with_modules(main, "", class, backend).0;
    waits(run.start("Outer"));
    assert_eq!(run.log(), ["refused end a", "after", "asked own"]);
    assert_eq!(returned(run.answer(4)), 4);
}

/// Every test here runs on each engine.
macro_rules! on_each_engine {
    ($($name:ident)*) => {
        mod interpreter {
            $(#[test] fn $name() { super::$name(calcvba_host::Backend::Interpreter); })*
        }
        /// Under WASI nothing can park a JIT run, so its host calls are told that they cannot wait.
        #[cfg(all(feature = "jit", target_os = "wasi"))]
        #[test]
        fn a_jit_run_cannot_wait_under_wasi() {
            let run = Run::new(TWO, Backend::Jit);
            assert!(run.start("Two").is_err());
            assert_eq!(run.log(), ["before a", "refused ap1"]);
            a_call_that_cannot_wait_gets_the_hosts_error(Backend::Jit);
        }
        #[cfg(all(feature = "jit", not(target_os = "wasi")))]
        mod jit {
            $(#[test] fn $name() { super::$name(calcvba_host::Backend::Jit); })*
        }
        /// On a page, where a JIT run can park only if the program was entered for that.
        #[cfg(all(target_family = "wasm", target_os = "unknown"))]
        mod browser {
            $(#[wasm_bindgen_test::wasm_bindgen_test]
            async fn $name() {
                let run = calcvba_wasm_code::coroutine::enter(|| {
                    super::$name(calcvba_host::Backend::Jit);
                });
                wasm_bindgen_futures::JsFuture::from(run).await.unwrap();
            })*

            /// Outside `enter`, and inside one that a run's own host call makes, a run that waits
            /// stays as it is.
            #[wasm_bindgen_test::wasm_bindgen_test]
            async fn a_run_goes_on_only_inside_enter() {
                use calcvba_wasm_code::coroutine::{available, enter};
                let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
                let inside = slot.clone();
                let run = enter(move || {
                    let run = super::Run::new(super::TWO, calcvba_host::Backend::Jit);
                    super::waits(run.start("Two"));
                    let nested = std::rc::Rc::new(std::cell::Cell::new(None));
                    let seen = nested.clone();
                    let _ = enter(move || seen.set(Some(available())));
                    assert_eq!(nested.get(), Some(false));
                    assert!(available());
                    super::waits(run.answer(6));
                    *inside.borrow_mut() = Some(run);
                });
                wasm_bindgen_futures::JsFuture::from(run).await.unwrap();
                let run = slot.take().unwrap();
                assert!(matches!(run.answer(7), Err(super::Error::Backend(_))));
                run.session.cancel_waiting();
                assert!(matches!(run.call("Counted"), Err(super::Error::Reentry)));
                let run = enter(move || {
                    assert_eq!(super::returned(run.session.resume_waiting()), 1617);
                });
                wasm_bindgen_futures::JsFuture::from(run).await.unwrap();
            }
        }
    };
}

on_each_engine! {
    each_statement_runs_once_around_two_prompts
    an_error_handler_never_sees_the_wait
    a_cancelled_run_runs_nothing_more
    the_budget_covers_the_whole_run
    a_call_that_cannot_wait_gets_the_hosts_error
    end_after_a_prompt_resets_the_project
    the_audit_has_one_record_for_each_prompt
    a_handler_a_statement_raised_waits_with_its_run
    a_run_given_up_in_a_handler_runs_nothing_more
    a_handler_keeps_its_own_error_state_while_it_waits
    end_in_a_handler_that_waited_ends_the_run
    a_handler_the_host_raised_waits_by_itself
    a_withevents_variable_set_by_a_waiting_run_hears_the_hosts_object
    a_handler_goes_on_though_its_variable_changed
    a_procedure_the_host_runs_for_the_run_waits_with_it
    a_nested_procedure_that_waited_fails_or_ends_as_one_that_did_not
    the_projects_own_events_and_late_calls_wait_with_the_run
    a_run_that_waits_can_use_up_its_stack
    a_run_given_up_lets_go_of_its_objects
    class_initialize_waits_with_the_statement_that_makes_the_object
    a_handler_that_its_host_forgets_is_given_up
    class_terminate_cannot_wait
}
