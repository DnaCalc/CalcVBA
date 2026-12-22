//! Registers JIT AddressOf callbacks for a synchronous native call and runs them on the
//! owning VBA thread.

use super::*;
use crate::helpers::after_jit_frame_pop;
use calcvba_rt_abi::native_callback::{self, CallbackOutcome, ScopedCallbacks};
use calcvba_runtime::CallbackExecutor;

pub(crate) struct JitCallbackExecutor {
    state: *mut RawExecState,
    run: *mut JitRun,
    program: usize,
    outcome: CallbackOutcome<CallbackFailure>,
}

impl CallbackExecutor for JitCallbackExecutor {
    fn invoke_callback(&mut self, proc_token: usize, args: &[isize]) -> isize {
        // SAFETY: the executor is registered only while its Declare call runs on this thread,
        // and the JIT's helpers hold no borrow of the run or state across that call.
        self.outcome.invoke(|| unsafe {
            run_callback(self.state, self.run, self.program, proc_token, args)
        })
    }
}

pub(crate) enum CallbackFailure {
    Fault(Fault),
    Status(i32),
}

impl JitCallbackExecutor {
    pub(crate) fn take_failure(&mut self) -> Option<CallbackFailure> {
        self.outcome.failure.take()
    }
}

/// Replaces the AddressOf values in the arguments with scoped native thunk addresses.
///
/// # Safety
/// The run and state are live on this thread for the entire Declare call.
pub(crate) unsafe fn register_callbacks(
    state: *mut RawExecState,
    run: *mut JitRun,
    policy: &calcvba_hal::HostPolicy,
    descriptor: &calcvba_bundle::ExternalCallDescriptor,
    cells: &mut [Option<Variant>],
) -> Result<Option<ScopedCallbacks<JitCallbackExecutor>>, Fault> {
    let mut callbacks = None;
    for (index, cell) in cells.iter_mut().enumerate() {
        let Some(value) = cell.as_mut() else {
            continue;
        };
        let Some(proc_token) = value.as_proc_ref() else {
            continue;
        };
        let long_ptr =
            descriptor.param_types.get(index) == Some(&calcvba_bundle::DeclareParamType::LongPtr);
        let by_ref = descriptor.param_by_ref.get(index).copied().unwrap_or(false);
        if !long_ptr || by_ref {
            return Err(Fault::internal(
                "AddressOf proc passed to an unsupported Declare parameter",
            ));
        }
        if !native_callback::is_synchronous(policy, descriptor, index) {
            return Err(Fault::internal(
                "AddressOf needs a synchronous native callback contract",
            ));
        }
        // SAFETY: the run and its installed program stay live throughout this Declare call.
        let (program, image) = current_program_image(unsafe { &*run })
            .ok_or_else(|| Fault::internal("missing native callback program"))?;
        let signature = if native_callback::LINUX_THUNKS {
            // SAFETY: the program pointer is installed by the owning CompiledImage.
            let signature = unsafe { image.program.as_ref() }
                .and_then(|program| program.funcs.get(proc_token))
                .and_then(native_callback::signature)
                .ok_or_else(|| Fault::new(5, "native callback signature is unsupported"))?;
            Some(signature)
        } else {
            None
        };
        let callbacks = callbacks.get_or_insert_with(|| {
            ScopedCallbacks::new(JitCallbackExecutor {
                state,
                run,
                program,
                outcome: CallbackOutcome::default(),
            })
        });
        // SAFETY: the synchronous contract bounds the thunk's use, and the run stays live
        // until the Declare call releases these registrations.
        *value =
            unsafe { callbacks.register(proc_token, signature.as_ref()) }.map_err(|error| {
                match error {
                    calcvba_runtime::CallbackThunkError::Exhausted => {
                        Fault::new(7, error.to_string())
                    }
                    calcvba_runtime::CallbackThunkError::UnsupportedPlatform => {
                        Fault::internal("AddressOf native callback thunks on this platform")
                    }
                    calcvba_runtime::CallbackThunkError::UnsupportedSignature => {
                        Fault::new(5, error.to_string())
                    }
                }
            })?;
    }
    Ok(callbacks)
}

/// Runs the registered procedure and captures any fault for the Declare caller.
///
/// # Safety
/// The thunk calls back into its live run on the owning thread during the Declare call.
unsafe fn run_callback(
    state: *mut RawExecState,
    run: *mut JitRun,
    program_index: usize,
    proc: usize,
    raw_args: &[isize],
) -> Result<Variant, CallbackFailure> {
    let missing = || CallbackFailure::Fault(Fault::internal("missing native callback"));
    // SAFETY: a short read-only borrow, ended before the entry runs.
    let image = program_image(unsafe { &*run }, program_index).ok_or_else(missing)?;
    if image.program.is_null() || image.functions.is_null() || proc >= image.function_count {
        return Err(missing());
    }
    // SAFETY: installed from the owning CompiledImage for this run.
    let program = unsafe { &*image.program };
    let func = program.funcs.get(proc).ok_or_else(missing)?;
    let internal = |error: JitError| CallbackFailure::Fault(Fault::internal(error.to_string()));
    // SAFETY: the run is live for this callback and the borrow ends before entry.
    let mut frame = unsafe { &mut *run }
        .new_frame(program_index, proc)
        .map_err(|error| match error {
            None => CallbackFailure::Fault(Fault::standard(28)),
            Some(error) => internal(error),
        })?;
    // After the frame, whose stack check leaves room to make the code.
    let entry = image.entry(proc).map_err(internal)?;
    for (index, raw) in raw_args.iter().copied().enumerate().take(func.param_count) {
        if let (Some(local), Some(slot)) = (func.locals.get(index), frame.locals.get_mut(index)) {
            *slot = native_callback::argument(raw, &local.ty);
        }
    }
    let saved_err = {
        // SAFETY: the live runtime state, borrowed only until the activation is entered.
        let exec = unsafe { jit_exec_state_mut(state) }.ok_or_else(missing)?;
        let saved = (*exec.err_engine).clone();
        exec.err_engine.enter_activation();
        saved
    };
    // SAFETY: the run borrow ends before entry.
    unsafe { &mut *run }.push_frame(frame);
    // SAFETY: the JIT entry ABI with the run's stable roots; no typed borrow spans the call.
    let status = unsafe { entry(run, state) };
    let (result, cleanup) = {
        // SAFETY: the compiled callback returned and no typed run borrow is live.
        let run_ref = unsafe { &mut *run };
        if let Some(frame) = run_ref.pop_frame() {
            let value = func
                .return_local
                .and_then(|ret| frame.locals.get(ret.0))
                .cloned()
                .unwrap_or_else(Variant::empty);
            // SAFETY: the completed frame is no longer borrowed by a compiled entry.
            let cleanup = unsafe { after_jit_frame_pop(run_ref, state, &frame) };
            run_ref.recycle(frame);
            (value, cleanup)
        } else {
            (Variant::empty(), ST_FAULT)
        }
    };
    // SAFETY: entry and frame cleanup have finished, so the state can be borrowed again.
    let exec = unsafe { jit_exec_state_mut(state) }.ok_or_else(missing)?;
    let status = if status == ST_OK { cleanup } else { status };
    let err = std::mem::replace(&mut *exec.err_engine, saved_err);
    match status {
        ST_OK => Ok(result),
        ST_FAULT if err.err.number != 0 => Err(CallbackFailure::Fault(Fault {
            code: err.err.number,
            message: err.err.description,
            source: Some(err.err.source),
            help_file: Some(err.err.help_file),
            help_context: Some(err.err.help_context),
        })),
        ST_FAULT => Err(missing()),
        status => Err(CallbackFailure::Status(status)),
    }
}
