//! JIT engine, compiled image, frames, and run-state helpers.

use super::*;
use crate::waiting::Progress;
use calcvba_runtime::ObjectRefExt;

#[derive(Debug, Default)]
pub struct JitEngine;

impl JitEngine {
    /// Legacy probe retained for callers that only want a boundary health check.
    pub fn compile_function(&self, _symbol: &str) -> Result<(), JitError> {
        Err(JitError::Unsupported(
            "function-symbol compilation is superseded by compile_image".to_string(),
        ))
    }

    /// Compile one link image. M4-3 supports the single-program case and compiles every
    /// function in that program up front.
    pub fn compile_image<'p>(
        &self,
        programs: &[&'p CalcProgram],
    ) -> Result<CompiledImage<'p>, JitError> {
        #[cfg(feature = "test-decline")]
        decline_marked(programs)?;
        Compiler::compile_image(programs)
    }

    pub fn compile_image_with_configuration<'p>(
        &self,
        programs: &[&'p CalcProgram],
        configuration: &JitConfiguration,
    ) -> Result<CompiledImage<'p>, JitError> {
        #[cfg(feature = "test-decline")]
        decline_marked(programs)?;
        Compiler::compile_image_with_configuration(programs, configuration, None, &[])
    }

    pub fn compile_with_stored_code<'p>(
        &self,
        programs: &[&'p CalcProgram],
        configuration: &JitConfiguration,
        files: &[std::sync::Arc<StoredCode>],
    ) -> Result<CompiledImage<'p>, JitError> {
        #[cfg(feature = "test-decline")]
        decline_marked(programs)?;
        Compiler::compile_image_with_configuration(programs, configuration, None, files)
    }

    /// Everything that keeps these programs off the JIT: one refusal for each procedure, where
    /// [`JitEngine::compile_image`] reports the first. Empty when they compile. Nothing runs.
    pub fn declines(&self, programs: &[&CalcProgram]) -> Result<Vec<JitDecline>, JitError> {
        let mut declines = Vec::new();
        #[cfg(feature = "test-decline")]
        let marked = decline_marked(programs);
        #[cfg(not(feature = "test-decline"))]
        let marked = Ok(());
        let compiled = marked.and_then(|()| {
            Compiler::compile_image_with_configuration(
                programs,
                &JitConfiguration::native()?,
                Some(&mut declines),
                &[],
            )
        });
        match compiled {
            Ok(_) => {}
            Err(JitError::Unsupported(reason)) if declines.is_empty() => {
                declines.push(JitDecline {
                    procedure: None,
                    location: None,
                    construct: None,
                    reason,
                });
            }
            Err(JitError::Unsupported(_)) => {}
            Err(other) => return Err(other),
        }
        Ok(declines)
    }
}

/// Test-only (feature `test-decline`): decline any program holding a procedure whose name
/// contains `JitDeclineMarker`, so host tests can exercise a failed JIT reload.
#[cfg(feature = "test-decline")]
fn decline_marked(programs: &[&CalcProgram]) -> Result<(), JitError> {
    for func in programs.iter().flat_map(|p| p.funcs.iter()) {
        if func.name.contains("JitDeclineMarker") {
            return Err(JitError::Unsupported(format!(
                "test-decline: {} is marked as unsupported",
                func.name
            )));
        }
    }
    Ok(())
}

/// The exact ISA, CPU features and compiler flags used by a compilation. A cache
/// computes identity and compiles from the same snapshot, avoiding environment races.
#[derive(Clone)]
pub struct JitConfiguration {
    pub(crate) isa: std::sync::Arc<dyn cranelift_codegen::isa::TargetIsa>,
}
impl JitConfiguration {
    pub fn native() -> Result<Self, JitError> {
        let optimize = std::env::var_os("CALCVBA_JIT_DEBUG_OPT_NONE").is_none()
            && std::env::var_os("OXVBA_JIT_DEBUG_OPT_NONE").is_none();
        Self::native_with_optimization(optimize)
    }
    pub fn native_with_optimization(optimize: bool) -> Result<Self, JitError> {
        Ok(Self {
            isa: native_isa(if optimize { "speed" } else { "none" }, "backtracking")?,
        })
    }
    pub(crate) fn optimizes(&self) -> bool {
        self.isa.flags().opt_level() != cranelift_codegen::settings::OptLevel::None
    }
    /// Process-local code identity. It includes private helper/carrier revision;
    /// this is not a persistent on-disk code format.
    pub fn identity(&self) -> String {
        format!(
            "{}|{}|{}|private-helpers=7|typed=2|activation=1|carrier={}:{}|jit={}",
            self.isa.triple(),
            self.isa.flags(),
            self.isa
                .isa_flags()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(","),
            std::mem::size_of::<Variant>(),
            std::mem::align_of::<Variant>(),
            env!("CARGO_PKG_VERSION")
        )
    }
    pub(crate) fn builder(&self) -> JITBuilder {
        JITBuilder::with_isa(self.isa.clone(), default_libcall_names())
    }
}

/// A prepared image. Function pointers stay valid because this value owns their memory.
pub struct CompiledImage<'p> {
    pub(crate) programs: Vec<&'p CalcProgram>,
    pub(crate) code: crate::code::NativeCode<'p>,
    pub(crate) typed_functions: Vec<Vec<Option<crate::typed::ScalarEntry>>>,
    pub(crate) resumable: crate::typed::ResumableEntries,
    pub(crate) typed_identity: std::sync::Arc<()>,
}

impl<'p> CompiledImage<'p> {
    pub fn run(&self, host: &dyn HostServices) -> Result<JitOutcome, JitError> {
        self.run_with_budget(host, None)
    }

    /// Run the image entry with an optional step budget for initialization and execution.
    pub fn run_with_budget(
        &self,
        host: &dyn HostServices,
        steps: Option<u64>,
    ) -> Result<JitOutcome, JitError> {
        self.execute(host, None, steps)
    }

    /// Call a standard-module function using private, already coerced values.
    /// Code is retained by this image; each call receives fresh project state.
    pub fn invoke_function_values(
        &self,
        host: &dyn HostServices,
        func: FuncId,
        args: &[Variant],
        steps: u64,
    ) -> Result<JitOutcome, JitError> {
        let target = self
            .programs
            .last()
            .and_then(|program| program.funcs.get(func.0))
            .ok_or_else(|| JitError::Runtime("function index out of range".into()))?;
        if target.param_count != args.len() {
            return Err(JitError::Runtime(
                "function invocation signature mismatch".into(),
            ));
        }
        self.execute(host, Some((func, args)), Some(steps))
    }

    /// Create independent mutable project storage over this retained compiled image.
    pub fn start_session<'h>(&self, host: &'h dyn HostServices) -> Result<JitSession<'h>, JitError>
    where
        'p: 'h,
    {
        calcvba_runtime::reset_pending_terminations();
        let mut exec = ExecState::new(host);
        exec.default_error_source = self
            .programs
            .last()
            .ok_or_else(|| JitError::Runtime("compiled image has no programs".into()))?
            .unit_name
            .clone();
        exec.programs = self
            .programs
            .iter()
            .map(|program| build_loaded(program))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(JitSession {
            exec,
            initialized: false,
            initialization_failed: false,
            as_new_slots: BySlot::default(),
            next_collection_instance_id: i32::MIN + 1,
            ended: false,
        })
    }

    /// Invoke without rebuilding global/Static/Err storage or compiled code.
    pub fn invoke_in_session<'h>(
        &self,
        session: &mut JitSession<'h>,
        func: FuncId,
        args: &[Variant],
        steps: u64,
    ) -> Result<JitOutcome, JitError>
    where
        'p: 'h,
    {
        let target = self
            .programs
            .last()
            .and_then(|p| p.funcs.get(func.0))
            .ok_or_else(|| JitError::Runtime("function index out of range".into()))?;
        if target.param_count != args.len() {
            return Err(JitError::Runtime(
                "function invocation signature mismatch".into(),
            ));
        }
        self.execute_in_session(session, Some((func, args)), Some(steps))
    }

    fn execute(
        &self,
        host: &dyn HostServices,
        invocation: Option<(FuncId, &[Variant])>,
        steps: Option<u64>,
    ) -> Result<JitOutcome, JitError> {
        let mut session = self.start_session(host)?;
        self.execute_in_session(&mut session, invocation, steps)
    }

    fn execute_in_session<'h>(
        &self,
        session: &mut JitSession<'h>,
        invocation: Option<(FuncId, &[Variant])>,
        steps: Option<u64>,
    ) -> Result<JitOutcome, JitError>
    where
        'p: 'h,
    {
        self.execute_session_mode(session, invocation, steps, false, None)
    }

    /// Run project initialization without executing Main or any public procedure.
    pub fn initialize_session<'h>(
        &self,
        session: &mut JitSession<'h>,
        steps: u64,
    ) -> Result<JitOutcome, JitError>
    where
        'p: 'h,
    {
        self.execute_session_mode(session, None, Some(steps), true, None)
    }

    /// Create an instance of class `class_index` of program `program_index` in this session,
    /// running its `Class_Initialize` (the in-process COM server's class factory). The outcome's
    /// one value is the object.
    pub fn new_instance_in_session<'h>(
        &self,
        session: &mut JitSession<'h>,
        program_index: usize,
        class_index: usize,
    ) -> Result<JitOutcome, JitError>
    where
        'p: 'h,
    {
        let mut body = |_run: *mut JitRun, state: *mut RawExecState| {
            let mut value = Variant::empty();
            // SAFETY: the run execute_session_mode set up owns `state` for this call, with its
            // procedure-invocation bridge installed for Class_Initialize.
            let status =
                unsafe { rt_project_new_object(state, program_index, class_index, &mut value) };
            if status == ST_OK {
                Ok(value)
            } else {
                Err(status)
            }
        };
        self.execute_session_mode(session, None, None, false, Some(&mut body))
    }

    /// [`Self::invoke_in_session`] where a host call may park the run
    /// ([`crate::waiting::available`]). `None` when there is no stack for it.
    ///
    /// # Safety
    /// As the image and the session do, what they borrow outlives the [`Parked`], or that is
    /// leaked.
    pub unsafe fn invoke_waiting<'h>(
        self: &std::rc::Rc<Self>,
        session: &std::rc::Rc<std::cell::RefCell<JitSession<'h>>>,
        func: FuncId,
        args: Vec<Variant>,
        steps: u64,
    ) -> Option<Progress<Result<JitOutcome, JitError>>>
    where
        'p: 'h,
    {
        let (image, session) = (self.clone(), session.clone());
        // SAFETY: the run owns the rest, and the caller's contract covers what that borrows.
        unsafe {
            crate::waiting::start(move || {
                image.invoke_in_session(&mut session.borrow_mut(), func, &args, steps)
            })
        }
    }

    /// [`Self::invoke_member_in_session`] where a host call may park the run. The arguments come
    /// back with the outcome.
    ///
    /// # Safety
    /// As [`Self::invoke_waiting`].
    #[allow(clippy::type_complexity)]
    pub unsafe fn invoke_member_waiting<'h>(
        self: &std::rc::Rc<Self>,
        session: &std::rc::Rc<std::cell::RefCell<JitSession<'h>>>,
        program_index: usize,
        func: FuncId,
        me: Variant,
        mut args: Vec<Variant>,
        steps: Option<u64>,
    ) -> Option<Progress<(Result<JitOutcome, JitError>, Vec<Variant>)>>
    where
        'p: 'h,
    {
        let (image, session) = (self.clone(), session.clone());
        // SAFETY: as in `invoke_waiting`.
        unsafe {
            crate::waiting::start(move || {
                let aliases = (0..args.len()).collect::<Vec<_>>();
                let result = image.invoke_member_in_session(
                    &mut session.borrow_mut(),
                    program_index,
                    func,
                    me,
                    &mut args,
                    &aliases,
                    steps,
                );
                (result, args)
            })
        }
    }

    /// Run queued `Class_Terminate` work for objects a host released between calls.
    pub fn drain_in_session<'h>(&self, session: &mut JitSession<'h>) -> Result<JitOutcome, JitError>
    where
        'p: 'h,
    {
        let mut body = |_run: *mut JitRun, _state: *mut RawExecState| Ok(Variant::empty());
        self.execute_session_mode(session, None, None, false, Some(&mut body))
    }

    /// Call class member `func` of program `program_index` with `me` in this session (the
    /// in-process COM server's member call). Each argument is passed as an alias of its own
    /// cell, so ByRef writes come back in `args`, also when the member raises; arguments with
    /// the same `aliases` entry share one cell, as one variable passed twice does. The
    /// outcome's one value is the member's result.
    #[allow(clippy::too_many_arguments)]
    pub fn invoke_member_in_session<'h>(
        &self,
        session: &mut JitSession<'h>,
        program_index: usize,
        func: FuncId,
        me: Variant,
        args: &mut [Variant],
        aliases: &[usize],
        steps: Option<u64>,
    ) -> Result<JitOutcome, JitError>
    where
        'p: 'h,
    {
        if aliases.len() != args.len()
            || aliases
                .iter()
                .enumerate()
                .any(|(index, &first)| first > index || aliases[first] != first)
        {
            return Err(JitError::Runtime(
                "host alias must name its first argument".into(),
            ));
        }
        let func_locals = &self.programs[program_index].funcs[func.0].locals;
        let mut body = |run: *mut JitRun, state: *mut RawExecState| {
            let descriptors: Vec<JitCallArgDesc> = aliases
                .iter()
                .enumerate()
                .map(|(index, &first)| {
                    let is_variadic = func_locals
                        .get(index + 1)
                        .and_then(|local| local.param.as_ref())
                        .is_some_and(|param| param.variadic);
                    JitCallArgDesc {
                        kind: if is_variadic {
                            JIT_CALL_ARG_PACKED
                        } else {
                            JIT_CALL_ARG_BYREF_ALIAS
                        },
                        aux: JIT_VARIANT_OPERAND_PLACE,
                        value: 0,
                        area: AREA_TEMP as i32,
                        index: first as i32,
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
            let temps: Vec<Variant> = args.to_vec();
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
            // SAFETY: the run is live; this push borrow ends before the member is entered.
            unsafe { &mut *run }.push_frame(frame);
            // SAFETY: the temporary frame owns the argument cells for this synchronous call, and
            // no run borrow spans the member.
            let result = unsafe {
                crate::helpers::invoke_project_member_with_me(
                    run,
                    state,
                    program_index,
                    func.0,
                    me.clone(),
                    &descriptors,
                    &names,
                )
            };
            // SAFETY: the member returned and the temporary frame is topmost again.
            let run_ref = unsafe { &mut *run };
            if let Some(mut frame) = run_ref.pop_frame() {
                for (index, &first) in aliases.iter().enumerate() {
                    if let Some(value) = frame.temps.get_mut(first) {
                        args[index] = value.clone();
                    }
                }
                crate::helpers::after_jit_frame_pop(run_ref);
            }
            result
        };
        self.execute_session_mode(session, None, steps, false, Some(&mut body))
    }

    /// `body`, when given, runs after initialization in place of the entry or `invocation`, on
    /// this run (its bridge and event scope installed); its value is the outcome's one value.
    #[allow(clippy::type_complexity)]
    fn execute_session_mode<'h>(
        &self,
        session: &mut JitSession<'h>,
        invocation: Option<(FuncId, &[Variant])>,
        steps: Option<u64>,
        initialize_only: bool,
        mut body: Option<&mut dyn FnMut(*mut JitRun, *mut RawExecState) -> Result<Variant, i32>>,
    ) -> Result<JitOutcome, JitError>
    where
        'p: 'h,
    {
        let _policy = session.exec.host.enter_policy();
        if session.exec.programs.len() != self.programs.len()
            || session
                .exec
                .programs
                .iter()
                .zip(&self.programs)
                .any(|(a, b)| !std::ptr::eq(a.program, *b))
        {
            return Err(JitError::Runtime(
                "session belongs to a different image".into(),
            ));
        }
        if session.initialization_failed {
            *session = self.start_session(session.exec.host)?;
        }
        let entry_program_index = self.programs.len() - 1;
        let entry_program = self.programs[entry_program_index];
        let exec = &mut session.exec;
        exec.steps = crate::slices::budget(steps);
        // What ended an earlier run does not end this one.
        exec.events.pending_abort = None;
        let mut globals = exec
            .programs
            .iter_mut()
            .map(|loaded| &mut loaded.globals as *mut Vec<Variant>)
            .collect::<Vec<_>>();
        let program_images = self
            .programs
            .iter()
            .enumerate()
            .map(|(index, program)| JitProgramImage {
                index,
                program: *program as *const CalcProgram,
                functions: self.code.table(index),
                function_count: program.funcs.len(),
                code: (&raw const self.code).cast(),
            })
            .collect::<Vec<_>>();
        let mut run = JitRun {
            globals: globals.as_mut_ptr(),
            global_count: globals.len(),
            frames: Vec::new(),
            explicit_refs: Vec::new(),
            for_each: BySlot::default(),
            as_new_slots: std::mem::take(&mut session.as_new_slots),
            param_array_aliases: BySlot::default(),
            next_collection_instance_id: session.next_collection_instance_id,
            programs: program_images.as_ptr(),
            program_count: program_images.len(),
            current: CurrentSlots {
                // Forms can lose their last VBA reference without reaching
                // refcount zero. Registration is fixed for this run.
                pending: if exec.events.automatic.borrow().forms.is_empty() {
                    exec.object_owner.pending_flag()
                } else {
                    &true
                },
                ..CurrentSlots::default()
            },
            spare: Vec::new(),
            parked: Vec::new(),
        };
        let state = exec_state_as_raw(exec);
        run.current.state = state;
        let run_root = &raw mut run;
        crate::waiting::note_run(run_root, state);
        let mut bridge_ctx = JitProcInvokeCtx {
            run: run_root,
            state,
        };
        // SAFETY: `state` is the live same-thread run state, and `bridge_ctx`
        // remains live until the registration guard clears the bridge.
        let install_status = unsafe {
            rt_install_proc_invoker(
                state,
                (&raw mut bridge_ctx).cast::<c_void>(),
                Some(jit_proc_invoke),
            )
        };
        if install_status != ST_OK {
            return Err(JitError::Runtime(
                "failed to install the JIT procedure-invocation bridge".to_string(),
            ));
        }
        let _proc_invoker_registration = ProcInvokerRegistration { state };
        // COM events fired during the run's host calls run their handlers on this run.
        // SAFETY: `state` and `run_root` are this run's roots until the scope drops at the end
        // of the run, and the helpers hold no borrow of either across a host call.
        let _event_scope = unsafe { crate::events::enter_event_scope(state, run_root) };

        // A run `End` ended, here or in a handler or callback it ran.
        let mut ended = false;
        let mut result = (|| {
            let initialize = !session.initialized;
            session.initialization_failed = initialize;
            for (program_index, program) in self.programs.iter().enumerate() {
                let Some(init) = program.global_initializer.filter(|_| initialize) else {
                    continue;
                };
                // SAFETY: the current compiled-run boundary owns the live unique state handle;
                // typed references and owned values remain live and nonaliasing for this call.
                let status =
                    unsafe { self.invoke_func(program_index, init, &[], run_root, state, None) }?;
                if status == calcvba_rt_abi::ST_ABORT {
                    return failed_run(exec);
                }
                if status == ST_FAULT {
                    return Ok(JitOutcome {
                        values: Vec::new(),
                        err: err_from_exec(exec),
                        raised: true,
                    });
                }
                if status == ST_HALT {
                    // `End`, here or in a WithEvents handler during a host call.
                    ended = halted(exec);
                    return Ok(JitOutcome {
                        // The values of a run that was given up must not outlive it.
                        values: if ended {
                            snapshot_values(exec, &run)
                        } else {
                            Vec::new()
                        },
                        err: err_from_exec(exec),
                        raised: false,
                    });
                }
            }

            session.initialized = true;
            session.initialization_failed = false;
            if let Some(body) = body.as_mut() {
                let value = match body(run_root, state) {
                    Ok(value) => value,
                    Err(ST_FAULT) => {
                        return Ok(JitOutcome {
                            values: Vec::new(),
                            err: err_from_exec(exec),
                            raised: true,
                        });
                    }
                    Err(ST_HALT) => {
                        ended = halted(exec);
                        Variant::empty()
                    }
                    Err(_) => {
                        return failed_run(exec);
                    }
                };
                return Ok(JitOutcome {
                    values: vec![value],
                    err: err_from_exec(exec),
                    raised: false,
                });
            }
            if let Some(entry) = invocation
                .map(|(func, _)| func)
                .or(entry_program.entry)
                .filter(|_| !initialize_only)
            {
                let args = invocation.map(|(_, args)| args).unwrap_or(&[]);
                let snapshot = if invocation.is_none() {
                    self.code.snapshot(entry_program_index)?
                } else {
                    None
                };
                // SAFETY: this compiled-run boundary owns the unique live state;
                // the selected entry belongs to this image and all borrows survive the call.
                let status = unsafe {
                    self.invoke_func(entry_program_index, entry, args, run_root, state, snapshot)
                }?;
                if status == calcvba_rt_abi::ST_ABORT {
                    return failed_run(exec);
                }
                if status == ST_FAULT {
                    return Ok(JitOutcome {
                        values: Vec::new(),
                        err: err_from_exec(exec),
                        raised: true,
                    });
                }
                if status == ST_HALT {
                    // `End`, here or in a WithEvents handler during a host call.
                    ended = halted(exec);
                    return Ok(JitOutcome {
                        // The values of a run that was given up must not outlive it.
                        values: if ended {
                            snapshot_values(exec, &run)
                        } else {
                            Vec::new()
                        },
                        err: err_from_exec(exec),
                        raised: false,
                    });
                }
            }

            // SAFETY: `state` was derived above from the uniquely borrowed, live `exec`
            // and remains valid for this synchronous runtime call.
            let drain_status = unsafe { rt_maybe_drain(state) };
            if drain_status == ST_FAULT {
                return Ok(JitOutcome {
                    values: Vec::new(),
                    err: err_from_exec(exec),
                    raised: true,
                });
            }

            Ok(JitOutcome {
                values: if let Some((func, _)) = invocation {
                    vec![
                        entry_program.funcs[func.0]
                            .return_local
                            .and_then(|id| {
                                run.frames
                                    .first()
                                    .and_then(|frame| frame.locals.get(id.0))
                                    .cloned()
                            })
                            .unwrap_or_else(Variant::empty),
                    ]
                } else {
                    snapshot_values(exec, &run)
                },
                err: err_from_exec(exec),
                raised: false,
            })
        })();
        if invocation.is_some() || body.is_some() {
            // Release call-local owners while the current runtime callback bridge is live.
            // Project/global owners stay in the retained ExecState.
            run.frames.clear();
            run.explicit_refs.clear();
            run.for_each.clear();
            run.param_array_aliases.clear();
            // SAFETY: state and the procedure-invocation bridge remain live for this call.
            if unsafe { rt_maybe_drain(state) } == ST_FAULT && result.is_ok() {
                result = Ok(JitOutcome {
                    values: Vec::new(),
                    err: err_from_exec(exec),
                    raised: true,
                });
            }
        }
        exec.events.pending_abort = None;
        prune_as_new_slots_from_depth(&mut run, 0);
        session.as_new_slots = std::mem::take(&mut run.as_new_slots);
        session.next_collection_instance_id = run.next_collection_instance_id;
        session.ended |= ended;
        result
    }

    // SAFETY CONTRACT: `state` must be null or the exact live, uniquely borrowed,
    // same-thread handle produced by `exec_state_as_raw`; any additional raw pointer
    // and length arguments must identify the initialized, nonaliasing storage described
    // by their typed parameters for the complete synchronous call.
    unsafe fn invoke_func(
        &self,
        program_index: usize,
        func: FuncId,
        args: &[Variant],
        run: *mut JitRun,
        state: *mut RawExecState,
        snapshot_entry: Option<JitEntryFn>,
    ) -> Result<i32, JitError> {
        if run.is_null() {
            return Err(JitError::Runtime("JIT run root is null".to_string()));
        }
        let frame = {
            // SAFETY: null was rejected and no other typed run borrow is live.
            let run = unsafe { &mut *run };
            run.frames.clear();
            run.new_frame(program_index, func.0)
        };
        let mut frame = match frame {
            Ok(frame) => frame,
            // SAFETY: the live execution state is borrowed only to report this fault.
            Err(None) => return Ok(unsafe { rt_raise_out_of_stack(state) }),
            Err(Some(error)) => return Err(error),
        };
        // After the frame, whose stack check leaves room to make the code.
        let entry = match snapshot_entry {
            Some(entry) => entry,
            None => self.code.entry(program_index, func.0)?,
        };
        let mut saved_err = RtSavedErrState::default();
        // SAFETY: `state` is the live execution state for this invocation and
        // `saved_err` is initialized, uniquely borrowed output storage.
        let enter_status = unsafe { rt_err_enter_activation(state, &mut saved_err) };
        if enter_status != ST_OK {
            return Ok(enter_status);
        }
        for (slot, value) in frame.locals.iter_mut().zip(args) {
            *slot = value.clone();
        }
        {
            // SAFETY: null was rejected and no other typed run borrow is live.
            // Keep this initialization borrow visibly bounded before compiled entry.
            let run_ref = unsafe { &mut *run };
            run_ref.frames.clear();
            run_ref.explicit_refs.clear();
            run_ref.param_array_aliases.clear();
            run_ref.push_frame(frame);
        }
        // SAFETY: `entry` was produced by Cranelift for the exact `JitEntryFn`
        // signature in `Compiler::entry_signature`; `run` and `state` live for the call.
        let status = unsafe { entry(run, state) };
        // SAFETY: `state` remains live and uniquely owned by the invocation;
        // `saved_err` was initialized by the successful enter call above.
        let restore_status = unsafe { rt_err_restore_activation(state, &saved_err) };
        if restore_status != ST_OK {
            Ok(restore_status)
        } else {
            Ok(status)
        }
    }
}

/// Same-thread mutable execution state. Code and semantic metadata remain owned by
/// the CompiledImage and its program owners; one state must not enter concurrently.
pub struct JitSession<'p> {
    exec: ExecState<'p>,
    initialized: bool,
    initialization_failed: bool,
    as_new_slots: BySlot<AsNewSlot>,
    next_collection_instance_id: i32,
    /// A run ended with `End` since the host last asked ([`JitSession::take_ended`]).
    ended: bool,
}

impl<'p> JitSession<'p> {
    /// Whether a run ended with `End` since the last call: the host then resets the project
    /// (module-level and Static variables), as `End` does.
    pub fn take_ended(&mut self) -> bool {
        std::mem::take(&mut self.ended)
    }
    /// Canonical storage; callers retaining a pointer must lease this session
    /// and exclude reset/replacement until their activation drops.
    pub fn typed_globals_raw(&mut self) -> (*mut Variant, usize) {
        self.typed_globals_raw_at(self.exec.programs.len() - 1)
    }
    /// Canonical storage for one retained linked unit under the same lease.
    pub fn typed_globals_raw_at(&mut self, unit: usize) -> (*mut Variant, usize) {
        let globals = &mut self
            .exec
            .programs
            .get_mut(unit)
            .expect("linked session unit")
            .globals;
        (globals.as_mut_ptr(), globals.len())
    }
    /// Stable same-thread Err storage under the typed activation's session lease.
    pub fn typed_error_raw(&mut self) -> *mut calcvba_rt_abi::ErrEngine {
        &raw mut *self.exec.err_engine
    }
    /// Stable library state under the typed activation's same-thread session lease.
    pub fn typed_library_raw(&mut self) -> *mut calcvba_lib::LibContext {
        &raw mut *self.exec.lib
    }
    pub fn typed_class_context(&mut self) -> Option<calcvba_rt_abi::TypedClassContext> {
        self.exec.typed_class_context()
    }
    pub fn typed_event_state(
        &self,
    ) -> std::rc::Rc<std::cell::RefCell<calcvba_rt_abi::automatic_events::AutomaticEventState>>
    {
        self.exec.events.automatic.clone()
    }
    /// Deliver every project `RaiseEvent` to `sink` after the internal WithEvents fan-out (an
    /// in-process COM server forwards it to its connection-point clients).
    pub fn set_project_event_sink(&mut self, sink: calcvba_rt_abi::ProjectEventSink<'p>) {
        self.exec.events.project_event_sink = Some(sink);
    }
    pub fn clear_project_event_sink(&mut self) {
        self.exec.events.project_event_sink = None;
    }
    /// The session's predeclared class instances, for a host's non-creating view.
    pub fn default_instance_context(&mut self) -> calcvba_rt_abi::DefaultInstanceContext {
        self.exec.default_instance_context()
    }
    /// The session's late-bound project dispatch plan cache.
    pub fn dispatch_plan_cache_mut(&mut self) -> &mut calcvba_runtime::RuntimeDispatchPlanCache {
        &mut self.exec.dispatch_plan_cache
    }
    /// Seat an unhandled typed host-entry fault in the same Err used by thunks.
    pub fn record_typed_entry_error(&mut self, number: i32) {
        self.exec.err_engine.raise(
            Fault::new(number, calcvba_rt_abi::default_error_message(number)),
            self.exec.default_error_source.clone(),
        );
    }
}

impl Drop for CompiledImage<'_> {
    fn drop(&mut self) {
        // Entries are callable only through a borrow of this image, so none is running.
        self.code.release();
    }
}

pub(crate) struct JitRun {
    pub(crate) globals: *mut *mut Vec<Variant>,
    pub(crate) global_count: usize,
    /// Boxed: a call moves only their addresses.
    #[allow(clippy::vec_box)]
    pub(crate) frames: Vec<Box<JitFrame>>,
    pub(crate) explicit_refs: Vec<Variant>,
    pub(crate) for_each: BySlot<JitForEachState>,
    pub(crate) as_new_slots: BySlot<AsNewSlot>,
    pub(crate) param_array_aliases: BySlot<Vec<Option<SlotAlias>>>,
    pub(crate) next_collection_instance_id: i32,
    pub(crate) programs: *const JitProgramImage,
    pub(crate) program_count: usize,
    pub(crate) current: CurrentSlots,
    #[allow(clippy::vec_box)]
    pub(crate) spare: Vec<Box<JitFrame>>,
    /// Handlers and nested procedures the host delivered to this run that wait for an answer,
    /// innermost first.
    pub(crate) parked: Vec<crate::waiting::Parked>,
}

/// Addresses compiled procedures read as they start.
pub(crate) struct CurrentSlots {
    /// The slots of the frame pushed last, which is the starting procedure's own, and its
    /// program's globals. Those vectors never move or grow while the frame lives.
    pub(crate) locals: *mut Variant,
    pub(crate) temps: *mut Variant,
    pub(crate) globals: *mut Variant,
    /// Set when an object waits for `Class_Terminate`.
    pub(crate) pending: *const bool,
    /// The statement the frame pushed last is running ([`site_of`]), stored by compiled code; 0
    /// before its first one, in a frame that only holds values for a call, and in a procedure
    /// that cannot ask anything of an object.
    pub(crate) site: u64,
    /// [`JitFrame::stack_used`] of the frame pushed last.
    pub(crate) stack_used: u64,
    /// Below this address the thread's native stack is nearly used up.
    pub(crate) native_low: usize,
    /// The `stack_used` of the frame whose frameless call gave up and now runs in the ordinary
    /// form. The calls below it stay ordinary, so nothing is tried twice; the maximum otherwise.
    pub(crate) gave_up_at: u64,
    /// The state of the run; null in a unit test that builds a run by hand.
    pub(crate) state: *mut RawExecState,
    pub(crate) answer: crate::slices::Answer,
}

/// A function and one of its blocks as [`CurrentSlots::site`] holds them.
pub(crate) fn site_of(func: usize, block: BlockId) -> u64 {
    ((func as u64) << 32) | (block.0 as u64 + 1)
}

impl Default for CurrentSlots {
    fn default() -> Self {
        static NOTHING_PENDING: bool = false;
        Self {
            locals: std::ptr::null_mut(),
            temps: std::ptr::null_mut(),
            globals: std::ptr::null_mut(),
            pending: &raw const NOTHING_PENDING,
            site: 0,
            stack_used: 0,
            native_low: crate::stack_guard::native_stack_limit(),
            gave_up_at: u64::MAX,
            state: std::ptr::null_mut(),
            answer: crate::slices::Answer::default(),
        }
    }
}

impl JitRun {
    fn stack_used(&self) -> u64 {
        self.frames.last().map_or(0, |frame| frame.stack_used)
    }

    /// Whether a frame of this logical cost would exceed VBA's stack, or the native one.
    pub(crate) fn stack_limit_reached(&self, cost: u64) -> bool {
        crate::stack_guard::native_stack_nearly_exhausted()
            || self.stack_used().saturating_add(cost) > calcvba_rt_abi::stack_budget::STACK_BUDGET
    }

    pub(crate) fn push_frame(&mut self, frame: impl Into<Box<JitFrame>>) {
        let mut frame = frame.into();
        frame.stack_used = self.stack_used().saturating_add(frame.stack_used);
        self.current.stack_used = frame.stack_used;
        self.current.locals = frame.locals.as_mut_ptr();
        self.current.temps = frame.temps.as_mut_ptr();
        self.current.globals = if frame.program_index < self.global_count {
            // SAFETY: `globals` holds `global_count` pointers to the run's live global vectors.
            unsafe { (**self.globals.add(frame.program_index)).as_mut_ptr() }
        } else {
            std::ptr::null_mut()
        };
        frame.site = std::mem::replace(&mut self.current.site, 0);
        if cfg!(target_family = "wasm") {
            // What Rust takes of the engine's stack is not in the stack that compiled code reads.
            let low = crate::stack_guard::native_stack_limit();
            frame.native_low = std::mem::replace(&mut self.current.native_low, low);
        }
        self.frames.push(frame);
    }

    pub(crate) fn pop_frame(&mut self) -> Option<Box<JitFrame>> {
        let frame = self.frames.pop()?;
        self.current.site = frame.site;
        if cfg!(target_family = "wasm") {
            self.current.native_low = frame.native_low;
        }
        self.current.stack_used = self.stack_used();
        Some(frame)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct JitProcInvokeCtx {
    pub(crate) run: *mut JitRun,
    pub(crate) state: *mut RawExecState,
}

pub(crate) struct ProcInvokerRegistration {
    pub(crate) state: *mut RawExecState,
}

impl Drop for ProcInvokerRegistration {
    fn drop(&mut self) {
        // Clear the runtime-held opaque pointer before its stack storage expires.
        // SAFETY: registration and guard are confined to the same live run state.
        let _ = unsafe { rt_clear_proc_invoker(self.state) };
    }
}

/// What an `As New` slot makes when it is read while it holds Nothing, and the project that
/// declared it.
#[derive(Clone)]
pub(crate) struct AsNewSlot {
    pub(crate) program: i32,
    pub(crate) binding: CalcAsNew,
}

#[derive(Clone, Copy)]
pub(crate) struct JitProgramImage {
    pub(crate) index: usize,
    pub(crate) program: *const CalcProgram,
    pub(crate) functions: *const JitEntryFn,
    pub(crate) function_count: usize,
    /// The image's code; null for a run a unit test builds by hand, with a filled table.
    /// The programs it borrows outlive the image, and the image the run.
    pub(crate) code: *const crate::code::NativeCode<'static>,
}

/// Raise what stopped a call before its procedure ran: VBA's stack limit (`None`), or a
/// compiler failure, which ends the run past every `On Error`.
///
/// # Safety
/// `state` is the live, uniquely owned execution state.
pub(crate) unsafe fn frame_error_status(state: *mut RawExecState, error: Option<JitError>) -> i32 {
    match error {
        // SAFETY: as this function's contract.
        None => unsafe { rt_raise_out_of_stack(state) },
        Some(error) => {
            // SAFETY: as this function's contract.
            let Some(exec) = (unsafe { crate::helpers::jit_exec_state_mut(state) }) else {
                return ST_FAULT;
            };
            exec.events.pending_abort = Some(calcvba_rt_abi::RunAbort::Fault(Fault::internal(
                error.to_string(),
            )));
            calcvba_rt_abi::ST_ABORT
        }
    }
}

pub(crate) unsafe extern "C" fn jit_proc_invoke(
    ctx: *mut c_void,
    target_prog: usize,
    proc: usize,
    me: *const Variant,
    _suppress: i32,
) -> i32 {
    status_guard(|| {
        if ctx.is_null() || me.is_null() {
            return ST_FAULT;
        }
        // SAFETY: `ctx` is installed from `CompiledImage::run` and remains live while
        // runtime callbacks can synchronously enter compiled procedures. Copying the
        // two raw handles avoids retaining a typed context borrow across recursion.
        let ctx = unsafe { std::ptr::read(ctx.cast::<JitProcInvokeCtx>()) };
        if ctx.run.is_null() || ctx.state.is_null() {
            return ST_FAULT;
        }
        let image = {
            // SAFETY: null was rejected; this read-only borrow ends before entry.
            let run = unsafe { &*ctx.run };
            if run.programs.is_null() || target_prog >= run.program_count {
                return ST_FAULT;
            }
            // SAFETY: target_prog is bounds-checked and the table is live for the run.
            unsafe { *run.programs.add(target_prog) }
        };
        if image.program.is_null() || image.functions.is_null() || proc >= image.function_count {
            return ST_FAULT;
        }
        // SAFETY: installed from the owning CompiledImage for this run.
        let program = unsafe { &*image.program };
        let Some(func) = program.funcs.get(proc) else {
            return ST_FAULT;
        };
        if func.param_count != 1 {
            return ST_FAULT;
        }
        let Some(param) = func.locals.first() else {
            return ST_FAULT;
        };
        if param.param.as_ref().is_none_or(|param| param.by_ref)
            || !is_jit_variant_carrier_ty(&param.ty)
        {
            return ST_FAULT;
        }
        // SAFETY: null was rejected and this borrow ends before entry.
        let mut frame = match unsafe { &mut *ctx.run }.new_frame(target_prog, proc) {
            Ok(frame) => frame,
            // SAFETY: the callback context validated above holds the live execution state.
            Err(error) => return unsafe { frame_error_status(ctx.state, error) },
        };
        // After the frame, whose stack check leaves room to make the code.
        let entry = match image.entry(proc) {
            Ok(entry) => entry,
            // SAFETY: the callback context validated above holds the live execution state.
            Err(error) => return unsafe { frame_error_status(ctx.state, Some(error)) },
        };
        // SAFETY: `me` was checked non-null and is borrowed only for this synchronous call.
        frame.locals[0] = unsafe { (*me).clone() };
        let mut saved_err = RtSavedErrState::default();
        // SAFETY: the validated callback state is live for the call and
        // `saved_err` is initialized, uniquely borrowed output storage.
        let enter_status = unsafe { rt_err_enter_activation(ctx.state, &mut saved_err) };
        if enter_status != ST_OK {
            return enter_status;
        }
        {
            // SAFETY: no other typed run borrow is live; the borrow ends before entry.
            let run = unsafe { &mut *ctx.run };
            run.push_frame(frame);
        }
        // SAFETY: the function pointer uses the JIT entry ABI and the stable raw
        // run root/state remain live. No typed run borrow spans this call.
        let status = unsafe { entry(ctx.run, ctx.state) };
        {
            // SAFETY: entry returned and no typed run borrow is live.
            let run = unsafe { &mut *ctx.run };
            let Some(frame) = run.pop_frame() else {
                // SAFETY: the activation was entered successfully and the live
                // callback state remains valid even if the run stack is corrupt.
                let restore_status = unsafe { rt_err_restore_activation(ctx.state, &saved_err) };
                return if restore_status == ST_OK {
                    ST_FAULT
                } else {
                    restore_status
                };
            };
            after_jit_frame_pop(run);
            run.recycle(frame);
        }
        // SAFETY: the callback state remains live and `saved_err` was initialized
        // by the successful enter call above.
        let restore_status = unsafe { rt_err_restore_activation(ctx.state, &saved_err) };
        if restore_status != ST_OK {
            restore_status
        } else {
            status
        }
    })
}

pub(crate) struct JitForEachState {
    /// The variable whose array the loop walks. Its elements are read in place, up to `length`.
    pub(crate) array_source: Option<SlotAlias>,
    pub(crate) elements: Vec<Variant>,
    pub(crate) length: usize,
    /// The locked array of `array_source`: its `VARTYPE` and its descriptor, which stays
    /// allocated while the loop holds the lock. Null when there is none.
    pub(crate) locked: (u16, *const u8),
    pub(crate) position: usize,
    /// A live Collection or COM enumerator, asked for one item at a time.
    pub(crate) enumerator: Option<Box<dyn calcvba_com::call::ComEnumerator>>,
}

pub(crate) struct JitFrame {
    /// What made the frame, null for one made without.
    pub(crate) template: *const crate::code::FrameTemplate,
    // Logical stack cost through this activation, or just its cost before push.
    pub(crate) stack_used: u64,
    pub(crate) program_index: usize,
    pub(crate) local_types: std::rc::Rc<[CalcTy]>,
    pub(crate) temp_types: std::rc::Rc<[CalcTy]>,
    pub(crate) locals: Vec<Variant>,
    pub(crate) temps: Vec<Variant>,
    /// Strings `StrPtr` converted from non-String operands, kept for the statement.
    pub(crate) pointer_strings: Vec<Variant>,
    /// The array locks each `MakeRef` temporary holds while its call runs, by temp index;
    /// released by `ReleaseRef`, by clearing the temp at a statement boundary, and on exit.
    pub(crate) ref_locks: Vec<(usize, calcvba_runtime::safe_array::ArrayLock)>,
    /// The array locks `For Each` loops hold, by iterator temp index; released by
    /// `ForEachEnd` and on exit, never at a statement boundary (VM3 does the same).
    pub(crate) loop_locks: Vec<(usize, calcvba_runtime::safe_array::ArrayLock)>,
    pub(crate) aliases: Vec<Option<SlotAlias>>,
    pub(crate) gosub_stack: Vec<u32>,
    pub(crate) saved_err: RtSavedErrState,
    pub(crate) current_line: i32,
    /// The caller's [`CurrentSlots::site`] while this frame is on top.
    pub(crate) site: u64,
    /// The caller's [`CurrentSlots::native_low`], in WebAssembly.
    pub(crate) native_low: usize,
}

impl Default for JitFrame {
    fn default() -> Self {
        Self {
            template: std::ptr::null(),
            stack_used: 0,
            program_index: 0,
            local_types: std::rc::Rc::new([]),
            temp_types: std::rc::Rc::new([]),
            locals: Vec::new(),
            temps: Vec::new(),
            pointer_strings: Vec::new(),
            ref_locks: Vec::new(),
            loop_locks: Vec::new(),
            aliases: Vec::new(),
            gosub_stack: Vec::new(),
            saved_err: RtSavedErrState::default(),
            current_line: 0,
            site: 0,
            native_low: 0,
        }
    }
}

/// What is known of some variables; a loop over a collection looks its own up for every element.
pub(crate) type BySlot<T> = HashMap<SlotAlias, T, foldhash::fast::FixedState>;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct SlotAlias {
    pub(crate) frame: Option<usize>,
    pub(crate) area: u32,
    pub(crate) index: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct JitCallArgDesc {
    pub(crate) kind: i32,
    pub(crate) aux: i32,
    pub(crate) value: i64,
    pub(crate) area: i32,
    pub(crate) index: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct JitCallArgNameDesc {
    pub(crate) ptr: i64,
    pub(crate) len: i32,
    pub(crate) _pad: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct JitVariantOperandDesc {
    pub(crate) kind: i32,
    pub(crate) _pad: i32,
    pub(crate) value: i64,
    pub(crate) area: i32,
    pub(crate) index: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct JitSlotAliasDesc {
    pub(crate) area: i32,
    pub(crate) index: i32,
}

pub(crate) fn new_jit_frame(
    program: &CalcProgram,
    program_index: usize,
    func: &CalcFunc,
) -> Result<JitFrame, JitError> {
    let texts = crate::texts::Texts::find(func).variables.len();
    let locals = func
        .locals
        .iter()
        .map(|local| {
            default_slot_value_with_array_element(program, &local.ty, local.array_element.as_ref())
        })
        // The buffers of appended texts.
        .chain((0..texts).map(|_| Ok(Variant::empty())))
        .collect::<Result<Vec<_>, _>>()?;
    let temps = func
        .temps
        .iter()
        .map(|ty| default_slot_value(program, ty))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(JitFrame {
        template: std::ptr::null(),
        stack_used: calcvba_rt_abi::stack_budget::frame_cost(func),
        program_index,
        local_types: func.locals.iter().map(|local| local.ty.clone()).collect(),
        temp_types: func.temps.iter().cloned().collect(),
        locals,
        temps,
        pointer_strings: Vec::new(),
        ref_locks: Vec::new(),
        loop_locks: Vec::new(),
        aliases: vec![None; func.locals.len() + texts],
        gosub_stack: Vec::new(),
        saved_err: RtSavedErrState::default(),
        current_line: 0,
        site: 0,
        native_low: 0,
    })
}

pub(crate) fn build_loaded<'p>(program: &'p CalcProgram) -> Result<LoadedProgram<'p>, JitError> {
    let globals = program
        .globals
        .iter()
        .map(|global| {
            default_slot_value_with_array_element(
                program,
                &global.ty,
                global.array_element.as_ref(),
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let event_routes = program
        .event_routes
        .iter()
        .map(|route| ((route.binding, route.event), route.handler))
        .collect();
    Ok(LoadedProgram {
        program,
        globals,
        class_descriptors: runtime_class_descriptors_for_program(program),
        predeclared_singletons: HashMap::new(),
        event_routes,
    })
}

/// After [`ST_HALT`]: whether `End` ended the run, here or in what it called. The abort of a run
/// that the host gave up stays until its objects are gone.
fn halted(exec: &mut ExecState<'_>) -> bool {
    exec.events
        .pending_abort
        .take_if(|abort| !matches!(abort, calcvba_rt_abi::RunAbort::GivenUp));
    exec.events.pending_abort.is_none()
}

/// An uncaught event fault or a deferred workbook compile error ends the run.
fn failed_run(exec: &mut ExecState<'_>) -> Result<JitOutcome, JitError> {
    match exec.events.pending_abort.take() {
        Some(calcvba_rt_abi::RunAbort::Compile(message)) => Err(JitError::VbaCompile(message)),
        Some(calcvba_rt_abi::RunAbort::Fault(fault)) => Ok(JitOutcome {
            values: Vec::new(),
            err: JitFinalErr {
                number: fault.code,
                source: fault
                    .source
                    .map(|s| s.to_string_lossy())
                    .unwrap_or_default(),
                description: fault.message.to_string_lossy(),
                last_dll_error: exec.err_engine.last_dll_error,
            },
            raised: true,
        }),
        _ => Err(JitError::BudgetExceeded),
    }
}

pub(crate) fn default_slot_value(program: &CalcProgram, ty: &CalcTy) -> Result<Variant, JitError> {
    default_slot_value_with_array_element(program, ty, None)
}

pub(crate) fn default_slot_value_with_array_element(
    program: &CalcProgram,
    ty: &CalcTy,
    array_element: Option<&ArrayElementType>,
) -> Result<Variant, JitError> {
    match ty {
        CalcTy::Bool => Ok(Variant::from_bool(false)),
        CalcTy::Byte => Ok(Variant::from_u8(0)),
        CalcTy::Integer => Ok(Variant::from_i16(0)),
        CalcTy::Long => Ok(Variant::from_i32(0)),
        CalcTy::LongLong => Ok(Variant::from_i64(0)),
        CalcTy::Currency => Ok(Variant::from_currency_scaled_i64(0)),
        CalcTy::Single => Ok(Variant::from_f32(0.0)),
        CalcTy::Double => Ok(Variant::from_f64(0.0)),
        CalcTy::Date => Ok(Variant::from_date_f64(0.0)),
        CalcTy::Decimal => Ok(Variant::from_decimal96(Decimal96::default())),
        CalcTy::Variant | CalcTy::ProcRef => Ok(Variant::empty()),
        CalcTy::Str => Ok(Variant::from_string(String::new())),
        CalcTy::FixedStr(len) => Ok(Variant::from_string("\0".repeat(*len as usize))),
        CalcTy::Object(_) => Ok(Variant::nothing()),
        CalcTy::Record(id) => {
            let layout = calcvba_rt_abi::vba_record_layout_for_program_record(program, *id)
                .map_err(|err| {
                    JitError::unsupported(format!("JIT record slot layout is invalid: {err}"))
                })?;
            let record = VbaRecord::new_default(layout).map_err(|err| {
                JitError::Runtime(format!("default record allocation failed: {err}"))
            })?;
            Ok(Variant::from_vba_record(record))
        }
        CalcTy::Array(element, _) => {
            if let CalcTy::Record(id) = element.as_ref() {
                if let Ok(layout) =
                    calcvba_rt_abi::vba_record_layout_for_program_record(program, *id)
                {
                    return Ok(Variant::unallocated_record_array(layout));
                }
                let fields = program
                    .record_layout(*id)
                    .ok_or_else(|| JitError::unsupported("missing array record layout"))?;
                return calcvba_bundle::array_runtime::unallocated_typed_array(
                    &ArrayElementType::Record(fields.to_vec()),
                )
                .map_err(JitError::Runtime);
            }
            if let Some(element @ ArrayElementType::Record(_)) = array_element {
                return calcvba_bundle::array_runtime::unallocated_typed_array(element)
                    .map_err(JitError::Runtime);
            }
            Ok(Variant::unallocated_array(array_slot_vartype_for_slot(
                element,
                array_element,
            )))
        }
    }
}

pub(crate) fn array_slot_vartype_for_slot(
    element: &CalcTy,
    metadata: Option<&ArrayElementType>,
) -> u16 {
    match metadata {
        Some(ArrayElementType::Variant) | None => array_slot_vartype(element),
        Some(element) => safearray_vartype_for_element(element),
    }
}

pub(crate) fn array_slot_vartype(element: &CalcTy) -> u16 {
    match element {
        CalcTy::Bool => VT_BOOL_VALUE,
        CalcTy::Byte => VT_UI1_VALUE,
        CalcTy::Integer => VT_I2_VALUE,
        CalcTy::Long => VT_I4_VALUE,
        CalcTy::LongLong => VT_I8_VALUE,
        CalcTy::Currency => VT_CY_VALUE,
        CalcTy::Single => VT_R4_VALUE,
        CalcTy::Double => VT_R8_VALUE,
        CalcTy::Date => VT_DATE_VALUE,
        CalcTy::Decimal => VT_DECIMAL_VALUE,
        CalcTy::Str | CalcTy::FixedStr(_) => VT_BSTR_VALUE,
        CalcTy::Object(_) => VT_DISPATCH_VALUE,
        CalcTy::Record(_) => VT_RECORD_VALUE,
        CalcTy::Variant | CalcTy::ProcRef | CalcTy::Array(_, _) => VT_VARIANT_VALUE,
    }
}

pub(crate) fn err_from_exec(exec: &ExecState<'_>) -> JitFinalErr {
    JitFinalErr {
        number: exec.err_engine.err.number,
        source: exec.err_engine.err.source.to_string_lossy(),
        description: exec.err_engine.err.description.to_string_lossy(),
        last_dll_error: exec.err_engine.last_dll_error,
    }
}

pub(crate) fn snapshot_values(exec: &ExecState<'_>, run: &JitRun) -> Vec<Variant> {
    let entry_program_index = run.program_count.saturating_sub(1);
    let mut values = exec
        .programs
        .get(entry_program_index)
        .map(|loaded| loaded.globals.clone())
        .unwrap_or_default();
    if let Some(frame) = run.frames.last() {
        values.extend(frame.locals.iter().take(frame.local_types.len()).cloned());
    }
    values
}

pub(crate) fn current_frame_slot(run: &JitRun, area: u32, index: u32) -> Option<SlotAlias> {
    match area {
        AREA_GLOBAL => Some(SlotAlias {
            // Global aliases use a stable program index, never a transient frame.
            frame: Some(run.frames.last()?.program_index),
            area,
            index,
        }),
        AREA_LOCAL | AREA_TEMP => Some(SlotAlias {
            frame: Some(run.frames.len().checked_sub(1)?),
            area,
            index,
        }),
        _ => None,
    }
}

pub(crate) fn program_image(run: &JitRun, program_index: usize) -> Option<JitProgramImage> {
    if run.programs.is_null() || program_index >= run.program_count {
        return None;
    }
    // SAFETY: program_index is bounds-checked and the table is live for the run.
    Some(unsafe { *run.programs.add(program_index) })
}

pub(crate) fn current_program_image(run: &JitRun) -> Option<(usize, JitProgramImage)> {
    let program_index = run.frames.last()?.program_index;
    Some((program_index, program_image(run, program_index)?))
}

/// [`rt_lib_invoke_with_policy`] for the statement `run` is in.
///
/// # Safety
/// As [`rt_lib_invoke_with_policy`]; `run` is the live run and no borrow of it is held.
pub(crate) unsafe fn lib_invoke(
    run: *mut JitRun,
    state: *mut RawExecState,
    native_id: u32,
    args: &[Variant],
    string_typed_alias: i32,
    out: &mut Variant,
) -> i32 {
    // SAFETY: copying the host reference ends this state borrow before the call.
    let Some(host) = (unsafe { jit_exec_state_mut(state) }).map(|exec| exec.host) else {
        return ST_FAULT;
    };
    calcvba_rt_abi::outside::library_call(
        host,
        NativeImplId::ALL.get(native_id as usize).copied(),
        // SAFETY: the call returned; the run is live and not borrowed.
        || unsafe { code_site(run) },
        // SAFETY: forwarded from the caller.
        || unsafe {
            rt_lib_invoke_with_policy(
                state,
                native_id,
                args.as_ptr(),
                args.len(),
                string_typed_alias,
                out,
            )
        },
    )
}

/// The code the run is in, for the record of a request made outside it.
///
/// # Safety
/// `run` is null or a live run that is not mutably borrowed, and its program images outlive
/// `'p`.
pub(crate) unsafe fn code_site<'p>(
    run: *const JitRun,
) -> Option<calcvba_rt_abi::outside::CodeSite<'p>> {
    // SAFETY: forwarded from the caller; the borrow ends with this function.
    let run = unsafe { run.as_ref() }?;
    // A frame that only holds values belongs to the statement of the frame below it.
    let mut site = run.current.site;
    let mut frames = run.frames.iter().rev();
    let mut frame = frames.next()?;
    while site == 0 {
        site = frame.site;
        frame = frames.next()?;
    }
    let (func, block) = (site >> 32, (site & 0xFFFF_FFFF) - 1);
    let program = program_image(run, frame.program_index)?.program;
    Some(calcvba_rt_abi::outside::CodeSite {
        // SAFETY: a non-null image program is the compiled image's own, which outlives the run.
        program: unsafe { program.as_ref() }?,
        func: calcvba_ir::FuncId(func as usize),
        block: BlockId(block as usize),
    })
}

pub(crate) fn frame_local_alias(run: &JitRun, frame: usize, index: usize) -> Option<SlotAlias> {
    run.frames.get(frame)?.aliases.get(index).copied().flatten()
}

pub(crate) fn resolve_slot_alias(run: &JitRun, mut alias: SlotAlias) -> Option<SlotAlias> {
    let max_alias_hops = run.frames.len().saturating_add(1);
    for _ in 0..=max_alias_hops {
        match alias.area {
            AREA_GLOBAL => {
                alias.frame?;
                return Some(SlotAlias {
                    frame: alias.frame,
                    area: AREA_GLOBAL,
                    index: alias.index,
                });
            }
            AREA_LOCAL => {
                let frame = alias.frame?;
                if let Some(next) = frame_local_alias(run, frame, alias.index as usize) {
                    alias = next;
                } else {
                    return Some(alias);
                }
            }
            AREA_TEMP => {
                alias.frame?;
                return Some(alias);
            }
            _ => return None,
        }
    }
    None
}

/// The variable `alias` names in the end. A frame keeps that one, so a parameter passed on
/// through many calls is as near as the first.
pub(crate) fn root_alias(run: &JitRun, alias: SlotAlias) -> SlotAlias {
    resolve_slot_alias(run, alias).unwrap_or(alias)
}

/// The `VT_BYREF` cell a ByRef `Variant` parameter gets for the caller slot `alias` when
/// that slot is a typed variable (VM3's `byref_reference` decides the same way); `None` when
/// the parameter aliases the slot.
pub(crate) fn byref_variant_reference(
    run: &mut JitRun,
    alias: SlotAlias,
    param_ty: &CalcTy,
) -> Option<Variant> {
    if *param_ty != CalcTy::Variant {
        return None;
    }
    let declared = std::ptr::from_ref(alias_declared_type(run, alias)?);
    // SAFETY: the types belong to a frame's template or a program, which outlive this call and
    // which nothing writes.
    let declared = unsafe { &*declared };
    let cell = slot_alias_mut(run, alias)?;
    // SAFETY: the caller's slot outlives the callee and keeps its declared type.
    unsafe { calcvba_rt_abi::byref_variant_payload(param_ty, declared, cell) }
}

/// The declared type of the slot `alias` names, before any alias of its own is followed.
fn alias_declared_type(run: &JitRun, alias: SlotAlias) -> Option<&CalcTy> {
    let owner = alias.frame?;
    let index = alias.index as usize;
    match alias.area {
        AREA_LOCAL => run.frames.get(owner)?.local_types.get(index),
        AREA_TEMP => run.frames.get(owner)?.temp_types.get(index),
        AREA_GLOBAL if owner < run.program_count && !run.programs.is_null() => {
            // SAFETY: `programs` holds `program_count` images of programs the run borrows.
            let program = unsafe { &*(*run.programs.add(owner)).program };
            program.globals.get(index).map(|global| &global.ty)
        }
        _ => None,
    }
}

pub(crate) fn slot_mut(run: &mut JitRun, area: u32, index: u32) -> Option<&mut Variant> {
    let alias = current_frame_slot(run, area, index)?;
    slot_alias_mut(run, alias)
}

pub(crate) fn slot_ref(run: &JitRun, area: u32, index: u32) -> Option<&Variant> {
    let alias = current_frame_slot(run, area, index)?;
    slot_alias_ref(run, alias)
}

pub(crate) fn slot_alias_mut(run: &mut JitRun, alias: SlotAlias) -> Option<&mut Variant> {
    let alias = resolve_slot_alias(run, alias)?;
    let index = alias.index as usize;
    match alias.area {
        AREA_GLOBAL => {
            let program_index = alias.frame?;
            if run.globals.is_null() || program_index >= run.global_count {
                None
            } else {
                // SAFETY: globals points at the live ExecState global vectors for the run;
                // program_index was bounds-checked above.
                let globals = unsafe { *run.globals.add(program_index) };
                if globals.is_null() {
                    None
                } else {
                    // SAFETY: selected global vector belongs to the live ExecState.
                    unsafe { (&mut *globals).get_mut(index) }
                }
            }
        }
        AREA_LOCAL => run.frames.get_mut(alias.frame?)?.locals.get_mut(index),
        AREA_TEMP => run.frames.get_mut(alias.frame?)?.temps.get_mut(index),
        _ => None,
    }
}

pub(crate) fn slot_alias_ref(run: &JitRun, alias: SlotAlias) -> Option<&Variant> {
    let alias = resolve_slot_alias(run, alias)?;
    let index = alias.index as usize;
    match alias.area {
        AREA_GLOBAL => {
            let program_index = alias.frame?;
            if run.globals.is_null() || program_index >= run.global_count {
                None
            } else {
                // SAFETY: globals points at the live ExecState global vectors for the run;
                // program_index was bounds-checked above.
                let globals = unsafe { *run.globals.add(program_index) };
                if globals.is_null() {
                    None
                } else {
                    // SAFETY: selected global vector belongs to the live ExecState.
                    unsafe { (&*globals).get(index) }
                }
            }
        }
        AREA_LOCAL => run.frames.get(alias.frame?)?.locals.get(index),
        AREA_TEMP => run.frames.get(alias.frame?)?.temps.get(index),
        _ => None,
    }
}

pub(crate) fn param_array_aliases_for_call_arg(
    run: &JitRun,
    arg: JitCallArgDesc,
) -> Option<Vec<Option<SlotAlias>>> {
    if arg.area < 0 || arg.index < 0 {
        return None;
    }
    let alias = current_frame_slot(run, arg.area as u32, arg.index as u32)
        .and_then(|alias| resolve_slot_alias(run, alias))?;
    run.param_array_aliases.get(&alias).cloned()
}

pub(crate) fn prune_param_array_aliases_from_depth(run: &mut JitRun, depth: usize) {
    run.param_array_aliases.retain(|array, aliases| {
        (array.area == AREA_GLOBAL || array.frame.is_none_or(|frame| frame < depth))
            && aliases.iter().flatten().all(|alias| {
                alias.area == AREA_GLOBAL || alias.frame.is_none_or(|frame| frame < depth)
            })
    });
}

pub(crate) fn prune_as_new_slots_from_depth(run: &mut JitRun, depth: usize) {
    run.as_new_slots
        .retain(|slot, _| slot.area == AREA_GLOBAL || slot.frame.is_none_or(|frame| frame < depth));
}

pub(crate) fn prune_for_each_from_depth(run: &mut JitRun, depth: usize) {
    run.for_each
        .retain(|iter, _| iter.area == AREA_GLOBAL || iter.frame.is_none_or(|frame| frame < depth));
}

pub(crate) fn is_current_frame_temp_at_or_after(
    alias: SlotAlias,
    frame: usize,
    first_temp: usize,
) -> bool {
    alias.frame == Some(frame) && alias.area == AREA_TEMP && alias.index as usize >= first_temp
}

pub(crate) fn prune_param_array_aliases_for_cleared_temps(
    run: &mut JitRun,
    frame: usize,
    first_temp: usize,
) {
    run.param_array_aliases.retain(|array, aliases| {
        !is_current_frame_temp_at_or_after(*array, frame, first_temp)
            && aliases
                .iter()
                .flatten()
                .all(|alias| !is_current_frame_temp_at_or_after(*alias, frame, first_temp))
    });
}

pub(crate) fn prune_as_new_slots_for_cleared_temps(
    run: &mut JitRun,
    frame: usize,
    first_temp: usize,
) {
    run.as_new_slots
        .retain(|slot, _| !is_current_frame_temp_at_or_after(*slot, frame, first_temp));
}

pub(crate) fn prune_for_each_for_cleared_temps(run: &mut JitRun, frame: usize, first_temp: usize) {
    run.for_each
        .retain(|iter, _| !is_current_frame_temp_at_or_after(*iter, frame, first_temp));
}

pub(crate) fn clear_current_statement_temps(run: &mut JitRun, first_temp: usize) {
    let Some(frame_index) = run.frames.len().checked_sub(1) else {
        return;
    };
    if let Some(frame) = run.frames.get_mut(frame_index) {
        // An array is let go before it is freed.
        frame.ref_locks.retain(|(temp, _)| *temp < first_temp);
        for slot in frame.temps.iter_mut().skip(first_temp) {
            *slot = Variant::empty();
        }
        frame.pointer_strings.clear();
    }
    prune_for_each_for_cleared_temps(run, frame_index, first_temp);
    prune_as_new_slots_for_cleared_temps(run, frame_index, first_temp);
    prune_param_array_aliases_for_cleared_temps(run, frame_index, first_temp);
}

// SAFETY CONTRACT: `state` must be null or the exact live, uniquely borrowed,
// same-thread handle produced by `exec_state_as_raw`; any additional raw pointer
// and length arguments must identify the initialized, nonaliasing storage described
// by their typed parameters for the complete synchronous call.
pub(crate) unsafe fn mirror_param_array_element_write(
    state: *mut RawExecState,
    run: &mut JitRun,
    array_alias: SlotAlias,
    flat: usize,
    value: &Variant,
) -> Result<bool, i32> {
    let Some(aliases) = run.param_array_aliases.get(&array_alias).cloned() else {
        return Ok(false);
    };
    let Some(Some(target)) = aliases.get(flat).copied() else {
        return Ok(false);
    };
    let ty = match target.area {
        AREA_GLOBAL => {
            let image = program_image(run, target.frame.ok_or(ST_FAULT)?).ok_or(ST_FAULT)?;
            // SAFETY: the linked image retains its metadata for the live run.
            unsafe { &*image.program }
                .globals
                .get(target.index as usize)
                .map(|g| &g.ty)
        }
        AREA_LOCAL => run
            .frames
            .get(target.frame.ok_or(ST_FAULT)?)
            .and_then(|frame| frame.local_types.get(target.index as usize)),
        AREA_TEMP => run
            .frames
            .get(target.frame.ok_or(ST_FAULT)?)
            .and_then(|frame| frame.temp_types.get(target.index as usize)),
        _ => None,
    }
    .ok_or(ST_FAULT)?;
    // SAFETY: the current compiled call owns the live error state.
    let (converted, element) = calcvba_rt_abi::param_array_write_values(value, ty)
        // SAFETY: the current compiled call owns the live error state.
        .map_err(|error| unsafe { calcvba_rt_abi::seat_fault(state, Fault::from_arith(error)) })?;
    let Some(slot) = slot_alias_mut(run, target) else {
        return Err(ST_FAULT);
    };
    let status = crate::helpers::store_slot(state, slot, converted);
    if status != ST_OK {
        return Err(status);
    }
    let Some(array) = slot_alias_mut(run, array_alias) else {
        return Err(ST_FAULT);
    };
    calcvba_rt_abi::write_param_array_aliases(array, &aliases, target, &element)
        // SAFETY: the current compiled call owns the live error state.
        .map_err(|fault| unsafe { calcvba_rt_abi::seat_fault(state, fault) })?;
    Ok(true)
}

pub(crate) fn status_guard(work: impl FnOnce() -> i32) -> i32 {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or(ST_FAULT)
}

// SAFETY CONTRACT: a UTF-8 operand's integer-carried pointer must identify `index`
// readable bytes for this call (unless `index == 0`). Other operand kinds carry no
// dereferenceable integer. The run and all referenced slots remain live for the call.
pub(crate) unsafe fn variant_operand_value(
    run: &JitRun,
    operand: JitVariantOperandDesc,
) -> Option<Variant> {
    match operand.kind {
        JIT_VARIANT_OPERAND_PLACE => {
            if operand.area < 0 || operand.index < 0 {
                return None;
            }
            slot_ref(run, operand.area as u32, operand.index as u32).cloned()
        }
        JIT_VARIANT_OPERAND_EMPTY => Some(Variant::empty()),
        JIT_VARIANT_OPERAND_NULL => Some(Variant::null()),
        JIT_VARIANT_OPERAND_BOOL => Some(Variant::from_bool(operand.value != 0)),
        JIT_VARIANT_OPERAND_I16 => i16::try_from(operand.value).ok().map(Variant::from_i16),
        JIT_VARIANT_OPERAND_I32 => i32::try_from(operand.value).ok().map(Variant::from_i32),
        JIT_VARIANT_OPERAND_I64 => Some(Variant::from_i64(operand.value)),
        JIT_VARIANT_OPERAND_F32 => u32::try_from(operand.value)
            .ok()
            .map(|bits| Variant::from_f32(f32::from_bits(bits))),
        JIT_VARIANT_OPERAND_F64 => Some(Variant::from_f64(f64::from_bits(operand.value as u64))),
        JIT_VARIANT_OPERAND_CURRENCY => Some(Variant::from_currency_scaled_i64(operand.value)),
        JIT_VARIANT_OPERAND_DATE => {
            Some(Variant::from_date_f64(f64::from_bits(operand.value as u64)))
        }
        JIT_VARIANT_OPERAND_NOTHING => Some(Variant::nothing()),
        JIT_VARIANT_OPERAND_NULL_STR => Some(Variant::null_string()),
        JIT_VARIANT_OPERAND_MISSING => Some(calcvba_rt_abi::ox_const_variant(
            &calcvba_ir::CalcConst::Missing,
        )),
        JIT_VARIANT_OPERAND_STR_UTF8 => {
            let len = usize::try_from(operand.index).ok()?;
            let ptr = usize::try_from(operand.value).ok()? as *const u8;
            let bytes = if len == 0 {
                &[]
            } else {
                if ptr.is_null() {
                    return None;
                }
                // SAFETY: upheld by this private decoder's descriptor contract.
                unsafe { std::slice::from_raw_parts(ptr, len) }
            };
            let text = std::str::from_utf8(bytes).ok()?;
            Some(Variant::from_string(text.to_owned()))
        }
        JIT_VARIANT_OPERAND_STR_UTF16 => {
            let len = usize::try_from(operand.index).ok()?;
            let ptr = usize::try_from(operand.value).ok()? as *const u16;
            let units = if len == 0 {
                &[]
            } else {
                if ptr.is_null() {
                    return None;
                }
                // SAFETY: upheld by this private decoder's descriptor contract.
                unsafe { std::slice::from_raw_parts(ptr, len) }
            };
            Some(Variant::from_utf16_units(units))
        }
        _ => None,
    }
}

/// The record an operand names, where it is: a copy of one takes its arrays along. Any other
/// operand's value goes to `held`.
///
/// # Safety
/// As for [`variant_operand_value`].
pub(crate) unsafe fn record_operand<'r>(
    run: &'r JitRun,
    operand: JitVariantOperandDesc,
    held: &'r mut Variant,
) -> Option<&'r Variant> {
    if operand.kind == JIT_VARIANT_OPERAND_PLACE && operand.area >= 0 && operand.index >= 0 {
        let slot = slot_ref(run, operand.area as u32, operand.index as u32)?;
        if slot.raw_vt() == VarType::Record as u16 {
            return Some(slot);
        }
    }
    // SAFETY: as this function's contract.
    *held = unsafe { variant_operand_value(run, operand) }?;
    Some(held)
}

macro_rules! variant_operand_value_from_compiled_desc {
    ($run:expr, $operand:expr) => {{
        // SAFETY: this macro is confined to generated-entry helpers whose raw
        // boundary guarantees any UTF-8 descriptor storage for the synchronous call.
        unsafe { variant_operand_value($run, $operand) }
    }};
}

// SAFETY CONTRACT: `state` must be null or the exact live, uniquely borrowed,
// same-thread handle produced by `exec_state_as_raw`; any additional raw pointer
// and length arguments must identify the initialized, nonaliasing storage described
// by their typed parameters for the complete synchronous call.
pub(crate) unsafe fn variant_operand_value_with_as_new(
    run: *mut JitRun,
    state: *mut RawExecState,
    operand: JitVariantOperandDesc,
) -> Result<Variant, i32> {
    if run.is_null() {
        return Err(ST_FAULT);
    }
    if operand.kind != JIT_VARIANT_OPERAND_PLACE {
        // SAFETY: null was rejected and this borrow cannot reach a callback.
        let run = unsafe { &*run };
        return variant_operand_value_from_compiled_desc!(run, operand).ok_or(ST_FAULT);
    }
    if operand.area < 0 || operand.index < 0 {
        return Err(ST_FAULT);
    }
    let (alias, value, as_new) = {
        // SAFETY: null was rejected and the read-only borrow ends before activation.
        let run = unsafe { &*run };
        let Some(alias) = current_frame_slot(run, operand.area as u32, operand.index as u32)
            .and_then(|alias| resolve_slot_alias(run, alias))
        else {
            return Err(ST_FAULT);
        };
        let Some(value) = slot_alias_ref(run, alias).cloned() else {
            return Err(ST_FAULT);
        };
        (alias, value, run.as_new_slots.get(&alias).cloned())
    };
    let Some(slot) = as_new else {
        return Ok(value);
    };
    if !jit_is_nothing(&value) {
        return Ok(value);
    }
    // SAFETY: the current compiled-run boundary owns the live unique state handle;
    // typed references and owned values remain live and nonaliasing for this call.
    let object = unsafe { instantiate_as_new_for_jit(run, state, slot.program, slot.binding) }?;
    {
        // SAFETY: activation returned and no typed run borrow is live.
        let run = unsafe { &mut *run };
        let Some(slot) = slot_alias_mut(run, alias) else {
            return Err(ST_FAULT);
        };
        *slot = object.clone();
    }
    Ok(object)
}

// SAFETY CONTRACT: `state` must be null or the exact live, uniquely borrowed,
// same-thread handle produced by `exec_state_as_raw`; any additional raw pointer
// and length arguments must identify the initialized, nonaliasing storage described
// by their typed parameters for the complete synchronous call.
pub(crate) unsafe fn instantiate_as_new_for_jit(
    run: *mut JitRun,
    state: *mut RawExecState,
    program_index: i32,
    binding: CalcAsNew,
) -> Result<Variant, i32> {
    if run.is_null() {
        return Err(ST_FAULT);
    }
    match binding {
        CalcAsNew::ProjectClass { class } => {
            let mut value = Variant::empty();
            // SAFETY: the enclosing JIT boundary validated the live state; the Variant output is initialized, uniquely borrowed storage.
            let status = unsafe {
                rt_project_new_object(state, program_index as usize, class.0, &mut value)
            };
            if status == ST_OK {
                Ok(value)
            } else {
                Err(status)
            }
        }
        CalcAsNew::ComClass { prog_id } => {
            let argument = Variant::from_string(prog_id.as_str());
            let mut result = Variant::empty();
            let native_id = native_impl_index(NativeImplId::NewComObject).map_err(|_| ST_FAULT)?;
            // SAFETY: state remains uniquely owned; no run borrow spans host activation.
            let status = unsafe {
                lib_invoke(
                    run,
                    state,
                    native_id,
                    std::slice::from_ref(&argument),
                    0,
                    &mut result,
                )
            };
            if status == ST_OK {
                Ok(result)
            } else {
                Err(status)
            }
        }
        // The VBA library's Collection, or a referenced project's class.
        CalcAsNew::ExternClass { import } => {
            let resolved = {
                // SAFETY: null was rejected; this read-only borrow ends before activation.
                let run_ref = unsafe { &*run };
                let programs: Option<Vec<&CalcProgram>> = (0..run_ref.program_count)
                    .map(|index| {
                        let image = program_image(run_ref, index)?;
                        // SAFETY: installed from the owning CompiledImage for this run.
                        unsafe { image.program.as_ref() }
                    })
                    .collect();
                let Some(programs) = programs else {
                    return Err(ST_FAULT);
                };
                let Some(&owner) = programs.get(program_index as usize) else {
                    return Err(ST_FAULT);
                };
                match crate::lowering::is_vba_collection_import(owner, import) {
                    Ok(true) => Ok(None),
                    Ok(false) => {
                        crate::lowering::resolve_cross_project_class(&programs, owner, import)
                            .map(Some)
                    }
                    Err(error) => Err(error),
                }
            };
            match resolved {
                // SAFETY: collection construction cannot invoke the host or an entry.
                Ok(None) => new_collection_variant_for_jit(unsafe { &mut *run }, program_index),
                Ok(Some((program, class))) => {
                    let mut value = Variant::empty();
                    // SAFETY: the enclosing JIT boundary validated the live state; the output
                    // is initialized, uniquely borrowed storage.
                    match unsafe { rt_project_new_object(state, program, class, &mut value) } {
                        ST_OK => Ok(value),
                        status => Err(status),
                    }
                }
                // SAFETY: as this function's contract.
                Err(error) => Err(unsafe { frame_error_status(state, Some(error)) }),
            }
        }
    }
}

pub(crate) fn new_collection_variant_for_jit(
    run: &mut JitRun,
    program_index: i32,
) -> Result<Variant, i32> {
    if program_index < 0 {
        return Err(ST_FAULT);
    }
    let instance_id = run.next_collection_instance_id;
    run.next_collection_instance_id = run
        .next_collection_instance_id
        .checked_add(1)
        .unwrap_or(i32::MIN + 1);
    let object = ObjectRef::from_project_instance(
        instance_id,
        VBA_COLLECTION_ROUTE_KEY,
        program_index,
        false,
        &VBA_COLLECTION_DESCRIPTOR,
    );
    Ok(Variant::from_object_ref(object))
}

pub(crate) fn class_field_as_new_binding_for_jit(
    run: &JitRun,
    object: &calcvba_runtime::object_ref::ObjectRef,
    field: i32,
) -> Option<CalcAsNew> {
    if !object.is_project_instance() {
        return None;
    }
    let image = program_image(run, object.bundle_id() as usize)?;
    if image.program.is_null() {
        return None;
    }
    // SAFETY: installed from the owning CompiledImage for this run.
    let program = unsafe { &*image.program };
    program
        .classes
        .get(object.route_key() as usize)?
        .as_new_fields
        .iter()
        .find(|candidate| candidate.field == field)
        .map(|candidate| candidate.binding.clone())
}

// SAFETY CONTRACT: `state` must be null or the exact live, uniquely borrowed,
// same-thread handle produced by `exec_state_as_raw`; any additional raw pointer
// and length arguments must identify the initialized, nonaliasing storage described
// by their typed parameters for the complete synchronous call.
pub(crate) unsafe fn project_field_get_with_as_new_for_jit(
    run: *mut JitRun,
    state: *mut RawExecState,
    object: &calcvba_runtime::object_ref::ObjectRef,
    field: i32,
) -> Result<Variant, i32> {
    if run.is_null() {
        return Err(ST_FAULT);
    }
    let value = object
        .project_field_get(field)
        .unwrap_or_else(Variant::empty);
    // SAFETY: null was rejected and this read-only borrow ends before activation.
    let binding = class_field_as_new_binding_for_jit(unsafe { &*run }, object, field);
    let Some(binding) = binding else {
        return Ok(value);
    };
    if !jit_is_nothing(&value) {
        return Ok(value);
    }
    // SAFETY: the current compiled-run boundary owns the live unique state handle;
    // typed references and owned values remain live and nonaliasing for this call.
    let object_value =
        unsafe { instantiate_as_new_for_jit(run, state, object.bundle_id(), binding) }?;
    if object.project_field_set(field, object_value.clone()) {
        Ok(object_value)
    } else {
        // SAFETY: the enclosing JIT boundary validated `state` as the live, uniquely owned execution state.
        Err(unsafe { rt_raise_runtime_error_number(state, 438) })
    }
}

pub(crate) fn scalar_arg_variant(ty: &CalcTy, value: i64) -> Option<Variant> {
    match ty {
        CalcTy::Long => i32::try_from(value).ok().map(Variant::from_i32),
        CalcTy::LongLong => Some(Variant::from_i64(value)),
        CalcTy::Currency => Some(Variant::from_currency_scaled_i64(value)),
        CalcTy::Single => u32::try_from(value)
            .ok()
            .map(|bits| Variant::from_f32(f32::from_bits(bits))),
        CalcTy::Double => Some(Variant::from_f64(f64::from_bits(value as u64))),
        CalcTy::Date => Some(Variant::from_date_f64(f64::from_bits(value as u64))),
        CalcTy::Byte => u8::try_from(value).ok().map(Variant::from_u8),
        CalcTy::Integer => i16::try_from(value).ok().map(Variant::from_i16),
        CalcTy::Bool => Some(Variant::from_bool(value != 0)),
        _ => None,
    }
}

pub(crate) fn call_arg_variant_value(run: &JitRun, arg: JitCallArgDesc) -> Option<Variant> {
    match arg.kind {
        JIT_CALL_ARG_BYVAL_VARIANT
        | JIT_CALL_ARG_BYREF_COPY
        | JIT_CALL_ARG_BYVAL_OVERRIDE
        | JIT_CALL_ARG_PACKED => {
            variant_operand_value_from_compiled_desc!(
                run,
                JitVariantOperandDesc {
                    kind: arg.aux,
                    _pad: 0,
                    value: arg.value,
                    area: arg.area,
                    index: arg.index,
                }
            )
        }
        JIT_CALL_ARG_BYREF_ALIAS => {
            if arg.area < 0 || arg.index < 0 {
                None
            } else {
                slot_ref(run, arg.area as u32, arg.index as u32).cloned()
            }
        }
        JIT_CALL_ARG_OMITTED => Some(Variant::from_error_code(MISSING_ARG)),
        _ => None,
    }
}

/// The array of a `ParamArray` argument, moved out of the temporary the call made for it: that
/// temporary has no other reader.
pub(crate) fn take_param_array(run: &mut JitRun, arg: JitCallArgDesc) -> Option<Variant> {
    if arg.area == AREA_TEMP as i32
        && let Some(cell) = slot_mut(run, AREA_TEMP, u32::try_from(arg.index).ok()?)
        && cell.holds_array()
        && cell.byref_target().is_none()
    {
        return Some(std::mem::replace(cell, Variant::empty()));
    }
    call_arg_variant_value(run, arg)
}

pub(crate) fn variant_long_i32_value(value: &Variant) -> Option<i32> {
    value
        .as_i32()
        .or_else(|| value.as_i16().map(i32::from))
        .or_else(|| value.as_u8().map(i32::from))
        .or_else(|| value.as_bool().map(|value| if value { -1 } else { 0 }))
}

pub(crate) fn call_arg_long_i32_value(run: &JitRun, arg: JitCallArgDesc) -> Option<i32> {
    match arg.kind {
        JIT_CALL_ARG_BYVAL_SCALAR => i32::try_from(arg.value).ok(),
        JIT_CALL_ARG_BYVAL_VARIANT => {
            call_arg_variant_value(run, arg).and_then(|value| variant_long_i32_value(&value))
        }
        _ => None,
    }
}

// SAFETY CONTRACT: `state` must be null or the exact live, uniquely borrowed,
// same-thread handle produced by `exec_state_as_raw`; any additional raw pointer
// and length arguments must identify the initialized, nonaliasing storage described
// by their typed parameters for the complete synchronous call.
pub(crate) unsafe fn coerce_string_call_arg(
    state: *mut RawExecState,
    value: &Variant,
) -> Result<Variant, i32> {
    let mut coerced = Variant::empty();
    // SAFETY: the enclosing JIT boundary validated the live state and all Variant input/output pointers are initialized, live, and nonaliasing.
    let status = unsafe { rt_coerce_string_v(state, value, &mut coerced) };
    if status == ST_OK {
        Ok(coerced)
    } else {
        Err(status)
    }
}

// SAFETY CONTRACT: `state` is the live same-thread execution-state handle.
pub(crate) unsafe fn coerce_call_arg_for_param(
    state: *mut RawExecState,
    param_ty: &CalcTy,
    value: Variant,
) -> Result<Variant, i32> {
    calcvba_rt_abi::require_object(&value, param_ty)
        .and_then(|()| calcvba_rt_abi::coerce_declared_owned(value, param_ty))
        // SAFETY: the enclosing call owns the live same-thread error state.
        .map_err(|error| unsafe { calcvba_rt_abi::seat_fault(state, Fault::from_arith(error)) })
}

pub(crate) use calcvba_rt_abi::{
    declared_numeric_target as numeric_call_target, hidden_me_receiver_param_count,
};

pub(crate) fn omitted_call_arg_desc() -> JitCallArgDesc {
    JitCallArgDesc {
        kind: JIT_CALL_ARG_OMITTED,
        aux: 0,
        value: 0,
        area: 0,
        index: 0,
    }
}

// SAFETY CONTRACT: for nonnegative lengths, the integer-carried pointer identifies
// `len` readable UTF-8 bytes for this call (unless `len == 0`).
pub(crate) unsafe fn call_arg_name_preserved(
    name: JitCallArgNameDesc,
) -> Result<Option<String>, i32> {
    if name.len < 0 {
        return Ok(None);
    }
    let len = usize::try_from(name.len).map_err(|_| ST_FAULT)?;
    let ptr = usize::try_from(name.ptr).map_err(|_| ST_FAULT)? as *const u8;
    let bytes = if len == 0 {
        &[]
    } else {
        if ptr.is_null() {
            return Err(ST_FAULT);
        }
        // SAFETY: upheld by this private decoder's descriptor contract.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    };
    let name = std::str::from_utf8(bytes).map_err(|_| ST_FAULT)?;
    Ok(Some(name.to_string()))
}

// SAFETY CONTRACT: `state` must be null or the exact live, uniquely borrowed,
// same-thread handle produced by `exec_state_as_raw`; any additional raw pointer
// and length arguments must identify the initialized, nonaliasing storage described
// by their typed parameters for the complete synchronous call.
pub(crate) unsafe fn order_project_member_call_args(
    state: *mut RawExecState,
    func: &CalcFunc,
    com_class: bool,
    args: &[JitCallArgDesc],
    names: &[JitCallArgNameDesc],
) -> Result<(Vec<JitCallArgDesc>, Option<Vec<JitCallArgDesc>>), i32> {
    if args.len() != names.len() {
        return Err(ST_FAULT);
    }
    let hidden = hidden_me_receiver_param_count(func);
    if hidden != 1 {
        return Err(ST_FAULT);
    }
    let names = names
        .iter()
        // SAFETY: the compiled descriptors retain their names for the call.
        .map(|name| unsafe { call_arg_name_preserved(*name) })
        .collect::<Result<Vec<_>, _>>()?;
    let actuals = args.iter().copied().zip(names.iter().map(Option::as_deref));
    let (ordered, rest) =
        calcvba_rt_abi::order_project_arguments(func, com_class, actuals, |arg| {
            arg.kind == JIT_CALL_ARG_OMITTED
        })
        // SAFETY: the enclosing call owns the live same-thread error state.
        .map_err(|fault| unsafe { calcvba_rt_abi::seat_fault(state, fault) })?;
    let ordered = ordered
        .into_iter()
        .map(|arg| arg.unwrap_or_else(omitted_call_arg_desc))
        .collect();
    Ok((ordered, rest))
}

/// The arguments of a member call that reads the default value of an object for a parameter of a
/// plain type, each converted for its parameter; empty for a call that reads none. A read may run
/// code, so they are worked out before the callee's frame is made, and in their order: one that
/// doesn't convert stops the call before the next is read, and one that is a variable's value
/// has the value from before the reads after it.
/// # Safety
/// State and run are the matching live roots of the current compiled call, with no borrow live.
pub(crate) unsafe fn member_argument_defaults(
    state: *mut RawExecState,
    run: *mut JitRun,
    func: &CalcFunc,
    args: &[JitCallArgDesc],
) -> Result<Vec<Option<Variant>>, i32> {
    let formals = &func.locals[hidden_me_receiver_param_count(func)..];
    let copied = |arg: &JitCallArgDesc, formal: &CalcLocal| {
        let Some(param) = formal.param.as_ref().filter(|param| !param.variadic) else {
            return false;
        };
        match arg.kind {
            JIT_CALL_ARG_BYVAL_VARIANT | JIT_CALL_ARG_BYREF_COPY => true,
            JIT_CALL_ARG_BYREF_ALIAS => !param.by_ref,
            _ => false,
        }
    };
    {
        // SAFETY: the caller's contract; the borrow ends before any default value is read.
        let run = unsafe { &*run };
        let reads = args.iter().zip(formals).any(|(arg, formal)| {
            copied(arg, formal)
                && call_arg_variant_value(run, *arg).is_some_and(|value| {
                    calcvba_rt_abi::argument_reads_default_value(&value, formal)
                })
        });
        if !reads {
            return Ok(Vec::new());
        }
    }
    let mut converted = Vec::with_capacity(args.len());
    for (arg, formal) in args.iter().zip(formals) {
        if arg.kind == JIT_CALL_ARG_BYREF_ALIAS {
            // SAFETY: the caller's contract; the borrow ends with this check.
            let run = unsafe { &*run };
            if let Some(alias) = current_frame_slot(run, arg.area as u32, arg.index as u32) {
                require_alias_type(run, alias, formal)
                    // SAFETY: the caller's contract.
                    .map_err(|error| unsafe {
                        calcvba_rt_abi::seat_fault(state, Fault::from_arith(error))
                    })?;
            }
        }
        let value = copied(arg, formal)
            // SAFETY: the borrow ends before the default value is read.
            .then(|| call_arg_variant_value(unsafe { &*run }, *arg))
            .flatten();
        let Some(mut value) = value else {
            converted.push(None);
            continue;
        };
        if calcvba_rt_abi::argument_reads_default_value(&value, formal) {
            // SAFETY: the caller's contract, and no borrow of the run is live.
            value = unsafe { crate::helpers::arithmetic_value_for_jit(state, run, value) }?;
        }
        converted.push(Some(
            if formal.param.as_ref().is_some_and(|param| param.by_ref) {
                // SAFETY: the caller's contract.
                unsafe { coerce_call_arg_for_param(state, &formal.ty, value) }?
            } else {
                calcvba_rt_abi::coerce_project_argument(&value, formal)
                    // SAFETY: the caller's contract.
                    .map_err(|error| unsafe {
                        calcvba_rt_abi::seat_fault(state, Fault::from_arith(error))
                    })?
            },
        ));
    }
    Ok(converted)
}

/// [`calcvba_rt_abi::require_byref_type`] for the caller's slot `alias`. A temporary is a variable
/// only as the reference to an element or a field.
fn require_alias_type(
    run: &JitRun,
    alias: SlotAlias,
    formal: &CalcLocal,
) -> Result<(), calcvba_eval::arith::ArithError> {
    let Some(cell) = slot_alias_ref(run, alias) else {
        return Ok(());
    };
    if alias.area == AREA_TEMP && cell.byref_target().is_none() {
        return Ok(());
    }
    match alias_declared_type(run, alias) {
        Some(declared) => calcvba_rt_abi::require_byref_type(formal, declared, Some(cell)),
        None => Ok(()),
    }
}

// SAFETY CONTRACT: `state` must be null or the exact live, uniquely borrowed,
// same-thread handle produced by `exec_state_as_raw`; any additional raw pointer
// and length arguments must identify the initialized, nonaliasing storage described
// by their typed parameters for the complete synchronous call.
pub(crate) unsafe fn seed_jit_member_frame_args(
    state: *mut RawExecState,
    run: &mut JitRun,
    func: &CalcFunc,
    frame: &mut JitFrame,
    caller_frame: usize,
    (args, defaults, rest): (
        &[JitCallArgDesc],
        Vec<Option<Variant>>,
        Option<&[JitCallArgDesc]>,
    ),
    pending_param_array_aliases: &mut Vec<(usize, Vec<Option<SlotAlias>>)>,
) -> i32 {
    let hidden = hidden_me_receiver_param_count(func);
    if hidden != 1 {
        return ST_FAULT;
    }
    let mut defaults = defaults.into_iter();
    for (arg_index, arg) in args.iter().copied().enumerate() {
        let default = defaults.next().flatten();
        let param_index = hidden + arg_index;
        let Some(param) = func.locals.get(param_index) else {
            continue;
        };
        let Some(param_info) = param.param.as_ref() else {
            return ST_FAULT;
        };
        if param_info.variadic {
            // Its array follows below, from `rest`.
            continue;
        } else if !is_jit_static_call_ty(&param.ty) {
            return ST_FAULT;
        }
        match arg.kind {
            JIT_CALL_ARG_BYVAL_SCALAR
                if !param_info.by_ref
                    && matches!(classify_jit_ty(&param.ty), JitTypeSupport::FastScalar) =>
            {
                let Some(value) = scalar_arg_variant(&param.ty, arg.value) else {
                    return ST_FAULT;
                };
                frame.locals[param_index] = value;
            }
            // A late-bound call passes a variable as an alias (the callee may be ByRef); a ByVal
            // parameter takes a copy of its value, as for a ByVal Variant operand.
            JIT_CALL_ARG_BYVAL_VARIANT | JIT_CALL_ARG_BYREF_ALIAS | JIT_CALL_ARG_BYREF_COPY
                if !param_info.by_ref
                    && (is_jit_variant_carrier_ty(&param.ty)
                        || numeric_call_target(&param.ty).is_some()) =>
            {
                let Some(value) = default.or_else(|| call_arg_variant_value(run, arg)) else {
                    return ST_FAULT;
                };
                frame.locals[param_index] =
                    match calcvba_rt_abi::coerce_project_argument(&value, param) {
                        Ok(value) => value,
                        Err(error) => {
                            // SAFETY: the enclosing call owns the live same-thread error state.
                            return unsafe {
                                calcvba_rt_abi::seat_fault(state, Fault::from_arith(error))
                            };
                        }
                    };
            }
            JIT_CALL_ARG_OMITTED => {
                // SAFETY: the current compiled-run boundary owns the live unique state handle.
                let status = unsafe { seed_omitted_argument(state, frame, param_index, param) };
                if status != ST_OK {
                    return status;
                }
            }
            // A literal or computed operand passed to a ByRef parameter is a private copy (no
            // caller place to alias), as for an explicit ByRef copy argument: `o.Bump (lk)` or
            // `o.Bump n:=5` to `Bump(n As Long)` coerces the value and leaves the caller alone.
            JIT_CALL_ARG_BYVAL_VARIANT
                if param_info.by_ref
                    && (is_jit_variant_carrier_ty(&param.ty)
                        || numeric_call_target(&param.ty).is_some()
                        || matches!(param.ty, CalcTy::Str | CalcTy::FixedStr(_))) =>
            {
                let Some(value) = default.or_else(|| call_arg_variant_value(run, arg)) else {
                    return ST_FAULT;
                };
                // SAFETY: the current compiled-run boundary owns the live unique state handle;
                // typed references and owned values remain live and nonaliasing for this call.
                frame.locals[param_index] =
                    match unsafe { coerce_call_arg_for_param(state, &param.ty, value) } {
                        Ok(value) => value,
                        Err(status) => return status,
                    };
            }
            JIT_CALL_ARG_BYREF_COPY if param_info.by_ref => {
                let Some(value) = default.or_else(|| call_arg_variant_value(run, arg)) else {
                    return ST_FAULT;
                };
                frame.locals[param_index] =
                    // SAFETY: the current compiled-run boundary owns the live unique state handle;
                    // typed references and owned values remain live and nonaliasing for this call.
                    match unsafe { coerce_call_arg_for_param(state, &param.ty, value) } {
                        Ok(value) => value,
                        Err(status) => return status,
                    };
            }
            JIT_CALL_ARG_BYREF_ALIAS if param_info.by_ref => {
                if arg.area < 0 || arg.index < 0 {
                    return ST_FAULT;
                }
                let frame_index = match arg.area as u32 {
                    AREA_GLOBAL => run
                        .frames
                        .get(caller_frame)
                        .map(|frame| frame.program_index),
                    AREA_LOCAL | AREA_TEMP => Some(caller_frame),
                    _ => return ST_FAULT,
                };
                let alias = SlotAlias {
                    frame: frame_index,
                    area: arg.area as u32,
                    index: arg.index as u32,
                };
                if slot_alias_ref(run, alias).is_none() {
                    return ST_FAULT;
                }
                if let Err(error) = require_alias_type(run, alias, param) {
                    // SAFETY: the enclosing call owns the live same-thread error state.
                    return unsafe { calcvba_rt_abi::seat_fault(state, Fault::from_arith(error)) };
                }
                // A typed variable bound to a ByRef Variant parameter is referred to by a
                // `VT_BYREF` cell, as VBA binds it; a Variant is the caller's own cell.
                match byref_variant_reference(run, alias, &param.ty) {
                    Some(reference) => frame.locals[param_index] = reference,
                    None => frame.aliases[param_index] = Some(root_alias(run, alias)),
                }
            }
            _ => return ST_FAULT,
        }
    }
    if let Some(rest) = rest
        && let Some((index, param)) = func.locals[..func.param_count]
            .iter()
            .enumerate()
            .find(|(_, local)| local.param.as_ref().is_some_and(|info| info.variadic))
    {
        if !param
            .param
            .as_ref()
            .is_some_and(|info| is_m4_4_supported_paramarray_param(&param.ty, info))
        {
            return ST_FAULT;
        }
        let array = if let [packed] = rest
            && packed.kind == JIT_CALL_ARG_PACKED
        {
            call_arg_variant_value(run, *packed)
                .filter(|array| array.safearray_bounds_len().is_some())
        } else {
            let mut waiting = rest.iter();
            SafeArray::array_literal_of(0, rest.len(), || {
                call_arg_variant_value(run, *waiting.next()?)
            })
            .ok()
            .flatten()
            .map(Variant::from_safearray)
        };
        let Some(array) = array else {
            return ST_FAULT;
        };
        let aliases: Vec<_> = rest
            .iter()
            .map(|arg| {
                (arg.kind == JIT_CALL_ARG_BYREF_ALIAS)
                    .then(|| current_frame_slot(run, arg.area as u32, arg.index as u32))
                    .flatten()
                    .and_then(|alias| resolve_slot_alias(run, alias))
            })
            .collect();
        frame.locals[index] = array;
        if aliases.iter().any(Option::is_some) {
            pending_param_array_aliases.push((index, aliases));
        }
    }
    // Trailing parameters the call left out (`o.Item` with no argument list, `CallByName`): an
    // `Optional` takes its declared default, coerced to the parameter type; without one a
    // Variant is Missing, as VBA passes it, and a typed optional keeps its frame zero.
    for param_index in hidden + args.len()..func.param_count {
        let Some(param) = func.locals.get(param_index) else {
            continue;
        };
        let Some(info) = param.param.as_ref() else {
            continue;
        };
        if !info.optional || info.variadic {
            continue;
        }
        if info.default.is_some() {
            // SAFETY: the current compiled-run boundary owns the live unique state handle.
            match unsafe { seed_omitted_param_default(state, frame, param_index, param) } {
                ST_OK => {}
                status => return status,
            }
        } else if matches!(param.ty, CalcTy::Variant) {
            frame.locals[param_index] = Variant::from_error_code(MISSING_ARG);
        }
    }
    ST_OK
}

/// Seed a positional omission into the callee's private argument cell.
/// SAFETY: `state` must be the live, uniquely borrowed, same-thread execution state handle.
pub(crate) unsafe fn seed_omitted_argument(
    state: *mut RawExecState,
    frame: &mut JitFrame,
    index: usize,
    param: &calcvba_ir::CalcLocal,
) -> i32 {
    let Some(info) = param
        .param
        .as_ref()
        // A late call may leave a required Variant argument empty.
        .filter(|info| (info.optional || param.ty == CalcTy::Variant) && !info.variadic)
    else {
        return ST_FAULT;
    };
    if info.has_default() {
        // SAFETY: forwarded from this function's contract.
        return unsafe { seed_omitted_param_default(state, frame, index, param) };
    }
    if !is_m4_4_call_scalar_ty(&param.ty) {
        return ST_FAULT;
    }
    // The private local already has its declared type's initial value.
    if param.ty == CalcTy::Variant {
        frame.locals[index] = Variant::from_error_code(MISSING_ARG);
    }
    ST_OK
}

/// Seed an omitted `Optional` parameter with its declared default, coerced to the parameter
/// type as an argument (and the binder's filled-in default) is: `Optional n As Long = 5` is
/// Long 5, and a Variant parameter keeps the constant's own type.
///
/// SAFETY CONTRACT: `state` must be null or the exact live, uniquely borrowed, same-thread handle
/// produced by `exec_state_as_raw`.
unsafe fn seed_omitted_param_default(
    state: *mut RawExecState,
    frame: &mut JitFrame,
    param_index: usize,
    param: &calcvba_ir::CalcLocal,
) -> i32 {
    let Some(default) = param.param.as_ref().and_then(|info| info.default.as_ref()) else {
        return ST_FAULT;
    };
    let value = calcvba_rt_abi::ox_const_variant(default);
    // SAFETY: forwarded from this function's contract.
    match unsafe { coerce_call_arg_for_param(state, &param.ty, value) } {
        Ok(value) => {
            frame.locals[param_index] = value;
            ST_OK
        }
        Err(status) => status,
    }
}

// SAFETY CONTRACT: `state` must be null or the exact live, uniquely borrowed,
// same-thread handle produced by `exec_state_as_raw`; any additional raw pointer
// and length arguments must identify the initialized, nonaliasing storage described
// by their typed parameters for the complete synchronous call.
pub(crate) unsafe fn unknown_proc_ref_arg_shape(
    state: *mut RawExecState,
    run: &JitRun,
    func: &CalcFunc,
    args: &[JitCallArgDesc],
) -> Result<UnknownProcRefArgShape, i32> {
    if args.len() != func.param_count {
        return Err(ST_FAULT);
    }
    if args.is_empty() {
        return Ok(UnknownProcRefArgShape::LongOnly);
    }

    let long_only = args.iter().copied().enumerate().all(|(index, arg)| {
        let Some(param) = func.locals.get(index) else {
            return false;
        };
        let Some(param_info) = param.param.as_ref() else {
            return false;
        };
        matches!(param.ty, CalcTy::Long)
            && !param_info.variadic
            && if param_info.by_ref {
                arg.kind == JIT_CALL_ARG_BYREF_ALIAS
            } else {
                call_arg_long_i32_value(run, arg).is_some()
            }
    });
    if long_only {
        return Ok(UnknownProcRefArgShape::LongOnly);
    }

    let mut string_byval_values = Vec::with_capacity(args.len());
    let string_byval_only = args.iter().copied().enumerate().all(|(index, arg)| {
        let Some(param) = func.locals.get(index) else {
            return false;
        };
        let Some(param_info) = param.param.as_ref() else {
            return false;
        };
        if !matches!(param.ty, CalcTy::Str)
            || param_info.by_ref
            || param_info.variadic
            || arg.kind != JIT_CALL_ARG_BYVAL_VARIANT
        {
            return false;
        }
        let Some(value) = call_arg_variant_value(run, arg) else {
            return false;
        };
        string_byval_values.push(value);
        true
    });
    if string_byval_only {
        for value in &string_byval_values {
            // SAFETY: the current compiled-run boundary owns the live unique state handle;
            // typed references and owned values remain live and nonaliasing for this call.
            unsafe { coerce_string_call_arg(state, value) }?;
        }
        Ok(UnknownProcRefArgShape::StringByValOnly)
    } else {
        let mut string_candidate_values = Vec::with_capacity(args.len());
        let string_candidate = args.iter().copied().enumerate().all(|(index, arg)| {
            let Some(param) = func.locals.get(index) else {
                return false;
            };
            let Some(param_info) = param.param.as_ref() else {
                return false;
            };
            if !matches!(param.ty, CalcTy::Str) || param_info.variadic {
                return false;
            }
            if param_info.by_ref {
                if arg.kind != JIT_CALL_ARG_BYREF_ALIAS || arg.area < 0 || arg.index < 0 {
                    return false;
                }
                slot_ref(run, arg.area as u32, arg.index as u32).is_some()
            } else {
                if arg.kind != JIT_CALL_ARG_BYVAL_VARIANT {
                    return false;
                }
                let Some(value) = call_arg_variant_value(run, arg) else {
                    return false;
                };
                string_candidate_values.push(value);
                true
            }
        });
        if string_candidate {
            for value in &string_candidate_values {
                // SAFETY: the current compiled-run boundary owns the live unique state handle;
                // typed references and owned values remain live and nonaliasing for this call.
                unsafe { coerce_string_call_arg(state, value) }?;
            }
            Ok(UnknownProcRefArgShape::StringCandidate)
        } else {
            Err(ST_FAULT)
        }
    }
}

pub(crate) fn variant_matches_unbox_target(value: &Variant, target: i32) -> bool {
    target == -1 || target == value.vtype() as i32
}

pub(crate) fn jit_is_nothing(value: &Variant) -> bool {
    match value.vtype() {
        VarType::Object => value
            .as_object_ref()
            .is_none_or(|object| object.is_nothing_placeholder()),
        VarType::Empty | VarType::Null => true,
        _ => value.as_i16() == Some(0) || value.as_i32() == Some(0),
    }
}

/// [`call_return_variant`] of a cell whose frame ends: a value that is returned as it is moves.
pub(crate) fn take_return_variant(ty: &CalcTy, cell: &mut Variant) -> Option<Variant> {
    let moves = match ty {
        CalcTy::Variant => true,
        CalcTy::Object(_) => cell.vtype() == VarType::Object,
        CalcTy::Record(_) => cell.vtype() == VarType::Record,
        CalcTy::Array(..) => cell.vtype() == VarType::ArrayVariant,
        _ => false,
    };
    if *ty == CalcTy::Str && cell.raw_vt() == VarType::String as u16 {
        // It stands for the copy that VBA makes.
        if !cell.raw_bstr_ptr().is_null() {
            calcvba_runtime::bstr::record_string_build();
        }
        return Some(std::mem::replace(cell, Variant::null_string()));
    }
    if moves && cell.byref_target().is_none() {
        return Some(std::mem::replace(cell, Variant::empty()));
    }
    call_return_variant(ty, cell)
}

pub(crate) fn call_return_variant(ty: &CalcTy, value: &Variant) -> Option<Variant> {
    match ty {
        CalcTy::Variant => Some(value.clone()),
        CalcTy::Long => value
            .as_i32()
            .or_else(|| value.as_i16().map(i32::from))
            .or_else(|| value.as_u8().map(i32::from))
            .map(Variant::from_i32),
        CalcTy::LongLong => value
            .as_i64()
            .or_else(|| value.as_i32().map(i64::from))
            .or_else(|| value.as_i16().map(i64::from))
            .or_else(|| value.as_u8().map(i64::from))
            .map(Variant::from_i64),
        CalcTy::Currency => value
            .as_currency_scaled_i64()
            .map(Variant::from_currency_scaled_i64),
        CalcTy::Single => value.as_f32().map(Variant::from_f32),
        CalcTy::Double => value.as_f64().map(Variant::from_f64),
        CalcTy::Date => value.as_date_f64().map(Variant::from_date_f64),
        CalcTy::Byte => value.as_u8().map(Variant::from_u8),
        CalcTy::Integer => value.as_i16().map(Variant::from_i16),
        CalcTy::Bool => value.as_bool().map(Variant::from_bool),
        CalcTy::Str | CalcTy::FixedStr(_) => value.as_bstr().map(Variant::from_string),
        CalcTy::Decimal => value.as_decimal96().map(Variant::from_decimal96),
        CalcTy::Object(_) if matches!(value.vtype(), VarType::Object) => Some(value.clone()),
        CalcTy::Record(_) if matches!(value.vtype(), VarType::Record) => Some(value.clone()),
        CalcTy::Array(_, _) if matches!(value.vtype(), VarType::ArrayVariant) => {
            Some(value.clone())
        }
        CalcTy::ProcRef => value.as_proc_ref().map(Variant::from_proc_ref),
        _ => None,
    }
}
