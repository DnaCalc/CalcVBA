//! The memory that compiled code keeps its stack slots in.
//!
//! WebAssembly's own stack has no addresses. Slots whose address goes to a helper live here, and
//! the word at [`pointer_cell`] says how far the stack is used; it grows down.
//!
//! The engine does not tell how much of its own stack is left either, and going past its end stops
//! the program instead of raising error 28. So every call also takes [`charge`] here, for the
//! frame that the engine makes. V8 gives 984 KB of stack to a page or a worker. About 300 KB
//! of it stays free for the program itself and its helpers; [`ENGINE_BYTES`] are for frames.

use std::cell::Cell;
use wasm_encoder::ValType;

/// The part of the engine's stack that the frames of compiled code may take.
const ENGINE_BYTES: usize = 680 << 10;
/// One byte of the engine's stack counts as this many here, so that slots, which take none of it,
/// have room as well.
const SCALE: usize = 3;
/// Kept free for a frame that is made after its caller has checked: the JIT's own reserve.
const RESERVE: usize = 256 << 10;
const SIZE: usize = ENGINE_BYTES * SCALE + RESERVE;

/// A frame larger than this has to check for itself that it fits, because no caller knew its size.
const UNCHECKED_BYTES: usize = RESERVE / 2;

/// Whether a frame with slots of this size, and at most this many locals, is that large.
pub(crate) fn needs_check(slots: u32, locals: usize) -> bool {
    slots as usize + (48 + 8 * locals) * SCALE > UNCHECKED_BYTES
}

/// What a call takes for the engine's frame. V8's first compiler, which never leaves a local in
/// a register across a call, needs 4 bytes for an `i32`, 8 for the others and less than 48 for the
/// rest (measured with recursions of 13 to 120 locals).
pub(crate) fn charge(params: &[ValType], locals: &[ValType]) -> u32 {
    let size = |ty: &ValType| if *ty == ValType::I32 { 4 } else { 8 };
    let locals: usize = params.iter().chain(locals).map(size).sum();
    ((48 + locals) * SCALE) as u32
}

/// The stack in use. Compiled code knows the addresses of these words, so a run on a stack of its
/// own ([`Spare`]) exchanges what is in them.
struct Region {
    pointer: Cell<u32>,
    low: Cell<u32>,
}

thread_local! {
    static REGION: &'static Region = {
        let low = memory().leak().as_ptr() as u32;
        Box::leak(Box::new(Region { pointer: Cell::new(low + SIZE as u32), low: Cell::new(low) }))
    };
}

fn memory() -> Vec<u128> {
    // In debug builds a slot does not start with zeros, as it would only the first time.
    let start = if cfg!(debug_assertions) {
        u128::MAX / 3
    } else {
        0
    };
    vec![start; SIZE / 16]
}

/// Another stack for compiled code, or the one in use while this one took its place.
#[cfg(all(feature = "bindgen-host", target_family = "wasm"))]
pub(crate) struct Spare {
    pointer: u32,
    low: u32,
    _memory: Vec<u128>,
}

#[cfg(all(feature = "bindgen-host", target_family = "wasm"))]
impl Spare {
    pub(crate) fn new() -> Self {
        let memory = memory();
        let low = memory.as_ptr() as u32;
        Self {
            pointer: low + SIZE as u32,
            low,
            _memory: memory,
        }
    }

    pub(crate) fn exchange(&mut self) {
        REGION.with(|region| {
            self.pointer = region.pointer.replace(self.pointer);
            self.low = region.low.replace(self.low);
        });
    }
}

/// The address of the word that holds the stack pointer.
pub(crate) fn pointer_cell() -> usize {
    REGION.with(|region| region.pointer.as_ptr() as usize)
}

/// The address of the word that holds the lowest address of the stack.
pub(crate) fn low_cell() -> usize {
    REGION.with(|region| region.low.as_ptr() as usize)
}

/// The ends of the program's own stack in memory.
#[cfg(target_family = "wasm")]
pub(crate) fn main_stack() -> (usize, usize) {
    unsafe extern "C" {
        // The linker's own names for them.
        static __stack_low: u8;
        static __stack_high: u8;
    }
    (
        &raw const __stack_low as usize,
        &raw const __stack_high as usize,
    )
}

#[cfg(target_family = "wasm")]
thread_local! {
    /// The ends of the stack in memory that Rust uses at the moment, when it is another.
    pub(crate) static RUST: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

/// How much Rust takes of the program's stack in memory, and how much is left: nothing where the
/// code runs on neither stack.
#[cfg(target_family = "wasm")]
fn stack_in_memory() -> (usize, usize) {
    let (low, high) = RUST.get().unwrap_or_else(main_stack);
    let marker = 0u8;
    let here = std::ptr::addr_of!(marker) as usize;
    if !(low..=high).contains(&here) {
        return (0, 0);
    }
    (high - here, here - low)
}

/// Other platforms only translate code, in tests.
#[cfg(not(target_family = "wasm"))]
fn stack_in_memory() -> (usize, usize) {
    (0, usize::MAX)
}

/// The address below which the stack counts as nearly used up, and the lowest one in use.
///
/// A call that goes through Rust also takes the engine's stack there. How much is not known, but
/// it goes with what Rust takes of the program's stack in memory: 1.1 bytes for each one, in deep
/// recursions through objects and `CallByName`. The limit goes up by that much. The stack in
/// memory must not end either: with less than [`RESERVE`] of it left, no call fits.
pub fn bounds() -> (usize, usize) {
    let (used, left) = stack_in_memory();
    REGION.with(|region| {
        let limit = if left < RESERVE {
            usize::MAX
        } else {
            region.low.get() as usize + RESERVE + (used + used / 4) * SCALE
        };
        (limit, region.pointer.get() as usize)
    })
}
