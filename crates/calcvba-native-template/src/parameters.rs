//! Native ParamArray aliases are attached to hidden caller array cells. Ordinary
//! array assignment copies values, so these borrowed caller addresses cannot escape.
use calcvba_oxir::CalcTy;
use calcvba_rt_abi::native_export::Context;
use std::collections::HashMap;
#[cfg(not(windows))]
use std::ffi::c_void as SAFEARRAY;
#[cfg(windows)]
use windows_sys::Win32::System::{Com::SAFEARRAY, Ole::*};

/// The array element address for `indices` (rank 1 here), by the platform's Automation.
unsafe fn element_pointer(
    array: *mut SAFEARRAY,
    indices: *const i32,
) -> Result<*mut core::ffi::c_void, i32> {
    let mut element = std::ptr::null_mut();
    #[cfg(windows)]
    // SAFETY: a live one-dimensional descriptor and one index, retained by the active frame.
    unsafe {
        super::values::status(SafeArrayPtrOfIndex(array, indices, &mut element))?;
    }
    #[cfg(not(windows))]
    // SAFETY: a live one-dimensional descriptor and one index, retained by the active frame.
    unsafe {
        super::execution::automation_status(calcvba_automation::oleaut::safe_array_ptr_of_index(
            array,
            indices,
            &mut element,
        ))?;
    }
    Ok(element)
}

/// The lower bound of dimension 1.
unsafe fn lower_bound(array: *mut SAFEARRAY) -> Result<i32, i32> {
    let mut lower = 0;
    #[cfg(windows)]
    // SAFETY: a live descriptor retained by the active frame.
    unsafe {
        super::values::status(SafeArrayGetLBound(array, 1, &mut lower))?;
    }
    #[cfg(not(windows))]
    // SAFETY: a live descriptor retained by the active frame.
    unsafe {
        super::execution::automation_status(calcvba_automation::oleaut::safe_array_get_lbound(
            array, 1, &mut lower,
        ))?;
    }
    Ok(lower)
}

/// A scratch Variant cell the runtime writes the converted element into.
#[cfg(windows)]
struct Scratch(super::values::OwnedVariant);
#[cfg(windows)]
impl Scratch {
    fn new() -> Self {
        Self(super::values::OwnedVariant::empty())
    }
    fn cell(&mut self) -> *mut u8 {
        (&raw mut self.0.0).cast()
    }
}
#[cfg(not(windows))]
struct Scratch(calcvba_runtime::Variant);
#[cfg(not(windows))]
impl Scratch {
    fn new() -> Self {
        Self(calcvba_runtime::Variant::empty())
    }
    fn cell(&mut self) -> *mut u8 {
        (&raw mut self.0).cast()
    }
}

#[derive(Clone)]
pub(super) struct Aliases {
    pub depth: u32,
    targets: Vec<Option<(usize, u32, u32)>>,
}
pub(super) type Arrays = HashMap<usize, Aliases>;

/// # Safety
/// Compiler metadata is count/result/lower/input kinds/alias kinds; both pointer
/// vectors contain count live cells (null alias pointers mean value arguments).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_paramarray_literal(
    context: *mut Context,
    metadata: *const u32,
    arguments: *const *const u8,
    aliases: *const *mut u8,
    out: *mut u8,
) -> i32 {
    super::values::boundary(|| {
        // SAFETY: the generated frame retains all cells and immutable descriptors.
        unsafe {
            let status = super::values::cvb_array_literal(metadata, arguments, out);
            if status != 0 {
                return Err(status);
            }
            let count = metadata.read() as usize;
            let targets = (0..count)
                .map(|index| {
                    let pointer = aliases.add(index).read();
                    (!pointer.is_null()).then(|| {
                        (
                            pointer.addr(),
                            metadata.add(3 + count + index).read(),
                            metadata.add(3 + 2 * count + index).read(),
                        )
                    })
                })
                .collect();
            (*super::services::runtime(context)).param_arrays.insert(
                out.addr(),
                Aliases {
                    depth: (*context).depth,
                    targets,
                },
            );
            Ok(())
        }
    })
}

/// # Safety
/// Exact native array/value carriers and indices, retained by the active frame.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_paramarray_set(
    context: *mut Context,
    array: *const *mut SAFEARRAY,
    indices: *const i32,
    rank: u32,
    kind: u32,
    value: *const u8,
    from: u32,
) -> i32 {
    super::values::boundary(|| {
        // SAFETY: alias metadata belongs to an active caller frame, never an
        // escaping array copy. No runtime borrow spans an owning value operation.
        unsafe {
            let aliases = (*super::services::runtime(context))
                .param_arrays
                .get(&array.addr())
                .cloned();
            let Some(aliases) = aliases else {
                let status = super::values::cvb_array_set(array, indices, rank, kind, value, from);
                return if status == 0 { Ok(()) } else { Err(status) };
            };
            if rank != 1 || array.read().is_null() {
                return Err(9);
            }
            let _ = element_pointer(array.read(), indices)?;
            let lower = lower_bound(array.read())?;
            let flat = indices.read().checked_sub(lower).ok_or(9)? as usize;
            if let Some(Some((target, target_kind, fixed_len))) = aliases.targets.get(flat).copied()
            {
                if target_kind == 12 && fixed_len == 0 {
                    super::values::copy(target as *mut u8, value, 12, from)?;
                    for (index, alias) in aliases.targets.iter().enumerate() {
                        if *alias == Some((target, target_kind, fixed_len)) {
                            let coordinate = lower.checked_add(index as i32).ok_or(6)?;
                            let status = super::values::cvb_array_set(
                                array,
                                &coordinate,
                                1,
                                kind,
                                value,
                                from,
                            );
                            if status != 0 {
                                return Err(status);
                            }
                        }
                    }
                    return Ok(());
                }
                let input = super::services::read(context, value, from)?;
                let ty = match target_kind {
                    2 => CalcTy::Integer,
                    3 => CalcTy::Long,
                    4 => CalcTy::Single,
                    5 => CalcTy::Double,
                    6 => CalcTy::Currency,
                    7 => CalcTy::Date,
                    8 if fixed_len != 0 => CalcTy::FixedStr(fixed_len),
                    8 => CalcTy::Str,
                    11 => CalcTy::Bool,
                    17 => CalcTy::Byte,
                    20 => CalcTy::LongLong,
                    _ => CalcTy::Variant,
                };
                let converted =
                    calcvba_rt_abi::coerce_declared_value(&input, &ty).map_err(|e| e.code)?;
                let element = if fixed_len != 0 {
                    calcvba_eval::arith::coerce_string(&input).map_err(|e| e.code)?
                } else {
                    converted.clone()
                };
                super::services::write(context, target as *mut u8, target_kind, &converted)?;
                for (index, alias) in aliases.targets.iter().enumerate() {
                    if *alias == Some((target, target_kind, fixed_len)) {
                        let coordinate = lower.checked_add(index as i32).ok_or(6)?;
                        let mut native = Scratch::new();
                        super::services::write(context, native.cell(), 12, &element)?;
                        let status = super::values::cvb_array_set(
                            array,
                            &coordinate,
                            1,
                            kind,
                            native.cell(),
                            12,
                        );
                        if status != 0 {
                            return Err(status);
                        }
                    }
                }
                Ok(())
            } else {
                let status = super::values::cvb_array_set(array, indices, rank, kind, value, from);
                if status == 0 { Ok(()) } else { Err(status) }
            }
        }
    })
}
