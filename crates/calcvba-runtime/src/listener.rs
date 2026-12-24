//! A handle to an object whose WithEvents variables are connected.
//!
//! A connection does not keep its listener: the listener ends with its last reference in VBA. The
//! owner's termination queue then names it, so that the executor drops its connections.

use core::sync::atomic::Ordering;
use std::rc::{Rc, Weak};

use crate::object_ref::{CompatObjectBase, compat_add_ref, compat_owner_from_unknown};
use crate::{ObjectRef, ObjectRefExt, RawRuntimeIUnknown};

/// The route key under which an ended listener is queued; no class has it.
pub(crate) const ENDED_LISTENER: i32 = -1;

#[derive(Clone)]
pub struct Listener(Kind);

#[derive(Clone)]
enum Kind {
    /// An instance of the project, and the mark its box holds as long as it exists.
    Instance(*mut CompatObjectBase, Weak<()>),
    /// Another object, which has no queue to name its end in.
    Held(ObjectRef),
}

impl Listener {
    pub fn new(object: &ObjectRef) -> Self {
        if !object.is_project_instance() {
            return Self(Kind::Held(object.clone()));
        }
        let owner = compat_owner_from_unknown(object.raw_iunknown());
        // SAFETY: the private vtable proves the project box, which `object` keeps.
        let mark = unsafe { (*owner).listener.get_or_init(|| Rc::new(())) };
        Self(Kind::Instance(owner, Rc::downgrade(mark)))
    }

    /// The object, unless its last reference is gone.
    pub fn object(&self) -> Option<ObjectRef> {
        let (owner, mark) = match &self.0 {
            Kind::Instance(owner, mark) => (*owner, mark),
            Kind::Held(object) => return Some(object.clone()),
        };
        let _exists = mark.upgrade()?;
        // SAFETY: the mark is part of the box, so the box exists. Its last release happens on this
        // thread or, from another one, only queues the box for this thread to free.
        unsafe {
            if (*owner).ref_count.load(Ordering::Acquire) == 0 {
                return None;
            }
            let unknown = owner.cast::<RawRuntimeIUnknown>();
            compat_add_ref(unknown.cast());
            ObjectRef::from_raw_iunknown_owned(unknown)
        }
    }
}
