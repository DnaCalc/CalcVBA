//! Byte layout of the Automation `VARIANT`. WASM uses the Win64 VBA layout.
//!
//! ```text
//! offset 0       vt (for VT_DECIMAL: DECIMAL.wReserved)
//! offset 2, 4, 6 wReserved1..3 (for VT_DECIMAL: scale, sign, Hi32)
//! offset 8       union: llVal, dblVal, bstrVal, punkVal, parray, byref, ...; DECIMAL.Lo64;
//!                BRECORD.pvRecord
//! offset 8 + P   BRECORD.pRecInfo (P = VBA pointer slot size)
//! ```

use core::mem::size_of;

/// Bytes reserved for a VBA pointer, including zero extension on WASM.
pub(crate) const POINTER_SLOT_SIZE: usize = if cfg!(target_arch = "wasm32") {
    8
} else {
    size_of::<*const ()>()
};

/// Offset of the `vt` type tag.
pub const VT_OFFSET: usize = 0;
/// Offset of the value union (`llVal`, `bstrVal`, `parray`, `byref`, `pvRecord`, ...).
pub const PAYLOAD_OFFSET: usize = 8;
/// Offset of `BRECORD.pRecInfo`, the second pointer of a `VT_RECORD` payload.
pub const RECINFO_OFFSET: usize = PAYLOAD_OFFSET + POINTER_SLOT_SIZE;
/// Size of the value union: eight bytes for 64-bit scalars, or `BRECORD`'s two pointers.
pub const PAYLOAD_SIZE: usize = if 2 * POINTER_SLOT_SIZE > 8 {
    2 * POINTER_SLOT_SIZE
} else {
    8
};
/// Size of a `VARIANT`: 24 bytes with the Win64 layout, or 16 bytes with the x86 layout.
pub const VARIANT_SIZE: usize = PAYLOAD_OFFSET + PAYLOAD_SIZE;
/// Alignment of a `VARIANT` (its 64-bit members).
pub const VARIANT_ALIGN: usize = 8;

/// `VT_BYREF`: the payload is a pointer to storage of the remaining type.
pub const VT_BYREF: u16 = 0x4000;
/// `VT_ARRAY`: the payload is a `SAFEARRAY*` of the remaining element type.
pub const VT_ARRAY: u16 = 0x2000;
/// Mask of the base type bits under `VT_ARRAY` / `VT_BYREF`.
pub const VT_TYPEMASK: u16 = 0x0fff;

const _: () = assert!(VARIANT_SIZE.is_multiple_of(VARIANT_ALIGN));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(any(target_pointer_width = "64", target_arch = "wasm32"))]
    fn sixty_four_bit_layout() {
        assert_eq!(VARIANT_SIZE, 24);
        assert_eq!(PAYLOAD_SIZE, 16);
        assert_eq!(RECINFO_OFFSET, 16);
    }

    #[test]
    #[cfg(all(target_pointer_width = "32", not(target_arch = "wasm32")))]
    fn thirty_two_bit_layout() {
        assert_eq!(VARIANT_SIZE, 16);
        assert_eq!(PAYLOAD_SIZE, 8);
        assert_eq!(RECINFO_OFFSET, 12);
    }

    #[test]
    #[cfg(target_arch = "wasm32")]
    fn wasm_variant_and_record_follow_the_win64_persona() {
        use crate::vba_record::{
            VbaRecordFieldKind as Kind, VbaRecordFieldSpec as Field, VbaRecordLayout,
        };

        let layout = VbaRecordLayout::new(vec![
            Field::named("Count", Kind::Integer),
            Field::named("Text", Kind::String),
            Field::named("Code", Kind::FixedString { len: 4 }),
            Field::named("Value", Kind::Double),
        ])
        .expect("record layout");

        assert_eq!(size_of::<crate::Variant>(), 24);
        assert_eq!(RECINFO_OFFSET, 16);
        assert_eq!(layout.vba_len(), 22);
        assert_eq!(layout.size(), 32);
    }

    /// Every constant against the platform header's own definition.
    #[test]
    #[cfg(windows)]
    fn matches_windows_variant() {
        use core::mem::{align_of, offset_of};
        use windows_sys::Win32::System::Variant::{VARIANT, VARIANT_0_0};
        assert_eq!(size_of::<VARIANT>(), VARIANT_SIZE);
        assert_eq!(align_of::<VARIANT>(), VARIANT_ALIGN);
        assert_eq!(offset_of!(VARIANT_0_0, vt), VT_OFFSET);
        assert_eq!(offset_of!(VARIANT_0_0, Anonymous), PAYLOAD_OFFSET);
        // BRECORD is the union arm that sets the payload size.
        let brecord = size_of::<windows_sys::Win32::System::Variant::VARIANT_0_0_0_0>();
        assert_eq!(brecord, 2 * POINTER_SLOT_SIZE);
        assert_eq!(PAYLOAD_OFFSET + POINTER_SLOT_SIZE, RECINFO_OFFSET);
        // DECIMAL overlays the whole header and the first eight payload bytes.
        assert_eq!(size_of::<windows_sys::Win32::Foundation::DECIMAL>(), 16);
        assert_eq!(VT_BYREF, windows_sys::Win32::System::Variant::VT_BYREF);
        assert_eq!(VT_ARRAY, windows_sys::Win32::System::Variant::VT_ARRAY);
        assert_eq!(
            VT_TYPEMASK,
            windows_sys::Win32::System::Variant::VT_TYPEMASK
        );
    }
}
