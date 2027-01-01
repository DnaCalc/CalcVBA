//! The elements of an array of fixed-length strings.
use calcvba_runtime::{Variant, safe_array::SafeArray};

/// Fills each element that has no text yet with `len` null characters, as VBA's own start.
///
/// # Safety
/// The cell holds a live descriptor of Strings or null, which nothing else uses meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_fixed_string_array_fill(
    cell: *const *mut std::ffi::c_void,
    len: u32,
) -> i32 {
    super::values::boundary(|| {
        // SAFETY: inherited.
        let Some(mut array) = (unsafe { SafeArray::borrow_raw(cell.read().cast(), None) }) else {
            return Ok(());
        };
        let nulls = Variant::from_utf16_units(&vec![0; len as usize]);
        for index in 0..array.len() {
            let held = array.variant_element(index).map_err(|_| 13)?;
            if held.as_bstr().is_none_or(|text| text.is_empty()) {
                array.set_variant_element(index, &nulls).map_err(|_| 13)?;
            }
        }
        Ok(())
    })
}
