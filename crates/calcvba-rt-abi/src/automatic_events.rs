//! Canonical owning subscription state, retained by the session event fabric.
use calcvba_host_api::object::EventSubscription;
use calcvba_runtime::{ObjectRef, Variant};
use std::collections::HashMap;

pub type BindingKey = (usize, i32, i32);
pub struct AutomaticBinding {
    /// Released before Class_Terminate; source/subscriptions survive that body.
    pub owner: Option<ObjectRef>,
    pub source: Variant,
    pub subscriptions: Vec<EventSubscription>,
    pub generation: u64,
}
#[derive(Default)]
pub struct AutomaticEventState {
    pub forms: HashMap<(usize, usize), std::rc::Rc<FormRegistration>>,
    pub bindings: HashMap<BindingKey, AutomaticBinding>,
    pub next_generation: u64,
}

/// Bind a fresh instance to the default window or a new host window. The host
/// session owns handler selection and the subscriptions for each generation.
pub type BindForm = std::rc::Rc<dyn Fn(&ObjectRef, bool) -> Result<(), i32>>;
pub struct FormRegistration {
    pub terminate: Option<usize>,
    pub bind: BindForm,
    pub retire: std::rc::Rc<dyn Fn(&ObjectRef)>,
}

impl AutomaticEventState {
    /// UserForms and the subscription each hold one private reference. A
    /// default also has a singleton root. A modeless window outlives its last
    /// VBA reference while visible. Return one owner at a time so Terminate
    /// can still acquire another form before it is considered for release.
    pub fn unreferenced_form(&self) -> Option<(ObjectRef, std::rc::Rc<FormRegistration>)> {
        use calcvba_runtime::ObjectRefExt;
        if self.forms.is_empty() {
            return None;
        }
        self.bindings
            .iter()
            .find_map(|(&(unit, _, binding), entry)| {
                let owner = entry.owner.as_ref()?;
                if binding != i32::MIN + owner.route_key() || owner.strong_count() != 2 {
                    return None;
                }
                let form = self.forms.get(&(unit, owner.route_key() as usize))?;
                let host =
                    calcvba_host_api::HostObject::from_object_ref(&entry.source.as_object_ref()?)?;
                (!host.user_form_visible()).then(|| (owner.clone(), form.clone()))
            })
    }
}
