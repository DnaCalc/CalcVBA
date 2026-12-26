//! COM events in the JIT (design doc, step 8c): the run is the thread's event executor while it
//! executes, so a COM event fired inside a host call runs its WithEvents handler synchronously,
//! as VBA does (VM3 registers itself around each host call; the JIT's helpers hold no borrow of
//! the run across one, so one registration covers the run). An error the handler leaves
//! unhandled ends the run once the host call returns (`ST_ABORT` with the fault recorded), and
//! so does `End` in a handler (`ST_HALT`).
use super::*;
use crate::helpers::{
    after_jit_frame_pop, invoke_project_member_with_me, invoke_project_procedure_values,
};
use calcvba_runtime::com::DISP_E_PARAMNOTFOUND;
use calcvba_runtime::events::{EventExecutor, EventFault, ExecutorScope, MemberFault};
use calcvba_runtime::{
    ObjectRef, ObjectRefExt, RuntimeMemberBacking, RuntimeMemberDescriptor,
    RuntimeMemberInvokeKind, RuntimeValueType, VarType, default_error_message,
};
use std::ptr::NonNull;

/// Runs WithEvents handlers on a JIT run.
pub(crate) struct JitEventExecutor {
    state: *mut RawExecState,
    run: *mut JitRun,
}

/// Takes a host call's frames off the run when a panic passes the handler or member it runs: an
/// event's name the source's argument storage, which is gone once the source has its error.
struct UnwindTo {
    run: *mut JitRun,
    depth: usize,
}

impl UnwindTo {
    /// A guard for the frame `run` has just pushed.
    fn before_last(run: *mut JitRun) -> Self {
        // SAFETY: the caller pushed onto this live run, and that borrow has ended.
        let depth = unsafe { &*run }.frames.len() - 1;
        Self { run, depth }
    }
}

impl Drop for UnwindTo {
    fn drop(&mut self) {
        // SAFETY: the run outlives the delivery that made this guard, and no borrow of it is
        // held while the handler's panic unwinds.
        let run = unsafe { &mut *self.run };
        while run.frames.len() > self.depth {
            drop(run.pop_frame());
        }
    }
}

impl EventExecutor for JitEventExecutor {
    fn deliver_event(
        &mut self,
        key: u64,
        dispid: i32,
        args: &[Variant],
    ) -> Result<bool, EventFault> {
        let (state, run) = (self.state, self.run);
        // The host's own frames are between the handler and the run, and cannot be parked.
        let _wait = calcvba_hal::wait::scope(false);
        // SAFETY: as for the state below.
        let _stack = unsafe { crate::waiting::OnThisStack::enter(run) };
        let call = {
            // SAFETY: the executor is registered only while its run executes on this thread, and a
            // host call (the only place an event arrives) holds no borrow of the state.
            let Some(exec) = (unsafe { jit_exec_state_mut(state) }) else {
                return Ok(false);
            };
            exec.com_event_call(key, dispid, args)
        };
        let Some(call) = call else {
            return Ok(false);
        };
        // The arguments live in a temporary frame; a reference (a ByRef argument, the server's
        // storage) is passed as an alias of its slot, so the handler writes through it.
        let descriptors: Vec<JitCallArgDesc> = call
            .args
            .iter()
            .enumerate()
            .map(|(index, arg)| JitCallArgDesc {
                kind: if arg.byref_target().is_some() {
                    JIT_CALL_ARG_BYREF_ALIAS
                } else {
                    JIT_CALL_ARG_BYVAL_VARIANT
                },
                aux: JIT_VARIANT_OPERAND_PLACE,
                value: 0,
                area: AREA_TEMP as i32,
                index: index as i32,
            })
            .collect();
        let names = vec![
            JitCallArgNameDesc {
                ptr: 0,
                len: -1,
                _pad: 0,
            };
            descriptors.len()
        ];
        let temps = call.args;
        let frame = JitFrame {
            template: std::ptr::null(),
            stack_used: 0,
            program_index: call.program,
            local_types: std::rc::Rc::new([]),
            temp_types: vec![CalcTy::Variant; temps.len()].into(),
            locals: Vec::new(),
            temps,
            pointer_strings: Vec::new(),
            ref_locks: Vec::new(),
            loop_locks: Vec::new(),
            aliases: Vec::new(),
            gosub_stack: Vec::new(),
            saved_err: RtSavedErrState::default(),
            current_line: 0,
            site: 0,
            native_low: 0,
        };
        // SAFETY: as above; this push borrow ends before the handler is entered.
        unsafe { &mut *run }.push_frame(frame);
        let unwinding = UnwindTo::before_last(run);
        // SAFETY: the temporary frame owns the arguments for this synchronous call; no run borrow
        // spans the handler.
        let result = unsafe {
            invoke_project_member_with_me(
                run,
                state,
                call.program,
                call.handler,
                call.me,
                &descriptors,
                &names,
            )
        };
        std::mem::forget(unwinding);
        // SAFETY: the handler returned and the temporary frame is topmost again.
        let run_ref = unsafe { &mut *run };
        if run_ref.pop_frame().is_some() {
            after_jit_frame_pop(run_ref);
        }
        match result {
            Ok(_) => Ok(true),
            Err(ST_HALT) => {
                // `End` in the handler ends the whole run once the host call returns; the source
                // sees the event as handled (Excel, probe events8end).
                // SAFETY: the handler returned; the state may be borrowed again.
                if let Some(exec) = unsafe { jit_exec_state_mut(state) } {
                    exec.events
                        .pending_abort
                        .get_or_insert(calcvba_rt_abi::RunAbort::End);
                }
                Ok(true)
            }
            Err(_) => {
                // SAFETY: the handler returned; the state may be borrowed again.
                let Some(exec) = (unsafe { jit_exec_state_mut(state) }) else {
                    return Err(EventFault {
                        number: 51,
                        description: default_error_message(51).into(),
                        source: calcvba_runtime::Utf16String::new(),
                    });
                };
                let err = &exec.err_engine.err;
                let mut fault = Fault::described(err.number, err.description.clone());
                fault.source = Some(err.source.clone());
                let reported = EventFault {
                    number: err.number,
                    description: err.description.clone(),
                    source: err.source.clone(),
                };
                exec.events
                    .pending_abort
                    .get_or_insert(calcvba_rt_abi::RunAbort::Fault(fault));
                Err(reported)
            }
        }
    }

    fn call_project_procedure(
        &mut self,
        unit: usize,
        proc: usize,
        args: Vec<Variant>,
    ) -> Result<Variant, MemberFault> {
        let nested = Self { ..*self };
        // SAFETY: the active run is suspended inside a host call, and no borrow of it is held.
        let outcome = unsafe {
            crate::waiting::deliver(self.run, self.state, move || {
                nested.run_procedure(unit, proc, &args)
            })
        };
        outcome.unwrap_or_else(|| Err(MemberFault::from_number(5)))
    }

    fn call_project_handler(
        &mut self,
        unit: usize,
        proc: usize,
        me: Variant,
        args: &mut [Variant],
    ) -> Result<(), EventFault> {
        let nested = Self { ..*self };
        let mut values = args.to_vec();
        let unavailable = || EventFault {
            number: 5,
            description: default_error_message(5).into(),
            source: calcvba_runtime::Utf16String::new(),
        };
        // SAFETY: as in `call_project_procedure`.
        let outcome = unsafe {
            crate::waiting::deliver(self.run, self.state, move || {
                let result = nested.run_handler(unit, proc, me, &mut values);
                (result, values)
            })
        };
        let (result, values) = outcome.unwrap_or_else(|| (Err(unavailable()), args.to_vec()));
        for (arg, value) in args.iter_mut().zip(values) {
            *arg = value;
        }
        result
    }

    fn invoke_member(
        &mut self,
        object: ObjectRef,
        member: &'static RuntimeMemberDescriptor,
        invoke_kind: RuntimeMemberInvokeKind,
        args: &mut [Variant],
        aliases: &[usize],
    ) -> Result<Variant, MemberFault> {
        let (state, run) = (self.state, self.run);
        // As for `deliver_event`.
        let _wait = calcvba_hal::wait::scope(false);
        // SAFETY: the active run is suspended inside a host call, and no borrow of it is held.
        let _stack = unsafe { crate::waiting::OnThisStack::enter(run) };
        if aliases.len() != args.len()
            || aliases
                .iter()
                .enumerate()
                .any(|(index, &first)| first > index || aliases[first] != first)
        {
            return Err(MemberFault::from_number(5));
        }

        let program_index = object.bundle_id() as usize;
        // Preserve the caller's ErrEngine across an incoming COM member callback so an exception
        // returned via `EXCEPINFO` does not corrupt the outer active run's `On Error` state.
        let saved_err = {
            // SAFETY: the active run is suspended inside a host call with no live `ExecState` borrow.
            let Some(exec) = (unsafe { jit_exec_state_mut(state) }) else {
                return Err(MemberFault::from_number(51));
            };
            exec.err_engine.clone()
        };

        let read_and_restore_fault =
            |state: *mut RawExecState, saved_err: Box<calcvba_rt_abi::ErrEngine>| -> MemberFault {
                // SAFETY: member invocation returned; `ExecState` is unborrowed.
                let Some(exec) = (unsafe { jit_exec_state_mut(state) }) else {
                    return MemberFault::from_number(51);
                };
                let err = &exec.err_engine.err;
                let fault = MemberFault {
                    number: if err.number != 0 { err.number } else { 51 },
                    description: if err.description.is_empty() {
                        default_error_message(if err.number != 0 { err.number } else { 51 }).into()
                    } else {
                        err.description.clone()
                    },
                    source: err.source.clone(),
                    help_file: err.help_file.clone(),
                    help_context: err.help_context,
                    compile: false,
                };
                *exec.err_engine = *saved_err;
                fault
            };

        match member.backing {
            RuntimeMemberBacking::Proc(proc) => {
                let descriptors: Vec<JitCallArgDesc> = args
                    .iter()
                    .enumerate()
                    .map(|(index, arg)| {
                        let is_param_array =
                            member.params.get(index).is_some_and(|p| p.param_array);
                        let is_optional_missing =
                            member.params.get(index).is_some_and(|p| p.optional)
                                && arg.vtype() == VarType::Error
                                && arg.as_error_code() == Some(DISP_E_PARAMNOTFOUND);
                        if is_optional_missing {
                            JitCallArgDesc {
                                kind: JIT_CALL_ARG_OMITTED,
                                aux: 0,
                                value: 0,
                                area: 0,
                                index: 0,
                            }
                        } else if is_param_array {
                            JitCallArgDesc {
                                kind: JIT_CALL_ARG_PACKED,
                                aux: JIT_VARIANT_OPERAND_PLACE,
                                value: 0,
                                area: AREA_TEMP as i32,
                                index: aliases[index] as i32,
                            }
                        } else {
                            JitCallArgDesc {
                                kind: JIT_CALL_ARG_BYREF_ALIAS,
                                aux: JIT_VARIANT_OPERAND_PLACE,
                                value: 0,
                                area: AREA_TEMP as i32,
                                index: aliases[index] as i32,
                            }
                        }
                    })
                    .collect();
                let names = vec![
                    JitCallArgNameDesc {
                        ptr: 0,
                        len: -1,
                        _pad: 0,
                    };
                    descriptors.len()
                ];
                let temps = args.to_vec();
                let frame = JitFrame {
                    template: std::ptr::null(),
                    stack_used: 0,
                    program_index,
                    local_types: std::rc::Rc::new([]),
                    temp_types: vec![CalcTy::Variant; temps.len()].into(),
                    locals: Vec::new(),
                    temps,
                    pointer_strings: Vec::new(),
                    ref_locks: Vec::new(),
                    loop_locks: Vec::new(),
                    aliases: Vec::new(),
                    gosub_stack: Vec::new(),
                    saved_err: RtSavedErrState::default(),
                    current_line: 0,
                    site: 0,
                    native_low: 0,
                };
                // SAFETY: bounded push borrow ends before compiled entry.
                unsafe { &mut *run }.push_frame(frame);
                let unwinding = UnwindTo::before_last(run);
                // SAFETY: temporary frame owns the argument cells for this synchronous call; no
                // run borrow spans the member body.
                let result = unsafe {
                    invoke_project_member_with_me(
                        run,
                        state,
                        program_index,
                        proc,
                        Variant::from_object_ref(object),
                        &descriptors,
                        &names,
                    )
                };
                std::mem::forget(unwinding);
                // SAFETY: member returned; temporary frame is topmost again.
                let run_ref = unsafe { &mut *run };
                if let Some(frame) = run_ref.pop_frame() {
                    for (index, slot) in args.iter_mut().enumerate() {
                        if let Some(updated) = frame.temps.get(aliases[index]) {
                            *slot = updated.clone();
                        }
                    }
                    after_jit_frame_pop(run_ref);
                }
                match result {
                    Ok(value) => {
                        // SAFETY: member completed cleanly; restore caller's ErrEngine.
                        if let Some(exec) = unsafe { jit_exec_state_mut(state) } {
                            *exec.err_engine = *saved_err;
                        }
                        Ok(value)
                    }
                    Err(ST_HALT) => {
                        // SAFETY: member halted via `End`; record pending abort for outer run.
                        if let Some(exec) = unsafe { jit_exec_state_mut(state) } {
                            *exec.err_engine = *saved_err;
                            exec.events
                                .pending_abort
                                .get_or_insert(calcvba_rt_abi::RunAbort::End);
                        }
                        Ok(Variant::empty())
                    }
                    Err(_) => Err(read_and_restore_fault(state, saved_err)),
                }
            }
            RuntimeMemberBacking::Field(field_token) => {
                let outcome = match invoke_kind {
                    RuntimeMemberInvokeKind::PropertyGet | RuntimeMemberInvokeKind::Method => {
                        if !args.is_empty() {
                            Err(MemberFault::from_number(450))
                        } else {
                            // SAFETY: live run/state roots; no borrow held across As New init.
                            match unsafe {
                                project_field_get_with_as_new_for_jit(
                                    run,
                                    state,
                                    &object,
                                    field_token,
                                )
                            } {
                                Ok(raw) => {
                                    let target_ty =
                                        member.return_type.unwrap_or(RuntimeValueType::Variant);
                                    calcvba_rt_abi::coerce_value_for_runtime_type(&raw, target_ty)
                                        .map_err(|fault| MemberFault {
                                            number: fault.code,
                                            description: fault.message,
                                            source: fault.source.unwrap_or_default(),
                                            help_file: fault.help_file.unwrap_or_default(),
                                            help_context: fault.help_context.unwrap_or(0),
                                            compile: false,
                                        })
                                }
                                Err(_) => Err(read_and_restore_fault(state, saved_err.clone())),
                            }
                        }
                    }
                    RuntimeMemberInvokeKind::PropertyLet => {
                        let [value] = args else {
                            return Err(MemberFault::from_number(450));
                        };
                        let target_ty = member
                            .params
                            .last()
                            .map_or(RuntimeValueType::Variant, |param| param.value_type);
                        match calcvba_rt_abi::coerce_value_for_runtime_type(value, target_ty) {
                            Ok(coerced) => {
                                object.project_field_set(field_token, coerced);
                                Ok(Variant::empty())
                            }
                            Err(fault) => Err(MemberFault {
                                number: fault.code,
                                description: fault.message,
                                source: fault.source.unwrap_or_default(),
                                help_file: fault.help_file.unwrap_or_default(),
                                help_context: fault.help_context.unwrap_or(0),
                                compile: false,
                            }),
                        }
                    }
                    RuntimeMemberInvokeKind::PropertySet => {
                        let [value] = args else {
                            return Err(MemberFault::from_number(450));
                        };
                        if value.vtype() != VarType::Object {
                            Err(MemberFault::from_number(424))
                        } else {
                            object.project_field_set(field_token, value.clone());
                            Ok(Variant::empty())
                        }
                    }
                };
                // SAFETY: restore outer run's ErrEngine.
                if let Some(exec) = unsafe { jit_exec_state_mut(state) } {
                    *exec.err_engine = *saved_err;
                }
                outcome
            }
            RuntimeMemberBacking::None => Err(MemberFault::from_number(438)),
        }
    }
}

impl JitEventExecutor {
    fn run_procedure(
        &self,
        unit: usize,
        proc: usize,
        args: &[Variant],
    ) -> Result<Variant, MemberFault> {
        let (state, run) = (self.state, self.run);
        // The caller's Err state survives a nested call that ends with an error or `End`.
        let saved_err = {
            // SAFETY: the active run is suspended inside a host call with no live `ExecState` borrow.
            let Some(exec) = (unsafe { jit_exec_state_mut(state) }) else {
                return Err(MemberFault::from_number(51));
            };
            (exec.err_engine.clone(), exec.events.pending_abort.is_some())
        };
        let (saved_err, aborting) = saved_err;
        // SAFETY: `state` and `run` are the active run's roots, unborrowed inside the host call.
        let result = unsafe { invoke_project_procedure_values(run, state, unit, proc, args) };
        // SAFETY: the call returned; `ExecState` is unborrowed.
        let Some(exec) = (unsafe { jit_exec_state_mut(state) }) else {
            return Err(MemberFault::from_number(51));
        };
        match result {
            // What the procedure left in `Err` is there after `Application.Run`, as after a direct
            // call (Excel 16.0.20625).
            Ok(value) => Ok(value),
            Err(ST_HALT) => {
                *exec.err_engine = *saved_err;
                exec.events
                    .pending_abort
                    .get_or_insert(calcvba_rt_abi::RunAbort::End);
                Ok(Variant::empty())
            }
            Err(_) => {
                // A procedure that failed to compile left its diagnostic as the run's abort.
                if !aborting
                    && let Some(calcvba_rt_abi::RunAbort::Compile(message)) =
                        &exec.events.pending_abort
                {
                    let mut fault = MemberFault::from_number(51);
                    fault.description = message.as_str().into();
                    fault.compile = true;
                    *exec.err_engine = *saved_err;
                    return Err(fault);
                }
                let err = &exec.err_engine.err;
                let number = if err.number != 0 { err.number } else { 51 };
                let fault = MemberFault {
                    number,
                    description: if err.description.is_empty() {
                        default_error_message(number).into()
                    } else {
                        err.description.clone()
                    },
                    source: err.source.clone(),
                    help_file: err.help_file.clone(),
                    help_context: err.help_context,
                    compile: false,
                };
                *exec.err_engine = *saved_err;
                Err(fault)
            }
        }
    }

    fn run_handler(
        &self,
        unit: usize,
        proc: usize,
        me: Variant,
        args: &mut [Variant],
    ) -> Result<(), EventFault> {
        let (state, run) = (self.state, self.run);
        let unavailable = || EventFault {
            number: 51,
            description: default_error_message(51).into(),
            source: calcvba_runtime::Utf16String::new(),
        };
        // The caller's Err state survives the handler, as for a nested procedure call.
        let saved_err = {
            // SAFETY: the active run is suspended inside a host call with no live `ExecState` borrow.
            let Some(exec) = (unsafe { jit_exec_state_mut(state) }) else {
                return Err(unavailable());
            };
            exec.err_engine.clone()
        };
        // Each argument is an alias of its own temporary cell, so a ByRef parameter's final value
        // (an event's `Cancel`) comes back in `args`.
        let descriptors: Vec<JitCallArgDesc> = (0..args.len())
            .map(|index| JitCallArgDesc {
                kind: JIT_CALL_ARG_BYREF_ALIAS,
                aux: JIT_VARIANT_OPERAND_PLACE,
                value: 0,
                area: AREA_TEMP as i32,
                index: index as i32,
            })
            .collect();
        let names = vec![
            JitCallArgNameDesc {
                ptr: 0,
                len: -1,
                _pad: 0,
            };
            descriptors.len()
        ];
        let temps = args.to_vec();
        let frame = JitFrame {
            template: std::ptr::null(),
            stack_used: 0,
            program_index: unit,
            local_types: std::rc::Rc::new([]),
            temp_types: vec![CalcTy::Variant; temps.len()].into(),
            locals: Vec::new(),
            temps,
            pointer_strings: Vec::new(),
            ref_locks: Vec::new(),
            loop_locks: Vec::new(),
            aliases: Vec::new(),
            gosub_stack: Vec::new(),
            saved_err: RtSavedErrState::default(),
            current_line: 0,
            site: 0,
            native_low: 0,
        };
        // SAFETY: as in `deliver_event`; this push borrow ends before the handler is entered.
        unsafe { &mut *run }.push_frame(frame);
        let unwinding = UnwindTo::before_last(run);
        // SAFETY: the temporary frame owns the arguments for this synchronous call; no run borrow
        // spans the handler.
        let result = unsafe {
            invoke_project_member_with_me(run, state, unit, proc, me, &descriptors, &names)
        };
        std::mem::forget(unwinding);
        // SAFETY: the handler returned and the temporary frame is topmost again.
        let run_ref = unsafe { &mut *run };
        if let Some(frame) = run_ref.pop_frame() {
            for (slot, value) in args.iter_mut().zip(&frame.temps) {
                *slot = value.clone();
            }
            after_jit_frame_pop(run_ref);
        }
        // SAFETY: the handler returned; the state may be borrowed again.
        let Some(exec) = (unsafe { jit_exec_state_mut(state) }) else {
            return Err(unavailable());
        };
        match result {
            Ok(_) => {
                *exec.err_engine = *saved_err;
                Ok(())
            }
            // `End` in the handler ends the whole run once the host call returns, as for a
            // WithEvents handler (`deliver_event`).
            Err(ST_HALT) => {
                *exec.err_engine = *saved_err;
                exec.events
                    .pending_abort
                    .get_or_insert(calcvba_rt_abi::RunAbort::End);
                Ok(())
            }
            // An error the handler left unhandled ends the run with it, as in `deliver_event`.
            Err(_) => {
                let err = &exec.err_engine.err;
                let mut fault = Fault::described(err.number, err.description.clone());
                fault.source = Some(err.source.clone());
                let reported = EventFault {
                    number: err.number,
                    description: err.description.clone(),
                    source: err.source.clone(),
                };
                exec.events
                    .pending_abort
                    .get_or_insert(calcvba_rt_abi::RunAbort::Fault(fault));
                Err(reported)
            }
        }
    }
}

/// The JIT run's registration as the thread's event executor; dropping it ends it.
pub(crate) struct JitEventScope {
    _scope: ExecutorScope,
    _executor: Box<JitEventExecutor>,
}

/// Registers the run `(state, run)` as the thread's event executor for as long as the returned
/// scope lives.
///
/// # Safety
/// `state` and `run` are the live run's roots and stay valid until the scope is dropped; the
/// JIT's helpers hold no borrow of either across a host call.
pub(crate) unsafe fn enter_event_scope(
    state: *mut RawExecState,
    run: *mut JitRun,
) -> JitEventScope {
    let mut executor = Box::new(JitEventExecutor { state, run });
    let pointer: NonNull<dyn EventExecutor> =
        NonNull::from(&mut *executor as &mut dyn EventExecutor);
    // SAFETY: the boxed executor outlives the scope (dropped after it), and its pointers obey the
    // contract above.
    let scope = unsafe { ExecutorScope::enter(pointer) };
    JitEventScope {
        _scope: scope,
        _executor: executor,
    }
}

/// The status that ends the run when a WithEvents handler ended it during the host call that
/// just returned: `ST_ABORT` for an error it left unhandled (past every `On Error`), `ST_HALT`
/// for `End`.
///
/// # Safety
/// `state` is the live run's execution state, not borrowed across this call.
pub(crate) unsafe fn event_abort_status(state: *mut RawExecState) -> Option<i32> {
    // SAFETY: forwarded from the caller.
    let exec = unsafe { jit_exec_state_mut(state) }?;
    exec.events
        .pending_abort
        .as_ref()
        .map(calcvba_rt_abi::RunAbort::status)
}
