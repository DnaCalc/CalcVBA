//! Native project objects. Lifecycle entries are compiled VBA functions; no
//! source instructions or procedure tokens are evaluated by these helpers.
use calcvba_rt_abi::native_export::Context;
use calcvba_runtime::{ObjectRef, object_ref::*};
use std::{
    collections::{HashMap, hash_map::Entry},
    ffi::c_void,
};

type Lifecycle = unsafe extern "C" fn(*mut Context, *mut RawRuntimeIUnknown, *mut u8) -> i32;

/// # Safety
/// Out owns one initialized Object cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_collection_new(out: *mut u8) -> i32 {
    super::values::boundary(|| {
        // SAFETY: the returned object transfers through a retaining native copy.
        unsafe {
            let object = calcvba_rt_abi::host_entry::collection::new_collection();
            let pointer = object.raw_iunknown();
            super::values::copy(out, std::ptr::from_ref(&pointer).cast(), 9, 9)
        }
    })
}

/// # Safety
/// Cell is one initialized owning Object cell on the native calling thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_collection_ensure(cell: *mut u8) -> i32 {
    // SAFETY: the retained Object cell contains either Nothing or a live owner.
    unsafe {
        if cell.cast::<usize>().read() == 0 {
            cvb_collection_new(cell)
        } else {
            0
        }
    }
}

/// # Safety
/// Cell has the declared kind, name is immutable UTF-8 image data and out, when
/// nonnull, is a writable native Boolean. Assignment mode validates Set.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_object_type(
    context: *mut Context,
    cell: *const u8,
    kind: u32,
    name: *const u8,
    len: usize,
    assignment: u32,
    out: *mut i16,
) -> i32 {
    super::values::boundary(|| {
        // SAFETY: all arguments are retained by the generated calling frame.
        unsafe {
            let value = super::services::read(context, cell, kind)?;
            let name = std::str::from_utf8_unchecked(std::slice::from_raw_parts(name, len));
            let bare = name.rsplit('.').next().unwrap_or(name);
            let mut iid = [0u8; 16];
            std::ptr::copy_nonoverlapping(name.as_ptr().add(len), iid.as_mut_ptr(), 16);
            let iid = (iid != [0; 16]).then_some(iid);
            let matches = if let Some(object) = value.as_object_ref() {
                if bare.eq_ignore_ascii_case("Object") {
                    true
                } else {
                    super::services::foreign_type_matches(context, object, name, iid)?
                }
            } else if value.vtype() != calcvba_runtime::VarType::Object {
                false
            } else if assignment != 0 {
                true
            } else {
                // `TypeOf` on Nothing.
                return Err(91);
            };
            if assignment != 0 && !matches {
                return Err(13);
            }
            if !out.is_null() {
                out.write(if matches { -1 } else { 0 });
            }
        }
        Ok(())
    })
}

pub(super) struct Classes {
    owner: calcvba_runtime::object_owner::RuntimeObjectOwner,
    next: i32,
    definitions: HashMap<i32, Definition>,
}
struct Definition {
    descriptor: &'static RuntimeClassDescriptor,
    fields: Vec<(i32, u32)>,
    terminate: Option<Lifecycle>,
}
impl Default for Classes {
    fn default() -> Self {
        Self {
            owner: calcvba_runtime::object_owner::RuntimeObjectOwner::fresh()
                .expect("native object owner identity"),
            next: 1,
            definitions: HashMap::new(),
        }
    }
}

/// Error 51 (Internal error) for metadata of a compiler this runtime does not know.
unsafe fn definition(
    metadata: *const u8,
    initialize: usize,
    terminate: usize,
) -> Result<Definition, i32> {
    // SAFETY: the compiler emits this immutable class metadata via `encode_native_class_metadata`,
    // and the shared descriptor builder interns it once for the process lifetime.
    unsafe {
        #[cfg_attr(
            not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")),
            expect(unused_mut)
        )]
        let (fields, mut spec) =
            calcvba_rt_abi::decode_native_class_metadata(metadata, initialize != 0, terminate != 0)
                .map_err(|_| 51)?;
        // A COM library's public class has the interface identities of its COM table (its
        // own and those of the public classes it implements) and its compiled members in
        // their vtables.
        #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
        let com = super::com_library::class(&spec.name);
        #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
        if let Some(com) = com {
            spec.default_interface_iid = Some(com.iid());
            for interface in &mut spec.implemented_interfaces {
                if let Some(iid) = com.implemented(&interface.name) {
                    interface.guid = Some(iid);
                }
            }
        }
        let descriptor = calcvba_runtime::build_runtime_class_descriptor(&spec);
        #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
        if let Some(com) = com {
            com.bind(descriptor);
        }
        Ok(Definition {
            descriptor,
            fields,
            terminate: (terminate != 0).then(|| std::mem::transmute::<usize, Lifecycle>(terminate)),
        })
    }
}

/// # Safety
/// Metadata is a compiler-emitted class schema; lifecycle addresses use the
/// native VBA ABI. Out owns an initialized Object cell on the calling thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_class_new(
    context: *mut Context,
    metadata: *const u8,
    initialize: usize,
    terminate: usize,
    out: *mut u8,
) -> i32 {
    super::values::boundary(|| {
        // SAFETY: all borrows of runtime state end before entering compiled VBA.
        unsafe {
            let class = metadata.cast::<i32>().read_unaligned();
            let state = super::services::runtime(context);
            let (owner, descriptor, fields, id) = {
                let classes = &mut (*state).classes;
                #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
                if classes.definitions.is_empty() {
                    // A COM library's objects run their members for any caller.
                    super::com_library::adopt(&classes.owner);
                }
                let definition = match classes.definitions.entry(class) {
                    Entry::Occupied(known) => known.into_mut(),
                    Entry::Vacant(new) => new.insert(definition(metadata, initialize, terminate)?),
                };
                let id = classes.next;
                classes.next = id.checked_add(1).ok_or(7)?;
                (
                    classes.owner.clone(),
                    definition.descriptor,
                    definition.fields.clone(),
                    id,
                )
            };
            let _scope = owner.enter();
            let object = ObjectRef::from_project_instance(id, class, 0, terminate != 0, descriptor);
            #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
            super::com_library::track(&object);
            for (field, kind) in fields {
                let zero = [0u64; 3];
                let value = super::services::read(context, zero.as_ptr().cast(), kind)?;
                if !object.project_field_set(field, value) {
                    return Err(438);
                }
            }
            if initialize != 0 {
                let initialize: Lifecycle = std::mem::transmute(initialize);
                let mut result = [0u64; 3];
                let number = initialize(context, object.raw_iunknown(), result.as_mut_ptr().cast());
                if number != 0 {
                    object.mark_initialization_failed();
                    return Err(number);
                }
            }
            let pointer = object.into_raw_iunknown();
            let result = super::values::copy(out, std::ptr::from_ref(&pointer).cast(), 9, 9);
            drop(ObjectRef::from_raw_iunknown_owned(pointer));
            result
        }
    })
}

/// # Safety
/// Same contract as cvb_class_new; only a null owning Object cell is allocated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_as_new(
    context: *mut Context,
    metadata: *const u8,
    initialize: usize,
    terminate: usize,
    cell: *mut u8,
) -> i32 {
    // SAFETY: caller retains this initialized Object cell throughout the call.
    unsafe {
        if cell.cast::<*mut c_void>().read().is_null() {
            cvb_class_new(context, metadata, initialize, terminate, cell)
        } else {
            0
        }
    }
}

/// # Safety
/// Object is a retained COM-shaped reference and out is a writable i32.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_class_route(object: *mut RawRuntimeIUnknown, out: *mut i32) -> i32 {
    super::values::boundary(|| {
        // SAFETY: caller retains the object through this temporary reference.
        unsafe {
            let object = ObjectRef::from_raw_iunknown_addref(object).ok_or(91)?;
            out.write(if object.is_project_instance() {
                object.route_key()
            } else {
                -1
            });
        }
        Ok(())
    })
}

/// # Safety
/// Object is retained; cell has exactly kind's initialized native carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_class_field(
    context: *mut Context,
    object: *mut RawRuntimeIUnknown,
    field: i32,
    cell: *mut u8,
    kind: u32,
    set: u32,
) -> i32 {
    super::values::boundary(|| {
        // SAFETY: retained independent values; no field borrow spans a callback.
        unsafe {
            let object = ObjectRef::from_raw_iunknown_addref(object).ok_or(91)?;
            if !object.is_project_instance() {
                return Err(13);
            }
            if set != 0 {
                let value = super::services::read(context, cell, kind)?;
                if !object.project_field_set(field, value) {
                    return Err(438);
                }
                Ok(())
            } else {
                // A field nothing has assigned yet is Empty, as VM3 reads it.
                let value = object
                    .project_field_get(field)
                    .unwrap_or_else(calcvba_runtime::Variant::empty);
                super::services::write(context, cell, kind, &value)
            }
        }
    })
}

/// # Safety
/// Context belongs to the native image's owner and compiled lifecycle entries
/// remain loaded. No mutable runtime borrow may span the compiled callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_drain_terminations(context: *mut Context) -> i32 {
    super::values::boundary(|| {
        // SAFETY: parked objects and their callbacks stay owned during execution.
        unsafe {
            let state = super::services::runtime(context);
            let owner = (*state).classes.owner.clone();
            let _scope = owner.enter();
            if (*state).ending {
                // End destroys these objects without their Class_Terminate.
                calcvba_runtime::reset_pending_terminations();
                return Ok(());
            }
            loop {
                let pending = calcvba_runtime::take_pending_terminations();
                if pending.is_empty() {
                    break;
                }
                for (id, _, class) in pending {
                    if let Some(object) = calcvba_runtime::retained_parked_termination_object(id) {
                        let terminate = (*state)
                            .classes
                            .definitions
                            .get(&class)
                            .and_then(|d| d.terminate);
                        if let Some(terminate) = terminate {
                            let mut result = [0u64; 3];
                            let _ = terminate(
                                context,
                                object.raw_iunknown(),
                                result.as_mut_ptr().cast(),
                            );
                            // End in a Class_Terminate ends that handler only, as on VM3 and
                            // the JIT: later objects still run theirs.
                            (*state).ending = false;
                        }
                        drop(object);
                    }
                    calcvba_runtime::finish_pending_termination(id);
                }
            }
        }
        Ok(())
    })
}
