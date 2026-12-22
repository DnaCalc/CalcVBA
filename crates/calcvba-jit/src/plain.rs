//! Operations on cells that need no help from the engine: numbers, strings, Null and Empty in
//! ordinary slots.
//!
//! Each function takes the cells' addresses, uses the same shared kernels as the general
//! helpers, and answers [`DECLINED`] with nothing changed for anything else: an object (whose
//! default member may run VBA), an array, a reference, or an operation that raises an error.
//! Compiled code then runs the general helper, which does the whole operation again and seats
//! the error.

use super::*;
use calcvba_automation::abi::{VT_ARRAY, VT_BYREF};

/// The operation was not done; run the general helper.
pub(crate) const DECLINED: i32 = -1;

/// Numbers, strings, Null, Empty, Boolean, Decimal and Error values: no object, record, array
/// or reference.
fn is_plain(cell: &Variant) -> bool {
    let vartype = cell.raw_vt();
    vartype & (VT_ARRAY | VT_BYREF) == 0
        && !matches!(
            VarType::from_u16(vartype),
            None | Some(VarType::Object | VarType::Record | VarType::ProcRef)
        )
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
            let (lhs, rhs, out) = unsafe { (&*lhs, &*rhs, &*out) };
            if !(is_plain(lhs) && is_plain(rhs) && is_plain(out)) {
                return None;
            }
            let mode = calcvba_rt_abi::numeric_mode_from_raw(mode).ok()?;
            match op {
                RT_ARITH_ADD => arith::add(lhs, rhs, mode),
                RT_ARITH_SUB => arith::sub(lhs, rhs, mode),
                RT_ARITH_MUL => arith::mul(lhs, rhs, mode),
                RT_ARITH_DIV => arith::div(lhs, rhs),
                RT_ARITH_INT_DIV => arith::int_div(lhs, rhs, mode),
                RT_ARITH_MOD => arith::modulo(lhs, rhs, mode),
                RT_ARITH_POW => arith::pow(lhs, rhs),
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

/// Copy a value, or with `take` move it out of a temporary nothing reads again.
pub(crate) unsafe extern "C" fn rt_jit_plain_copy(
    src: *mut Variant,
    out: *mut Variant,
    take: u32,
) -> i32 {
    answered(|| {
        if src == out {
            return Some(());
        }
        // SAFETY: as the contract above, and the two cells are distinct.
        let (src, out) = unsafe { (&mut *src, &mut *out) };
        if !(is_plain(src) && is_plain(out)) {
            return None;
        }
        if take != 0 {
            std::mem::swap(src, out);
        } else {
            *out = src.clone();
        }
        Some(())
    })
}

/// `Let` a value into a String variable; a String only.
pub(crate) unsafe extern "C" fn rt_jit_plain_string(
    src: *mut Variant,
    out: *mut Variant,
    take: u32,
) -> i32 {
    // SAFETY: as the contract above.
    if unsafe { (*src).raw_vt() } != VarType::String as u16 {
        return DECLINED;
    }
    // SAFETY: as the contract above.
    unsafe { rt_jit_plain_copy(src, out, take) }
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
            | IsEmpty
            | IsNumeric
    )
}

/// Arguments a pure library function takes at most.
pub(crate) const MAX_LIBRARY_ARGUMENTS: usize = 6;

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
        // SAFETY: compiled code writes `count` cell addresses to its stack.
        let args = unsafe { std::slice::from_raw_parts(args, count) };
        let mut views: [std::mem::MaybeUninit<Variant>; MAX_LIBRARY_ARGUMENTS] =
            std::array::from_fn(|_| std::mem::MaybeUninit::uninit());
        for (view, arg) in views.iter_mut().zip(args) {
            // SAFETY: as the contract above.
            if !is_plain(unsafe { &**arg }) {
                return DECLINED;
            }
            // SAFETY: a bitwise view of a cell that outlives the call: it is never dropped, and
            // a pure function cannot change the variable it came from.
            view.write(unsafe { std::ptr::read(*arg) });
        }
        // SAFETY: as the contract above.
        if !is_plain(unsafe { &*out }) {
            return DECLINED;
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
