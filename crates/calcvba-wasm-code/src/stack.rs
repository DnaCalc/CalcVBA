//! The memory that compiled code keeps its stack slots in.
//!
//! WebAssembly's own stack has no addresses. Slots whose address goes to a helper live here, and
//! the word at [`pointer_cell`] says how far the stack is used; it grows down. The engine does not
//! tell how much of its own stack is left either, so every call also takes [`CALL_BYTES`] here for
//! what it takes there.

use std::cell::Cell;

/// Taken by each call besides its slots.
pub(crate) const CALL_BYTES: u32 = 64;
const SIZE: usize = 2 << 20;

struct Region {
    pointer: Cell<u32>,
    low: usize,
}

thread_local! {
    static REGION: &'static Region = {
        let words = vec![0u128; SIZE / 16].leak();
        let low = words.as_ptr() as usize;
        Box::leak(Box::new(Region { pointer: Cell::new((low + SIZE) as u32), low }))
    };
}

/// The address of the word that holds the stack pointer.
pub(crate) fn pointer_cell() -> usize {
    REGION.with(|region| region.pointer.as_ptr() as usize)
}

/// The lowest address of the stack, and the lowest one in use.
pub fn bounds() -> (usize, usize) {
    REGION.with(|region| (region.low, region.pointer.get() as usize))
}
