//! Portable Automation cells used at the Linux native boundary.
use calcvba_automation::{oleaut, variant::VariantCore};
use calcvba_runtime::{
    ObjectRef, Variant,
    bstr::BStr,
    object_ref::RawRuntimeIUnknown,
    safe_array::{SafeArray, SafeArrayBound, is_locked_raw, preserved_element_index},
};
use std::ffi::c_void;

pub(super) fn boundary(work: impl FnOnce() -> Result<(), i32>) -> i32 {
    let saved = super::thread::last_error();
    let status = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
        Ok(Ok(())) => 0,
        Ok(Err(code)) => code,
        Err(_) => 7,
    };
    super::thread::set_last_error(saved);
    status
}

fn width(kind: u32) -> Result<usize, i32> {
    match kind {
        17 => Ok(1),
        2 | 11 => Ok(2),
        3 | 4 => Ok(4),
        5..=8 | 20 => Ok(8),
        _ => Err(13),
    }
}

pub(super) unsafe fn read(
    _context: *mut calcvba_rt_abi::native_export::Context,
    cell: *const u8,
    kind: u32,
) -> Result<Variant, i32> {
    // SAFETY: the caller retains a live cell of the exact admitted kind.
    unsafe {
        if kind == 12 {
            return Variant::from_trusted_cell(&*cell.cast::<VariantCore>()).map_err(|_| 13);
        }
        if kind == 9 {
            let pointer = cell.cast::<*mut RawRuntimeIUnknown>().read();
            return Ok(ObjectRef::from_raw_iunknown_addref(pointer)
                .map_or_else(Variant::nothing, Variant::from_object_ref));
        }
        if kind == 8 {
            return BStr::clone_from_raw_bstr(cell.cast::<*mut u16>().read())
                .map(Variant::from_string)
                .map_err(|_| 7);
        }
        if kind & 0x2000 != 0 {
            // A SAFEARRAY cell: read a deep copy, so the Variant owns its own descriptor.
            let raw = cell.cast::<*mut c_void>().read();
            return match SafeArray::clone_from_raw_safearray(raw, None) {
                Some(array) => Ok(Variant::from_safearray(array)),
                None => Ok(Variant::unallocated_array((kind & 0x0FFF) as u16)),
            };
        }
        let size = width(kind)?;
        let mut bytes = Variant::empty().to_wire_bytes();
        bytes[..2].copy_from_slice(&(kind as u16).to_le_bytes());
        std::ptr::copy_nonoverlapping(cell, bytes.as_mut_ptr().add(8), size);
        Variant::from_wire_bytes(bytes).map_err(|_| 13)
    }
}

pub(super) unsafe fn write(
    _context: *mut calcvba_rt_abi::native_export::Context,
    cell: *mut u8,
    kind: u32,
    value: &Variant,
) -> Result<(), i32> {
    if cell.is_null() || kind == 0 {
        return Ok(());
    }
    // SAFETY: the caller owns the initialized writable cell of the exact kind.
    unsafe {
        if kind == 9 {
            if value.vtype() != calcvba_runtime::VarType::Object {
                return Err(13);
            }
            let object = value
                .as_object_ref()
                .map_or(std::ptr::null_mut(), |o| o.into_raw_iunknown());
            let previous = cell.cast::<*mut RawRuntimeIUnknown>().replace(object);
            drop(ObjectRef::from_raw_iunknown_owned(previous));
            return Ok(());
        }
        if kind == 12 {
            *cell.cast::<Variant>() = value.try_clone().map_err(|_| 7)?;
            return Ok(());
        }
        if kind & 0x2000 != 0 {
            if value.vtype() != calcvba_runtime::VarType::ArrayVariant
                || value.array_element_vartype() != Some((kind & 0x0FFF) as u16)
            {
                return Err(13);
            }
            let raw = match value.try_as_safearray().map_err(|_| 7)? {
                Some(array) => array.into_raw_safearray_ptr(),
                None => std::ptr::null_mut(),
            };
            let previous = cell.cast::<*mut c_void>().replace(raw);
            drop(SafeArray::from_raw_safearray_owned(previous, None));
            return Ok(());
        }
        let converted;
        let value = if u32::from(value.core().raw_vt()) == kind {
            value
        } else {
            converted = calcvba_eval::arith::coerce_for_byref_target(value, kind as u16)
                .map_err(|error| error.code)?;
            &converted
        };
        if kind == 8 {
            let string = value.try_as_bstr().map_err(|_| 7)?.ok_or(13)?;
            let previous = cell.cast::<*mut u16>().replace(string.into_raw_bstr());
            drop(BStr::from_raw_bstr(previous));
        } else {
            let size = width(kind)?;
            std::ptr::copy_nonoverlapping(value.to_wire_bytes().as_ptr().add(8), cell, size);
        }
        Ok(())
    }
}

pub(super) unsafe fn copy(dst: *mut u8, src: *const u8, to: u32, from: u32) -> Result<(), i32> {
    // SAFETY: read produces a separate owner before the destination is changed.
    unsafe {
        let value = read(std::ptr::null_mut(), src, from)?;
        write(std::ptr::null_mut(), dst, to, &value)
    }
}

/// # Safety
/// The source and destination are initialized cells of their respective kinds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_value_copy(dst: *mut u8, src: *const u8, to: u32, from: u32) -> i32 {
    // SAFETY: forwards the initialized cell contract.
    boundary(|| unsafe { copy(dst, src, to, from) })
}

unsafe fn clear_array(cell: *mut *mut c_void) -> Result<(), i32> {
    // SAFETY: the nonnull descriptor is owned exclusively by this cell.
    unsafe {
        let array = cell.read();
        if !array.is_null() {
            super::execution::automation_status(oleaut::safe_array_destroy(array))?;
            cell.write(std::ptr::null_mut());
        }
    }
    Ok(())
}

/// # Safety
/// The caller owns this initialized writable cell of kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_value_clear(cell: *mut u8, kind: u32) -> i32 {
    boundary(|| {
        // SAFETY: transfer and release the owner in this cell exactly once.
        unsafe {
            match kind {
                8 => drop(BStr::from_raw_bstr(
                    cell.cast::<*mut u16>().replace(std::ptr::null_mut()),
                )),
                9 => drop(ObjectRef::from_raw_iunknown_owned(
                    cell.cast::<*mut RawRuntimeIUnknown>()
                        .replace(std::ptr::null_mut()),
                )),
                12 => *cell.cast::<Variant>() = Variant::empty(),
                kind if kind & 0x2000 != 0 => clear_array(cell.cast())?,
                _ => {}
            }
        }
        Ok(())
    })
}

/// # Safety
/// The caller owns the initialized record described by the retained schema.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_record_clear(cell: *mut u8, schema: *const u32) -> i32 {
    // SAFETY: forwards the compiler-generated record storage contract.
    boundary(|| unsafe {
        super::execution::automation_status(calcvba_runtime::automation_record::clear_record(
            cell, schema,
        ))
    })
}

/// # Safety
/// Both records are initialized and match the retained schema.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_record_copy(dst: *mut u8, src: *const u8, schema: *const u32) -> i32 {
    // SAFETY: forwards the compiler-generated record storage contract.
    boundary(|| unsafe {
        super::execution::automation_status(calcvba_runtime::automation_record::copy_record(
            dst, src, schema,
        ))
    })
}

unsafe fn indexed_array_element(
    array: *const *mut c_void,
    indices: *const i32,
    rank: u32,
    kind: u32,
) -> Result<*mut u8, i32> {
    use super::execution::automation_status;
    // SAFETY: the compiler supplies a retained SAFEARRAY* cell and rank indices.
    unsafe {
        let array = array.read();
        if array.is_null() || oleaut::safe_array_get_dim(array) != rank {
            return Err(9);
        }
        let mut element_kind = 0;
        automation_status(oleaut::safe_array_get_vartype(array, &mut element_kind))?;
        if u32::from(element_kind) != kind {
            return Err(13);
        }
        let mut element = std::ptr::null_mut();
        automation_status(oleaut::safe_array_ptr_of_index(
            array,
            indices,
            &mut element,
        ))?;
        Ok(element.cast())
    }
}

/// # Safety
/// Array and indices describe a retained element. The destination is an initialized cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_array_get(
    array: *const *mut c_void,
    indices: *const i32,
    rank: u32,
    kind: u32,
    out: *mut u8,
    to: u32,
) -> i32 {
    // SAFETY: the generated caller retains both the array and the destination.
    boundary(|| unsafe {
        let element = indexed_array_element(array, indices, rank, kind)?;
        copy(out, element, to, kind)
    })
}

/// # Safety
/// Array and indices describe a retained, writable element. The source is an initialized cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_array_set(
    array: *const *mut c_void,
    indices: *const i32,
    rank: u32,
    kind: u32,
    value: *const u8,
    from: u32,
) -> i32 {
    // SAFETY: copy clones any owner before replacing the element.
    boundary(|| unsafe {
        let element = indexed_array_element(array, indices, rank, kind)?;
        copy(element, value, kind, from)
    })
}

/// # Safety
/// metadata contains element count, result kind, lower bound, then input kinds;
/// arguments retains exactly that many native cells and out is initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_array_literal(
    metadata: *const u32,
    arguments: *const *const u8,
    out: *mut u8,
) -> i32 {
    // SAFETY: descriptors are compiler-generated, immutable and aligned.
    boundary(|| unsafe {
        let count = metadata.read() as usize;
        let to = metadata.add(1).read();
        let lower = metadata.add(2).read() as i32;
        let mut values = Vec::with_capacity(count);
        for index in 0..count {
            values.push(read(
                std::ptr::null_mut(),
                arguments.add(index).read(),
                metadata.add(index + 3).read(),
            )?);
        }
        let array = SafeArray::array_literal(lower, values).map_err(|_| 7)?;
        write(
            std::ptr::null_mut(),
            out,
            to,
            &Variant::from_safearray(array),
        )
    })
}

/// # Safety
/// Array is a live SAFEARRAY* cell and out is a writable Long cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_array_bound(
    array: *const *mut c_void,
    dimension: u32,
    upper: u32,
    out: *mut i32,
) -> i32 {
    // SAFETY: the generated caller retains the descriptor and result cells.
    boundary(|| unsafe {
        let array = array.read();
        if array.is_null() {
            return Err(9);
        }
        let status = if upper != 0 {
            oleaut::safe_array_get_ubound(array, dimension, out)
        } else {
            oleaut::safe_array_get_lbound(array, dimension, out)
        };
        super::execution::automation_status(status)
    })
}

/// # Safety
/// The cell owns its nullable descriptor and pairs contains rank lower/upper pairs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_array_redim_encoded(
    cell: *mut *mut c_void,
    kind: u32,
    rank: u32,
    pairs: *const i32,
    preserve: u32,
    fixed: u32,
    _context: *const calcvba_rt_abi::native_export::Context,
) -> i32 {
    boundary(|| {
        let rank = rank as usize;
        if rank == 0 || rank > 60 || kind == 36 {
            return Err(5);
        }
        let kind = u16::try_from(kind).map_err(|_| 13)?;
        // SAFETY: the compiler retains rank pairs, and the caller owns the
        // descriptor throughout this operation on the owning VBA thread.
        unsafe {
            let pairs = std::slice::from_raw_parts(pairs, rank * 2);
            let mut bounds = Vec::with_capacity(rank);
            for &[lower, upper] in pairs.as_chunks::<2>().0 {
                if upper < lower {
                    return Err(9);
                }
                let count =
                    u32::try_from(i64::from(upper) - i64::from(lower) + 1).map_err(|_| 9)?;
                bounds.push(SafeArrayBound { lower, count });
            }
            let raw = cell.read();
            let previous = SafeArray::borrow_raw(raw, None);
            if is_locked_raw(raw) || previous.as_ref().is_some_and(|array| array.is_fixed_size()) {
                return Err(10);
            }
            if !SafeArray::supports_intrinsic_element_vartype(kind)
                || previous
                    .as_ref()
                    .is_some_and(|array| array.element_vartype() != kind)
            {
                return Err(13);
            }
            let old_bounds = if preserve != 0
                && let Some(previous) = &previous
            {
                let old_bounds = previous.bounds().ok_or(9)?;
                if old_bounds.len() != rank
                    || old_bounds[..rank - 1] != bounds[..rank - 1]
                    || old_bounds[rank - 1].lower != bounds[rank - 1].lower
                {
                    return Err(9);
                }
                Some(old_bounds)
            } else {
                None
            };
            let mut next = SafeArray::from_zeroed_intrinsic_nd(&bounds, kind).map_err(|_| 7)?;
            if let Some(mut previous) = previous {
                if let Some(iid) = previous.iid() {
                    next.set_iid(iid);
                }
                if let Some(old_bounds) = old_bounds {
                    for index in 0..previous.len() {
                        if let Some(target) = preserved_element_index(index, &old_bounds, &bounds) {
                            let value = previous.variant_element(index).map_err(|_| 13)?;
                            next.set_variant_element(target, &value).map_err(|_| 13)?;
                        }
                    }
                }
                if previous.swap_storage(&mut next) {
                    previous.set_fixed_size(fixed != 0);
                    return Ok(());
                }
            }
            next.set_fixed_size(fixed != 0);
            clear_array(cell)?;
            cell.write(next.into_raw_safearray_ptr());
            Ok(())
        }
    })
}

/// # Safety
/// The input is null or a terminated UTF-16 string. The output is a live BSTR cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_string_import(src: *const u8, encoding: u32, out: *mut u8) -> i32 {
    boundary(|| {
        if encoding != 1 {
            return Err(5);
        }
        let mut units = &[][..];
        if !src.is_null() {
            let src = src.cast::<u16>();
            let mut length = 0;
            // SAFETY: the foreign caller supplies a terminated UTF-16 string.
            unsafe {
                while src.add(length).read() != 0 {
                    length += 1;
                }
                units = std::slice::from_raw_parts(src, length);
            }
        }
        // SAFETY: out is an initialized BSTR destination.
        unsafe {
            let value = Variant::from_utf16_units(units);
            write(std::ptr::null_mut(), out, 8, &value)
        }
    })
}

/// # Safety
/// The input is null or a terminated ANSI string. The output is a live BSTR cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_string_import_ansi(
    src: *const u8,
    codepage: u32,
    out: *mut u8,
) -> i32 {
    use calcvba_runtime::ansi;

    boundary(|| {
        let codepage = u16::try_from(codepage).map_err(|_| 5)?;
        if !ansi::is_supported_codepage(codepage) {
            return Err(5);
        }
        let bytes = if src.is_null() {
            &[][..]
        } else {
            // SAFETY: the foreign caller supplies a live, NUL-terminated string.
            unsafe { std::ffi::CStr::from_ptr(src.cast()) }.to_bytes()
        };
        let units = ansi::with_codepage(Some(codepage), || ansi::ansi_decode_units(bytes));
        // SAFETY: out is an initialized BSTR destination, as required by the wrapper ABI.
        unsafe {
            write(
                std::ptr::null_mut(),
                out,
                8,
                &Variant::from_utf16_units(&units),
            )
        }
    })
}

/// # Safety
/// These are initialized BSTR cells. The result may alias either input.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_string_concat(out: *mut u8, a: *const u8, b: *const u8) -> i32 {
    boundary(|| {
        // SAFETY: obtain independent copies before updating out.
        unsafe {
            let a = BStr::clone_from_raw_bstr(a.cast::<*mut u16>().read()).map_err(|_| 7)?;
            let b = BStr::clone_from_raw_bstr(b.cast::<*mut u16>().read()).map_err(|_| 7)?;
            let units = [a.payload_units(), b.payload_units()].concat();
            write(
                std::ptr::null_mut(),
                out,
                8,
                &Variant::from_utf16_units(&units),
            )
        }
    })
}

/// # Safety
/// Input is a live BSTR cell, out is a writable Long.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_string_len(input: *const *mut u16, out: *mut i32) -> i32 {
    boundary(|| {
        // SAFETY: both cells are live for this call.
        unsafe {
            let value = BStr::clone_from_raw_bstr(input.read()).map_err(|_| 7)?;
            out.write(i32::try_from(value.payload_units().len()).map_err(|_| 6)?);
        }
        Ok(())
    })
}

/// # Safety
/// A Variant input is live. The output is a writable VBA Long.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_value_type(out: *mut i32, src: *const VariantCore, kind: u32) -> i32 {
    // SAFETY: the generated caller retains both exact typed cells for this call.
    unsafe {
        let mut vt = if kind == 12 {
            (*src).raw_vt()
        } else {
            kind as u16
        } & !0x4000;
        if vt & 0xfff == 13 {
            vt = (vt & 0xf000) | 9;
        }
        out.write(i32::from(vt));
    }
    0
}

/// # Safety
/// The caller owns a BSTR returned by this library, or passes null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_free_bstr(value: *mut u16) {
    // SAFETY: release the exact allocation whose ownership the caller transferred.
    unsafe { drop(BStr::from_raw_bstr(value)) };
}
