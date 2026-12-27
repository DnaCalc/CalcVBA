//! Source-level debugging on VM3: a debug invocation that stops at statement entries,
//! steps by activation, and exposes its parked frames for inspection.
//!
//! [`Vm3::enable_debugging`] takes each linked program's [`SourceMap`]: the statement entry
//! blocks are the only places a run stops. A stop happens at a statement's `StmtBoundary`,
//! after the boundary's cleanup and before the statement's effects.
//!
//! There are two ways to handle a stop. With a [`DebugHost`] installed, any run stops in
//! place — a host entry, `Sub Main`, an event handler, a callback, an object's lifecycle
//! code — and the host's [`DebugHost::stopped`] says how to continue; step rules then count
//! from the bottom of the frame stack. Without a host only a [`Vm3::debug_call`] invocation
//! stops, by parking: its loop returns with the frames, Err state and budget kept, and
//! [`Vm3::debug_resume`] continues from there, running the stopped statement once. Code a
//! nested loop runs under such an invocation runs without stopping, and a pause requested
//! meanwhile waits for the next statement entry in the invocation.
//!
//! Frame and value reads are raw: they never run a default member or create an `As New`
//! object. A [`DebugFrame`] belongs to one stop and reads nothing after a resume.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use calcvba_ir::com::extends_interfaces;
use calcvba_ir::source_map::{FrameCode, SourceMap, StatementKind};
use calcvba_ir::{BlockId, CalcProgram, FuncId};
use calcvba_rt_abi::{ErrorMode, Fault, SavedErrState};
use calcvba_runtime::class_dispatch::default_zero_for_runtime_type;
use calcvba_runtime::variant::VarType;
use calcvba_runtime::{ObjectRefExt, Variant};

use crate::bytecode::{CompiledFunc, LocalSlotInit};
use crate::{Loc, Vm3, Vm3Error};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Site {
    None,
    Statement,
    Stop,
    Assert,
}

/// One function's debug facts, per block.
#[derive(Default)]
struct FuncSites {
    class_module: bool,
    sites: Vec<Site>,
    /// The entry block of the statement whose code the block holds.
    statements: Vec<Option<BlockId>>,
    /// Statement entries that share their source span with another entry (a pre-test loop's
    /// repeated test): a breakpoint on one is a breakpoint on all of them.
    same_line: Vec<Vec<BlockId>>,
    /// Each statement's entry, by statement index.
    entries: Vec<BlockId>,
    /// The `For`, `For Each` and `With` blocks, whose state the frame holds in temporaries.
    held_blocks: Vec<calcvba_ir::source_map::HeldBlock>,
}

impl FuncSites {
    /// `block` and every other entry with the same span.
    fn entries_like(&self, block: BlockId) -> Vec<BlockId> {
        self.same_line
            .iter()
            .find(|group| group.contains(&block))
            .cloned()
            .unwrap_or_else(|| vec![block])
    }

    /// The `For`, `For Each` and `With` blocks the statement entered at `entry` is inside, the
    /// outermost first; `None` for a block that enters no statement.
    fn held_around(&self, entry: BlockId) -> Option<Vec<calcvba_ir::source_map::HeldBlock>> {
        let statement = self.entries.iter().position(|&at| at == entry)? as u32;
        Some(
            self.held_blocks
                .iter()
                .filter(|block| block.holds(statement))
                .copied()
                .collect(),
        )
    }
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
    /// A run-time error the [`ErrorTrapping`] option breaks on; [`Vm3::debug_error`] has it.
    Error,
    /// A break watch's condition held ([`Vm3::add_break_watch`]);
    /// [`Vm3::debug_triggered_watch`] says which.
    Watch,
    /// A `Debug.Assert` whose condition was False.
    Assert,
}

/// When a break watch stops: the VBE's Add Watch "Watch Type" options that break.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchBreak {
    /// Break When Value Is True: the expression becomes true or any nonzero value (not valid
    /// for a string expression, which never breaks). It breaks once, at the statement entry
    /// after the change, and not again while the value stays true.
    WhenTrue,
    /// Break When Value Changes.
    WhenChanged,
}

/// The VBE's Error Trapping option (Tools > Options > General), which decides the run-time
/// errors that stop. `Off`, the default, never stops at an error.
///
/// At an error stop `Err` holds the error and no handler has run. A resume (F5 or F8) runs
/// the statement that raised it again, as the VBE does, even when a handler would catch it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ErrorTrapping {
    #[default]
    Off,
    /// Any error stops, whether or not an error handler is active and whether or not the
    /// code is in a class module.
    BreakOnAllErrors,
    /// An unhandled error stops at the line that raised it, in a class module too.
    BreakInClassModule,
    /// An unhandled error stops at the line that raised it; one raised in a class module
    /// stops at the line that invoked the class's procedure.
    BreakOnUnhandledErrors,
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
    /// The statement entry block the top frame stopped at; for an error stop, the block that
    /// raised the error; for a pause in a loop whose body runs no statement, the loop's block
    /// the back edge entered (a block of the loop's statement, not its entry).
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

/// A project class instance's instance variables or a UDT value's elements as stored, for the
/// Locals and Watch views.
#[derive(Debug, Clone)]
pub struct ObjectFields {
    pub type_name: String,
    /// Each field, in declaration order, with its stored value.
    pub fields: Vec<(String, Variant)>,
}

/// The elements of the UDT value `value` holds, named from `map`, the source map of the
/// program that declares the type (by its name and element count). `None` for anything else.
pub fn record_fields(value: &Variant, map: &SourceMap) -> Option<ObjectFields> {
    let layout = value.vba_record_layout()?;
    let type_name = layout.type_name().unwrap_or_default();
    let count = layout.fields().len();
    let names = map
        .records
        .iter()
        .find(|record| record.fields.len() == count && record.name.eq_ignore_ascii_case(type_name))
        .map(|record| record.fields.as_slice());
    let fields = (0..count)
        .map(|index| {
            let value = value
                .read_record_field_variant(index)
                .unwrap_or_else(|_| Variant::empty());
            let name = names
                .and_then(|names| names.get(index))
                .cloned()
                .unwrap_or_default();
            (name, value)
        })
        .collect();
    Some(ObjectFields {
        type_name: type_name.to_string(),
        fields,
    })
}

/// The fields of the project class instance `value` holds (through a `VT_BYREF` cell too).
/// The read is raw: no Property Get or default member runs and no `As New` object is
/// created. `None` for Nothing, a foreign object or a value that is not an object.
pub fn object_fields(value: &Variant) -> Option<ObjectFields> {
    let object = value.as_object_ref()?;
    if !object.is_project_instance() {
        return None;
    }
    let class = object.try_class_descriptor()?;
    Some(ObjectFields {
        type_name: class.type_name().to_string(),
        fields: class
            .fields
            .iter()
            .map(|field| {
                // A field never written is stored Empty and reads as its type's zero, as a
                // late-bound read of it does.
                let value = object
                    .project_field_get(field.token)
                    .filter(|value| value.vtype() != VarType::Empty)
                    .unwrap_or_else(|| default_zero_for_runtime_type(field.value_type));
                (field.name.to_string(), value)
            })
            .collect(),
    })
}

/// Requests a pause from any thread; the owning thread stops at the next statement entry
/// (with a [`DebugHost`], it first asks [`DebugHost::attention`]).
#[derive(Debug, Clone)]
pub struct DebugPauseHandle(Arc<AtomicBool>);

impl DebugPauseHandle {
    pub fn request(&self) {
        self.0.store(true, Ordering::Release);
    }
}

/// How an in-place stop continues.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugResume {
    Step(DebugStep),
    /// End the run as VBA's `End` does; [`Vm3::debug_take_terminated`] then tells this end
    /// apart from a normal finish.
    Terminate,
}

/// An owner-thread debugger front end that handles stops in place.
///
/// With a host installed ([`Vm3::set_debug_host`]), every stop calls [`Self::stopped`] where
/// it happens — in any dispatch loop, including a host callback's, an event handler's or a
/// `Class_Terminate` drain's — after the statement boundary's cleanup and before the
/// statement's effects. The host inspects the VM ([`Vm3::debug_frames`],
/// [`Vm3::debug_local`], [`Vm3::debug_global`]) and returns how to continue.
pub trait DebugHost<'h> {
    /// A [`DebugPauseHandle::request`] arrived while the VM was running; the owner thread
    /// handles commands here (breakpoints). `true` stops at this statement with
    /// [`StopReason::Pause`].
    fn attention(&mut self, vm: &mut Vm3<'h>) -> bool {
        let _ = vm;
        true
    }

    /// The VM stopped at `stop`.
    fn stopped(&mut self, vm: &mut Vm3<'h>, stop: DebugStop) -> DebugResume;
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
}

#[derive(Clone, Copy)]
struct Current {
    stop: DebugStop,
    /// The lowest frame the stop shows.
    base: usize,
}

/// The current stop's state while an Immediate line that may break runs.
struct SavedStop<'h> {
    host: Option<Box<dyn DebugHost<'h> + 'h>>,
    mode: Mode,
    current: Option<Current>,
    reason: Option<StopReason>,
    error: Option<ErrorStop>,
    skip: Option<(u64, CodeLocation)>,
    stop_watch: Option<u64>,
    watch_hit: Option<u64>,
}

/// What an edit changes in one unit, and how frames on the stack move onto the new code.
struct EditPlan {
    changed: Vec<FuncId>,
    stopped: Option<FrameRemap>,
    callers: Vec<CallerRemap>,
}

/// How an edit that only declares variables moves a frame paused in a call onto its
/// procedure's new code, at the same place in the same statement.
struct CallerRemap {
    index: usize,
    locals: Vec<(usize, usize)>,
    return_local: Option<calcvba_ir::LocalId>,
    align: calcvba_ir::align::Alignment,
    /// The new code, and where in it the frame goes on.
    code: Rc<CompiledFunc>,
    pc: usize,
}

/// How an edit moves the stopped frame onto its procedure's new code.
struct FrameRemap {
    /// The new statement entry the stop moves to.
    entry: BlockId,
    /// Each old local's new index.
    locals: Vec<(usize, usize)>,
    /// Each old temporary's new one: the state of the `For`, `For Each` and `With` blocks the
    /// stop is inside.
    temps: Vec<Option<calcvba_ir::TempId>>,
    return_local: Option<calcvba_ir::LocalId>,
}

/// An error stop: the fault, in `Err` but not routed, and the statement a resume runs again.
struct ErrorStop {
    fault: Fault,
    /// The entry of the statement that raised it.
    statement: BlockId,
}

/// How [`Vm3::route_fault`] goes on after the debugger looked at a fault.
pub(crate) enum FaultRoute {
    /// Raise it and route it to the block's fault pad.
    Deliver(Fault),
    /// Run the statement that raised it again from its entry block.
    Rerun(BlockId),
}

/// A watch with a procedure context that breaks ([`Vm3::add_break_watch`]).
struct BreakWatch {
    id: u64,
    unit: usize,
    func: FuncId,
    /// The Watch dialog's Module context: evaluated whatever procedure runs, with no frame's
    /// variables (`code` is compiled in `func`, a procedure of the module).
    module: bool,
    kind: WatchBreak,
    code: FrameCode,
    /// `code.program` lives here while the watch exists.
    program: Arc<CalcProgram>,
    value: usize,
    /// The value at the last evaluation in context.
    last: Option<Variant>,
}

pub(crate) struct Debugger<'h> {
    /// `[unit][func]`.
    funcs: Vec<Vec<FuncSites>>,
    breakpoints: HashSet<CodeLocation>,
    mode: Mode,
    pause: Arc<AtomicBool>,
    invocation: Option<Invocation>,
    host: Option<Box<dyn DebugHost<'h> + 'h>>,
    /// A host's `stopped` or `attention` is running (the host is taken out meanwhile).
    in_host: bool,
    current: Option<Current>,
    reason: Option<StopReason>,
    next_pause: u64,
    /// A host ended a run with [`DebugResume::Terminate`] since the last take.
    terminated: bool,
    /// An `End` ended the run at the outermost dispatch loop since the last take.
    ended: bool,
    /// Locals an edit declared in a running activation: `(activation, local)`. The run goes
    /// on without them (the VBE: "Variable not yet created in this context").
    uncreated: Vec<(u64, usize)>,
    /// Locals an edit declared in an activation paused in a call, which has them at once
    /// (RUN-ON-WINDOWS J11): `(activation, local)`, in the order the edits declared them.
    added: Vec<(u64, usize)>,
    /// Immediate lines that may break are running ([`Vm3::debug_execute_nested`]): their
    /// units link a copy of the program with the line appended.
    immediate: usize,
    /// The paused execution budget while a design-mode Immediate line runs.
    /// Watches at stops in the line still get a bounded evaluation.
    idle_input_budget: Option<u64>,
    /// Each running dispatch loop's base frame, outermost first, since the debugger was
    /// attached. The frame below a nested loop's base goes on in the loop outside it, from
    /// that loop's copy of its code.
    pub(crate) loop_bases: Vec<usize>,
    /// The run ended at a stop inside a `Class_Terminate` that a drain ran. The drain cannot
    /// return the end, so the dispatch loop ends the run at its next check.
    drain_ended: bool,
    /// A loop back edge saw the pending pause and no statement entry has run since: the next
    /// back edge takes it.
    back_edge_armed: bool,
    trapping: ErrorTrapping,
    error: Option<ErrorStop>,
    /// The next statement entry check of this activation at this block does not stop (the
    /// statement runs again after an error stop).
    skip: Option<(u64, CodeLocation)>,
    /// A fault left a nested dispatch loop and is on its way to the loop's caller, where it
    /// routes again: not a new error.
    fault_leaving: bool,
    watches: Vec<BreakWatch>,
    next_watch: u64,
    /// The watch whose condition held at this statement entry.
    watch_hit: Option<u64>,
    /// The watch the current stop is for.
    stop_watch: Option<u64>,
}

impl Debugger<'_> {
    fn func_sites(&self, unit: usize, func: FuncId) -> Option<&FuncSites> {
        self.funcs.get(unit)?.get(func.0)
    }

    fn site(&self, location: CodeLocation) -> Site {
        self.func_sites(location.unit, location.func)
            .and_then(|func| func.sites.get(location.block.0))
            .copied()
            .unwrap_or(Site::None)
    }

    /// `at` and the entries that share its line's statement (see [`FuncSites::same_line`]).
    fn entries_like(&self, at: CodeLocation) -> Vec<BlockId> {
        self.func_sites(at.unit, at.func)
            .map_or_else(|| vec![at.block], |func| func.entries_like(at.block))
    }

    fn statement_entry(&self, location: CodeLocation) -> Option<BlockId> {
        *self
            .func_sites(location.unit, location.func)?
            .statements
            .get(location.block.0)?
    }

    fn class_module(&self, unit: usize, func: FuncId) -> bool {
        self.func_sites(unit, func)
            .is_some_and(|func| func.class_module)
    }

    /// Whether a stop may happen in the dispatch loop at `run_depth`: with a host anywhere,
    /// otherwise in the debug invocation's own loop.
    fn may_stop_at_depth(&self, run_depth: usize) -> bool {
        if self.in_host {
            return false;
        }
        self.host.is_some()
            || self
                .invocation
                .as_ref()
                .is_some_and(|invocation| invocation.run_depth == run_depth)
    }

    /// The frame the stop rules count from: the invocation's base, or the whole stack.
    fn base(&self) -> usize {
        self.invocation
            .as_ref()
            .map_or(0, |invocation| invocation.base)
    }
}

/// The debug facts of one linked program's functions, from its source map.
fn unit_sites(program: &CalcProgram, map: Option<&SourceMap>) -> Vec<FuncSites> {
    let mut funcs = Vec::with_capacity(program.funcs.len());
    for (index, func) in program.funcs.iter().enumerate() {
        let blocks = func.blocks.len();
        let mut sites = FuncSites {
            class_module: false,
            sites: vec![Site::None; blocks],
            statements: vec![None; blocks],
            same_line: Vec::new(),
            entries: Vec::new(),
            held_blocks: Vec::new(),
        };
        if let Some(map) = map
            && let Some(source) = map.func(FuncId(index))
        {
            sites.class_module = map
                .modules
                .get(source.module() as usize)
                .is_some_and(|module| module.class_module);
            sites.entries = source
                .statements
                .iter()
                .map(|statement| statement.entry)
                .collect();
            sites.held_blocks.clone_from(&source.held_blocks);
            for statement in &source.statements {
                if let Some(site) = sites.sites.get_mut(statement.entry.0) {
                    *site = match statement.kind {
                        StatementKind::Statement | StatementKind::Line => Site::Statement,
                        StatementKind::Stop => Site::Stop,
                        StatementKind::Assert => Site::Assert,
                    };
                }
            }
            let mut by_span: Vec<(calcvba_ir::source_map::SourceSpan, Vec<BlockId>)> = Vec::new();
            for statement in &source.statements {
                if statement.kind == StatementKind::Assert {
                    continue;
                }
                match by_span.iter_mut().find(|(span, _)| *span == statement.span) {
                    Some((_, entries)) => entries.push(statement.entry),
                    None => by_span.push((statement.span, vec![statement.entry])),
                }
            }
            sites.same_line = by_span
                .into_iter()
                .filter(|(_, entries)| entries.len() > 1)
                .map(|(_, entries)| entries)
                .collect();
            for (block, statement) in source.block_statement.iter().enumerate() {
                if let (Some(entry), Some(statement)) = (
                    sites.statements.get_mut(block),
                    statement.and_then(|at| source.statements.get(at as usize)),
                ) {
                    *entry = Some(statement.entry);
                }
            }
        }
        funcs.push(sites);
    }
    funcs
}

/// Why [`Vm3::debug_replace_program`] did not apply an edit. The VM is unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    /// The run cannot go on with this edit; it needs a reset (End, then a fresh run).
    NeedsReset(String),
    /// The call itself is wrong (no debugger, a unit out of range, ...).
    Malformed(String),
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NeedsReset(reason) => write!(f, "the edit needs a reset: {reason}"),
            Self::Malformed(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for EditError {}

/// The first table other than the functions in which `new` differs from `old`.
fn changed_table(old: &CalcProgram, new: &CalcProgram) -> Option<&'static str> {
    let CalcProgram {
        funcs: _,
        globals,
        classes,
        record_layouts,
        record_names,
        entry,
        global_initializer,
        unit_name,
        event_routes,
        external_calls,
        com_class_exports,
        com_interfaces,
        exports,
        imports,
        codepage,
        mac_dialect,
    } = new;
    [
        (
            old.globals == *globals || global_mapping(old, new).is_some(),
            "module variables or Statics",
        ),
        (old.classes == *classes, "classes"),
        (
            old.record_layouts == *record_layouts && old.record_names == *record_names,
            "user-defined types",
        ),
        (
            old.entry == *entry && old.global_initializer == *global_initializer,
            "the entry procedure",
        ),
        (old.unit_name == *unit_name, "the project name"),
        (old.event_routes == *event_routes, "event handlers"),
        (old.external_calls == *external_calls, "Declare statements"),
        (
            old.com_class_exports == *com_class_exports
                && old.exports == *exports
                // An edit may call what the program did not: its imports come after the old,
                // and so do the library interfaces and members only it calls.
                && imports.starts_with(&old.imports)
                && extends_interfaces(com_interfaces, &old.com_interfaces),
            "references or exports",
        ),
        (old.codepage == *codepage, "the code page"),
        (old.mac_dialect == *mac_dialect, "the dialect"),
    ]
    .into_iter()
    .find_map(|(same, what)| (!same).then_some(what))
}

/// Each of `before`'s variables (parameters first) paired with its index in `after`, the same
/// procedure edited: refused (the reason) when a parameter or a variable's type changes, or a
/// variable `after` adds is one a fresh frame's prologue sets up (an array, a record, a
/// fixed-length string, `As New`), so the procedure needs to start again. A plain variable it
/// adds starts Empty, as a fresh frame's does before its prologue.
fn variable_pairs(
    before: &calcvba_ir::CalcFunc,
    after: &calcvba_ir::CalcFunc,
) -> Result<Vec<(usize, usize)>, String> {
    if before.param_count != after.param_count
        || before.locals[..before.param_count]
            .iter()
            .zip(&after.locals[..after.param_count])
            .any(|(a, b)| !a.name.eq_ignore_ascii_case(&b.name) || a.ty != b.ty)
        || before.return_local.is_some() != after.return_local.is_some()
    {
        return Err("its parameters change".into());
    }
    let mut locals = Vec::with_capacity(before.locals.len());
    for (old_index, local) in before.locals.iter().enumerate() {
        let mut same = after
            .locals
            .iter()
            .enumerate()
            .filter(|(_, other)| other.name.eq_ignore_ascii_case(&local.name));
        match (same.next(), same.next()) {
            (Some((new_index, other)), None)
                if other.ty == local.ty && other.array_element == local.array_element =>
            {
                locals.push((old_index, new_index));
            }
            _ => return Err(format!("variable {} changes", local.name)),
        }
    }
    for (new_index, local) in after.locals.iter().enumerate() {
        if locals.iter().any(|&(_, new)| new == new_index) {
            continue;
        }
        let as_new = after.blocks.iter().flat_map(|block| &block.instrs).any(|inst| {
            matches!(inst, calcvba_ir::CalcInst::AsNew { place: calcvba_ir::CalcPlace::Local(id), .. } if id.0 == new_index)
        });
        let plain = local.array_element.is_none()
            && !matches!(
                local.ty,
                calcvba_ir::CalcTy::Array(..)
                    | calcvba_ir::CalcTy::Record(_)
                    | calcvba_ir::CalcTy::FixedStr(_)
            );
        if as_new || !plain {
            return Err(format!(
                "the new variable {} needs the procedure to start again",
                local.name
            ));
        }
    }
    Ok(locals)
}

/// Each of `before`'s temporaries' place in `after` for the state of the `For`, `For Each` and
/// `With` blocks a stop is inside (`old` in `before`, `new` in `after`, the outermost first):
/// the same blocks, each holding its state in temporaries of the same types. `None` when the
/// edit changes them.
fn held_temps(
    before: &calcvba_ir::CalcFunc,
    after: &calcvba_ir::CalcFunc,
    old: &[calcvba_ir::source_map::HeldBlock],
    new: &[calcvba_ir::source_map::HeldBlock],
) -> Option<Vec<Option<calcvba_ir::TempId>>> {
    if old.len() != new.len() {
        return None;
    }
    let mut temps = vec![None; before.temps.len()];
    for (old, new) in old.iter().zip(new) {
        let from = old.temps.0 as usize..old.temps.1 as usize;
        let to = new.temps.0 as usize..new.temps.1 as usize;
        if old.kind != new.kind || from.len() != to.len() {
            return None;
        }
        for (from, to) in from.zip(to) {
            if before.temps.get(from)? != after.temps.get(to)? {
                return None;
            }
            *temps.get_mut(from)? = Some(calcvba_ir::TempId(to));
        }
    }
    Some(temps)
}

/// The bound operations belonging to one active block's header, on either side of an edit.
fn held_header<'a, T: PartialEq>(
    func: &'a calcvba_ir::CalcFunc,
    owners: &[Option<T>],
    statement: T,
) -> Vec<&'a calcvba_ir::CalcInst> {
    func.blocks
        .iter()
        .zip(owners)
        .filter(|(_, owner)| owner.as_ref() == Some(&statement))
        .flat_map(|(block, _)| &block.instrs)
        .filter(|inst| !matches!(inst, calcvba_ir::CalcInst::StmtBoundary { .. }))
        .collect()
}

/// Where each of `new`'s module variables and Statics was in `old` (`None` for one the edit
/// declares), when the edit keeps every old one by name and type and declares only ones that
/// start Empty or Nothing (RUN-ON-WINDOWS Q8g). A new variable shifts the later ones: Statics
/// come after every module's variables.
fn global_mapping(old: &CalcProgram, new: &CalcProgram) -> Option<Vec<Option<usize>>> {
    let mut mapping = vec![None; new.globals.len()];
    for (index, global) in old.globals.iter().enumerate() {
        let mut same = new
            .globals
            .iter()
            .enumerate()
            .filter(|(_, other)| other.name == global.name);
        match (same.next(), same.next()) {
            (Some((at, other)), None)
                if other.ty == global.ty
                    && other.array_element == global.array_element
                    && mapping[at].is_none() =>
            {
                mapping[at] = Some(index);
            }
            _ => return None,
        }
    }
    for (at, global) in new.globals.iter().enumerate() {
        if mapping[at].is_some() {
            continue;
        }
        let plain = global.array_element.is_none()
            && !matches!(
                global.ty,
                calcvba_ir::CalcTy::Array(..)
                    | calcvba_ir::CalcTy::Record(_)
                    | calcvba_ir::CalcTy::FixedStr(_)
            );
        let as_new = new
            .funcs
            .iter()
            .flat_map(|func| &func.blocks)
            .flat_map(|block| &block.instrs)
            .any(|inst| {
                matches!(inst, calcvba_ir::CalcInst::AsNew {
                    place: calcvba_ir::CalcPlace::Global(id), ..
                } if id.0 == at)
            });
        if !plain || as_new {
            return None;
        }
    }
    Some(mapping)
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
        if let Some(unit) = self
            .exec
            .programs
            .iter()
            .zip(maps)
            .position(|(loaded, map)| map.is_some_and(|map| !map.describes(loaded.program)))
        {
            return Err(Vm3Error::Malformed(format!(
                "the source map of unit {unit} belongs to another compilation"
            )));
        }
        if self
            .debugger
            .as_ref()
            .is_some_and(|d| d.invocation.is_some() || d.in_host)
        {
            return Err(malformed("a debug invocation is in progress"));
        }
        let units = self
            .exec
            .programs
            .iter()
            .zip(maps)
            .map(|(loaded, map)| unit_sites(loaded.program, *map))
            .collect();
        for unit in &mut self.cache.typed_entries {
            for entry in unit.iter_mut() {
                *entry = None;
            }
        }
        self.has_typed_entries = false;
        let pause = Arc::new(AtomicBool::new(false));
        self.debugger = Some(Box::new(Debugger {
            funcs: units,
            breakpoints: HashSet::new(),
            mode: Mode::Run,
            pause: Arc::clone(&pause),
            invocation: None,
            host: None,
            in_host: false,
            current: None,
            reason: None,
            next_pause: 0,
            terminated: false,
            ended: false,
            uncreated: Vec::new(),
            added: Vec::new(),
            immediate: 0,
            idle_input_budget: None,
            loop_bases: Vec::new(),
            drain_ended: false,
            back_edge_armed: false,
            trapping: ErrorTrapping::Off,
            error: None,
            skip: None,
            fault_leaving: false,
            watches: Vec::new(),
            next_watch: 0,
            watch_hit: None,
            stop_watch: None,
        }));
        Ok(DebugPauseHandle(pause))
    }

    /// Install (or remove) an in-place debugger front end. Without one, only a
    /// [`Vm3::debug_call`] invocation stops, by returning [`DebugOutcome::Stopped`].
    pub fn set_debug_host(
        &mut self,
        host: Option<Box<dyn DebugHost<'h> + 'h>>,
    ) -> Result<(), Vm3Error> {
        let debugger = self
            .debugger
            .as_mut()
            .ok_or_else(|| malformed("debugging is not enabled"))?;
        if debugger.in_host {
            return Err(malformed("the debug host is running"));
        }
        debugger.host = host;
        Ok(())
    }

    /// Choose the run-time errors that stop.
    pub fn set_error_trapping(&mut self, trapping: ErrorTrapping) -> Result<(), Vm3Error> {
        let debugger = self
            .debugger
            .as_mut()
            .ok_or_else(|| malformed("debugging is not enabled"))?;
        debugger.trapping = trapping;
        Ok(())
    }

    /// The locals of `frame` an edit declared while it ran (RUN-ON-WINDOWS Q8d): the VBE's
    /// Immediate window says "Variable not yet created in this context" for them.
    pub fn debug_uncreated(&self, frame: &DebugFrame) -> Vec<usize> {
        let Some(debugger) = self.debugger.as_ref() else {
            return Vec::new();
        };
        debugger
            .uncreated
            .iter()
            .filter(|(activation, _)| *activation == frame.activation)
            .map(|&(_, local)| local)
            .collect()
    }

    /// The locals of `frame` an edit declared while it was paused in a call (RUN-ON-WINDOWS
    /// J11), in the order the edits declared them: the VBE's Locals window lists them last.
    pub fn debug_added(&self, frame: &DebugFrame) -> Vec<usize> {
        let Some(debugger) = self.debugger.as_ref() else {
            return Vec::new();
        };
        debugger
            .added
            .iter()
            .filter(|(activation, _)| *activation == frame.activation)
            .map(|&(_, local)| local)
            .collect()
    }

    /// The run-time error an error stop is parked at.
    pub fn debug_error(&self) -> Option<&Fault> {
        let debugger = self.debugger.as_ref()?;
        debugger.current?;
        Some(&debugger.error.as_ref()?.fault)
    }

    /// The host's record of the failed request about an object outside the project that raised
    /// [`Self::debug_error`]. `None` when the error came from anything else: the host keeps its
    /// last failure, so the record must have this error's number and this stop's statement.
    pub fn debug_outside_failure(&self) -> Option<calcvba_hal::OutsideCall> {
        let code = self.debug_error()?.code;
        let at = self.debugger.as_ref()?.current?.stop.at;
        let call = self.exec.host.audit_log()?.last_failure()?;
        let site = calcvba_rt_abi::outside::CodeSite {
            program: self.exec.programs.get(at.unit)?.program,
            func: at.func,
            block: at.block,
        };
        (call.error.as_ref()?.number == code && call.location == site.location()).then_some(call)
    }

    /// Set a breakpoint at a statement entry. `false` if `at` is not one.
    pub fn set_breakpoint(&mut self, at: CodeLocation) -> bool {
        let Some(debugger) = self.debugger.as_mut() else {
            return false;
        };
        if debugger.site(at) == Site::None {
            return false;
        }
        for block in debugger.entries_like(at) {
            debugger.breakpoints.insert(CodeLocation { block, ..at });
        }
        true
    }

    /// Whether `at` is a statement entry, where a breakpoint can be set.
    pub fn debug_breakable(&self, at: CodeLocation) -> bool {
        self.debugger
            .as_ref()
            .is_some_and(|debugger| debugger.site(at) != Site::None)
    }

    pub fn clear_breakpoint(&mut self, at: CodeLocation) -> bool {
        let Some(debugger) = self.debugger.as_mut() else {
            return false;
        };
        let mut removed = false;
        for block in debugger.entries_like(at) {
            removed |= debugger.breakpoints.remove(&CodeLocation { block, ..at });
        }
        removed
    }

    pub fn clear_breakpoints(&mut self) {
        if let Some(debugger) = self.debugger.as_mut() {
            debugger.breakpoints.clear();
        }
    }

    /// Whether a host ended a run with [`DebugResume::Terminate`] since the last call. The
    /// run itself returns as it does after `End`.
    pub fn debug_take_terminated(&mut self) -> bool {
        self.debugger
            .as_mut()
            .is_some_and(|debugger| std::mem::take(&mut debugger.terminated))
    }

    /// The stop the VM is parked at: a stopped [`Vm3::debug_call`] invocation, or an
    /// in-place stop while [`DebugHost::stopped`] runs.
    pub fn debug_stopped(&self) -> Option<DebugStop> {
        Some(self.debugger.as_ref()?.current?.stop)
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
        if debugger.invocation.is_some() || debugger.in_host {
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
        });
        self.set_debug_mode(step);
        self.debug_run()
    }

    /// Continue the stopped invocation.
    pub fn debug_resume(&mut self, step: DebugStep) -> Result<DebugOutcome, Vm3Error> {
        let stopped = self.debugger.as_ref().is_some_and(|debugger| {
            debugger.invocation.is_some() && debugger.current.is_some() && !debugger.in_host
        });
        if !stopped {
            return Err(malformed("no stopped debug invocation"));
        }
        self.set_debug_mode(step);
        let debugger = self.debugger.as_mut().expect("checked above");
        debugger.current = None;
        debugger.stop_watch = None;
        if let Some(error) = debugger.error.take() {
            let entry = self.continue_after_error(error);
            let top = self.frames.len() - 1;
            self.goto(top, entry);
        }
        self.debug_run()
    }

    /// End the stopped invocation without running the rest of it: its frames unwind as an
    /// uncaught error would unwind them and the caller's Err state comes back.
    pub fn debug_abandon(&mut self) {
        let Some(debugger) = self.debugger.as_mut() else {
            return;
        };
        if debugger.in_host {
            return;
        }
        let Some(invocation) = debugger.invocation.take() else {
            return;
        };
        debugger.current = None;
        debugger.error = None;
        debugger.skip = None;
        debugger.stop_watch = None;
        self.finish_debug_invocation(invocation);
    }

    /// The stopped frames, top first.
    pub fn debug_frames(&self) -> Vec<DebugFrame> {
        let Some(current) = self.debugger.as_ref().and_then(|debugger| debugger.current) else {
            return Vec::new();
        };
        (current.base..self.frames.len())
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
                    pause: current.stop.pause,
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

    /// A module-level variable or Static of linked unit `unit`, while stopped or while no VBA
    /// runs.
    pub fn debug_global(&self, unit: usize, global: usize) -> Option<&Variant> {
        if self.debug_stopped().is_none() && !self.frames.is_empty() {
            return None;
        }
        self.exec.programs.get(unit)?.globals.get(global)
    }

    /// The class name `TypeName` gives the object `value` holds (`None` for Nothing or no
    /// object), for the class part of a `Collection/Collection` type in the Locals window.
    /// Runs no VBA.
    pub fn debug_object_type_name(&self, value: &Variant) -> Option<String> {
        let object = value.as_object_ref()?;
        if object.is_nothing_placeholder() {
            return None;
        }
        let name = self.local_object_type_name(&object);
        if name.is_some() || object.is_project_instance() {
            return name;
        }
        calcvba_hal::host_objects::type_name(self.exec.host, &object)
            .ok()
            .flatten()
    }

    fn set_debug_mode(&mut self, step: DebugStep) {
        let Some(debugger) = self.debugger.as_mut() else {
            return;
        };
        let base = debugger.base();
        let frames = &self.frames;
        let live = |end: usize| {
            frames[base.min(end)..end]
                .iter()
                .map(|frame| frame.activation)
                .collect::<Vec<_>>()
        };
        debugger.mode = match step {
            DebugStep::Continue => Mode::Run,
            DebugStep::Into => Mode::Into,
            DebugStep::Over => Mode::Watch(live(frames.len())),
            DebugStep::Out => Mode::Watch(live(frames.len().saturating_sub(1))),
        };
        debugger.reason = None;
    }

    fn take_stop(&mut self, base: usize) -> DebugStop {
        let frame = &self.frames[self.frames.len() - 1];
        let at = CodeLocation {
            unit: frame.prog,
            func: frame.func,
            block: frame.block,
        };
        let debugger = self.debugger.as_mut().expect("a stop has a debugger");
        debugger.next_pause += 1;
        let stop = DebugStop {
            reason: debugger.reason.take().unwrap_or(StopReason::Step),
            at,
            pause: debugger.next_pause,
        };
        debugger.current = Some(Current { stop, base });
        stop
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
            return Ok(DebugOutcome::Stopped(self.take_stop(base)));
        }
        let debugger = self.debugger.as_mut().expect("the invocation's debugger");
        let invocation = debugger
            .invocation
            .take()
            .expect("the invocation outlives its run");
        debugger.current = None;
        debugger.error = None;
        debugger.skip = None;
        debugger.fault_leaving = false;
        debugger.stop_watch = None;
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
        self.truncate_frames(invocation.base);
        self.prune_param_array_aliases_from_depth(invocation.base);
        self.maybe_drain();
    }

    /// Note that an `End` ended the run at the outermost dispatch loop.
    pub(crate) fn debug_note_end(&mut self) {
        if let Some(debugger) = self.debugger.as_mut() {
            debugger.ended = true;
        }
    }

    /// Note that a `Class_Terminate` a drain ran ended the run (it returned
    /// [`Vm3Error::Halted`]).
    pub(crate) fn debug_note_drain_end(&mut self) {
        if let Some(debugger) = self.debugger.as_mut() {
            debugger.drain_ended = true;
        }
    }

    /// Whether the run ended inside a drained `Class_Terminate` and has not stopped yet.
    pub(crate) fn debug_drain_ended(&self) -> bool {
        self.debugger
            .as_ref()
            .is_some_and(|debugger| debugger.drain_ended)
    }

    /// `Err(Halted)` when the run ended inside a drained `Class_Terminate`: called after each
    /// drain where VBA code would otherwise go on running (cvr1 finding 4).
    pub(crate) fn debug_end_after_drain(&mut self) -> Result<(), Vm3Error> {
        let ended = self
            .debugger
            .as_mut()
            .is_some_and(|debugger| std::mem::take(&mut debugger.drain_ended));
        if ended { Err(Vm3Error::Halted) } else { Ok(()) }
    }

    /// Handle a stop the dispatch loop decided on (its frame state already saved). With a
    /// host, the host runs here and says how to continue; without one, `None`: the
    /// invocation's loop returns [`Vm3Error::DebugBreak`].
    pub(crate) fn debug_stop_in_place(&mut self) -> Option<DebugResume> {
        let debugger = self.debugger.as_mut()?;
        let mut host = debugger.host.take()?;
        debugger.in_host = true;
        let base = debugger.base();
        let stop = self.take_stop(base);
        let resume = host.stopped(self, stop);
        let debugger = self.debugger.as_mut().expect("the host's debugger");
        debugger.in_host = false;
        debugger.current = None;
        debugger.stop_watch = None;
        if resume == DebugResume::Terminate {
            debugger.error = None;
        }
        if debugger.host.is_none() {
            debugger.host = Some(host);
        }
        match resume {
            DebugResume::Step(step) => self.set_debug_mode(step),
            DebugResume::Terminate => {
                debugger.terminated = true;
                debugger.mode = Mode::Run;
            }
        }
        Some(resume)
    }

    /// Whether the statement entry `block` of the top frame is a stop. Called at every
    /// `StmtBoundary` while a debugger is attached, with the top frame's position saved.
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
        // A statement entry starts afresh: no fault is on its way out of a nested loop, and a
        // pending pause is taken at statement entries.
        debugger.fault_leaving = false;
        debugger.back_edge_armed = false;
        let watch_hit = debugger.watch_hit.take();
        if !debugger.may_stop_at_depth(run_depth) {
            return false;
        }
        let base = debugger.base();
        let location = CodeLocation {
            unit,
            func,
            block: BlockId(block),
        };
        if debugger.skip.take() == Some((activation, location)) {
            return false;
        }
        let site = debugger.site(location);
        if site == Site::None {
            return false;
        }
        let mut reason = if site == Site::Stop {
            Some(StopReason::StopStatement)
        } else if site == Site::Assert {
            Some(StopReason::Assert)
        } else if debugger.breakpoints.contains(&location) {
            Some(StopReason::Breakpoint)
        } else if watch_hit.is_some() {
            debugger.stop_watch = watch_hit;
            Some(StopReason::Watch)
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
        if reason.is_none() && self.debug_take_pause() {
            reason = Some(StopReason::Pause);
        }
        if let Some(debugger) = self.debugger.as_mut() {
            debugger.reason = reason;
        }
        reason.is_some()
    }

    /// Take a pause request: with a host, its [`DebugHost::attention`] says whether to stop.
    fn debug_take_pause(&mut self) -> bool {
        let Some(debugger) = self.debugger.as_mut() else {
            return false;
        };
        if !debugger.pause.swap(false, Ordering::AcqRel) {
            return false;
        }
        match debugger.host.take() {
            Some(mut host) => {
                debugger.in_host = true;
                let pause = host.attention(self);
                let debugger = self.debugger.as_mut().expect("the host's debugger");
                debugger.in_host = false;
                if debugger.host.is_none() {
                    debugger.host = Some(host);
                }
                pause
            }
            None => true,
        }
    }

    /// Whether a pause (or a host's attention) has been requested.
    pub(crate) fn debug_pause_requested(&self) -> bool {
        self.debugger
            .as_ref()
            .is_some_and(|debugger| debugger.pause.load(Ordering::Relaxed))
    }

    /// Whether to stop at a loop's back edge into `block`, the top frame's state saved there:
    /// only for a pause, which a loop with no statement in its body would otherwise never reach
    /// (cvr1 finding 6). The stop is in the loop's statement, at a block that need not start
    /// one. A pause is left to statement entries while the loop runs any: the first back edge
    /// that sees it only arms, and a statement entry disarms.
    pub(crate) fn debug_pause_at_back_edge(
        &mut self,
        unit: usize,
        func: FuncId,
        block: usize,
    ) -> bool {
        let run_depth = self.run_depth;
        let location = CodeLocation {
            unit,
            func,
            block: BlockId(block),
        };
        let Some(debugger) = self.debugger.as_mut() else {
            return false;
        };
        if !debugger.may_stop_at_depth(run_depth)
            || debugger.site(location) != Site::None
            || !std::mem::replace(&mut debugger.back_edge_armed, true)
        {
            return false;
        }
        debugger.back_edge_armed = false;
        let pause = self.debug_take_pause();
        if let Some(debugger) = self.debugger.as_mut() {
            debugger.reason = pause.then_some(StopReason::Pause);
        }
        pause
    }

    /// Whether an active error handler in the top frame or a caller catches a fault raised now:
    /// one whose error mode is set and that is not already handling an error.
    fn fault_is_handled(&self) -> bool {
        let catches = |mode: ErrorMode, handling: bool| mode != ErrorMode::None && !handling;
        let engine = &self.exec.err_engine;
        catches(engine.error_mode, engine.active_error.is_some())
            || self.frames[1..]
                .iter()
                .any(|callee| catches(callee.saved_error_mode, callee.saved_active_error.is_some()))
    }

    /// Record that a fault leaves a nested dispatch loop for the loop's caller.
    pub(crate) fn debug_fault_leaves_loop(&mut self) {
        if let Some(debugger) = self.debugger.as_mut() {
            debugger.fault_leaving = true;
        }
    }

    /// Look at a fault about to route in the top frame (whose block is the one that faulted).
    /// `propagated`: the fault unwound from a callee to this frame's call. Stops when the
    /// [`ErrorTrapping`] option says so, and says how routing goes on.
    pub(crate) fn debug_fault(
        &mut self,
        fault: Fault,
        propagated: bool,
    ) -> Result<FaultRoute, Vm3Error> {
        let top = self.frames.len() - 1;
        let run_depth = self.run_depth;
        let frame = &self.frames[top];
        let location = CodeLocation {
            unit: frame.prog,
            func: frame.func,
            block: frame.block,
        };
        let Some(debugger) = self.debugger.as_mut() else {
            return Ok(FaultRoute::Deliver(fault));
        };
        let propagated = propagated || std::mem::take(&mut debugger.fault_leaving);
        let trapping = debugger.trapping;
        if trapping == ErrorTrapping::Off || !debugger.may_stop_at_depth(run_depth) {
            return Ok(FaultRoute::Deliver(fault));
        }
        let Some(statement) = debugger.statement_entry(location) else {
            return Ok(FaultRoute::Deliver(fault));
        };
        let debugger = self.debugger.as_ref().expect("checked above");
        let in_class = debugger.class_module(location.unit, location.func);
        let class_caller_only = in_class
            && self.frames[..top]
                .iter()
                .all(|frame| debugger.class_module(frame.prog, frame.func));
        let handled = self.fault_is_handled();
        let stop = match trapping {
            ErrorTrapping::Off => false,
            ErrorTrapping::BreakOnAllErrors => !propagated,
            ErrorTrapping::BreakInClassModule => !propagated && !handled,
            // A class module's error unwinds to the line that invoked the class's procedure;
            // with no caller outside class modules it stops where it was raised.
            ErrorTrapping::BreakOnUnhandledErrors => {
                !handled && (!in_class || (class_caller_only && !propagated))
            }
        };
        if !stop {
            return Ok(FaultRoute::Deliver(fault));
        }
        // The VBE shows the error in `Err` at the stop (Q5d) without routing it anywhere.
        self.cur = location.unit;
        self.exec
            .err_engine
            .raise(fault.clone(), self.cur_program().unit_name.clone());
        self.exec.err_engine.pending_fault = None;
        let debugger = self.debugger.as_mut().expect("checked above");
        debugger.reason = Some(StopReason::Error);
        debugger.error = Some(ErrorStop { fault, statement });
        match self.debug_stop_in_place() {
            None => Err(Vm3Error::DebugBreak),
            Some(DebugResume::Terminate) => Err(Vm3Error::Halted),
            Some(DebugResume::Step(_)) => {
                let debugger = self.debugger.as_mut().expect("checked above");
                let error = debugger.error.take().expect("the stop's error");
                Ok(FaultRoute::Rerun(self.continue_after_error(error)))
            }
        }
    }

    /// How a run resumed from an error stop goes on: it runs the statement that raised the
    /// error again (without stopping at its entry), whether or not a handler would catch it
    /// (Q5c: the handler does not run).
    fn continue_after_error(&mut self, error: ErrorStop) -> BlockId {
        let frame = &self.frames[self.frames.len() - 1];
        let at = CodeLocation {
            unit: frame.prog,
            func: frame.func,
            block: error.statement,
        };
        let activation = frame.activation;
        if let Some(debugger) = self.debugger.as_mut() {
            debugger.skip = Some((activation, at));
        }
        error.statement
    }

    /// Run debugger input compiled in a stopped frame's scope (`calcvba_bind::frame_code`)
    /// against that frame, on this thread, as a separate activation: its variables are the
    /// frame's, its Err mode starts clear and the frame's comes back afterwards, and no stop
    /// happens while it runs. A watch gives its value. The stop and its frames stay as they
    /// were; what the input assigned stays assigned, and an error it raised stays in `Err`.
    ///
    /// Input that runs `End` ends the run, as the VBE's Immediate window does (RUN-ON-WINDOWS
    /// Q7b): [`Vm3Error::Halted`]. A stopped [`Vm3::debug_call`] invocation is over then and
    /// [`Vm3::debug_take_terminated`] says so; an in-place [`DebugHost`] answers its stop with
    /// [`DebugResume::Terminate`].
    pub fn debug_execute(
        &mut self,
        frame: &DebugFrame,
        code: FrameCode,
    ) -> Result<Option<Variant>, Vm3Error> {
        self.execute_in_frame(frame, code, None)
    }

    /// What debugger input for unit `unit` compiles against: `program`, the unit's own program,
    /// with the import and library interface tables the unit runs with now. At a stop nested
    /// in Immediate lines (RUN-ON-WINDOWS Q7c) those are the lines', which can name procedures
    /// of other projects and library members the project does not use; input compiled against
    /// them numbers what only it uses after those, so [`Vm3::debug_execute`] runs it there.
    /// Compiled against `program` alone, its first new member took the place one of the lines'
    /// has, and it was refused (cvr1 12:19 finding 8). Input that outlives the stop (a break
    /// watch) compiles against `program`.
    pub fn debug_input_base<'p>(
        &self,
        unit: usize,
        program: &'p CalcProgram,
    ) -> std::borrow::Cow<'p, CalcProgram> {
        use std::borrow::Cow;
        let Some(running) = self.exec.programs.get(unit).map(|linked| linked.program) else {
            return Cow::Borrowed(program);
        };
        let same =
            running.imports == program.imports && running.com_interfaces == program.com_interfaces;
        let extends = running.imports.starts_with(&program.imports)
            && extends_interfaces(&running.com_interfaces, &program.com_interfaces);
        if same || !extends {
            return Cow::Borrowed(program);
        }
        let mut base = program.clone();
        base.imports = running.imports.clone();
        base.com_interfaces = running.com_interfaces.clone();
        Cow::Owned(base)
    }

    /// [`Vm3::debug_execute`] for an Immediate line that may break (RUN-ON-WINDOWS Q7c): a
    /// breakpoint, `Stop` or error stop in a procedure the input calls stops there, nested in
    /// the current stop, and `host` handles it as a front end does. Its stack shows the input's
    /// own frame, whose function is not in the unit's source map, between the procedure and the
    /// stopped frame. When the input finishes, the current stop is as it was.
    pub fn debug_execute_nested(
        &mut self,
        frame: &DebugFrame,
        code: FrameCode,
        host: Box<dyn DebugHost<'h> + 'h>,
    ) -> Result<Option<Variant>, Vm3Error> {
        self.execute_in_frame(frame, code, Some(host))
    }

    fn execute_in_frame(
        &mut self,
        frame: &DebugFrame,
        code: FrameCode,
        nested: Option<Box<dyn DebugHost<'h> + 'h>>,
    ) -> Result<Option<Variant>, Vm3Error> {
        if !self.live_frame(frame) {
            return Err(malformed("not a frame of the current stop"));
        }
        self.check_frame_code(frame.at.unit, frame.at.func, &code)?;
        let code = self.fit_frame_code(frame.at.unit, code)?;
        self.run_input(Some(frame.index), frame.at.unit, code, nested)
    }

    /// Run a watch compiled in procedure `func` of unit `unit` that names none of the
    /// procedure's variables: the Watch dialog's Module context (RUN-ON-WINDOWS Q7f). It runs
    /// as [`Vm3::debug_execute`] input does, at a stop in any procedure or while no VBA runs.
    pub fn debug_execute_in_module(
        &mut self,
        unit: usize,
        func: FuncId,
        mut code: FrameCode,
    ) -> Result<Option<Variant>, Vm3Error> {
        let debugger = self
            .debugger
            .as_ref()
            .ok_or_else(|| malformed("debugging is not enabled"))?;
        let idle = self.frames.is_empty() && debugger.invocation.is_none() && !debugger.in_host;
        if debugger.current.is_none() && !idle {
            return Err(malformed("VBA is running: a watch is evaluated at a stop"));
        }
        self.check_frame_code(unit, func, &code)?;
        code.aliases.clear();
        let code = self.fit_frame_code(unit, code)?;
        self.run_input(None, unit, code, None)
    }

    /// Run input `code` (checked and fitted) in unit `unit` at the current stop, over frame
    /// `paused`'s variables. Input that runs `End` ends a stopped [`Vm3::debug_call`].
    fn run_input(
        &mut self,
        paused: Option<usize>,
        unit: usize,
        code: FrameCode,
        nested: Option<Box<dyn DebugHost<'h> + 'h>>,
    ) -> Result<Option<Variant>, Vm3Error> {
        let FrameCode {
            program,
            func,
            entry,
            aliases,
            value,
        } = code;
        let program = Box::new(program);
        // SAFETY: `program` is heap-allocated and outlives every use of the reference:
        // `run_in_frame` points the unit back at its own program before returning, and nothing
        // keeps the reference (see `run_in_frame`).
        let swapped: &'h CalcProgram = unsafe { &*std::ptr::from_ref::<CalcProgram>(&*program) };
        let outcome =
            self.run_in_frame(paused, unit, swapped, func, entry, &aliases, value, nested);
        drop(program);
        if matches!(outcome, Err(Vm3Error::Halted))
            && let Some(debugger) = self.debugger.as_mut()
            && !debugger.in_host
            && debugger.invocation.is_some()
        {
            self.debug_abandon();
            if let Some(debugger) = self.debugger.as_mut() {
                debugger.terminated = true;
            }
        }
        outcome
    }

    /// Run debugger input compiled for no procedure
    /// (`calcvba_bind::frame_code::compile_in_project`) in unit `unit` while no VBA runs on
    /// this VM: the VBE's Immediate window and Watches in design mode (RUN-ON-WINDOWS Q7,
    /// Q7f). A watch gives its value; what the input assigns, module-level and Static state
    /// included, stays assigned, as after any call. With `host`, a breakpoint, `Stop` or error
    /// stop in a procedure the input calls stops there (the VBE ran Q2c's `Recurse 2` from the
    /// Immediate window this way) and `host` handles it; the stack shows the input's own frame,
    /// whose function is not in the unit's source map, below the procedure. Without a host
    /// nothing stops. Interactive input can run until the user breaks or resets it.
    /// Input that runs `End` gives [`Vm3Error::Halted`].
    pub fn debug_execute_idle(
        &mut self,
        unit: usize,
        code: FrameCode,
        host: Option<Box<dyn DebugHost<'h> + 'h>>,
    ) -> Result<Option<Variant>, Vm3Error> {
        let debugger = self
            .debugger
            .as_ref()
            .ok_or_else(|| malformed("debugging is not enabled"))?;
        if !self.frames.is_empty()
            || debugger.invocation.is_some()
            || debugger.in_host
            || debugger.current.is_some()
        {
            return Err(malformed("VBA is running: input runs in a stopped frame"));
        }
        let count = self
            .exec
            .programs
            .get(unit)
            .ok_or_else(|| malformed("unit out of range"))?
            .program
            .funcs
            .len();
        if code.func.0 != count
            || code.program.funcs.len() != count + 1
            || !code.aliases.is_empty()
            || code.program.funcs[count].blocks.len() <= code.entry.0
        {
            return Err(malformed("the input was not compiled for this program"));
        }
        let FrameCode {
            program,
            func,
            entry,
            aliases: _,
            value,
        } = code;
        let terminated = debugger.terminated;
        let program = Box::new(program);
        // SAFETY: as in `run_input`.
        let swapped: &'h CalcProgram = unsafe { &*std::ptr::from_ref::<CalcProgram>(&*program) };
        if host.is_some()
            && let Some(debugger) = self.debugger.as_mut()
        {
            debugger.idle_input_budget = self.exec.steps.limit();
            self.exec.steps = calcvba_rt_abi::StepBudget::new(None);
        }
        let outcome = self.run_in_frame(None, unit, swapped, func, entry, &[], value, host);
        drop(program);
        // A Reset at a stop in it ended the input only: no host call is there to report to.
        if let Some(debugger) = self.debugger.as_mut() {
            debugger.terminated = terminated;
            if let Some(steps) = debugger.idle_input_budget.take() {
                self.exec.steps = calcvba_rt_abi::StepBudget::new(Some(steps));
            }
        }
        outcome
    }

    /// Whether `code` was compiled for procedure `func` of unit `unit`'s program. While
    /// Immediate lines run at a stop, the unit runs that program with their functions
    /// appended ([`Vm3::fit_frame_code`]).
    fn check_frame_code(
        &self,
        unit: usize,
        func: FuncId,
        code: &FrameCode,
    ) -> Result<(), Vm3Error> {
        let linked = self
            .exec
            .programs
            .get(unit)
            .ok_or_else(|| malformed("unit out of range"))?
            .program;
        let count = code.program.funcs.len().saturating_sub(1);
        let running = self
            .debugger
            .as_ref()
            .is_some_and(|debugger| debugger.immediate > 0);
        if code.func.0 != count
            || code.program.funcs.is_empty()
            || !(linked.funcs.len() == count || running && linked.funcs.len() > count)
        {
            return Err(malformed(
                "the frame code was not compiled for this program",
            ));
        }
        if code.program.funcs[count].blocks.len() <= code.entry.0 {
            return Err(malformed("the frame code's entry is out of range"));
        }
        let locals = linked
            .funcs
            .get(func.0)
            .ok_or_else(|| malformed("function index out of range"))?
            .locals
            .len();
        if code.aliases.iter().any(|&(_, local)| local >= locals) {
            return Err(malformed(
                "the frame code names a local the procedure does not have",
            ));
        }
        Ok(())
    }

    /// `code` (checked) as unit `unit` runs it now: at a break nested in Immediate lines that
    /// run there (RUN-ON-WINDOWS Q7c), its function goes after theirs.
    fn fit_frame_code(&self, unit: usize, mut code: FrameCode) -> Result<FrameCode, Vm3Error> {
        let linked = self.exec.programs[unit].program;
        let count = code.func.0;
        if linked.funcs.len() == count {
            return Ok(code);
        }
        let mut program = std::mem::take(&mut code.program);
        let input = program
            .funcs
            .pop()
            .expect("checked: the frame code has its function");
        // Imports the input's compilation added, or the running lines', are kept.
        let imports = if program.imports.starts_with(&linked.imports) {
            program.imports.clone()
        } else if linked.imports.starts_with(&program.imports) {
            linked.imports.clone()
        } else {
            return Err(malformed(
                "the input uses another library member than the Immediate line it is nested in",
            ));
        };
        // So are the library interfaces and members either one calls and the project does not.
        let interfaces = if extends_interfaces(&program.com_interfaces, &linked.com_interfaces) {
            program.com_interfaces.clone()
        } else if extends_interfaces(&linked.com_interfaces, &program.com_interfaces) {
            linked.com_interfaces.clone()
        } else {
            return Err(malformed(
                "the input uses another library member than the Immediate line it is nested in",
            ));
        };
        let mut own = linked.clone();
        let running = own.funcs.split_off(count);
        own.imports = imports.clone();
        program.imports = imports;
        own.com_interfaces = interfaces.clone();
        program.com_interfaces = interfaces;
        if program != own {
            return Err(malformed(
                "the frame code was not compiled for this program",
            ));
        }
        program.funcs.extend(running);
        program.funcs.push(input);
        code.func = FuncId(program.funcs.len() - 1);
        code.program = program;
        Ok(code)
    }

    /// Run `func` of `program` (unit `unit`'s program with that function appended) with its
    /// variables aliased to frame `paused`'s (with no frame: on an empty stack), from block
    /// `entry`. The unit runs `program` only
    /// meanwhile: compiled bytecode is owned and the appended function's entry is removed
    /// afterwards, typed entries are off while debugging, and class descriptors were built at
    /// link time, so no reference to `program` outlives the call.
    #[expect(
        clippy::too_many_arguments,
        reason = "the parts of a FrameCode, borrowed"
    )]
    fn run_in_frame(
        &mut self,
        paused: Option<usize>,
        unit: usize,
        program: &'h CalcProgram,
        func: FuncId,
        entry: BlockId,
        aliases: &[(usize, usize)],
        value: Option<usize>,
        nested: Option<Box<dyn DebugHost<'h> + 'h>>,
    ) -> Result<Option<Variant>, Vm3Error> {
        let watch_budget = if nested.is_none() && self.exec.steps.limit().is_none() {
            self.debugger
                .as_ref()
                .and_then(|debugger| debugger.idle_input_budget)
        } else {
            None
        };
        if let Some(steps) = watch_budget {
            self.exec.steps = calcvba_rt_abi::StepBudget::new(Some(steps));
        }
        let original = self.exec.programs[unit].program;
        let count = original.funcs.len();
        self.exec.programs[unit].program = program;
        self.cache.compiled[unit].push(None);
        self.cache.typed_entries[unit].push(None);
        let breaks = nested.is_some();
        let saved = self.debugger.as_mut().map(|debugger| {
            let in_host = std::mem::replace(&mut debugger.in_host, nested.is_none());
            // A nested stop's host stands in for the current one, and the current stop comes
            // back afterwards as it was.
            let outer = breaks.then(|| SavedStop {
                host: std::mem::replace(&mut debugger.host, nested),
                mode: std::mem::replace(&mut debugger.mode, Mode::Run),
                current: debugger.current,
                reason: debugger.reason.take(),
                error: debugger.error.take(),
                skip: debugger.skip.take(),
                stop_watch: debugger.stop_watch.take(),
                watch_hit: debugger.watch_hit.take(),
            });
            debugger.immediate += usize::from(breaks);
            (in_host, outer)
        });
        // A panic is held until the VM is as it was: the caller frees `program` and the nested
        // host's session while it unwinds, and a host may catch the panic and use the VM again.
        let depth = self.frames.len();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.run_frame_code(paused, unit, aliases, func, entry, value)
        }));
        if outcome.is_err() {
            self.frames.truncate(depth);
        }
        if let (Some(debugger), Some((in_host, outer))) = (self.debugger.as_mut(), saved) {
            debugger.in_host = in_host;
            debugger.immediate -= usize::from(breaks);
            if let Some(outer) = outer {
                debugger.host = outer.host;
                debugger.mode = outer.mode;
                debugger.current = outer.current;
                debugger.reason = outer.reason;
                debugger.error = outer.error;
                debugger.skip = outer.skip;
                debugger.stop_watch = outer.stop_watch;
                debugger.watch_hit = outer.watch_hit;
            }
        }
        self.exec.programs[unit].program = original;
        self.cache.compiled[unit].truncate(count);
        self.cache.typed_entries[unit].truncate(count);
        if watch_budget.is_some() {
            self.exec.steps = calcvba_rt_abi::StepBudget::new(None);
        }
        outcome.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }

    fn run_frame_code(
        &mut self,
        paused: Option<usize>,
        unit: usize,
        aliases: &[(usize, usize)],
        func: FuncId,
        entry: BlockId,
        value: Option<usize>,
    ) -> Result<Option<Variant>, Vm3Error> {
        let base = self.frames.len();
        let mut input = self.new_frame_in(unit, func)?;
        if let Some(paused) = paused {
            let frame = &self.frames[paused];
            for &(local, target) in aliases {
                let loc = frame.alias_of(target).unwrap_or(Loc::Local(paused, target));
                input.set_alias(local, loc);
            }
        }
        let code = self.get_or_compile(unit, func);
        input.block = entry;
        input.pc = code.block_start_pc.get(entry.0).copied().unwrap_or(0) as usize;
        input.at_block_start = true;
        let saved = self.exec.err_engine.enter_activation();
        input.saved_error_mode = saved.error_mode;
        input.saved_active_error = saved.active_error;
        self.frames.push(input);
        if let Some(debugger) = self.debugger.as_mut() {
            debugger.ended = false;
        }
        let mut outcome = self.run_loop(base);
        // An `End` the input ran unwinds to here, or ends here when this is the outermost loop.
        if self
            .debugger
            .as_mut()
            .is_some_and(|debugger| std::mem::take(&mut debugger.ended))
        {
            outcome = Err(Vm3Error::Halted);
        }
        let value = match (&outcome, value) {
            (Ok(()), Some(local)) => Some(
                self.frames
                    .get(base)
                    .and_then(|input| input.local(local))
                    .and_then(Variant::as_safearray)
                    .and_then(|array| array.variant_element(0).ok())
                    .ok_or_else(|| malformed("the watch left no value"))?,
            ),
            _ => None,
        };
        self.exec.err_engine.restore(saved);
        self.truncate_frames(base);
        self.prune_param_array_aliases_from_depth(base);
        self.maybe_drain();
        outcome.map(|()| value)
    }

    /// Add a watch that breaks: `code` is the watch expression compiled for procedure `func`
    /// of unit `unit` (`calcvba_bind::frame_code`, `FrameInput::Watch`). After each statement
    /// it is evaluated in the newest activation of `func`, while `func` has one on the call
    /// stack, and execution stops at the next statement entry when `kind`'s condition holds.
    /// An evaluation that fails counts as no value. Returns the watch's id.
    pub fn add_break_watch(
        &mut self,
        unit: usize,
        func: FuncId,
        code: FrameCode,
        kind: WatchBreak,
    ) -> Result<u64, Vm3Error> {
        self.add_watch(unit, func, false, code, kind)
    }

    /// [`Vm3::add_break_watch`] with the Watch dialog's Module context (RUN-ON-WINDOWS Q7f):
    /// `code` is compiled in procedure `func` of the module and names none of its variables.
    /// It is evaluated after each statement of any procedure, without a frame's variables.
    pub fn add_module_break_watch(
        &mut self,
        unit: usize,
        func: FuncId,
        code: FrameCode,
        kind: WatchBreak,
    ) -> Result<u64, Vm3Error> {
        self.add_watch(unit, func, true, code, kind)
    }

    fn add_watch(
        &mut self,
        unit: usize,
        func: FuncId,
        module: bool,
        code: FrameCode,
        kind: WatchBreak,
    ) -> Result<u64, Vm3Error> {
        if self.debugger.is_none() {
            return Err(malformed("debugging is not enabled"));
        }
        self.check_frame_code(unit, func, &code)?;
        let value = code
            .value
            .ok_or_else(|| malformed("the frame code is not a watch expression"))?;
        let mut code = code;
        if module {
            code.aliases.clear();
        }
        let program = Arc::new(std::mem::take(&mut code.program));
        let debugger = self.debugger.as_mut().expect("checked above");
        debugger.next_watch += 1;
        let id = debugger.next_watch;
        debugger.watches.push(BreakWatch {
            id,
            unit,
            func,
            module,
            kind,
            code,
            program,
            value,
            last: None,
        });
        Ok(id)
    }

    /// Whether break watch `id` is set: an edit removes the watches of the units it replaces.
    pub fn has_break_watch(&self, id: u64) -> bool {
        self.debugger
            .as_ref()
            .is_some_and(|debugger| debugger.watches.iter().any(|watch| watch.id == id))
    }

    /// Remove every break watch (a front end detaching takes its watches with it).
    pub fn clear_break_watches(&mut self) {
        if let Some(debugger) = self.debugger.as_mut() {
            debugger.watches.clear();
        }
    }

    pub fn remove_break_watch(&mut self, id: u64) -> bool {
        let Some(debugger) = self.debugger.as_mut() else {
            return false;
        };
        let before = debugger.watches.len();
        debugger.watches.retain(|watch| watch.id != id);
        debugger.watches.len() != before
    }

    /// The break watch the current stop is for.
    pub fn debug_triggered_watch(&self) -> Option<u64> {
        let debugger = self.debugger.as_ref()?;
        debugger.current?;
        debugger.stop_watch
    }

    /// Evaluate the break watches at a statement entry of the top frame (its position saved)
    /// where VBA can stop: before a procedure's first line its variables have no value yet, and
    /// a change seen at an entry with no line would show nowhere.
    /// `true` if any watch ran code, so the dispatch loop must reload its frame state.
    pub(crate) fn debug_watches(&mut self) -> bool {
        let run_depth = self.run_depth;
        let Some(debugger) = self.debugger.as_mut() else {
            return false;
        };
        debugger.watch_hit = None;
        // While an Immediate line runs, its unit links the line's copy of the program.
        if debugger.watches.is_empty()
            || debugger.immediate > 0
            || !debugger.may_stop_at_depth(run_depth)
        {
            return false;
        }
        let stops = self.frames.last().is_some_and(|frame| {
            debugger.site(CodeLocation {
                unit: frame.prog,
                func: frame.func,
                block: frame.block,
            }) != Site::None
        });
        if !stops {
            return false;
        }
        let mut ran = false;
        let mut hit = None;
        for index in 0..debugger.watches.len() {
            let debugger = self.debugger.as_ref().expect("checked above");
            let watch = &debugger.watches[index];
            let (unit, func) = (watch.unit, watch.func);
            let paused = if watch.module {
                self.frames.len().checked_sub(1)
            } else {
                self.frames
                    .iter()
                    .rposition(|frame| frame.prog == unit && frame.func == func)
            };
            let Some(paused) = paused else {
                self.debugger.as_mut().expect("checked above").watches[index].last = None;
                continue;
            };
            ran = true;
            // SAFETY: the watch's program stays in the debugger while it runs: watches
            // change only through the VM's API, which no VBA code reaches, and `run_in_frame`
            // keeps no reference afterwards.
            let program: &'h CalcProgram = unsafe { &*Arc::as_ptr(&watch.program) };
            let (appended, entry, aliases, value) = (
                watch.code.func,
                watch.code.entry,
                watch.code.aliases.clone(),
                watch.value,
            );
            let current = self
                .run_in_frame(
                    Some(paused),
                    unit,
                    program,
                    appended,
                    entry,
                    &aliases,
                    Some(value),
                    None,
                )
                .ok()
                .flatten();
            let host = self.exec.host;
            let watch = &mut self.debugger.as_mut().expect("checked above").watches[index];
            let holds = match (watch.kind, &current) {
                // The VBE breaks once when the value becomes true, not again while it stays so.
                (WatchBreak::WhenTrue, Some(current)) => {
                    is_true(current, host)
                        && !watch.last.as_ref().is_some_and(|last| is_true(last, host))
                }
                (WatchBreak::WhenChanged, Some(current)) => watch
                    .last
                    .as_ref()
                    .is_some_and(|last| !same_watch_value(last, current)),
                (_, None) => false,
            };
            watch.last = current;
            if holds && hit.is_none() {
                hit = Some(watch.id);
            }
        }
        self.debugger.as_mut().expect("checked above").watch_hit = hit;
        ran
    }
}

/// Break When Value Is True: true or any nonzero value, as `CBool` converts it; never for a
/// string.
fn is_true(value: &Variant, host: &dyn calcvba_hal::HostServices) -> bool {
    if value.vtype() == VarType::String {
        return false;
    }
    calcvba_lib::invoke_context_free(
        calcvba_bundle::native::NativeImplId::CBool,
        std::slice::from_ref(value),
        host,
    )
    .ok()
    .and_then(|value| value.as_bool())
    .unwrap_or(false)
}

/// Whether two evaluations of a watch gave the same value: UDT values element by element
/// (each evaluation reads a copy), anything else as `Variant` equality has it.
fn same_watch_value(a: &Variant, b: &Variant) -> bool {
    match (a.vba_record_layout(), b.vba_record_layout()) {
        (Some(left), Some(right)) => {
            left.fields().len() == right.fields().len()
                && (0..left.fields().len()).all(|index| {
                    match (
                        a.read_record_field_variant(index),
                        b.read_record_field_variant(index),
                    ) {
                        (Ok(x), Ok(y)) => same_watch_value(&x, &y),
                        _ => false,
                    }
                })
        }
        (None, None) => a == b,
        _ => false,
    }
}

impl<'h> Vm3<'h> {
    /// Continue with an edited program for linked unit `unit`: `program` and `map` are a
    /// debug compilation of the edited project. Applied when the edit changes procedure bodies
    /// and declares module variables and nothing else. A procedure with no activation runs its
    /// new code from its next call; one paused in a call goes on in its new code only when the
    /// edit just declares variables in it (RUN-ON-WINDOWS Q8e). Breakpoints in changed
    /// procedures are cleared (set them again from `map`). Returns the changed functions.
    /// Anything else gives [`EditError::NeedsReset`].
    ///
    /// The edit may call library or referenced-project members the program did not: compile it
    /// with `calcvba_bind::bind_program_with_source_map_keeping_imports` and the running
    /// program's imports, so the old imports keep their numbers and the new ones follow.
    pub fn debug_replace_program(
        &mut self,
        unit: usize,
        program: CalcProgram,
        map: &SourceMap,
    ) -> Result<Vec<FuncId>, EditError> {
        let mut changed = self.debug_replace_programs(vec![(unit, program, map)], None)?;
        Ok(changed.pop().unwrap_or_default())
    }

    /// [`Vm3::debug_replace_program`] for several units at once: every edit is checked before
    /// any is applied, so the run goes on with all of them or, on an error, with none (cvr1
    /// finding 6). Returns each unit's changed functions, in the order given.
    ///
    /// The stopped procedure itself may change, as the VBE allows (RUN-ON-WINDOWS Q8a-d, j):
    /// `stop_at` is the statement entry, in its new code, of the line the stop was on (the
    /// front end follows the line through the edit). The stop moves there and a resume runs
    /// that statement, edited or not. Its variables keep their values by name; a variable the
    /// edit declares starts Empty. Refused ([`EditError::NeedsReset`]) when the procedure has
    /// another activation, its parameters or a variable's type change, or the frame holds
    /// state the new code cannot take over: a `For`, `For Each` or `With` in progress, a
    /// `GoSub` return, an `On Error GoTo` handler or an error being handled.
    pub fn debug_replace_programs(
        &mut self,
        edits: Vec<(usize, CalcProgram, &SourceMap)>,
        stop_at: Option<BlockId>,
    ) -> Result<Vec<Vec<FuncId>>, EditError> {
        let Some(debugger) = self.debugger.as_ref() else {
            return Err(EditError::Malformed("debugging is not enabled".into()));
        };
        if debugger.immediate > 0 {
            return Err(EditError::NeedsReset(
                "an Immediate line is running: the stop is nested in it".into(),
            ));
        }
        let mut plans = Vec::with_capacity(edits.len());
        let mut remap = None;
        let mut callers = Vec::new();
        for (index, (unit, program, map)) in edits.iter().enumerate() {
            if edits[..index].iter().any(|(other, _, _)| other == unit) {
                return Err(EditError::Malformed(format!("unit {unit} is edited twice")));
            }
            let plan = self.edit_plan(*unit, program, map, stop_at)?;
            if plan.stopped.is_some() {
                remap = plan.stopped;
            }
            callers.extend(plan.callers);
            plans.push(plan.changed);
        }
        let mut all = Vec::with_capacity(edits.len());
        for ((unit, program, map), changed) in edits.into_iter().zip(plans) {
            let sites = unit_sites(&program, Some(map));
            let globals = (self.exec.programs[unit].program.globals != program.globals)
                .then(|| global_mapping(self.exec.programs[unit].program, &program))
                .flatten();
            self.swap_program(unit, Arc::new(program), &changed);
            if let Some(mapping) = globals {
                self.remap_globals(unit, &mapping);
            }
            let debugger = self.debugger.as_mut().expect("checked above");
            debugger.funcs[unit] = sites;
            debugger
                .breakpoints
                .retain(|at| at.unit != unit || !changed.contains(&at.func));
            // A watch's code holds a copy of the old program: add it again from the new one.
            debugger.watches.retain(|watch| watch.unit != unit);
            all.push(changed);
        }
        if let Some(remap) = remap {
            self.remap_stopped_frame(remap);
        }
        for caller in callers {
            self.remap_caller(caller);
        }
        Ok(all)
    }

    /// Move unit `unit`'s module variables and Statics to the places its new program gives them
    /// (`mapping`, from [`global_mapping`]), and every reference the run holds to them. A new
    /// one starts as a fresh link's does.
    fn remap_globals(&mut self, unit: usize, mapping: &[Option<usize>]) {
        let program = self.exec.programs[unit].program;
        let mut old: Vec<Option<Variant>> = std::mem::take(&mut self.exec.programs[unit].globals)
            .into_iter()
            .map(Some)
            .collect();
        let mut values = Vec::with_capacity(mapping.len());
        for (at, from) in mapping.iter().enumerate() {
            let global = &program.globals[at];
            // A new one starts as the program's initializer would have set it.
            values.push(match from.and_then(|index| old[index].take()) {
                Some(value) => value,
                None => crate::scalar_zero(&global.ty).unwrap_or_else(|| {
                    Self::initial_value_for_slot(program, &global.ty, global.array_element.as_ref())
                        .unwrap_or_else(|_| Variant::empty())
                }),
            });
        }
        self.exec.programs[unit].globals = values;
        self.fix_locs(|loc| match loc {
            Loc::Global(owner, index) if owner == unit => Loc::Global(
                owner,
                mapping
                    .iter()
                    .position(|from| *from == Some(index))
                    .unwrap_or(index),
            ),
            other => other,
        });
    }

    /// Move the stopped top frame onto its procedure's new code (checked by `edit_plan`).
    fn remap_stopped_frame(&mut self, remap: FrameRemap) {
        let top = self.frames.len() - 1;
        let temps = &remap.temps;
        let temp = |at: usize| temps.get(at).copied().flatten().map(|to| to.0);
        let frame = &mut self.frames[top];
        for locks in [&mut frame.ref_locks, &mut frame.loop_locks] {
            *locks = std::mem::take(locks)
                .into_iter()
                .filter_map(|(at, lock)| temp(at).map(|to| (to, lock)))
                .collect();
        }
        self.relocate_frame(top, &remap.locals, temps, remap.return_local, false);
        self.move_stop(remap.entry);
    }

    /// Move a frame paused in a call onto its procedure's new code (checked by `edit_plan`):
    /// the same place in the same statement, its temporaries, `GoSub` returns and error
    /// handling (which its callee holds for it) moved with the code.
    fn remap_caller(&mut self, remap: CallerRemap) {
        let index = remap.index;
        let (prog, func) = (self.frames[index].prog, self.frames[index].func);
        self.cache.compiled[prog][func.0] = Some(remap.code);
        let blocks = &remap.align.blocks;
        let block = |at: BlockId| blocks.get(at.0).copied().unwrap_or(at);
        let mode = |mode: ErrorMode| match mode {
            ErrorMode::Goto(handler) => ErrorMode::Goto(block(handler)),
            other => other,
        };
        if let Some(callee) = self.frames.get_mut(index + 1) {
            callee.saved_error_mode = mode(callee.saved_error_mode);
            if let Some(point) = callee.saved_active_error.as_mut() {
                point.resume = block(point.resume);
                point.resume_next = block(point.resume_next);
                point.handler = mode(point.handler);
            }
        }
        let temps = &remap.align.temps;
        let temp = |at: usize| temps.get(at).copied().flatten().map(|to| to.0);
        let frame = &mut self.frames[index];
        frame.block = block(frame.block);
        frame.pc = remap.pc;
        for at in &mut frame.gosub_stack {
            *at = block(*at);
        }
        for locks in [&mut frame.ref_locks, &mut frame.loop_locks] {
            *locks = std::mem::take(locks)
                .into_iter()
                .filter_map(|(at, lock)| temp(at).map(|to| (to, lock)))
                .collect();
        }
        self.relocate_frame(index, &remap.locals, temps, remap.return_local, true);
    }

    /// Move frame `index`'s variables to the places its procedure's new code gives them
    /// (`locals`: old index, new index), and every reference the run holds to them. A variable
    /// the edit declares starts as it would in a fresh frame (0 for a `Long`, `Nothing` for an
    /// object) and is not yet created for the Immediate window, but in a frame paused in a call
    /// (`created`), which has it at once (RUN-ON-WINDOWS J11). The compiler temporaries the
    /// frame keeps move as `temps` gives (each old one's new one); the others are dropped.
    fn relocate_frame(
        &mut self,
        index: usize,
        locals: &[(usize, usize)],
        temps: &[Option<calcvba_ir::TempId>],
        return_local: Option<calcvba_ir::LocalId>,
        created: bool,
    ) {
        let (prog, func) = (self.frames[index].prog, self.frames[index].func);
        self.ensure_compiled(prog, func);
        let code = self.get_or_compile(prog, func);
        let declared = &self.exec.programs[prog].program.funcs[func.0].locals;
        let frame = &mut self.frames[index];
        let mut slots = vec![Variant::empty(); code.num_slots];
        for (at, local) in declared.iter().enumerate() {
            if let Some(zero) = crate::scalar_zero(&local.ty) {
                slots[at] = zero;
            }
        }
        for init in &code.non_empty_locals {
            if let LocalSlotInit::Object(at) = *init {
                slots[at] = Variant::nothing();
            }
        }
        for &(old, new) in locals {
            slots[new] = std::mem::replace(&mut frame.slots[old], Variant::empty());
        }
        let moved_temp = |temp: usize| temps.get(temp).copied().flatten().map(|to| to.0);
        for (old, new) in temps.iter().enumerate() {
            if let (Some(new), Some(value)) = (new, frame.slots.get_mut(frame.num_locals + old)) {
                slots[code.num_locals + new.0] = std::mem::replace(value, Variant::empty());
            }
        }
        frame.temp_hwm = if temps.iter().any(Option::is_some) {
            code.num_slots
        } else {
            code.num_locals
        };
        frame.slots = slots;
        frame.num_locals = code.num_locals;
        frame.return_local = return_local;
        let activation = frame.activation;
        let moved = |local: usize| {
            locals
                .iter()
                .find(|&&(old, _)| old == local)
                .map_or(local, |&(_, new)| new)
        };
        let aliases = std::mem::take(&mut frame.aliases);
        frame.local_alias_mask = 0;
        for (local, loc) in aliases {
            frame.set_alias(moved(local), loc);
        }
        let fix = |loc: Loc| match loc {
            Loc::Local(owner, local) if owner == index => Loc::Local(owner, moved(local)),
            Loc::Temp(owner, temp) if owner == index => {
                Loc::Temp(owner, moved_temp(temp).unwrap_or(temp))
            }
            other => other,
        };
        self.fix_locs(fix);
        // Variables the edit declared in the stopped procedure stay not yet created, in this
        // edit and the next (Q8d); in a procedure paused in a call they exist (J11).
        let live: HashSet<u64> = self.frames.iter().map(|frame| frame.activation).collect();
        let debugger = self.debugger.as_mut().expect("an edit has a debugger");
        let carried = |list: &[(u64, usize)]| -> Vec<usize> {
            list.iter()
                .filter(|(owner, _)| *owner == activation)
                .filter_map(|&(_, old)| {
                    locals
                        .iter()
                        .find(|&&(from, _)| from == old)
                        .map(|&(_, new)| new)
                })
                .collect()
        };
        let mut uncreated = carried(&debugger.uncreated);
        let mut added = carried(&debugger.added);
        let declared =
            (0..code.num_locals).filter(|local| !locals.iter().any(|&(_, new)| new == *local));
        if created {
            added.extend(declared);
        } else {
            uncreated.extend(declared);
        }
        for list in [&mut debugger.uncreated, &mut debugger.added] {
            list.retain(|(owner, _)| live.contains(owner) && *owner != activation);
        }
        debugger
            .uncreated
            .extend(uncreated.into_iter().map(|local| (activation, local)));
        debugger
            .added
            .extend(added.into_iter().map(|local| (activation, local)));
    }

    /// Rewrite every storage location the run holds outside frame slots with `fix`: ByRef
    /// aliases, call result targets, `For Each` state, ParamArray aliases, `As New` bindings.
    fn fix_locs(&mut self, fix: impl Fn(Loc) -> Loc) {
        for frame in &mut self.frames {
            for (_, loc) in &mut frame.aliases {
                *loc = fix(*loc);
            }
            if let Some(dst) = frame.dst.as_mut() {
                *dst = fix(*dst);
            }
        }
        self.for_each = std::mem::take(&mut self.for_each)
            .into_iter()
            .map(|(loc, mut state)| {
                state.array_source = state.array_source.map(&fix);
                (fix(loc), state)
            })
            .collect();
        self.param_array_aliases = std::mem::take(&mut self.param_array_aliases)
            .into_iter()
            .map(|(loc, aliases)| {
                (
                    fix(loc),
                    aliases.into_iter().map(|alias| alias.map(&fix)).collect(),
                )
            })
            .collect();
        self.as_new_slots = std::mem::take(&mut self.as_new_slots)
            .into_iter()
            .map(|(loc, binding)| (fix(loc), binding))
            .collect();
    }

    /// Move the stop to the statement entry `entry` of the stopped procedure: a resume runs
    /// that statement first, without stopping there again. At an error stop the error is no
    /// longer run again.
    fn move_stop(&mut self, entry: BlockId) {
        let top = self.frames.len() - 1;
        self.goto(top, entry);
        let frame = &self.frames[top];
        let at = CodeLocation {
            unit: frame.prog,
            func: frame.func,
            block: entry,
        };
        let activation = frame.activation;
        let debugger = self.debugger.as_mut().expect("a stop has a debugger");
        if let Some(current) = debugger.current.as_mut() {
            current.stop.at = at;
        }
        if let Some(error) = debugger.error.as_mut() {
            error.statement = entry;
        }
        debugger.skip = Some((activation, at));
    }

    /// The VBE's Set Next Statement: the stopped procedure goes on at the statement entry
    /// `at`, which the next step or continue runs (again, if it had run), as a `GoTo` there
    /// would. `false`, and the stop unchanged, when `at` is not a statement entry of the
    /// procedure the stop is in (the VBE: "Set Next Statement can only apply to executable
    /// lines within current procedure.").
    pub fn debug_set_next(&mut self, at: CodeLocation) -> bool {
        let Some(debugger) = self.debugger.as_ref() else {
            return false;
        };
        let (Some(_), Some(frame)) = (debugger.current, self.frames.last()) else {
            return false;
        };
        if frame.prog != at.unit
            || frame.func != at.func
            || !matches!(debugger.site(at), Site::Statement | Site::Stop)
        {
            return false;
        }
        self.move_stop(at.block);
        true
    }

    /// Whether the run can go on with `program` for unit `unit`: the functions it changes,
    /// and how the stopped frame moves when its procedure is one of them.
    fn edit_plan(
        &self,
        unit: usize,
        program: &CalcProgram,
        map: &SourceMap,
        stop_at: Option<BlockId>,
    ) -> Result<EditPlan, EditError> {
        if !map.describes(program) {
            return Err(EditError::Malformed(
                "the source map belongs to another compilation".into(),
            ));
        }
        let old = self
            .exec
            .programs
            .get(unit)
            .ok_or_else(|| EditError::Malformed("unit out of range".into()))?
            .program;
        if program.funcs.len() != old.funcs.len() {
            return Err(EditError::NeedsReset(
                "procedures were added or removed".into(),
            ));
        }
        if let Some(what) = changed_table(old, program) {
            return Err(EditError::NeedsReset(format!("the edit changes {what}")));
        }
        if let Some(import) = program.imports[old.imports.len()..].iter().find(|import| {
            !import.unit.eq_ignore_ascii_case("VBA")
                && self.program_index_by_unit(&import.unit).is_none()
        }) {
            return Err(EditError::Malformed(format!(
                "unresolved reference to unit '{}'",
                import.unit
            )));
        }
        let changed: Vec<FuncId> = (0..old.funcs.len())
            .filter(|&index| old.funcs[index] != program.funcs[index])
            .map(FuncId)
            .collect();
        let top = self.frames.len().checked_sub(1);
        let mut stopped = None;
        let mut callers = Vec::new();
        for (index, frame) in self.frames.iter().enumerate() {
            if frame.prog != unit || !changed.contains(&frame.func) {
                continue;
            }
            let name = &old.funcs[frame.func.0].name;
            let stopped_top = Some(index) == top
                && self
                    .debugger
                    .as_ref()
                    .is_some_and(|debugger| debugger.current.is_some());
            if let Some(entry) = stop_at.filter(|_| stopped_top) {
                stopped = Some(self.frame_remap(index, old, program, map, entry)?);
                continue;
            }
            match self.caller_remap(index, old, program) {
                Some(remap) if Some(index) != top => callers.push(remap),
                _ => {
                    return Err(EditError::NeedsReset(format!(
                        "{name} has an activation on the call stack"
                    )));
                }
            }
        }
        Ok(EditPlan {
            changed,
            stopped,
            callers,
        })
    }

    /// How frame `index`, paused in a call, goes on in its procedure's new code `program`:
    /// only when the edit declares variables and changes nothing else (RUN-ON-WINDOWS Q8e),
    /// and the frame goes on in the dispatch loop that runs its callee.
    fn caller_remap(
        &self,
        index: usize,
        old: &CalcProgram,
        program: &CalcProgram,
    ) -> Option<CallerRemap> {
        let frame = &self.frames[index];
        let loops = &self.debugger.as_ref()?.loop_bases;
        if loops.len() != self.run_depth || loops.contains(&(index + 1)) {
            return None;
        }
        let (before, after) = (&old.funcs[frame.func.0], &program.funcs[frame.func.0]);
        let locals = variable_pairs(before, after).ok()?;
        let align = calcvba_ir::align::added_variables(before, after, &locals)?;
        let old_code = self.cache.compiled[frame.prog][frame.func.0].clone()?;
        let code = Rc::new(CompiledFunc::compile(program, after));
        let block = *align.blocks.get(frame.block.0)?;
        let span = |code: &CompiledFunc, block: BlockId| {
            let start = *code.block_start_pc.get(block.0)? as usize;
            let end = code
                .block_start_pc
                .get(block.0 + 1)
                .map_or(code.ops.len(), |&pc| pc as usize);
            Some(start..end)
        };
        let (from, to) = (span(&old_code, frame.block)?, span(&code, block)?);
        // The same statement compiles to the same operations, whose operands moved.
        let same_ops = from.len() == to.len()
            && old_code.ops[from.clone()]
                .iter()
                .zip(&code.ops[to.clone()])
                .all(|(a, b)| std::mem::discriminant(a) == std::mem::discriminant(b));
        if !same_ops || frame.pc < from.start || frame.pc > from.end {
            return None;
        }
        let pc = to.start + (frame.pc - from.start);
        Some(CallerRemap {
            index,
            locals,
            return_local: after.return_local,
            align,
            code,
            pc,
        })
    }

    /// How the stopped frame `index` takes its procedure's new code `program` at `entry`.
    fn frame_remap(
        &self,
        index: usize,
        old: &CalcProgram,
        program: &CalcProgram,
        map: &SourceMap,
        entry: BlockId,
    ) -> Result<FrameRemap, EditError> {
        let frame = &self.frames[index];
        let before = &old.funcs[frame.func.0];
        let after = &program.funcs[frame.func.0];
        let refuse = |why: String| Err(EditError::NeedsReset(format!("{}: {why}", before.name)));
        if self
            .frames
            .iter()
            .filter(|other| other.prog == frame.prog && other.func == frame.func)
            .count()
            > 1
        {
            return refuse("it has another activation on the call stack".into());
        }
        // The stop goes on inside the same `For`, `For Each` and `With` blocks, whose state the
        // frame holds in compiler temporaries: each block's move to the new code (RUN-ON-WINDOWS
        // J10).
        let debugger = self.debugger.as_ref().expect("an edit has a debugger");
        let stopped_at = debugger
            .error
            .as_ref()
            .map_or(frame.block, |error| error.statement);
        let changed_block =
            || refuse("the For, For Each or With block it is stopped in changes".into());
        let (Some(sites), Some(source)) = (
            debugger.func_sites(frame.prog, frame.func),
            map.func(frame.func),
        ) else {
            return changed_block();
        };
        let Some(held_before) = sites
            .statements
            .get(stopped_at.0)
            .copied()
            .flatten()
            .and_then(|at| sites.held_around(at))
        else {
            return changed_block();
        };
        let Some(statement) = source.statement_entered_at(entry) else {
            return changed_block();
        };
        let held_after = source.held_around(statement);
        let Some(temps) = held_temps(before, after, &held_before, &held_after) else {
            return changed_block();
        };
        if !frame.gosub_stack.is_empty() {
            return refuse("a GoSub is in progress".into());
        }
        // A For Each's lock on what it walks goes with its temporaries.
        if frame
            .ref_locks
            .iter()
            .chain(&frame.loop_locks)
            .any(|(at, _)| temps.get(*at).copied().flatten().is_none())
        {
            return refuse("a reference it holds does not move to the new code".into());
        }
        if !matches!(
            self.exec.err_engine.error_mode,
            ErrorMode::None | ErrorMode::ResumeNext
        ) || self.exec.err_engine.active_error.is_some()
        {
            return refuse("an error handler is set or running".into());
        }
        let locals = match variable_pairs(before, after) {
            Ok(locals) => locals,
            Err(why) => return refuse(why),
        };
        // Excel 20625 keeps a running loop's original bounds or enumerator and
        // executes the edited Next. Only With requires the same receiver expression.
        let mut receivers = held_before
            .iter()
            .zip(&held_after)
            .filter(|(old, _)| old.kind == calcvba_ir::source_map::HeldKind::With)
            .peekable();
        if receivers.peek().is_some() {
            let globals = (old.globals != program.globals)
                .then(|| global_mapping(old, program))
                .flatten();
            let headers = receivers.map(|(old, new)| {
                (
                    held_header(
                        before,
                        &sites.statements,
                        sites.entries[old.statement as usize],
                    ),
                    held_header(after, &source.block_statement, new.statement),
                )
            });
            if !calcvba_ir::align::held_code_matches(
                before,
                after,
                headers,
                &locals,
                globals.as_deref(),
                &temps,
            ) {
                return changed_block();
            }
        }
        Ok(FrameRemap {
            entry,
            locals,
            temps,
            return_local: after.return_local,
        })
    }

    /// Link `program` as unit `unit` in place of the one there, whose functions `changed`
    /// differ from it and lose their compiled code.
    fn swap_program(&mut self, unit: usize, program: Arc<CalcProgram>, changed: &[FuncId]) {
        // SAFETY: the Arc is kept in `debug_programs` for the VM's whole life, so the reference
        // stays valid as long as any part of the VM can hold it; the heap contents never move.
        let swapped: &'h CalcProgram = unsafe { &*Arc::as_ptr(&program) };
        self.debug_programs.push(program);
        self.exec.programs[unit].program = swapped;
        for func in changed {
            self.cache.compiled[unit][func.0] = None;
            self.cache.typed_entries[unit][func.0] = None;
        }
    }

    /// Hand the debugger to `next`, a VM linked from the same programs, so a host can reset the
    /// way the VBE's Reset does (module-level and Static state start again) by linking a fresh
    /// VM while an IDE stays attached. `next` takes the breakpoints, break watches, Error
    /// Trapping option, front end ([`Vm3::set_debug_host`]), the pause flag behind every
    /// [`DebugPauseHandle`] given out, and the edits the run continued with
    /// ([`Vm3::debug_replace_program`]): the code stays edited. As after
    /// [`Vm3::enable_debugging`], `next` runs every procedure in frames. `self` is left without
    /// a debugger.
    ///
    /// Refused while `self` runs VBA or a debug invocation or the front end is active, when
    /// `next` runs VBA or already has a debugger, and when `next` links other programs.
    pub fn debug_hand_over(&mut self, next: &mut Vm3<'h>) -> Result<(), Vm3Error> {
        let Some(debugger) = self.debugger.as_ref() else {
            return Err(malformed("debugging is not enabled"));
        };
        if debugger.invocation.is_some()
            || debugger.in_host
            || !self.frames.is_empty()
            || self.run_depth != 0
        {
            return Err(malformed("a run is in progress"));
        }
        if next.debugger.is_some() {
            return Err(malformed("the next VM already has a debugger"));
        }
        if !next.frames.is_empty() || next.run_depth != 0 {
            return Err(malformed("the next VM is running"));
        }
        if next.exec.programs.len() != self.exec.programs.len() {
            return Err(malformed("the next VM links another number of programs"));
        }
        // Each unit links the same program, or the one an edit swapped in over it.
        let mut edits = Vec::new();
        for (unit, (mine, theirs)) in self
            .exec
            .programs
            .iter()
            .zip(&next.exec.programs)
            .enumerate()
        {
            let (mine, theirs) = (mine.program, theirs.program);
            if std::ptr::eq(mine, theirs) || mine == theirs {
                continue;
            }
            let edit = self
                .debug_programs
                .iter()
                .find(|program| std::ptr::eq(Arc::as_ptr(program), mine))
                .filter(|program| {
                    program.funcs.len() == theirs.funcs.len()
                        && changed_table(theirs, program).is_none()
                        && program.imports[theirs.imports.len()..]
                            .iter()
                            .all(|import| {
                                import.unit.eq_ignore_ascii_case("VBA")
                                    || next.program_index_by_unit(&import.unit).is_some()
                            })
                });
            let Some(program) = edit else {
                return Err(Vm3Error::Malformed(format!(
                    "unit {unit} of the next VM links another compilation"
                )));
            };
            let changed: Vec<FuncId> = (0..theirs.funcs.len())
                .filter(|&index| theirs.funcs[index] != program.funcs[index])
                .map(FuncId)
                .collect();
            edits.push((unit, Arc::clone(program), changed));
        }
        for (unit, program, changed) in edits {
            let mapping = (next.exec.programs[unit].program.globals != program.globals)
                .then(|| global_mapping(next.exec.programs[unit].program, &program))
                .flatten();
            next.swap_program(unit, program, &changed);
            if let Some(mapping) = mapping {
                next.remap_globals(unit, &mapping);
            }
        }
        for unit in &mut next.cache.typed_entries {
            for entry in unit.iter_mut() {
                *entry = None;
            }
        }
        next.has_typed_entries = false;
        let mut debugger = self.debugger.take().expect("checked above");
        // What belonged to `self`'s runs and activations stays behind.
        debugger.mode = Mode::Run;
        debugger.current = None;
        debugger.reason = None;
        debugger.terminated = false;
        debugger.drain_ended = false;
        debugger.back_edge_armed = false;
        debugger.error = None;
        debugger.skip = None;
        debugger.fault_leaving = false;
        debugger.watch_hit = None;
        debugger.stop_watch = None;
        for watch in &mut debugger.watches {
            watch.last = None;
        }
        next.debugger = Some(debugger);
        Ok(())
    }
}
