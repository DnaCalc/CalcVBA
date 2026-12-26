use super::*;
use crate::object::HostObjectServices;
use calcvba_runtime::{RUNTIME_GUID_IUNKNOWN, com::IID_IDISPATCH};
use std::rc::Rc;

struct Three;
impl HostObjectServices for Three {
    fn invoke_dynamic(
        &self,
        call: &DynamicMemberCall,
        _: &mut [Variant],
        _: &mut TypedContext,
    ) -> Result<Variant, TypedFault> {
        match &call.name {
            None => Ok(Variant::from_f64(3.0)),
            Some(name) if name == "Panic" => panic!("a host's own fault"),
            Some(_) => Err(fault(438)),
        }
    }
}

fn three() -> HostObject {
    let three = Rc::new(Three);
    let identity = Rc::as_ptr(&three).cast();
    // SAFETY: no slots, so none of a wrong payload.
    unsafe { HostObject::new_with_services([3; 16], Vec::new(), three.clone(), identity, three) }
}

/// `Scripting.Dictionary` calls entry 6 of the pointer in the cell, with member 0 and locale
/// 0x409, without asking for `IDispatch` first.
#[test]
fn a_dictionary_reads_the_default_member_through_the_table_itself() {
    let object = three();
    let this = object.argument().as_ptr().cast_mut().cast::<c_void>();
    // SAFETY: the object's own table, its caller's cells, and no arguments.
    unsafe {
        let table = &*this.cast::<*const IDispatchVtbl>().read();
        let mut params = DispParams::default();
        let mut result = Variant::empty();
        let mut invoke = |id| {
            (table.invoke)(
                this,
                id,
                &IID_NULL,
                0x409,
                DISPATCH_PROPERTYGET,
                (&raw mut params).cast(),
                (&raw mut result).cast(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
            )
        };
        assert_eq!(invoke(0), S_OK);
        assert_eq!(invoke(-99), DISP_E_MEMBERNOTFOUND);
        let named = |name: &str| {
            let text: Vec<u16> = name.encode_utf16().chain([0]).collect();
            let mut id = 0;
            let status = (table.get_ids_of_names)(this, &IID_NULL, &text.as_ptr(), 1, 0, &mut id);
            assert_eq!(status, S_OK);
            id
        };
        assert_eq!(named("name"), named("Name"));
        assert_eq!(invoke(named("Name")) as u32, 0x800A_01B6);
        assert_eq!(invoke(named("Panic")), E_FAIL);
        assert_eq!(invoke(0), S_OK);
        assert_eq!(result.as_f64(), Some(3.0));

        for iid in [RUNTIME_GUID_IUNKNOWN, IID_IDISPATCH] {
            let mut same = core::ptr::null_mut();
            assert_eq!((table.unknown.query_interface)(this, &iid, &mut same), S_OK);
            assert_eq!(same, this);
            (table.unknown.release)(same);
        }
        let mut count = 9;
        assert_eq!((table.get_type_info_count)(this, &mut count), S_OK);
        assert_eq!(count, 0);
    }
}

/// Only interfaces, no members: no `IDispatch` to ask for, and a call is refused.
#[test]
fn an_object_without_members_says_so() {
    let object = HostObject::new([4; 16], Vec::new());
    let this = object.argument().as_ptr().cast_mut().cast::<c_void>();
    // SAFETY: as above.
    unsafe {
        let table = &*this.cast::<*const IDispatchVtbl>().read();
        let mut out = core::ptr::null_mut();
        let status = (table.unknown.query_interface)(this, &IID_IDISPATCH, &mut out);
        assert_eq!((status, out.is_null()), (E_NOINTERFACE, true));
        let mut exception = ExcepInfo::default();
        let status = (table.invoke)(
            this,
            0,
            core::ptr::null(),
            0,
            DISPATCH_PROPERTYGET,
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            (&raw mut exception).cast(),
            core::ptr::null_mut(),
        );
        assert_eq!(
            (status, exception.scode as u32),
            (DISP_E_EXCEPTION, 0x800A_01B6)
        );
        drop(calcvba_runtime::bstr::BStr::from_raw_bstr(
            exception.bstr_description,
        ));
    }
}
