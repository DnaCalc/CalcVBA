//! A registered host form outlives its loaded VBA default instance. The host
//! owns the window and raises its events. All calls stay on the VBA thread.
use crate::{Fault, TypedClassContext, host_entry::host_form_lifecycle};
use calcvba_bundle::NativeImplId;
use calcvba_host_api::TypedContext;
use calcvba_runtime::{ObjectRefExt, Variant};

impl TypedClassContext {
    /// Called on a miss in the canonical default-instance map.
    ///
    /// # Safety
    /// The caller leases this session's maps, allocator and library on the
    /// owning thread. No borrow of any of them may span a host callback.
    pub unsafe fn load_user_form(
        &self,
        unit: usize,
        class: usize,
        context: &mut TypedContext,
    ) -> Result<Variant, Fault> {
        let form = self
            .automatic
            .borrow()
            .forms
            .get(&(unit, class))
            .cloned()
            .ok_or_else(|| Fault::standard(91))?;
        // SAFETY: the session leases these short accesses. Publish before
        // Initialize so references to the form in its own code see Me.
        let owner = unsafe { self.allocate(unit, class, false) }.map_err(Fault::standard)?;
        let value = Variant::from_object_ref(owner.clone());
        // SAFETY: the canonical map is leased until the assignment ends.
        unsafe {
            self.set_predeclared(unit, class, value.clone())
                .map_err(Fault::standard)?;
        }
        let result = (form.bind)(&owner).map_err(Fault::standard).and_then(|()| {
            host_form_lifecycle(NativeImplId::Load, std::slice::from_ref(&value), context)
                .ok_or_else(|| Fault::standard(361))?
                .map_err(|fault| Fault::described(fault.number, fault.description))
        });
        if let Err(fault) = result {
            (form.retire)(&owner);
            return Err(fault);
        }
        Ok(value)
    }
}

/// A named form has already loaded on first reference. The host returns
/// Boolean False from Unload if QueryClose cancelled it.
pub fn form_statement(
    events: &std::cell::RefCell<crate::automatic_events::AutomaticEventState>,
    id: NativeImplId,
    argv: &[Variant],
    context: &mut TypedContext,
) -> Option<Result<Variant, calcvba_host_api::TypedFault>> {
    if !matches!(id, NativeImplId::Load | NativeImplId::Unload) {
        return None;
    }
    let owner = argv.first()?.as_object_ref()?;
    if !owner.is_project_instance() {
        return host_form_lifecycle(id, argv, context);
    }
    let unit = owner.bundle_id() as usize;
    let class = owner.route_key() as usize;
    let Some(form) = events.borrow().forms.get(&(unit, class)).cloned() else {
        return host_form_lifecycle(id, argv, context);
    };
    if id == NativeImplId::Load {
        return Some(Ok(Variant::empty()));
    }
    let result = host_form_lifecycle(id, argv, context)?;
    if let Ok(value) = &result
        && value.as_bool() != Some(false)
    {
        (form.retire)(&owner);
    }
    Some(result)
}
