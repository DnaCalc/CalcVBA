//! A host session under the debugger (docs/design/vm3-debugger.md, "Debugger process
//! architecture" > Hosts). The host compiles its project for the debugger
//! ([`Module::load_project_for_debugging`]) and prepares it on VM3; the session then runs every
//! call in VM3 frames (its typed entries refuse, so a host falls back to the dynamic route) and
//! takes the host's debug agent: [`OwnedSession::attach_debugger`] enables debugging on the
//! session's VM and installs the agent as its in-place [`DebugHost`]. A call the host makes into
//! the session (a worksheet function a recalculation calls, a macro, an event handler) stops in
//! place on the owner thread. While no VBA runs, the host's idle handler lets the agent answer
//! ([`OwnedSession::debug_idle`]). Watch expressions and Immediate lines compile in the stopped
//! procedure against what the project was compiled from, and an edit the run continues with
//! compiles against the same libraries ([`FrameCompiler`]).
use super::*;
use calcvba_bind::frame_code::{FrameCompileError, FrameInput};
use calcvba_ir::elaborate::ElaborateOptions;
use calcvba_ir::source_map::{FrameCode, ProgramFingerprint, SourceMap};
use calcvba_vm3::Vm3;
use calcvba_vm3::debug::{DebugHost, DebugPauseHandle, ErrorTrapping};

/// The reason a session under the debugger gives for its typed entries.
pub(crate) const DEBUG_TYPED: &str = "a session under the debugger runs every call in VM3 frames";

/// The session's code as the debug agent sees it.
pub struct DebugTarget<'a> {
    /// The linked programs, in link order: referenced projects first, the project last.
    pub programs: Vec<&'a CalcProgram>,
    /// Their source maps, parallel to `programs` (`None`: nothing in that unit stops).
    pub maps: Vec<Option<&'a SourceMap>>,
    /// Requests a pause from any thread (the agent's transport waker sets it).
    pub pause: DebugPauseHandle,
    /// Compiles watch expressions and Immediate lines in a stopped procedure.
    pub compiler: FrameCompiler<'a>,
}

/// What a project compiled for the debugger was compiled from.
#[derive(Clone)]
pub(crate) struct DebugSource {
    pub(crate) manifest: sym::SymbolProjectManifest,
    pub(crate) typelibs: Arc<dyn TypeLibResolver>,
    /// The entry the compiler gave the program, which a host session clears.
    pub(crate) entry: Option<FuncId>,
}

/// Compiles a watch expression or an Immediate line in a stopped procedure of the session's
/// project, or of a project it references that was compiled for the debugger, from the
/// manifest and type libraries that project was compiled from and with the host's elaboration
/// (`calcvba_bind::frame_code::compile_in_frame`), and an edited project the run continues
/// with (edit and continue).
pub struct FrameCompiler<'a> {
    /// The linked units compiled for the debugger, in link order: the project last.
    units: Vec<UnitSource<'a>>,
}

/// One linked unit compiled for the debugger: what it was compiled from.
struct UnitSource<'a> {
    unit: usize,
    source: &'a DebugSource,
    /// The project's text once the run took an edit.
    edited: Option<sym::SymbolProjectManifest>,
}

impl UnitSource<'_> {
    fn manifest(&self) -> &sym::SymbolProjectManifest {
        self.edited.as_ref().unwrap_or(&self.source.manifest)
    }

    fn with_edits(&self, edits: &[(&str, &str)]) -> Result<sym::SymbolProjectManifest, String> {
        let mut manifest = self.manifest().clone();
        for (name, text) in edits {
            let module = manifest
                .modules
                .iter_mut()
                .find(|module| module.module_name.eq_ignore_ascii_case(name))
                .ok_or_else(|| format!("the project has no module {name}"))?;
            // The IDE's whole document: a class file's export header is no code.
            module.source =
                calcvba_project::blank_export_header(module.module_kind, text).into_owned();
        }
        Ok(manifest)
    }

    /// `program` with the entry the compiler gave it: a compilation in it must leave the rest
    /// of the program as compiled, before the host cleared its entry.
    fn as_compiled<'p>(&self, program: &'p CalcProgram) -> std::borrow::Cow<'p, CalcProgram> {
        if program.entry == self.source.entry {
            std::borrow::Cow::Borrowed(program)
        } else {
            let mut compiled = program.clone();
            compiled.entry = self.source.entry;
            std::borrow::Cow::Owned(compiled)
        }
    }
}

impl FrameCompiler<'_> {
    fn project(&self) -> &UnitSource<'_> {
        self.units
            .last()
            .expect("the project is compiled for the debugger")
    }

    fn of(&self, unit: usize) -> Option<&UnitSource<'_>> {
        self.units.iter().find(|source| source.unit == unit)
    }

    /// The project's modules with the texts they compiled from (after an edit the run took,
    /// the edited texts): the texts the source map's lines and revisions are of.
    pub fn modules(&self) -> &[sym::ModuleUnit] {
        &self.project().manifest().modules
    }

    /// The project's linked unit: referenced projects come before it.
    pub fn unit(&self) -> usize {
        self.project().unit
    }

    /// Each linked unit compiled for the debugger, in link order (the project last), with its
    /// modules as [`Self::modules`] gives the project's.
    pub fn units(&self) -> Vec<(usize, &[sym::ModuleUnit])> {
        self.units
            .iter()
            .map(|source| (source.unit, source.manifest().modules.as_slice()))
            .collect()
    }

    /// Compile the project of linked unit `unit` with `edits` (module name, whole text) in place
    /// of those modules' texts while `linked`, its running program, is stopped: the imports and
    /// the library interfaces keep `linked`'s numbering, so `Vm3::debug_replace_program` can
    /// take the result. An error is the compiler's message.
    pub fn compile_edit(
        &mut self,
        unit: usize,
        edits: &[(&str, &str)],
        linked: &CalcProgram,
    ) -> Result<(CalcProgram, SourceMap), String> {
        let source = self
            .of(unit)
            .ok_or("a referenced project's modules have no source here")?;
        let manifest = source.with_edits(edits)?;
        let core = calcvba_bind::bind_program_with_source_map_keeping_imports(
            &manifest,
            &*source.source.typelibs,
            &linked.imports,
        )
        .map_err(|error| error.to_string())?;
        // The interface table keeps `linked`'s numbering too: a library member only the edit
        // calls comes after the project's.
        let (mut program, map) =
            calcvba_ir::elaborate::elaborate_with_source_map_keeping_interfaces(
                &core,
                &ElaborateOptions::default(),
                &linked.com_interfaces,
            )
            .map_err(|error| format!("elaborate: {error}"))?;
        let mut map = map.ok_or("a debug compilation has no source map")?;
        // As the session's own program (`Module::load_project_unchecked`): no run entry.
        program.entry = None;
        map.program = Some(ProgramFingerprint::of(&program));
        Ok((program, map))
    }

    /// The run took `edits`: later compilations start from these texts.
    pub fn edited(&mut self, unit: usize, edits: &[(&str, &str)]) {
        if let Some(source) = self.units.iter_mut().find(|source| source.unit == unit)
            && let Ok(manifest) = source.with_edits(edits)
        {
            source.edited = Some(manifest);
        }
    }

    /// Compile `input` in procedure `func` of linked unit `unit`, whose program is `program`
    /// with source map `map`, for `Vm3::debug_execute` while VBA is stopped there.
    pub fn compile_in_frame(
        &self,
        unit: usize,
        program: &CalcProgram,
        map: &SourceMap,
        func: FuncId,
        input: FrameInput<'_>,
    ) -> Result<FrameCode, FrameCompileError> {
        let Some(source) = self.of(unit) else {
            return Err(FrameCompileError::Unsupported(
                "a referenced project's procedure has no source here".into(),
            ));
        };
        let program = source.as_compiled(program);
        calcvba_bind::frame_code::compile_in_frame(
            source.manifest(),
            &*source.source.typelibs,
            &program,
            map,
            func,
            input,
            // As the project was elaborated (`Module::load_project_unchecked`).
            &ElaborateOptions::default(),
        )
    }
}

impl FrameCompiler<'_> {
    /// Compile `input` for no procedure in the session's project (linked unit `unit`, program
    /// `program`), for `Vm3::debug_execute_idle` while no VBA runs: the VBE's Immediate window
    /// and Watches in design mode (`calcvba_bind::frame_code::compile_in_project`).
    pub fn compile_in_project(
        &self,
        unit: usize,
        program: &CalcProgram,
        input: FrameInput<'_>,
    ) -> Result<FrameCode, FrameCompileError> {
        let Some(source) = self.of(unit) else {
            return Err(FrameCompileError::Unsupported(
                "a referenced project has no source here".into(),
            ));
        };
        let program = source.as_compiled(program);
        calcvba_bind::frame_code::compile_in_project(
            source.manifest(),
            &*source.source.typelibs,
            &program,
            input,
            &ElaborateOptions::default(),
        )
    }
}

/// What a host installs into a session's VM.
pub struct DebugInstall<'a> {
    /// The VM's in-place debug host (the agent).
    pub host: Box<dyn DebugHost<'a> + 'a>,
    /// The host's idle handler: [`OwnedSession::debug_idle`] runs it with the VM while no VBA
    /// runs, so the agent answers requests that arrive between calls.
    pub idle: Box<dyn FnMut(&mut Vm3<'a>) + 'a>,
    /// Whether the IDE asked for the VBE's Reset since it was last asked (the agent's
    /// `take_reset`). The session asks once a call has returned and after the idle handler, and
    /// then resets ([`OwnedSession::reset`]), keeping the debugger.
    pub take_reset: Box<dyn FnMut() -> bool + 'a>,
}

/// What the session keeps of an installed agent.
pub(crate) struct DebugHooks<'a> {
    idle: Box<dyn FnMut(&mut Vm3<'a>) + 'a>,
    take_reset: Box<dyn FnMut() -> bool + 'a>,
}

/// Builds the agent for a session's VM. The agent borrows the session's programs and maps, so
/// the session builds it in place.
pub trait DebugInstaller {
    fn install<'a>(self: Box<Self>, target: DebugTarget<'a>) -> DebugInstall<'a>;
}

impl<'a> Session<'a> {
    pub(crate) fn attach_debugger(&self, installer: Box<dyn DebugInstaller>) -> Result<(), Error> {
        let Executable::Interpreter(state) = &self.executable else {
            return Err(Error::UnsupportedBackend(
                "the debugger runs sessions on VM3".into(),
            ));
        };
        let module: &'a Module = self.module;
        let (Some(map), Some(source)) = (module.source_map.as_ref(), module.debug_source.as_ref())
        else {
            return Err(Error::UnsupportedBackend(
                "the project was not compiled for the debugger".into(),
            ));
        };
        if self.suspended.get() != 0 {
            return Err(Error::Reentry);
        }
        let _executing = self
            .executing
            .try_borrow_mut()
            .map_err(|_| Error::Reentry)?;
        let mut vm = state.try_borrow_mut().map_err(|_| Error::Reentry)?;
        let maps: Vec<Option<&'a SourceMap>> = (0..module.reference_programs.len())
            .map(|unit| {
                module
                    .reference_debug
                    .get(unit)
                    .and_then(|debug| debug.as_ref().map(|(map, _)| map))
            })
            .chain(std::iter::once(Some(map)))
            .collect();
        let units = module
            .reference_debug
            .iter()
            .enumerate()
            .filter_map(|(unit, debug)| {
                debug.as_ref().map(|(_, source)| UnitSource {
                    unit,
                    source,
                    edited: None,
                })
            })
            .chain(std::iter::once(UnitSource {
                unit: module.reference_programs.len(),
                source,
                edited: None,
            }))
            .collect();
        let pause = vm.enable_debugging(&maps).map_err(vm_error)?;
        let install = installer.install(DebugTarget {
            programs: self.programs.clone(),
            maps,
            pause,
            compiler: FrameCompiler { units },
        });
        vm.set_debug_host(Some(install.host)).map_err(vm_error)?;
        self.detach_asked.set(false);
        *self.debugger.borrow_mut() = Some(DebugHooks {
            idle: install.idle,
            take_reset: install.take_reset,
        });
        Ok(())
    }

    /// Removes the debug agent. While VBA runs (a host may close its debugger from the message
    /// loop of a stop) this is `Reentry`, and the agent goes when the outermost call returns.
    pub(crate) fn detach_debugger(&self) -> Result<(), Error> {
        let Executable::Interpreter(state) = &self.executable else {
            return Ok(());
        };
        self.detach_asked.set(true);
        let _executing = self
            .executing
            .try_borrow_mut()
            .map_err(|_| Error::Reentry)?;
        let mut vm = state.try_borrow_mut().map_err(|_| Error::Reentry)?;
        self.detach_asked.set(false);
        if self.debugger.borrow_mut().take().is_some() {
            vm.clear_breakpoints();
            vm.clear_break_watches();
            vm.set_error_trapping(ErrorTrapping::Off)
                .map_err(vm_error)?;
            vm.set_debug_host(None).map_err(vm_error)?;
        }
        Ok(())
    }

    pub(crate) fn debugger_attached(&self) -> bool {
        self.debugger.borrow().is_some()
    }

    /// Reset the project if the IDE asked for the VBE's Reset, once no VBA of this session runs.
    pub(crate) fn reset_if_the_debugger_asked(&self) -> Result<(), Error> {
        if self.suspended.get() != 0 || self.executing.try_borrow_mut().is_err() {
            // Still running: the outermost call asks when it returns.
            return Ok(());
        }
        if self.detach_asked.get() {
            self.detach_debugger()?;
        }
        let asked = self
            .debugger
            .try_borrow_mut()
            .is_ok_and(|mut hooks| hooks.as_mut().is_some_and(|hooks| (hooks.take_reset)()));
        if asked { self.reset() } else { Ok(()) }
    }

    /// [`Self::reset_if_the_debugger_asked`] after a resumable run stopped or finished; a parked
    /// run is still running, so the ask waits for its end.
    pub(crate) fn reset_after_progress(
        &self,
        progress: Result<calcvba_host_api::CallProgress, Error>,
    ) -> Result<calcvba_host_api::CallProgress, Error> {
        let reset = self.reset_if_the_debugger_asked();
        let progress = progress?;
        reset.map(|()| progress)
    }

    pub(crate) fn debug_idle(&self) -> Result<(), Error> {
        let Executable::Interpreter(state) = &self.executable else {
            return Ok(());
        };
        if self.suspended.get() != 0 {
            return Err(Error::Reentry);
        }
        {
            let _executing = self
                .executing
                .try_borrow_mut()
                .map_err(|_| Error::Reentry)?;
            let mut hooks = self.debugger.try_borrow_mut().map_err(|_| Error::Reentry)?;
            let Some(hooks) = hooks.as_mut() else {
                return Ok(());
            };
            let _codepage =
                calcvba_runtime::ansi::enter_codepage(effective_codepage(self.host, self.module));
            let _object_scope = self.object_owner.borrow().enter();
            // The agent runs VBA here too (the Immediate window and Watches while no VBA
            // runs), under the host's COM policy as a call does.
            let _policy = self.host.enter_policy();
            let mut vm = state.try_borrow_mut().map_err(|_| Error::Reentry)?;
            (hooks.idle)(&mut vm);
        }
        // A Reset the IDE asked for while no VBA ran.
        self.reset_if_the_debugger_asked()
    }
}

impl OwnedSession {
    /// Whether this session can take a debugger: its project was compiled for the debugger and
    /// it runs on VM3.
    pub fn debuggable(&self) -> bool {
        self.cell.with_dependent(|_, s| {
            s.module.debuggable() && matches!(s.executable, Executable::Interpreter(_))
        })
    }

    /// Enable debugging on the session's VM and install the agent `installer` builds. Refused
    /// while VBA of this session runs, and for a session that is not [`Self::debuggable`].
    pub fn attach_debugger(&self, installer: Box<dyn DebugInstaller>) -> Result<(), Error> {
        self.cell
            .with_dependent(|_, s| s.attach_debugger(installer))
    }

    /// Remove the agent and its breakpoints; calls go on running in VM3 frames.
    pub fn detach_debugger(&self) -> Result<(), Error> {
        self.cell.with_dependent(|_, s| s.detach_debugger())
    }

    /// Whether an agent is installed.
    pub fn debugger_attached(&self) -> bool {
        self.cell.with_dependent(|_, s| s.debugger_attached())
    }

    /// The host's idle handler: the agent answers what arrived while no VBA runs (an adapter
    /// that attached, breakpoints it set). `Error::Reentry` while VBA of this session runs or
    /// is stopped: the agent answers there.
    pub fn debug_idle(&self) -> Result<(), Error> {
        self.cell.with_dependent(|_, s| s.debug_idle())
    }
}
