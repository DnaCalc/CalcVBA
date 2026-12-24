//! Compiled code whose steps are used up parks where it is ([`calcvba_hal::wait::slices`]), in the
//! middle of a procedure and with its variables in registers: nothing else of its session runs
//! until it goes on.

use super::*;
use crate::inline::trusted;
use calcvba_hal::wait;
use calcvba_rt_abi::host_entry::{INTERRUPT, TYPED_GIVEN_UP, TypedContext};
use std::cell::Cell;

enum Next {
    /// With so many steps.
    GoOn(u64),
    /// A person's interrupt raises its error here.
    Interrupt,
    GivenUp,
    End,
}

/// The place in a procedure that is about to pay for a block.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub(crate) enum At {
    /// The block starts with a statement, whose error a handler could resume.
    Statement,
    Other,
    /// Any block of a frameless body, which raises no errors and has the procedure run again
    /// in its ordinary form.
    Frameless,
}

fn out_of_steps(at: At) -> Next {
    /// After so many blocks without a statement (an empty loop) the error comes anyway.
    const LONGEST_WAIT: u32 = 1000;
    thread_local! {
        static WAITED: Cell<u32> = const { Cell::new(0) };
    }
    if !wait::allowed() {
        return wait::more_steps().map_or(Next::End, Next::GoOn);
    }
    if crate::waiting::given_up() {
        return Next::GivenUp;
    }
    let mut steps = 1;
    if !wait::interrupted() {
        let Some(slice) = wait::end_slice() else {
            return Next::End;
        };
        if !crate::waiting::park() {
            return Next::GivenUp;
        }
        steps = slice;
    }
    if !wait::interrupted() {
        return Next::GoOn(steps);
    }
    let waited = WAITED.get();
    if at == At::Other && waited < LONGEST_WAIT {
        WAITED.set(waited + 1);
        return Next::GoOn(1);
    }
    WAITED.set(0);
    if at != At::Frameless {
        wait::take_interrupted();
    }
    Next::Interrupt
}

/// What [`rt_jit_out_of_steps`] answers, in [`crate::runtime::CurrentSlots`].
pub(crate) struct Answer {
    /// 0 when the procedure does not go on, and then what it leaves with.
    pub(crate) steps: u64,
    pub(crate) status: i32,
    /// All bits set, or 0 when the ordinary form of a frameless call that gave up has no steps
    /// left either: it only ends the run or raises the error of an interrupt.
    pub(crate) kept: u64,
}

impl Default for Answer {
    fn default() -> Self {
        Self {
            steps: 0,
            status: ST_OK,
            kept: u64::MAX,
        }
    }
}

/// # Safety
/// `run` is the live run, and the caller borrows neither it nor its state.
unsafe extern "C" fn rt_jit_out_of_steps(run: *mut JitRun, at: At) {
    let mut answer = Answer::default();
    match out_of_steps(at) {
        Next::GoOn(steps) => answer.steps = steps,
        Next::Interrupt | Next::GivenUp if at == At::Frameless => answer.kept = 0,
        // SAFETY: the caller's contract.
        next => answer.status = unsafe { status_of(&next, (*run).current.state) },
    }
    // SAFETY: the caller's contract; nothing borrows the run while its code is suspended.
    unsafe { &mut *run }.current.answer = answer;
}

/// The status a procedure that does not go on leaves with.
///
/// # Safety
/// `state` is the live state, not borrowed by the caller.
unsafe fn status_of(next: &Next, state: *mut RawExecState) -> i32 {
    match next {
        Next::GoOn(_) => ST_OK,
        Next::Interrupt => {
            let fault = Fault::new(INTERRUPT, calcvba_rt_abi::default_error_message(INTERRUPT));
            // SAFETY: the caller's contract.
            unsafe { calcvba_rt_abi::seat_fault(state, fault) }
        }
        // SAFETY: the caller's contract.
        Next::GivenUp => unsafe { calcvba_rt_abi::give_up(state) },
        Next::End => calcvba_rt_abi::ST_ABORT,
    }
}

/// Pay for a block that no code is emitted for. The status is not `ST_OK` when the run ends.
///
/// # Safety
/// `state` is the live state, not borrowed by the caller.
pub(crate) unsafe fn pay_for_block(state: *mut RawExecState) -> i32 {
    // SAFETY: the caller's contract; no borrow lasts across the wait.
    let pay =
        || unsafe { jit_exec_state_mut(state) }.is_some_and(|exec| exec.consume_execution_step());
    if pay() {
        return ST_OK;
    }
    let next = out_of_steps(At::Other);
    if let Next::GoOn(steps) = next
        // SAFETY: the caller's contract.
        && let Some(exec) = unsafe { jit_exec_state_mut(state) }
    {
        exec.steps = calcvba_rt_abi::StepBudget::new(Some(steps - 1));
    }
    // SAFETY: the caller's contract.
    unsafe { status_of(&next, state) }
}

/// The same for a typed body, which has no `On Error`. The status to leave with, or 0.
///
/// # Safety
/// `context` is the caller's live context.
pub(crate) unsafe extern "C" fn typed_out_of_steps(context: *mut TypedContext) -> i32 {
    match out_of_steps(At::Statement) {
        Next::GoOn(steps) => {
            // SAFETY: the caller's contract.
            unsafe { (*context).remaining_blocks = steps };
            0
        }
        Next::Interrupt => INTERRUPT,
        Next::GivenUp => TYPED_GIVEN_UP,
        Next::End => -1,
    }
}

/// `rt_jit_out_of_steps` for a caller all of whose registers keep their values, so that asking
/// costs a loop nothing until it does.
#[cfg(not(target_family = "wasm"))]
fn keeping_registers() -> Result<usize, JitError> {
    static ENTRY: std::sync::OnceLock<Result<usize, String>> = std::sync::OnceLock::new();
    let build = || -> Result<usize, JitError> {
        let configuration = JitConfiguration::native_with_optimization(true)?;
        let mut module = JITModule::new(configuration.builder());
        let signature = signature(&module);
        let mut context = module.make_context();
        context.func.signature = signature.clone();
        let mut function_context = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut context.func, &mut function_context);
        let block = builder.create_block();
        builder.append_block_params_for_function_params(block);
        builder.switch_to_block(block);
        let args = builder.block_params(block).to_vec();
        let helper = rt_jit_out_of_steps as *const u8;
        crate::inline::call_address(&mut builder, &module, helper, &args, None);
        builder.ins().return_(&[]);
        builder.seal_all_blocks();
        builder.finalize();
        let id = module
            .declare_anonymous_function(&signature)
            .map_err(module_err)?;
        module
            .define_function(id, &mut context)
            .map_err(module_err)?;
        module.finalize_definitions().map_err(module_err)?;
        // The code stays for as long as the process: `JITModule` frees it only when it is told to.
        Ok(module.get_finalized_function(id) as usize)
    };
    ENTRY
        .get_or_init(|| build().map_err(|error| error.to_string()))
        .clone()
        .map_err(JitError::Compile)
}

fn signature(module: &impl Module) -> ir::Signature {
    let mut signature = module.make_signature();
    #[cfg(not(target_family = "wasm"))]
    {
        signature.call_conv = cranelift_codegen::isa::CallConv::PreserveAll;
    }
    signature.params = [POINTER, types::I32].map(AbiParam::new).to_vec();
    signature
}

impl LowerFunc<'_> {
    /// Ask for more steps: their number, or 0 with the reason in [`Answer::status`].
    pub(crate) fn ask_for_steps(
        &self,
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        statement: bool,
    ) -> Result<Value, JitError> {
        let signature = signature(module);
        #[cfg(not(target_family = "wasm"))]
        let address = keeping_registers()?;
        // WebAssembly has locals in place of registers.
        #[cfg(target_family = "wasm")]
        let address = rt_jit_out_of_steps as *const () as usize;
        let signature = builder.import_signature(signature);
        let address = builder.ins().iconst(POINTER, address as i64);
        let (run, at) = match self.frameless() {
            Some(frameless) => (frameless.run, At::Frameless),
            None if statement => (self.run, At::Statement),
            None => (self.run, At::Other),
        };
        let at = builder.ins().iconst(types::I32, i64::from(at as i32));
        let call = builder.ins().call_indirect(signature, address, &[run, at]);
        if let Some(frameless) = self.frameless() {
            frameless.calls.borrow_mut().insert(call);
        }
        let steps = std::mem::offset_of!(JitRun, current.answer.steps) as i32;
        Ok(builder.ins().load(types::I64, trusted(), run, steps))
    }

    /// Why there are no more steps.
    pub(crate) fn status_without_steps(&self, builder: &mut FunctionBuilder<'_>) -> Value {
        let status = std::mem::offset_of!(JitRun, current.answer.status) as i32;
        builder.ins().load(types::I32, trusted(), self.run, status)
    }

    /// The steps the ordinary form of a call has after its frameless form gave up.
    pub(crate) fn steps_after_giving_up(&self, builder: &mut FunctionBuilder<'_>) {
        let kept = std::mem::offset_of!(JitRun, current.answer.kept) as i32;
        let mask = builder.ins().load(types::I64, trusted(), self.run, kept);
        let left = self.steps_left(builder);
        let left = builder.ins().band(left, mask);
        self.set_steps_left(builder, left);
        let all = builder.ins().iconst(types::I64, -1);
        builder.ins().store(trusted(), all, self.run, kept);
    }
}
