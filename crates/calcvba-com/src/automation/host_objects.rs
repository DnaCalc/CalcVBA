//! A host object given to a `Scripting.Dictionary`, which calls it back through its table.
use super::{Arg, CallKind, Dispatch, Member};
use calcvba_host_api::{
    HostObject, TypedContext, TypedFault,
    object::{DynamicMemberCall, HostObjectServices},
};
use calcvba_runtime::{ObjectRef, Variant};
use std::rc::Rc;

struct Three;
impl HostObjectServices for Three {
    fn invoke_dynamic(
        &self,
        call: &DynamicMemberCall,
        _: &mut [Variant],
        _: &mut TypedContext,
    ) -> Result<Variant, TypedFault> {
        assert_eq!(call.name, None);
        Ok(Variant::from_f64(3.0))
    }
}

fn three() -> HostObject {
    let services = Rc::new(Three);
    let identity = Rc::as_ptr(&services).cast();
    // SAFETY: no slots, so none of a wrong payload.
    unsafe {
        HostObject::new_with_services([3; 16], Vec::new(), services.clone(), identity, services)
    }
}

/// Automation itself reads an object's default member where a number is wanted.
#[test]
fn windows_changes_a_host_object_to_its_value() {
    let object = Variant::from_object_ref(three().object_ref());
    let mut number = Variant::empty();
    // SAFETY: two live cells, which are Automation VARIANTs.
    let status = unsafe {
        windows_sys::Win32::System::Variant::VariantChangeType(
            (&raw mut number).cast(),
            (&raw const object).cast(),
            0,
            windows_sys::Win32::System::Variant::VT_R8,
        )
    };
    assert_eq!((status, number.as_f64()), (0, Some(3.0)));
}

/// Wine's dictionary keeps the object in both cases; that of Windows takes the value.
#[test]
fn a_dictionary_takes_the_value_of_a_host_object_or_keeps_the_object() {
    // SAFETY: this thread's own apartment, which lives as long as the process here.
    let status = unsafe {
        windows_sys::Win32::System::Com::CoInitializeEx(
            std::ptr::null(),
            windows_sys::Win32::System::Com::COINIT_APARTMENTTHREADED as u32,
        )
    };
    assert!(status >= 0);
    let dictionary = crate::windows_client::activate_dispatch_by_prog_id("Scripting.Dictionary")
        .expect("Scripting.Dictionary is part of Windows");
    // SAFETY: activation handed over one reference.
    let dictionary = unsafe { ObjectRef::from_raw_iunknown_owned(dictionary.cast()) }.unwrap();
    let dictionary = Dispatch::of(&dictionary).unwrap();
    let object = three();
    let value = Variant::from_object_ref(object.object_ref());
    let call = |member, kind, key: &str, value: Option<&Variant>| {
        let key = Variant::from_string(key);
        let arguments: Vec<_> = [Some(&key), value]
            .into_iter()
            .flatten()
            .map(Arg::value)
            .collect();
        // SAFETY: arguments by value.
        unsafe { dictionary.invoke(Member::Name(member), kind, &arguments) }.unwrap()
    };
    call("Item", CallKind::Let, "value", Some(&value));
    assert_eq!(
        call("Item", CallKind::Get, "value", None).as_f64(),
        Some(3.0)
    );

    call("Add", CallKind::Method, "object", Some(&value));
    let kept = call("Item", CallKind::Get, "object", None)
        .as_object_ref()
        .unwrap();
    let kept = HostObject::from_object_ref(&kept).unwrap();
    assert!(kept.same_identity(&object));
}
