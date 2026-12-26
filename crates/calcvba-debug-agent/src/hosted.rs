//! The agent in a `calcvba-host` session, for a host that stays loaded and calls into its
//! project: DNA Calc's recalculation, Excel through the XLL (docs/design/vm3-debugger.md,
//! "Debugger process architecture" > Hosts). The host compiles its project for the debugger
//! (`calcvba_host::Module::load_project_for_debugging`), prepares a session on VM3 and gives
//! it to [`SessionDebugger::listen`] on the thread that owns the session. The debugger then
//! listens on a free loopback port, writes this process's rendezvous file and installs the
//! agent in the session's VM, so `calcvba-cli dap` attaches by process id.
//!
//! A call the host makes into the session (a worksheet function a recalculation calls, a
//! macro) stops in place at a breakpoint: the agent runs its command loop there, below the
//! host's call, which gets its value only once the IDE continues. While stopped the agent runs
//! the host's pump ([`Options::pump`]) between requests; a call the pump makes into the stopped
//! session is refused (`calcvba_host::Error::Reentry`) and no VBA runs. While no VBA runs,
//! requests reach the owner thread through the host's wake-up ([`Options::wake`]), and the
//! host's idle handler ([`SessionDebugger::idle`]) lets the agent answer. The VBE's Reset (DAP
//! `terminate`) ends a stopped call as `End` does (`calcvba_host::Error::Ended`, `#VALUE!` in a
//! worksheet) and the session resets the project's module-level and Static state, keeping the
//! agent and the attached IDE.
//!
//! A process the adapter launched to debug a project (`calcvba-cli debug` on a `.basproj`)
//! gives its session to [`LaunchedDebugger::connect`] instead: the agent connects back to the
//! adapter, answers it until `configurationDone` ([`LaunchedDebugger::configure`]) or, with
//! no run, in the VBE's design mode until the Reset ([`LaunchedDebugger::serve_design`]), and
//! reports how the host's run ended ([`LaunchedDebugger::exited`]).

use std::cell::{Cell, RefCell};
use std::io;
use std::net::SocketAddr;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use calcvba_bind::frame_code::{FrameCompileError, FrameInput};
use calcvba_debug_wire::{Event, Hello, PROTOCOL, RunOutcome, RunState};
use calcvba_hal::{HostOutputTap, ThreadOutputTapGuard, install_thread_output_tap};
use calcvba_host::{DebugInstall, DebugInstaller, DebugTarget, FrameCompiler, OwnedSession};
use calcvba_ir::source_map::{FrameCode, SourceMap, SourceRevision};
use calcvba_ir::{CalcProgram, FuncId};
use calcvba_vm3::Vm3;
use calcvba_vm3::debug::DebugPauseHandle;

use crate::session::{DebugCompiler, ModuleSource, Session, module_infos};
use crate::transport::{EventSender, connect};
use crate::{AgentHost, AttachPoint, Waker};

/// The host's handler for an edit the run took: module name, whole text.
pub type OnEdit = Box<dyn FnMut(&str, &str)>;

/// How the host names itself and keeps its owner thread reachable.
#[derive(Default)]
pub struct Options {
    /// What the handshake names as the host kind (`Hello::host`): `excel-xll`, `dna-calc`.
    pub host: String,
    /// What the handshake names as the debuggee: the workbook or project.
    pub program: String,
    /// The file each module was read from, by module name (a referenced project's module as
    /// `Project.Module`); a module without one is shown by its source reference (a workbook's
    /// modules).
    pub paths: Vec<(String, String)>,
    /// The text of each module's file where it is not the text that compiled, keyed as
    /// [`Self::paths`], with the same lines: a class file's export header, which the compiler
    /// reads as blank lines, or a host's own line ends and lines after the module's. The IDE's
    /// lines are the file's; an edit's whole text is a file's too.
    pub texts: Vec<(String, String)>,
    /// Called on a transport thread when an adapter attaches or sends a request: the host
    /// wakes its owner thread, which calls [`SessionDebugger::idle`] when no VBA runs.
    pub wake: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Run every interval while VBA is stopped and no request arrives (the host's message
    /// loop). A call it makes into the stopped session is refused.
    pub pump: Option<(Box<dyn FnMut()>, Duration)>,
    /// Called on the owner thread when the run takes an edit, with each edited module's name
    /// and whole text, for the host to keep.
    pub on_edit: Option<OnEdit>,
}

/// The agent installed in one session, listening for adapters. Dropping it removes the agent
/// (an attached adapter sees its connection close) and the rendezvous file.
pub struct SessionDebugger {
    session: Rc<OwnedSession>,
    point: AttachPoint,
    _tap: ThreadOutputTapGuard,
}

impl std::fmt::Debug for SessionDebugger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionDebugger")
            .field("addr", &self.point.local_addr())
            .field("rendezvous", &self.point.path())
            .finish_non_exhaustive()
    }
}

/// What the installer leaves for the host, written on the owner thread.
#[derive(Default)]
struct Installed {
    point: Option<AttachPoint>,
    tap: Option<Arc<dyn HostOutputTap>>,
    /// A launched host's link: its events and writer thread.
    events: Option<EventSender>,
    writer: Option<JoinHandle<()>>,
    error: Option<io::Error>,
}

/// How the installed agent reaches its adapters.
enum Reach {
    /// Listen on a free loopback port and write the rendezvous file ([`SessionDebugger`]).
    Listen,
    /// Connect back to the adapter that launched this process ([`LaunchedDebugger`]).
    Connect(Launch),
}

/// What the owner thread's idle handler does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum IdleWork {
    /// Answer what arrived.
    Attend,
    /// Answer until the adapter sends `configurationDone`.
    Configure,
    /// The VBE's design mode: answer until the Reset.
    Design,
}

/// The agent's compiler: watches, Immediate lines and edits compile against the project.
struct Compiler<'a> {
    frame: FrameCompiler<'a>,
    /// What the host compiled below a module's file ([`Options::texts`]), by unit and module: an
    /// edit is the file's text, and compiles with these lines below it.
    below: Vec<(usize, String, String)>,
    on_edit: Option<OnEdit>,
}

impl Compiler<'_> {
    fn with_below(&self, unit: usize, edits: &[(&str, &str)]) -> Vec<(String, String)> {
        edits
            .iter()
            .map(|&(module, text)| {
                let mut whole = text.to_owned();
                if let Some((_, _, below)) = self
                    .below
                    .iter()
                    .find(|(of, name, _)| *of == unit && name == module)
                {
                    if !whole.is_empty() && !whole.ends_with('\n') {
                        whole.push('\n');
                    }
                    whole.push_str(below);
                }
                (module.to_owned(), whole)
            })
            .collect()
    }
}

fn pairs(edits: &[(String, String)]) -> Vec<(&str, &str)> {
    edits
        .iter()
        .map(|(module, text)| (module.as_str(), text.as_str()))
        .collect()
}

impl DebugCompiler for Compiler<'_> {
    fn compile_in_frame(
        &mut self,
        unit: usize,
        program: &CalcProgram,
        map: &SourceMap,
        func: FuncId,
        input: FrameInput<'_>,
    ) -> Result<FrameCode, FrameCompileError> {
        self.frame.compile_in_frame(unit, program, map, func, input)
    }

    fn project_unit(&self) -> usize {
        self.frame.unit()
    }

    fn compile_in_project(
        &mut self,
        unit: usize,
        program: &CalcProgram,
        input: FrameInput<'_>,
    ) -> Result<FrameCode, FrameCompileError> {
        self.frame.compile_in_project(unit, program, input)
    }

    fn compile_edit(
        &mut self,
        unit: usize,
        edits: &[(&str, &str)],
        linked: &CalcProgram,
    ) -> Result<(CalcProgram, SourceMap), String> {
        self.frame
            .compile_edit(unit, &pairs(&self.with_below(unit, edits)), linked)
    }

    fn edited(&mut self, unit: usize, edits: &[(&str, &str)]) {
        let whole = self.with_below(unit, edits);
        self.frame.edited(unit, &pairs(&whole));
        if let Some(on_edit) = self.on_edit.as_mut() {
            for (module, text) in edits {
                on_edit(module, text);
            }
        }
    }
}

struct Installer {
    options: Options,
    reach: Reach,
    pause: Arc<Mutex<Option<DebugPauseHandle>>>,
    waker: Waker,
    installed: Rc<RefCell<Installed>>,
    work: Rc<Cell<IdleWork>>,
    /// The session reset for the IDE's Reset.
    reset_seen: Rc<Cell<bool>>,
}

/// The modules as the adapter sees them, of the project and of each project it references
/// that was compiled for the debugger: the texts they compiled from, named as the source map
/// names them (a module's `Attribute VB_Name` names it), with the file `paths` gives (a
/// referenced project's module as `Project.Module`) and the document `texts` gives.
fn project_sources(
    target: &DebugTarget<'_>,
    paths: &[(String, String)],
    texts: &[(String, String)],
) -> Vec<ModuleSource> {
    let project = target.compiler.unit();
    let mut sources = Vec::new();
    for (unit, modules) in target.compiler.units() {
        let map = target.maps.get(unit).copied().flatten();
        let project_name = target
            .programs
            .get(unit)
            .map(|program| program.unit_name.as_str())
            .unwrap_or_default();
        for module in modules {
            let revision = SourceRevision::of(&module.source);
            let name = map
                .and_then(|map| {
                    map.modules
                        .iter()
                        .find(|compiled| {
                            compiled.name.eq_ignore_ascii_case(&module.module_name)
                                && compiled.revision == revision
                        })
                        .or_else(|| {
                            map.modules
                                .iter()
                                .find(|compiled| compiled.revision == revision)
                        })
                })
                .map_or_else(
                    || module.module_name.clone(),
                    |compiled| compiled.name.clone(),
                );
            let key = if unit == project {
                name.clone()
            } else {
                format!("{project_name}.{name}")
            };
            let keyed = |list: &[(String, String)]| {
                list.iter()
                    .find(|(module, _)| module.eq_ignore_ascii_case(&key))
                    .map(|(_, value)| value.clone())
            };
            sources.push(ModuleSource {
                unit,
                name,
                path: keyed(paths),
                text: keyed(texts).unwrap_or_else(|| module.source.clone()),
            });
        }
    }
    sources
}

/// The lines of each module's compiled source below its last line in `sources`, which
/// [`project_sources`] made in the same order: none where the two have as many lines.
fn lines_below(target: &DebugTarget<'_>, sources: &[ModuleSource]) -> Vec<(usize, String, String)> {
    target
        .compiler
        .units()
        .into_iter()
        .flat_map(|(_, modules)| modules)
        .zip(sources)
        .filter_map(|(compiled, shown)| {
            let below: String = compiled
                .source
                .split_inclusive('\n')
                .skip(shown.text.lines().count())
                .collect();
            (!below.trim().is_empty()).then(|| (shown.unit, shown.name.clone(), below))
        })
        .collect()
}

impl DebugInstaller for Installer {
    fn install<'a>(self: Box<Self>, target: DebugTarget<'a>) -> DebugInstall<'a> {
        let Self {
            options,
            reach,
            pause,
            waker,
            installed,
            work,
            reset_seen,
        } = *self;
        if let Ok(mut pause) = pause.lock() {
            *pause = Some(target.pause.clone());
        }
        let sources = project_sources(&target, &options.paths, &options.texts);
        let below = lines_below(&target, &sources);
        let mut hello = Hello {
            protocol: PROTOCOL,
            pid: std::process::id(),
            host: options.host,
            program: options.program,
            token: None,
            state: RunState::Idle,
            modules: module_infos(&target.programs, &sources),
            supports_watch_context: true,
        };
        let mut link = None;
        let mut incoming = None;
        let mut stop_on_entry = false;
        match reach {
            Reach::Listen => match AttachPoint::open(hello, waker) {
                Ok((point, accepted)) => {
                    incoming = Some(accepted);
                    installed.borrow_mut().point = Some(point);
                }
                Err(error) => installed.borrow_mut().error = Some(error),
            },
            Reach::Connect(launch) => {
                hello.token = Some(launch.token);
                hello.state = RunState::Configuring;
                stop_on_entry = launch.stop_on_entry;
                match connect(launch.addr.as_str(), hello, waker) {
                    Ok(mut connected) => {
                        let mut installed = installed.borrow_mut();
                        installed.writer = connected.take_writer();
                        installed.events = Some(connected.events());
                        link = Some(connected);
                    }
                    Err(error) => installed.borrow_mut().error = Some(error),
                }
            }
        }
        let mut session = Session::new(link, target.programs, target.maps, sources, target.pause);
        if let Some(incoming) = incoming {
            session.adopt_from(incoming);
        }
        if stop_on_entry {
            session.stop_on_entry();
        }
        session.set_compiler(Box::new(Compiler {
            frame: target.compiler,
            below,
            on_edit: options.on_edit,
        }));
        if let Some((pump, interval)) = options.pump {
            session.set_pump(pump, interval);
        }
        installed.borrow_mut().tap = Some(session.output_tap());
        let session = Rc::new(RefCell::new(session));
        let idle = Rc::clone(&session);
        let reset = Rc::clone(&session);
        DebugInstall {
            host: Box::new(AgentHost(session)),
            idle: Box::new(move |vm: &mut Vm3<'a>| {
                let mut session = idle.borrow_mut();
                match work.get() {
                    // A pause or terminate request has nothing to stop while no VBA runs.
                    IdleWork::Attend => {
                        let _ = session.attention(vm);
                    }
                    IdleWork::Configure => session.configure(vm),
                    IdleWork::Design => session.serve_design(vm),
                }
            }),
            take_reset: Box::new(move || {
                let asked = reset.borrow_mut().take_reset();
                if asked {
                    reset_seen.set(true);
                }
                asked
            }),
        }
    }
}

/// Install the agent `reach` names in `session`; what the installer left.
fn install(
    session: &OwnedSession,
    options: Options,
    reach: Reach,
    work: &Rc<Cell<IdleWork>>,
    reset_seen: &Rc<Cell<bool>>,
) -> io::Result<Installed> {
    let pause: Arc<Mutex<Option<DebugPauseHandle>>> = Arc::default();
    let waker: Waker = {
        let pause = Arc::clone(&pause);
        let wake = options.wake.clone();
        Arc::new(move || {
            // Running VBA looks at its next statement entry; an idle owner is woken.
            if let Ok(pause) = pause.lock()
                && let Some(pause) = pause.as_ref()
            {
                pause.request();
            }
            if let Some(wake) = &wake {
                wake();
            }
        })
    };
    let installed = Rc::new(RefCell::new(Installed::default()));
    session
        .attach_debugger(Box::new(Installer {
            options,
            reach,
            pause,
            waker,
            installed: Rc::clone(&installed),
            work: Rc::clone(work),
            reset_seen: Rc::clone(reset_seen),
        }))
        .map_err(io::Error::other)?;
    let mut installed = installed.take();
    if let Some(error) = installed.error.take() {
        let _ = session.detach_debugger();
        return Err(error);
    }
    Ok(installed)
}

impl SessionDebugger {
    /// Turn debugging on for `session`: install the agent, listen on a free loopback port
    /// with a fresh token and write the rendezvous file. The calling thread owns the session:
    /// it runs the project's VBA, stops there, and calls [`Self::idle`] when woken.
    pub fn listen(session: Rc<OwnedSession>, options: Options) -> io::Result<Self> {
        let work = Rc::new(Cell::new(IdleWork::Attend));
        let installed = install(&session, options, Reach::Listen, &work, &Rc::default())?;
        let (Some(point), Some(tap)) = (installed.point, installed.tap) else {
            let _ = session.detach_debugger();
            return Err(io::Error::other("the session did not install the agent"));
        };
        Ok(Self {
            session,
            point,
            _tap: install_thread_output_tap(tap),
        })
    }

    /// The session under the debugger.
    pub fn session(&self) -> &Rc<OwnedSession> {
        &self.session
    }

    /// The loopback address adapters connect to.
    pub fn local_addr(&self) -> SocketAddr {
        self.point.local_addr()
    }

    /// The token an adapter attaching by port presents.
    pub fn token(&self) -> &str {
        self.point.token()
    }

    /// The rendezvous file an adapter reads to attach by process id.
    pub fn rendezvous(&self) -> &Path {
        self.point.path()
    }

    /// The owner thread's idle handler: the agent adopts an adapter that attached and answers
    /// what it sent. `false` while the project's VBA runs or is stopped (the agent answers
    /// there).
    pub fn idle(&self) -> bool {
        self.session.debug_idle().is_ok()
    }
}

impl Drop for SessionDebugger {
    fn drop(&mut self) {
        // The agent goes with its link (an attached adapter sees the connection close); the
        // attach point then removes the rendezvous file.
        let _ = self.session.detach_debugger();
    }
}

/// Where a launched host's agent connects and how its run starts.
#[derive(Debug, Clone)]
pub struct Launch {
    /// The adapter's loopback address (`calcvba-cli debug --connect`).
    pub addr: String,
    /// The token the adapter gave the process it launched (`CALCVBA_DEBUG_TOKEN`).
    pub token: String,
    /// Stop at the first statement the run enters.
    pub stop_on_entry: bool,
}

/// The agent installed in the session of a process the adapter launched, connected back to
/// that adapter. Dropping it removes the agent.
pub struct LaunchedDebugger {
    session: Rc<OwnedSession>,
    work: Rc<Cell<IdleWork>>,
    reset_seen: Rc<Cell<bool>>,
    events: Option<EventSender>,
    writer: Option<JoinHandle<()>>,
    tap: Option<ThreadOutputTapGuard>,
}

impl std::fmt::Debug for LaunchedDebugger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LaunchedDebugger").finish_non_exhaustive()
    }
}

impl LaunchedDebugger {
    /// Turn debugging on for `session` and connect to the adapter that launched this process.
    /// The calling thread owns the session: it configures, runs the host's entry and reports
    /// the end of the run.
    pub fn connect(
        session: Rc<OwnedSession>,
        options: Options,
        launch: Launch,
    ) -> io::Result<Self> {
        let work = Rc::new(Cell::new(IdleWork::Attend));
        let reset_seen = Rc::new(Cell::new(false));
        let installed = install(
            &session,
            options,
            Reach::Connect(launch),
            &work,
            &reset_seen,
        )?;
        let Some(tap) = installed.tap else {
            let _ = session.detach_debugger();
            return Err(io::Error::other("the session did not install the agent"));
        };
        Ok(Self {
            session,
            work,
            reset_seen,
            events: installed.events,
            writer: installed.writer,
            tap: Some(install_thread_output_tap(tap)),
        })
    }

    /// The session under the debugger.
    pub fn session(&self) -> &Rc<OwnedSession> {
        &self.session
    }

    fn idle(&self, work: IdleWork) {
        self.work.set(work);
        let _ = self.session.debug_idle();
        self.work.set(IdleWork::Attend);
    }

    /// Answer the adapter until it sends `configurationDone` (or goes away); the host then
    /// makes its call.
    pub fn configure(&self) {
        self.idle(IdleWork::Configure);
    }

    /// No run: the VBE's design mode, where Immediate lines and watches run in the project and
    /// module variables keep their values from line to line, until the IDE's Reset
    /// (`terminate`) or the adapter goes away.
    pub fn serve_design(&self) {
        self.idle(IdleWork::Design);
    }

    /// After the host's call: answer what arrived, and whether the IDE asked for the VBE's
    /// Reset (a call it ended returned `calcvba_host::Error::Ended`, as after `End`). The
    /// session has reset the project for it.
    pub fn reset_asked(&self) -> bool {
        self.idle(IdleWork::Attend);
        self.reset_seen.get()
    }

    /// The run ended: tell the adapter how, remove the agent and wait until the adapter has
    /// what was sent.
    pub fn exited(mut self, outcome: RunOutcome) {
        if let Some(events) = self.events.take() {
            events.event(Event::Exited { outcome });
        }
        self.tap = None;
        let _ = self.session.detach_debugger();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

impl Drop for LaunchedDebugger {
    fn drop(&mut self) {
        self.tap = None;
        let _ = self.session.detach_debugger();
    }
}
