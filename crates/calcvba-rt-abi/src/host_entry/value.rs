//! Shared value kernels for the additional owning typed carriers. This module
//! executes no CFG or procedure call and never calls VM3. Value coercions may
//! invoke compiler-retained default getters with the active typed context.
use super::activation::{RawActivation, pin_value, read_slot, write_slot};
use super::{ScalarBits, ScalarLayout, ScalarType};
use calcvba_eval::arith;
use calcvba_host_api::{Value, value};
use calcvba_ir::{CalcConst, CalcInst, CalcOperand, CalcPlace};
use calcvba_runtime::{VarType, Variant};

pub fn to_variant(value: Value) -> Variant {
    match value {
        Value::Empty => Variant::empty(),
        Value::Long(v) => Variant::from_i32(v),
        Value::Double(v) => Variant::from_f64(v),
        Value::Boolean(v) => Variant::from_bool(v),
        Value::String(v) => Variant::from_string(v),
        Value::Variant(v) => v,
        Value::Object(Some(v)) => Variant::from_object_ref(v.object_ref()),
        Value::Object(None) => Variant::nothing(),
        Value::RuntimeObject(v) => Variant::from_object_ref(v),
        Value::Record(v) => Variant::from_vba_record(v),
        Value::Array(Some(v)) => Variant::from_safearray(v),
        Value::Array(None) => Variant::unallocated_array(12),
    }
}
pub fn from_variant(ty: ScalarType, value: Variant) -> Result<Value, i32> {
    use calcvba_bundle::NumericCoerceTarget as N;
    Ok(match ty {
        ScalarType::Variant => Value::Variant(value),
        ScalarType::Record => Value::Record(value.as_vba_record().ok_or(13)?),
        ScalarType::Array => {
            if value.vtype() != VarType::ArrayVariant {
                return Err(13);
            }
            Value::Array(value.as_safearray())
        }
        ScalarType::Long => Value::Long(
            arith::coerce_numeric(&value, N::Long)
                .map_err(|e| e.code)?
                .as_i32()
                .ok_or(13)?,
        ),
        ScalarType::Double => Value::Double(
            arith::coerce_numeric(&value, N::Double)
                .map_err(|e| e.code)?
                .as_f64()
                .ok_or(13)?,
        ),
        ScalarType::Boolean => Value::Boolean(
            arith::coerce_numeric(&value, N::Boolean)
                .map_err(|e| e.code)?
                .as_bool()
                .ok_or(13)?,
        ),
        ScalarType::String => Value::String(
            arith::coerce_string(&value)
                .map_err(|e| e.code)?
                .as_bstr()
                .ok_or(13)?,
        ),
        ScalarType::HostObject => {
            if value.vtype() != VarType::Object {
                return Err(13);
            }
            match value.as_object_ref() {
                None => Value::Object(None),
                Some(object) => match calcvba_host_api::HostObject::from_object_ref(&object) {
                    Some(host) => Value::Object(Some(host)),
                    None => Value::RuntimeObject(object),
                },
            }
        }
        _ => return Err(13),
    })
}

/// # Safety
/// raw/layout are the matching retained physical frame and immutable admission
/// facts. No reference into canonical storage survives this read.
pub(super) unsafe fn read_operand(
    raw: *mut RawActivation,
    layout: &ScalarLayout,
    operand: &CalcOperand,
    to: ScalarType,
) -> Result<ScalarBits, i32> {
    let from = layout.operand_type(operand).map_err(|_| 5)?;
    let bits = match operand {
        CalcOperand::Use(place) => {
            // SAFETY: checked slot and exact carrier.
            unsafe { read_slot(raw, layout.slot(*place).map_err(|_| 5)?, from) }?
        }
        CalcOperand::Const(CalcConst::Str(text)) => {
            // SAFETY: transfer one owned BSTR into this frame's scratch.
            unsafe { pin_value(raw, Value::String(text.as_str().into())) }?
        }
        CalcOperand::Const(CalcConst::NullStr) => {
            // SAFETY: a null BSTR owns nothing; scratch keeps the carrier shape.
            unsafe { pin_value(raw, Value::String(calcvba_runtime::bstr::BStr::null())) }?
        }
        CalcOperand::Const(CalcConst::Empty) => {
            // SAFETY: transfer one canonical Variant into stable scratch storage.
            unsafe { pin_value(raw, Value::Variant(Variant::empty())) }?
        }
        CalcOperand::Const(CalcConst::Null) => {
            // SAFETY: transfer one canonical Variant into stable scratch storage.
            unsafe { pin_value(raw, Value::Variant(Variant::null())) }?
        }
        _ => layout.read(&[], operand, from),
    };
    if from == to {
        return Ok(bits);
    }
    if from == ScalarType::Long && to == ScalarType::Double {
        return Ok(ScalarBits::double(f64::from(bits.as_long())));
    }
    // SAFETY: read above retains the exact operand through this conversion.
    let owned = unsafe { value::retain_bits(from, bits) }?;
    let result = from_variant(to, to_variant(owned))?;
    // SAFETY: scratch retains any newly created BSTR/Variant/object carrier.
    unsafe { pin_value(raw, result) }
}
pub(super) unsafe fn operand_value(
    raw: *mut RawActivation,
    layout: &ScalarLayout,
    operand: &CalcOperand,
) -> Result<Variant, i32> {
    match operand {
        CalcOperand::Const(CalcConst::Str(text)) => return Ok(Variant::from_string(text.as_str())),
        CalcOperand::Const(CalcConst::NullStr) => {
            return Ok(Variant::null_string());
        }
        CalcOperand::Const(CalcConst::Empty) => return Ok(Variant::empty()),
        CalcOperand::Const(CalcConst::Null) => return Ok(Variant::null()),
        _ => {}
    }
    let ty = layout.operand_type(operand).map_err(|_| 5)?;
    // SAFETY: inherited retained frame/layout contract.
    let bits = unsafe { read_operand(raw, layout, operand, ty) }?;
    if ty == ScalarType::Array
        && bits.as_object().is_null()
        && let CalcOperand::Use(place) = operand
    {
        let vt = *layout
            .array_slots
            .get(&layout.slot(*place).map_err(|_| 5)?)
            .ok_or(5)?;
        return Ok(Variant::unallocated_array(vt));
    }
    // SAFETY: this exact input remains owned until the completed instruction.
    Ok(to_variant(unsafe { value::retain_bits(ty, bits) }?))
}

/// The most operands [`evaluate_plain_real`] takes.
pub const PLAIN_REAL_OPERANDS: usize = 4 * calcvba_bundle::REAL_DEPTH;

/// Whether `inst` is a typed floating expression whose operands and result are Long, Double or
/// Boolean slots, so that [`evaluate_plain_real`] runs it without a frame or a value of its own.
pub fn is_plain_real(inst: &CalcInst, layout: &ScalarLayout) -> bool {
    use calcvba_bundle::{NumericCoerceTarget as To, RealStep};
    let CalcInst::Real {
        dst,
        to,
        steps,
        operands,
        ..
    } = inst
    else {
        return false;
    };
    let slot = layout.slot(*dst).ok().map(|i| layout.slots[i]);
    matches!(
        (to, slot),
        (To::Double, Some(ScalarType::Double))
            | (To::Long, Some(ScalarType::Long))
            | (To::Boolean, Some(ScalarType::Boolean))
    ) && operands.len() <= PLAIN_REAL_OPERANDS
        && calcvba_eval::real::loads(steps)
            .zip(operands)
            .all(|(step, operand)| {
                matches!(
                    (step, layout.operand_type(operand)),
                    (
                        RealStep::LoadDouble,
                        Ok(ScalarType::Double | ScalarType::Long)
                    ) | (
                        RealStep::LoadLong | RealStep::LoadLongLong,
                        Ok(ScalarType::Long | ScalarType::Boolean)
                    )
                )
            })
}

/// Evaluate a [`is_plain_real`] instruction over its operands: a Double's bits for `LoadDouble`,
/// otherwise a sign-extended integer. A stored result may still have an error to raise.
pub fn evaluate_plain_real(
    inst: &CalcInst,
    operands: &[u64],
) -> Result<calcvba_eval::real::Stored, i32> {
    let CalcInst::Real {
        to, quiet, steps, ..
    } = inst
    else {
        return Err(5);
    };
    calcvba_eval::real::evaluate(steps, operands, *to, *quiet).map_err(|e| e.code)
}

/// [`evaluate_plain_real`] for compiled code: writes the result to `out`, if there is one, and
/// answers the error number or 0. An error that waits for a
/// [`RaiseNumber`](CalcInst::RaiseNumber) goes into the second word of `out` instead.
///
/// # Safety
/// `inst` is a retained [`is_plain_real`] instruction, `operands` has a value for each of its
/// operands and `out` is writable, for two words if the instruction keeps its error number.
pub unsafe extern "C" fn plain_real(
    inst: *const CalcInst,
    operands: *const u64,
    out: *mut u64,
) -> i32 {
    // SAFETY: the caller's contract.
    unsafe {
        let CalcInst::Real {
            operands: list,
            failed,
            ..
        } = &*inst
        else {
            return 5;
        };
        let operands = std::slice::from_raw_parts(operands, list.len());
        match evaluate_plain_real(&*inst, operands) {
            Ok(stored) => {
                *out = stored.raw;
                let number = stored.error.unwrap_or(0);
                if failed.is_some() {
                    *out.add(1) = number as u64;
                    0
                } else {
                    number
                }
            }
            Err(code) => code,
        }
    }
}

pub fn needs_helper(inst: &CalcInst, layout: &ScalarLayout) -> bool {
    if super::iteration::is_iteration(inst) || super::aggregate::is_aggregate(inst) {
        return true;
    }
    let extended = |op: &CalcOperand| {
        matches!(
            layout.operand_type(op),
            Ok(ScalarType::String
                | ScalarType::Byte
                | ScalarType::Integer
                | ScalarType::LongLong
                | ScalarType::Single
                | ScalarType::Currency
                | ScalarType::Date
                | ScalarType::Variant
                | ScalarType::HostObject
                | ScalarType::Record
                | ScalarType::Array)
        )
    };
    match inst {
        CalcInst::ComCallLate { .. } => !super::stack_instruction(inst, layout),
        CalcInst::CallByName { .. } => true,
        CalcInst::ValidateAssignment { .. } => true,
        CalcInst::Not { dst, src } => !layout.operand_type(src).is_ok_and(|from| {
            matches!(from, ScalarType::Long | ScalarType::Boolean)
                && layout.slot(*dst).is_ok_and(|i| layout.slots[i] == from)
        }),
        CalcInst::CallNative {
            callee:
                calcvba_ir::CalcNativeCallee::Builtin(
                    calcvba_bundle::NativeImplId::IsMissing | calcvba_bundle::NativeImplId::IsArray,
                ),
            ..
        } => true,
        CalcInst::ComCallEarly { method, .. } => layout
            .host_calls
            .get(method)
            .is_some_and(|p| p.native.is_some()),
        CalcInst::Real { .. } => !is_plain_real(inst, layout),
        CalcInst::Box { .. }
        | CalcInst::CompareObjectIs { .. }
        | CalcInst::TypeOfIs { .. }
        | CalcInst::Unbox { .. }
        | CalcInst::Concat { .. }
        | CalcInst::VariantChanged { .. } => true,
        CalcInst::Coerce { dst, src, target } => layout.operand_type(src).is_ok_and(|from| {
            layout.slot(*dst).is_ok_and(|i| {
                matches!(target, calcvba_ir::CalcCoerceTarget::FixedStr(_))
                    || (layout.slots[i] == ScalarType::Variant
                        && matches!(target, calcvba_ir::CalcCoerceTarget::Numeric(_)))
                    || (from != layout.slots[i]
                        && !(from == ScalarType::Long && layout.slots[i] == ScalarType::Double))
            })
        }),
        CalcInst::Assign { dst, value } => layout.operand_type(value).is_ok_and(|from| {
            from != ScalarType::Variant
                && layout
                    .slot(*dst)
                    .is_ok_and(|i| layout.slots[i] == ScalarType::Variant)
        }),
        CalcInst::Arith { dst, lhs, rhs, .. }
        | CalcInst::Compare { dst, lhs, rhs, .. }
        | CalcInst::Logical { dst, lhs, rhs, .. }
        | CalcInst::Div { dst, lhs, rhs } => {
            extended(lhs)
                || extended(rhs)
                || layout
                    .slot(*dst)
                    .is_ok_and(|i| layout.slots[i] == ScalarType::Variant)
        }
        CalcInst::Truthy { src, .. } => extended(src),
        CalcInst::Neg { dst, src, .. } => {
            extended(src)
                || layout.slot(*dst).is_ok_and(|i| {
                    layout.slots[i] == ScalarType::Variant
                        || layout.operand_type(src).is_ok_and(|from| {
                            from != layout.slots[i]
                                && !(from == ScalarType::Long
                                    && layout.slots[i] == ScalarType::Double)
                        })
                })
        }
        _ => false,
    }
}

/// # Safety
/// raw is this instruction's leased, uniquely executing physical frame. inst
/// points into its retained original OxFunc, whose complete admission was checked.
/// context is the aligned, uniquely executing TypedContext for this activation;
/// no competing reference may be used while a default callback runs.
/// This helper handles selected value operations only, with no execution loop.
pub unsafe extern "C" fn evaluate(
    raw: *mut RawActivation,
    inst: *const CalcInst,
    context: *mut super::TypedContext,
) -> i32 {
    let status = crate::with_status(|| {
        // SAFETY: the generated entry retains both immutable descriptors.
        let layout = unsafe { &*(*raw).layout };
        // SAFETY: caller retains the original instruction allocation.
        let inst = unsafe { &*inst };
        if super::iteration::is_iteration(inst) {
            // SAFETY: admitted original instruction, retained frame and unique context.
            return unsafe { super::iteration::evaluate(raw, inst, &mut *context) }
                .map_or_else(|e| e, |()| 0);
        }
        if super::aggregate::is_aggregate(inst) {
            // SAFETY: original admitted instruction, leased physical frame, and unique context.
            return unsafe { super::aggregate::evaluate(raw, inst, &mut *context) }
                .map_or_else(|e| e, |()| 0);
        }
        if let CalcInst::ComCallEarly { .. } = inst {
            // SAFETY: same leased frame/original instruction and unique context.
            return unsafe { super::member::invoke(raw, inst, &mut *context) }
                .map_or_else(|e| e, |()| 0);
        }
        if let CalcInst::ComCallLate { .. } = inst {
            // SAFETY: same admitted frame and original dynamic call descriptor.
            return unsafe { super::member::invoke_dynamic(raw, inst, &mut *context) }
                .map_or_else(|e| e, |()| 0);
        }
        if let CalcInst::CallByName { .. } = inst {
            // SAFETY: same admitted frame and uniquely executing context as a named call.
            return unsafe { super::member::invoke_by_name(raw, inst, &mut *context) }
                .map_or_else(|e| e, |()| 0);
        }
        // SAFETY: short operand reads retain their carriers in stable scratch.
        let read = |op: &CalcOperand| unsafe { operand_value(raw, layout, op) };
        // SAFETY: the backend retains exclusive synchronous execution authority
        // over this context. No frame/global borrow spans a default callback.
        let read_value =
            |op: &CalcOperand| resolve_default(read(op)?, layout, unsafe { &mut *context });
        if let CalcInst::ValidateAssignment {
            src,
            target_type_name,
            target_kind,
            intent,
            ..
        } = inst
        {
            if *target_kind == calcvba_bundle::AssignmentTargetKind::Scalar
                && *intent != calcvba_bundle::AssignmentIntent::Set
                && layout.operand_type(src) == Ok(ScalarType::Record)
            {
                return 0;
            }
            return (|| -> Result<(), i32> {
                let value = read(src)?;
                if value.vtype() != VarType::Object {
                    return Err(424);
                }
                if let Some(required) = layout.assignment_classes.get(target_type_name)
                    && let Some(object) = value.as_object_ref()
                    && !super::class_matches(&object, required)
                {
                    return Err(13);
                }
                if let Some(iid) = layout
                    .assignment_iids
                    .get(target_type_name)
                    .copied()
                    .flatten()
                    && let Some(reference) = value.as_object_ref()
                {
                    let object = super::member::host_view(&reference).ok_or(13)?;
                    object.resolve_interface(iid)?;
                }
                Ok(())
            })()
            .map_or_else(|e| e, |()| 0);
        }
        // The error of a result that is stored first.
        let mut stored_error = None;
        let result = (|| -> Result<(CalcPlace, Value), i32> {
            let (dst, result) = match inst {
                CalcInst::Assign { dst, value } => (*dst, read(value)?),
                CalcInst::CallNative {
                    dst: Some(dst),
                    callee:
                        calcvba_ir::CalcNativeCallee::Builtin(
                            native @ (calcvba_bundle::NativeImplId::IsMissing
                            | calcvba_bundle::NativeImplId::IsArray),
                        ),
                    args,
                } => {
                    let operand = match &args[0] {
                        calcvba_ir::CalcCallArg::Operand(op) => op.clone(),
                        calcvba_ir::CalcCallArg::ByRef(p) => CalcOperand::Use(*p),
                        _ => return Err(5),
                    };
                    let value = read(&operand)?;
                    (
                        *dst,
                        Variant::from_bool(if *native == calcvba_bundle::NativeImplId::IsArray {
                            value.vtype() == VarType::ArrayVariant
                        } else {
                            value.vtype() == VarType::Error
                                && value.as_error_code() == Some(0x8002_0004u32 as i32)
                        }),
                    )
                }
                CalcInst::Box { dst, src, from: ty } => {
                    let value = read(src)?;
                    let value = if *ty == calcvba_ir::CalcTy::Integer {
                        arith::coerce_numeric(&value, calcvba_bundle::NumericCoerceTarget::Integer)
                            .map_err(|e| e.code)?
                    } else {
                        value
                    };
                    (*dst, value)
                }
                CalcInst::CompareObjectIs { dst, lhs, rhs } => {
                    // Is never resolves an object's default member. Check both
                    // tags before reading identity; non-object Variants raise 424.
                    let left = read(lhs)?;
                    let right = read(rhs)?;
                    if left.vtype() != VarType::Object || right.vtype() != VarType::Object {
                        return Err(424);
                    }
                    let same = match (left.as_object_ref(), right.as_object_ref()) {
                        (None, None) => true,
                        (Some(left), Some(right)) => {
                            match (
                                super::member::host_view(&left),
                                super::member::host_view(&right),
                            ) {
                                (Some(left), Some(right)) => left.same_identity(&right),
                                // Runtime-owned and foreign runtime IUnknown
                                // carriers compare their retained pointer. Native
                                // COM interfaces enter through prepared tables,
                                // which retain canonical QI identity above.
                                (None, None) => left.raw_iunknown() == right.raw_iunknown(),
                                _ => false,
                            }
                        }
                        _ => false,
                    };
                    (*dst, Variant::from_bool(same))
                }
                CalcInst::TypeOfIs {
                    dst,
                    object,
                    type_name,
                } => {
                    let value = read(object)?;
                    let matched = if value.vtype() != VarType::Object {
                        false
                    } else if let Some(reference) = value.as_object_ref() {
                        let bare = type_name.rsplit('.').next().unwrap_or(type_name);
                        if bare.eq_ignore_ascii_case("Object") {
                            true
                        } else if type_name.eq_ignore_ascii_case("VBA.Collection")
                            || type_name.eq_ignore_ascii_case("Collection")
                        {
                            calcvba_runtime::ObjectRefExt::route_key(&reference)
                                == crate::VBA_COLLECTION_ROUTE_KEY
                        } else if let Some(required) = layout.assignment_classes.get(type_name) {
                            super::class_matches(&reference, required)
                        } else if let Some(iid) =
                            layout.assignment_iids.get(type_name).copied().flatten()
                        {
                            match super::member::host_view(&reference) {
                                Some(host) => {
                                    crate::object_types::matches_host_interface(&host, iid)?
                                }
                                None => false,
                            }
                        } else {
                            false
                        }
                    } else {
                        return Err(91);
                    };
                    (*dst, Variant::from_bool(matched))
                }
                CalcInst::Unbox {
                    dst, src, checked, ..
                } => {
                    let result = read(src)?;
                    let ty = layout.slots[layout.slot(*dst).map_err(|_| 5)?];
                    if *checked && !matches_type(&result, ty) {
                        return Err(13);
                    }
                    (*dst, result)
                }
                CalcInst::Coerce { dst, src, target } => {
                    let src = if matches!(target, calcvba_ir::CalcCoerceTarget::ImplicitVariant) {
                        read(src)?
                    } else {
                        read_value(src)?
                    };
                    let result = match target {
                        calcvba_ir::CalcCoerceTarget::Numeric(target) => {
                            arith::coerce_numeric(&src, *target)
                        }
                        calcvba_ir::CalcCoerceTarget::Str => arith::coerce_string(&src),
                        calcvba_ir::CalcCoerceTarget::FixedStr(width) => {
                            arith::coerce_fixed_string(&src, *width as usize)
                        }
                        calcvba_ir::CalcCoerceTarget::ImplicitVariant => Ok(src),
                    }
                    .map_err(|e| e.code)?;
                    (*dst, result)
                }
                CalcInst::Arith {
                    dst,
                    lhs,
                    rhs,
                    op,
                    mode,
                } => {
                    let lhs = read_value(lhs)?;
                    let rhs = read_value(rhs)?;
                    let result = match op {
                        calcvba_ir::ArithOp::Add => arith::add(&lhs, &rhs, *mode),
                        calcvba_ir::ArithOp::Sub => arith::sub(&lhs, &rhs, *mode),
                        calcvba_ir::ArithOp::Mul => arith::mul(&lhs, &rhs, *mode),
                        _ => return Err(5),
                    }
                    .map_err(|e| e.code)?;
                    (*dst, result)
                }
                CalcInst::Concat { dst, lhs, rhs } => (
                    *dst,
                    arith::concat(&read_value(lhs)?, &read_value(rhs)?).map_err(|e| e.code)?,
                ),
                CalcInst::Div { dst, lhs, rhs } => (
                    *dst,
                    arith::div(&read_value(lhs)?, &read_value(rhs)?).map_err(|e| e.code)?,
                ),
                CalcInst::Not { dst, src } => {
                    (*dst, arith::not(&read_value(src)?).map_err(|e| e.code)?)
                }
                CalcInst::Logical { dst, lhs, rhs, op } => {
                    let lhs = read_value(lhs)?;
                    let rhs = read_value(rhs)?;
                    let result = match op {
                        calcvba_ir::LogicalOp::And => arith::and(&lhs, &rhs),
                        calcvba_ir::LogicalOp::Or => arith::or(&lhs, &rhs),
                        calcvba_ir::LogicalOp::Xor => arith::xor(&lhs, &rhs),
                        calcvba_ir::LogicalOp::Eqv => arith::eqv(&lhs, &rhs),
                        calcvba_ir::LogicalOp::Imp => arith::imp(&lhs, &rhs),
                    }
                    .map_err(|e| e.code)?;
                    (*dst, result)
                }
                CalcInst::Real {
                    dst,
                    to,
                    quiet,
                    steps,
                    operands,
                    ..
                } => {
                    let mut raw = Vec::with_capacity(operands.len());
                    for (step, operand) in calcvba_eval::real::loads(steps).zip(operands) {
                        raw.push(calcvba_eval::real::operand(step, &read_value(operand)?));
                    }
                    let (value, error) =
                        calcvba_eval::real::evaluate_values(steps, raw, *to, *quiet)
                            .map_err(|e| e.code)?;
                    stored_error = error;
                    (*dst, value)
                }
                CalcInst::Neg { dst, src, mode } => (
                    *dst,
                    arith::neg(&read_value(src)?, *mode).map_err(|e| e.code)?,
                ),
                CalcInst::Truthy { dst, src } => (
                    *dst,
                    Variant::from_bool(arith::is_truthy(&read_value(src)?).map_err(|e| e.code)?),
                ),
                CalcInst::Compare {
                    dst,
                    lhs,
                    rhs,
                    mode,
                    op,
                    coercion,
                } => {
                    let op = match op {
                        calcvba_ir::CmpOp::Eq => arith::CmpOp::Eq,
                        calcvba_ir::CmpOp::Ne => arith::CmpOp::Ne,
                        calcvba_ir::CmpOp::Lt => arith::CmpOp::Lt,
                        calcvba_ir::CmpOp::Le => arith::CmpOp::Le,
                        calcvba_ir::CmpOp::Gt => arith::CmpOp::Gt,
                        calcvba_ir::CmpOp::Ge => arith::CmpOp::Ge,
                    };
                    (
                        *dst,
                        arith::compare_declared(
                            &read_value(lhs)?,
                            &read_value(rhs)?,
                            *mode,
                            op,
                            *coercion,
                        )
                        .map_err(|e| e.code)?,
                    )
                }
                _ => return Err(5),
            };
            let ty = layout.slots[layout.slot(dst).map_err(|_| 5)?];
            Ok((dst, from_variant(ty, result)?))
        })();
        match result {
            Ok((dst, value)) => {
                let ty = layout.slots[layout.slot(dst).expect("admitted destination")];
                let Some(slot) = value.borrow_slot() else {
                    return 5;
                };
                let bits = slot.bits();
                // SAFETY: the shared kernel produced the exact checked carrier;
                // its owned result remains live through this retaining store.
                let status = unsafe {
                    write_slot(
                        raw,
                        layout.slot(dst).expect("admitted destination"),
                        ty,
                        &bits,
                    )
                }
                .map_or_else(|e| e, |()| 0);
                if status != 0 {
                    return status;
                }
                if let CalcInst::Real {
                    failed: Some(failed),
                    ..
                } = inst
                {
                    let number = ScalarBits::long(stored_error.unwrap_or(0));
                    let slot = layout.slot(*failed).expect("admitted destination");
                    // SAFETY: a Long owns nothing, and the slot is one of this frame's.
                    return unsafe { write_slot(raw, slot, ScalarType::Long, &number) }
                        .map_or_else(|e| e, |()| 0);
                }
                if let Some(number) = stored_error {
                    return number;
                }
                if matches!(inst, CalcInst::Arith { .. } | CalcInst::Div { .. })
                    && match &value {
                        Value::Double(f) => !f.is_finite(),
                        Value::Variant(v) => {
                            v.vtype() == VarType::Double
                                && v.as_f64().is_some_and(|f| !f.is_finite())
                        }
                        _ => false,
                    }
                {
                    return 6;
                }
                0
            }
            Err(error) => error,
        }
    });
    // SAFETY: the caller retains this exact synchronous context through return.
    if calcvba_host_api::has_unhandled_event_fault(unsafe { &*context }) {
        calcvba_host_api::UNHANDLED_EVENT_ABORT
    } else {
        status
    }
}
/// Execute admitted unary VBA library functions on their exact input carrier.
pub fn invoke_unary_builtin(
    id: calcvba_bundle::NativeImplId,
    value: Variant,
    layout: &ScalarLayout,
    context: &mut super::TypedContext,
) -> Result<Variant, i32> {
    use calcvba_bundle::NativeImplId::{CStr, IsArray, IsMissing, VarType as TypeCode};
    let value = if matches!(id, CStr | TypeCode) && value.as_object_ref().is_some() {
        resolve_default(value, layout, context)?
    } else {
        value
    };
    match id {
        IsArray => Ok(Variant::from_bool(value.vtype() == VarType::ArrayVariant)),
        IsMissing => Ok(Variant::from_bool(
            value.vtype() == VarType::Error && value.as_error_code() == Some(0x8002_0004u32 as i32),
        )),
        TypeCode => calcvba_lib::variant_type_code(&[value]),
        CStr => calcvba_lib::convert_to_string(&[value]),
        _ => return Err(5),
    }
    .map_err(|e| e.code)
}
pub fn resolve_default(
    mut value: Variant,
    layout: &ScalarLayout,
    context: &mut super::TypedContext,
) -> Result<Variant, i32> {
    for _ in 0..64 {
        if value.vtype() != VarType::Object {
            return Ok(value);
        }
        let reference = value.as_object_ref().ok_or(91)?;
        let object = super::member::host_view(&reference).ok_or(13)?;
        value = default_value_of(&object, layout, context)?;
    }
    if value.vtype() == VarType::Object {
        Err(28)
    } else {
        Ok(value)
    }
}

/// One host object's default member, read once with no arguments: what a `Let` assigns
/// from an object (`CoreValue::LetValue`). A dynamic (`IDispatch`) object is asked by
/// `DISPID_VALUE`; a typed one through the compiler's planned default getter, else 438 (or
/// the planned fault, 450 for a default that needs an argument).
pub fn default_value_of(
    object: &calcvba_host_api::HostObject,
    layout: &ScalarLayout,
    context: &mut super::TypedContext,
) -> Result<Variant, i32> {
    {
        if object.header().iid == calcvba_host_api::object::IDISPATCH {
            let call = calcvba_host_api::object::DynamicMemberCall {
                name: None,
                kind: calcvba_host_api::object::DynamicMemberKind::Get,
                arguments: vec![],
            };
            return object
                .invoke_dynamic(&call, &mut [], context)
                .map_err(|e| e.publish(context));
        }
        let Some(plan) = layout.default_calls.get(&object.header().iid) else {
            if let Some(&fault) = layout.default_faults.get(&object.header().iid) {
                return Err(fault);
            }
            if object.header().slot_count == 0 && object.has_services() {
                let call = calcvba_host_api::object::DynamicMemberCall {
                    name: None,
                    kind: calcvba_host_api::object::DynamicMemberKind::Get,
                    arguments: vec![],
                };
                return object
                    .invoke_dynamic(&call, &mut [], context)
                    .map_err(|e| e.publish(context));
            }
            return Err(438);
        };
        if object.header().slot_count == 0
            && object.has_services()
            && let Some(descriptor) = &plan.native
        {
            let call = calcvba_host_api::object::EarlyMemberCall {
                interface: plan.iid,
                member_id: descriptor.token,
                vtable_slot: descriptor.vtable_slot,
                name: &descriptor.name,
                kind: calcvba_host_api::object::DynamicMemberKind::Get,
                arguments: &[],
            };
            return object
                .invoke_early(&call, &mut [], context)
                .map_err(|e| e.publish(context));
        }
        // SAFETY: the retained factory object and compiler-selected getter plan
        // supply the exact signature. The owned value survives the callback.
        let result = if plan
            .native
            .as_ref()
            .is_some_and(|d| calcvba_com::typed_slots::scalar_signature(d).is_none())
        {
            let mut values = [];
            let mut arguments =
                calcvba_host_api::object::planned_slots::MemberArguments::new(&mut values, &[])?;
            // SAFETY: retained factory object and exact compiler-selected plan;
            // the callback supplies only metadata-declared optional arguments.
            unsafe {
                calcvba_host_api::object::planned_slots::invoke_planned_member(
                    object.argument().as_ptr(),
                    plan.iid,
                    plan.slot,
                    plan.result,
                    &mut arguments,
                    context,
                )
            }
        } else {
            // SAFETY: retained factory object and exact checked getter signature.
            unsafe {
                calcvba_host_api::object::value_slots::invoke_value_slot(
                    object.argument().header(),
                    plan.iid,
                    plan.slot,
                    &plan.parameters,
                    plan.result,
                    &[],
                    context,
                )
            }
        }?;
        Ok(to_variant(result))
    }
}
fn matches_type(value: &Variant, ty: ScalarType) -> bool {
    match ty {
        ScalarType::Long => value.vtype() == VarType::Long,
        ScalarType::Double => value.vtype() == VarType::Double,
        ScalarType::Boolean => value.vtype() == VarType::Boolean,
        ScalarType::String => value.vtype() == VarType::String,
        ScalarType::HostObject => value.vtype() == VarType::Object,
        ScalarType::Variant => true,
        ScalarType::Record => value.as_vba_record().is_some(),
        ScalarType::Array => value.vtype() == VarType::ArrayVariant,
        _ => false,
    }
}
