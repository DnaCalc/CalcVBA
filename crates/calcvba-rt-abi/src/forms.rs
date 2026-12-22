//! A registered host form outlives its loaded VBA instances. The host
//! owns the window and raises its events. All calls stay on the VBA thread.
use crate::{Fault, TypedClassContext, host_entry::host_form_lifecycle};
use calcvba_bundle::NativeImplId;
use calcvba_host_api::TypedContext;
use calcvba_runtime::{ObjectRefExt, Variant};

impl TypedClassContext {
    pub fn is_user_form(&self, unit: usize, class: usize) -> bool {
        self.automatic.borrow().forms.contains_key(&(unit, class))
    }

    /// UserForms.Add resolves only registered forms of the entry project.
    pub fn user_form_class(&self, args: &[Variant]) -> Result<(usize, usize), Fault> {
        let [name] = args else {
            return Err(Fault::standard(450));
        };
        let name = name.as_bstr().ok_or_else(|| Fault::standard(424))?.as_str();
        let unit = self
            .descriptors
            .len()
            .checked_sub(1)
            .ok_or_else(|| Fault::standard(424))?;
        let class = self.descriptors[unit]
            .iter()
            .position(|d| d.name.eq_ignore_ascii_case(&name))
            .filter(|class| self.is_user_form(unit, *class))
            .ok_or_else(|| Fault::standard(424))?;
        Ok((unit, class))
    }

    /// Called on a default-instance miss, New or UserForms.Add.
    ///
    /// # Safety
    /// The caller leases this session's maps, allocator and library on the
    /// owning thread. No borrow of any of them may span a host callback.
    pub unsafe fn load_user_form(
        &self,
        unit: usize,
        class: usize,
        default: bool,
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
        if default {
            // SAFETY: exclusive for this short map update.
            unsafe {
                self.set_predeclared(unit, class, value.clone())
                    .map_err(Fault::standard)?;
            }
        }
        let result = (form.bind)(&owner, default)
            .map_err(Fault::standard)
            .and_then(|()| {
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
