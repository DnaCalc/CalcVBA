//! dc-a7niy: Variant bugs claimed by the architecture review (dc-qgjfq).

use calcvba_automation::{Variant, WIRE_SIZE};

/// The wire form of a cell with `vt` and an 8-byte payload.
fn wire(vt: u16, payload: u64) -> [u8; WIRE_SIZE] {
    let mut bytes = [0u8; WIRE_SIZE];
    bytes[..2].copy_from_slice(&vt.to_le_bytes());
    bytes[8..16].copy_from_slice(&payload.to_le_bytes());
    bytes
}

#[test]
fn untrusted_wire_bytes_cannot_forge_a_byref_pointer() {
    // VT_BYREF | VT_I4 pointing at address 8: cloning the Variant would read from it.
    assert!(Variant::from_wire_bytes(wire(0x4003, 8)).is_err());
    // VT_BYREF | VT_ARRAY | VT_VARIANT
    assert!(Variant::from_wire_bytes(wire(0x6000 | 0x000C, 8)).is_err());
}

#[test]
fn plain_scalar_wire_bytes_still_decode() {
    let v = Variant::from_wire_bytes(wire(0x0003, 41)).unwrap();
    assert_eq!(v.clone().as_i32(), Some(41));
}
