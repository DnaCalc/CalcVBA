//! Quick machine code for a large procedure's first calls.
//!
//! The time to allocate registers grows faster than a procedure: it is nine tenths of the 0.8
//! seconds that the code of one with 2,900 instructions takes. So a large procedure first gets code
//! from Cranelift's one-pass allocator, which is ready in a fifth of the time and runs at about two
//! thirds of the speed. Its second call starts making the optimized code on another thread. The
//! calls after that thread is done run the optimized code; one that is running finishes in the
//! code it began in.
//!
//! Until then the entry table holds a stub that asks [`rt_jit_large`] which code to run, so what
//! calls the procedure knows nothing of this.

use super::ahead::{Code, compile};
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

/// The instructions and values of a function in Cranelift's form that make it large. Below it the
/// optimized code is ready within about 40 ms.
#[cfg(not(test))]
const LARGE: usize = 30_000;
/// Small enough for a test.
#[cfg(test)]
const LARGE: usize = 2_000;
/// A large procedure that has code.
pub(super) struct Large {
    quick: JitEntryFn,
    /// The native stack frame of the quick code, which keeps every value there: often six times
    /// that of the optimized code.
    frame: u32,
    optimized: Optimized,
}

enum Optimized {
    /// The function to optimize, and whether the procedure was called yet.
    Waiting(Box<NamedFunction>, bool),
    Making(ClifFuncId, Job),
    Made(JitEntryFn),
    /// Every call reports why.
    Failed(String),
}

impl Large {
    /// Its code goes, so what a thread still makes of it is of no use any more.
    pub(super) fn finish(self) {
        if let Optimized::Making(_, job) = self.optimized {
            job.abandon();
        }
    }
}

/// The thread that optimizes a procedure. It owns all it works on.
struct Job {
    thread: std::thread::JoinHandle<Result<Code, String>>,
    abandoned: Arc<AtomicBool>,
}

impl Job {
    fn start(
        make: impl FnOnce() -> Result<Code, String> + Send + 'static,
    ) -> std::io::Result<Self> {
        #[cfg(windows)]
        keep_library_loaded()?;
        let abandoned = Arc::new(AtomicBool::new(false));
        let unwanted = abandoned.clone();
        let thread = std::thread::Builder::new()
            .name("calcvba-jit".into())
            .spawn(move || {
                if unwanted.load(Ordering::Relaxed) {
                    return Err("no longer wanted".into());
                }
                make()
            })?;
        Ok(Self { thread, abandoned })
    }

    /// Nothing of this crate's code may run when the library that holds it is unloaded, so this
    /// waits for the thread. Not on Windows, where a thread that ends runs the destructors of its
    /// thread-locals, and so perhaps this, under the loader's lock: every other thread needs that
    /// lock to begin and to end, so waiting for one would never end. There the library stays
    /// loaded ([`keep_library_loaded`]).
    fn abandon(self) {
        self.abandoned.store(true, Ordering::Relaxed);
        if !cfg!(windows) {
            let _ = self.thread.join();
        }
    }
}

/// Keep the library that holds this code in the process until it ends.
#[cfg(windows)]
fn keep_library_loaded() -> std::io::Result<()> {
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN, GetModuleHandleExW,
    };
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN;
    let mut module = std::ptr::null_mut();
    let within = keep_library_loaded as *const () as *const u16;
    // SAFETY: with this flag the name is any address inside the library, and `module` is writable.
    if unsafe { GetModuleHandleExW(flags, within, &mut module) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// The code to begin with, and the function to optimize later; `None` for a procedure that gets
/// optimized code at once.
pub(super) fn quick_code(
    configuration: &JitConfiguration,
    id: ClifFuncId,
    function: &NamedFunction,
) -> Option<(Code, Box<NamedFunction>)> {
    // WebAssembly has no registers to allocate, and no thread to optimize on.
    if cfg!(target_family = "wasm") {
        return None;
    }
    static ISA: OnceLock<Option<Arc<dyn cranelift_codegen::isa::TargetIsa>>> = OnceLock::new();
    let dfg = &function.ir.dfg;
    if dfg.num_insts() + dfg.num_values() < LARGE || !configuration.optimizes() {
        return None;
    }
    let isa = ISA
        .get_or_init(|| native_isa("none", "single_pass").ok())
        .as_ref()?;
    // A function this allocator refuses is optimized at once, and that reports what is wrong.
    let code = compile(&**isa, id, function.clone(), false).ok()?;
    Some((code, Box::new(function.clone())))
}

impl NativeCode<'_> {
    /// Put the stub for quick code into the entry table. The code is finished.
    pub(super) fn publish_quick(
        &self,
        at: (usize, usize),
        (quick, frame): (JitEntryFn, u32),
        function: Box<NamedFunction>,
    ) -> Result<(), JitError> {
        let (id, name, stub) = self.with_module(|module| {
            let mut stub = ir::Function::new();
            stub.signature = entry_signature(module);
            let mut called = stub.signature.clone();
            let symbols = Symbols::default();
            called.params.push(AbiParam::new(types::I32));
            called.params.push(AbiParam::new(types::I32));
            let mut context = FunctionBuilderContext::new();
            let mut builder = FunctionBuilder::new(&mut stub, &mut context);
            let block = builder.create_block();
            builder.append_block_params_for_function_params(block);
            builder.switch_to_block(block);
            let mut args = builder.block_params(block).to_vec();
            for number in [at.0, at.1] {
                args.push(builder.ins().iconst(types::I32, number as i64));
            }
            let called = builder.import_signature(called);
            let helper = symbols.helper(&mut builder, helper!(rt_jit_large));
            let call = builder.ins().call_indirect(called, helper, &args);
            let status = builder.inst_results(call)[0];
            builder.ins().return_(&[status]);
            builder.seal_all_blocks();
            builder.finalize();
            let id = module
                .declare_anonymous_function(&stub.signature)
                .map_err(module_err)?;
            let name = &self.later.programs[at.0].funcs[at.1].name;
            Ok((id, format!("{name} (stub)"), symbols.finish(stub)))
        })?;
        let stub = self.define(id, stub, &name)?;
        // SAFETY: the stub was given `entry_signature`, as in `generate`.
        let stub = unsafe { std::mem::transmute::<*const u8, JitEntryFn>(stub) };
        let optimized = Optimized::Waiting(function, false);
        self.large.borrow_mut().insert(
            at,
            Large {
                quick,
                frame,
                optimized,
            },
        );
        self.entries[at.0][at.1].set(Some(stub));
        Ok(())
    }

    /// The code that a call of a large procedure runs.
    fn large_entry(&self, at: (usize, usize)) -> Result<JitEntryFn, JitError> {
        let mut large = self.large.borrow_mut();
        let Some(Large {
            quick,
            frame,
            optimized,
        }) = large.get_mut(&at)
        else {
            return Err(JitError::Runtime("the procedure has no quick code".into()));
        };
        // Without room for the quick code's frame the call waits for the optimized code.
        let room = crate::stack_guard::native_stack_has(*frame as usize);
        loop {
            match optimized {
                Optimized::Waiting(_, called @ false) if room => {
                    *called = true;
                    return Ok(*quick);
                }
                Optimized::Making(_, job) if room && !job.thread.is_finished() => {
                    return Ok(*quick);
                }
                Optimized::Made(entry) => {
                    self.entries[at.0][at.1].set(Some(*entry));
                    return Ok(*entry);
                }
                Optimized::Failed(why) => return Err(JitError::Compile(why.clone())),
                _ => {}
            }
            let lost = Optimized::Failed("optimizing the procedure failed".into());
            let now = std::mem::replace(optimized, lost);
            *optimized = self.optimize(at, now).unwrap_or_else(Optimized::Failed);
        }
    }

    /// Start the thread that optimizes a procedure, or take what it made.
    fn optimize(&self, at: (usize, usize), now: Optimized) -> Result<Optimized, String> {
        let name = &self.later.programs[at.0].funcs[at.1].name;
        let failed = |why: &dyn std::fmt::Debug| format!("{name}: {why:?}");
        match now {
            Optimized::Waiting(function, _) => {
                let isa = self.later.configuration.isa.clone();
                let id = self
                    .with_module(|module| {
                        module
                            .declare_anonymous_function(&function.ir.signature)
                            .map_err(module_err)
                    })
                    .map_err(|why| failed(&why))?;
                let made =
                    move || compile(&*isa, id, *function, false).map_err(|why| format!("{why:?}"));
                Job::start(made)
                    .map(|job| Optimized::Making(id, job))
                    .map_err(|why| failed(&why))
            }
            Optimized::Making(id, job) => {
                let code = match job.thread.join() {
                    Ok(code) => code.map_err(|why| failed(&why))?,
                    Err(panic) => std::panic::resume_unwind(panic),
                };
                let made = self.with_module(|module| {
                    code.define(module)?;
                    module.finalize_definitions().map_err(module_err)?;
                    Ok(module.get_finalized_function(id))
                });
                let made = made.map_err(|why| failed(&why))?;
                // SAFETY: the body has `entry_signature`, as in `generate`.
                let made = unsafe { std::mem::transmute::<*const u8, JitEntryFn>(made) };
                Ok(Optimized::Made(made))
            }
            done => Ok(done),
        }
    }

    /// Wait until every large procedure called twice has its optimized code ready.
    #[cfg(all(test, not(target_family = "wasm")))]
    pub(crate) fn wait_for_optimized(&self) {
        while self.large.borrow().values().any(|large| {
            matches!(&large.optimized, Optimized::Making(_, job) if !job.thread.is_finished())
        }) {
            std::thread::yield_now();
        }
    }

    #[cfg(all(test, not(target_family = "wasm")))]
    pub(crate) fn set_quick_frame(&self, program: usize, proc: usize, bytes: u32) {
        let mut large = self.large.borrow_mut();
        large.get_mut(&(program, proc)).expect("quick code").frame = bytes;
    }

    /// Which form a call of the procedure runs next: `None` for one that is not large.
    #[cfg(all(test, not(target_family = "wasm")))]
    pub(crate) fn is_optimized(&self, program: usize, proc: usize) -> Option<bool> {
        let large = self.large.borrow();
        let large = large.get(&(program, proc))?;
        Some(matches!(large.optimized, Optimized::Made(_)))
    }
}

/// Run a large procedure, whose frame its caller pushed, in the code it has now.
///
/// # Safety
/// As for the entry of a procedure; `program` and `proc` are the stub's own.
pub(crate) unsafe extern "C" fn rt_jit_large(
    run: *mut JitRun,
    state: *mut RawExecState,
    program: u32,
    proc: u32,
) -> i32 {
    status_guard(|| {
        let at = (program as usize, proc as usize);
        // SAFETY: the stub passes on its caller's live run; this borrow ends before the entry.
        let image = unsafe { run.as_ref() }.and_then(|run| program_image(run, at.0));
        // SAFETY: the code outlives the run, and it made this stub.
        let Some(code) = image.and_then(|image| unsafe { image.code.as_ref() }) else {
            return ST_FAULT;
        };
        match code.large_entry(at) {
            // SAFETY: the caller's obligations for the stub are those for this entry.
            Ok(entry) => unsafe { entry(run, state) },
            // SAFETY: compiled code supplies its live execution state.
            Err(error) => unsafe { frame_error_status(state, Some(error)) },
        }
    })
}
