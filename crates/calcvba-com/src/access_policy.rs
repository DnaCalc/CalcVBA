//! Scoped authorization at native COM boundaries, including compiler type-library loads.
use std::{cell::RefCell, rc::Rc};

type Authorize = dyn Fn(&'static str, &str) -> Result<(), String>;
thread_local! {
    static SCOPES: RefCell<Vec<Rc<Authorize>>> = const { RefCell::new(Vec::new()) };
}
/// Same-thread, nested policy scope. Outer restrictions also apply during reentry.
/// Dropping the scope restores the previous policy, including while unwinding.
#[must_use]
pub struct ComPolicyScope {
    authorize: Option<Rc<Authorize>>,
    parent: Option<Box<ComPolicyScope>>,
}
impl ComPolicyScope {
    pub fn unrestricted() -> Self {
        Self {
            authorize: None,
            parent: None,
        }
    }
    pub fn enter(authorize: impl Fn(&'static str, &str) -> Result<(), String> + 'static) -> Self {
        let authorize: Rc<Authorize> = Rc::new(authorize);
        SCOPES.with(|scopes| scopes.borrow_mut().push(authorize.clone()));
        Self {
            authorize: Some(authorize),
            parent: None,
        }
    }
}
impl ComPolicyScope {
    pub fn with_parent(mut self, parent: Self) -> Self {
        self.parent = Some(Box::new(parent));
        self
    }
}
impl Drop for ComPolicyScope {
    fn drop(&mut self) {
        if let Some(authorize) = &self.authorize {
            SCOPES.with(|scopes| {
                scopes
                    .borrow_mut()
                    .retain(|entry| !Rc::ptr_eq(entry, authorize))
            });
        }
    }
}
/// The policies in force on this thread, or those of a run that is parked ([`detach`]).
pub struct Detached(Vec<Rc<Authorize>>);
/// `false` while the thread ends, when its policies may be gone already.
pub fn thread_lives() -> bool {
    SCOPES.try_with(|_| ()).is_ok()
}
/// How many policies are in force on this thread.
pub fn entered() -> usize {
    SCOPES.with_borrow(Vec::len)
}
/// Takes away the policies entered since there were `depth`: their run is about to park.
pub fn detach(depth: usize) -> Detached {
    Detached(SCOPES.with_borrow_mut(|scopes| scopes.split_off(depth)))
}
impl Detached {
    pub fn attach(self) {
        SCOPES.with_borrow_mut(|scopes| scopes.extend(self.0));
    }
}
/// Native calls use this before any registry, file, QI, member or enumerator access.
pub fn authorize_native_com(op: &'static str, detail: &str) -> Result<(), String> {
    let scopes = SCOPES.with(|scopes| scopes.borrow().clone());
    for authorize in scopes {
        authorize(op, detail)?;
    }
    Ok(())
}
