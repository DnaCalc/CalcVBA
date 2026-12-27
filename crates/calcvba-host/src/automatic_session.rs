//! Owning event entry and host document identity binding, shared by VM3 and JIT.
use super::*;
use calcvba_host_api::{self as api, Value};
use calcvba_runtime::ObjectRefExt;
fn number(error: Error) -> i32 {
    match error {
        Error::Runtime { number, .. } => number,
        Error::BudgetExceeded => -1,
        _ => 5,
    }
}
impl OwnedSession {
    /// Retrieve the first unacknowledged handler error, including idle delivery.
    /// Hosts own debugger/UI policy; the engine never displays an Excel dialog.
    pub fn take_event_error(&self) -> Option<Error> {
        self.cell
            .with_dependent(|_, s| s.automatic.unhandled.borrow_mut().take())
    }
    pub(crate) fn ensure_event_dispatcher(&self) {
        self.cell.with_dependent(|_, session| {
            *session.automatic.session.borrow_mut() = Rc::downgrade(&self.cell);
        });
    }
    /// Bind a host document's identity. The compiler selects all event handlers;
    /// the host supplies no event name, DISPID, callback or handler registration.
    pub fn attach_document(&self, module: &str, source: &api::HostObject) -> Result<(), Error> {
        self.ensure_event_dispatcher();
        self.cell
            .with_dependent(|_, session| session.attach_document(module, source))
    }
    /// Register the host for a UserForm that is not yet loaded. First use of
    /// its default instance subscribes the handlers and calls the host's Load.
    /// The host raises the lifecycle events and returns Boolean False from
    /// Unload when QueryClose vetoes it. Use attach_document for a loaded form.
    pub fn register_user_form(&self, module: &str, source: &api::HostObject) -> Result<(), Error> {
        self.ensure_event_dispatcher();
        self.cell
            .with_dependent(|_, session| session.bind_document(module, source, false))
    }

    /// Report a host-initiated close after any Terminate callback. This also
    /// releases a form with no Terminate procedure, even during a modal Show.
    /// The host stays registered for the next reference to the form.
    pub fn user_form_closed(&self, module: &str, source: &api::HostObject) -> Result<(), Error> {
        self.cell.with_dependent(|_, session| {
            let unit = session.module.reference_programs.len();
            let class = session
                .module
                .documents
                .iter()
                .find(|d| d.name.eq_ignore_ascii_case(module) && d.is_user_form())
                .ok_or_else(|| Error::UnknownProcedure(module.into()))?
                .class;
            let state = session.automatic.state.borrow().clone();
            let form = state
                .borrow()
                .forms
                .get(&(unit, class))
                .cloned()
                .ok_or(Error::ArgumentMismatch)?;
            let id = document_binding(class)?;
            let owner = state
                .borrow()
                .bindings
                .iter()
                .find(|(key, binding)| {
                    key.0 == unit && key.2 == id && matches_host(binding, source)
                })
                .and_then(|(_, binding)| binding.owner.as_deref().cloned());
            if let Some(owner) = owner {
                (form.retire)(&owner);
            }
            Ok(())
        })
    }

    /// Stop delivery from this host document. A later attachment may supply a
    /// replacement identity; detaching does not synthesize a host event.
    pub fn detach_document(&self, module: &str) -> Result<(), Error> {
        self.cell
            .with_dependent(|_, session| session.detach_document(module))
    }
    /// Deliver a host lifecycle notification after its document identities have
    /// been attached. The host owns event timing (including events raised while
    /// loading); the compiler alone selects the private handler and signature.
    /// Native connection-point delivery continues to use the automatic sink.
    pub fn deliver_document_event(
        &self,
        module: &str,
        interface: api::InterfaceId,
        dispatch_id: i32,
        arguments: &mut [Value],
        context: &mut api::TypedContext,
    ) -> Result<(), Error> {
        self.ensure_event_dispatcher();
        let deliveries = self.cell.with_dependent(|_, session| {
            let document = session
                .module
                .documents
                .iter()
                .find(|d| d.name.eq_ignore_ascii_case(module))
                .ok_or_else(|| Error::UnknownProcedure(module.into()))?;
            let unit = session.module.reference_programs.len();
            let documents = session.automatic.documents.borrow();
            let source = documents
                .get(&(unit, document.class))
                .ok_or(Error::ArgumentMismatch)?;
            let binding_id = document_binding(document.class)?;
            let state = session.automatic.state.borrow().clone();
            let state = state.borrow();
            let (key, binding) = state
                .bindings
                .iter()
                .find(|(key, binding)| {
                    key.0 == unit && key.2 == binding_id && matches_host(binding, source)
                })
                .ok_or(Error::ArgumentMismatch)?;
            let handlers = session.programs[unit]
                .event_routes
                .iter()
                .filter(|route| {
                    route.document_class == Some(document.class)
                        && route.native.as_ref().is_some_and(|native| {
                            native.dispatch_member_id == Some(dispatch_id)
                                && native
                                    .connection_point_iid
                                    .as_deref()
                                    .and_then(calcvba_runtime::Guid::parse)
                                    .is_some_and(|iid| {
                                        let mut bytes = [0; 16];
                                        bytes[..4].copy_from_slice(&iid.data1.to_le_bytes());
                                        bytes[4..6].copy_from_slice(&iid.data2.to_le_bytes());
                                        bytes[6..8].copy_from_slice(&iid.data3.to_le_bytes());
                                        bytes[8..].copy_from_slice(&iid.data4);
                                        bytes == interface
                                    })
                        })
                })
                .map(|route| route.handler)
                .collect::<Vec<_>>();
            Ok((
                session.automatic.clone(),
                *key,
                binding.generation,
                handlers,
            ))
        })?;
        let (events, key, generation, handlers) = deliveries;
        for handler in handlers {
            let result = api::with_native_call(context, || {
                events.deliver(key, generation, handler, arguments)
            });
            if let Some(failure) = api::take_unhandled_event_failure(context) {
                return Err(match failure {
                    api::UnhandledEventFailure::Runtime(fault) => Error::Runtime {
                        number: fault.number,
                        description: fault.description,
                        vba_source: fault.source.unwrap_or_default(),
                    },
                    api::UnhandledEventFailure::Compile(message) => Error::Compile(message),
                });
            }
            result.map_err(|number| {
                self.cell
                    .with_dependent(|_, session| session.typed_error(number))
            })?;
        }
        Ok(())
    }
}
fn matches_host(
    binding: &calcvba_rt_abi::automatic_events::AutomaticBinding,
    host: &api::HostObject,
) -> bool {
    binding
        .source
        .as_object_ref()
        .and_then(|object| api::HostObject::from_object_ref(&object))
        .is_some_and(|source| source.same_identity(host))
}

fn document_binding(class: usize) -> Result<i32, Error> {
    i32::MIN
        .checked_add(i32::try_from(class).map_err(|_| Error::ArgumentMismatch)?)
        .ok_or(Error::ArgumentMismatch)
}

impl Session<'_> {
    pub(crate) fn document_command_receiver(&self, class: usize) -> Result<Variant, Error> {
        let unit = self.module.reference_programs.len();
        let id = document_binding(class)?;
        let documents = self.automatic.documents.borrow();
        let source = documents
            .get(&(unit, class))
            .ok_or_else(|| self.typed_error(91))?;
        let state = self.automatic.state.borrow().clone();
        let state = state.borrow();
        state
            .bindings
            .iter()
            .find(|(key, binding)| key.0 == unit && key.2 == id && matches_host(binding, source))
            .and_then(|(_, binding)| binding.owner.as_deref().cloned())
            .map(Variant::from_object_ref)
            .ok_or_else(|| self.typed_error(91))
    }

    fn detach_document(&self, module: &str) -> Result<(), Error> {
        if self.typed_depth.get() != 0 || self.suspended.get() != 0 {
            return Err(Error::Reentry);
        }
        let _executing = self
            .executing
            .try_borrow_mut()
            .map_err(|_| Error::Reentry)?;
        let document = self
            .module
            .documents
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case(module))
            .ok_or_else(|| Error::UnknownProcedure(module.into()))?;
        let unit = self.module.reference_programs.len();
        let classes = match &self.executable {
            Executable::Interpreter(state) => state.borrow_mut().typed_class_context(),
            #[cfg(feature = "jit")]
            Executable::Jit(_, state) => state.borrow_mut().typed_class_context(),
        }
        .ok_or_else(|| Error::Compile("missing document class".into()))?;
        let _object_scope = self.object_owner.borrow().enter();
        // SAFETY: this same-thread session retains the canonical singleton map.
        let owner =
            unsafe { classes.predeclared(unit, document.class) }.and_then(|v| v.as_object_ref());
        let form = self
            .automatic
            .state
            .borrow()
            .borrow_mut()
            .forms
            .remove(&(unit, document.class));
        if let Some(form) = form {
            let id = document_binding(document.class)?;
            let owners = self
                .automatic
                .state
                .borrow()
                .borrow()
                .bindings
                .iter()
                .filter(|(key, _)| key.0 == unit && key.2 == id)
                .filter_map(|(_, binding)| binding.owner.as_deref().cloned())
                .collect::<Vec<_>>();
            for owner in owners {
                (form.retire)(&owner);
            }
        } else if let Some(owner) = owner {
            self.automatic.clear_owner(unit, &owner);
            owner.project_field_set(calcvba_bundle::HOST_DOCUMENT_FIELD, Variant::nothing());
        }
        self.automatic
            .documents
            .borrow_mut()
            .remove(&(unit, document.class));
        Ok(())
    }
    pub(crate) fn validate_reachable(&self, unit: usize, procedure: FuncId) -> Result<(), Error> {
        let mut pending = vec![(unit, procedure)];
        let mut visited = std::collections::HashSet::new();
        while let Some((unit, id)) = pending.pop() {
            if !visited.insert((unit, id)) {
                continue;
            }
            let entry = self
                .owning_typed
                .get(unit)
                .and_then(|entries| entries.get(id.0))
                .ok_or_else(|| Error::UnsupportedSignature("invalid owning callee".into()))?
                .as_ref()
                .map_err(|e| Error::UnsupportedSignature(e.clone()))?;
            #[cfg(feature = "jit")]
            if let Executable::Jit(image, _) = &self.executable {
                image.prepare_activation(unit, id).map_err(jit_error)?;
            }
            pending.extend(entry.layout().calls.keys().map(|id| (unit, *id)));
            pending.extend(entry.layout().extern_calls.values().filter_map(
                |call| match call.target {
                    LinkedTarget::Procedure { program, procedure } => Some((program, procedure)),
                    LinkedTarget::Builtin(_) => None,
                },
            ));
            for inst in self.programs[unit].funcs[id.0]
                .blocks
                .iter()
                .flat_map(|block| &block.instrs)
            {
                if let calcvba_ir::CalcInst::WithEventsSet { binding, .. } = inst {
                    pending.extend(
                        self.programs[unit]
                            .event_routes
                            .iter()
                            .filter(|route| route.binding == *binding)
                            .map(|route| (unit, FuncId(route.handler))),
                    );
                }
            }
        }
        Ok(())
    }
    pub(crate) fn new_internal_stack(
        &self,
        unit: usize,
        procedure: FuncId,
        args: &[api::ValueSlot<'_>],
    ) -> Result<typed_stack::TypedStack, Error> {
        let _object_scope = self.object_owner.borrow().enter();
        let typed = self
            .owning_typed
            .get(unit)
            .and_then(|entries| entries.get(procedure.0))
            .ok_or(Error::ArgumentMismatch)?
            .as_ref()
            .map_err(|e| Error::UnsupportedSignature(e.clone()))?;
        let root = self.module.reference_programs.len();
        let (stores, state_pointers, classes) = match &self.executable {
            Executable::Interpreter(state) => {
                let mut state = state.try_borrow_mut().map_err(|_| Error::Reentry)?;
                (
                    (0..=root)
                        .map(|unit| state.typed_globals_raw_at(unit))
                        .collect::<Vec<_>>(),
                    (state.typed_error_raw(), state.typed_library_raw()),
                    state.typed_class_context(),
                )
            }
            #[cfg(feature = "jit")]
            Executable::Jit(_, state) => {
                let mut state = state.try_borrow_mut().map_err(|_| Error::Reentry)?;
                (
                    (0..=root)
                        .map(|unit| state.typed_globals_raw_at(unit))
                        .collect::<Vec<_>>(),
                    (state.typed_error_raw(), state.typed_library_raw()),
                    state.typed_class_context(),
                )
            }
        };
        // SAFETY: this session retains the code, Err, canonical stores and class
        // context; all are accessed only under the owning same-thread lease.
        let activation = unsafe {
            calcvba_rt_abi::host_entry::activation::Activation::new_values(
                typed.shared_layout(),
                args,
                stores[unit].0,
                stores[unit].1,
                typed.entry_pc(),
            )
        }
        .map_err(|e| self.typed_error(e))?;
        // SAFETY: identical session execution lease; stack drops before the cell.
        Ok(unsafe {
            typed_stack::TypedStack::new(
                activation,
                unit,
                procedure,
                stores,
                state_pointers,
                classes,
                self.automatic.clone(),
            )
        })
    }
    pub(crate) fn call_event(
        &self,
        unit: usize,
        procedure: FuncId,
        owner: &calcvba_runtime::ObjectRef,
        args: &mut [Value],
        context: &mut api::TypedContext,
    ) -> Result<(), i32> {
        let owner_id = self.object_owner.borrow().id();
        // A typed stack cannot park.
        if calcvba_hal::wait::delivery().is_some()
            || self.handlers_on_run()
            || calcvba_runtime::events::has_project_executor(owner_id)
        {
            return self.call_event_on_run(unit, procedure, owner, args, context);
        }
        let _activation = self.enter_typed(context).map_err(number)?;
        self.validate_reachable(unit, procedure).map_err(number)?;
        let me = match self.owning_typed[unit][procedure.0]
            .as_ref()
            .map_err(|_| 5)?
            .layout()
            .parameters
            .first()
        {
            Some(api::ValueType::Variant) => {
                Value::Variant(Variant::from_object_ref(owner.clone()))
            }
            Some(api::ValueType::HostObject) => Value::RuntimeObject(owner.clone()),
            _ => return Err(13),
        };
        let mut inputs = vec![me.borrow_slot().ok_or(13)?];
        inputs.extend(
            args.iter()
                .map(|v| v.borrow_slot().ok_or(13))
                .collect::<Result<Vec<_>, _>>()?,
        );
        let mut stack = self
            .new_internal_stack(unit, procedure, &inputs)
            .map_err(number)?;
        drop(inputs);
        // The handler's ByRef parameters (after Me) are the event's own argument cells.
        let base = args.as_mut_ptr();
        let cells = std::iter::once(None)
            // SAFETY: args stays mutably borrowed, and untouched, until the stack drops.
            .chain((0..args.len()).map(|i| Some(unsafe { base.add(i) })))
            .collect::<Vec<_>>();
        // SAFETY: each cell is a live element of args, which outlives the stack.
        unsafe { stack.alias_host_cells(&cells) }.map_err(number)?;
        let result = self.execute_frame(&mut stack, context, u64::MAX);
        let status = result.map_err(|error| self.unhandled_event_error(error, context))?;
        if status != 0 {
            return Err(5);
        }
        Ok(())
    }
    /// A handler's unhandled error: kept for [`OwnedSession::take_event_error`] and published to
    /// the host's callback context; the source sees its number.
    fn unhandled_event_error(&self, error: Error, context: &mut api::TypedContext) -> i32 {
        if self.automatic.unhandled.borrow().is_none() {
            *self.automatic.unhandled.borrow_mut() = Some(error.clone());
        }
        let code = match &error {
            Error::Runtime { number, .. } => *number,
            Error::BudgetExceeded => -1,
            _ => 5,
        };
        if let Error::Compile(message) = error {
            api::publish_unhandled_event_failure(
                context,
                api::UnhandledEventFailure::Compile(message),
            );
            return code;
        }
        let (description, source) = match error {
            Error::Runtime {
                description,
                vba_source,
                ..
            } => (description, Some(vba_source)),
            error => (error.to_string(), None),
        };
        api::publish_unhandled_event_fault(
            context,
            api::TypedFault {
                number: code,
                description,
                source,
                help_file: None,
                help_context: None,
            },
        );
        code
    }
    /// Whether document handlers run on the session's run instead of typed stacks: under the
    /// debugger (in VM3 frames, where a handler stops at a breakpoint like any call), and in a
    /// project without typed entries (it uses `End`, or outside objects the host keeps off them).
    /// Also where a handler may run a procedure by its name, or call an object of another project,
    /// which may call back: only a run takes a call of its session from within.
    fn handlers_on_run(&self) -> bool {
        self.module.debuggable()
            || self.general_only.is_some()
            || self.runs_by_name
            || calcvba_runtime::stand_in::has_stand_ins()
    }
    /// [`Self::call_event`] on the session's run. With no call of this session running the
    /// handler is the run (a host edit's event); from a host call of a running procedure it runs
    /// nested on that run (the event a macro's write raised). The source's ByRef argument
    /// cells retain the handler's final values. `End` in a nested handler ends the macro's
    /// run; in a handler that is the run it resets the project, as `End` in a call does
    /// ([`Session::call_bound`]), and the source sees the event handled (Excel probe
    /// events8end, for a WithEvents handler).
    fn call_event_on_run(
        &self,
        unit: usize,
        procedure: FuncId,
        owner: &calcvba_runtime::ObjectRef,
        args: &mut [Value],
        context: &mut api::TypedContext,
    ) -> Result<(), i32> {
        let mut values = args
            .iter()
            .map(|arg| {
                Ok(match arg {
                    Value::Empty => Variant::empty(),
                    Value::Long(n) => Variant::from_i32(*n),
                    Value::Double(n) => Variant::from_f64(*n),
                    Value::Boolean(b) => Variant::from_bool(*b),
                    Value::Variant(v) => v.clone(),
                    Value::Object(None) => Variant::nothing(),
                    Value::Object(Some(object)) => Variant::from_object_ref(object.object_ref()),
                    Value::RuntimeObject(object) => Variant::from_object_ref(object.clone()),
                    Value::String(_) | Value::Record(_) | Value::Array(_) => return Err(13),
                })
            })
            .collect::<Result<Vec<_>, i32>>()?;
        let me = Variant::from_object_ref(owner.clone());
        let _codepage =
            calcvba_runtime::ansi::enter_codepage(effective_codepage(self.host, self.module));
        let _object_scope = self.object_owner.borrow().enter();
        let _policy = self.host.enter_policy();
        let owner_id = self.object_owner.borrow().id();
        let values_in = &mut values;
        // The handler's run is a native call of its own: an event the handler's own writes raise
        // finds this context (as the typed route's delivery gives it), and runs nested.
        let result = api::with_native_call(context, || {
            // This delivery's outcome, not that of an event raised before it.
            let _ = calcvba_hal::wait::take_paused();
            let me_nested = me.clone();
            match self.run_handler(unit, procedure, me, values_in) {
                Some(ended) => ended,
                None => match calcvba_runtime::events::call_project_handler_for(
                    owner_id,
                    unit,
                    procedure.0,
                    me_nested,
                    values_in,
                ) {
                    None => Err(Error::Reentry),
                    Some(Ok(())) => Ok(false),
                    Some(Err(fault)) => Err(Error::Runtime {
                        number: fault.number,
                        description: fault.description.to_string_lossy(),
                        vba_source: fault.source.to_string_lossy(),
                    }),
                },
            }
        });
        if calcvba_hal::wait::paused() {
            return Err(5);
        }
        for (arg, value) in args.iter_mut().zip(&values) {
            match arg {
                Value::Boolean(target) => *target = value.as_bool().unwrap_or(*target),
                Value::Variant(target) if target.as_i16().is_some() && value.as_i16().is_some() => {
                    *target = value.clone();
                }
                _ => {}
            }
        }
        match result {
            Ok(false) => Ok(()),
            Ok(true) => self
                .end_run()
                .map_err(|error| self.unhandled_event_error(error, context)),
            Err(error) => Err(self.unhandled_event_error(error, context)),
        }
    }
    /// The handler as the run, when no call of this session is running (`None` when one is):
    /// whether `End` ended it.
    fn run_handler(
        &self,
        unit: usize,
        procedure: FuncId,
        me: Variant,
        values: &mut [Variant],
    ) -> Option<Result<bool, Error>> {
        let resumes = self.waiting_handler.get()
            && calcvba_hal::wait::delivery() == Some(calcvba_hal::wait::Delivery::Resume);
        if self.suspended.get() != 0 && !resumes {
            return None;
        }
        let _executing = self.executing.try_borrow_mut().ok()?;
        // A handler runs inside the host call that raised its event.
        let _wait = calcvba_hal::wait::scope(false);
        match &self.executable {
            Executable::Interpreter(state) => {
                let mut vm = state.try_borrow_mut().ok()?;
                // One that may park takes the slices of its host.
                let slice = calcvba_hal::wait::delivery().and(calcvba_hal::wait::next_slice());
                vm.set_execution_budget(slice.unwrap_or(u64::MAX));
                // An earlier run the debugger or `End` ended is not this handler's.
                vm.debug_take_terminated();
                vm.take_ended();
                let result = vm
                    .invoke_handler_values(unit, procedure, me, values)
                    .map_err(vm_error);
                let waits = calcvba_hal::wait::paused();
                self.waiting.set(waits);
                self.waiting_handler.set(waits);
                self.suspended.set(u32::from(waits));
                if vm.debug_take_terminated() {
                    // The debugger's Reset: the debugging host resets the project.
                    return Some(Err(Error::Ended));
                }
                Some(result.map(|()| vm.take_ended()))
            }
            #[cfg(feature = "jit")]
            Executable::Jit(image, state) => {
                use calcvba_jit::waiting::Progress;
                let progress = match calcvba_hal::wait::take_delivery() {
                    Some(calcvba_hal::wait::Delivery::Resume) => {
                        if !calcvba_jit::waiting::available() {
                            return Some(Err(crate::cannot_go_on()));
                        }
                        Some(self.parked.take()?.resume())
                    }
                    Some(_) if calcvba_jit::waiting::available() => {
                        state.try_borrow_mut().ok()?.take_ended();
                        // SAFETY: as in `call_bound_waiting`.
                        unsafe {
                            image.invoke_member_waiting(
                                state,
                                unit,
                                procedure,
                                me,
                                values.to_vec(),
                                calcvba_hal::wait::next_slice(),
                            )
                        }
                    }
                    _ => {
                        let mut state = state.try_borrow_mut().ok()?;
                        state.take_ended();
                        let aliases = (0..values.len()).collect::<Vec<_>>();
                        let result = image.invoke_member_in_session(
                            &mut state, unit, procedure, me, values, &aliases, None,
                        );
                        return Some(jit_value(result).map(|_| state.take_ended()));
                    }
                };
                let waits = matches!(progress, Some(Progress::Parked(_)));
                self.waiting.set(waits);
                self.waiting_handler.set(waits);
                self.suspended.set(u32::from(waits));
                match progress {
                    None => Some(Err(crate::no_stack())),
                    Some(Progress::Parked(parked)) => {
                        *self.parked.borrow_mut() = Some(parked);
                        calcvba_hal::wait::pause();
                        Some(Err(Error::Reentry))
                    }
                    Some(Progress::Finished((result, written))) => {
                        for (value, written) in values.iter_mut().zip(written) {
                            *value = written;
                        }
                        let ended = state.try_borrow_mut().ok()?.take_ended();
                        Some(jit_value(result).map(|_| ended))
                    }
                }
            }
        }
    }
    pub(crate) fn attach_document(
        &self,
        module: &str,
        source: &api::HostObject,
    ) -> Result<(), Error> {
        self.bind_document(module, source, true)
    }

    pub(crate) fn bind_document(
        &self,
        module: &str,
        source: &api::HostObject,
        loaded: bool,
    ) -> Result<(), Error> {
        if self.typed_depth.get() != 0 || self.suspended.get() != 0 {
            return Err(Error::Reentry);
        }
        let _executing = self
            .executing
            .try_borrow_mut()
            .map_err(|_| Error::Reentry)?;
        let _object_scope = self.object_owner.borrow().enter();
        let document = self
            .module
            .documents
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case(module))
            .ok_or_else(|| Error::UnknownProcedure(module.into()))?;
        let unit = self.module.reference_programs.len();
        // The typed route checks each handler's whole call graph before anything runs; a handler
        // on the session's run runs any body.
        let in_frames = self.handlers_on_run();
        for route in self.programs[unit]
            .event_routes
            .iter()
            .filter(|route| route.document_class == Some(document.class) && !in_frames)
        {
            self.validate_reachable(unit, FuncId(route.handler))?;
        }
        let iid = self
            .module
            .program
            .com_interfaces
            .iter()
            .find_map(|i| match i {
                calcvba_ir::ComInterface::Com(m)
                    if m.name.eq_ignore_ascii_case(&document.host_type) =>
                {
                    m.iid.map(provider::interface_id)
                }
                _ => None,
            })
            .ok_or_else(|| {
                Error::UnsupportedSignature("document host type has no retained interface".into())
            })?;
        let source = source
            .resolve_interface(iid)
            .map_err(|_| Error::ArgumentMismatch)?;
        let class = document.class;
        let form = document.is_user_form();
        if !loaded && !form {
            return Err(Error::ArgumentMismatch);
        }
        let registered = self
            .automatic
            .documents
            .borrow()
            .get(&(unit, class))
            .cloned();
        if let Some(old) = &registered {
            if !old.same_identity(&source) {
                return Err(Error::ArgumentMismatch);
            }
            if !loaded || !form {
                return Ok(());
            }
        }
        let classes = match &self.executable {
            Executable::Interpreter(state) => state.borrow_mut().typed_class_context(),
            #[cfg(feature = "jit")]
            Executable::Jit(_, state) => state.borrow_mut().typed_class_context(),
        }
        .ok_or_else(|| Error::Compile("missing document class".into()))?;
        let forms = form.then(|| self.user_forms());
        if loaded {
            // SAFETY: the session leases the canonical maps and allocator.
            let owner =
                match unsafe { classes.predeclared(unit, class) }.and_then(|v| v.as_object_ref()) {
                    Some(_) if registered.is_some() => return Ok(()),
                    Some(owner) => owner,
                    // SAFETY: allocate the compiler's document class on the owner thread.
                    None => unsafe { classes.allocate(unit, class, false) }
                        .map_err(|n| self.typed_error(n))?,
                };
            // SAFETY: no singleton map borrow crosses subscription.
            unsafe {
                classes.set_predeclared(unit, class, Variant::from_object_ref(owner.clone()))
            }
            .map_err(|n| self.typed_error(n))?;
            self.subscribe_document(unit, class, &owner, &source, form)
                .map_err(|n| self.typed_error(n))?;
            if let Some(forms) = &forms {
                forms.loaded(&owner);
            }
        }
        if let Some(forms) = forms {
            let weak = self.automatic.session.borrow().clone();
            let host = source.clone();
            let collection = forms.clone();
            let bind: calcvba_rt_abi::automatic_events::BindForm =
                Rc::new(move |owner, default| {
                    let cell = weak.upgrade().ok_or(5)?;
                    cell.with_dependent(|_, session| {
                        let window = if default {
                            host.clone()
                        } else {
                            let copy = host.new_user_form()?.resolve_interface(iid)?;
                            let id = document_binding(class).map_err(number)?;
                            if copy.same_identity(&host)
                                || session
                                    .automatic
                                    .state
                                    .borrow()
                                    .borrow()
                                    .bindings
                                    .iter()
                                    .any(|(key, binding)| {
                                        key.0 == unit && key.2 == id && matches_host(binding, &copy)
                                    })
                            {
                                return Err(5);
                            }
                            copy
                        };
                        session.subscribe_document(unit, class, owner, &window, true)?;
                        collection.loaded(owner);
                        Ok(())
                    })
                });
            let defaults = classes.default_instances();
            let events = Rc::downgrade(&self.automatic);
            let retire = Rc::new(move |owner: &calcvba_runtime::ObjectRef| {
                let Some(events) = events.upgrade() else {
                    return;
                };
                if !defaults.is_alive() {
                    return;
                }
                // SAFETY: the originating session is live and this same-thread callback
                // runs outside all map borrows. A late Terminate cannot evict a replacement.
                let default = unsafe { defaults.clear_predeclared_if_same(unit, class, owner) };
                forms.unloaded(owner);
                events.release_form(unit, owner, default);
            });
            let terminate = self.programs[unit]
                .event_routes
                .iter()
                .find(|route| {
                    route.document_class == Some(class)
                        && route
                            .native
                            .as_ref()
                            .is_some_and(|native| native.name.eq_ignore_ascii_case("Terminate"))
                })
                .map(|route| route.handler);
            let registration = calcvba_rt_abi::automatic_events::FormRegistration {
                bind,
                retire,
                terminate,
            };
            self.automatic
                .state
                .borrow()
                .borrow_mut()
                .forms
                .insert((unit, class), Rc::new(registration));
        }
        self.automatic
            .documents
            .borrow_mut()
            .insert((unit, class), source);
        Ok(())
    }

    fn subscribe_document(
        &self,
        unit: usize,
        class: usize,
        owner: &calcvba_runtime::ObjectRef,
        host: &api::HostObject,
        form: bool,
    ) -> Result<(), i32> {
        let program = self.programs[unit];
        if form {
            // A fresh instance starts with declared field values even on the
            // dynamic route, where an absent field would otherwise read Empty.
            for field in &program.classes[class].fields {
                if owner.project_field_get(field.token).is_none() {
                    let value = calcvba_rt_abi::coerce_declared_value(&Variant::empty(), &field.ty)
                        .map_err(|e| e.code)?;
                    if value.vtype() != calcvba_runtime::VarType::Empty {
                        owner.project_field_set(field.token, value);
                    }
                }
            }
        }
        let source = Variant::from_object_ref(host.object_ref());
        owner.project_field_set(calcvba_bundle::HOST_DOCUMENT_FIELD, source.clone());
        self.automatic.set(
            unit,
            owner.clone(),
            document_binding(class).map_err(number)?,
            source,
            program,
            (!self.handlers_on_run()).then_some(&self.owning_typed[unit][..]),
        )
    }
    fn user_forms(&self) -> calcvba_lib::UserForms {
        let library = match &self.executable {
            Executable::Interpreter(state) => state.borrow_mut().typed_library_raw(),
            #[cfg(feature = "jit")]
            Executable::Jit(_, state) => state.borrow_mut().typed_library_raw(),
        };
        // SAFETY: attachment is exclusive and no reference to the library escapes.
        unsafe { (*library).user_forms() }
    }
}
