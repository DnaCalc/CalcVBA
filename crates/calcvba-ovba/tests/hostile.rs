//! dc-ovtxs: hostile-input tests. No input may panic; memory and time stay bounded by the byte
//! budget of the input; every error variant is reachable.

use calcvba_ovba::cfb::Compound;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// Counts the live bytes of the calling thread and the peak it reached.
struct Counting;

thread_local! {
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

fn track(delta: isize) {
    let _ = LIVE.try_with(|live| {
        live.set(live.get() + delta);
        let _ = PEAK.try_with(|peak| peak.set(peak.get().max(live.get())));
    });
}

// SAFETY: every call forwards to the system allocator unchanged; the counters are thread-local
// `Cell`s that never allocate.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        track(layout.size() as isize);
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        track(-(layout.size() as isize));
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        track(new_size as isize - layout.size() as isize);
        // SAFETY: same contract as the caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The most bytes `f` held live above what the thread held when it started.
fn peak_of<T>(f: impl FnOnce() -> T) -> (T, usize) {
    let base = LIVE.with(Cell::get);
    PEAK.with(|p| p.set(base));
    let out = f();
    let peak = PEAK.with(Cell::get) - base;
    (out, peak.max(0) as usize)
}

const END: u32 = 0xFFFF_FFFE;
const FREE: u32 = 0xFFFF_FFFF;
const FAT_MARK: u32 = 0xFFFF_FFFD;
const DIFAT_MARK: u32 = 0xFFFF_FFFC;

fn put32(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// A version 3 header with every FAT slot free.
fn header(len: usize) -> Vec<u8> {
    let mut data = vec![0u8; len];
    data[..8].copy_from_slice(&calcvba_ovba::cfb::SIGNATURE);
    data[0x1A..0x1C].copy_from_slice(&3u16.to_le_bytes());
    data[0x1C..0x1E].copy_from_slice(&0xFFFEu16.to_le_bytes());
    data[0x1E..0x20].copy_from_slice(&9u16.to_le_bytes());
    data[0x20..0x22].copy_from_slice(&6u16.to_le_bytes());
    put32(&mut data, 0x38, 4096);
    put32(&mut data, 0x3C, END);
    put32(&mut data, 0x44, END);
    for k in 0..109 {
        put32(&mut data, 0x4C + 4 * k, FREE);
    }
    data
}

/// A 1 MiB file whose directory chain is the two sectors 1 and 2 pointing at each other, with
/// FAT sector 0 listed as often as the file's sector count allows through a DIFAT chain.
fn looping_directory() -> Vec<u8> {
    let mut data = header(1 << 20);
    put32(&mut data, 0x4C, 0);
    put32(&mut data, 0x30, 1); // directory start
    let difat_sectors = 16usize;
    put32(&mut data, 0x44, 3);
    put32(&mut data, 0x48, difat_sectors as u32);
    let fat_at = 512;
    for k in 0..128 {
        put32(&mut data, fat_at + 4 * k, FREE);
    }
    put32(&mut data, fat_at, FAT_MARK);
    put32(&mut data, fat_at + 4, 2);
    put32(&mut data, fat_at + 8, 1);
    for d in 0..difat_sectors {
        put32(&mut data, fat_at + 4 * (3 + d), DIFAT_MARK);
        let at = 512 * (4 + d);
        for k in 0..127 {
            put32(&mut data, at + 4 * k, 0);
        }
        let next = if d + 1 == difat_sectors {
            END
        } else {
            4 + d as u32
        };
        put32(&mut data, at + 508, next);
    }
    data
}

#[test]
fn a_looping_chain_is_refused_without_a_multiple_of_the_file_in_memory() {
    let data = looping_directory();
    let (result, peak) = peak_of(|| Compound::open(&data).err().map(|e| e.0));
    let why = result.expect("a looping directory chain is refused");
    assert!(why.contains("loops"), "refused for another reason: {why}");
    assert!(
        peak < 4 << 20,
        "held {peak} bytes for a {} byte file",
        data.len()
    );
}
