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

/// # Safety
/// value is an initialized Variant cell; out is a writable Long cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_variant_array_bound(
    value: *const u8,
    dimension: u32,
    upper: u32,
    out: *mut i32,
) -> i32 {
    boundary(|| {
        // SAFETY: the caller retains this initialized Variant and its array owner.
        unsafe {
            if value.cast::<u16>().read() & 0x2000 == 0 {
                return Err(13);
            }
            let array = value.add(8).cast::<*mut c_void>().read();
            let result = cvb_array_bound(&array, dimension, upper, out);
            if result == 0 { Ok(()) } else { Err(result) }
        }
    })
}

/// # Safety
/// array is a live SAFEARRAY* cell; indices spans rank Longs in declared order; out is a
/// writable pointer-width cell. Stores the address of the element (`VarPtr(a(i, j))`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_array_element_address(
    array: *const *mut c_void,
    indices: *const i32,
    rank: u32,
    out: *mut i64,
) -> i32 {
    boundary(|| {
        // SAFETY: the cell holds the retained descriptor and indices spans rank Longs.
        unsafe {
            let array = array.read();
            if array.is_null() || oleaut::safe_array_get_dim(array) != rank {
                return Err(9);
            }
            let mut element = std::ptr::null_mut();
            super::execution::automation_status(oleaut::safe_array_ptr_of_index(
                array,
                indices,
                &mut element,
            ))?;
            out.write(element as i64);
            Ok(())
        }
    })
}

/// # Safety
/// a and b are nullable, live interface pointers; out is a writable Boolean.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_object_is(a: *mut c_void, b: *mut c_void, out: *mut i16) -> i32 {
    boundary(|| {
        const IID_IUNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
        struct Identity(*mut c_void);
        impl Drop for Identity {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    // SAFETY: QueryInterface retained exactly this reference.
                    unsafe {
                        let table = *self.0.cast::<*const [usize; 3]>();
                        let release: unsafe extern "C" fn(*mut c_void) -> u32 =
                            std::mem::transmute((*table)[2]);
                        release(self.0);
                    }
                }
            }
        }
        unsafe fn identity(pointer: *mut c_void) -> Result<Identity, i32> {
            if pointer.is_null() {
                return Ok(Identity(std::ptr::null_mut()));
            }
            // SAFETY: each incoming pointer exposes the standard IUnknown slots.
            unsafe {
                let table = *pointer.cast::<*const [usize; 3]>();
                let query: unsafe extern "C" fn(
                    *mut c_void,
                    *const [u8; 16],
                    *mut *mut c_void,
                ) -> i32 = std::mem::transmute((*table)[0]);
                let mut value = std::ptr::null_mut();
                super::execution::automation_status(query(pointer, &IID_IUNKNOWN, &mut value))?;
                if value.is_null() {
                    return Err(430);
                }
                Ok(Identity(value))
            }
        }
        // SAFETY: each Identity releases its own temporary reference, even if
        // the other query fails. No interface pointer is cached across calls.
        unsafe {
            let a = identity(a)?;
            let b = identity(b)?;
            out.write(if a.0 == b.0 { -1 } else { 0 });
        }
        Ok(())
    })
}

/// # Safety
/// src borrows a carrier of kind; out owns an initialized BSTR cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_fixed_string_coerce(
    out: *mut u8,
    src: *const u8,
    kind: u32,
    len: u32,
) -> i32 {
    boundary(|| {
        let mut units = vec![32u16; len as usize];
        // SAFETY: the allocated field and both carriers have the declared extents.
        unsafe {
            let status = cvb_fixed_string_set(units.as_mut_ptr().cast(), len, src, kind);
            if status != 0 {
                return Err(status);
            }
            let value = BStr::from_utf16_units(&units).map_err(|_| 7)?;
            let previous = out.cast::<*mut u16>().replace(value.into_raw_bstr());
            drop(BStr::from_raw_bstr(previous));
        }
        Ok(())
    })
}

/// # Safety
/// src spans len UTF-16 units, possibly unaligned; out is initialized for kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_fixed_string_get(
    out: *mut u8,
    src: *const u8,
    len: u32,
    kind: u32,
) -> i32 {
    boundary(|| {
        // SAFETY: the compiler supplies the checked fixed-field extent.
        unsafe {
            let units: Vec<_> = (0..len as usize)
                .map(|i| src.add(i * 2).cast::<u16>().read_unaligned())
                .collect();
            let text = BStr::from_utf16_units(&units).map_err(|_| 7)?;
            write(std::ptr::null_mut(), out, kind, &Variant::from_string(text))
        }
    })
}

/// # Safety
/// dst spans len writable UTF-16 units; src is a borrowed exact carrier of kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_fixed_string_set(
    dst: *mut u8,
    len: u32,
    src: *const u8,
    kind: u32,
) -> i32 {
    boundary(|| {
        // SAFETY: the complete conversion is prepared before any unit is written.
        unsafe {
            let mut text: *mut u16 = std::ptr::null_mut();
            copy((&raw mut text).cast(), src, 8, kind)?;
            let units = BStr::from_raw_bstr(text).to_utf16_units();
            for i in 0..len as usize {
                let unit = units.get(i).copied().unwrap_or(32);
                dst.add(i * 2).cast::<u16>().write_unaligned(unit);
            }
        }
        Ok(())
    })
}

unsafe fn record_element(
    array: *const *mut c_void,
    indices: *const i32,
    rank: u32,
    descriptor: *const u32,
) -> Result<*mut u8, i32> {
    use super::execution::automation_status;
    // SAFETY: the owned descriptor remains live through this synchronous access.
    unsafe {
        let array = array.read();
        if array.is_null() || oleaut::safe_array_get_dim(array) != rank {
            return Err(9);
        }
        if oleaut::safe_array_get_elemsize(array) != descriptor.read() {
            return Err(13);
        }
        let mut data = std::ptr::null_mut();
        automation_status(oleaut::safe_array_ptr_of_index(array, indices, &mut data))?;
        Ok(data.cast())
    }
}

/// # Safety
/// array/index spans and the initialized record output match the descriptor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_record_array_get(
    array: *const *mut c_void,
    indices: *const i32,
    rank: u32,
    out: *mut u8,
    descriptor: *const u32,
) -> i32 {
    // SAFETY: forwards the compiler-generated array and record contracts.
    boundary(|| unsafe {
        let element = record_element(array, indices, rank, descriptor)?;
        super::execution::automation_status(calcvba_runtime::automation_record::copy_record(
            out, element, descriptor,
        ))
    })
}

/// # Safety
/// array/index spans and the borrowed record source match the descriptor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_record_array_set(
    array: *const *mut c_void,
    indices: *const i32,
    rank: u32,
    source: *const u8,
    descriptor: *const u32,
) -> i32 {
    // SAFETY: copy_record retains a complete clone before replacing an owner.
    boundary(|| unsafe {
        let element = record_element(array, indices, rank, descriptor)?;
        super::execution::automation_status(calcvba_runtime::automation_record::copy_record(
            element, source, descriptor,
        ))
    })
}

/// # Safety
/// cell owns a nullable record SAFEARRAY; pairs spans rank lower/upper pairs.
/// descriptor includes native owners followed by the compiled record identity.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_record_array_redim(
    cell: *mut *mut c_void,
    rank: u32,
    pairs: *const i32,
    preserve: u32,
    fixed: u32,
    descriptor: *const u32,
) -> i32 {
    use super::execution::automation_status;
    use calcvba_runtime::automation_record::{
        copy_record, create_record_info, release_record_info,
    };
    boundary(|| {
        if rank == 0 || rank > 60 {
            return Err(9);
        }
        // SAFETY: the compiler validates record layout and all bounds spans.
        unsafe {
            let pairs = std::slice::from_raw_parts(pairs, rank as usize * 2);
            let mut bounds = Vec::with_capacity(rank as usize);
            let mut count = 1usize;
            for &[lower, upper] in pairs.as_chunks::<2>().0 {
                if upper < lower {
                    return Err(9);
                }
                let length =
                    u32::try_from(i64::from(upper) - i64::from(lower) + 1).map_err(|_| 9)?;
                count = count.checked_mul(length as usize).ok_or(7)?;
                bounds.push(SafeArrayBound {
                    lower,
                    count: length,
                });
            }
            let old = cell.read();
            let mut kept = 0usize;
            if !old.is_null() {
                if oleaut::safe_array_features(old) & 0x10 != 0 || is_locked_raw(old) {
                    return Err(10);
                }
                if oleaut::safe_array_get_elemsize(old) != descriptor.read() {
                    return Err(13);
                }
                if preserve != 0 {
                    if oleaut::safe_array_get_dim(old) != rank {
                        return Err(9);
                    }
                    kept = 1;
                    for (i, pair) in pairs.as_chunks::<2>().0.iter().enumerate() {
                        let (mut lower, mut upper) = (0, 0);
                        automation_status(oleaut::safe_array_get_lbound(
                            old,
                            i as u32 + 1,
                            &mut lower,
                        ))?;
                        automation_status(oleaut::safe_array_get_ubound(
                            old,
                            i as u32 + 1,
                            &mut upper,
                        ))?;
                        if lower != pair[0] || (i + 1 != rank as usize && upper != pair[1]) {
                            return Err(9);
                        }
                        kept *= usize::try_from(i64::from(upper) - i64::from(lower) + 1)
                            .map_err(|_| 9)?;
                    }
                    kept = kept.min(count);
                }
            }
            // A replaced array keeps its record identity. New arrays own metadata
            // built from the compiled descriptor.
            let info = if old.is_null() {
                create_record_info(descriptor)
            } else {
                let mut info = std::ptr::null_mut();
                automation_status(oleaut::safe_array_get_record_info(old, &mut info))?;
                info
            };
            let value = oleaut::safe_array_create_ex(36, rank, bounds.as_ptr(), info);
            release_record_info(info);
            if value.is_null() {
                return Err(7);
            }
            if kept != 0 {
                // Only the last dimension changes, so preserved elements keep their
                // positions in storage order.
                let first: Vec<_> = bounds.iter().map(|bound| bound.lower).collect();
                let (mut from, mut to) = (std::ptr::null_mut(), std::ptr::null_mut());
                let located = automation_status(oleaut::safe_array_ptr_of_index(
                    old,
                    first.as_ptr(),
                    &mut from,
                ))
                .and_then(|()| {
                    automation_status(oleaut::safe_array_ptr_of_index(
                        value,
                        first.as_ptr(),
                        &mut to,
                    ))
                });
                let size = descriptor.read() as usize;
                let copied = located.and_then(|()| {
                    (0..kept).try_for_each(|index| {
                        automation_status(copy_record(
                            to.cast::<u8>().add(index * size),
                            from.cast::<u8>().add(index * size),
                            descriptor,
                        ))
                    })
                });
                if let Err(error) = copied {
                    oleaut::safe_array_destroy(value);
                    return Err(error);
                }
            }
            if let Err(error) = clear_array(cell) {
                oleaut::safe_array_destroy(value);
                return Err(error);
            }
            oleaut::safe_array_set_fixed_size(value, fixed != 0);
            cell.write(value);
        }
        Ok(())
    })
}

/// `ReDim` of a Variant: `ReDim Preserve` resizes the array it holds, keeping its element
/// type; otherwise the Variant receives a new array of `kind` elements.
///
/// # Safety
/// cell is an initialized Variant; pairs spans rank lower/upper pairs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_variant_redim(
    cell: *mut u8,
    kind: u32,
    rank: u32,
    pairs: *const i32,
    preserve: u32,
    context: *const calcvba_rt_abi::native_export::Context,
) -> i32 {
    boundary(|| {
        // SAFETY: the active frame owns the Variant; a replacement array is complete
        // before the previous value is released.
        unsafe {
            let tag = cell.cast::<u16>().read();
            if tag & 0x4000 != 0 {
                return Err(13);
            }
            let held = cell.add(8).cast::<*mut c_void>();
            if tag & 0x2000 != 0 && preserve != 0 && !held.read().is_null() {
                let status = cvb_array_redim_encoded(
                    held,
                    u32::from(tag & 0x0fff),
                    rank,
                    pairs,
                    1,
                    0,
                    context,
                );
                return if status == 0 { Ok(()) } else { Err(status) };
            }
            if tag & 0x2000 != 0 && is_locked_raw(held.read()) {
                return Err(10);
            }
            let mut fresh = std::ptr::null_mut();
            let status = cvb_array_redim_encoded(&mut fresh, kind, rank, pairs, 0, 0, context);
            if status != 0 {
                return Err(status);
            }
            *cell.cast::<Variant>() = Variant::empty();
            cell.cast::<u16>().write(0x2000 | kind as u16);
            held.write(fresh);
        }
        Ok(())
    })
}
