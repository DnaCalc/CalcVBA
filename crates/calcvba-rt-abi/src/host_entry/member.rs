//! One retained descriptor-planned member operation, shared by both backends.
use super::{
    ScalarType,
    activation::{RawActivation, read_slot, slot_identity, write_owned, write_slot},
    value::{from_variant, read_operand, to_variant},
};
use calcvba_host_api::{
    TypedContext, Value,
    object::planned_slots::{CallerSyncPhase, MemberArguments, invoke_planned_member},
};
use calcvba_ir::{CalcCallArg, CalcInst};
use calcvba_runtime::ObjectRefExt;

/// Document source instances retain the native host identity in a reserved
/// compiler field. Untyped host members and Is use that same identity.
pub(super) fn host_view(
    reference: &calcvba_runtime::ObjectRef,
) -> Option<calcvba_host_api::HostObject> {
    calcvba_host_api::HostObject::from_object_ref(reference).or_else(|| {
        let native = reference.project_field_get(calcvba_bundle::HOST_DOCUMENT_FIELD)?;
        calcvba_host_api::HostObject::from_object_ref(&native.as_object_ref()?)
    })
}

/// `Load` and `Unload` of a form the host shows (frm1): the form's host object, reached as
/// the object or as the document attached to its module, loads or unloads itself. `None`
/// when the call is not one of these or the object has no host form that answers it; the
/// library then raises its own error (361 for any other object).
pub fn host_form_lifecycle(
    id: calcvba_bundle::NativeImplId,
    argv: &[calcvba_runtime::Variant],
    context: &mut TypedContext,
) -> Option<Result<calcvba_runtime::Variant, calcvba_host_api::TypedFault>> {
    use calcvba_host_api::object::{DynamicMemberCall, DynamicMemberKind};
    let name = match id {
        calcvba_bundle::NativeImplId::Load => "Load",
        calcvba_bundle::NativeImplId::Unload => "Unload",
        _ => return None,
    };
    let host = host_view(&argv.first()?.as_object_ref()?)?;
    let call = DynamicMemberCall {
        name: Some(name.into()),
        kind: DynamicMemberKind::Method,
        arguments: Vec::new(),
    };
    match host.invoke_dynamic(&call, &mut [], context) {
        Err(fault) if fault.number == 438 => None,
        result => Some(result),
    }
}

/// # Safety
/// The caller retains the admitted frame and uniquely executing context.
pub(super) unsafe fn invoke_by_name(
    raw: *mut RawActivation,
    inst: &CalcInst,
    context: &mut TypedContext,
) -> Result<(), i32> {
    use calcvba_com::TypeLibMemberInvokeKind as K;
    use calcvba_eval::arith;
    let CalcInst::CallByName {
        dst,
        object,
        name,
        calltype,
        args,
    } = inst
    else {
        return Err(5);
    };
    // SAFETY: short operand reads through the original admitted layout.
    let layout = unsafe { &*(*raw).layout };
    let read = |operand| {
        // SAFETY: the retained call supplies the admitted operand and frame.
        unsafe { super::value::operand_value(raw, layout, operand) }
    };
    let receiver = read(object)?;
    let name = arith::as_string(&read(name)?);
    let kind = match arith::int(&read(calltype)?).map_err(|error| error.code)? {
        1 => K::Method,
        2 => K::PropertyGet,
        4 => K::PropertyPut,
        8 => K::PropertyPutRef,
        _ => return Err(438),
    };
    if receiver.vtype() == calcvba_runtime::VarType::Object {
        let reference = receiver.as_object_ref().ok_or(5)?;
        if reference.is_nothing_placeholder() {
            return Err(5);
        }
        if reference.native_collection_snapshot().is_some() && kind != K::Method {
            return Err(438);
        }
    }
    let call = CalcInst::ComCallLate {
        dst: *dst,
        recv: object.clone(),
        name,
        default_member: false,
        invoke_kind: kind,
        args: args.clone(),
    };
    // SAFETY: the constructed call uses the original instruction's admitted slots.
    unsafe { invoke_dynamic(raw, &call, context) }
}

/// # Safety
/// Identical leased frame/context contract to invoke. Only untyped receivers
/// reach this operation; a declared interface continues to use its static plan.
pub(super) unsafe fn invoke_dynamic(
    raw: *mut RawActivation,
    inst: &CalcInst,
    context: &mut TypedContext,
) -> Result<(), i32> {
    use calcvba_com::TypeLibMemberInvokeKind as K;
    use calcvba_host_api::object::{DynamicArgument, DynamicMemberCall, DynamicMemberKind};
    // SAFETY: immutable layout is retained by the activation's code lease.
    let layout = unsafe { &*(*raw).layout };
    let CalcInst::ComCallLate {
        dst,
        recv,
        name,
        default_member,
        invoke_kind,
        args,
    } = inst
    else {
        return Err(5);
    };
    // SAFETY: admitted original operand; creates an independent retained copy.
    let receiver = unsafe { super::value::operand_value(raw, layout, recv) }?;
    if receiver.vtype() != calcvba_runtime::VarType::Object {
        return Err(424);
    }
    let reference = receiver.as_object_ref().ok_or(91)?;
    // A typed host object's default value, read with no arguments (`v = x`, the Let of
    // an object): the compiler's planned default getter, as the coercions use.
    if *default_member
        && args.is_empty()
        && matches!(invoke_kind, K::PropertyGet)
        && reference.native_collection_snapshot().is_none()
        && let Some(object) = host_view(&reference)
        && object.header().iid != calcvba_host_api::object::IDISPATCH
    {
        let result = super::value::default_value_of(&object, layout, context)?;
        if let Some(dst) = dst {
            let index = layout.slot(*dst).map_err(|_| 5)?;
            let value = from_variant(layout.slots[index], result)?;
            // SAFETY: exact admitted destination receives one owning result.
            unsafe { write_owned(raw, index, layout.slots[index], value) }?;
        }
        return Ok(());
    }
    let mut values = Vec::with_capacity(args.len());
    let mut specifications = Vec::with_capacity(args.len());
    let mut targets = Vec::with_capacity(args.len());
    let mut identities = Vec::with_capacity(args.len());
    for (i, arg) in args.iter().enumerate() {
        let mut name = None;
        let mut target = None;
        if let CalcCallArg::Named { name: n, .. } = arg {
            name = Some(n.clone());
        }
        let value = match arg {
            CalcCallArg::Operand(op)
            | CalcCallArg::ByValOverride(op)
            | CalcCallArg::Named {
                value: op,
                by_ref: None,
                ..
            } => {
                // SAFETY: admitted actual operand retained through this call.
                unsafe { super::value::operand_value(raw, layout, op) }?
            }
            // A named argument over an l-value passes ByRef like a positional one.
            CalcCallArg::ByRef(place)
            | CalcCallArg::Named {
                by_ref: Some(place),
                ..
            } => {
                let index = layout.slot(*place).map_err(|_| 5)?;
                target = Some(index);
                // SAFETY: admitted lvalue and stable ancestor/global ownership.
                unsafe {
                    super::value::operand_value(raw, layout, &calcvba_ir::CalcOperand::Use(*place))
                }?
            }
            CalcCallArg::Omitted => calcvba_runtime::Variant::from_error_code(0x80020004u32 as i32),
            CalcCallArg::Const(v) => calcvba_runtime::Variant::from_i32(*v),
        };
        // SAFETY: exact admitted target and retained caller storage.
        let identity = target
            .map(|index| unsafe { slot_identity(raw, index) })
            .transpose()?;
        let alias = identity
            .and_then(|identity| identities.iter().position(|old| *old == Some(identity)))
            .unwrap_or(i);
        identities.push(identity);
        specifications.push(DynamicArgument {
            name,
            by_ref: target.is_some(),
            alias,
        });
        targets.push(target);
        values.push(value);
    }
    let call = DynamicMemberCall {
        name: (!default_member).then(|| name.clone()),
        kind: match invoke_kind {
            K::Method => DynamicMemberKind::Method,
            K::PropertyGet => DynamicMemberKind::Get,
            K::PropertyPut => DynamicMemberKind::Let,
            K::PropertyPutRef => DynamicMemberKind::Set,
        },
        arguments: specifications,
    };
    let result = if calcvba_lib::objects::is_object(&reference)
        && !calcvba_lib::objects::is_err(&reference)
    {
        // A VBA library object (UserForms, RegExp): its own members, as on the dynamic route.
        let kind = match invoke_kind {
            K::Method => calcvba_bundle::ProjectMemberKind::Method,
            K::PropertyGet => calcvba_bundle::ProjectMemberKind::PropertyGet,
            K::PropertyPut => calcvba_bundle::ProjectMemberKind::PropertyLet,
            K::PropertyPutRef => calcvba_bundle::ProjectMemberKind::PropertySet,
        };
        let names = vec![None; values.len()];
        calcvba_lib::objects::dispatch(
            &reference,
            call.name.as_deref().unwrap_or(""),
            kind,
            &values,
            &names,
        )
        .map_err(|error| calcvba_host_api::TypedFault {
            number: error.code,
            description: error.message.to_string_lossy(),
            source: None,
            help_file: None,
            help_context: None,
        })
    } else if reference.native_collection_snapshot().is_some() {
        super::collection::invoke(
            &reference,
            call.name.as_deref().unwrap_or("Item"),
            &values,
            &call.arguments,
        )
        .map_err(|number| calcvba_host_api::TypedFault {
            number,
            description: crate::default_error_message(number),
            source: None,
            help_file: None,
            help_context: None,
        })
    } else {
        host_view(&reference)
            .ok_or(438)?
            .invoke_dynamic(&call, &mut values, context)
    };
    // Copy back even on failure. Each actual caller retains its original type.
    for (i, target) in targets.into_iter().enumerate() {
        if call.arguments[i].alias != i {
            continue;
        }
        if let Some(index) = target {
            let value = from_variant(layout.slots[index], values[i].clone())?;
            // SAFETY: checked actual destination, preserving its declared carrier.
            unsafe { write_owned(raw, index, layout.slots[index], value) }?;
        }
    }
    let result = result.map_err(|fault| fault.publish(context))?;
    if let Some(dst) = dst {
        let index = layout.slot(*dst).map_err(|_| 5)?;
        let value = from_variant(layout.slots[index], result)?;
        // SAFETY: exact admitted destination receives one owning result.
        unsafe { write_owned(raw, index, layout.slots[index], value) }?;
    }
    Ok(())
}

/// # Safety
/// raw/inst follow value::evaluate's matching leased frame/code contract. context
/// is the uniquely running synchronous typed context, including host reentry.
pub(super) unsafe fn invoke(
    raw: *mut RawActivation,
    inst: &CalcInst,
    context: &mut TypedContext,
) -> Result<(), i32> {
    // SAFETY: the activation retains this immutable admitted layout.
    let layout = unsafe { &*(*raw).layout };
    let CalcInst::ComCallEarly {
        method,
        recv,
        args,
        dst,
        ..
    } = inst
    else {
        return Err(5);
    };
    let plan = layout.host_calls.get(method).ok_or(5)?;
    let descriptor = plan.native.as_ref().ok_or(5)?;
    // SAFETY: checked receiver carrier and retained scratch lifetime.
    let header = unsafe { read_operand(raw, layout, recv, ScalarType::HostObject) }?.as_object();
    if header.is_null() {
        return Err(91);
    }
    // SAFETY: the retained carrier has a canonical IUnknown prefix; only a
    // factory-vtable proof permits reading the larger host slot table.
    let receiver = match unsafe {
        calcvba_host_api::value::retain_bits(
            ScalarType::HostObject,
            super::ScalarBits::object(header),
        )
    }? {
        Value::Object(Some(receiver)) => receiver,
        Value::RuntimeObject(reference) => host_view(&reference).ok_or(13)?,
        _ => return Err(13),
    };
    let indices = calcvba_com::typed_slots::plan::visible_indices(descriptor);
    if receiver.header().slot_count == 0 && receiver.has_services() {
        let target = if receiver.header().iid == plan.iid {
            receiver
        } else {
            receiver
                .resolve_interface(plan.iid)
                .map_err(|number| if number == 429 { 429 } else { 438 })?
        };
        let has_named = args.iter().any(|a| matches!(a, CalcCallArg::Named { .. }));
        let mapped_indices = calcvba_com::typed_slots::plan::service_param_indices(
            descriptor,
            args.len(),
            has_named,
        );
        let mut values = Vec::with_capacity(args.len());
        let mut specifications = Vec::with_capacity(args.len());
        let mut targets = Vec::with_capacity(args.len());
        let mut identities = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            let mut name = None;
            let mut target_slot = None;
            if let CalcCallArg::Named { name: n, .. } = arg {
                name = Some(n.clone());
            }
            let native_index = if let Some(param_name) = name.as_deref() {
                indices.iter().copied().find(|&idx| {
                    descriptor
                        .parameter_names
                        .get(idx)
                        .is_some_and(|n| n.eq_ignore_ascii_case(param_name))
                })
            } else {
                mapped_indices
                    .as_ref()
                    .and_then(|m| m.get(i).copied())
                    .or_else(|| indices.get(i).copied())
            };
            let by_ref_param = native_index
                .is_some_and(|idx| calcvba_com::typed_slots::plan::is_by_ref(descriptor, idx));
            let value = match arg {
                CalcCallArg::Operand(op)
                | CalcCallArg::ByValOverride(op)
                | CalcCallArg::Named {
                    value: op,
                    by_ref: None,
                    ..
                } => {
                    // SAFETY: admitted actual operand retained through this call.
                    unsafe { super::value::operand_value(raw, layout, op) }?
                }
                CalcCallArg::ByRef(place)
                | CalcCallArg::Named {
                    by_ref: Some(place),
                    ..
                } => {
                    let index = layout.slot(*place).map_err(|_| 5)?;
                    if by_ref_param {
                        target_slot = Some(index);
                    }
                    // SAFETY: admitted lvalue and stable ancestor/global ownership.
                    unsafe {
                        super::value::operand_value(
                            raw,
                            layout,
                            &calcvba_ir::CalcOperand::Use(*place),
                        )
                    }?
                }
                CalcCallArg::Omitted => native_index
                    .and_then(|idx| calcvba_com::typed_slots::plan::default_value(descriptor, idx))
                    .unwrap_or_else(|| {
                        calcvba_runtime::Variant::from_error_code(0x8002_0004u32 as i32)
                    }),
                CalcCallArg::Const(v) => calcvba_runtime::Variant::from_i32(*v),
            };
            // SAFETY: exact admitted target and retained caller storage.
            let identity = target_slot
                .map(|index| unsafe { slot_identity(raw, index) })
                .transpose()?;
            let alias = identity
                .and_then(|identity| identities.iter().position(|old| *old == Some(identity)))
                .unwrap_or(i);
            identities.push(identity);
            specifications.push(calcvba_host_api::object::DynamicArgument {
                name,
                by_ref: target_slot.is_some(),
                alias,
            });
            targets.push(target_slot);
            let value_operand = match arg {
                CalcCallArg::Operand(operand)
                | CalcCallArg::ByValOverride(operand)
                | CalcCallArg::Named {
                    value: operand,
                    by_ref: None,
                    ..
                } => Some(operand),
                _ => None,
            };
            let value = if value_operand
                .is_some_and(|operand| layout.operand_type(operand) == Ok(ScalarType::Variant))
                && value.as_error_code() != Some(0x8002_0004u32 as i32)
                && let Some(carrier) = native_index.and_then(|index| {
                    calcvba_com::typed_slots::plan::carrier(descriptor.parameter_types[index])
                })
                && carrier != ScalarType::Variant
            {
                to_variant(from_variant(carrier, value)?)
            } else {
                value
            };
            values.push(value);
        }
        let call = calcvba_host_api::object::EarlyMemberCall {
            interface: plan.iid,
            member_id: descriptor.token,
            vtable_slot: descriptor.vtable_slot,
            name: &descriptor.name,
            kind: match descriptor.invoke_kind {
                calcvba_com::TypeLibMemberInvokeKind::Method => {
                    calcvba_host_api::object::DynamicMemberKind::Method
                }
                calcvba_com::TypeLibMemberInvokeKind::PropertyGet => {
                    calcvba_host_api::object::DynamicMemberKind::Get
                }
                calcvba_com::TypeLibMemberInvokeKind::PropertyPut => {
                    calcvba_host_api::object::DynamicMemberKind::Let
                }
                calcvba_com::TypeLibMemberInvokeKind::PropertyPutRef => {
                    calcvba_host_api::object::DynamicMemberKind::Set
                }
            },
            arguments: &specifications,
        };
        let result = target.invoke_early(&call, &mut values, context);
        let mut copyback_error = None;
        for (i, target_slot) in targets.into_iter().enumerate() {
            if call.arguments[i].alias != i {
                continue;
            }
            if let Some(index) = target_slot {
                match from_variant(layout.slots[index], values[i].clone()) {
                    Ok(value) => {
                        // SAFETY: checked actual destination, preserving its declared carrier.
                        let status = unsafe { write_owned(raw, index, layout.slots[index], value) };
                        if let Err(err) = status {
                            copyback_error.get_or_insert(err);
                        }
                    }
                    Err(err) => {
                        copyback_error.get_or_insert(err);
                    }
                }
            }
        }
        let mut result = result.map_err(|fault| fault.publish(context))?;
        if let Some(error) = copyback_error {
            return Err(error);
        }
        if let Some(expected_iid) = plan.result_iid
            && let Some(reference) = result.as_object_ref()
        {
            let object = host_view(&reference).ok_or(13)?;
            let view = object.resolve_interface(expected_iid)?;
            result = calcvba_runtime::Variant::from_object_ref(view.object_ref());
        }
        if let Some(dst) = dst {
            let index = layout.slot(*dst).map_err(|_| 5)?;
            let value = from_variant(layout.slots[index], result)?;
            // SAFETY: exact admitted destination receives one owning result.
            unsafe { write_owned(raw, index, layout.slots[index], value) }?;
        }
        return Ok(());
    }
    if calcvba_com::typed_slots::scalar_signature(descriptor).is_some()
        && args.len() <= calcvba_host_api::MAX_TYPED_ARGS
    {
        let mut slot_bits = [super::ScalarBits::ZERO; calcvba_host_api::MAX_TYPED_ARGS];
        for (i, (arg, ty)) in args.iter().zip(&plan.parameters).enumerate() {
            slot_bits[i] = match arg {
                CalcCallArg::Operand(op) => {
                    // SAFETY: admitted operand retained in scratch through the slot call.
                    unsafe { read_operand(raw, layout, op, ty.carrier()) }?
                }
                CalcCallArg::ByRef(place) => {
                    let index = layout.slot(*place).map_err(|_| 5)?;
                    // SAFETY: admitted slot index with exact checked carrier.
                    unsafe { read_slot(raw, index, ty.carrier()) }?
                }
                CalcCallArg::Const(value) => super::ScalarBits::long(*value),
                _ => return Err(13),
            };
        }
        // SAFETY: retained factory table and checked scalar signature.
        let value = unsafe {
            calcvba_host_api::object::value_slots::invoke_value_slot(
                receiver.argument().header(),
                plan.iid,
                plan.slot,
                &plan.parameters[..args.len()],
                plan.result,
                &slot_bits[..args.len()],
                context,
            )
        }?;
        if let Some(iid) = plan.result_iid
            && !value.has_interface(iid)
        {
            return Err(13);
        }
        if let Some(dst) = dst {
            let index = layout.slot(*dst).map_err(|_| 5)?;
            // SAFETY: one exact owned result transfers into the admitted destination.
            unsafe { write_owned(raw, index, layout.slots[index], value) }?;
        }
        return Ok(());
    }
    if args.len() > calcvba_host_api::MAX_TYPED_ARGS {
        return Err(438);
    }
    let mut values: [Value; calcvba_host_api::MAX_TYPED_ARGS] =
        std::array::from_fn(|_| Value::Empty);
    let mut aliases = std::array::from_fn::<_, { calcvba_host_api::MAX_TYPED_ARGS }, _>(|i| i);
    let mut targets = [None; calcvba_host_api::MAX_TYPED_ARGS];
    let mut identities = [None; calcvba_host_api::MAX_TYPED_ARGS];
    for (i, (arg, ty)) in args.iter().zip(&plan.parameters).enumerate() {
        if let CalcCallArg::Operand(operand) = arg
            && ty.carrier() == ScalarType::Variant
        {
            let actual = layout.operand_type(operand).map_err(|_| 5)?;
            if actual != ScalarType::Variant {
                // Box the actual carrier only at the declared VARIANT boundary.
                // A Range/object stays an object: passing a Variant parameter
                // must not evaluate its default member before the COM call.
                // SAFETY: the immutable layout proves the actual operand type;
                // the frame retains it through this owning input copy.
                let bits = unsafe { read_operand(raw, layout, operand, actual) }?;
                // SAFETY: exact actual carrier and its retained source owner.
                let value = unsafe { calcvba_host_api::value::retain_bits(actual, bits) }?;
                values[i] = Value::Variant(to_variant(value));
                continue;
            }
        }
        let bits = match arg {
            CalcCallArg::Operand(operand) => {
                // SAFETY: admitted actual operand and exact carrier.
                unsafe { read_operand(raw, layout, operand, ty.carrier()) }?
            }
            CalcCallArg::ByRef(place) => {
                let index = layout.slot(*place).map_err(|_| 5)?;
                if calcvba_com::typed_slots::plan::is_by_ref(descriptor, indices[i]) {
                    targets[i] = Some(index);
                    // SAFETY: admitted slot resolves only live ancestors/globals.
                    let identity = unsafe { slot_identity(raw, index) }?;
                    if let Some(previous) = identities[..i]
                        .iter()
                        .position(|old| *old == Some(identity))
                    {
                        aliases[i] = aliases[previous];
                    }
                    identities[i] = Some(identity);
                }
                // SAFETY: checked place and exact declared carrier.
                unsafe { read_slot(raw, index, ty.carrier()) }?
            }
            CalcCallArg::Const(value) => {
                let owned = from_variant(ty.carrier(), calcvba_runtime::Variant::from_i32(*value))?;
                values[i] = owned;
                continue;
            }
            CalcCallArg::Omitted => {
                let default = calcvba_com::typed_slots::plan::default_value(descriptor, indices[i])
                    .ok_or(450)?;
                values[i] = from_variant(ty.carrier(), default)?;
                continue;
            }
            _ => return Err(13),
        };
        // SAFETY: the retained frame owns each exact input through this clone.
        values[i] = unsafe { calcvba_host_api::value::retain_bits(ty.carrier(), bits) }?;
    }
    let mut synchronize = |phase, values: &mut [Value]| -> Result<(), i32> {
        for i in 0..args.len() {
            if aliases[i] != i {
                continue;
            }
            let ty = match descriptor.parameter_types[indices[i]] {
                calcvba_com::TypeLibParamType::ByRefLong => ScalarType::Long,
                calcvba_com::TypeLibParamType::ByRefDouble => ScalarType::Double,
                calcvba_com::TypeLibParamType::ByRefBoolean => ScalarType::Boolean,
                _ => continue,
            };
            let Some(target) = targets[i] else {
                continue;
            };
            match phase {
                CallerSyncPhase::WriteCaller => {
                    let slot = values[i].borrow_slot().ok_or(13)?;
                    if slot.ty() != ty {
                        return Err(13);
                    }
                    let bits = slot.bits();
                    // SAFETY: this exact primitive lvalue and its canonical owner
                    // stay leased; no frame reference crosses callback reentry.
                    unsafe { write_slot(raw, target, ty, &bits) }?;
                }
                CallerSyncPhase::ReadCaller => {
                    // SAFETY: callback finished; read the same exact primitive
                    // lvalue, including its ancestor/global alias authority.
                    let bits = unsafe { read_slot(raw, target, ty) }?;
                    // SAFETY: the retained source owns this exact primitive carrier.
                    values[i] = unsafe { calcvba_host_api::value::retain_bits(ty, bits) }?;
                }
            }
        }
        Ok(())
    };
    let mut arguments = MemberArguments::new(&mut values[..args.len()], &aliases[..args.len()])?
        .with_caller_sync(&mut synchronize);
    let result_type = plan.result_iid.map_or(plan.result, ScalarType::Interface);
    // SAFETY: factory receiver and retained plan plus typed argument owners span
    // this exact planned member callback; no frame/global reference crosses it.
    let result = unsafe {
        invoke_planned_member(
            receiver.argument().as_ptr(),
            plan.iid,
            plan.slot,
            result_type,
            &mut arguments,
            context,
        )
    };
    let mut copyback_error = None;
    for (i, target) in targets[..args.len()].iter().enumerate() {
        if aliases[i] != i {
            continue;
        }
        if let Some(index) = target {
            let value = arguments.get(i).ok_or(5)?;
            let bits = value.borrow_slot().ok_or(13)?.bits();
            // SAFETY: checked destination carrier and live owned callback cell.
            let written = unsafe { write_slot(raw, *index, plan.parameters[i].carrier(), &bits) };
            if let Err(error) = written {
                copyback_error.get_or_insert(error);
            }
        }
    }
    let result = result?;
    if let Some(error) = copyback_error {
        return Err(error);
    }
    if let Some(dst) = dst {
        let index = layout.slot(*dst).map_err(|_| 5)?;
        // SAFETY: one exact owned result transfers into the admitted destination.
        unsafe { write_owned(raw, index, layout.slots[index], result) }?;
    }
    Ok(())
}
