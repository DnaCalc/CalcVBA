//! Compare the entry of a reviewed OxIR project on the two execution backends.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use calcvba_com::{
    PortableComProjection, platform::portable::PortableDispatch,
    platform::portable::PortableObjectFactory,
};
use calcvba_hal::{
    Capability, CapabilitySet, HostOutputChannel, HostPolicy, HostServices, PolicyHost, PolicyMode,
    adapters::builder::HostBuilder, callbacks::HostCallbacks, install_thread_output_tap,
};
use calcvba_ir::CalcProgram;
use calcvba_ir::FuncId;
use calcvba_runtime::{ObjectRefExt, Variant, variant::VarType};

use crate::{
    Canon, Executor, FinalErr, RunOutcome, canon, final_err_from_jit, final_err_from_vm3,
    recorder::RecordingHost, run_ox_programs_on_host, vm3_oracle_engine,
};

const STEPS: u64 = 10_000_000;

/// One snapshot of a run's values. Objects are numbered as they are first met, so a cycle ends
/// and two references to one object differ from references to two equal ones.
#[derive(Default)]
struct Snapshot {
    seen: BTreeMap<(bool, i32), usize>,
}

fn exact_value(value: &Variant) -> Canon {
    Snapshot::default().project(value, 0)
}

impl Snapshot {
    fn object(&mut self, value: &Variant, depth: usize) -> Canon {
        let Some(object) = value.as_object_ref() else {
            return Canon::Nothing;
        };
        let opaque = Canon::Opaque {
            tag: value.core().raw_vt(),
        };
        let project = object.is_project_instance();
        let items = object.native_collection_snapshot();
        if !project && items.is_none() {
            return crate::recorder::object_path(object.raw()).map_or(opaque, Canon::Str);
        }
        let next = self.seen.len();
        match self.seen.entry((project, object.raw())) {
            std::collections::btree_map::Entry::Occupied(known) => {
                return Canon::ObjectRef(*known.get());
            }
            std::collections::btree_map::Entry::Vacant(slot) => slot.insert(next),
        };
        let (class, values): (String, Vec<(String, Variant)>) = match items {
            Some(items) => (
                "Collection".into(),
                items
                    .into_iter()
                    .map(|item| (String::new(), item))
                    .collect(),
            ),
            None => {
                let Some(descriptor) = object.try_class_descriptor() else {
                    return opaque;
                };
                (
                    descriptor.name.into(),
                    descriptor
                        .fields
                        .iter()
                        .map(|field| {
                            let value = object.project_field_get(field.token);
                            (field.name.into(), value.unwrap_or_else(Variant::empty))
                        })
                        .collect(),
                )
            }
        };
        Canon::Object {
            id: next,
            class,
            fields: values
                .into_iter()
                .map(|(name, value)| (name, self.project(&value, depth + 1)))
                .collect(),
        }
    }

    fn project(&mut self, value: &Variant, depth: usize) -> Canon {
        let tag = value.core().raw_vt();
        let opaque = Canon::Opaque { tag };
        if depth == 64 {
            return opaque;
        }
        match value.vtype() {
            VarType::String => Canon::StringBytes(value.string_bytes().unwrap_or_default()),
            VarType::ArrayVariant => {
                let (bounds, length) = if let Some((bounds, length)) = value.safearray_bounds_len()
                {
                    (
                        Some(bounds.into_iter().map(|b| (b.lower, b.count)).collect()),
                        length,
                    )
                } else if value.raw_safearray_ptr().is_null() {
                    (None, 0)
                } else {
                    return opaque;
                };
                let elements = (0..length)
                    .map(|i| {
                        value
                            .safearray_element(i)
                            .and_then(Result::ok)
                            .map(|element| self.project(&element, depth + 1))
                    })
                    .collect::<Option<Vec<_>>>();
                elements.map_or(opaque, |elements| Canon::Array {
                    tag,
                    fixed: value.is_fixed_size_array(),
                    iid: value.array_element_iid(),
                    record_type: value
                        .record_array_layout()
                        .and_then(|l| l.identity().map(|id| format!("{} {:?}", id.name, id.guid))),
                    bounds,
                    elements,
                })
            }
            VarType::Record => {
                let Some(layout) = value.vba_record_layout() else {
                    return opaque;
                };
                let fields = (0..layout.fields().len())
                    .map(|i| {
                        value
                            .read_record_field_variant(i)
                            .map(|field| self.project(&field, depth + 1))
                    })
                    .collect::<Result<Vec<_>, _>>();
                fields.map_or(opaque, |fields| Canon::Record {
                    identity: layout
                        .identity()
                        .map(|id| format!("{} {:?}", id.name, id.guid)),
                    fields,
                })
            }
            VarType::Object => self.object(value, depth),
            VarType::ProcRef | VarType::ByRef => opaque,
            VarType::Single | VarType::Double | VarType::Date | VarType::Boolean => Canon::Raw {
                tag,
                bytes: value.value_bytes(),
                reserved: value.value_reserved(),
            },
            _ => canon(value),
        }
    }
}

fn opaque(value: &Canon) -> bool {
    match value {
        Canon::Opaque { .. } => true,
        Canon::Array { elements, .. } => elements.iter().any(opaque),
        Canon::Record { fields, .. } => fields.iter().any(opaque),
        Canon::Object { fields, .. } => fields.iter().any(|(_, value)| opaque(value)),
        _ => false,
    }
}

/// Final scratch tree, including empty directories and exact file bytes.
pub type Files = BTreeMap<PathBuf, Option<Vec<u8>>>;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "calcvba-parity-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
    }

    fn snapshot(&self) -> io::Result<Files> {
        fn walk(root: &Path, dir: &Path, files: &mut Files) -> io::Result<()> {
            for entry in fs::read_dir(root.join(dir))? {
                let entry = entry?;
                let kind = entry.file_type()?;
                let path = dir.join(entry.file_name());
                if kind.is_dir() {
                    walk(root, &path, files)?;
                    files.insert(path, None);
                } else if kind.is_file() {
                    files.insert(path, Some(fs::read(entry.path())?));
                } else {
                    return Err(io::Error::other("unexpected scratch entry type"));
                }
            }
            Ok(())
        }
        let mut files = BTreeMap::new();
        walk(&self.0, Path::new(""), &mut files)?;
        Ok(files)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug)]
pub struct Observation {
    pub outcome: RunOutcome,
    pub output: Vec<(HostOutputChannel, String)>,
    pub files: Files,
    pub cells: Vec<CellWrite>,
    pub denied_host_calls: Vec<Capability>,
    /// Module-level storage of every linked project after a [`LinkedProject`] run, also after
    /// one that ended in an error.
    pub state: Vec<Canon>,
    /// Requests made of the recording host.
    pub calls: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CellWrite {
    pub row: i32,
    pub column: i32,
    pub value: Canon,
}

#[derive(Clone, Default)]
struct CellRecorder(Arc<Mutex<Vec<CellWrite>>>);

impl PortableObjectFactory for CellRecorder {
    fn create(&self) -> Box<dyn PortableDispatch> {
        Box::new(self.clone())
    }
}

impl PortableDispatch for CellRecorder {
    fn invoke(&self, member: &str, args: &[Variant]) -> Result<Variant, String> {
        if member.eq_ignore_ascii_case("WriteCell")
            && let [row, column, value] = args
            && let (Some(row), Some(column)) = (row.as_i32(), column.as_i32())
            && row > 0
            && column > 0
        {
            self.0.lock().unwrap().push(CellWrite {
                row,
                column,
                value: exact_value(value),
            });
            return Ok(Variant::empty());
        }
        Err("WriteCell requires positive Long row and column arguments and a value".into())
    }

    fn get(&self, _member: &str) -> Result<Variant, String> {
        Err("the parity sheet exposes only WriteCell".into())
    }

    fn put(&self, _member: &str, _value: Variant) -> Result<(), String> {
        Err("the parity sheet exposes only WriteCell".into())
    }

    fn member_names(&self) -> Vec<String> {
        vec!["WriteCell".into()]
    }
}

enum HostMode<'a> {
    Default,
    Files(&'a Scratch),
    Cells,
    Excel,
}

struct RecordedOutput;

impl HostCallbacks for RecordedOutput {
    fn on_msg_box(&self, _prompt: &str, style: i32) -> i32 {
        style.max(1)
    }

    fn on_input_box(&self, _prompt: &str, default: &str) -> String {
        default.to_owned()
    }

    fn on_status_bar(&self, _text: &str) {}

    fn on_console_print(&self, _text: &str) -> bool {
        true
    }

    fn on_debug_print(&self, _text: &str) {}
}

fn observe(
    executor: Executor,
    programs: &[CalcProgram],
    mode: HostMode<'_>,
) -> io::Result<Observation> {
    let mut engine = vm3_oracle_engine();
    let mut policy = HostPolicy {
        allow_process_spawn: false,
        allow_com_activation: false,
        ..HostPolicy::default()
    };
    let callbacks = Arc::new(RecordedOutput);
    let cells = CellRecorder::default();
    let guarded = PolicyMode::Safe.denied_capabilities();
    let host = match mode {
        HostMode::Files(scratch) => {
            policy.deterministic_mode = false;
            policy.allow_filesystem_mutation = true;
            let inner = HostBuilder::new()
                .profile(calcvba_hal::model::native_host_profile())
                .policy(policy.with_windows_drive_root('C', &scratch.0))
                .callbacks(callbacks)
                .build();
            let files = CapabilitySet::of(&[Capability::FsRead, Capability::FsWrite]);
            PolicyHost::with_denied(inner, guarded.difference(files))
        }
        HostMode::Default | HostMode::Cells | HostMode::Excel => {
            let mut allowed = CapabilitySet::EMPTY;
            if matches!(mode, HostMode::Cells) {
                let projection = Arc::new(PortableComProjection::new());
                projection.register_object("CalcVBA.ParitySheet", Arc::new(cells.clone()));
                engine.set_portable_com_projection(Some(projection));
                policy.allow_com_activation = true;
                allowed.insert(Capability::ComActivate);
            } else if matches!(mode, HostMode::Excel) {
                let projection = Arc::new(PortableComProjection::new());
                crate::excel_stub::install_excel_stub(&projection);
                engine.set_portable_com_projection(Some(projection));
                policy.allow_com_activation = true;
                allowed.insert(Capability::ComActivate);
            }
            engine.set_host_policy(policy);
            engine.set_host_callbacks(Some(callbacks));
            PolicyHost::with_denied(engine.host_services(), guarded.difference(allowed))
        }
    };
    let _policy = host.enter_com_policy();
    let output = Arc::new(Mutex::new(Vec::new()));
    let observer = output.clone();
    let tap = install_thread_output_tap(Arc::new(move |channel, text: &str| {
        observer.lock().unwrap().push((channel, text.to_owned()));
    }));
    let outcome =
        run_ox_programs_on_host(executor, programs, &host, true, exact_value, Some(STEPS));
    drop(tap);
    let output = std::mem::take(&mut *output.lock().unwrap());
    let denied_host_calls = host.audit().drain().denied_set().iter().collect();
    drop(host);
    let files = match mode {
        HostMode::Files(scratch) => scratch.snapshot()?,
        _ => Files::new(),
    };
    let cells = std::mem::take(&mut *cells.0.lock().unwrap());
    Ok(Observation {
        outcome,
        output,
        files,
        cells,
        denied_host_calls,
        state: Vec::new(),
        calls: Vec::new(),
    })
}

#[derive(Debug)]
pub struct Comparison {
    pub vm3: Observation,
    pub jit: Observation,
}

impl Comparison {
    pub fn differences(&self) -> Vec<&'static str> {
        let vm3 = &self.vm3.outcome;
        let jit = &self.jit.outcome;
        if [vm3, jit]
            .iter()
            .any(|run| run.unsupported.is_some() || (!run.raised && run.result.is_err()))
        {
            return Vec::new();
        }
        let mut differences = Vec::new();
        if vm3.raised != jit.raised {
            differences.push("error propagation");
        }
        if vm3.err != jit.err {
            differences.push("Err");
        }
        if let (Ok(vm3_values), Ok(jit_values)) = (&vm3.result, &jit.result)
            && vm3_values != jit_values
        {
            differences.push("values");
        }
        if self.vm3.output != self.jit.output {
            differences.push("host output");
        }
        if self.vm3.files != self.jit.files {
            differences.push("scratch files");
        }
        if self.vm3.cells != self.jit.cells {
            differences.push("cell writes");
        }
        if self.vm3.denied_host_calls != self.jit.denied_host_calls {
            differences.push("host capabilities");
        }
        if self.vm3.state != self.jit.state {
            differences.push("module state");
        }
        if self.vm3.calls != self.jit.calls {
            differences.push("host requests");
        }
        differences
    }

    pub fn has_opaque_values(&self) -> bool {
        [&self.vm3, &self.jit].iter().any(|run| {
            run.outcome
                .result
                .as_ref()
                .is_ok_and(|values| values.iter().any(opaque))
                || run.cells.iter().any(|write| opaque(&write.value))
                || run.state.iter().any(opaque)
        })
    }
}

/// Capture entry locals, project globals, Err and host output for a reviewed project.
pub fn compare_entry(programs: &[CalcProgram]) -> Comparison {
    Comparison {
        vm3: observe(Executor::Vm3, programs, HostMode::Default).expect("in-memory observation"),
        jit: observe(Executor::Jit, programs, HostMode::Default).expect("in-memory observation"),
    }
}

/// Compare a reviewed fixture writing to the portable CalcVBA.ParitySheet host object.
pub fn compare_entry_with_cells(programs: &[CalcProgram]) -> Comparison {
    Comparison {
        vm3: observe(Executor::Vm3, programs, HostMode::Cells).expect("in-memory observation"),
        jit: observe(Executor::Jit, programs, HostMode::Cells).expect("in-memory observation"),
    }
}

/// Compare a reviewed fixture against the portable in-memory Excel host stub.
pub fn compare_entry_with_excel(programs: &[CalcProgram]) -> Comparison {
    Comparison {
        vm3: observe(Executor::Vm3, programs, HostMode::Excel).expect("in-memory observation"),
        jit: observe(Executor::Jit, programs, HostMode::Excel).expect("in-memory observation"),
    }
}

/// Compare a reviewed fixture with C: mapped to a fresh scratch folder per engine.
pub fn compare_entry_with_files(programs: &[CalcProgram]) -> io::Result<Comparison> {
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "scratch drive mapping requires Linux or macOS",
        ));
    }
    Ok(Comparison {
        vm3: observe(Executor::Vm3, programs, HostMode::Files(&Scratch::new()?))?,
        jit: observe(Executor::Jit, programs, HostMode::Files(&Scratch::new()?))?,
    })
}

/// A project linked for both engines: the JIT compiles it once for any number of runs.
pub struct LinkedProject<'p> {
    programs: Vec<&'p CalcProgram>,
    jit: calcvba_jit::CompiledImage<'p>,
}

/// The host answers of a survey run: what the user would type or press is fixed.
struct RecordedUi(RecordingHost);

impl HostCallbacks for RecordedUi {
    fn on_msg_box(&self, prompt: &str, style: i32) -> i32 {
        self.0.record(format!("MsgBox {style} {prompt:?}"));
        // The first button of the box: OK, Abort, Yes or Retry.
        match style & 7 {
            2 => 3,
            3 | 4 => 6,
            5 => 4,
            _ => 1,
        }
    }

    fn on_input_box(&self, prompt: &str, default: &str) -> String {
        self.0.record(format!("InputBox {prompt:?} {default:?}"));
        default.to_owned()
    }

    fn on_status_bar(&self, text: &str) {
        self.0.record(format!("StatusBar {text:?}"));
    }

    fn on_console_print(&self, _text: &str) -> bool {
        true
    }

    fn on_debug_print(&self, _text: &str) {}
}

impl<'p> LinkedProject<'p> {
    pub fn compile(programs: &'p [CalcProgram]) -> Result<Self, calcvba_jit::JitError> {
        let programs: Vec<_> = programs.iter().collect();
        Ok(Self {
            jit: calcvba_jit::JitEngine.compile_image(&programs)?,
            programs,
        })
    }

    /// Run the parameterless procedure `entry` of the last project on each engine, from fresh
    /// project state, in Guarded mode with a recording Excel. `documents` are the document
    /// modules as (module name, Excel class).
    pub fn compare(&self, entry: FuncId, documents: &[(String, String)], steps: u64) -> Comparison {
        Comparison {
            vm3: self.observe(Executor::Vm3, entry, documents, steps),
            jit: self.observe(Executor::Jit, entry, documents, steps),
        }
    }

    /// One engine's half of [`Self::compare`].
    pub fn observe(
        &self,
        executor: Executor,
        entry: FuncId,
        documents: &[(String, String)],
        steps: u64,
    ) -> Observation {
        let recording = RecordingHost::default();
        let projection = Arc::new(PortableComProjection::new());
        recording.install(&projection, documents);
        let mut engine = vm3_oracle_engine();
        engine.set_portable_com_projection(Some(projection));
        engine.set_host_policy(HostPolicy {
            allow_process_spawn: false,
            ..HostPolicy::default()
        });
        engine.set_host_callbacks(Some(Arc::new(RecordedUi(recording.clone()))));
        let denied = PolicyMode::Safe
            .denied_capabilities()
            .difference(CapabilitySet::of(&[Capability::ComActivate]));
        let host = PolicyHost::with_denied(engine.host_services(), denied);
        let policy = host.enter_com_policy();
        let output = Arc::new(Mutex::new(Vec::new()));
        let observer = output.clone();
        let tap = install_thread_output_tap(Arc::new(move |channel, text: &str| {
            observer.lock().unwrap().push((channel, text.to_owned()));
        }));
        let (outcome, state) = match executor {
            Executor::Vm3 => self.run_vm3(entry, &host, steps),
            Executor::Jit => self.run_jit(entry, &host, steps),
        };
        drop(tap);
        drop(policy);
        let output = std::mem::take(&mut *output.lock().unwrap());
        let calls = recording.take_calls();
        Observation {
            outcome,
            output,
            files: Files::new(),
            cells: Vec::new(),
            denied_host_calls: host.audit().drain().denied_set().iter().collect(),
            state,
            calls,
        }
    }

    /// Module-level values, unit by unit.
    fn state(&self, mut unit: impl FnMut(usize) -> (*mut Variant, usize)) -> Vec<Canon> {
        let mut snapshot = Snapshot::default();
        let mut state = Vec::new();
        for index in 0..self.programs.len() {
            let (globals, length) = unit(index);
            for slot in 0..length {
                // SAFETY: the engine is idle and owns `length` initialized globals at `globals`;
                // projecting a value runs no VBA.
                state.push(snapshot.project(unsafe { &*globals.add(slot) }, 0));
            }
        }
        state
    }

    fn run_vm3(
        &self,
        entry: FuncId,
        host: &dyn HostServices,
        steps: u64,
    ) -> (RunOutcome, Vec<Canon>) {
        use calcvba_vm3::Vm3Error;
        let unit = self
            .programs
            .last()
            .map(|program| program.unit_name.clone())
            .unwrap_or_default();
        let outcome = |error: Vm3Error, last_dll_error: i32| match error {
            Vm3Error::Fault(fault) | Vm3Error::EventAbort(fault) => RunOutcome {
                result: Err(format!("VBA error {}", fault.code)),
                err: FinalErr {
                    number: fault.code,
                    source: fault
                        .source
                        .map(|source| source.to_string_lossy())
                        .unwrap_or_else(|| unit.clone()),
                    description: fault.message.to_string_lossy(),
                    last_dll_error,
                },
                raised: true,
                unsupported: None,
                handle_balance: None,
            },
            Vm3Error::Unimplemented { what } => RunOutcome::unsupported(what),
            other => stopped(other.to_string()),
        };
        let mut vm = match calcvba_vm3::Vm3::link_with_budget(&self.programs, host, Some(steps)) {
            Ok(vm) => vm,
            Err(error) => return (outcome(error, 0), Vec::new()),
        };
        let result = vm.invoke_function_values(entry, Vec::new());
        let state = self.state(|unit| vm.typed_globals_raw_at(unit));
        let outcome = match result {
            Ok(value) => finished(exact_value(&value), final_err_from_vm3(&vm)),
            Err(error) => outcome(error, vm.last_dll_error()),
        };
        (outcome, state)
    }

    fn run_jit(
        &self,
        entry: FuncId,
        host: &dyn HostServices,
        steps: u64,
    ) -> (RunOutcome, Vec<Canon>) {
        let mut session = match self.jit.start_session(host) {
            Ok(session) => session,
            Err(error) => return (stopped(error.to_string()), Vec::new()),
        };
        let result = self.jit.invoke_in_session(&mut session, entry, &[], steps);
        let state = self.state(|unit| session.typed_globals_raw_at(unit));
        let outcome = match result {
            Ok(outcome) if outcome.raised => RunOutcome {
                result: Err(format!("VBA error {}", outcome.err.number)),
                err: final_err_from_jit(outcome.err),
                raised: true,
                unsupported: None,
                handle_balance: None,
            },
            // After `End` the values are the project's storage, which `state` has.
            Ok(outcome) => finished(
                outcome
                    .values
                    .first()
                    .filter(|_| !session.take_ended())
                    .map_or(Canon::Empty, exact_value),
                final_err_from_jit(outcome.err),
            ),
            Err(error) => stopped(error.to_string()),
        };
        (outcome, state)
    }
}

fn finished(value: Canon, err: FinalErr) -> RunOutcome {
    RunOutcome {
        result: Ok(vec![value]),
        err,
        raised: false,
        unsupported: None,
        handle_balance: None,
    }
}

/// A run that ended without a VBA result: out of budget, or an engine failure.
fn stopped(reason: String) -> RunOutcome {
    RunOutcome {
        result: Err(reason),
        err: FinalErr::default(),
        raised: false,
        unsupported: None,
        handle_balance: None,
    }
}
