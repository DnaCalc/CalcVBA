//! The global heap behind GlobalAlloc, GlobalLock, GlobalUnlock, GlobalSize and GlobalFree, as
//! the Win32 reference describes it (dc-8svfs.7): the memory objects VBA code builds to hand
//! text to the clipboard or to keep bytes outside its own variables.
use std::collections::BTreeMap;

const GMEM_MOVEABLE: u32 = 0x0002;
const GMEM_ZEROINIT: u32 = 0x0040;
/// The flags the reference says are ignored (16-bit Windows): GMEM_NOCOMPACT, GMEM_NODISCARD,
/// GMEM_DISCARDABLE, GMEM_NOT_BANKED, GMEM_SHARE/GMEM_DDESHARE, GMEM_NOTIFY, GMEM_LOWER.
const GMEM_IGNORED: u32 = 0x0010 | 0x0020 | 0x0100 | 0x1000 | 0x2000 | 0x4000;

pub(super) const ERROR_INVALID_HANDLE: i32 = 6;
const ERROR_INVALID_PARAMETER: i32 = 87;
pub(super) const ERROR_NOT_ENOUGH_MEMORY: i32 = 8;
pub(super) const ERROR_DISCARDED: i32 = 157;
pub(super) const ERROR_NOT_LOCKED: i32 = 158;

/// One memory object. A fixed object's handle is the address of its bytes; a movable object's
/// handle is the address of `ticket`, which is no part of its bytes.
#[derive(Debug)]
struct Block {
    /// At least one byte, so that every object has an address of its own.
    bytes: Box<[u8]>,
    /// The size reported by GlobalSize (one byte for an empty fixed block).
    size: usize,
    /// Kept alive for its address alone.
    ticket: Option<Box<u8>>,
    locks: u32,
}

impl Block {
    fn movable(&self) -> bool {
        self.ticket.is_some()
    }

    fn address(&mut self) -> usize {
        self.bytes.as_mut_ptr() as usize
    }
}

/// `size` bytes of zero, or `None` where there are not so many. Nothing writes the zeros: an Intel Mac
/// promises more memory than it has, and ends a program that then uses it.
fn zeroed(size: usize) -> Option<Box<[u8]>> {
    /// No machine has as much. Windows refuses what its memory and page file cannot hold.
    const MOST: usize = (1_u64 << 40) as usize;
    if MOST != 0 && size > MOST {
        return None;
    }
    let layout = std::alloc::Layout::array::<u8>(size)
        .ok()
        .filter(|layout| layout.size() > 0)?;
    // SAFETY: the layout is not empty.
    let start = unsafe { std::alloc::alloc_zeroed(layout) };
    if start.is_null() {
        return None;
    }
    // SAFETY: the allocator gave `size` bytes of zero for the layout that a boxed slice has.
    Some(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(start, size)) })
}

/// What GlobalUnlock answers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Unlocked {
    /// A fixed object: TRUE.
    Fixed,
    /// Still locked: nonzero.
    StillLocked,
    /// The last lock is gone: zero, with NO_ERROR.
    Free,
}

/// The memory objects of one host, by handle.
#[derive(Debug, Default)]
pub(super) struct GlobalHeap {
    blocks: BTreeMap<usize, Block>,
}

impl GlobalHeap {
    /// GlobalAlloc: the handle or the Win32 error. Excel 20625 (heap1) returns
    /// ERROR_INVALID_PARAMETER for unknown flags.
    pub(super) fn alloc(&mut self, flags: u32, size: usize) -> Result<usize, i32> {
        if flags & !(GMEM_MOVEABLE | GMEM_ZEROINIT | GMEM_IGNORED) != 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let movable = flags & GMEM_MOVEABLE != 0;
        let size = if movable { size } else { size.max(1) };
        // The bytes are zero whether or not GMEM_ZEROINIT asks: without it Windows leaves them
        // as they were, which a program cannot rely on.
        let bytes = zeroed(size.max(1)).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        let mut block = Block {
            bytes,
            size,
            ticket: movable.then(|| Box::new(0)),
            locks: 0,
        };
        let handle = match &block.ticket {
            Some(ticket) => (&raw const **ticket) as usize,
            None => block.address(),
        };
        self.blocks.insert(handle, block);
        Ok(handle)
    }

    /// GlobalLock: the address of the object's first byte. A movable object counts the lock; a
    /// movable object of no bytes is discarded and has no address.
    pub(super) fn lock(&mut self, handle: usize) -> Result<usize, i32> {
        let block = self.blocks.get_mut(&handle).ok_or(ERROR_INVALID_HANDLE)?;
        if block.movable() {
            if block.size == 0 {
                return Err(ERROR_DISCARDED);
            }
            block.locks = block.locks.saturating_add(1);
        }
        Ok(block.address())
    }

    /// GlobalUnlock.
    pub(super) fn unlock(&mut self, handle: usize) -> Result<Unlocked, i32> {
        let block = self.blocks.get_mut(&handle).ok_or(ERROR_INVALID_HANDLE)?;
        if !block.movable() {
            return Ok(Unlocked::Fixed);
        }
        match block.locks {
            0 => Err(ERROR_NOT_LOCKED),
            1 => {
                block.locks = 0;
                Ok(Unlocked::Free)
            }
            _ => {
                block.locks -= 1;
                Ok(Unlocked::StillLocked)
            }
        }
    }

    /// GlobalSize: the object's reported size; zero for a discarded object.
    pub(super) fn size(&self, handle: usize) -> Result<usize, i32> {
        self.blocks
            .get(&handle)
            .map(|block| block.size)
            .ok_or(ERROR_INVALID_HANDLE)
    }

    /// GlobalFree: the object is gone, locked or not.
    pub(super) fn free(&mut self, handle: usize) -> Result<(), i32> {
        match self.blocks.remove(&handle) {
            Some(_) => Ok(()),
            None => Err(ERROR_INVALID_HANDLE),
        }
    }
}

impl super::StandardHostServices {
    /// Runs `call` on this host's global heap; `None` when the heap is in use.
    pub(super) fn with_global_heap<T>(&self, call: impl FnOnce(&mut GlobalHeap) -> T) -> Option<T> {
        self.dynlink_state
            .try_borrow_mut()
            .ok()
            .map(|mut state| call(&mut state.global_heap))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fixed_object_is_its_own_address_and_a_movable_one_counts_its_locks() {
        let mut heap = GlobalHeap::default();
        let fixed = heap.alloc(GMEM_ZEROINIT, 16).unwrap();
        assert_eq!(heap.lock(fixed), Ok(fixed));
        assert_eq!(heap.unlock(fixed), Ok(Unlocked::Fixed));
        assert_eq!(heap.size(fixed), Ok(16));

        let movable = heap.alloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 5).unwrap();
        let address = heap.lock(movable).unwrap();
        assert_ne!(address, movable);
        assert_eq!(heap.lock(movable), Ok(address));
        assert_eq!(heap.unlock(movable), Ok(Unlocked::StillLocked));
        assert_eq!(heap.unlock(movable), Ok(Unlocked::Free));
        assert_eq!(heap.unlock(movable), Err(ERROR_NOT_LOCKED));
        assert_eq!(heap.size(movable), Ok(5));

        assert_eq!(heap.free(movable), Ok(()));
        assert_eq!(heap.free(movable), Err(ERROR_INVALID_HANDLE));
        assert_eq!(heap.lock(movable), Err(ERROR_INVALID_HANDLE));
        assert_eq!(heap.size(movable), Err(ERROR_INVALID_HANDLE));
        assert_eq!(heap.free(fixed), Ok(()));
    }

    #[test]
    fn empty_blocks_and_unknown_flags_match_excel_heap1() {
        let mut heap = GlobalHeap::default();
        let empty = heap.alloc(GMEM_MOVEABLE, 0).unwrap();
        assert_eq!(heap.lock(empty), Err(ERROR_DISCARDED));
        assert_eq!(heap.size(empty), Ok(0));
        // Two fixed objects of no bytes are still two objects.
        let first = heap.alloc(0, 0).unwrap();
        let second = heap.alloc(0, 0).unwrap();
        assert_ne!(first, second);
        assert_eq!(heap.size(first), Ok(1));
        assert_eq!(heap.alloc(0x0001, 4), Err(ERROR_INVALID_PARAMETER));
        assert_eq!(heap.alloc(0x8000, 4), Err(ERROR_INVALID_PARAMETER));
        assert_eq!(heap.alloc(0, usize::MAX), Err(ERROR_NOT_ENOUGH_MEMORY));
    }
}
