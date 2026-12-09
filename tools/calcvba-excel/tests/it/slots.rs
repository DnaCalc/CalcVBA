//! The XLL's worksheet function exports called as Excel calls them: through the Windows x64
//! calling convention, with as many arguments as the function was registered with (cvr1
//! finding 1: an export declared with 255 parameters read stack its caller never wrote when
//! Excel registered fewer).

use std::cell::RefCell;

use calcvba_excel::slots::{ENTRIES, SLOTS, calcvba_udf_probe, set_handler};
use calcvba_excel::xloper::Xloper12;

type P = *const Xloper12;
type R = *mut Xloper12;

include!(concat!(env!("OUT_DIR"), "/slot_calls.rs"));

/// A slot index and the argument addresses its handler saw.
type Seen = (usize, Vec<usize>);

thread_local! {
    /// How many arguments the next call passes, and what the handler saw.
    static CALL: RefCell<(usize, Vec<Seen>)> = const { RefCell::new((0, Vec::new())) };
}

/// Records the slot index and the arguments, as many as the call passed.
///
/// # Safety
/// `args` holds that many argument pointers.
unsafe fn record(index: usize, args: *const P) -> R {
    CALL.with(|call| {
        let mut call = call.borrow_mut();
        let width = call.0;
        // SAFETY: per the caller.
        let seen = (0..width)
            .map(|i| unsafe { *args.add(i) } as usize)
            .collect();
        call.1.push((index, seen));
    });
    (0x7000 + index) as R
}

/// Each export passes on exactly the arguments it was called with, for every width from none
/// through those in registers and on the stack to Excel's 255, and returns the handler's
/// result: the slot index reaches the handler, and nothing past the last argument is read.
#[test]
fn an_export_passes_on_the_arguments_it_was_called_with_at_every_width() {
    set_handler(record);
    assert_eq!(SLOTS.len(), 1024);
    assert_eq!(ENTRIES.len(), 1024);
    let args: [P; 255] = std::array::from_fn(|i| (0x1000 + 16 * i) as P);
    let expected = |width: usize| (0..width).map(|i| 0x1000 + 16 * i).collect::<Vec<_>>();
    let mut calls = Vec::new();
    for (slot, width) in [
        (0, 0),
        (1, 1),
        (2, 3),
        (3, 4),
        (4, 5),
        (5, 6),
        (511, 127),
        (1022, 254),
        (1023, 255),
    ] {
        CALL.with(|call| call.borrow_mut().0 = width);
        let entry = ENTRIES[slot];
        // SAFETY: an export called with `width` argument pointers, which `record` does not
        // dereference.
        let result = unsafe {
            match width {
                0 => call_entry_0(entry, &[]),
                1 => call_entry_1(entry, &[args[0]]),
                3 => call_entry_3(entry, args[..3].try_into().unwrap()),
                4 => call_entry_4(entry, args[..4].try_into().unwrap()),
                5 => call_entry_5(entry, args[..5].try_into().unwrap()),
                6 => call_entry_6(entry, args[..6].try_into().unwrap()),
                127 => call_entry_127(entry, args[..127].try_into().unwrap()),
                254 => call_entry_254(entry, args[..254].try_into().unwrap()),
                _ => call_entry_255(entry, &args),
            }
        };
        assert_eq!(result as usize, 0x7000 + slot, "slot {slot}");
        calls.push((slot, expected(width)));
    }
    // The width probe's export: an index past every slot, which no function has.
    CALL.with(|call| call.borrow_mut().0 = 1);
    // SAFETY: as above.
    let result = unsafe { call_entry_1(calcvba_udf_probe, &[args[0]]) };
    assert_eq!(result as usize, 0x7000 + u32::MAX as usize);
    calls.push((u32::MAX as usize, expected(1)));
    let seen = CALL.with(|call| std::mem::take(&mut call.borrow_mut().1));
    assert_eq!(seen, calls);
}
