//! The agent's owning-thread half: it answers the adapter's requests against the VM3 debug
//! runtime, and while VBA is stopped it runs the nested command loop on the thread that owns the
//! VM. Every method here runs on that thread.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use calcvba_bind::BindError;
use calcvba_bind::frame_code::{FrameCompileError, FrameInput};
use calcvba_bundle::ProcedureKind;
use calcvba_debug_wire::{
    BreakWatch, BreakpointState, Command, ErrorCode, ErrorInfo, ErrorTrapping as WireTrapping,
    EvaluateContext, Event, Frame, ModuleEdit, ModuleInfo, OutputCategory, Range, Reply, Request,
    RunOutcome, Scope, SourceBreakpoint, StopReason as WireStopReason, Stopped, Variable,
    WatchKind, revision_text,
};
use calcvba_hal::{HostOutputChannel, HostOutputTap};
use calcvba_ir::source_map::{
    FrameCode, SourceMap, SourceResolution, SourceRevision, SourceSlot, SourceSpan, SourceVariable,
    SourceVariableKind, UnboundReason,
};
use calcvba_ir::{CalcProgram, FuncId};
use calcvba_runtime::{ObjectRefExt, VarType, Variant};
use calcvba_vm3::debug::{
    CodeLocation, DebugFrame, DebugHost, DebugPauseHandle, DebugResume as Resume, DebugStep,
    DebugStop, EditError, ErrorTrapping, ObjectFields, StopReason, WatchBreak, object_fields,
    record_fields,
};
use calcvba_vm3::{Vm3, Vm3Error};

use crate::transport::{EventSender, Inbound, Link};
use crate::values;

/// One module the host compiled, with the text it compiled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSource {
    /// The linked program (unit) that holds the module.
    pub unit: usize,
    pub name: String,
    pub path: Option<String>,
    pub text: String,
}

/// The modules as the adapter sees them in the handshake. A module's id is its position in
/// `sources` plus one; `programs` are the linked units, which name the projects.
pub fn module_infos(programs: &[&CalcProgram], sources: &[ModuleSource]) -> Vec<ModuleInfo> {
    sources
        .iter()
        .zip(1..)
        .map(|(source, id)| ModuleInfo {
            id,
            project: programs
                .get(source.unit)
                .map(|program| program.unit_name.clone())
                .unwrap_or_default(),
            name: source.name.clone(),
            path: source.path.as_deref().map(plain_path),
            revision: revision_text(&source.text),
            lines: calcvba_ir::source_map::SourceModule::new(
                source.name.clone(),
                &source.text,
                &source.text,
            )
            .line_count(),
        })
        .collect()
}

/// A file's path as an IDE names the file: a canonical path on Windows has the `\\?\` prefix,
/// which stays only on a path that needs it (one past `MAX_PATH`, or of a volume or device).
fn plain_path(path: &str) -> String {
    const MAX_PATH: usize = 260;
    let Some(rest) = path.strip_prefix(r"\\?\") else {
        return path.to_string();
    };
    let plain = match rest.strip_prefix(r"UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => rest.to_string(),
    };
    let drive =
        matches!(plain.as_bytes(), [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic());
    if (drive || plain.starts_with(r"\\")) && plain.encode_utf16().count() < MAX_PATH {
        plain
    } else {
        path.to_string()
    }
}

struct Placed {
    id: u64,
    at: Option<CodeLocation>,
}

/// A break watch the adapter set, kept to compile it again when an edit replaces the code its
/// compiled form holds (cvr1 2026-12-09 finding 7).
struct Watched {
    /// The id the adapter knows it by (numbered with the breakpoints).
    id: u64,
    watch: BreakWatch,
    /// The VM's watches, while the watch binds: one, or one in each procedure of a property.
    vm: Vec<u64>,
}

/// What a break watch's context names: a module of a linked unit (the Watch dialog's All
/// Procedures) or one of its procedures.
enum WatchContext {
    Module(usize, String),
    Procedure(usize, FuncId),
}

/// One step from a stored value to one of its children.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// A project class instance's or a record's field, in declaration order.
    Field(usize),
    /// An array element by its storage index.
    Element(usize),
    /// A `Collection`'s item by its position from 0.
    Item(usize),
}

/// Where a value with children is read from.
#[derive(Debug, Clone)]
enum Root {
    /// A variable's storage, read afresh at each request.
    Slot(SourceSlot),
    /// The result of an evaluated expression.
    Value(Rc<Variant>),
}

/// The host's compiler while debugging. The host holds the project manifests; the agent
/// passes the program and source map it debugs, which an edit may have replaced.
pub trait DebugCompiler {
    /// Compile an Immediate line or a watch expression in procedure `func` of linked unit
    /// `unit`, for `Vm3::debug_execute` while VBA is stopped there.
    fn compile_in_frame(
        &mut self,
        unit: usize,
        program: &CalcProgram,
        map: &SourceMap,
        func: FuncId,
        input: FrameInput<'_>,
    ) -> Result<FrameCode, FrameCompileError>;

    /// The linked unit whose project the Immediate window and Watches run input in while no
    /// VBA runs: the host's own project (referenced projects come before it).
    fn project_unit(&self) -> usize {
        0
    }

    /// Compile an Immediate line or a watch expression for no procedure in linked unit
    /// `unit`, whose program is `program`, for `Vm3::debug_execute_idle` while no VBA runs (the
    /// VBE's design mode; `calcvba_bind::frame_code::compile_in_project`).
    fn compile_in_project(
        &mut self,
        unit: usize,
        program: &CalcProgram,
        input: FrameInput<'_>,
    ) -> Result<FrameCode, FrameCompileError> {
        let _ = (unit, program, input);
        Err(FrameCompileError::Unsupported(
            "this host compiles debugger input only at a stop".into(),
        ))
    }

    /// Compile unit `unit` again with `edits` (module name, whole text) in place of those
    /// modules' texts, keeping the import numbering of `linked`, the running program. An
    /// error is the compiler's message.
    fn compile_edit(
        &mut self,
        unit: usize,
        edits: &[(&str, &str)],
        linked: &CalcProgram,
    ) -> Result<(CalcProgram, SourceMap), String>;

    /// The run took the edit: later compiles start from these texts.
    fn edited(&mut self, unit: usize, edits: &[(&str, &str)]);
}

/// A program or source map: the host's, until an edit replaces it with the session's own.
#[derive(Debug)]
enum Shared<'p, T> {
    Host(&'p T),
    Edited(Rc<T>),
}

impl<T> Clone for Shared<'_, T> {
    fn clone(&self) -> Self {
        match self {
            Self::Host(value) => Self::Host(value),
            Self::Edited(value) => Self::Edited(Rc::clone(value)),
        }
    }
}

impl<T> std::ops::Deref for Shared<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        match self {
            Self::Host(value) => value,
            Self::Edited(value) => value,
        }
    }
}

type Maps<'a, 'p> = &'a [Option<Shared<'p, SourceMap>>];

#[derive(Debug, Clone)]
enum Handle {
    Frame(DebugFrame),
    Locals(DebugFrame),
    Module(DebugFrame),
    /// The children of a value.
    Children(Opened),
}

/// A value with children: its root, then the fields and elements on the way to it.
#[derive(Debug, Clone)]
struct Opened {
    frame: DebugFrame,
    root: Root,
    path: Vec<Step>,
    declared: String,
    /// The value's row name, which names its elements (`arr` gives `arr(0)`).
    label: String,
    /// The expression naming the value, which names its children.
    name: Option<String>,
}

/// A variable's name, and the expression that names it in its frame.
struct Label {
    name: String,
    expression: Option<String>,
}

/// Most children one value shows (array elements past this are not listed).
const MAX_CHILDREN: usize = 1000;

/// The named fields of a project class instance or of a record (`Type`). A record's element
/// names come from the source map of the unit that declares the type.
fn fields(value: &Variant, maps: Maps<'_, '_>) -> Option<ObjectFields> {
    object_fields(value).or_else(|| {
        maps.iter()
            .flatten()
            .find_map(|map| record_fields(value, map))
    })
}

fn step(value: &Variant, step: Step, maps: Maps<'_, '_>) -> Option<Variant> {
    if value.vtype() == VarType::ByRef {
        return self::step(&value.clone(), step, maps);
    }
    match step {
        Step::Field(index) => fields(value, maps)?
            .fields
            .into_iter()
            .nth(index)
            .map(|(_, value)| value),
        Step::Element(index) => value.safearray_element(index)?.ok(),
        Step::Item(index) => collection_items(value)?.into_iter().nth(index),
    }
}

/// The items of the `Collection` `value` holds, read without running VBA. `None` for any
/// other value, and for a `Collection` nothing was ever added to.
fn collection_items(value: &Variant) -> Option<Vec<Variant>> {
    value.as_object_ref()?.native_collection_snapshot()
}

/// The subscripts of storage index `flat` (the first dimension varies fastest).
fn subscripts(bounds: &[calcvba_runtime::safe_array::SafeArrayBound], mut flat: usize) -> String {
    let mut parts = Vec::with_capacity(bounds.len());
    for bound in bounds {
        let count = (bound.count as usize).max(1);
        parts.push((i64::from(bound.lower) + (flat % count) as i64).to_string());
        flat /= count;
    }
    format!("({})", parts.join(", "))
}

/// Which array elements a request shows: storage indexes `start..start + count`.
#[derive(Debug, Clone, Copy)]
struct Page {
    start: usize,
    count: usize,
}

impl Page {
    fn of(start: Option<u32>, count: Option<u32>) -> Self {
        Self {
            start: start.map_or(0, |start| start as usize),
            count: count.map_or(MAX_CHILDREN, |count| (count as usize).min(MAX_CHILDREN)),
        }
    }
}

/// The children of `value`, whose row is named `label`: name, step, stored value and declared
/// type ("" when unknown). Elements are named as the VBE's Locals window names them: `arr(0)`
/// under `arr`, `Item 1` under a `Collection`.
fn children(
    value: &Variant,
    label: &str,
    declared: &str,
    maps: Maps<'_, '_>,
    page: Page,
) -> Vec<(String, Step, Variant, String)> {
    if value.vtype() == VarType::ByRef {
        return children(&value.clone(), label, declared, maps, page);
    }
    // A `Collection` is an object without fields.
    if let Some(fields) = fields(value, maps).filter(|fields| !fields.fields.is_empty()) {
        return fields
            .fields
            .into_iter()
            .enumerate()
            .map(|(index, (name, value))| (name, Step::Field(index), value, String::new()))
            .collect();
    }
    if value.holds_array()
        && let Some((bounds, len)) = value.safearray_bounds_len()
    {
        let element = declared.strip_suffix("()").unwrap_or("Variant").to_string();
        let end = page.start.saturating_add(page.count).min(len);
        return (page.start.min(end)..end)
            .filter_map(|flat| {
                let item = value.safearray_element(flat)?.ok()?;
                Some((
                    format!("{label}{}", subscripts(&bounds, flat)),
                    Step::Element(flat),
                    item,
                    element.clone(),
                ))
            })
            .collect();
    }
    if let Some(items) = collection_items(value) {
        let end = page.start.saturating_add(page.count).min(items.len());
        let start = page.start.min(end);
        return items
            .into_iter()
            .enumerate()
            .skip(start)
            .take(end - start)
            .map(|(index, item)| {
                (
                    format!("Item {}", index + 1),
                    Step::Item(index),
                    item,
                    "Variant".to_string(),
                )
            })
            .collect();
    }
    Vec::new()
}

/// An array's element count.
fn element_count(value: &Variant) -> Option<u32> {
    if value.vtype() == VarType::ByRef {
        return element_count(&value.clone());
    }
    if !value.holds_array() {
        return None;
    }
    let (_, len) = value.safearray_bounds_len()?;
    u32::try_from(len).ok()
}

fn has_children(value: &Variant, maps: Maps<'_, '_>) -> bool {
    if value.vtype() == VarType::ByRef {
        return has_children(&value.clone(), maps);
    }
    fields(value, maps).is_some_and(|fields| !fields.fields.is_empty())
        || (value.holds_array() && value.safearray_bounds_len().is_some_and(|(_, len)| len > 0))
        || collection_items(value).is_some_and(|items| !items.is_empty())
}

/// The agent on the owning VBA thread.
pub struct Session<'p> {
    link: Option<Link>,
    /// Links a background listener accepted, adopted at the next attention.
    incoming: Option<Receiver<Link>>,
    /// Where `Debug.Print` output goes: the current link's events.
    output: Arc<Mutex<Option<EventSender>>>,
    /// The host's message pump, run between waits while VBA is stopped.
    pump: Option<(Box<dyn FnMut() + 'p>, Duration)>,
    /// Compiles watches and Immediate lines; without it only variable names evaluate.
    compiler: Option<Box<dyn DebugCompiler + 'p>>,
    programs: Vec<Shared<'p, CalcProgram>>,
    maps: Vec<Option<Shared<'p, SourceMap>>>,
    sources: Vec<ModuleSource>,
    pause: DebugPauseHandle,
    /// Placed breakpoints by module id.
    breakpoints: HashMap<u64, Vec<Placed>>,
    next_breakpoint: u64,
    configured: bool,
    entry_stop: bool,
    pause_requested: bool,
    terminate_requested: bool,
    /// The adapter asked for the VBE's Reset since the host last looked ([`Self::take_reset`]).
    reset: bool,
    /// An Immediate line ran `End` at this stop.
    ended: bool,
    /// Requests are being answered from inside a run (the VM's attention or a stop).
    running: bool,
    /// The break watches the adapter set.
    watches: Vec<Watched>,
    stopped: Option<DebugStop>,
    /// The `Stopped` event of the current stop, and how many stops there have been: an
    /// Immediate line that broke announces its stop again when it is over.
    announced: Option<Stopped>,
    stops: u64,
    announce_again: bool,
    handles: Vec<Handle>,
}

/// The front end for a stop nested in an Immediate line (RUN-ON-WINDOWS Q7c): the session
/// running the line, while it runs it.
struct NestedHost(*mut Session<'static>);

impl<'h> DebugHost<'h> for NestedHost {
    fn attention(&mut self, vm: &mut Vm3<'h>) -> bool {
        // SAFETY: the session made this host for one `debug_execute_nested` call and does not
        // touch itself until the call returns; the VM drops the host before that.
        unsafe { (*self.0).attention_running(vm) }
    }

    fn stopped(&mut self, vm: &mut Vm3<'h>, stop: DebugStop) -> Resume {
        // SAFETY: as in `attention`.
        unsafe { (*self.0).stopped(vm, stop) }
    }
}

/// What a request asks of the loop that read it.
enum Flow {
    Stay,
    Resume(Resume),
}

/// The range of `span` in unit `unit`, naming the module by its id in `sources`.
fn location_of(
    sources: &[ModuleSource],
    unit: usize,
    map: &SourceMap,
    span: SourceSpan,
) -> Option<Range> {
    let module = map.modules.get(span.module as usize)?;
    let id = (1..)
        .zip(sources)
        .find(|(_, source)| source.unit == unit && source.name.eq_ignore_ascii_case(&module.name))?
        .0;
    let (start, end) = map.positions(span)?;
    Some(Range {
        module: id,
        line: start.line,
        column: start.column,
        end_line: end.line,
        end_column: end.column,
    })
}

fn unbound_message(reason: UnboundReason) -> String {
    match reason {
        UnboundReason::UnknownModule => "no compiled module with that id".into(),
        UnboundReason::RevisionMismatch { .. } => {
            "the module was compiled from different text; recompile to bind".into()
        }
        UnboundReason::LineOutOfRange { lines } => format!("the module has {lines} lines"),
        UnboundReason::InactiveCode => "the line is excluded by conditional compilation".into(),
        // The VBE refuses F9 there with this message (RUN-ON-WINDOWS Q3).
        UnboundReason::NoExecutableStatement => "Breakpoint not allowed on this line".into(),
    }
}

impl<'p> Session<'p> {
    /// A session over `link`; `None` for a host that waits for adapters to attach later
    /// ([`Self::adopt_from`]).
    pub fn new(
        link: Option<Link>,
        programs: Vec<&'p CalcProgram>,
        maps: Vec<Option<&'p SourceMap>>,
        sources: Vec<ModuleSource>,
        pause: DebugPauseHandle,
    ) -> Self {
        let output = Arc::new(Mutex::new(link.as_ref().map(Link::events)));
        Self {
            link,
            incoming: None,
            output,
            pump: None,
            compiler: None,
            programs: programs.into_iter().map(Shared::Host).collect(),
            maps: maps.into_iter().map(|map| map.map(Shared::Host)).collect(),
            sources,
            pause,
            breakpoints: HashMap::new(),
            next_breakpoint: 1,
            configured: false,
            entry_stop: false,
            pause_requested: false,
            terminate_requested: false,
            reset: false,
            ended: false,
            running: false,
            watches: Vec::new(),
            stopped: None,
            announced: None,
            stops: 0,
            announce_again: false,
            handles: Vec::new(),
        }
    }

    /// Adopt the links a background listener accepts ([`crate::Listener::serve`]); its waker
    /// makes the owning thread look at the next statement entry, or at the host's next
    /// [`Self::attention`] call when no VBA runs.
    pub fn adopt_from(&mut self, incoming: Receiver<Link>) {
        self.incoming = Some(incoming);
    }

    /// Run `pump` every `interval` while VBA is stopped and no request arrives: a host with a
    /// UI thread keeps it alive there (and must not start new VBA on this session from it).
    pub fn set_pump(&mut self, pump: Box<dyn FnMut() + 'p>, interval: Duration) {
        self.pump = Some((pump, interval));
    }

    /// Evaluate watches, hovers and Immediate lines, and apply edits, with `compiler`.
    pub fn set_compiler(&mut self, compiler: Box<dyn DebugCompiler + 'p>) {
        self.compiler = Some(compiler);
    }

    /// An output tap for the owning thread that sends `Debug.Print` text to the current
    /// adapter as Immediate output.
    pub fn output_tap(&self) -> Arc<dyn HostOutputTap> {
        let output = Arc::clone(&self.output);
        Arc::new(move |channel: HostOutputChannel, text: &str| {
            if channel != HostOutputChannel::Host {
                return;
            }
            if let Ok(output) = output.lock()
                && let Some(events) = output.as_ref()
            {
                events.event(Event::Output {
                    category: OutputCategory::Immediate,
                    text: format!("{text}\n"),
                });
            }
        })
    }

    fn adopt(&mut self, vm: &mut Vm3<'_>) {
        let Some(incoming) = &self.incoming else {
            return;
        };
        let mut latest = None;
        while let Ok(link) = incoming.try_recv() {
            latest = Some(link);
        }
        if let Some(link) = latest {
            self.drop_link(vm);
            if let Ok(mut output) = self.output.lock() {
                *output = Some(link.events());
            }
            self.link = Some(link);
            self.configured = true;
        }
    }

    fn drop_link(&mut self, vm: &mut Vm3<'_>) {
        vm.clear_breakpoints();
        // A watch can run VBA: none runs once the adapter is gone (cvr1 2026-12-09 finding 3).
        vm.clear_break_watches();
        self.watches.clear();
        let _ = vm.set_error_trapping(ErrorTrapping::Off);
        self.breakpoints.clear();
        self.pause_requested = false;
        if let Ok(mut output) = self.output.lock() {
            *output = None;
        }
        self.link = None;
    }

    fn recv(&mut self) -> Inbound {
        loop {
            let Some(link) = self.link.as_ref() else {
                return Inbound::Closed;
            };
            let Some((pump, interval)) = self.pump.as_mut() else {
                return link.recv();
            };
            match link.recv_timeout(*interval) {
                Some(inbound) => return inbound,
                None => pump(),
            }
        }
    }

    fn event(&self, event: Event) {
        if let Some(link) = &self.link {
            link.event(event);
        }
    }

    fn respond(&self, id: u64, result: Result<Reply, (ErrorCode, String)>) {
        if let Some(link) = &self.link {
            link.respond(id, result);
        }
    }

    /// Stop at the first statement the run enters (reported as an entry stop).
    pub fn stop_on_entry(&mut self) {
        self.entry_stop = true;
        self.pause_requested = true;
        self.pause.request();
    }

    /// Give the link back (to [`Link::finish`] it) once the VM no longer holds the session.
    pub fn into_link(self) -> Option<Link> {
        self.link
    }

    /// Whether no adapter is connected.
    pub fn detached(&self) -> bool {
        self.link.is_none()
    }

    /// Answer requests until the adapter sends `configurationDone` (or goes away).
    pub fn configure(&mut self, vm: &mut Vm3<'_>) {
        while !self.configured && self.link.is_some() {
            let inbound = self.recv();
            self.dispatch(vm, inbound);
        }
    }

    /// A host with no run (the VBE's design mode; dk3, jzs2 J12): once configured, answer
    /// requests until the adapter asks for the VBE's Reset (`terminate`) or goes away.
    /// Immediate lines and watches run in the project while no VBA runs (`evaluate_idle`), and
    /// a line stops in what it calls; module variables keep their values from line to line.
    pub fn serve_design(&mut self, vm: &mut Vm3<'_>) {
        self.configure(vm);
        while self.link.is_some() && !std::mem::take(&mut self.reset) {
            let inbound = self.recv();
            self.dispatch(vm, inbound);
        }
    }

    /// A host between calls (no VBA running on this session) adopts a newly attached adapter
    /// and answers what it sent. Call it when the waker wakes the owning thread.
    pub fn attention(&mut self, vm: &mut Vm3<'_>) -> bool {
        self.attend(vm)
    }

    /// The VM's attention flag during a run: answer the adapter; true when the run should stop
    /// now (a pause or terminate request).
    pub(crate) fn attention_running(&mut self, vm: &mut Vm3<'_>) -> bool {
        let was = std::mem::replace(&mut self.running, true);
        let stop = self.attend(vm);
        self.running = was;
        stop
    }

    fn attend(&mut self, vm: &mut Vm3<'_>) -> bool {
        self.adopt(vm);
        while let Some(inbound) = self.link.as_ref().and_then(Link::try_recv) {
            self.dispatch(vm, inbound);
        }
        self.pause_requested || self.terminate_requested
    }

    /// Whether the adapter asked for the VBE's Reset (`terminate`) since the last call. The run
    /// it ended has returned as after `End`; a host that stays loaded now resets the project's
    /// module-level variables and Static locals, as `End` does (`calcvba_host::Session::reset`;
    /// End's own reset in the VM is dc-gp951). A host that resets by linking a fresh VM moves
    /// the debugger to it with `Vm3::debug_hand_over`, so the IDE stays attached with its
    /// breakpoints. A reset while no VBA ran ends no run.
    pub fn take_reset(&mut self) -> bool {
        std::mem::take(&mut self.reset)
    }

    /// VBA stopped: report it and run the nested command loop until the adapter resumes.
    pub fn stopped(&mut self, vm: &mut Vm3<'_>, stop: DebugStop) -> Resume {
        let was = std::mem::replace(&mut self.running, true);
        let resume = self.stopped_in_run(vm, stop);
        self.running = was;
        resume
    }

    fn stopped_in_run(&mut self, vm: &mut Vm3<'_>, stop: DebugStop) -> Resume {
        if std::mem::take(&mut self.terminate_requested) {
            self.pause_requested = false;
            return Resume::Terminate;
        }
        if self.link.is_none() {
            return Resume::Step(DebugStep::Continue);
        }
        let reason = if stop.reason == StopReason::Pause && !self.pause_requested {
            // A stop the attention flag caused for some other request: answer it and go on.
            if self.attention(vm) {
                WireStopReason::Pause
            } else {
                return Resume::Step(DebugStep::Continue);
            }
        } else {
            match stop.reason {
                StopReason::Step => WireStopReason::Step,
                StopReason::Breakpoint => WireStopReason::Breakpoint,
                StopReason::Pause => WireStopReason::Pause,
                StopReason::StopStatement => WireStopReason::Stop,
                StopReason::Error => WireStopReason::Error,
                StopReason::Watch => WireStopReason::Breakpoint,
                StopReason::Assert => WireStopReason::Stop,
            }
        };
        let reason = if std::mem::take(&mut self.entry_stop) && reason == WireStopReason::Pause {
            WireStopReason::Entry
        } else {
            reason
        };
        self.pause_requested = false;
        if std::mem::take(&mut self.terminate_requested) {
            return Resume::Terminate;
        }
        self.stopped = Some(stop);
        self.handles.clear();
        let breakpoints = if reason == WireStopReason::Breakpoint {
            self.breakpoints
                .values()
                .flatten()
                .filter(|placed| placed.at == Some(stop.at))
                .map(|placed| placed.id)
                .collect()
        } else {
            Vec::new()
        };
        let location = self.stop_location(stop.at);
        let stopped = Stopped {
            reason,
            pause: stop.pause,
            breakpoints,
            location,
            error: error_info(vm),
            watch: (stop.reason == StopReason::Watch)
                .then(|| vm.debug_triggered_watch())
                .flatten()
                .and_then(|triggered| {
                    self.watches
                        .iter()
                        .find(|watched| watched.vm.contains(&triggered))
                        .map(|watched| watched.id)
                }),
        };
        self.stops += 1;
        self.announced = Some(stopped.clone());
        self.event(Event::Stopped(stopped));
        let resume = loop {
            let inbound = self.recv();
            if let Flow::Resume(resume) = self.dispatch(vm, inbound) {
                break resume;
            }
        };
        self.stopped = None;
        self.handles.clear();
        resume
    }

    /// The source range of the statement a stop at `at` is in.
    fn stop_location(&self, at: CodeLocation) -> Option<Range> {
        let map = self.map(at.unit)?;
        // A pause in a loop with no statement in its body stops in the loop's statement at a
        // block that does not start it.
        let statement = map
            .statement_entered_at(at.func, at.block)
            .or_else(|| map.statement_of_block(at.func, at.block))?;
        location_of(&self.sources, at.unit, &map, map.statement(statement)?.span)
    }

    /// Set Next Statement (RUN-ON-WINDOWS Q8m): the statement on `line` (at `column`) of
    /// module `module`, in the procedure the stop is in. A line in a text of another
    /// `revision` than the module's is none of its lines.
    fn set_next_statement(
        &mut self,
        vm: &mut Vm3<'_>,
        module: u64,
        revision: Option<&str>,
        line: u32,
        column: Option<u32>,
    ) -> Result<Reply, (ErrorCode, String)> {
        let refused = || {
            (
                ErrorCode::BadRequest,
                "Set Next Statement can only apply to executable lines within current procedure."
                    .to_string(),
            )
        };
        let source = self
            .source(module)
            .ok_or((ErrorCode::UnknownModule, format!("no module {module}")))?;
        let unit = source.unit;
        let map = self.map(unit).ok_or_else(refused)?;
        let index = map.module_index(&source.name).ok_or_else(refused)?;
        let compiled = &map.modules[index as usize];
        if revision
            .is_some_and(|revision| !self.names_compiled(module, revision, compiled.revision))
        {
            return Err((
                ErrorCode::BadRequest,
                "the statement is in the module's text from before an edit".into(),
            ));
        }
        let resolution = match column {
            Some(column) if column > 1 => {
                let start = compiled
                    .line_starts
                    .get(line.saturating_sub(1) as usize)
                    .copied()
                    .ok_or_else(refused)?;
                map.resolve_offset(
                    &compiled.name,
                    compiled.revision,
                    start.saturating_add(column - 1),
                )
            }
            _ => map.resolve_line(&compiled.name, compiled.revision, line),
        };
        let SourceResolution::Bound(bound) = resolution else {
            return Err(refused());
        };
        // `resolve_line` also gives the statement a continued line belongs to: only a
        // statement that starts on the line is one to go to.
        if compiled.line_of(bound.span.start) != line {
            return Err(refused());
        }
        let at = CodeLocation {
            unit,
            func: bound.at.func,
            block: bound.entry,
        };
        if vm.debug_set_next(at) {
            Ok(Reply::Done)
        } else {
            Err(refused())
        }
    }

    /// The VBA run ended.
    pub fn exited(&mut self, outcome: RunOutcome) {
        self.event(Event::Exited { outcome });
    }

    fn dispatch(&mut self, vm: &mut Vm3<'_>, inbound: Inbound) -> Flow {
        match inbound {
            Inbound::Request(request) => self.request(vm, request),
            Inbound::Unknown { id, error } => {
                self.respond(
                    id,
                    Err((
                        ErrorCode::Unsupported,
                        format!("this agent does not know the request: {error}"),
                    )),
                );
                Flow::Stay
            }
            Inbound::Closed => {
                self.detach(vm);
                Flow::Resume(Resume::Step(DebugStep::Continue))
            }
        }
    }

    fn detach(&mut self, vm: &mut Vm3<'_>) {
        self.drop_link(vm);
        self.configured = true;
    }

    fn request(&mut self, vm: &mut Vm3<'_>, request: Request) -> Flow {
        let Request { id, command } = request;
        let paused = self.stopped.is_some();
        let not_paused = || Err((ErrorCode::NotPaused, "VBA is not stopped".to_string()));
        let (result, flow) = match command {
            Command::Modules => (
                Ok(Reply::Modules {
                    modules: self.module_infos(),
                }),
                Flow::Stay,
            ),
            Command::Source { module } => (
                self.source(module)
                    .map(|source| Reply::Source {
                        text: source.text.clone(),
                    })
                    .ok_or((ErrorCode::UnknownModule, format!("no module {module}"))),
                Flow::Stay,
            ),
            Command::SetBreakpoints {
                module,
                revision,
                breakpoints,
            } => (
                Ok(Reply::Breakpoints {
                    breakpoints: self.set_breakpoints(vm, module, &revision, &breakpoints),
                }),
                Flow::Stay,
            ),
            Command::BreakpointLocations {
                module,
                revision,
                line,
                end_line,
            } => (
                Ok(self.breakpoint_locations(vm, module, &revision, line, end_line)),
                Flow::Stay,
            ),
            // The VM takes an edit only while it runs no VBA: stopped, before the run, or in
            // a host between calls (the VBE's design mode).
            Command::ApplyEdits { edits } if paused || !self.running => {
                (self.apply_edits(vm, &edits), Flow::Stay)
            }
            Command::ApplyEdits { .. } => (not_paused(), Flow::Stay),
            Command::SetNextStatement {
                module,
                revision,
                line,
                column,
            } if paused => {
                let result = self.set_next_statement(vm, module, revision.as_deref(), line, column);
                if result.is_ok() {
                    self.respond(id, Ok(Reply::Done));
                    self.stopped = vm.debug_stopped();
                    if let Some(stop) = self.stopped {
                        self.event(Event::Stopped(Stopped {
                            reason: WireStopReason::Goto,
                            pause: stop.pause,
                            breakpoints: Vec::new(),
                            location: self.stop_location(stop.at),
                            error: error_info(vm),
                            watch: None,
                        }));
                    }
                    return Flow::Stay;
                }
                (result, Flow::Stay)
            }
            Command::SetNextStatement { .. } => (not_paused(), Flow::Stay),
            Command::SetBreakWatches { watches } => (
                Ok(Reply::Breakpoints {
                    breakpoints: self.set_break_watches(vm, &watches),
                }),
                Flow::Stay,
            ),
            Command::WatchTarget {
                reference,
                variable,
                frame,
            } if paused => (
                self.watch_target(vm, reference, &variable, frame),
                Flow::Stay,
            ),
            Command::WatchTarget { .. } => (not_paused(), Flow::Stay),
            Command::SetErrorTrapping { trapping } => {
                let trapping = match trapping {
                    WireTrapping::Off => ErrorTrapping::Off,
                    WireTrapping::BreakOnAllErrors => ErrorTrapping::BreakOnAllErrors,
                    WireTrapping::BreakInClassModule => ErrorTrapping::BreakInClassModule,
                    WireTrapping::BreakOnUnhandledErrors => ErrorTrapping::BreakOnUnhandledErrors,
                };
                let result = vm
                    .set_error_trapping(trapping)
                    .map(|()| Reply::Done)
                    .map_err(|error| (ErrorCode::Unsupported, error.to_string()));
                (result, Flow::Stay)
            }
            Command::ConfigurationDone => {
                self.configured = true;
                (Ok(Reply::Done), Flow::Stay)
            }
            Command::Pause => {
                if !paused {
                    self.pause_requested = true;
                    self.pause.request();
                }
                (Ok(Reply::Done), Flow::Stay)
            }
            Command::Continue | Command::StepIn | Command::StepOver | Command::StepOut
                if !paused =>
            {
                (not_paused(), Flow::Stay)
            }
            Command::Continue => (
                Ok(Reply::Done),
                Flow::Resume(Resume::Step(DebugStep::Continue)),
            ),
            Command::StepIn => (Ok(Reply::Done), Flow::Resume(Resume::Step(DebugStep::Into))),
            Command::StepOver => (Ok(Reply::Done), Flow::Resume(Resume::Step(DebugStep::Over))),
            Command::StepOut => (Ok(Reply::Done), Flow::Resume(Resume::Step(DebugStep::Out))),
            Command::StackTrace if paused => (Ok(self.stack_trace(vm)), Flow::Stay),
            Command::Scopes { frame } if paused => (self.scopes(frame), Flow::Stay),
            Command::Variables {
                reference,
                start,
                count,
            } if paused => (
                self.variables(vm, reference, Page::of(start, count)),
                Flow::Stay,
            ),
            Command::Evaluate {
                expression,
                frame,
                context,
            } if paused => {
                let result = self.evaluate(vm, &expression, frame, context);
                if std::mem::take(&mut self.ended) {
                    // `End` in the Immediate window ends the run at once and resets the
                    // project, as the VBE's Reset does (RUN-ON-WINDOWS Q7b).
                    self.reset = true;
                    (result, Flow::Resume(Resume::Terminate))
                } else {
                    (result, Flow::Stay)
                }
            }
            // No VBA runs: the VBE's design mode, where the Immediate window and Watches still
            // run input (RUN-ON-WINDOWS Q7 after Reset, Q7f).
            Command::Evaluate {
                expression,
                frame: None,
                context,
            } if !self.running => {
                let result = self.evaluate_idle(vm, expression.trim(), context);
                if std::mem::take(&mut self.ended) {
                    self.reset = true;
                }
                (result, Flow::Stay)
            }
            Command::EvaluateWatch {
                context,
                expression,
            } if paused || !self.running => {
                let result = self.evaluate_watch(vm, context.trim(), expression.trim());
                if std::mem::take(&mut self.ended) {
                    self.reset = true;
                    if paused {
                        (result, Flow::Resume(Resume::Terminate))
                    } else {
                        (result, Flow::Stay)
                    }
                } else {
                    (result, Flow::Stay)
                }
            }
            Command::SetVariable {
                reference,
                variable,
                value,
            } if paused => (
                self.set_variable(vm, reference, &variable, &value),
                Flow::Stay,
            ),
            Command::SetExpression {
                expression,
                value,
                frame,
            } if paused => {
                let result = self.frame_of(vm, frame).and_then(|frame| {
                    let target = expression.trim();
                    self.assign(vm, frame, target, &value, target)
                });
                (result, Flow::Stay)
            }
            Command::StackTrace
            | Command::Scopes { .. }
            | Command::Variables { .. }
            | Command::Evaluate { .. }
            | Command::EvaluateWatch { .. }
            | Command::SetVariable { .. }
            | Command::SetExpression { .. } => (not_paused(), Flow::Stay),
            // The VBE's Reset: a stopped or running run ends as after `End`, and a run not
            // yet started does not start. A host between calls has no run to end.
            Command::Terminate => {
                self.reset = true;
                if paused {
                    (Ok(Reply::Done), Flow::Resume(Resume::Terminate))
                } else {
                    if self.running || !self.configured {
                        self.terminate_requested = true;
                        self.pause.request();
                    }
                    (Ok(Reply::Done), Flow::Stay)
                }
            }
            Command::Disconnect => {
                self.respond(id, Ok(Reply::Done));
                self.detach(vm);
                return Flow::Resume(Resume::Step(DebugStep::Continue));
            }
        };
        self.respond(id, result);
        // An Immediate line broke and is over: the stop it was typed at is current again.
        if std::mem::take(&mut self.announce_again)
            && let Some(stopped) = self.announced.clone()
        {
            self.event(Event::Stopped(stopped));
        }
        flow
    }

    fn set_breakpoints(
        &mut self,
        vm: &mut Vm3<'_>,
        module: u64,
        revision: &str,
        requested: &[SourceBreakpoint],
    ) -> Vec<BreakpointState> {
        for placed in self.breakpoints.remove(&module).unwrap_or_default() {
            if let Some(at) = placed.at {
                let still_used = self
                    .breakpoints
                    .values()
                    .flatten()
                    .any(|other| other.at == Some(at));
                if !still_used {
                    vm.clear_breakpoint(at);
                }
            }
        }
        let target = self.source(module).and_then(|source| {
            let map = self.map(source.unit)?;
            let index = map.module_index(&source.name)?;
            Some((source.unit, map, index))
        });
        let mut placed = Vec::new();
        let mut states = Vec::new();
        for breakpoint in requested {
            let id = self.next_breakpoint;
            self.next_breakpoint += 1;
            let resolution = match &target {
                None => SourceResolution::Unbound(UnboundReason::UnknownModule),
                Some((_, map, index)) => {
                    let index = *index;
                    let compiled = map.modules[index as usize].revision;
                    let name = &map.modules[index as usize].name;
                    if !self.names_compiled(module, revision, compiled) {
                        SourceResolution::Unbound(UnboundReason::RevisionMismatch { compiled })
                    } else {
                        match breakpoint.column {
                            Some(column) if column > 1 => {
                                let source = &map.modules[index as usize];
                                let start = source
                                    .line_starts
                                    .get(breakpoint.line.saturating_sub(1) as usize)
                                    .copied()
                                    .unwrap_or(u32::MAX);
                                map.resolve_offset(name, compiled, start.saturating_add(column - 1))
                            }
                            _ => map.resolve_line(name, compiled, breakpoint.line),
                        }
                    }
                }
            };
            let (at, state) = match (resolution, &target) {
                (SourceResolution::Bound(bound), Some((unit, map, _))) => {
                    let unit = *unit;
                    let at = CodeLocation {
                        unit,
                        func: bound.at.func,
                        block: bound.entry,
                    };
                    if vm.set_breakpoint(at) {
                        (
                            Some(at),
                            BreakpointState {
                                id,
                                verified: true,
                                range: location_of(&self.sources, unit, map, bound.span),
                                message: None,
                            },
                        )
                    } else {
                        (
                            None,
                            BreakpointState {
                                id,
                                verified: false,
                                range: None,
                                message: Some("the runtime has no statement entry here".into()),
                            },
                        )
                    }
                }
                (SourceResolution::Unbound(reason), _) => (
                    None,
                    BreakpointState {
                        id,
                        verified: false,
                        range: None,
                        message: Some(unbound_message(reason)),
                    },
                ),
                (SourceResolution::Bound(_), None) => (
                    None,
                    BreakpointState {
                        id,
                        verified: false,
                        range: None,
                        message: Some(unbound_message(UnboundReason::UnknownModule)),
                    },
                ),
            };
            let state = if breakpoint.condition.is_some() || breakpoint.hit_condition.is_some() {
                BreakpointState {
                    message: Some(
                        "conditions and hit counts are not supported yet; it stops every time"
                            .into(),
                    ),
                    ..state
                }
            } else {
                state
            };
            placed.push(Placed { id, at });
            states.push(state);
        }
        self.breakpoints.insert(module, placed);
        states
    }

    /// Per line of `line..=end_line`, the statement a line breakpoint there binds to when that
    /// statement starts on the line.
    fn breakpoint_locations(
        &self,
        vm: &Vm3<'_>,
        module: u64,
        revision: &str,
        line: u32,
        end_line: Option<u32>,
    ) -> Reply {
        let end_line = end_line.unwrap_or(line).max(line);
        let mut ranges: Vec<Range> = Vec::new();
        let target = self.source(module).and_then(|source| {
            let map = self.map(source.unit)?;
            let index = map.module_index(&source.name)?;
            Some((source.unit, map, index))
        });
        if let Some((unit, map, index)) = target {
            let compiled = map.modules[index as usize].revision;
            if self.names_compiled(module, revision, compiled) {
                for at in map.module_statements(index) {
                    let Some(statement) = map.statement(at) else {
                        continue;
                    };
                    let Some(range) = location_of(&self.sources, unit, &map, statement.span) else {
                        continue;
                    };
                    let breakable = vm.debug_breakable(CodeLocation {
                        unit,
                        func: at.func,
                        block: statement.entry,
                    });
                    let first_on_line = ranges.last().is_none_or(|last| last.line != range.line);
                    if breakable && first_on_line && (line..=end_line).contains(&range.line) {
                        ranges.push(range);
                    }
                }
            }
        }
        Reply::Locations { ranges }
    }

    fn handle(&mut self, handle: Handle) -> u64 {
        let pause = self.stopped.map_or(0, |stop| stop.pause);
        self.handles.push(handle);
        (pause << 32) | self.handles.len() as u64
    }

    fn lookup(&self, id: u64) -> Result<Handle, (ErrorCode, String)> {
        let pause = self.stopped.map_or(0, |stop| stop.pause);
        let index = (id & 0xffff_ffff) as usize;
        if id >> 32 != pause || index == 0 {
            return Err((
                ErrorCode::StaleHandle,
                "the handle belongs to an earlier pause".into(),
            ));
        }
        self.handles
            .get(index - 1)
            .cloned()
            .ok_or((ErrorCode::StaleHandle, "unknown handle".into()))
    }

    fn map(&self, unit: usize) -> Option<Shared<'p, SourceMap>> {
        self.maps.get(unit).cloned().flatten()
    }

    fn module_infos(&self) -> Vec<ModuleInfo> {
        let programs: Vec<&CalcProgram> = self.programs.iter().map(|program| &**program).collect();
        module_infos(&programs, &self.sources)
    }

    /// The module with [`ModuleInfo::id`] `id`.
    /// Whether the client's lines, in a text of `revision`, are the lines module `module`
    /// compiled from (revision `compiled`): the compiled text's, or the module's text as the
    /// host gave it, a class file whose export header the compiler read as blank lines.
    fn names_compiled(&self, module: u64, revision: &str, compiled: SourceRevision) -> bool {
        revision == format!("{:016x}:{}", compiled.hash, compiled.len)
            || self
                .source(module)
                .is_some_and(|source| revision == revision_text(&source.text))
    }

    fn source(&self, id: u64) -> Option<&ModuleSource> {
        let index = usize::try_from(id.checked_sub(1)?).ok()?;
        self.sources.get(index)
    }

    fn frame_name(&self, frame: &DebugFrame) -> String {
        self.function_name(frame.at.unit, frame.at.func)
    }

    /// `Module.Procedure` for a procedure of linked unit `unit`.
    fn function_name(&self, unit: usize, func: FuncId) -> String {
        let program = self.programs.get(unit);
        let name = program
            .and_then(|program| program.funcs.get(func.0))
            .map_or("?", |func| func.name.as_str());
        let map = self.map(unit);
        let module = map
            .as_deref()
            .and_then(|map| {
                let source = map.func(func)?;
                map.modules.get(source.module() as usize)
            })
            .map(|module| module.name.as_str());
        match module {
            Some(module) if !name.contains('.') => format!("{module}.{name}"),
            _ => name.to_string(),
        }
    }

    /// [`Self::function_name`] as the Watch dialog spells a context: a property's procedures
    /// are `Size(Get)` and `Size(Let)` there (rvf7 Q3), though `Size` in the Call Stack.
    fn watch_name(&self, unit: usize, func: FuncId) -> String {
        let name = self.function_name(unit, func);
        let procedure = self
            .programs
            .get(unit)
            .and_then(|program| program.funcs.get(func.0));
        let kind = match procedure.map(|procedure| procedure.kind) {
            Some(ProcedureKind::PropertyGet) => "Get",
            Some(ProcedureKind::PropertyLet) => "Let",
            Some(ProcedureKind::PropertySet) => "Set",
            _ => return name,
        };
        format!("{name}({kind})")
    }

    fn stack_trace(&mut self, vm: &Vm3<'_>) -> Reply {
        let frames = vm.debug_frames();
        let mut out = Vec::with_capacity(frames.len());
        for (depth, frame) in frames.iter().enumerate() {
            // An Immediate line's own frame (its function is not the unit's): the VBE shows
            // `[<Debug Window>]` in place of the row below the procedure it called.
            if frame.at.func.0 >= self.programs[frame.at.unit].funcs.len() {
                if out.last().is_some_and(|row: &Frame| row.id == 0) {
                    out.pop();
                }
                out.push(Frame {
                    id: 0,
                    name: "[<Debug Window>]".into(),
                    range: None,
                });
                continue;
            }
            let range = self.map(frame.at.unit).and_then(|map| {
                let statement = if depth == 0 {
                    map.statement_entered_at(frame.at.func, frame.at.block)
                        .or_else(|| map.statement_of_block(frame.at.func, frame.at.block))
                } else {
                    map.statement_of_block(frame.at.func, frame.at.block)
                }?;
                location_of(
                    &self.sources,
                    frame.at.unit,
                    &map,
                    map.statement(statement)?.span,
                )
            });
            let project = &self.programs[frame.at.unit].unit_name;
            let name = format!("{project}.{}", self.frame_name(frame));
            let id = self.handle(Handle::Frame(*frame));
            out.push(Frame { id, name, range });
            // The VBE's Call Stack has this row below each VBA procedure's (RUN-ON-WINDOWS Q5b,
            // Q6a), the procedure's caller being VBA or not.
            out.push(Frame {
                id: 0,
                name: "[<Non-Basic Code>]".into(),
                range: None,
            });
        }
        Reply::StackTrace { frames: out }
    }

    fn scopes(&mut self, frame: u64) -> Result<Reply, (ErrorCode, String)> {
        let Handle::Frame(frame) = self.lookup(frame)? else {
            return Err((ErrorCode::BadRequest, "not a frame id".into()));
        };
        // The VBE's Locals window: a standard module's variables are a row in it.
        let locals = self.handle(Handle::Locals(frame));
        Ok(Reply::Scopes {
            scopes: vec![Scope {
                name: "Locals".into(),
                reference: locals,
            }],
        })
    }

    fn frame_variables(&self, frame: &DebugFrame) -> Vec<SourceVariable> {
        self.map(frame.at.unit)
            .and_then(|map| Some(map.func(frame.at.func)?.proc.variables.clone()))
            .unwrap_or_default()
    }

    fn module_variables(&self, frame: &DebugFrame) -> Vec<SourceVariable> {
        let Some(map) = self.map(frame.at.unit) else {
            return Vec::new();
        };
        let module = map.func(frame.at.func).map(|source| source.module());
        map.module_variables
            .iter()
            .filter(|(owner, _)| Some(*owner) == module)
            .map(|(_, variable)| variable.clone())
            .collect()
    }

    fn declared(&self, frame: &DebugFrame, variable: &SourceVariable) -> String {
        if let Some(object_type) = &variable.object_type {
            return object_type.clone();
        }
        let program = &*self.programs[frame.at.unit];
        let declared = match variable.slot {
            SourceSlot::Local(local) => program
                .funcs
                .get(frame.at.func.0)
                .and_then(|func| func.locals.get(local))
                .map(|local| values::declared_type_name(program, &local.ty)),
            SourceSlot::Global(global) => program
                .globals
                .get(global)
                .map(|global| values::declared_type_name(program, &global.ty)),
        };
        declared.unwrap_or_else(|| "Variant".into())
    }

    fn stored<'v>(vm: &'v Vm3<'_>, frame: &DebugFrame, slot: SourceSlot) -> Option<&'v Variant> {
        match slot {
            SourceSlot::Local(local) => vm.debug_local(frame, local),
            SourceSlot::Global(global) => vm.debug_global(frame.at.unit, global),
        }
    }

    /// Show `value`; a value with children gets a reference that walks `path` from `root`.
    #[expect(
        clippy::too_many_arguments,
        reason = "a row's label, value and type, and where its children are read"
    )]
    fn show(
        &mut self,
        vm: &Vm3<'_>,
        label: Label,
        value: Option<&Variant>,
        declared: String,
        frame: &DebugFrame,
        root: &Root,
        path: Vec<Step>,
    ) -> Variable {
        let Label { name, expression } = label;
        let Some(value) = value else {
            return Variable {
                name,
                value: "<not available>".into(),
                type_name: declared,
                reference: 0,
                evaluate_name: expression,
                indexed: None,
            };
        };
        let class = vm.debug_object_type_name(&deref(value.clone()));
        let (text, mut type_name) = values::describe(value, &declared, class.as_deref());
        // Without a declaration (an evaluated value) a record's type names the type.
        if declared.is_empty()
            && class.is_none()
            && let Some(fields) = fields(value, &self.maps)
        {
            type_name = fields.type_name;
        }
        let reference = if has_children(value, &self.maps) {
            self.handle(Handle::Children(Opened {
                frame: *frame,
                root: root.clone(),
                path,
                declared: declared.clone(),
                label: name.clone(),
                name: expression.clone(),
            }))
        } else {
            0
        };
        // A row that opens shows no value (RUN-ON-WINDOWS Q6b-c: arrays, objects).
        let text = if reference == 0 { text } else { String::new() };
        Variable {
            name,
            value: text,
            type_name,
            reference,
            evaluate_name: expression,
            indexed: element_count(value),
        }
    }

    /// Show a variable of the frame; `expression` names it there.
    fn read(
        &mut self,
        vm: &Vm3<'_>,
        frame: &DebugFrame,
        variable: &SourceVariable,
        expression: Option<String>,
    ) -> Variable {
        let declared = self.declared(frame, variable);
        let value = Self::stored(vm, frame, variable.slot);
        self.show(
            vm,
            Label {
                name: variable.name.clone(),
                expression,
            },
            value,
            declared,
            frame,
            &Root::Slot(variable.slot),
            Vec::new(),
        )
    }

    fn variables(
        &mut self,
        vm: &Vm3<'_>,
        reference: u64,
        page: Page,
    ) -> Result<Reply, (ErrorCode, String)> {
        let (frame, list) = match self.lookup(reference)? {
            Handle::Locals(frame) => {
                return Ok(Reply::Variables {
                    variables: self.locals(vm, frame),
                });
            }
            Handle::Module(frame) => (frame, self.module_variables(&frame)),
            Handle::Children(opened) => return Ok(self.children(vm, &opened, page)),
            Handle::Frame(_) => {
                return Err((ErrorCode::BadRequest, "not a variables reference".into()));
            }
        };
        // A module variable that a local of the same name hides is named through its module:
        // the VBE compiles `Shapes.n` there and reaches the module's own, Private or not
        // (dap1 RUN-ON-WINDOWS P2).
        let hidden: Vec<String> = self
            .frame_variables(&frame)
            .into_iter()
            .map(|variable| variable.name)
            .collect();
        let module = self.module_name(&frame);
        Ok(Reply::Variables {
            variables: list
                .iter()
                .map(|variable| {
                    let expression = if hidden
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(&variable.name))
                    {
                        module
                            .as_ref()
                            .map(|module| format!("{module}.{}", variable.name))
                    } else {
                        Some(variable.name.clone())
                    };
                    self.read(vm, &frame, variable, expression)
                })
                .collect(),
        })
    }

    /// The VBE's Locals window for `frame` (RUN-ON-WINDOWS Q6b-c): the Statics, a standard
    /// module's row, then the parameters and variables in declaration order, the function
    /// result last, then the variables an edit declared while the frame was paused in a call
    /// (J11).
    fn locals(&mut self, vm: &Vm3<'_>, frame: DebugFrame) -> Vec<Variable> {
        let (statics, mut rest): (Vec<_>, Vec<_>) = self
            .frame_variables(&frame)
            .into_iter()
            .partition(|variable| variable.kind == SourceVariableKind::Static);
        let added = vm.debug_added(&frame);
        let position = |variable: &SourceVariable| match variable.slot {
            SourceSlot::Local(local) => added.iter().position(|&at| at == local),
            SourceSlot::Global(_) => None,
        };
        // A stable sort: the declared ones keep their order, the added ones follow.
        rest.sort_by_key(|variable| position(variable).map_or(0, |at| at + 1));
        let mut rows: Vec<Variable> = statics
            .iter()
            .map(|variable| self.read(vm, &frame, variable, Some(variable.name.clone())))
            .collect();
        rows.extend(self.module_row(&frame));
        for variable in &rest {
            rows.push(self.read(vm, &frame, variable, Some(variable.name.clone())));
        }
        rows
    }

    /// The name of `frame`'s module when it is a standard module.
    fn module_name(&self, frame: &DebugFrame) -> Option<String> {
        let map = self.map(frame.at.unit)?;
        let module = map
            .modules
            .get(map.func(frame.at.func)?.module() as usize)?;
        (!module.class_module).then(|| module.name.clone())
    }

    /// The Locals window's row for the variables of `frame`'s module when it is a standard
    /// module: `DbgLocals | | DbgLocals/DbgLocals`.
    fn module_row(&mut self, frame: &DebugFrame) -> Option<Variable> {
        let name = self.module_name(frame)?;
        let reference = if self.module_variables(frame).is_empty() {
            0
        } else {
            self.handle(Handle::Module(*frame))
        };
        Some(Variable {
            type_name: format!("{name}/{name}"),
            name,
            value: String::new(),
            reference,
            evaluate_name: None,
            indexed: None,
        })
    }

    fn children(&mut self, vm: &Vm3<'_>, opened: &Opened, page: Page) -> Reply {
        let Opened {
            frame,
            root: from,
            path,
            declared,
            label,
            name,
        } = opened;
        let root = match from {
            Root::Slot(slot) => Self::stored(vm, frame, *slot),
            Root::Value(value) => Some(&**value),
        };
        let Some(root) = root else {
            return Reply::Variables {
                variables: Vec::new(),
            };
        };
        let mut owned: Option<Variant> = None;
        for &next in path {
            match step(owned.as_ref().unwrap_or(root), next, &self.maps) {
                Some(value) => owned = Some(value),
                None => {
                    return Reply::Variables {
                        variables: Vec::new(),
                    };
                }
            }
        }
        let value = owned.as_ref().unwrap_or(root);
        let variables = children(value, label, declared, &self.maps, page)
            .into_iter()
            .map(|(child, next, item, item_declared)| {
                let mut item_path = path.clone();
                item_path.push(next);
                let expression = name.as_ref().map(|parent| match next {
                    Step::Field(_) => format!("{parent}.{child}"),
                    Step::Element(_) => format!("{parent}{}", &child[label.len()..]),
                    Step::Item(index) => format!("{parent}.Item({})", index + 1),
                });
                let label = Label {
                    name: child,
                    expression,
                };
                self.show(
                    vm,
                    label,
                    Some(&item),
                    item_declared,
                    frame,
                    from,
                    item_path,
                )
            })
            .collect();
        Reply::Variables { variables }
    }

    /// Compile the edited modules' units again and go on with the new code where the VM
    /// allows it (edit and continue).
    fn apply_edits(
        &mut self,
        vm: &mut Vm3<'_>,
        edits: &[ModuleEdit],
    ) -> Result<Reply, (ErrorCode, String)> {
        let mut by_unit: Vec<(usize, Vec<(usize, &str)>)> = Vec::new();
        for edit in edits {
            let index = usize::try_from(edit.module)
                .ok()
                .and_then(|id| id.checked_sub(1))
                .filter(|&index| index < self.sources.len())
                .ok_or((
                    ErrorCode::UnknownModule,
                    format!("no module {}", edit.module),
                ))?;
            let unit = self.sources[index].unit;
            match by_unit.iter_mut().find(|(owner, _)| *owner == unit) {
                Some((_, list)) => list.push((index, &edit.text)),
                None => by_unit.push((unit, vec![(index, &edit.text)])),
            }
        }
        // Compile every unit before the run takes any of them, so a failure anywhere leaves
        // all the code as it was (cvr1 finding 6).
        let mut compiled = Vec::with_capacity(by_unit.len());
        for (unit, list) in &by_unit {
            let named: Vec<(&str, &str)> = list
                .iter()
                .map(|&(index, text)| (self.sources[index].name.as_str(), text))
                .collect();
            let linked = self.programs[*unit].clone();
            let compiler = self.compiler.as_mut().ok_or((
                ErrorCode::Unsupported,
                "this host compiles no edits".to_string(),
            ))?;
            let (program, map) = compiler
                .compile_edit(*unit, &named, &linked)
                .map_err(|message| (ErrorCode::Compile, message))?;
            compiled.push((program, map));
        }
        let stop_at = self.stop_after_edit(vm, &by_unit, &compiled);
        let funcs = vm
            .debug_replace_programs(
                by_unit
                    .iter()
                    .zip(&compiled)
                    .map(|((unit, _), (program, map))| (*unit, program.clone(), map))
                    .collect(),
                stop_at,
            )
            .map_err(|error| {
                let code = match error {
                    EditError::NeedsReset(_) => ErrorCode::NeedsReset,
                    EditError::Malformed(_) => ErrorCode::BadRequest,
                };
                (code, error.to_string())
            })?;
        let mut changed = Vec::new();
        for (((unit, list), (program, map)), funcs) in by_unit.into_iter().zip(compiled).zip(funcs)
        {
            let named: Vec<(&str, &str)> = list
                .iter()
                .map(|&(index, text)| (self.sources[index].name.as_str(), text))
                .collect();
            if let Some(compiler) = self.compiler.as_mut() {
                compiler.edited(unit, &named);
            }
            self.programs[unit] = Shared::Edited(Rc::new(program));
            if let Some(slot) = self.maps.get_mut(unit) {
                *slot = Some(Shared::Edited(Rc::new(map)));
            }
            for (index, text) in list {
                self.sources[index].text = text.to_string();
            }
            // The compiler's own procedures (`__vba_global_initialize`) are no one's edit.
            for func in funcs {
                let hidden = self.programs[unit]
                    .funcs
                    .get(func.0)
                    .is_some_and(|func| func.name.starts_with("__vba_"));
                if !hidden {
                    changed.push(self.function_name(unit, func));
                }
            }
        }
        self.rebind_watches(vm);
        Ok(Reply::Edited {
            changed,
            modules: self.module_infos(),
        })
    }

    /// Where the stop goes in edited code: the statement on the line it was on, that line
    /// followed through the edit of its module's text (RUN-ON-WINDOWS Q8a-d, j). On an
    /// unchanged line it keeps its column (a line with several statements); on an edited line
    /// it is the line's first statement.
    fn stop_after_edit(
        &self,
        vm: &Vm3<'_>,
        by_unit: &[(usize, Vec<(usize, &str)>)],
        compiled: &[(CalcProgram, SourceMap)],
    ) -> Option<calcvba_ir::BlockId> {
        let at = vm.debug_stopped()?.at;
        let position = by_unit.iter().position(|(owner, _)| *owner == at.unit)?;
        let old_map = self.map(at.unit)?;
        let statement = old_map
            .statement_entered_at(at.func, at.block)
            .or_else(|| old_map.statement_of_block(at.func, at.block))?;
        let span = old_map.statement(statement)?.span;
        let old_module = old_map.modules.get(span.module as usize)?;
        let index = self.sources.iter().position(|source| {
            source.unit == at.unit && source.name.eq_ignore_ascii_case(&old_module.name)
        })?;
        let old_text = self.sources[index].text.as_str();
        let new_text = by_unit[position]
            .1
            .iter()
            .find(|(edited, _)| *edited == index)
            .map_or(old_text, |(_, text)| *text);
        let line = old_module.line_of(span.start);
        let new_line = follow_line(old_text, new_text, line)?;
        let (_, new_map) = &compiled[position];
        let new_module = new_map
            .modules
            .iter()
            .find(|module| module.name.eq_ignore_ascii_case(&old_module.name))?;
        let resolution = if old_text.lines().nth(line as usize - 1)
            == new_text.lines().nth(new_line as usize - 1)
        {
            // An unchanged line keeps the column: the same statement of a line with several.
            let column = span.start - old_module.line_starts.get(line as usize - 1)?;
            let new_start = new_module.line_starts.get(new_line as usize - 1)?;
            new_map.resolve_offset(&new_module.name, new_module.revision, new_start + column)
        } else {
            new_map.resolve_line(&new_module.name, new_module.revision, new_line)
        };
        match resolution {
            SourceResolution::Bound(bound) if bound.at.func == at.func => Some(bound.entry),
            _ => None,
        }
    }

    /// Evaluate `expression` in a frame. A variable name in scope reads its storage; other text
    /// goes to the host's compiler: a watch or hover as an expression, a repl line as an
    /// Immediate-window statement (or, when it is no statement, as an expression).
    fn evaluate(
        &mut self,
        vm: &mut Vm3<'_>,
        expression: &str,
        frame: Option<u64>,
        context: EvaluateContext,
    ) -> Result<Reply, (ErrorCode, String)> {
        let frame = self.frame_of(vm, frame)?;
        let value = self.evaluate_in(vm, frame, expression.trim(), context)?;
        Ok(Reply::Evaluate { value })
    }

    /// The value the Watches window shows for `text` in the Watch dialog's `context`
    /// (RUN-ON-WINDOWS jzs1 Q6d, Q7e-f; jzs2 J9, J12d).
    fn evaluate_watch(
        &mut self,
        vm: &mut Vm3<'_>,
        context: &str,
        text: &str,
    ) -> Result<Reply, (ErrorCode, String)> {
        let watch = EvaluateContext::Watch;
        // (All Modules): what the project makes public, whatever is stopped.
        if context.is_empty() {
            if self.stopped.is_none() {
                return self.evaluate_idle(vm, text, watch);
            }
            let value = self.evaluate_in_project(vm, text)?;
            return Ok(Reply::Evaluate { value });
        }
        let contexts = self
            .watch_contexts(context)
            .map_err(|message| (ErrorCode::BadRequest, message))?;
        let value = match contexts.first() {
            Some(WatchContext::Module(unit, name)) => {
                let (unit, name) = (*unit, name.clone());
                self.evaluate_in_module(vm, unit, &name, text)?
            }
            _ => {
                let frame = vm
                    .debug_frames()
                    .into_iter()
                    .find(|frame| {
                        contexts.iter().any(|context| {
                            matches!(context, WatchContext::Procedure(unit, func)
                                if *unit == frame.at.unit && *func == frame.at.func)
                        })
                    })
                    .ok_or_else(out_of_context)?;
                self.evaluate_in(vm, frame, text, watch)?
            }
        };
        Ok(Reply::Evaluate { value })
    }

    /// Evaluate a watch in module `name` of unit `unit` (All Procedures): what a standard
    /// module sees, whatever VBA is stopped in; an object's module through its newest
    /// procedure on the call stack.
    fn evaluate_in_module(
        &mut self,
        vm: &mut Vm3<'_>,
        unit: usize,
        name: &str,
        text: &str,
    ) -> Result<Variable, (ErrorCode, String)> {
        let no_source = || (ErrorCode::Unsupported, "the module has no source".into());
        let map = self.map(unit).ok_or_else(no_source)?;
        let module = map.module_index(name).ok_or_else(no_source)?;
        if map.modules[module as usize].class_module {
            let frame = vm
                .debug_frames()
                .into_iter()
                .find(|frame| {
                    frame.at.unit == unit
                        && map
                            .func(frame.at.func)
                            .is_some_and(|source| source.module() == module)
                })
                .ok_or_else(out_of_context)?;
            let own: Vec<String> = self
                .frame_variables(&frame)
                .into_iter()
                .map(|variable| variable.name)
                .collect();
            if names_any(text, &own) {
                return Err(not_defined());
            }
            return self.evaluate_in(vm, frame, text, EvaluateContext::Watch);
        }
        // What has children is read from a module variable's storage, not from a frame.
        let frame = no_frame(unit);
        let variable = map
            .module_variables
            .iter()
            .find(|(owner, variable)| *owner == module && variable.name.eq_ignore_ascii_case(text))
            .map(|(_, variable)| variable.clone());
        if let Some(variable) = variable {
            return Ok(self.read(vm, &frame, &variable, Some(text.to_string())));
        }
        let own = self.programs[unit].clone();
        let base = vm.debug_input_base(unit, &own);
        let (func, code) = self.compile_module_watch(unit, name, text, &base)?;
        let outcome = vm.debug_execute_in_module(unit, func, code);
        let value = Self::outcome(&mut self.ended, outcome)?.ok_or_else(not_defined)?;
        Ok(self.show_value(vm, unit, text, value))
    }

    /// Evaluate a watch at a stop for no module (All Modules): it sees what the host's project
    /// makes public, and neither the stopped procedure's variables nor any module's Private
    /// ones (rvf7 Q1).
    fn evaluate_in_project(
        &mut self,
        vm: &mut Vm3<'_>,
        text: &str,
    ) -> Result<Variable, (ErrorCode, String)> {
        let unit = self.project_unit()?;
        let own = self.programs[unit].clone();
        let base = vm.debug_input_base(unit, &own);
        let code = self.compile_project_watch(unit, text, &base)?;
        let outcome = vm.debug_execute_in_module(unit, FuncId(0), code);
        let value = Self::outcome(&mut self.ended, outcome)?.ok_or_else(not_defined)?;
        Ok(self.show_value(vm, unit, text, value))
    }

    /// The linked unit of the host's own project.
    fn project_unit(&self) -> Result<usize, (ErrorCode, String)> {
        let unit = self
            .compiler
            .as_ref()
            .ok_or((ErrorCode::Unsupported, NO_WATCHES.to_string()))?
            .project_unit();
        if unit < self.programs.len() {
            Ok(unit)
        } else {
            Err((ErrorCode::Unsupported, format!("no linked unit {unit}")))
        }
    }

    /// Compile a watch for no procedure in unit `unit`, whose program is `program`: a name the
    /// project does not make public is not defined.
    fn compile_project_watch(
        &mut self,
        unit: usize,
        expression: &str,
        program: &CalcProgram,
    ) -> Result<FrameCode, (ErrorCode, String)> {
        let compiler = self
            .compiler
            .as_mut()
            .ok_or_else(|| (ErrorCode::Unsupported, NO_WATCHES.to_string()))?;
        let code = compiler
            .compile_in_project(unit, program, FrameInput::Watch(expression))
            .map_err(|error| match &error {
                FrameCompileError::Compile(compile)
                    if matches!(compile.error.error, BindError::InvalidUseOfMe) =>
                {
                    (ErrorCode::Evaluation, ME_WITHOUT_MODULE.to_string())
                }
                _ => watch_compile_error(error),
            })?;
        let own = &code.program.funcs[code.func.0].locals;
        if (0..own.len()).any(|local| Some(local) != code.value) {
            return Err(not_defined());
        }
        Ok(code)
    }

    /// A watch's value as the IDE shows it; what it holds is read from the value itself, not
    /// from a frame.
    fn show_value(&mut self, vm: &Vm3<'_>, unit: usize, text: &str, value: Variant) -> Variable {
        let value = Rc::new(value);
        let root = Root::Value(Rc::clone(&value));
        let label = Label {
            name: text.to_string(),
            expression: Some(text.to_string()),
        };
        self.show(
            vm,
            label,
            Some(&value),
            String::new(),
            &no_frame(unit),
            &root,
            Vec::new(),
        )
    }

    /// The frame a request names, or the top frame.
    fn frame_of(
        &self,
        vm: &Vm3<'_>,
        frame: Option<u64>,
    ) -> Result<DebugFrame, (ErrorCode, String)> {
        match frame {
            Some(id) => match self.lookup(id)? {
                Handle::Frame(frame) => Ok(frame),
                _ => Err((ErrorCode::BadRequest, "not a frame id".into())),
            },
            None => vm
                .debug_frames()
                .first()
                .copied()
                .ok_or((ErrorCode::NotPaused, "no frame".to_string())),
        }
    }

    /// Compile debugger input in `frame` with the host's compiler.
    fn compile_input(
        &mut self,
        vm: &Vm3<'_>,
        frame: &DebugFrame,
        input: FrameInput<'_>,
    ) -> Result<FrameCode, FrameCompileError> {
        let (unit, func) = (frame.at.unit, frame.at.func);
        // With the numbering the unit runs with now: at a stop nested in an Immediate line,
        // the members that line uses come first (cvr1 12:19 finding 8).
        let own = self.programs[unit].clone();
        let program = vm.debug_input_base(unit, &own);
        let Some(map) = self.map(unit) else {
            return Err(FrameCompileError::Unsupported(
                "the frame has no source".into(),
            ));
        };
        let Some(compiler) = self.compiler.as_mut() else {
            return Err(FrameCompileError::Unsupported(NO_WATCHES.into()));
        };
        compiler.compile_in_frame(unit, &program, &map, func, input)
    }

    /// Run compiled input in `frame`: a watch's value, or `None` for a statement. Input that
    /// ran `End` gives no value and ends the run when the request is answered.
    fn execute(
        &mut self,
        vm: &mut Vm3<'_>,
        frame: &DebugFrame,
        code: FrameCode,
    ) -> Result<Option<Variant>, (ErrorCode, String)> {
        Self::outcome(&mut self.ended, vm.debug_execute(frame, code))
    }

    /// [`Self::execute`] for an Immediate line: a procedure it calls may break, nested in the
    /// current stop (RUN-ON-WINDOWS Q7c). This session answers that stop; when the line is
    /// over, the current stop is announced again.
    fn execute_immediate(
        &mut self,
        vm: &mut Vm3<'_>,
        frame: &DebugFrame,
        code: FrameCode,
    ) -> Result<Option<Variant>, (ErrorCode, String)> {
        let (stopped, announced, stops) = (self.stopped, self.announced.clone(), self.stops);
        let me: *mut Session<'p> = self;
        let host = Box::new(NestedHost(me.cast::<Session<'static>>()));
        let outcome = vm.debug_execute_nested(frame, code, host);
        if self.stops != stops {
            self.stopped = stopped;
            self.announced = announced;
            self.handles.clear();
            self.announce_again = true;
        }
        Self::outcome(&mut self.ended, outcome)
    }

    fn outcome(
        ended: &mut bool,
        outcome: Result<Option<Variant>, Vm3Error>,
    ) -> Result<Option<Variant>, (ErrorCode, String)> {
        match outcome {
            Ok(value) => Ok(value),
            Err(Vm3Error::Halted) => {
                *ended = true;
                Ok(None)
            }
            Err(Vm3Error::Fault(fault) | Vm3Error::EventAbort(fault)) => Err((
                ErrorCode::Evaluation,
                format!("Run-time error '{}': {}", fault.code, fault.message),
            )),
            Err(other) => Err((ErrorCode::Evaluation, other.to_string())),
        }
    }

    /// Evaluate `text` in `frame`. A variable name in scope reads its storage; other text goes
    /// to the host's compiler: a watch or hover as an expression, a repl line as an
    /// Immediate-window statement (or, when it is no statement, as an expression).
    fn evaluate_in(
        &mut self,
        vm: &mut Vm3<'_>,
        frame: DebugFrame,
        text: &str,
        context: EvaluateContext,
    ) -> Result<Variable, (ErrorCode, String)> {
        let uncreated = vm.debug_uncreated(&frame);
        let uncreated: Vec<String> = self
            .frame_variables(&frame)
            .into_iter()
            .filter(|variable| {
                matches!(variable.slot, SourceSlot::Local(local) if uncreated.contains(&local))
            })
            .map(|variable| variable.name)
            .collect();
        if names_any(text, &uncreated) {
            return Err((
                ErrorCode::Evaluation,
                "Compile error: Variable not yet created in this context".into(),
            ));
        }
        if context == EvaluateContext::Hover {
            return self.data_tip(vm, frame, text).ok_or((
                ErrorCode::Evaluation,
                format!("no data tip: a hover shows a variable's value, not {text}"),
            ));
        }
        let found = self
            .frame_variables(&frame)
            .into_iter()
            .chain(self.module_variables(&frame))
            .find(|variable| variable.name.eq_ignore_ascii_case(text));
        if let Some(variable) = found {
            return Ok(self.read(vm, &frame, &variable, Some(text.to_string())));
        }
        let code = if context == EvaluateContext::Repl {
            match self.compile_input(vm, &frame, FrameInput::Immediate(text)) {
                Err(FrameCompileError::Compile(error)) if !prints(text) => self
                    .compile_input(vm, &frame, FrameInput::Watch(text))
                    .map_err(|_| FrameCompileError::Compile(error)),
                compiled => compiled,
            }
        } else {
            let code = self
                .compile_input(vm, &frame, FrameInput::Watch(text))
                .map_err(watch_compile_error)?;
            if declares_names(&self.programs[frame.at.unit], frame.at.func, &code) {
                return Err(not_defined());
            }
            Ok(code)
        }
        .map_err(compile_error)?;
        let ran = if context == EvaluateContext::Repl {
            self.execute_immediate(vm, &frame, code)
        } else {
            self.execute(vm, &frame, code)
        };
        let value = match ran? {
            Some(value) => {
                let value = Rc::new(value);
                let root = Root::Value(Rc::clone(&value));
                let label = Label {
                    name: text.to_string(),
                    expression: Some(text.to_string()),
                };
                self.show(
                    vm,
                    label,
                    Some(&value),
                    String::new(),
                    &frame,
                    &root,
                    Vec::new(),
                )
            }
            // A statement: what it prints arrives as Immediate output.
            None => Variable {
                name: text.to_string(),
                value: String::new(),
                type_name: String::new(),
                reference: 0,
                evaluate_name: None,
                indexed: None,
            },
        };
        Ok(value)
    }

    /// Debugger input while no VBA runs (the VBE's design mode; RUN-ON-WINDOWS Q7 after
    /// Reset, Q7f): compiled for no procedure in the host's project, so it sees what the
    /// project makes public, and run on an empty stack. An Immediate line may stop in a
    /// procedure it calls (the VBE ran Q2c's `Recurse 2` so); this session answers that stop,
    /// and the stack shows `[<Debug Window>]` below the procedure. A watch runs no front end:
    /// nothing in it stops, and a name the project does not make public is
    /// `<Expression not defined in context>`. Hovers are break mode's Auto Data Tips only.
    fn evaluate_idle(
        &mut self,
        vm: &mut Vm3<'_>,
        text: &str,
        context: EvaluateContext,
    ) -> Result<Reply, (ErrorCode, String)> {
        if context == EvaluateContext::Hover {
            return Err((
                ErrorCode::NotPaused,
                "data tips show values in break mode only".into(),
            ));
        }
        let unit = self.project_unit()?;
        let program = self.programs[unit].clone();
        let repl = context == EvaluateContext::Repl;
        let code = if repl {
            let Some(compiler) = self.compiler.as_mut() else {
                return Err((ErrorCode::Unsupported, NO_WATCHES.into()));
            };
            let immediate =
                compiler.compile_in_project(unit, &program, FrameInput::Immediate(text));
            match immediate {
                Err(FrameCompileError::Compile(error)) if !prints(text) => self
                    .compile_project_watch(unit, text, &program)
                    .map_err(|_| compile_error(FrameCompileError::Compile(error)))?,
                compiled => compiled.map_err(compile_error)?,
            }
        } else {
            self.compile_project_watch(unit, text, &program)?
        };
        let host = repl.then(|| {
            let me: *mut Session<'p> = self;
            Box::new(NestedHost(me.cast::<Session<'static>>())) as Box<dyn DebugHost<'_> + '_>
        });
        let outcome = vm.debug_execute_idle(unit, code, host);
        // A stop in it is over; there is no stop to go back to.
        self.announced = None;
        let value = match Self::outcome(&mut self.ended, outcome)? {
            Some(value) => self.show_value(vm, unit, text, value),
            None => Variable {
                name: text.to_string(),
                value: String::new(),
                type_name: String::new(),
                reference: 0,
                evaluate_name: None,
                indexed: None,
            },
        };
        Ok(Reply::Evaluate { value })
    }

    /// The variable `name` of `frame` (a local, else a module variable).
    fn variable_named(&self, frame: &DebugFrame, name: &str) -> Option<SourceVariable> {
        self.frame_variables(frame)
            .into_iter()
            .chain(self.module_variables(frame))
            .find(|variable| variable.name.eq_ignore_ascii_case(name))
    }

    /// The VBE's Auto Data Tips: "the value of the variable over which your cursor is placed".
    /// `text` is a variable, or a path from one through fields (`p.x`, `c.total`) and array
    /// elements (`a(2)`, `m(i, 1)`, subscripts that are integers or variables). Everything is
    /// read from storage: no VBA runs, so no default member, property or function is called.
    fn data_tip(&mut self, vm: &Vm3<'_>, frame: DebugFrame, text: &str) -> Option<Variable> {
        let path = parse_path(text)?;
        let head = self.variable_named(&frame, &path.head)?;
        if path.steps.is_empty() {
            return Some(self.read(vm, &frame, &head, Some(text.to_string())));
        }
        let mut value = deref(Self::stored(vm, &frame, head.slot)?.clone());
        for step in &path.steps {
            value = match step {
                PathStep::Field(name) => {
                    fields(&value, &self.maps)?
                        .fields
                        .into_iter()
                        .find(|(field, _)| field.eq_ignore_ascii_case(name))?
                        .1
                }
                PathStep::Index(subscripts) => {
                    let mut numbers = Vec::with_capacity(subscripts.len());
                    for subscript in subscripts {
                        numbers.push(match subscript {
                            Subscript::Number(n) => *n,
                            Subscript::Name(name) => {
                                let variable = self.variable_named(&frame, name)?;
                                subscript_value(Self::stored(vm, &frame, variable.slot)?)?
                            }
                        });
                    }
                    element(&value, &numbers)?
                }
            };
            value = deref(value);
        }
        let value = Rc::new(value);
        let root = Root::Value(Rc::clone(&value));
        let label = Label {
            name: text.to_string(),
            expression: Some(text.to_string()),
        };
        Some(self.show(
            vm,
            label,
            Some(&value),
            String::new(),
            &frame,
            &root,
            Vec::new(),
        ))
    }

    /// Replace the VM's break watches with `watches`, each compiled in its procedure.
    fn set_break_watches(
        &mut self,
        vm: &mut Vm3<'_>,
        watches: &[BreakWatch],
    ) -> Vec<BreakpointState> {
        for watched in std::mem::take(&mut self.watches) {
            for id in watched.vm {
                vm.remove_break_watch(id);
            }
        }
        let mut states = Vec::with_capacity(watches.len());
        for watch in watches {
            let state = match self.add_break_watch(vm, watch) {
                Ok(installed) => {
                    let id = self.next_breakpoint;
                    self.next_breakpoint += 1;
                    self.watches.push(Watched {
                        id,
                        watch: watch.clone(),
                        vm: installed,
                    });
                    BreakpointState {
                        id,
                        verified: true,
                        range: None,
                        message: None,
                    }
                }
                Err(message) => BreakpointState {
                    id: 0,
                    verified: false,
                    range: None,
                    message: Some(message),
                },
            };
            states.push(state);
        }
        states
    }

    /// Compile again the break watches an edit took out of the VM (a watch's compiled form holds
    /// the program it was compiled for) and tell the adapter about each that no longer binds,
    /// or binds again, under the id it has.
    fn rebind_watches(&mut self, vm: &mut Vm3<'_>) {
        let mut watches = std::mem::take(&mut self.watches);
        for watched in &mut watches {
            let was = !watched.vm.is_empty();
            if was && watched.vm.iter().all(|id| vm.has_break_watch(*id)) {
                continue;
            }
            for id in std::mem::take(&mut watched.vm) {
                vm.remove_break_watch(id);
            }
            let (verified, message) = match self.add_break_watch(vm, &watched.watch) {
                Ok(installed) => {
                    watched.vm = installed;
                    (true, None)
                }
                Err(message) => (false, Some(message)),
            };
            // One that binds again as before needs no word; one that fails, or binds after
            // failing, does.
            if !(verified && was) {
                self.event(Event::Breakpoint {
                    breakpoint: BreakpointState {
                        id: watched.id,
                        verified,
                        range: None,
                        message,
                    },
                });
            }
        }
        self.watches = watches;
    }

    /// Set a break watch in the VM: one watch, or with a property as its context one in each
    /// of the property's procedures that has the names it uses.
    fn add_break_watch(
        &mut self,
        vm: &mut Vm3<'_>,
        watch: &BreakWatch,
    ) -> Result<Vec<u64>, String> {
        // (All Modules): what the project makes public.
        if watch.procedure.trim().is_empty() {
            let unit = self.project_unit().map_err(|(_, message)| message)?;
            let program = self.programs[unit].clone();
            let code = self
                .compile_project_watch(unit, watch.expression.trim(), &program)
                .map_err(|(_, message)| message)?;
            let id = vm
                .add_module_break_watch(unit, FuncId(0), code, watch_break(watch.kind))
                .map_err(|error| error.to_string())?;
            return Ok(vec![id]);
        }
        let mut installed = Vec::new();
        let mut first_error = None;
        for context in self.watch_contexts(watch.procedure.trim())? {
            let (unit, func) = match context {
                WatchContext::Module(unit, name) => {
                    return Ok(vec![self.add_module_watch(vm, unit, &name, watch)?]);
                }
                WatchContext::Procedure(unit, func) => (unit, func),
            };
            match self.add_procedure_watch(vm, unit, func, watch) {
                Ok(id) => installed.push(id),
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        match first_error {
            Some(error) if installed.is_empty() => Err(error),
            _ => Ok(installed),
        }
    }

    /// A break watch in procedure `func` of unit `unit`.
    fn add_procedure_watch(
        &mut self,
        vm: &mut Vm3<'_>,
        unit: usize,
        func: FuncId,
        watch: &BreakWatch,
    ) -> Result<u64, String> {
        let program = self.programs[unit].clone();
        let map = self.map(unit).ok_or("the procedure has no source")?;
        let compiler = self.compiler.as_mut().ok_or(NO_WATCHES)?;
        let code = compiler
            .compile_in_frame(
                unit,
                &program,
                &map,
                func,
                FrameInput::Watch(watch.expression.trim()),
            )
            .map_err(|error| watch_compile_error(error).1)?;
        if declares_names(&program, func, &code) {
            return Err(NOT_DEFINED.into());
        }
        vm.add_break_watch(unit, func, code, watch_break(watch.kind))
            .map_err(|error| error.to_string())
    }

    /// The module or procedure a watch's context names: `Project.Module.Procedure` (as
    /// [`Self::watch_target`] gives it), `Module.Procedure`, `Project.Module` or `Module`
    /// (All Procedures). `Module.Size(Get)` is one of a property's procedures, and
    /// `Module.Size`, their name in the Call Stack, all of them. Linked projects can have
    /// modules and procedures of the same name: one named without its project binds only when
    /// one project has it (cvr1 12:19 finding 5). At least one.
    fn watch_contexts(&self, context: &str) -> Result<Vec<WatchContext>, String> {
        let parts: Vec<&str> = context.split('.').map(str::trim).collect();
        let mut found = Vec::new();
        for source in &self.sources {
            let project = self.programs[source.unit].unit_name.as_str();
            let named = match parts.as_slice() {
                [module] => source.name.eq_ignore_ascii_case(module),
                [owner, module] => {
                    project.eq_ignore_ascii_case(owner) && source.name.eq_ignore_ascii_case(module)
                }
                _ => false,
            };
            if named {
                found.push((
                    source.unit,
                    WatchContext::Module(source.unit, source.name.clone()),
                ));
            }
        }
        if parts.len() > 1 {
            for unit in 0..self.programs.len() {
                let Some(map) = self.map(unit) else {
                    continue;
                };
                let project = self.programs[unit].unit_name.as_str();
                for func in (0..self.programs[unit].funcs.len()).map(FuncId) {
                    if map.func(func).is_none() {
                        continue;
                    }
                    let names = [self.watch_name(unit, func), self.function_name(unit, func)];
                    if names.iter().any(|name| {
                        name.eq_ignore_ascii_case(context)
                            || format!("{project}.{name}").eq_ignore_ascii_case(context)
                    }) {
                        found.push((unit, WatchContext::Procedure(unit, func)));
                    }
                }
            }
        }
        let Some(&(unit, _)) = found.first() else {
            return Err(format!("no procedure {context}"));
        };
        if found.iter().all(|(other, _)| *other == unit) {
            return Ok(found.into_iter().map(|(_, context)| context).collect());
        }
        let projects: Vec<&str> = found
            .iter()
            .map(|(unit, _)| self.programs[*unit].unit_name.as_str())
            .collect();
        Err(format!(
            "{context} is in more than one linked project ({}): name its project ({}.{context})",
            projects.join(", "),
            projects.last().copied().unwrap_or_default()
        ))
    }

    /// A break watch with the Watch dialog's Module context (RUN-ON-WINDOWS Q7f): compiled in a
    /// procedure of module `name` that declares none of the names it uses, so it sees the
    /// module's variables and the project's public ones.
    fn add_module_watch(
        &mut self,
        vm: &mut Vm3<'_>,
        unit: usize,
        name: &str,
        watch: &BreakWatch,
    ) -> Result<u64, String> {
        let program = self.programs[unit].clone();
        let (func, code) = self
            .compile_module_watch(unit, name, watch.expression.trim(), &program)
            .map_err(|(_, message)| message)?;
        vm.add_module_break_watch(unit, func, code, watch_break(watch.kind))
            .map_err(|error| error.to_string())
    }

    /// Compile a watch for module `name` of unit `unit`, whose program is `program`: in a
    /// procedure of the module that declares none of the names the watch uses.
    fn compile_module_watch(
        &mut self,
        unit: usize,
        name: &str,
        expression: &str,
        program: &CalcProgram,
    ) -> Result<(FuncId, FrameCode), (ErrorCode, String)> {
        let unsupported = |message: &str| (ErrorCode::Unsupported, message.to_string());
        let map = self
            .map(unit)
            .ok_or_else(|| unsupported("the module has no source"))?;
        let module = map
            .module_index(name)
            .ok_or_else(|| unsupported(&format!("no module {name}")))?;
        let mut procedures = (0..self.programs[unit].funcs.len())
            .map(FuncId)
            .filter_map(|func| Some((func, map.func(func)?)))
            .filter(|(_, source)| source.module() == module)
            .peekable();
        if procedures.peek().is_none() {
            return Err(unsupported(&format!(
                "module {name} has no procedure to evaluate a watch in"
            )));
        }
        let func = procedures
            .find(|(_, source)| {
                let names: Vec<String> = source
                    .proc
                    .variables
                    .iter()
                    .map(|variable| variable.name.clone())
                    .collect();
                !names_any(expression, &names)
            })
            .map(|(func, _)| func)
            .ok_or_else(not_defined)?;
        let compiler = self
            .compiler
            .as_mut()
            .ok_or_else(|| unsupported(NO_WATCHES))?;
        let code = compiler
            .compile_in_frame(unit, program, &map, func, FrameInput::Watch(expression))
            .map_err(watch_compile_error)?;
        if declares_names(program, func, &code) {
            return Err(not_defined());
        }
        Ok((func, code))
    }

    /// The procedure and expression a break watch on a shown variable watches.
    fn watch_target(
        &self,
        vm: &Vm3<'_>,
        reference: Option<u64>,
        variable: &str,
        frame: Option<u64>,
    ) -> Result<Reply, (ErrorCode, String)> {
        let unnamed = || {
            (
                ErrorCode::Unsupported,
                format!("no expression names {variable} in its frame"),
            )
        };
        let (frame, expression) = match reference {
            None => (self.frame_of(vm, frame)?, variable.trim().to_string()),
            Some(reference) => match self.lookup(reference)? {
                Handle::Locals(frame) => (frame, variable.to_string()),
                Handle::Module(frame) => {
                    let hidden = self
                        .frame_variables(&frame)
                        .iter()
                        .any(|local| local.name.eq_ignore_ascii_case(variable));
                    if hidden {
                        return Err(unnamed());
                    }
                    (frame, variable.to_string())
                }
                Handle::Children(opened) => {
                    let parent = opened.name.ok_or_else(unnamed)?;
                    let expression = if variable.starts_with('(') {
                        format!("{parent}{variable}")
                    } else {
                        format!("{parent}.{variable}")
                    };
                    (opened.frame, expression)
                }
                Handle::Frame(_) => {
                    return Err((ErrorCode::BadRequest, "not a variables reference".into()));
                }
            },
        };
        // The frame's project too: a linked project can have a procedure of the same name.
        let project = &self.programs[frame.at.unit].unit_name;
        Ok(Reply::WatchTarget {
            procedure: format!(
                "{project}.{}",
                self.watch_name(frame.at.unit, frame.at.func)
            ),
            expression,
        })
    }

    /// The Locals window's edit: assign to variable `name` under `reference`.
    fn set_variable(
        &mut self,
        vm: &mut Vm3<'_>,
        reference: u64,
        name: &str,
        value: &str,
    ) -> Result<Reply, (ErrorCode, String)> {
        let unknown = || (ErrorCode::BadRequest, format!("no variable {name} here"));
        let (frame, target) = match self.lookup(reference)? {
            Handle::Locals(frame) => {
                let variable = self
                    .frame_variables(&frame)
                    .into_iter()
                    .find(|variable| variable.name.eq_ignore_ascii_case(name))
                    .ok_or_else(unknown)?;
                (frame, variable.name)
            }
            Handle::Module(frame) => {
                let variable = self
                    .module_variables(&frame)
                    .into_iter()
                    .find(|variable| variable.name.eq_ignore_ascii_case(name))
                    .ok_or_else(unknown)?;
                let hidden = self
                    .frame_variables(&frame)
                    .iter()
                    .any(|local| local.name.eq_ignore_ascii_case(name));
                if hidden {
                    return Err((
                        ErrorCode::Unsupported,
                        format!("a local variable {name} hides this one in the frame"),
                    ));
                }
                (frame, variable.name)
            }
            Handle::Children(opened) => {
                let parent = opened.name.ok_or((
                    ErrorCode::Unsupported,
                    "no expression names this value in the frame".to_string(),
                ))?;
                let target = if name.starts_with('(') {
                    format!("{parent}{name}")
                } else {
                    format!("{parent}.{name}")
                };
                (opened.frame, target)
            }
            Handle::Frame(_) => {
                return Err((ErrorCode::BadRequest, "not a variables reference".into()));
            }
        };
        self.assign(vm, frame, &target, value, name)
    }

    /// Assign `value` to `target` in `frame` as the Immediate line `target = value` does, and
    /// show the new value under `name`.
    fn assign(
        &mut self,
        vm: &mut Vm3<'_>,
        frame: DebugFrame,
        target: &str,
        value: &str,
        name: &str,
    ) -> Result<Reply, (ErrorCode, String)> {
        let current = self.evaluate_in(vm, frame, target, EvaluateContext::Watch)?;
        if current.reference != 0 {
            return Err((
                ErrorCode::Unsupported,
                format!("{target} has elements or fields: set those"),
            ));
        }
        let statement = format!("{target} = {}", value.trim());
        let code = self
            .compile_input(vm, &frame, FrameInput::Immediate(&statement))
            .map_err(compile_error)?;
        self.execute(vm, &frame, code)?;
        let mut shown = self.evaluate_in(vm, frame, target, EvaluateContext::Watch)?;
        shown.name = name.to_string();
        Ok(Reply::Evaluate { value: shown })
    }
}

/// Whether `text` uses one of `names` as a variable: an identifier outside string literals and
/// comments, not after a `.`.
fn names_any(text: &str, names: &[String]) -> bool {
    if names.is_empty() {
        return false;
    }
    let mut chars = text.char_indices().peekable();
    let mut after_dot = false;
    while let Some((start, c)) = chars.next() {
        match c {
            '"' => {
                for (_, c) in chars.by_ref() {
                    if c == '"' {
                        break;
                    }
                }
                after_dot = false;
            }
            '\'' => return false,
            '.' => after_dot = true,
            c if c.is_alphabetic() || c == '_' => {
                let mut end = start + c.len_utf8();
                while let Some(&(at, next)) = chars.peek() {
                    if !(next.is_alphanumeric() || next == '_') {
                        break;
                    }
                    end = at + next.len_utf8();
                    chars.next();
                }
                let word = &text[start..end];
                if !after_dot && names.iter().any(|name| name.eq_ignore_ascii_case(word)) {
                    return true;
                }
                after_dot = false;
            }
            c if c.is_whitespace() => {}
            _ => after_dot = false,
        }
    }
    false
}

/// The Watch window's value for an expression that names what its context does not have
/// (RUN-ON-WINDOWS Q6d, Q7f).
const NOT_DEFINED: &str = "<Expression not defined in context>";

/// What the VBE shows for `Me` in a watch with the (All Modules) context (rvf7 Q1).
const ME_WITHOUT_MODULE: &str = "<Variable not yet created in this context>";

const NO_WATCHES: &str = "this host shows variables only; it compiles no expressions";

fn watch_break(kind: WatchKind) -> WatchBreak {
    match kind {
        WatchKind::WhenTrue => WatchBreak::WhenTrue,
        WatchKind::WhenChanged => WatchBreak::WhenChanged,
    }
}

/// The frame of a value no frame holds.
fn no_frame(unit: usize) -> DebugFrame {
    DebugFrame {
        index: 0,
        activation: 0,
        at: CodeLocation {
            unit,
            func: FuncId(0),
            block: calcvba_ir::BlockId(0),
        },
        pause: 0,
    }
}

/// A watch on what its context does not define: [`NOT_DEFINED`], under its own code so an IDE
/// shows it as the watch's value without reading the message.
fn not_defined() -> (ErrorCode, String) {
    (ErrorCode::NotDefinedInContext, NOT_DEFINED.into())
}

/// A watch in a procedure that is not on the call stack, under its own code as
/// [`not_defined`] is.
fn out_of_context() -> (ErrorCode, String) {
    (ErrorCode::OutOfContext, "<Out of context>".into())
}

/// The error the stop is at. The stop itself shows the statement, so the explanation leaves it out.
fn error_info(vm: &Vm3<'_>) -> Option<ErrorInfo> {
    let fault = vm.debug_error()?;
    Some(ErrorInfo {
        number: fault.code,
        description: fault.message.to_string(),
        explanation: vm.debug_outside_failure().map(|mut call| {
            call.location = None;
            call.to_string()
        }),
    })
}

/// A watch's compile error: a name its context does not define is [`NOT_DEFINED`].
fn watch_compile_error(error: FrameCompileError) -> (ErrorCode, String) {
    match &error {
        FrameCompileError::Compile(compile)
            if matches!(
                compile.error.error,
                BindError::VariableNotDefined { .. } | BindError::SubOrFunctionNotDefined { .. }
            ) =>
        {
            not_defined()
        }
        _ => compile_error(error),
    }
}

/// Whether watch `code`, compiled in procedure `func` of `program`, declared a variable the
/// procedure does not have: a name it uses compiled as an implicit variable.
fn declares_names(program: &CalcProgram, func: FuncId, code: &FrameCode) -> bool {
    let Some(declared) = program.funcs.get(func.0).map(|func| &func.locals) else {
        return false;
    };
    code.program.funcs[code.func.0]
        .locals
        .iter()
        .enumerate()
        .any(|(index, local)| {
            Some(index) != code.value
                && !declared
                    .iter()
                    .any(|other| other.name.eq_ignore_ascii_case(&local.name))
        })
}

fn compile_error(error: FrameCompileError) -> (ErrorCode, String) {
    match error {
        FrameCompileError::Compile(error) => {
            (ErrorCode::Evaluation, format!("Compile error: {error}"))
        }
        FrameCompileError::Unsupported(what) => (ErrorCode::Unsupported, what),
    }
}

/// A data tip's text: a variable and the fields and elements on the way from it.
struct Path {
    head: String,
    steps: Vec<PathStep>,
}

enum PathStep {
    Field(String),
    Index(Vec<Subscript>),
}

enum Subscript {
    Number(i64),
    Name(String),
}

/// `name(.field | (subscript, ...))*`, or `None` for any other text.
fn parse_path(text: &str) -> Option<Path> {
    let chars: Vec<char> = text.trim().chars().collect();
    let mut at = 0;
    let skip_spaces = |at: &mut usize| {
        while chars.get(*at).is_some_and(|c| c.is_whitespace()) {
            *at += 1;
        }
    };
    let name = |at: &mut usize| -> Option<String> {
        let start = *at;
        if !chars.get(*at).is_some_and(|c| c.is_alphabetic()) {
            return None;
        }
        while chars
            .get(*at)
            .is_some_and(|c| c.is_alphanumeric() || *c == '_')
        {
            *at += 1;
        }
        Some(chars[start..*at].iter().collect())
    };
    let head = name(&mut at)?;
    let mut steps = Vec::new();
    while at < chars.len() {
        match chars[at] {
            '.' => {
                at += 1;
                steps.push(PathStep::Field(name(&mut at)?));
            }
            '(' => {
                at += 1;
                let mut subscripts = Vec::new();
                loop {
                    skip_spaces(&mut at);
                    let negative = chars.get(at) == Some(&'-');
                    if negative {
                        at += 1;
                    }
                    let subscript = if chars.get(at).is_some_and(char::is_ascii_digit) {
                        let start = at;
                        while chars.get(at).is_some_and(char::is_ascii_digit) {
                            at += 1;
                        }
                        let digits: String = chars[start..at].iter().collect();
                        let n: i64 = digits.parse().ok()?;
                        Subscript::Number(if negative { -n } else { n })
                    } else if negative {
                        return None;
                    } else {
                        Subscript::Name(name(&mut at)?)
                    };
                    subscripts.push(subscript);
                    skip_spaces(&mut at);
                    match chars.get(at)? {
                        ',' => at += 1,
                        ')' => {
                            at += 1;
                            break;
                        }
                        _ => return None,
                    }
                }
                steps.push(PathStep::Index(subscripts));
            }
            _ => return None,
        }
    }
    Some(Path { head, steps })
}

/// The value a `VT_BYREF` cell refers to.
fn deref(value: Variant) -> Variant {
    if value.vtype() == VarType::ByRef {
        value.clone()
    } else {
        value
    }
}

/// A variable's value as an array subscript, when it is a whole number.
fn subscript_value(value: &Variant) -> Option<i64> {
    let value = deref(value.clone());
    match value.vtype() {
        VarType::Byte => value.as_u8().map(i64::from),
        VarType::Integer => value.as_i16().map(i64::from),
        VarType::Long | VarType::Int => value.as_i32().map(i64::from),
        VarType::LongLong => value.as_i64(),
        VarType::Double => value
            .as_f64()
            .filter(|n| n.fract() == 0.0 && n.abs() < 1e15)
            .map(|n| n as i64),
        _ => None,
    }
}

/// An array's element at `subscripts` (one per dimension, first dimension fastest in storage).
fn element(value: &Variant, subscripts: &[i64]) -> Option<Variant> {
    if !value.holds_array() {
        return None;
    }
    let (bounds, _) = value.safearray_bounds_len()?;
    if bounds.len() != subscripts.len() {
        return None;
    }
    let mut flat = 0usize;
    let mut stride = 1usize;
    for (bound, &subscript) in bounds.iter().zip(subscripts) {
        let offset = usize::try_from(subscript - i64::from(bound.lower)).ok()?;
        let count = bound.count as usize;
        if offset >= count {
            return None;
        }
        flat += offset * stride;
        stride *= count;
    }
    value.safearray_element(flat)?.ok()
}

/// Whether an Immediate line prints (`?` or `Print`) rather than runs a statement.
fn prints(line: &str) -> bool {
    line.starts_with('?')
        || line
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("print"))
}

/// Where line `line` (1-based) of `old` is in `new`: the same line where the texts agree
/// around it, the same place in a run of lines replaced by as many lines, else an unchanged
/// line the longest common subsequence pairs it with. `None` when the edit removed the line.
fn follow_line(old: &str, new: &str, line: u32) -> Option<u32> {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let at = (line as usize)
        .checked_sub(1)
        .filter(|&at| at < old.len())?;
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (old_end, new_end) = (old.len() - suffix, new.len() - suffix);
    let found = if at < prefix {
        at
    } else if at >= old_end {
        at - old_end + new_end
    } else if old_end - prefix == new_end - prefix {
        at
    } else {
        // The changed region: pair its lines by their longest common subsequence.
        let (a, b) = (&old[prefix..old_end], &new[prefix..new_end]);
        if a.len().saturating_mul(b.len()) > 4_000_000 {
            return None;
        }
        let mut table = vec![vec![0u32; b.len() + 1]; a.len() + 1];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                table[i][j] = if a[i] == b[j] {
                    table[i + 1][j + 1] + 1
                } else {
                    table[i + 1][j].max(table[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        let target = at - prefix;
        loop {
            if i >= a.len() || j >= b.len() {
                return None;
            }
            if a[i] == b[j] {
                if i == target {
                    break prefix + j;
                }
                i += 1;
                j += 1;
            } else if table[i + 1][j] >= table[i][j + 1] {
                if i == target {
                    return None;
                }
                i += 1;
            } else {
                j += 1;
            }
        }
    };
    u32::try_from(found + 1).ok()
}

#[cfg(test)]
mod tests {
    use super::{ModuleSource, follow_line, module_infos, names_any};

    /// The handshake names a module's file as the IDE does: hosts read files by canonical paths,
    /// which have the `\\?\` prefix on Windows (vbe2 rvf6 W3: `\\?\C:\...\XllDebug.bas`).
    #[test]
    fn a_modules_file_is_named_without_the_verbatim_prefix() {
        let named = |path: &str| {
            let source = ModuleSource {
                unit: 0,
                name: "Module1".into(),
                path: Some(path.into()),
                text: String::new(),
            };
            module_infos(&[], &[source])[0].path.clone().unwrap()
        };
        for (path, plain) in [
            (r"\\?\C:\Work\Module1.bas", r"C:\Work\Module1.bas"),
            (
                r"\\?\UNC\server\share\Module1.bas",
                r"\\server\share\Module1.bas",
            ),
            (r"C:\Work\Module1.bas", r"C:\Work\Module1.bas"),
            ("/tmp/Module1.bas", "/tmp/Module1.bas"),
            // Only the prefix names these.
            (
                r"\\?\Volume{b75e2c83-0000-0000-0000-602f00000000}\Module1.bas",
                r"\\?\Volume{b75e2c83-0000-0000-0000-602f00000000}\Module1.bas",
            ),
        ] {
            assert_eq!(named(path), plain);
        }
        let long = format!(r"\\?\C:\{}\Module1.bas", "a".repeat(250));
        assert_eq!(named(&long), long);
    }

    #[test]
    fn a_variable_is_found_by_name_outside_strings_comments_and_members() {
        let names = ["Extra".to_string()];
        assert!(names_any("? VarType(extra)", &names));
        assert!(names_any("extra = 1: x = 2", &names));
        assert!(!names_any("? \"extra\"", &names));
        assert!(!names_any("? c.Extra", &names));
        assert!(!names_any("? extras + x ' extra", &names));
        assert!(!names_any("? extra", &[]));
    }

    #[test]
    fn a_line_is_followed_through_an_edit() {
        let old = "a\nb\nc\nd\n";
        // Unchanged, after an inserted line, on an edited line, after a deleted line.
        assert_eq!(follow_line(old, "a\nb\nc\nd\n", 3), Some(3));
        assert_eq!(follow_line(old, "a\nx\nb\nc\nd\n", 3), Some(4));
        assert_eq!(follow_line(old, "a\nb\nC\nd\n", 3), Some(3));
        assert_eq!(follow_line(old, "b\nc\nd\n", 3), Some(2));
        // A removed line has no place; lines either side of two edits are paired.
        assert_eq!(follow_line(old, "a\nb\nd\n", 3), None);
        assert_eq!(follow_line(old, "x\na\nc\nd\ny\n", 3), Some(3));
    }
}
