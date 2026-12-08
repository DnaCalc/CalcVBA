//! Source-level debugging on VM3: a debug invocation that stops at statement entries,
//! steps by activation, and exposes its parked frames for inspection.
//!
//! [`Vm3::enable_debugging`] takes each linked program's [`SourceMap`]: the statement entry
//! blocks are the only places a run stops. A stop happens at a statement's `StmtBoundary`,
//! after the boundary's cleanup and before the statement's effects; the invocation keeps its
//! frames, Err state and budget, and [`Vm3::debug_resume`] continues from there, running the
//! stopped statement once. Stops happen in the invocation's own dispatch loop only: code a
//! host callback, object lifecycle or event runs in a nested loop runs without stopping, and a
//! pause requested meanwhile waits for the next statement entry in the invocation.
//!
//! Frame and value reads are raw: they never run a default member or create an `As New`
//! object. A [`DebugFrame`] belongs to one stop and reads nothing after a resume.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use calcvba_ir::source_map::{SourceMap, StatementKind};
use calcvba_ir::{BlockId, FuncId};
use calcvba_rt_abi::SavedErrState;
use calcvba_runtime::Variant;

use crate::{Loc, Vm3, Vm3Error};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Site {
    None,
    Statement,
    Stop,
}

/// How a debug invocation continues.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugStep {
    /// Run until a breakpoint, a `Stop` or a pause request.
    Continue,
    /// Stop at the next statement entry, in a callee if the statement calls one.
    Into,
    /// Stop at the next statement of the top activation or of a caller that is still live.
    Over,
    /// Stop at the next statement of a live caller once the top activation has left.
    Out,
}

/// Why a debug invocation stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    Step,
    Breakpoint,
    Pause,
    /// A `Stop` statement.
    StopStatement,
}

/// A block of a function of a linked unit (an index into the programs given to
/// [`Vm3::link`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CodeLocation {
    pub unit: usize,
    pub func: FuncId,
    pub block: BlockId,
}

/// A debug invocation parked at a statement entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DebugStop {
    pub reason: StopReason,
    /// The statement entry block the top frame stopped at.
    pub at: CodeLocation,
    /// This stop's identity; frames from an earlier stop read nothing.
    pub pause: u64,
}

/// What a debug call or resume came to.
#[derive(Debug)]
pub enum DebugOutcome {
    Stopped(DebugStop),
    /// The invocation completed: a Function's value, Empty for a Sub.
    Finished(Variant),
}

/// A parked activation of the stopped invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DebugFrame {
    /// Position in the VM's frame stack.
    pub index: usize,
    /// The activation's identity (unique within the VM).
    pub activation: u64,
    /// The top frame's statement entry; for a caller, the block holding its call.
    pub at: CodeLocation,
    pub pause: u64,
}

/// Requests a pause from any thread; the owning thread stops at the next statement entry.
#[derive(Debug, Clone)]
pub struct DebugPauseHandle(Arc<AtomicBool>);

impl DebugPauseHandle {
    pub fn request(&self) {
        self.0.store(true, Ordering::Release);
    }
}

enum Mode {
    Run,
    Into,
    /// Stop where frame `base + i` is still activation `watch[i]`.
    Watch(Vec<u64>),
}

struct Invocation {
    base: usize,
    /// The dispatch depth of the invocation's own loop.
    run_depth: usize,
    saved: SavedErrState,
    stopped: Option<DebugStop>,
}

pub(crate) struct Debugger {
    /// `[unit][func][block]`.
    sites: Vec<Vec<Vec<Site>>>,
    breakpoints: HashSet<CodeLocation>,
    mode: Mode,
    pause: Arc<AtomicBool>,
    invocation: Option<Invocation>,
    reason: Option<StopReason>,
    next_pause: u64,
}

impl Debugger {
    fn site(&self, location: CodeLocation) -> Site {
        self.sites
            .get(location.unit)
            .and_then(|funcs| funcs.get(location.func.0))
            .and_then(|blocks| blocks.get(location.block.0))
            .copied()
            .unwrap_or(Site::None)
    }
}

fn malformed(message: &str) -> Vm3Error {
    Vm3Error::Malformed(message.into())
}

impl<'h> Vm3<'h> {
    /// Attach a debugger. `maps` has one entry per linked program, in link order; a program
    /// without a source map has no statement to stop at. The VM then runs every procedure in
    /// frames (no typed scalar entries), so steps and breakpoints see each call.
    pub fn enable_debugging(
        &mut self,
        maps: &[Option<&SourceMap>],
    ) -> Result<DebugPauseHandle, Vm3Error> {
        if maps.len() != self.exec.programs.len() {
            return Err(malformed("one source map entry per linked program"));
        }
        if self
            .debugger
            .as_ref()
            .is_some_and(|d| d.invocation.is_some())
        {
            return Err(malformed("a debug invocation is in progress"));
        }
        let mut sites = Vec::with_capacity(maps.len());
        for (loaded, map) in self.exec.programs.iter().zip(maps) {
            let mut funcs = Vec::with_capacity(loaded.program.funcs.len());
            for (index, func) in loaded.program.funcs.iter().enumerate() {
                let mut blocks = vec![Site::None; func.blocks.len()];
                if let Some(source) = map.and_then(|map| map.func(FuncId(index))) {
                    for statement in &source.statements {
                        if let Some(site) = blocks.get_mut(statement.entry.0) {
                            *site = match statement.kind {
                                StatementKind::Statement => Site::Statement,
                                StatementKind::Stop => Site::Stop,
                            };
                        }
                    }
                }
                funcs.push(blocks);
            }
            sites.push(funcs);
        }
        for unit in &mut self.cache.typed_entries {
            for entry in unit.iter_mut() {
                *entry = None;
            }
        }
        self.has_typed_entries = false;
        let pause = Arc::new(AtomicBool::new(false));
        self.debugger = Some(Box::new(Debugger {
            sites,
            breakpoints: HashSet::new(),
            mode: Mode::Run,
            pause: Arc::clone(&pause),
            invocation: None,
            reason: None,
            next_pause: 0,
        }));
        Ok(DebugPauseHandle(pause))
    }

    /// Set a breakpoint at a statement entry. `false` if `at` is not one.
    pub fn set_breakpoint(&mut self, at: CodeLocation) -> bool {
        let Some(debugger) = self.debugger.as_mut() else {
            return false;
        };
        if debugger.site(at) == Site::None {
            return false;
        }
        debugger.breakpoints.insert(at);
        true
    }

    pub fn clear_breakpoint(&mut self, at: CodeLocation) -> bool {
        self.debugger
            .as_mut()
            .is_some_and(|debugger| debugger.breakpoints.remove(&at))
    }

    pub fn clear_breakpoints(&mut self) {
        if let Some(debugger) = self.debugger.as_mut() {
            debugger.breakpoints.clear();
        }
    }

    /// The stop the current debug invocation is parked at.
    pub fn debug_stopped(&self) -> Option<DebugStop> {
        self.debugger.as_ref()?.invocation.as_ref()?.stopped
    }

    /// Call procedure `func` of linked unit `unit` (no hidden receiver) under the debugger,
    /// with value arguments, as a host invocation would. `Into` and `Over` stop at the
    /// callee's first statement.
    pub fn debug_call(
        &mut self,
        unit: usize,
        func: FuncId,
        args: Vec<Variant>,
        step: DebugStep,
    ) -> Result<DebugOutcome, Vm3Error> {
        let debugger = self
            .debugger
            .as_ref()
            .ok_or_else(|| malformed("debugging is not enabled"))?;
        if debugger.invocation.is_some() {
            return Err(malformed("a debug invocation is in progress"));
        }
        let target = self
            .exec
            .programs
            .get(unit)
            .and_then(|loaded| loaded.program.funcs.get(func.0))
            .ok_or_else(|| malformed("function index out of range"))?;
        if target.param_count != args.len() {
            return Err(malformed("function invocation signature mismatch"));
        }
        let base = self.frames.len();
        let mut frame = self.new_frame_in(unit, func)?;
        for (i, value) in args.into_iter().enumerate() {
            if let Some(slot) = frame.local_mut(i) {
                *slot = value;
            }
        }
        let saved = self.exec.err_engine.enter_activation();
        frame.saved_error_mode = saved.error_mode;
        frame.saved_active_error = saved.active_error;
        self.frames.push(frame);
        let run_depth = self.run_depth + 1;
        let debugger = self.debugger.as_mut().expect("checked above");
        debugger.invocation = Some(Invocation {
            base,
            run_depth,
            saved,
            stopped: None,
        });
        self.set_debug_mode(step);
        self.debug_run()
    }

    /// Continue the stopped invocation.
    pub fn debug_resume(&mut self, step: DebugStep) -> Result<DebugOutcome, Vm3Error> {
        let stopped = self
            .debugger
            .as_ref()
            .and_then(|debugger| debugger.invocation.as_ref())
            .is_some_and(|invocation| invocation.stopped.is_some());
        if !stopped {
            return Err(malformed("no stopped debug invocation"));
        }
        self.set_debug_mode(step);
        if let Some(invocation) = self
            .debugger
            .as_mut()
            .and_then(|debugger| debugger.invocation.as_mut())
        {
            invocation.stopped = None;
        }
        self.debug_run()
    }

    /// End the stopped invocation without running the rest of it: its frames unwind as an
    /// uncaught error would unwind them and the caller's Err state comes back.
    pub fn debug_abandon(&mut self) {
        let Some(invocation) = self
            .debugger
            .as_mut()
            .and_then(|debugger| debugger.invocation.take())
        else {
            return;
        };
        self.finish_debug_invocation(invocation);
    }

    /// The stopped invocation's frames, top first.
    pub fn debug_frames(&self) -> Vec<DebugFrame> {
        let Some(invocation) = self
            .debugger
            .as_ref()
            .and_then(|debugger| debugger.invocation.as_ref())
        else {
            return Vec::new();
        };
        let Some(stop) = invocation.stopped else {
            return Vec::new();
        };
        (invocation.base..self.frames.len())
            .rev()
            .map(|index| {
                let frame = &self.frames[index];
                DebugFrame {
                    index,
                    activation: frame.activation,
                    at: CodeLocation {
                        unit: frame.prog,
                        func: frame.func,
                        block: frame.block,
                    },
                    pause: stop.pause,
                }
            })
            .collect()
    }

    fn live_frame(&self, frame: &DebugFrame) -> bool {
        self.debug_stopped()
            .is_some_and(|stop| stop.pause == frame.pause)
            && self
                .frames
                .get(frame.index)
                .is_some_and(|live| live.activation == frame.activation)
    }

    /// The storage a frame's local (parameters first) denotes, through ByRef aliases to the
    /// caller's live variable. A `VT_BYREF` cell is returned as stored.
    pub fn debug_local(&self, frame: &DebugFrame, local: usize) -> Option<&Variant> {
        if !self.live_frame(frame) {
            return None;
        }
        let loc = self.frames[frame.index]
            .alias_of(local)
            .unwrap_or(Loc::Local(frame.index, local));
        self.read_loc_ref_fast(loc)
    }

    /// A module-level variable or Static of linked unit `unit`, while stopped.
    pub fn debug_global(&self, unit: usize, global: usize) -> Option<&Variant> {
        self.debug_stopped()?;
        self.exec.programs.get(unit)?.globals.get(global)
    }

    fn set_debug_mode(&mut self, step: DebugStep) {
        let base = self
            .debugger
            .as_ref()
            .and_then(|debugger| debugger.invocation.as_ref())
            .map_or(self.frames.len(), |invocation| invocation.base);
        let live = |frames: &[crate::Frame], end: usize| {
            frames[base.min(end)..end]
                .iter()
                .map(|frame| frame.activation)
                .collect::<Vec<_>>()
        };
        let mode = match step {
            DebugStep::Continue => Mode::Run,
            DebugStep::Into => Mode::Into,
            DebugStep::Over => Mode::Watch(live(&self.frames, self.frames.len())),
            DebugStep::Out => Mode::Watch(live(&self.frames, self.frames.len().saturating_sub(1))),
        };
        if let Some(debugger) = self.debugger.as_mut() {
            debugger.mode = mode;
            debugger.reason = None;
        }
    }

    fn debug_run(&mut self) -> Result<DebugOutcome, Vm3Error> {
        let base = self
            .debugger
            .as_ref()
            .and_then(|debugger| debugger.invocation.as_ref())
            .map(|invocation| invocation.base)
            .ok_or_else(|| malformed("no debug invocation"))?;
        let outcome = self.run_loop(base);
        if let Err(Vm3Error::DebugBreak) = outcome {
            let top = self.frames.len() - 1;
            let frame = &self.frames[top];
            let at = CodeLocation {
                unit: frame.prog,
                func: frame.func,
                block: frame.block,
            };
            let debugger = self
                .debugger
                .as_mut()
                .expect("a debug break has a debugger");
            debugger.next_pause += 1;
            let stop = DebugStop {
                reason: debugger.reason.take().unwrap_or(StopReason::Step),
                at,
                pause: debugger.next_pause,
            };
            if let Some(invocation) = debugger.invocation.as_mut() {
                invocation.stopped = Some(stop);
            }
            return Ok(DebugOutcome::Stopped(stop));
        }
        let invocation = self
            .debugger
            .as_mut()
            .and_then(|debugger| debugger.invocation.take())
            .expect("the invocation outlives its run");
        let value = self
            .frames
            .get(base)
            .and_then(|frame| frame.return_local.and_then(|id| frame.local(id.0).cloned()))
            .unwrap_or_else(Variant::empty);
        self.finish_debug_invocation(invocation);
        outcome.map(|()| DebugOutcome::Finished(value))
    }

    fn finish_debug_invocation(&mut self, invocation: Invocation) {
        self.exec.err_engine.restore(invocation.saved);
        self.truncate_frames_with_withevents_cleanup(invocation.base);
        self.prune_param_array_aliases_from_depth(invocation.base);
        self.maybe_drain();
    }

    /// Whether the statement entry `block` of the top frame is a stop. Called at every
    /// `StmtBoundary` while a debugger is attached.
    pub(crate) fn debug_should_stop(
        &mut self,
        top: usize,
        unit: usize,
        func: FuncId,
        block: usize,
    ) -> bool {
        let run_depth = self.run_depth;
        let activation = self.frames[top].activation;
        let Some(debugger) = self.debugger.as_mut() else {
            return false;
        };
        let Some(invocation) = debugger.invocation.as_ref() else {
            return false;
        };
        if invocation.run_depth != run_depth {
            return false;
        }
        let base = invocation.base;
        let location = CodeLocation {
            unit,
            func,
            block: BlockId(block),
        };
        let site = debugger.site(location);
        if site == Site::None {
            return false;
        }
        let reason = if site == Site::Stop {
            Some(StopReason::StopStatement)
        } else if debugger.breakpoints.contains(&location) {
            Some(StopReason::Breakpoint)
        } else {
            match &debugger.mode {
                Mode::Into => Some(StopReason::Step),
                Mode::Watch(watch) => top
                    .checked_sub(base)
                    .and_then(|depth| watch.get(depth))
                    .is_some_and(|&expected| expected == activation)
                    .then_some(StopReason::Step),
                Mode::Run => None,
            }
        };
        let reason = reason.or_else(|| {
            debugger
                .pause
                .swap(false, Ordering::AcqRel)
                .then_some(StopReason::Pause)
        });
        debugger.reason = reason;
        reason.is_some()
    }
}
