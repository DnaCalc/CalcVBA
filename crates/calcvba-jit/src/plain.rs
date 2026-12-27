//! Operations on cells that need no help from the engine: numbers, strings, Null and Empty in
//! ordinary slots.
//!
//! Each function takes the cells' addresses, uses the same shared kernels as the general
//! helpers, and answers [`DECLINED`] with nothing changed for anything else: an object (whose
//! default member may run VBA), an array, a reference, or an operation that raises an error.
//! Compiled code then runs the general helper, which does the whole operation again and seats
//! the error.

use super::*;
use calcvba_automation::abi::VT_ARRAY;
use calcvba_automation::bstr::BStr;
use calcvba_automation::vba_record::{VbaRecord, VbaRecordLayout};

/// The operation was not done; run the general helper.
pub(crate) const DECLINED: i32 = -1;

/// Numbers, strings, Null, Empty, Boolean, Decimal and Error values: no object, record, array
/// or reference.
#[inline]
pub(crate) fn is_plain(cell: &Variant) -> bool {
    // Empty to String, Error, Boolean, Decimal and the integer types.
    matches!(cell.raw_vt(), 0..=8 | 10 | 11 | 14 | 16..=23)
}

fn answered(work: impl FnOnce() -> Option<()>) -> i32 {
    match catch_unwind(AssertUnwindSafe(work)) {
        Ok(Some(())) => ST_OK,
        _ => DECLINED,
    }
}

// SAFETY CONTRACT for every function here: the pointers name initialized cells of the running
// procedure's frame, its program's globals or its native stack. `out` may be one of the inputs.

pub(crate) unsafe extern "C" fn rt_jit_plain_arith(
    lhs: *const Variant,
    rhs: *const Variant,
    out: *mut Variant,
    op: u32,
    mode: u32,
) -> i32 {
    answered(|| {
        let value = {
            // SAFETY: as the contract above; the shared borrows end before the write.
            let (lhs, rhs, held) = unsafe { (&*lhs, &*rhs, &*out) };
            if !(is_plain(lhs) && is_plain(rhs) && is_plain(held)) {
                return None;
            }
            let mode = calcvba_rt_abi::numeric_mode_from_raw(mode).ok()?;
            let pair = match op {
                RT_ARITH_ADD => arith::number_pair(arith::NumberOp::Add, lhs, rhs, mode),
                RT_ARITH_SUB => arith::number_pair(arith::NumberOp::Sub, lhs, rhs, mode),
                RT_ARITH_MUL => arith::number_pair(arith::NumberOp::Mul, lhs, rhs, mode),
                RT_ARITH_DIV => arith::number_pair(arith::NumberOp::Div, lhs, rhs, mode),
                _ => None,
            };
            match (pair, op) {
                (Some(value), _) => Ok(value),
                (None, RT_ARITH_ADD) => arith::add(lhs, rhs, mode),
                (None, RT_ARITH_SUB) => arith::sub(lhs, rhs, mode),
                (None, RT_ARITH_MUL) => arith::mul(lhs, rhs, mode),
                (None, RT_ARITH_DIV) => arith::div(lhs, rhs),
                (None, RT_ARITH_INT_DIV) => arith::int_div(lhs, rhs, mode),
                (None, RT_ARITH_MOD) => arith::modulo(lhs, rhs, mode),
                (None, RT_ARITH_POW) => arith::pow(lhs, rhs),
                _ => return None,
            }
            .ok()?
        };
        if value.as_f64().is_some_and(|value| !value.is_finite()) {
            return None;
        }
        // SAFETY: as the contract above.
        unsafe { *out = value };
        Some(())
    })
}

pub(crate) unsafe extern "C" fn rt_jit_plain_concat(
    lhs: *const Variant,
    rhs: *const Variant,
    out: *mut Variant,
) -> i32 {
    answered(|| {
        let value = {
            // SAFETY: as the contract above; the shared borrows end before the write.
            let (lhs, rhs, out) = unsafe { (&*lhs, &*rhs, &*out) };
            if !(is_plain(lhs) && is_plain(rhs) && is_plain(out)) {
                return None;
            }
            arith::concat(lhs, rhs).ok()?
        };
        // SAFETY: as the contract above.
        unsafe { *out = value };
        Some(())
    })
}

/// The smallest buffer of an appended text, in characters.
const TEXT_ROOM: usize = 64;

/// Put `units` behind the first `length` characters of a buffer, in a larger one if need be.
/// Answers the new length.
fn append_units(buffer: &mut Variant, length: usize, units: &[u16]) -> Option<i64> {
    let joined = length.checked_add(units.len())?;
    let held = buffer.borrowed_string_units().unwrap_or(&[]);
    // An empty text needs a buffer too.
    if joined >= held.len() {
        let room = joined.checked_mul(2)?.max(TEXT_ROOM);
        // A String holds at most this many bytes; the ordinary `&` says so.
        i32::try_from(room.checked_mul(2)?).ok()?;
        let spare = vec![0; room - length];
        *buffer = Variant::from_utf16_concat(held.get(..length)?, &spare);
    }
    // SAFETY: the buffer is a String of at least `joined` characters that this frame owns and
    // nothing else refers to; `units` belongs to another cell.
    unsafe {
        let end = buffer.raw_bstr_ptr().add(length);
        std::ptr::copy_nonoverlapping(units.as_ptr(), end, units.len());
    }
    i64::try_from(joined).ok()
}

/// Start appending to the text in a String variable: copy it into the buffer and answer its
/// length, or -1 when it has no whole number of characters.
pub(crate) unsafe extern "C" fn rt_jit_text_open(
    buffer: *mut Variant,
    text: *const Variant,
) -> i64 {
    let mut length = -1;
    answered(|| {
        // SAFETY: as the contract above, and the two cells are distinct.
        let (buffer, text) = unsafe { (&mut *buffer, &*text) };
        if text.string_byte_len()? % 2 != 0 {
            return None;
        }
        let units = text.borrowed_string_units()?;
        length = calcvba_runtime::bstr::copying_arguments(|| append_units(buffer, 0, units))?;
        Some(())
    });
    length
}

/// `&`: put `value` behind the first `length` characters of the buffer. Answers the new length,
/// or -1 when `value` needs the ordinary way.
pub(crate) unsafe extern "C" fn rt_jit_text_append(
    buffer: *mut Variant,
    length: i64,
    value: *const Variant,
) -> i64 {
    let mut joined = -1;
    answered(|| {
        // SAFETY: as the contract above, and the two cells are distinct.
        let (buffer, value) = unsafe { (&mut *buffer, &*value) };
        if !is_plain(value) {
            return None;
        }
        let length = usize::try_from(length).ok()?;
        joined = arith::with_joined_units(value, |units| append_units(buffer, length, units))??;
        // The buffer often has room already, but VBA builds a string here.
        calcvba_runtime::bstr::record_string_build();
        Some(())
    });
    joined
}

/// Make the first `length` characters of the buffer the value of `out`.
pub(crate) unsafe extern "C" fn rt_jit_text_store(
    buffer: *const Variant,
    length: i64,
    out: *mut Variant,
) -> i32 {
    let done = answered(|| {
        // SAFETY: as the contract above, and the two cells are distinct.
        let (buffer, out) = unsafe { (&*buffer, &mut *out) };
        let units = buffer.borrowed_string_units()?;
        let units = units.get(..usize::try_from(length).ok()?)?;
        // VBA built this string at the `&`, which may be some statements ago.
        *out = calcvba_runtime::bstr::copying_arguments(|| Variant::from_utf16_concat(units, &[]));
        Some(())
    });
    if done == ST_OK { ST_OK } else { ST_FAULT }
}

/// How [`rt_jit_plain_copy`] gets its value: a copy, a move out of a temporary nothing reads
/// again, or a copy that only gives a literal an address (for `StrPtr`), which is not a string
/// VBA built (`Err.LastDllError` asks).
pub(crate) const COPY: u32 = 0;
pub(crate) const TAKE: u32 = 1;
pub(crate) const ADDRESS_LITERAL: u32 = 2;
/// [`TAKE`] into a variable: an array gets the storage kind of a variable's array.
pub(crate) const TAKE_INTO_VARIABLE: u32 = 3;
/// [`TAKE_INTO_VARIABLE`] out of a variable that nothing reads again.
pub(crate) const TAKE_VARIABLE: u32 = 4;

/// Whether an array may move from one variable to another in place of a copy: nothing has it
/// locked, and it has no elements that a copy treats in another way than a move. Copying the
/// Strings of an array builds strings, which `Err.LastDllError` can tell.
fn array_may_move(cell: &Variant) -> bool {
    use calcvba_automation::variant::VarType as Vt;
    let element = cell.raw_vt() & 0x0FFF;
    let number = Variant::raw_vt_is_trivial_copy(element)
        && element != Vt::Empty as u16
        && element != calcvba_automation::safe_array::VT_VARIANT_VALUE;
    number && !cell.holds_locked_array()
}

/// A whole array, not a reference to one.
fn is_array(cell: &Variant) -> bool {
    cell.raw_vt() & 0xF000 == 0x2000
}

pub(crate) unsafe extern "C" fn rt_jit_plain_copy(
    src: *mut Variant,
    out: *mut Variant,
    how: u32,
) -> i32 {
    answered(|| {
        if src == out {
            return Some(());
        }
        // SAFETY: as the contract above, and the two cells are distinct.
        let (src, out) = unsafe { (&mut *src, &mut *out) };
        if !(is_plain(src) && is_plain(out)) {
            let takes = matches!(how, TAKE | TAKE_INTO_VARIABLE | TAKE_VARIABLE);
            let may_go = is_plain(out) || is_array(out) && !out.holds_locked_array();
            if how == TAKE_VARIABLE && !(is_array(src) && array_may_move(src)) {
                return None;
            }
            if !(takes && may_go && (is_plain(src) || is_array(src))) {
                return None;
            }
            if how != TAKE {
                src.adopt_assignment_target_fixedness(out);
            }
        }
        match how {
            TAKE | TAKE_INTO_VARIABLE | TAKE_VARIABLE => {
                // A literal may have been materialized only for its address.
                // Moving that temporary into a String still counts as a copy.
                if !src.raw_bstr_ptr().is_null() {
                    calcvba_runtime::bstr::record_string_build();
                }
                std::mem::swap(src, out);
            }
            ADDRESS_LITERAL => {
                *out = calcvba_runtime::bstr::copying_arguments(|| src.clone());
            }
            _ => *out = src.clone(),
        }
        Some(())
    })
}

/// `Let` a value into a String variable; a String only.
pub(crate) unsafe extern "C" fn rt_jit_plain_string(
    src: *mut Variant,
    out: *mut Variant,
    how: u32,
) -> i32 {
    // SAFETY: as the contract above.
    if unsafe { (*src).raw_vt() } != VarType::String as u16 {
        return DECLINED;
    }
    // SAFETY: as the contract above.
    unsafe { rt_jit_plain_copy(src, out, how) }
}

/// Replacing a live reference or writing through an alias needs the ordinary helper.
fn can_receive(slot: &Variant) -> bool {
    is_plain(slot) || slot.raw_vt() == VT_DISPATCH_VALUE && slot.core().pointer().is_null()
}

/// A receiver read from a VT_DISPATCH array needs its own reference. The
/// member can replace the element or erase the array before it returns.
pub(crate) unsafe extern "C" fn rt_jit_object_element_get(
    element: *const *mut calcvba_runtime::object_ref::RawRuntimeIUnknown,
    out: *mut Variant,
) -> i32 {
    answered(|| {
        // SAFETY: the compiled caller checked the element type and bounds.
        // The array owns the interface until we have taken a reference.
        if !can_receive(unsafe { &*out }) {
            return None;
        }
        // SAFETY: an element is null (Nothing) or a live interface pointer.
        let object = unsafe { ObjectRef::from_raw_iunknown_addref(*element) };
        // SAFETY: the checked output owns no object or array.
        unsafe { *out = object.map_or_else(Variant::nothing, Variant::from_object_ref) };
        Some(())
    })
}

/// Copy a String element of an array into a String or a Variant.
pub(crate) unsafe extern "C" fn rt_jit_plain_text_element_get(
    element: *const *mut u16,
    out: *mut Variant,
) -> i32 {
    answered(|| {
        // SAFETY: as the contract above; an element of a String array is null or a BSTR that
        // the array owns.
        let (text, out) = unsafe { (*element, &mut *out) };
        if !is_plain(out) {
            return None;
        }
        // SAFETY: the array keeps `text` through this call.
        let copy = unsafe { BStr::clone_from_raw_bstr(text) }.ok()?;
        *out = Variant::from_string(copy);
        Some(())
    })
}

/// Store a String in a String element of an array.
pub(crate) unsafe extern "C" fn rt_jit_plain_text_element_set(
    src: *mut Variant,
    element: *mut *mut u16,
    how: u32,
) -> i32 {
    answered(|| {
        // SAFETY: as the contract above.
        if unsafe { (*src).raw_vt() } != VarType::String as u16 {
            return None;
        }
        if how == TAKE {
            // SAFETY: a String cell's payload is null or the BSTR it owns, and so is the
            // element: each now owns what the other held.
            unsafe {
                let payload = src
                    .cast::<u8>()
                    .add(calcvba_automation::abi::PAYLOAD_OFFSET)
                    .cast::<*mut u16>();
                if !(*payload).is_null() {
                    calcvba_runtime::bstr::record_string_build();
                }
                std::ptr::swap(payload, element);
            }
            return Some(());
        }
        // SAFETY: `src` keeps its text through this call; the element owns the old text, which
        // is freed once the element holds the copy.
        unsafe {
            let copy = BStr::clone_from_raw_bstr((*src).raw_bstr_ptr()).ok()?;
            drop(BStr::from_raw_bstr(element.replace(copy.into_raw_bstr())));
        }
        Some(())
    })
}

pub(crate) unsafe extern "C" fn rt_jit_plain_numeric(
    src: *const Variant,
    out: *mut Variant,
    target: u32,
) -> i32 {
    answered(|| {
        let value = {
            // SAFETY: as the contract above; the shared borrows end before the write.
            let (src, out) = unsafe { (&*src, &*out) };
            if !(is_plain(src) && is_plain(out)) {
                return None;
            }
            let mode = calcvba_rt_abi::numeric_mode_from_raw(target).ok()?;
            let NumericMode::Checked(target) = mode else {
                return None;
            };
            arith::coerce_numeric(src, target).ok()?
        };
        // SAFETY: as the contract above.
        unsafe { *out = value };
        Some(())
    })
}

/// Release temporaries of the running procedure.
pub(crate) unsafe extern "C" fn rt_jit_release_temps(
    temps: *mut Variant,
    list: *const u32,
    count: u32,
) {
    // SAFETY: the image keeps the list, and every index is a temporary of this frame.
    let list = unsafe { std::slice::from_raw_parts(list, count as usize) };
    for index in list {
        // SAFETY: as above.
        let cell = unsafe { &mut *temps.add(*index as usize) };
        if Variant::raw_vt_needs_drop(cell.raw_vt()) || cell.raw_vt() != 0 {
            *cell = Variant::empty();
        }
    }
}

/// Release the temporaries of the running procedure from `first` on, with the run state they have.
pub(crate) unsafe extern "C" fn rt_jit_clear_temps(run: *mut JitRun, first: usize) {
    // SAFETY: compiled code passes its own live run.
    crate::runtime::clear_current_statement_temps(unsafe { &mut *run }, first);
}

/// Run an operator of plain operands to its answer or its own error.
fn operate(
    out: *mut Variant,
    operands: &[*const Variant],
    run: impl FnOnce(&mut Variant) -> i32,
) -> i32 {
    status_guard(|| {
        let plain = operands
            .iter()
            .copied()
            .chain([out.cast_const()])
            // SAFETY: as the contract above.
            .all(|cell| is_plain(unsafe { &*cell }));
        if !plain {
            return DECLINED;
        }
        let mut answer = Variant::empty();
        let status = run(&mut answer);
        if status == ST_OK {
            // SAFETY: as the contract above; no operand is borrowed.
            unsafe { *out = answer };
        }
        status
    })
}

/// `op`, the String compare mode and the coercion rule, a byte each.
pub(crate) unsafe extern "C" fn rt_jit_plain_compare(
    state: *mut RawExecState,
    lhs: *const Variant,
    rhs: *const Variant,
    out: *mut Variant,
    how: u32,
) -> i32 {
    use calcvba_bundle::ComparisonCoercion;
    operate(out, &[lhs, rhs], |answer| {
        let coercion = match how >> 16 & 0xFF {
            0 => ComparisonCoercion::Strict,
            1 => ComparisonCoercion::String,
            2 => ComparisonCoercion::Numeric,
            _ => ComparisonCoercion::Variant,
        };
        // SAFETY: the live state, initialized operands and separate output storage.
        unsafe {
            calcvba_rt_abi::compare_declared_values(
                state,
                how & 0xFF,
                how >> 8 & 0xFF,
                coercion,
                lhs,
                rhs,
                answer,
            )
        }
    })
}

pub(crate) unsafe extern "C" fn rt_jit_plain_logical(
    state: *mut RawExecState,
    lhs: *const Variant,
    rhs: *const Variant,
    out: *mut Variant,
    op: u32,
) -> i32 {
    operate(out, &[lhs, rhs], |answer| {
        // SAFETY: the live state, initialized operands and separate output storage.
        unsafe { rt_logical_v(state, op, lhs, rhs, answer) }
    })
}

pub(crate) unsafe extern "C" fn rt_jit_plain_neg(
    state: *mut RawExecState,
    src: *const Variant,
    out: *mut Variant,
    mode: u32,
) -> i32 {
    operate(out, &[src], |answer| {
        // SAFETY: the live state, an initialized operand and separate output storage.
        unsafe { rt_neg_v(state, mode, src, answer) }
    })
}

pub(crate) unsafe extern "C" fn rt_jit_plain_not(
    state: *mut RawExecState,
    src: *const Variant,
    out: *mut Variant,
) -> i32 {
    operate(out, &[src], |answer| {
        // SAFETY: the live state, an initialized operand and separate output storage.
        unsafe { rt_not_v(state, src, answer) }
    })
}

pub(crate) unsafe extern "C" fn rt_jit_plain_truthy(
    state: *mut RawExecState,
    src: *const Variant,
    out: *mut Variant,
) -> i32 {
    operate(out, &[src], |answer| {
        let mut truthy = 0;
        // SAFETY: the live state, an initialized operand and separate output storage.
        let status = unsafe { rt_truthy_v(state, src, &mut truthy) };
        *answer = Variant::from_bool(truthy != 0);
        status
    })
}

/// The current instruction as it stands.
pub(crate) const OPERATE: u32 = 0;
/// Only its assignment, of the one operand to the result.
pub(crate) const STORE: u32 = 1;

pub(crate) fn operand_descriptor(operand: &CalcOperand) -> JitVariantOperandDesc {
    let (kind, value) = match operand {
        CalcOperand::Use(place) => {
            let (area, index) = place_addr(*place);
            return JitVariantOperandDesc {
                kind: JIT_VARIANT_OPERAND_PLACE,
                _pad: 0,
                value: 0,
                area: area as i32,
                index: index as i32,
            };
        }
        CalcOperand::Const(CalcConst::Str(text)) => {
            return JitVariantOperandDesc {
                kind: JIT_VARIANT_OPERAND_STR_UTF8,
                _pad: 0,
                value: text.as_ptr() as i64,
                area: 0,
                index: text.len() as i32,
            };
        }
        CalcOperand::Const(value) => match value {
            CalcConst::Empty | CalcConst::Str(_) => (JIT_VARIANT_OPERAND_EMPTY, 0),
            CalcConst::Null => (JIT_VARIANT_OPERAND_NULL, 0),
            CalcConst::Nothing => (JIT_VARIANT_OPERAND_NOTHING, 0),
            CalcConst::NullStr => (JIT_VARIANT_OPERAND_NULL_STR, 0),
            CalcConst::Missing => (JIT_VARIANT_OPERAND_MISSING, 0),
            CalcConst::Bool(value) => (JIT_VARIANT_OPERAND_BOOL, i64::from(*value)),
            CalcConst::I16(value) => (JIT_VARIANT_OPERAND_I16, i64::from(*value)),
            CalcConst::I32(value) => (JIT_VARIANT_OPERAND_I32, i64::from(*value)),
            CalcConst::I64(value) => (JIT_VARIANT_OPERAND_I64, *value),
            CalcConst::F32(bits) => (JIT_VARIANT_OPERAND_F32, i64::from(*bits)),
            CalcConst::F64(bits) => (JIT_VARIANT_OPERAND_F64, *bits as i64),
            CalcConst::Currency(value) => (JIT_VARIANT_OPERAND_CURRENCY, *value),
            CalcConst::Date(bits) => (JIT_VARIANT_OPERAND_DATE, *bits as i64),
        },
    };
    JitVariantOperandDesc {
        kind,
        _pad: 0,
        value,
        area: 0,
        index: 0,
    }
}

/// One operation on two Doubles. An infinity or NaN sends the caller to the general helper,
/// which stores what is to be stored and raises the error.
pub(crate) extern "C" fn rt_jit_real_pair(op: u32, a: f64, b: f64) -> f64 {
    let Some(step) = RealStep::ALL.get(op as usize) else {
        return f64::NAN;
    };
    settled(calcvba_eval::real::pair(*step, a, b))
}

/// The result, or a NaN where an error is to be raised: `1 / CDbl(1E300 * 1E300)` is 0 and
/// overflows all the same.
fn settled(result: Result<calcvba_eval::real::Stored, calcvba_eval::arith::ArithError>) -> f64 {
    match result {
        Ok(stored) if stored.error.is_none() => f64::from_bits(stored.raw),
        _ => f64::NAN,
    }
}

/// A [`CalcInst::Real`] on Doubles and whole numbers, given as a Double's bits or a sign-extended
/// integer; the answer as for [`rt_jit_real_pair`].
pub(crate) unsafe extern "C" fn rt_jit_real(inst: *const CalcInst, operands: *const u64) -> f64 {
    // SAFETY: an instruction of a program the image retains.
    let CalcInst::Real {
        to,
        quiet,
        steps,
        operands: list,
        ..
    } = (unsafe { &*inst })
    else {
        return f64::NAN;
    };
    // SAFETY: the caller stores the bits of each operand.
    let operands = unsafe { std::slice::from_raw_parts(operands, list.len()) };
    settled(calcvba_eval::real::evaluate(steps, operands, *to, *quiet))
}

/// Run one instruction in its general helper, on operands in their slots.
pub(crate) unsafe extern "C" fn rt_jit_general(
    state: *mut RawExecState,
    run: *mut JitRun,
    inst: *const CalcInst,
    how: u32,
) -> i32 {
    // SAFETY: an instruction of a program the image retains.
    let inst = unsafe { &*inst };
    let desc = operand_descriptor;
    // SAFETY: each helper gets the live roots, and descriptors that outlive the call.
    unsafe {
        match inst {
            CalcInst::Assign { dst, value: src }
            | CalcInst::Box { dst, src, .. }
            | CalcInst::Coerce { dst, src, .. }
                if how == STORE || !matches!(inst, CalcInst::Coerce { .. }) =>
            {
                let (area, index) = place_addr(*dst);
                rt_jit_store_variant(state, run, &desc(src), area, index)
            }
            CalcInst::Arith {
                dst,
                op,
                lhs,
                rhs,
                mode,
            } => {
                let (Some(op), Ok(mode)) = (raw_arith_op(*op), raw_numeric_mode(*mode)) else {
                    return ST_FAULT;
                };
                let (area, index) = place_addr(*dst);
                let operands = [desc(lhs), desc(rhs)];
                rt_jit_arith_v_to_slot(state, run, op, mode, operands.as_ptr(), area, index)
            }
            CalcInst::Real { .. } | CalcInst::RaiseNumber { .. } => {
                rt_jit_real_to_slot(state, run, inst)
            }
            CalcInst::Div { dst, lhs, rhs } | CalcInst::Pow { dst, lhs, rhs } => {
                let op = if matches!(inst, CalcInst::Div { .. }) {
                    RT_ARITH_DIV
                } else {
                    RT_ARITH_POW
                };
                let mode = RT_NUMERIC_WIDENING;
                let (area, index) = place_addr(*dst);
                let operands = [desc(lhs), desc(rhs)];
                rt_jit_arith_v_to_slot(state, run, op, mode, operands.as_ptr(), area, index)
            }
            CalcInst::Concat { dst, lhs, rhs } => {
                let (area, index) = place_addr(*dst);
                let operands = [desc(lhs), desc(rhs)];
                rt_jit_concat_v_to_slot(state, run, operands.as_ptr(), area, index)
            }
            CalcInst::Coerce { dst, src, target } => {
                let (area, index) = place_addr(*dst);
                match target {
                    CalcCoerceTarget::Numeric(target) => match raw_numeric_target(*target) {
                        Ok(target) => rt_jit_coerce_numeric_v_to_slot(
                            state,
                            run,
                            target,
                            &desc(src),
                            area,
                            index,
                        ),
                        Err(_) => ST_FAULT,
                    },
                    CalcCoerceTarget::Str => {
                        rt_jit_coerce_string_v_to_slot(state, run, &desc(src), area, index)
                    }
                    _ => ST_FAULT,
                }
            }
            CalcInst::Compare {
                dst,
                op,
                lhs,
                rhs,
                mode,
                coercion,
            } => {
                let (area, index) = place_addr(*dst);
                let operands = [desc(lhs), desc(rhs)];
                rt_jit_compare_v_to_slot(
                    state,
                    run,
                    raw_compare_op(*op),
                    raw_string_compare_mode(*mode),
                    raw_comparison_coercion(*coercion),
                    operands.as_ptr(),
                    area,
                    index,
                )
            }
            CalcInst::Logical { dst, op, lhs, rhs } => {
                let (area, index) = place_addr(*dst);
                let operands = [desc(lhs), desc(rhs)];
                let op = raw_logical_op(*op);
                rt_jit_logical_v_to_slot(state, run, op, operands.as_ptr(), area, index)
            }
            CalcInst::Neg { dst, src, mode } => {
                let Ok(mode) = raw_numeric_mode(*mode) else {
                    return ST_FAULT;
                };
                let (area, index) = place_addr(*dst);
                rt_jit_neg_v_to_slot(state, run, mode, &desc(src), area, index)
            }
            CalcInst::Not { dst, src } => {
                let (area, index) = place_addr(*dst);
                rt_jit_not_v_to_slot(state, run, &desc(src), area, index)
            }
            CalcInst::Truthy { dst, src } => {
                let (area, index) = place_addr(*dst);
                rt_jit_truthy_v_to_bool_slot(state, run, &desc(src), area, index)
            }
            CalcInst::FieldGet { dst, object, field } => {
                let (area, index) = place_addr(*dst);
                rt_jit_project_field_get_to_slot(
                    state,
                    run,
                    &desc(object),
                    *field,
                    area as i32,
                    index as i32,
                )
            }
            CalcInst::FieldSet {
                object,
                field,
                value,
            } => {
                let operands = [desc(object), desc(value)];
                rt_jit_project_field_set(state, run, operands.as_ptr(), *field)
            }
            CalcInst::RecordGet {
                dst,
                record,
                index: field,
            } => {
                let (area, index) = place_addr(*dst);
                rt_jit_record_get_to_slot(
                    state,
                    run,
                    &desc(record),
                    *field as i32,
                    area as i32,
                    index as i32,
                )
            }
            _ => ST_FAULT,
        }
    }
}

pub(crate) fn raw_comparison_coercion(coercion: calcvba_bundle::ComparisonCoercion) -> u32 {
    use calcvba_bundle::ComparisonCoercion;
    match coercion {
        ComparisonCoercion::Strict => 0,
        ComparisonCoercion::String => 1,
        ComparisonCoercion::Numeric => 2,
        ComparisonCoercion::Variant => 3,
    }
}

/// Library functions that read their arguments and answer: they never call the host, so no VBA
/// code can run while they hold a variable's string.
pub(crate) fn is_pure_library_function(id: NativeImplId) -> bool {
    use NativeImplId::*;
    matches!(
        id,
        Len | LenB
            | Left
            | LeftB
            | Right
            | RightB
            | Mid
            | MidB
            | InStr
            | InStrB
            | InStrRev
            | LCase
            | UCase
            | Trim
            | LTrim
            | RTrim
            | Replace
            | StrComp
            | Chr
            | ChrB
            | ChrW
            | Asc
            | AscB
            | AscW
            | Space
            | StringRepeat
            | StrReverse
            | Split
            | Join
            | Abs
            | Int
            | Fix
            | Sgn
            | Round
            | Sqr
            | Sin
            | Cos
            | Tan
            | Atn
            | Log
            | Exp
            | Hex
            | Oct
            | Val
            | CStr
            | IIf
            | Like
            | Format
            | DatePart
            | CBool
            | CByte
            | CInt
            | CLng
            | CLngLng
            | CSng
            | CDbl
            | CCur
            | CDate
            | DateSerial
            | TimeSerial
            | DateAdd
            | DateDiff
            | Year
            | Month
            | Day
            | Weekday
            | Hour
            | Minute
            | Second
            | Pmt
            | IPmt
            | PPmt
            | Pv
            | Fv
            | NPer
            | IsNull
            | IsObject
            | IsEmpty
            | IsNumeric
    )
}

/// Arguments a pure library function takes at most.
pub(crate) const MAX_LIBRARY_ARGUMENTS: usize = 6;

/// [`calcvba_lib::pure_body`] by the function's number.
static PURE_BODIES: [Option<calcvba_lib::PureBody>; NativeImplId::ALL.len()] = {
    let mut bodies = [None; NativeImplId::ALL.len()];
    let mut index = 0;
    while index < bodies.len() {
        bodies[index] = calcvba_lib::pure_body(NativeImplId::ALL[index]);
        index += 1;
    }
    bodies
};

/// Call a pure library function on the arguments in place. Unlike the others this reports the
/// function's own error: only a [`DECLINED`] call did nothing.
pub(crate) unsafe extern "C" fn rt_jit_plain_library(
    state: *mut RawExecState,
    id: u32,
    flags: i32,
    args: *const *const Variant,
    count: u32,
    out: *mut Variant,
) -> i32 {
    status_guard(|| {
        let count = count as usize;
        if count > MAX_LIBRARY_ARGUMENTS {
            return DECLINED;
        }
        // SAFETY: compiled code writes `count` cell addresses to its stack.
        let args = unsafe { std::slice::from_raw_parts(args, count) };
        let mut views: [std::mem::MaybeUninit<Variant>; MAX_LIBRARY_ARGUMENTS] =
            std::array::from_fn(|_| std::mem::MaybeUninit::uninit());
        let mut has_null = false;
        let joins = NativeImplId::ALL.get(id as usize) == Some(&NativeImplId::Join);
        for (view, arg) in views.iter_mut().zip(args) {
            // SAFETY: as the contract above.
            let cell = unsafe { &**arg };
            if !(is_plain(cell) || joins && is_array(cell)) {
                return DECLINED;
            }
            // SAFETY: as the contract above.
            has_null |= unsafe { &**arg }.raw_vt() == VarType::Null as u16;
            // SAFETY: a bitwise view of a cell that outlives the call: it is never dropped, and
            // a pure function cannot change the variable it came from.
            view.write(unsafe { std::ptr::read(*arg) });
        }
        // SAFETY: as the contract above.
        if !is_plain(unsafe { &*out }) {
            return DECLINED;
        }
        // The general entry has the rules for Null, and raises what the body answers.
        if !has_null
            && let Some(Some(body)) = PURE_BODIES.get(id as usize)
            // SAFETY: the first `count` views were just written.
            && let Ok(answer) = body(unsafe { std::slice::from_raw_parts(views.as_ptr().cast(), count) })
        {
            // SAFETY: as the contract above.
            unsafe { *out = answer };
            return ST_OK;
        }
        let mut answer = Variant::empty();
        // SAFETY: the live state, `count` initialized views and unique output storage.
        let status = unsafe {
            rt_lib_invoke_with_policy(state, id, views.as_ptr().cast(), count, flags, &mut answer)
        };
        if status == ST_OK {
            // SAFETY: as the contract above.
            unsafe { *out = answer };
        }
        status
    })
}

/// Read a field of a project object into a variable (VM3's fast path uses the same function).
pub(crate) unsafe extern "C" fn rt_jit_plain_field_get(
    object: *const Variant,
    field: i32,
    out: *mut Variant,
) -> i32 {
    answered(|| {
        // SAFETY: as the contract above; an object cell is never the plain `out`.
        let (object, out) = unsafe { (&*object, &mut *out) };
        (object.raw_vt() == VarType::Object as u16
            && is_plain(out)
            && calcvba_runtime::object_ref::borrow_project_field_get_into(object, field, out))
        .then_some(())
    })
}

/// The cell of a field of a project object, or null when `object` is not one. It stays where it
/// is while the object lives.
pub(crate) unsafe extern "C" fn rt_jit_field_cell(
    object: *const Variant,
    field: i32,
) -> *mut Variant {
    // SAFETY: as the contract above.
    let object = unsafe { &*object };
    catch_unwind(|| calcvba_runtime::object_ref::borrow_project_field_cell(object, field))
        .unwrap_or(std::ptr::null_mut())
}

/// The same for a field that is an array: null too while it has no cell.
pub(crate) unsafe extern "C" fn rt_jit_array_field_cell(
    object: *const Variant,
    field: i32,
) -> *mut Variant {
    use calcvba_runtime::object_ref::borrow_existing_project_field_cell;
    // SAFETY: as the contract above.
    let object = unsafe { &*object };
    catch_unwind(|| borrow_existing_project_field_cell(object, field))
        .unwrap_or(std::ptr::null_mut())
}

pub(crate) unsafe extern "C" fn rt_jit_plain_field_set(
    object: *const Variant,
    field: i32,
    value: *const Variant,
) -> i32 {
    use calcvba_runtime::object_ref::{
        borrow_project_field_is_locked, borrow_project_field_set, borrow_project_field_set_trivial,
    };
    answered(|| {
        // SAFETY: as the contract above.
        let (object, value) = unsafe { (&*object, &*value) };
        if object.raw_vt() != VarType::Object as u16 || !is_plain(value) {
            return None;
        }
        (borrow_project_field_set_trivial(object, field, value)
            || !borrow_project_field_is_locked(object, field)
                && borrow_project_field_set(object, field, value.clone()))
        .then_some(())
    })
}

/// Read a field of a UDT variable.
pub(crate) unsafe extern "C" fn rt_jit_plain_record_get(
    record: *const Variant,
    field: u32,
    out: *mut Variant,
) -> i32 {
    answered(|| {
        // SAFETY: as the contract above.
        if record == out || !is_plain(unsafe { &*out }) {
            return None;
        }
        // SAFETY: as the contract above.
        let value = unsafe { &*record }
            .read_record_field_variant(field as usize)
            .ok()?;
        // SAFETY: as the contract above.
        unsafe { *out = value };
        Some(())
    })
}

/// Read a field of an element of a one-dimensional UDT array (null when it is not at hand).
pub(crate) unsafe extern "C" fn rt_jit_plain_element_get(
    array: *const Variant,
    index: i32,
    field: u32,
    out: *mut Variant,
) -> i32 {
    answered(|| {
        // SAFETY: as the contract above, but for a null `array`; an array cell is never the
        // plain `out`.
        let (array, out) = unsafe { (array.as_ref()?, &mut *out) };
        if !is_plain(out) {
            return None;
        }
        array
            .safearray_1d_record_field_read_into(index, field as usize, out)?
            .ok()
    })
}

pub(crate) unsafe extern "C" fn rt_jit_plain_element_set(
    array: *mut Variant,
    index: i32,
    field: u32,
    value: *const Variant,
) -> i32 {
    answered(|| {
        // SAFETY: as the contract above, but for a null `array`; a plain `value` is never the
        // array cell.
        let (array, value) = unsafe { (array.as_mut()?, &*value) };
        if !is_plain(value) {
            return None;
        }
        array
            .safearray_1d_record_field_write(index, field as usize, value)?
            .ok()
    })
}

/// A call of a member by name in the source, with the procedure it last resolved to.
pub(crate) struct MemberSite {
    pub(crate) name: String,
    /// Retained by the image's program.
    pub(crate) early: *const calcvba_com::TypeLibMemberMetadata,
    pub(crate) kind: ProjectMemberKind,
    pub(crate) public_only: bool,
    pub(crate) wants_result: bool,
    /// The method `name` is on a VBA Collection.
    pub(crate) collection: Option<CollectionMethod>,
    /// The class, program and procedure of the last receiver.
    pub(crate) found: std::cell::Cell<Option<(&'static RuntimeClassDescriptor, usize, usize)>>,
    /// The program and procedure whose frameless form compiled code calls here.
    pub(crate) expected: Option<(usize, usize)>,
    /// The vtable and class descriptor of the receivers for which that is the right procedure,
    /// or zeros.
    pub(crate) shape: std::cell::Cell<[usize; 2]>,
}

/// An argument of a member call: its value's cell and, for a variable, its slot (else the area
/// is `NO_SLOT`).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct MemberArg {
    pub(crate) cell: *const Variant,
    pub(crate) area: u32,
    pub(crate) index: u32,
}

pub(crate) const NO_SLOT: u32 = u32::MAX;

/// The member already ran and stored its result.
pub(crate) const DONE: i32 = 2;

/// Run a Collection's own method on borrowed arguments, as VM3 does. `None`, with nothing
/// changed, for an argument that needs the general path and for an error.
fn run_collection(
    receiver: &Variant,
    method: CollectionMethod,
    args: &[MemberArg],
    result: *mut Variant,
) -> Option<()> {
    let mut cells = [None; 4];
    for (cell, arg) in cells.iter_mut().zip(args) {
        if !arg.cell.is_null() {
            // SAFETY: as the contract above.
            let value = unsafe { &*arg.cell };
            if !is_plain(value) && value.raw_vt() != VarType::Object as u16 {
                return None;
            }
            *cell = Some(value);
        }
    }
    let answer =
        calcvba_runtime::object_ref::borrow_with_native_collection(receiver, |data| {
            match (method, cells) {
                (CollectionMethod::Add, [item, key, before, after]) => {
                    calcvba_eval::collection::add_collection_item(data, item, key, before, after)
                        .ok()
                        .map(|()| Variant::empty())
                }
                (CollectionMethod::Count, _) if args.is_empty() => {
                    dispatch_collection(method, data, &[]).ok()
                }
                (
                    CollectionMethod::Item | CollectionMethod::Remove,
                    [Some(key), None, None, None],
                ) => dispatch_collection(method, data, std::slice::from_ref(key)).ok(),
                _ => None,
            }
        })??;
    if !result.is_null() {
        // SAFETY: as the contract above; the cell was checked to be plain.
        unsafe { *result = answer };
    }
    Some(())
}

/// What compiled code needs to run a member whose frame is ready.
#[repr(C)]
pub(crate) struct MemberEntry {
    pub(crate) entry: JitEntryFn,
    pub(crate) proc: u64,
}

/// Prepare a call of a compiled member of a project object, as `invoke_project_member_with_me`
/// does, up to pushing its frame. [`DECLINED`] with nothing changed for any other receiver, a
/// member that is not a procedure, an omitted argument, or a call that would raise an error.
pub(crate) unsafe extern "C" fn rt_jit_enter_member(
    run: *mut JitRun,
    state: *mut RawExecState,
    receiver: *const Variant,
    site: *const MemberSite,
    args: *const MemberArg,
    count: u32,
    out: *mut MemberEntry,
    result: *mut Variant,
) -> i32 {
    let mut done = false;
    let status = answered(|| {
        // SAFETY: compiled code passes its live run, a cell of its frame and its image's site.
        let (run, receiver, site) = unsafe { (&mut *run, &*receiver, &*site) };
        if receiver.raw_vt() != VarType::Object as u16 {
            return None;
        }
        let (program_index, route, class) =
            calcvba_runtime::object_ref::borrow_project_instance_info(receiver)?;
        // SAFETY: compiled code writes `count` arguments to its stack.
        let args = unsafe { std::slice::from_raw_parts(args, count as usize) };
        if route == VBA_COLLECTION_ROUTE_KEY {
            // SAFETY: as the contract above.
            if args.len() > 4 || !result.is_null() && !is_plain(unsafe { &*result }) {
                return None;
            }
            run_collection(receiver, site.collection?, args, result)?;
            done = true;
            return Some(());
        }
        if args.iter().any(|arg| arg.cell.is_null()) {
            return None;
        }
        let proc = match site.found.get() {
            Some((known, program, proc))
                if std::ptr::eq(known, class) && program == program_index =>
            {
                proc
            }
            _ => {
                let object = receiver.as_object_ref()?;
                if calcvba_rt_abi::object_member_route(&object)
                    != calcvba_rt_abi::ObjectMemberRoute::Project
                {
                    return None;
                }
                let same_project = run.frames.last()?.program_index == program_index;
                // SAFETY: null, or metadata of a program the image retains.
                let early = unsafe { site.early.as_ref() };
                // SAFETY: the live state; the borrow ends with this statement.
                let exec = unsafe { helpers::jit_exec_state_mut(state) }?;
                let member = calcvba_rt_abi::resolve_project_member_for_call(
                    &mut exec.dispatch_plan_cache,
                    class,
                    early,
                    &site.name,
                    calcvba_rt_abi::runtime_invoke_kind(site.kind),
                    count == 0,
                    calcvba_rt_abi::MemberAccess::of_call(
                        !site.public_only || early.is_some(),
                        same_project,
                    ),
                )
                .ok()?;
                let calcvba_runtime::RuntimeMemberBacking::Proc(proc) = member.backing else {
                    return None;
                };
                site.found.set(Some((class, program_index, proc)));
                let shape = calcvba_runtime::object_ref::borrow_project_object_shape(receiver)
                    .filter(|_| site.expected == Some((program_index, proc)));
                site.shape
                    .set(shape.map_or([0; 2], |(vtable, class)| [vtable, class]));
                proc
            }
        };
        let image = program_image(run, program_index)?;
        // SAFETY: the linked image retains its metadata for the live run.
        let func = unsafe { image.program.as_ref() }?.funcs.get(proc)?;
        if hidden_me_receiver_param_count(func) != 1
            || func.param_count != count as usize + 1
            || (site.wants_result && func.return_local.is_none())
        {
            return None;
        }
        // Resolution above chose the actual procedure, including interface implementations
        // and members of a referenced project. Replacing a live reference may
        // disconnect a WithEvents owner, so leave that to the ordinary call.
        if count == 0
            // SAFETY: null or a live destination supplied by the compiled caller.
            && let Some(slot) = unsafe { result.as_ref() }
            && can_receive(slot)
            // SAFETY: this borrow ends before the write or ordinary member entry.
            && let Some(exec) = unsafe { helpers::jit_exec_state_mut(state) }
            && let Some(value) = image.read_field_result(run, exec, proc, receiver)
        {
            // SAFETY: no input is borrowed any longer, and the destination is plain.
            unsafe { *result = value };
            done = true;
            return Some(());
        }
        // The frame's stack check leaves room to make the code.
        let mut frame = run.new_frame(program_index, proc).ok()?;
        let entry = image.entry(proc).ok()?;
        let seeded = args.iter().enumerate().try_for_each(|(index, arg)| {
            let param = &func.locals[index + 1];
            let info = param.param.as_ref()?;
            if info.variadic {
                return None;
            }
            if info.by_ref {
                let alias = current_frame_slot(run, arg.area, arg.index)?;
                let caller = run.frames.last()?;
                let declared = match arg.area {
                    AREA_LOCAL => caller.local_types.get(arg.index as usize)?,
                    AREA_TEMP => caller.temp_types.get(arg.index as usize)?,
                    _ => return None,
                };
                if *declared != param.ty {
                    return None;
                }
                frame.aliases[index + 1] = Some(root_alias(run, alias));
                return Some(());
            }
            // SAFETY: as the contract above.
            let value = unsafe { &*arg.cell };
            if !is_plain(value) {
                return None;
            }
            frame.locals[index + 1] = calcvba_rt_abi::coerce_project_argument(value, param).ok()?;
            Some(())
        });
        // SAFETY: the live state, and storage in the frame for the caller's error state.
        let entered = seeded.is_some()
            && unsafe { rt_err_enter_activation(state, &mut frame.saved_err) } == ST_OK;
        if !entered {
            run.recycle(frame);
            return None;
        }
        frame.locals[0] = receiver.clone();
        run.push_frame(frame);
        // SAFETY: compiled code passes writable storage on its stack.
        unsafe {
            *out = MemberEntry {
                entry,
                proc: proc as u64,
            };
        }
        Some(())
    });
    if done { DONE } else { status }
}

/// `MakeRef`: let temporary `temp` name the storage at `address`, which holds a value of
/// `vartype` (a record: of `layout`), and lock the arrays it lies in until the call returns.
pub(crate) unsafe extern "C" fn rt_jit_plain_reference(
    run: *mut JitRun,
    temp: u32,
    vartype: u32,
    address: *mut u8,
    first: *mut core::ffi::c_void,
    second: *mut core::ffi::c_void,
    layout: *const VbaRecordLayout,
) -> i32 {
    use calcvba_runtime::safe_array::{ArrayLock, VT_VARIANT_VALUE};
    answered(|| {
        // SAFETY: the running procedure's frame; compiled code just found `address` in live
        // arrays and records, and `layout` is one its image keeps.
        unsafe {
            let frame = (*run).frames.last_mut()?;
            let slot = frame.temps.get_mut(temp as usize)?;
            // Everything that can fail comes before the first change.
            let locks = [first, second].map(|array| ArrayLock::new(array));
            frame.ref_locks.reserve(locks.len());
            let reference = if layout.is_null() {
                let vartype = u16::try_from(vartype).ok()?;
                let mut target = address;
                // An element of a ParamArray may itself name the caller's variable.
                if vartype == VT_VARIANT_VALUE
                    && let Some((VT_VARIANT_VALUE, named)) =
                        (*address.cast::<Variant>()).byref_target()
                {
                    target = named;
                }
                Variant::by_ref(vartype, target)
            } else {
                std::sync::Arc::increment_strong_count(layout);
                Variant::from_vba_record(VbaRecord::view(address, std::sync::Arc::from_raw(layout)))
            };
            *slot = reference;
            let temp = temp as usize;
            frame.ref_locks.retain(|(held, _)| *held != temp);
            for lock in locks.into_iter().flatten() {
                frame.ref_locks.push((temp, lock));
            }
        }
        Some(())
    })
}

/// Read an element of the array a Variant holds or refers to, whatever its type.
pub(crate) unsafe extern "C" fn rt_jit_plain_any_element(
    run: *const JitRun,
    area: u32,
    index: u32,
    subscripts: *const i32,
    count: u32,
    out: *mut Variant,
) -> i32 {
    use calcvba_automation::safe_array::layout;
    answered(|| {
        // SAFETY: as the contract above. An array in a cell or behind a reference has a live
        // descriptor whose elements are of the type the cell names.
        unsafe {
            let (vartype, descriptor) = array_of(slot_ref(&*run, area, index)?)?;
            let out = &mut *out;
            let count = count as usize;
            if descriptor.is_null()
                || !is_plain(out)
                || usize::from(descriptor.add(layout::DIMENSIONS).cast::<u16>().read()) != count
            {
                return None;
            }
            let mut position = 0;
            // The descriptor has the last dimension first.
            for (entry, subscript) in std::slice::from_raw_parts(subscripts, count)
                .iter()
                .rev()
                .enumerate()
            {
                let bound = descriptor.add(entry * layout::BOUND_SIZE);
                let lower = bound.add(layout::LOWER_BOUND).cast::<i32>().read();
                let length = bound.add(layout::COUNT).cast::<u32>().read();
                let offset = i64::from(*subscript) - i64::from(lower);
                let offset = u32::try_from(offset).ok().filter(|at| *at < length)?;
                position = position * length as usize + offset as usize;
            }
            let data = descriptor.add(layout::DATA).cast::<*const u8>().read();
            if data.is_null() {
                return None;
            }
            *out = element_at(vartype, data, position)?;
        }
        Some(())
    })
}

/// The `VARTYPE` and descriptor of the array a cell holds or refers to; null if unallocated.
pub(crate) fn array_of(cell: &Variant) -> Option<(u16, *const u8)> {
    let cell = cell.referenced_cell();
    match cell.byref_target() {
        Some((vartype, slot)) if vartype & VT_ARRAY != 0 => {
            // SAFETY: such a reference names a live `SAFEARRAY*`.
            Some((vartype, unsafe { slot.cast::<*const u8>().read() }))
        }
        None if is_array(cell) => {
            Some((cell.raw_vt(), cell.raw_safearray_ptr().cast_const().cast()))
        }
        _ => None,
    }
}

/// An element that can be copied without a call to the outside; `None` for any other.
///
/// # Safety
/// `data` holds more than `position` elements of an array with this `VARTYPE`.
unsafe fn element_at(vartype: u16, data: *const u8, position: usize) -> Option<Variant> {
    macro_rules! element {
        ($type:ty) => {
            // SAFETY: inherited.
            unsafe { data.cast::<$type>().add(position).read() }
        };
    }
    let vartype = vartype & !VT_ARRAY;
    if vartype == calcvba_automation::safe_array::VT_VARIANT_VALUE {
        // SAFETY: inherited; the element is only borrowed.
        let element = unsafe { &*data.cast::<Variant>().add(position) };
        return is_plain(element).then(|| element.clone());
    }
    Some(match VarType::from_u16(vartype)? {
        VarType::Integer => Variant::from_i16(element!(i16)),
        VarType::Long => Variant::from_i32(element!(i32)),
        VarType::Double => Variant::from_f64(element!(f64)),
        VarType::Single => Variant::from_f32(element!(f32)),
        VarType::Byte => Variant::from_u8(element!(u8)),
        VarType::Boolean => Variant::from_bool(element!(i16) != 0),
        _ => return None,
    })
}

/// The next element of the array in a variable, or of the `Collection`, that a `For Each` loop of
/// this procedure walks. The end of the loop is the general helper's.
pub(crate) unsafe extern "C" fn rt_jit_plain_for_each(
    run: *mut JitRun,
    iterator: u32,
    item: *mut Variant,
    has_value: *mut Variant,
) -> i32 {
    use calcvba_automation::safe_array::layout;
    answered(|| {
        // SAFETY: as the contract above. The loop's lock keeps the descriptor allocated, and is held.
        unsafe {
            let run = &mut *run;
            let at = current_frame_slot(run, AREA_TEMP, iterator)?;
            if !is_plain(&*item) {
                return None;
            }
            let state = run.for_each.get_mut(&at)?;
            if let Some(enumerator) = &mut state.enumerator {
                *item = enumerator.next_item_at_hand()?;
                state.position += 1;
                *has_value = Variant::from_bool(true);
                return Some(());
            }
            // A `GoTo` can lead back into a loop that has ended and given up its lock.
            let locks = &run.frames.last()?.loop_locks;
            if !locks.iter().any(|(held, _)| *held == iterator as usize) {
                return None;
            }
            let (vartype, descriptor) = state.locked;
            if descriptor.is_null() || state.position >= state.length {
                return None;
            }
            let data = descriptor.add(layout::DATA).cast::<*const u8>().read();
            if data.is_null() {
                return None;
            }
            let element = element_at(vartype, data, state.position)?;
            state.position += 1;
            *item = element;
            *has_value = Variant::from_bool(true);
        }
        Some(())
    })
}
