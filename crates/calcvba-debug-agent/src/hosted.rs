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

use std::cell::RefCell;
use std::io;
use std::net::SocketAddr;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use calcvba_bind::frame_code::{FrameCompileError, FrameInput};
use calcvba_debug_wire::{Hello, PROTOCOL, RunState};
use calcvba_hal::{HostOutputTap, ThreadOutputTapGuard, install_thread_output_tap};
use calcvba_host::{DebugInstall, DebugInstaller, DebugTarget, FrameCompiler, OwnedSession};
use calcvba_ir::source_map::{FrameCode, SourceMap, SourceRevision};
use calcvba_ir::{CalcProgram, FuncId};
use calcvba_vm3::Vm3;
use calcvba_vm3::debug::DebugPauseHandle;

use crate::session::{DebugCompiler, ModuleSource, Session, module_infos};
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
    error: Option<io::Error>,
}

/// The agent's compiler: watches, Immediate lines and edits compile against the project.
struct Compiler<'a> {
    frame: FrameCompiler<'a>,
    on_edit: Option<OnEdit>,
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
        self.frame.compile_edit(unit, edits, linked)
    }

    fn edited(&mut self, unit: usize, edits: &[(&str, &str)]) {
        self.frame.edited(unit, edits);
        if let Some(on_edit) = self.on_edit.as_mut() {
            for (module, text) in edits {
                on_edit(module, text);
            }
        }
    }
}

struct Installer {
    options: Options,
    pause: Arc<Mutex<Option<DebugPauseHandle>>>,
    waker: Waker,
    installed: Rc<RefCell<Installed>>,
}

/// The modules as the adapter sees them, of the project and of each project it references
/// that was compiled for the debugger: the texts they compiled from, named as the source map
/// names them (a module's `Attribute VB_Name` names it), with the file `paths` gives (a
/// referenced project's module as `Project.Module`).
fn project_sources(target: &DebugTarget<'_>, paths: &[(String, String)]) -> Vec<ModuleSource> {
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
            let path = paths
                .iter()
                .find(|(module, _)| module.eq_ignore_ascii_case(&key))
                .map(|(_, path)| path.clone());
            sources.push(ModuleSource {
                unit,
                name,
                path,
                text: module.source.clone(),
            });
        }
    }
    sources
}

impl DebugInstaller for Installer {
    fn install<'a>(self: Box<Self>, target: DebugTarget<'a>) -> DebugInstall<'a> {
        let Self {
            options,
            pause,
            waker,
            installed,
        } = *self;
        if let Ok(mut pause) = pause.lock() {
            *pause = Some(target.pause.clone());
        }
        let sources = project_sources(&target, &options.paths);
        let hello = Hello {
            protocol: PROTOCOL,
            pid: std::process::id(),
            host: options.host,
            program: options.program,
            token: None,
            state: RunState::Idle,
            modules: module_infos(&target.programs, &sources),
        };
        let mut session = Session::new(None, target.programs, target.maps, sources, target.pause);
        session.set_compiler(Box::new(Compiler {
            frame: target.compiler,
            on_edit: options.on_edit,
        }));
        match AttachPoint::open(hello, waker) {
            Ok((point, incoming)) => {
                session.adopt_from(incoming);
                installed.borrow_mut().point = Some(point);
            }
            Err(error) => installed.borrow_mut().error = Some(error),
        }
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
                // A pause or terminate request has nothing to stop while no VBA runs.
                let _ = idle.borrow_mut().attention(vm);
            }),
            take_reset: Box::new(move || reset.borrow_mut().take_reset()),
        }
    }
}

impl SessionDebugger {
    /// Turn debugging on for `session`: install the agent, listen on a free loopback port
    /// with a fresh token and write the rendezvous file. The calling thread owns the session:
    /// it runs the project's VBA, stops there, and calls [`Self::idle`] when woken.
    pub fn listen(session: Rc<OwnedSession>, options: Options) -> io::Result<Self> {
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
                pause,
                waker,
                installed: Rc::clone(&installed),
            }))
            .map_err(io::Error::other)?;
        let installed = installed.take();
        let (Some(point), Some(tap)) = (installed.point, installed.tap) else {
            let _ = session.detach_debugger();
            return Err(installed
                .error
                .unwrap_or_else(|| io::Error::other("the session did not install the agent")));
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
