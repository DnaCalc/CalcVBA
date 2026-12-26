//! Machine code for the procedures a first call is about to reach.
//!
//! Making the code of a procedure takes a few milliseconds, and one thread after another call
//! would wait for each of them in turn. So the first call of a procedure also makes the code of
//! those it calls, on the processor's other cores. They finish together with its own: how many
//! are taken along depends on its size and on the number of cores. Everything that changes the
//! image happens on the calling thread, once all are done.

use super::*;
mod stored;
#[cfg(not(target_family = "wasm"))]
use cranelift_module::ModuleReloc;
use std::collections::{HashSet, VecDeque};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
pub use stored::StoredCode;

/// What a procedure costs besides its instructions, in instructions.
const ENTRY: usize = 10;
/// The time a first call may take in any case, in instructions.
const SHORT: usize = 150;

/// A program and a procedure of it.
type Place = (usize, usize);

enum Work {
    /// Still to be lowered, under this number.
    Body(ClifFuncId),
    Lowered(Box<Lowered>),
    /// The frameless form.
    Frameless(ClifFuncId, Box<NamedFunction>),
}

/// Relocatable machine code.
#[cfg(not(target_family = "wasm"))]
pub(super) struct Code {
    id: ClifFuncId,
    align: u64,
    bytes: Vec<u8>,
    relocs: Vec<ModuleReloc>,
    values: Vec<usize>,
    /// The size of its native stack frame.
    pub(super) frame: u32,
}

/// The body of a WebAssembly function.
#[cfg(target_family = "wasm")]
pub(super) struct Code {
    id: ClifFuncId,
    body: calcvba_wasm_code::Body,
    /// The size of its native stack frame, which WebAssembly does not tell.
    pub(super) frame: u32,
}

#[cfg(target_family = "wasm")]
impl Code {
    pub(super) fn define(self, module: &mut JITModule) -> Result<(), JitError> {
        module.define_body(self.id, self.body).map_err(module_err)
    }
}

#[cfg(not(target_family = "wasm"))]
impl Code {
    pub(super) fn define(mut self, module: &mut JITModule) -> Result<(), JitError> {
        use cranelift_codegen::binemit::Reloc;
        use cranelift_module::ModuleRelocTarget;
        // Resolve the function's own symbols here. Leave Cranelift's module
        // imports and internal relocations for the ordinary JIT linker.
        for reloc in &self.relocs {
            if let ModuleRelocTarget::User {
                namespace: symbols::BINDING,
                index,
            } = reloc.name
            {
                let value = self.values[index as usize].wrapping_add_signed(reloc.addend as isize);
                let at = reloc.offset as usize;
                match reloc.kind {
                    Reloc::Abs8 => {
                        self.bytes[at..at + 8].copy_from_slice(&(value as u64).to_ne_bytes())
                    }
                    Reloc::Abs4 => {
                        self.bytes[at..at + 4].copy_from_slice(&(value as u32).to_ne_bytes())
                    }
                    other => {
                        return Err(JitError::Compile(format!(
                            "unsupported symbol relocation {other:?}"
                        )));
                    }
                }
            }
        }
        self.relocs.retain(|r| {
            !matches!(
                r.name,
                ModuleRelocTarget::User {
                    namespace: symbols::BINDING,
                    ..
                }
            )
        });
        module
            .define_function_bytes(self.id, self.align, &self.bytes, &self.relocs)
            .map_err(module_err)
    }
}

enum Failure {
    /// Lowering an admitted procedure failed. It stays waiting: another call reports it again.
    Lowering(JitError),
    /// Every later call reports this.
    Code(JitError),
}

/// The code of a procedure, and the function to optimize later when this is quick code.
type Made = (Code, Option<Box<NamedFunction>>);

struct Job {
    at: Place,
    frameless: bool,
    size: usize,
    work: std::sync::Mutex<Option<Work>>,
    done: OnceLock<Result<Made, Failure>>,
}

impl NativeCode<'_> {
    /// Make the machine code of `asked`, and of procedures it calls. Only an error of `asked`
    /// is returned; that of another is kept for its own call.
    pub(super) fn generate_reached(&self, asked: Place) -> Result<(), JitError> {
        if let Some(file) = self.stored(asked) {
            return self.link(file, asked);
        }
        let mut jobs = Vec::new();
        let places = self.reached(asked);
        for at in self.newly_called(&places) {
            if let Some((id, function)) = self.take_frameless(at)? {
                let work = Work::Frameless(id, function);
                jobs.push(Job::new(at, self.size(at), work));
            }
        }
        for at in places {
            let size = self.size(at);
            let mut waiting = self.waiting.borrow_mut();
            let work = match waiting.remove(&at) {
                Some(Waiting::Body(id)) => {
                    waiting.insert(at, Waiting::Body(id));
                    Work::Body(id)
                }
                Some(Waiting::Lowered(lowered)) => Work::Lowered(lowered),
                _ => {
                    return Err(JitError::Runtime(format!(
                        "procedure {} of program {} has no code",
                        at.1, at.0
                    )));
                }
            };
            drop(waiting);
            jobs.push(Job::new(at, size, work));
        }
        // The largest first, so that none is left for the end.
        jobs.sort_by_key(|job| std::cmp::Reverse(job.size));
        let places: Vec<Place> = jobs.iter().map(|job| job.at).collect();
        let made = self.run(&jobs).and_then(|()| self.publish(jobs, asked));
        if let Err(error) = &made {
            // What was lowered was taken out of `waiting`. Later calls report why it has no code.
            let mut waiting = self.waiting.borrow_mut();
            for at in places {
                if self.entries[at.0][at.1].get().is_none() {
                    waiting
                        .entry(at)
                        .or_insert_with(|| Waiting::Failed(error.to_string()));
                }
            }
        }
        made
    }

    fn size(&self, (program, proc): Place) -> usize {
        let blocks = &self.later.programs[program].funcs[proc].blocks;
        blocks.iter().map(|block| block.instrs.len()).sum()
    }

    /// `asked` and the procedures without machine code that it calls, itself or through others,
    /// as many as the other cores make in about the time its own code takes.
    fn reached(&self, asked: Place) -> Vec<Place> {
        let mut room = (cores() - 1) * self.size(asked).max(SHORT);
        let mut found = vec![asked];
        if room == 0 {
            return found;
        }
        let program = self.later.programs[asked.0];
        let mut created = self.created.borrow_mut();
        let mut seen = HashSet::from([asked.1]);
        let mut callers = VecDeque::from([asked.1]);
        // Members of classes no object of which is known to exist.
        let mut unlikely = Vec::new();
        while let Some(caller) = callers.pop_front() {
            let calls = Calls::of(program, &program.funcs[caller]);
            created.extend(calls.creates.iter().map(|class| (asked.0, *class)));
            unlikely.extend(calls.members);
            let exists = |(class, _): &(usize, usize)| created.contains(&(asked.0, *class));
            let members = unlikely.extract_if(.., |member| exists(member));
            let members: Vec<_> = members.map(|(_, proc)| proc).collect();
            for callee in calls.procs.into_iter().chain(members) {
                let at = (asked.0, callee);
                if !seen.insert(callee) || !self.is_waiting(at) {
                    continue;
                }
                let size = self.size(at) + ENTRY;
                if size > room {
                    continue;
                }
                room -= size;
                found.push(at);
                callers.push_back(callee);
            }
        }
        found
    }

    /// The procedures that get a frameless form now: compiled code uses one, so there must be a
    /// call in some procedure that has machine code or is about to.
    fn newly_called(&self, places: &[Place]) -> Vec<Place> {
        let mut called = self.called.borrow_mut();
        for &(index, proc) in places {
            let program = self.later.programs[index];
            let calls = Calls::of(program, &program.funcs[proc]);
            let members = calls.members.into_iter().map(|(_, proc)| proc);
            called.extend(calls.procs.into_iter().chain(members).map(|to| (index, to)));
        }
        let ready = called
            .iter()
            .copied()
            .filter(|at| places.contains(at) || self.entries[at.0][at.1].get().is_some());
        let ready: Vec<_> = ready.collect();
        for at in &ready {
            called.remove(at);
        }
        ready
    }

    fn is_waiting(&self, at: Place) -> bool {
        matches!(
            self.waiting.borrow().get(&at),
            Some(Waiting::Body(_) | Waiting::Lowered(_))
        )
    }

    /// Lower and compile, on this thread and on as many others as there is work for.
    fn run(&self, jobs: &[Job]) -> Result<(), JitError> {
        let later = &self.later;
        let next = AtomicUsize::new(0);
        let work = |module: &mut JITModule| {
            let literals = Literals::default();
            while let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                job.run(later, module, &literals);
            }
            literals
        };
        let work = &work;
        let threads = cores().min(jobs.len());
        let all = std::thread::scope(|scope| {
            let others: Vec<_> = (1..threads)
                .map(|_| {
                    scope.spawn(move || {
                        let mut module = crate::lowering::importing_module(&later.configuration)?;
                        Ok::<_, JitError>(work(&mut module))
                    })
                })
                .collect();
            let own = self.with_module(|module| Ok(work(module)));
            let mut all = vec![own];
            all.extend(others.into_iter().map(|thread| {
                thread
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            }));
            all
        });
        for literals in all {
            self.keep(literals?);
        }
        Ok(())
    }

    /// Put finished code into the image and its addresses into the entry tables.
    fn publish(&self, jobs: Vec<Job>, asked: Place) -> Result<(), JitError> {
        let mut defined = Vec::with_capacity(jobs.len());
        let mut asked_failed = Ok(());
        let mut failed = HashSet::new();
        for job in jobs {
            let made = match job.done.into_inner() {
                Some(made) => made,
                None => Err(Failure::Lowering(JitError::Runtime(
                    "a procedure was not compiled".into(),
                ))),
            };
            let made = made.and_then(|(code, later)| {
                let (id, frame) = (code.id, code.frame);
                self.with_module(|module| code.define(module))
                    .map_err(|error| self.no_code(job.at, job.frameless, &error))
                    .map_err(Failure::Code)?;
                Ok((id, later.map(|function| (function, frame))))
            });
            match made {
                Ok((id, later)) => defined.push((job.at, job.frameless, id, later)),
                Err(failure) => {
                    failed.insert(job.at);
                    let error = match failure {
                        Failure::Lowering(error) => error,
                        Failure::Code(error) => {
                            let why = match &error {
                                JitError::Compile(why) => why.clone(),
                                other => other.to_string(),
                            };
                            let why = Waiting::Failed(why);
                            self.waiting.borrow_mut().insert(job.at, why);
                            error
                        }
                    };
                    if job.at == asked && asked_failed.is_ok() {
                        asked_failed = Err(error);
                    }
                }
            }
        }
        self.with_module(|module| module.finalize_definitions().map_err(module_err))?;
        for (at, frameless, id, later) in defined {
            if failed.contains(&at) {
                continue;
            }
            let pointer = self.with_module(|module| Ok(module.get_finalized_function(id)))?;
            if frameless {
                self.frameless_entries[at.0][at.1].set(pointer as usize);
            } else {
                self.waiting.borrow_mut().remove(&at);
                // SAFETY: every lowered body uses `entry_signature`, as in `generate`.
                let entry = unsafe { std::mem::transmute::<*const u8, JitEntryFn>(pointer) };
                match later {
                    Some((function, frame)) => self.publish_quick(at, (entry, frame), function)?,
                    None => self.entries[at.0][at.1].set(Some(entry)),
                }
            }
        }
        asked_failed
    }

    fn no_code(&self, at: Place, frameless: bool, why: &dyn std::fmt::Debug) -> JitError {
        self.later.no_code(at, frameless, why)
    }
}

impl Later<'_> {
    fn no_code(
        &self,
        (program, proc): Place,
        frameless: bool,
        why: &dyn std::fmt::Debug,
    ) -> JitError {
        let form = if frameless { " (frameless form)" } else { "" };
        let name = &self.programs[program].funcs[proc].name;
        JitError::Compile(format!("{name}{form}: {why:?}"))
    }
}

impl Job {
    fn new(at: Place, size: usize, work: Work) -> Self {
        Self {
            at,
            frameless: matches!(work, Work::Frameless(..)),
            size,
            work: Some(work).into(),
            done: OnceLock::new(),
        }
    }

    fn run(&self, later: &Later<'_>, module: &mut JITModule, literals: &Literals) {
        let work = self.work.lock().ok().and_then(|mut work| work.take());
        let lowered = match work {
            Some(Work::Body(id)) => later
                .lower(module, literals, self.at, id)
                .map(|lowered| (lowered.id, lowered.function)),
            Some(Work::Lowered(lowered)) => Ok((lowered.id, lowered.function)),
            Some(Work::Frameless(id, function)) => Ok((id, *function)),
            None => return,
        };
        let done = lowered.map_err(Failure::Lowering).and_then(|(id, body)| {
            if !self.frameless
                && let Some((code, body)) = large::quick_code(&later.configuration, id, &body)
            {
                return Ok((code, Some(body)));
            }
            compile(&*later.configuration.isa, id, body, false)
                .map(|code| (code, None))
                .map_err(|why| Failure::Code(later.no_code(self.at, self.frameless, &why)))
        });
        // Each job is taken by one thread.
        let _ = self.done.set(done);
    }
}

#[cfg(target_family = "wasm")]
pub(super) fn compile(
    isa: &dyn cranelift_codegen::isa::TargetIsa,
    id: ClifFuncId,
    function: NamedFunction,
    export: bool,
) -> Result<Code, cranelift_codegen::CodegenError> {
    let body = calcvba_wasm_code::compile_with_symbols(
        isa,
        function.ir,
        (!export).then_some(function.values.as_slice()),
    )?;
    Ok(Code { id, body, frame: 0 })
}

#[cfg(not(target_family = "wasm"))]
pub(super) fn compile(
    isa: &dyn cranelift_codegen::isa::TargetIsa,
    id: ClifFuncId,
    function: NamedFunction,
    _export: bool,
) -> Result<Code, cranelift_codegen::CodegenError> {
    let mut context = cranelift_codegen::Context::for_function(function.ir);
    context
        .compile(isa, &mut Default::default())
        .map_err(|error| error.inner)?;
    let code = context.compiled_code().expect("just compiled");
    let relocs = code.buffer.relocs().iter();
    Ok(Code {
        id,
        align: u64::from(code.buffer.alignment),
        values: function.values,
        bytes: code.code_buffer().to_vec(),
        frame: (code.buffer.frame_layout()).map_or(0, |layout| layout.frame_to_fp_offset),
        relocs: relocs
            .map(|reloc| ModuleReloc::from_mach_reloc(reloc, &context.func, id))
            .collect(),
    })
}

/// The threads worth using, this one included.
fn cores() -> usize {
    static CORES: OnceLock<usize> = OnceLock::new();
    *CORES.get_or_init(|| {
        std::thread::available_parallelism()
            .map_or(1, std::num::NonZero::get)
            .min(8)
    })
}

/// What a procedure calls and creates in its own program, as far as its instructions tell.
#[derive(Default)]
struct Calls {
    procs: Vec<usize>,
    /// Classes it makes an object of.
    creates: Vec<usize>,
    /// Class and procedure of the only member with the name it calls on an object of unknown
    /// class, which may as well be one of another library.
    members: Vec<(usize, usize)>,
}

impl Calls {
    fn of(program: &CalcProgram, func: &CalcFunc) -> Self {
        let mut calls = Self::default();
        for inst in func.blocks.iter().flat_map(|block| &block.instrs) {
            match inst {
                CalcInst::CallProc { proc, .. } => calls.procs.push(proc.0),
                CalcInst::NewObject { class, .. }
                | CalcInst::Predeclared { class, .. }
                | CalcInst::AsNew {
                    binding: CalcAsNew::ProjectClass { class },
                    ..
                } => {
                    calls.creates.push(class.0);
                    let class = program.classes.get(class.0);
                    let initialize = class.and_then(|class| class.initialize);
                    calls.procs.extend(initialize.map(|proc| proc.0));
                }
                CalcInst::ComCallEarly {
                    method,
                    invoke_kind,
                    recv,
                    ..
                } => {
                    if let Some(member) = program.com_method(*method) {
                        calls.add_member(program, func, recv, &member.name, *invoke_kind);
                    }
                }
                CalcInst::ComCallLate {
                    name,
                    invoke_kind,
                    recv,
                    ..
                } => calls.add_member(program, func, recv, name, *invoke_kind),
                _ => {}
            }
        }
        calls
    }

    fn add_member(
        &mut self,
        program: &CalcProgram,
        func: &CalcFunc,
        receiver: &CalcOperand,
        name: &str,
        kind: TypeLibMemberInvokeKind,
    ) {
        let kind = helpers::project_member_kind_from_raw(raw_member_invoke_kind(kind));
        let declared = match operand_static_ty(program, func, receiver) {
            Ok(CalcTy::Object(ObjClass::Class(class))) => Some(class.0),
            _ => None,
        };
        let mut members = program
            .classes
            .iter()
            .enumerate()
            .filter(|(index, _)| declared.is_none_or(|class| class == *index))
            .flat_map(|(index, class)| class.methods.iter().map(move |method| (index, method)))
            .filter(|(_, method)| {
                Some(method.kind) == kind && method.name.eq_ignore_ascii_case(name)
            });
        if let (Some((class, method)), None) = (members.next(), members.next()) {
            match declared {
                Some(_) => self.procs.push(method.proc.0),
                None => self.members.push((class, method.proc.0)),
            }
        }
    }
}

/// One final entry, identified within the input programs.
pub struct ProcedureCode {
    pub program: usize,
    pub procedure: usize,
    pub frameless: bool,
    pub bytes: Vec<u8>,
    pub names: Vec<String>,
}

impl JitEngine {
    /// Compile every final form without publishing or entering any of them.
    pub fn relocatable_code(
        &self,
        programs: &[&CalcProgram],
    ) -> Result<Vec<ProcedureCode>, JitError> {
        // Project names are the link keys in exported code.
        let mut units = HashSet::new();
        for program in programs {
            if !units.insert(program.unit_name.to_ascii_lowercase()) {
                return Err(JitError::Compile(format!(
                    "ambiguous project name {:?} in relocatable code",
                    program.unit_name
                )));
            }
        }
        let configuration = JitConfiguration::native()?;
        let compiler = Compiler::prepare(
            programs,
            &configuration,
            Some(&mut Vec::new()),
            Preparation::Relocatable,
        )?;
        let code = compiler.into_code(&configuration);
        let result = code.all_forms();
        code.release();
        result
    }
}

impl NativeCode<'_> {
    fn all_forms(&self) -> Result<Vec<ProcedureCode>, JitError> {
        let mut forms = Vec::new();
        for (p, program) in self.later.programs.iter().enumerate() {
            for f in 0..program.funcs.len() {
                let at = (p, f);
                let Some(Waiting::Lowered(body)) = self.waiting.borrow_mut().remove(&at) else {
                    return Err(self.no_code(at, false, &"missing lowered body"));
                };
                forms.push(self.form(at, false, body.id, body.function)?);
                if let Some((id, function)) = self.take_frameless(at)? {
                    forms.push(self.form(at, true, id, *function)?);
                }
            }
        }
        Ok(forms)
    }

    fn form(
        &self,
        at: Place,
        frameless: bool,
        id: ClifFuncId,
        mut function: NamedFunction,
    ) -> Result<ProcedureCode, JitError> {
        let symbols = function.names.take().expect("export bindings");
        #[cfg(not(target_family = "wasm"))]
        let signature = function.ir.signature.to_string().replace(' ', "");
        let code = compile(&*self.later.configuration.isa, id, function, true)
            .map_err(|why| self.no_code(at, frameless, &why))?;
        let (bytes, names) = self.with_module(|module| {
            let callee = |id| {
                let decl = module.declarations().get_function_decl(id);
                // The only module-local call in an ordinary body is its
                // own typed primary entry. Its module id is link-dependent.
                let name = if decl.linkage == Linkage::Local {
                    format!(
                        "typed:{}:{}:{}",
                        serde_json::json!(self.later.programs[at.0].unit_name),
                        at.1,
                        decl.signature.to_string().replace(' ', "")
                    )
                } else {
                    format!("helper:{}", decl.linkage_name(id))
                };
                #[cfg(debug_assertions)]
                {
                    let linkage = if let Some(typed) = name.strip_prefix("typed:") {
                        let (target, signature) = typed.rsplit_once(':').unwrap();
                        assert_eq!(signature, decl.signature.to_string().replace(' ', ""));
                        let (unit, procedure) = target.rsplit_once(':').unwrap();
                        let unit: String = serde_json::from_str(unit).unwrap();
                        let p = symbols::project(&self.later.programs, &unit);
                        format!("ox$typed$p{p}$f{procedure}")
                    } else {
                        name.strip_prefix("helper:").unwrap().to_owned()
                    };
                    assert_eq!(
                        module.get_name(&linkage),
                        Some(cranelift_module::FuncOrDataId::Func(id))
                    );
                }
                name
            };
            #[cfg(target_family = "wasm")]
            return Ok(code.body.relocatable(&symbols, callee));
            #[cfg(not(target_family = "wasm"))]
            code.relocatable(&symbols, callee, signature)
        })?;
        Ok(ProcedureCode {
            program: at.0,
            procedure: at.1,
            frameless,
            bytes,
            names,
        })
    }
}

#[cfg(not(target_family = "wasm"))]
impl Code {
    fn relocatable(
        mut self,
        symbols: &[String],
        callee: impl Fn(ClifFuncId) -> String,
        signature: String,
    ) -> Result<(Vec<u8>, Vec<String>), JitError> {
        use cranelift_codegen::binemit::Reloc;
        use cranelift_module::ModuleRelocTarget as Target;

        let mut names = vec![
            format!("signature:{signature}"),
            format!("frame:{}", self.frame),
            format!("align:{}", self.align),
        ];
        self.relocs.sort_by_key(|r| r.offset);
        for reloc in self.relocs {
            let name = match reloc.name {
                Target::User {
                    namespace: symbols::BINDING,
                    index,
                } => &symbols[index as usize],
                Target::User {
                    namespace: 0,
                    index,
                } => &callee(ClifFuncId::from_u32(index)),
                Target::LibCall(call) => &format!("libcall:{call:?}"),
                Target::KnownSymbol(symbol) => &format!("known:{symbol:?}"),
                Target::FunctionOffset(id, offset) if id == self.id => &format!("self:{offset}"),
                other => {
                    return Err(JitError::Compile(format!(
                        "unsupported relocation target {other:?}"
                    )));
                }
            };
            let width = match reloc.kind {
                Reloc::Abs8 => 8,
                Reloc::Abs4 | Reloc::X86PCRel4 | Reloc::X86CallPCRel4 => 4,
                other => {
                    return Err(JitError::Compile(format!(
                        "unsupported code relocation {other:?}"
                    )));
                }
            };
            let offset = reloc.offset as usize;
            self.bytes[offset..offset + width].fill(0);
            names.push(format!("{offset}:{:?}:{}:{name}", reloc.kind, reloc.addend));
        }
        Ok((self.bytes, names))
    }
}
