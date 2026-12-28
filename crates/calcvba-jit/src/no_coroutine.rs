//! Windows on ARM: `corosensei` has no stacks for it, so a run cannot park ([`crate::waiting`]) and a host call waits
//! where it is, as in a browser without them.

pub(crate) enum Coroutine {}

pub(crate) fn available() -> bool {
    false
}

pub(crate) fn stack_low() -> Option<usize> {
    None
}

impl Coroutine {
    pub(crate) fn new(_body: Box<dyn FnOnce()>) -> Option<Self> {
        None
    }

    pub(crate) fn resume(&mut self) -> bool {
        match *self {}
    }
}

pub(crate) fn park() {
    unreachable!("no coroutine runs");
}
