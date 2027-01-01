//! The text on the Windows clipboard.
use std::time::Duration;
use windows_sys::Win32::{
    Foundation::{GlobalFree, HANDLE},
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
            OpenClipboard, SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
        Ole::CF_UNICODETEXT,
    },
};

/// The clipboard, open for this thread until dropped.
struct Open;

impl Open {
    /// Another program holds the clipboard for a moment after each copy, so this tries again for
    /// a tenth of a second.
    fn new() -> Option<Self> {
        for attempt in 0..10 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            // SAFETY: a null window opens the clipboard for the thread; the drop closes it.
            if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                return Some(Self);
            }
        }
        None
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: this thread opened the clipboard.
        unsafe { CloseClipboard() };
    }
}

/// A number that changes with each change of the clipboard by any program.
pub(super) fn sequence() -> u32 {
    // SAFETY: the call has no preconditions.
    unsafe { GetClipboardSequenceNumber() }
}

/// The text held, if any. The outer `None`: the clipboard did not open.
pub(super) fn text() -> Option<Option<Vec<u16>>> {
    let _open = Open::new()?;
    // SAFETY: the clipboard is open; the block it gives stays its own and valid until it is
    // closed, and is read within its size while locked.
    unsafe {
        let block: HANDLE = GetClipboardData(CF_UNICODETEXT as u32);
        if block.is_null() {
            return Some(None);
        }
        let units = GlobalLock(block).cast::<u16>();
        if units.is_null() {
            return Some(None);
        }
        let held = std::slice::from_raw_parts(units, GlobalSize(block) / 2);
        let end = held.iter().position(|&unit| unit == 0);
        let text = held[..end.unwrap_or(held.len())].to_vec();
        GlobalUnlock(block);
        Some(Some(text))
    }
}

/// Makes `text` all the clipboard holds. `None`: it did not take it.
pub(super) fn set_text(text: Option<&[u16]>) -> Option<()> {
    let _open = Open::new()?;
    // SAFETY: the clipboard is open. The block holds the text and its closing zero, is written
    // while locked, and belongs to the clipboard once that takes it, else is freed here.
    unsafe {
        if EmptyClipboard() == 0 {
            return None;
        }
        let Some(text) = text else { return Some(()) };
        let block = GlobalAlloc(GMEM_MOVEABLE, (text.len() + 1) * 2);
        if block.is_null() {
            return None;
        }
        let units = GlobalLock(block).cast::<u16>();
        if !units.is_null() {
            units.copy_from_nonoverlapping(text.as_ptr(), text.len());
            units.add(text.len()).write(0);
            GlobalUnlock(block);
            if !SetClipboardData(CF_UNICODETEXT as u32, block).is_null() {
                return Some(());
            }
        }
        GlobalFree(block);
        None
    }
}
