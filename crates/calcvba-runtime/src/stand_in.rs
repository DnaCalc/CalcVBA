//! Objects of another project.
//!
//! An instance of a project's class runs only in the session that made it. When a host hands one to
//! another project (`Application.Run`), that project holds the instance itself, so `Is`,
//! collections and arrays need nothing special, and a stand-in answers the calls it makes: an
//! object of the host that sends each one to the session of the instance.
use crate::object_ref::{ObjectRef, ObjectRefExt};
use core::cell::Cell;

/// Gives the object that answers for an instance of another project.
pub type StandIns = fn(&ObjectRef) -> Option<ObjectRef>;

thread_local! {
    static STAND_INS: Cell<Option<StandIns>> = const { Cell::new(None) };
}

/// Sets who answers for the instances of other projects on this thread. Until a host does so, no
/// instance may leave its project, and no call looks for one that did.
pub fn set_stand_ins(stand_ins: Option<StandIns>) {
    STAND_INS.set(stand_ins);
}

/// Whether instances may leave their project on this thread.
pub fn has_stand_ins() -> bool {
    STAND_INS.get().is_some()
}

/// Whether an instance of the session `owner` is one of another project for the running code.
#[inline]
pub(crate) fn is_foreign_owner(owner: u64) -> bool {
    STAND_INS.get().is_some() && owner != crate::object_owner::RuntimeObjectOwner::current_id()
}

/// Whether another session than the current one made `object`, an instance of a project's class, whether or not
/// something stands in for it. A `Collection` belongs to nobody.
pub fn of_another_session(object: &ObjectRef) -> bool {
    object.route_key() >= 0
        && object.object_owner_id() != Some(crate::object_owner::RuntimeObjectOwner::current_id())
}

/// Whether `object` is an instance that another project made. A `Collection` and the library's own
/// objects, whose route keys are negative, belong to nobody.
pub fn is_foreign(object: &ObjectRef) -> bool {
    STAND_INS.get().is_some()
        && object.is_project_instance()
        && !object.is_nothing_placeholder()
        && object.route_key() >= 0
        && object.object_owner_id().is_some_and(is_foreign_owner)
}

/// What answers for `object` when another project made it.
pub fn stand_in(object: &ObjectRef) -> Option<ObjectRef> {
    if is_foreign(object) {
        STAND_INS.get()?(object)
    } else {
        None
    }
}
