//! Canonical owning subscription state, retained by the session event fabric.
use calcvba_host_api::object::EventSubscription;
use calcvba_runtime::{ObjectRef, ObjectRefExt, Variant};
use std::collections::HashMap;

pub type BindingKey = (usize, i32, i32);
/// The reference a subscription holds on the instance whose variable it serves. The instance
/// counts these, and tells the running program when a release leaves only them
/// ([`ObjectRefExt::add_event_hold`]).
pub struct EventHold(ObjectRef);
impl EventHold {
    pub fn new(owner: ObjectRef) -> Self {
        owner.add_event_hold();
        Self(owner)
    }
}
impl std::ops::Deref for EventHold {
    type Target = ObjectRef;
    fn deref(&self) -> &ObjectRef {
        &self.0
    }
}
impl Drop for EventHold {
    fn drop(&mut self) {
        self.0.drop_event_hold();
    }
}

pub struct AutomaticBinding {
    /// Released before Class_Terminate; source/subscriptions survive that body.
    pub owner: Option<EventHold>,
    pub source: Variant,
    pub subscriptions: Vec<EventSubscription>,
    pub generation: u64,
}
#[derive(Default)]
pub struct AutomaticEventState {
    pub forms: HashMap<(usize, usize), std::rc::Rc<FormRegistration>>,
    pub bindings: HashMap<BindingKey, AutomaticBinding>,
    pub next_generation: u64,
    /// Set by the host session, for a WithEvents variable set on the general route.
    pub bind: Option<BindSource>,
    /// Whether a WithEvents variable ever got a source here (not only documents and forms).
    pub variables: bool,
}

/// Subscribe a WithEvents variable of `owner` in a project unit to a source of the host's own
/// object model: unit, owner, binding, source and the unit's program.
pub type BindSource = std::rc::Rc<
    dyn Fn(usize, ObjectRef, i32, Variant, &calcvba_ir::CalcProgram) -> Result<(), i32>,
>;

/// Bind a fresh instance to the default window or a new host window. The host
/// session owns handler selection and the subscriptions for each generation.
pub type BindForm = std::rc::Rc<dyn Fn(&ObjectRef, bool) -> Result<(), i32>>;
pub struct FormRegistration {
    pub terminate: Option<usize>,
    pub bind: BindForm,
    pub retire: std::rc::Rc<dyn Fn(&ObjectRef)>,
}

impl AutomaticEventState {
    /// Subscribes a WithEvents variable to an object of the host's own model, as the typed route
    /// does. `false`: the source is Nothing, another project's object or an outside one, or no
    /// host session serves this run; the variable then has no subscription here.
    pub fn subscribe(
        state: &std::cell::RefCell<Self>,
        (unit, owner, binding): (usize, &ObjectRef, i32),
        source: &Variant,
        program: &calcvba_ir::CalcProgram,
    ) -> Result<bool, crate::Fault> {
        // A document module or form raises its host's events as that object, and those its own
        // code declares as an instance of the project.
        let hosts_events = || {
            let mut routes = program.event_routes.iter();
            routes.any(|route| route.binding == binding && route.native.is_some())
        };
        let own = source.as_object_ref().is_some_and(|object| {
            crate::outside::host_object(&object).is_some()
                && (!object.is_project_instance() || hosts_events())
        });
        let bind = state.borrow().bind.clone();
        let (true, Some(bind)) = (own, bind) else {
            Self::unsubscribe(state, (unit, owner.raw(), binding));
            return Ok(false);
        };
        bind(unit, owner.clone(), binding, source.clone(), program)
            .map_err(|number| crate::Fault::new(number, crate::default_error_message(number)))?;
        Ok(true)
    }
    /// Ends a WithEvents variable's subscription. Dropping it is a host call.
    pub fn unsubscribe(state: &std::cell::RefCell<Self>, key: BindingKey) {
        let held = state.borrow_mut().bindings.remove(&key);
        drop(held);
    }
    /// Ends each subscription of an instance's WithEvents variables.
    pub fn unsubscribe_owner(state: &std::cell::RefCell<Self>, unit: usize, owner: i32) {
        // All of them end before the first is dropped: dropping one can raise an event.
        let held: Vec<_> = (state.borrow_mut().bindings)
            .extract_if(|key, _| key.0 == unit && key.1 == owner)
            .collect();
        drop(held);
    }
    /// The source a WithEvents variable holds.
    pub fn source(&self, unit: usize, owner: &ObjectRef, binding: i32) -> Option<Variant> {
        self.bindings
            .get(&(unit, owner.raw(), binding))
            .map(|entry| entry.source.clone())
    }
    /// Release each WithEvents subscription whose owner only its subscriptions still hold.
    pub fn collect(state: &std::cell::RefCell<Self>) {
        let (retired, terminating) = {
            let state = state.borrow();
            let mut retired = Vec::new();
            let mut terminating = Vec::new();
            for (key, binding) in &state.bindings {
                if let Some(owner) = &binding.owner
                    && owner.strong_count() <= owner.event_holds()
                {
                    if owner.terminates_on_release() {
                        terminating.push(*key)
                    } else {
                        retired.push(*key)
                    }
                }
            }
            (retired, terminating)
        };
        let old = retired
            .into_iter()
            .filter_map(|key| state.borrow_mut().bindings.remove(&key))
            .collect::<Vec<_>>();
        drop(old);
        let owners = terminating
            .into_iter()
            .filter_map(|key| {
                state
                    .borrow_mut()
                    .bindings
                    .get_mut(&key)
                    .and_then(|binding| binding.owner.take())
            })
            .collect::<Vec<_>>();
        // Dropping these final private references parks the canonical instance
        // for its normal finalizer drain, while WithEvents remains readable.
        drop(owners);
    }
    /// UserForms and each subscription hold one private reference. A
    /// default also has a singleton root. A modeless window outlives its last
    /// VBA reference while visible. Return one owner at a time so Terminate
    /// can still acquire another form before it is considered for release.
    /// The form's own WithEvents variables do not keep it: `held` counts those on objects of the
    /// project, the others are its event holds, the window's own subscription among them.
    pub fn unreferenced_form(
        &self,
        held: impl Fn(&ObjectRef) -> u32,
    ) -> Option<(ObjectRef, std::rc::Rc<FormRegistration>)> {
        if self.forms.is_empty() {
            return None;
        }
        self.bindings
            .iter()
            .find_map(|(&(unit, _, binding), entry)| {
                let owner = entry.owner.as_ref()?;
                if binding != i32::MIN + owner.route_key()
                    || owner.strong_count() != owner.event_holds() + held(owner) + 1
                {
                    return None;
                }
                let form = self.forms.get(&(unit, owner.route_key() as usize))?;
                let host =
                    calcvba_host_api::HostObject::from_object_ref(&entry.source.as_object_ref()?)?;
                (!host.user_form_visible()).then(|| (ObjectRef::clone(owner), form.clone()))
            })
    }
}
