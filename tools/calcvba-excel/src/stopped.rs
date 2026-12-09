//! What Excel's calculation thread does with its messages while a worksheet function is
//! stopped in the debugger: the XLL's pump ([`crate::xll`]) takes every message from the
//! thread's queue and does what [`while_stopped`] says.
//!
//! With the VBE stopped in a recalculation (dba1 D1 b), Excel paints and answers UI Automation,
//! but keyboard input does nothing: a posted arrow key did not move the selection, typing
//! started no edit, and neither was acted on once the stop ended (Excel's move after the Enter
//! that started the recalculation went one row down from where UI Automation had put the
//! cursor). The mouse wheel did not scroll and was not acted on after F5 either, while a click
//! moved the cell cursor (xll1 X5). So the pump drops keyboard and mouse wheel messages (the
//! horizontal wheel with the vertical one); every other message reaches its window.

/// `WM_QUIT`.
pub const WM_QUIT: u32 = 0x0012;
/// `WM_KEYFIRST`: `WM_KEYDOWN`.
pub const WM_KEYFIRST: u32 = 0x0100;
/// `WM_KEYLAST`: `WM_UNICHAR`. The range holds `WM_KEYUP`, `WM_CHAR`, `WM_DEADCHAR` and their
/// `WM_SYS*` forms.
pub const WM_KEYLAST: u32 = 0x0109;
/// `WM_MOUSEWHEEL`.
pub const WM_MOUSEWHEEL: u32 = 0x020A;
/// `WM_MOUSEHWHEEL`.
pub const WM_MOUSEHWHEEL: u32 = 0x020E;

/// What the stopped call's pump does with a message it took from the thread's queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pumped {
    /// Translate and dispatch it to its window.
    Dispatch,
    /// Keyboard and mouse wheel input: drop it, as Excel does while the VBE is stopped in a
    /// recalculation.
    Drop,
    /// `WM_QUIT`: stop pumping and post it again once the stopped call returns.
    Quit,
}

/// What the pump does with `message` while a worksheet function is stopped.
pub fn while_stopped(message: u32) -> Pumped {
    match message {
        WM_QUIT => Pumped::Quit,
        WM_KEYFIRST..=WM_KEYLAST | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => Pumped::Drop,
        _ => Pumped::Dispatch,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_input_is_dropped_while_a_worksheet_function_is_stopped() {
        // WM_KEYDOWN, WM_KEYUP, WM_CHAR, WM_SYSKEYDOWN, WM_SYSCHAR, WM_UNICHAR (winuser.h).
        for message in [0x0100, 0x0101, 0x0102, 0x0104, 0x0106, 0x0109] {
            assert_eq!(while_stopped(message), Pumped::Drop, "{message:#06x}");
        }
    }

    #[test]
    fn the_mouse_wheel_is_dropped_while_a_worksheet_function_is_stopped() {
        // WM_MOUSEWHEEL (xll1 X5 c: ignored with the VBE stopped, and not acted on after F5),
        // WM_MOUSEHWHEEL.
        for message in [0x020A, 0x020E] {
            assert_eq!(while_stopped(message), Pumped::Drop, "{message:#06x}");
        }
    }

    #[test]
    fn painting_timers_mouse_and_posted_calls_reach_their_windows() {
        // WM_PAINT, WM_TIMER, WM_LBUTTONDOWN, WM_GETOBJECT, WM_USER, WM_APP + 0x0C5A (the
        // agent's wake-up), WM_NCLBUTTONDOWN.
        for message in [0x000F, 0x0113, 0x0201, 0x003D, 0x0400, 0x8C5A, 0x00A1] {
            assert_eq!(while_stopped(message), Pumped::Dispatch, "{message:#06x}");
        }
        assert_eq!(while_stopped(0x0012), Pumped::Quit);
    }
}
