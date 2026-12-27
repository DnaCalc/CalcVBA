//! A compiled in-process COM server (`OutputType=ComLibrary`). Its instances are the image's
//! project objects themselves: each is one COM object with the runtime's dual vtable,
//! `IDispatch` answered from the class's own metadata, one reference count, and
//! `Class_Terminate` at the last `Release`. This module gives each public class its COM
//! identity and its compiled member entries, the same for each public class it implements
//! as an interface, runs a member for `IDispatch::Invoke`, and serves the class objects. It needs no registry, no type library and no oleaut32, so the
//! same server loads where there is no system COM. Every VBA body runs on the image's
//! owning thread.
use calcvba_automation::{
    bstr::BStr,
    com::{Guid, IID_IDISPATCH, IID_IUNKNOWN},
    object_ref::{ObjectRef, RawRuntimeIUnknown},
    variant::VariantCore,
};
use calcvba_com::windows_ffi_bridge::{FfiParamType, FfiReturnType, PreparedNativeCall};
use calcvba_rt_abi::native_export::{Context, E_WRONG_THREAD, NativeComLibrary};
use calcvba_runtime::{
    RuntimeMemberDescriptor, RuntimeMemberInvokeKind, Variant,
    events::{MemberFault, MemberInvoker, MemberInvokerScope},
    object_owner::RuntimeObjectOwner,
    object_ref::{
        ObjectRefExt, RuntimeClassDescriptor, RuntimeInterfaceDescriptor, RuntimeInterfaceId,
    },
};
use std::{
    cell::{Cell as Flag, RefCell},
    collections::HashMap,
    ffi::c_void,
    ptr::{self, NonNull},
    rc::Rc,
    sync::{
        Mutex,
        atomic::{AtomicPtr, AtomicU32, AtomicUsize, Ordering},
    },
};

const S_FALSE: i32 = 1;
const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
const E_POINTER: i32 = 0x8000_4003u32 as i32;
const E_FAIL: i32 = 0x8000_4005u32 as i32;
const E_UNEXPECTED: i32 = 0x8000_FFFFu32 as i32;
const CLASS_E_NOAGGREGATION: i32 = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: i32 = 0x8004_0111u32 as i32;
const DISP_E_PARAMNOTFOUND: i32 = 0x8002_0004u32 as i32;
const IID_ICLASSFACTORY: Guid = Guid::new(1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_ERROR: u16 = 10;
const VT_VARIANT: u16 = 12;
const VT_UNKNOWN: u16 = 13;
const VT_BYREF: u16 = 0x4000;
/// VBA's Type mismatch, Object doesn't support this property or method, Argument not
/// optional, Wrong number of arguments, and Internal error.
const TYPE_MISMATCH: i32 = 13;
const NO_SUCH_MEMBER: i32 = 438;
const NOT_OPTIONAL: i32 = 449;
const WRONG_ARGUMENTS: i32 = 450;
const INTERNAL: i32 = 51;

type Construct = unsafe extern "C" fn(*mut *mut c_void) -> i32;

/// One member of a class's dual interface, or of an interface the class implements: its
/// compiled entry `HRESULT member(this, parameters..., [out, retval] result*)`.
struct Member {
    dispid: i32,
    /// `DISPATCH_METHOD` 1, `PROPERTYGET` 2, `PROPERTYPUT` 4 or `PROPERTYPUTREF` 8.
    kind: u16,
    /// The entry's vtable slot.
    slot: u16,
    address: usize,
    /// Each parameter's `VARTYPE`, with `VT_BYREF` for a ByRef parameter.
    parameters: Vec<u16>,
    result: Option<u16>,
    call: PreparedNativeCall,
}

/// A public class of the image as COM knows it.
pub(super) struct Class {
    /// Lower-case.
    name: String,
    clsid: Guid,
    iid: Guid,
    /// The compiled `New`; none for a class that is public but not creatable.
    constructor: Option<Construct>,
    members: Vec<Member>,
    interfaces: Vec<Interface>,
}

/// A public class another one `Implements`: a further interface of that one's instances,
/// with its compiled `Interface_Member` procedures as the entries.
struct Interface {
    /// The implemented class, lower-case.
    name: String,
    /// That class's default interface.
    iid: Guid,
    members: Vec<Member>,
}

/// The compiled entry of one member descriptor of a bound class.
#[derive(Clone, Copy)]
struct Bound {
    member: &'static Member,
    /// The interface whose pointer the entry takes as `this`; none for the class's own
    /// interface, whose entries take the object.
    interface: Option<Guid>,
}

struct Server {
    context: *mut Context,
    classes: Vec<Class>,
    /// Each bound member's entry, by the address of its descriptor.
    bound: Mutex<HashMap<usize, Bound>>,
    /// What every project object of the image calls its members through.
    invoker: Rc<RefCell<dyn MemberInvoker>>,
}

#[repr(C)]
struct ClassFactory {
    table: *const FactoryTable,
    references: AtomicU32,
    class: *const Class,
}

#[repr(C)]
struct FactoryTable {
    query: unsafe extern "system" fn(*mut ClassFactory, *const Guid, *mut *mut c_void) -> i32,
    add: unsafe extern "system" fn(*mut ClassFactory) -> u32,
    release: unsafe extern "system" fn(*mut ClassFactory) -> u32,
    create: unsafe extern "system" fn(
        *mut ClassFactory,
        *mut c_void,
        *const Guid,
        *mut *mut c_void,
    ) -> i32,
    lock: unsafe extern "system" fn(*mut ClassFactory, i32) -> i32,
}

static FACTORY_TABLE: FactoryTable = FactoryTable {
    query: factory_query,
    add: factory_add,
    release: factory_release,
    create: factory_create,
    lock: factory_lock,
};

/// The image's class table, built on the owning thread by the first `DllGetClassObject`
/// and never freed.
static SERVER: AtomicPtr<Server> = AtomicPtr::new(ptr::null_mut());
/// Live project objects, class factories and server locks.
static LIVE: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// The owning thread is running queued `Class_Terminate`s.
    static DRAINING: Flag<bool> = const { Flag::new(false) };
}

/// A project object's share of [`LIVE`], dropped with the object.
struct Live;

impl Drop for Live {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

fn guid(text: &str) -> Result<Guid, String> {
    let digits: String = text
        .chars()
        .filter(|c| !matches!(c, '{' | '}' | '-'))
        .collect();
    let value = u128::from_str_radix(&digits, 16).map_err(|_| format!("invalid GUID {text}"))?;
    if digits.len() != 32 {
        return Err(format!("invalid GUID {text}"));
    }
    Ok(Guid::new(
        (value >> 96) as u32,
        (value >> 80) as u16,
        (value >> 64) as u16,
        (value as u64).to_be_bytes(),
    ))
}

/// The native type of an entry's parameter or result cell.
fn scalar(vt: u16) -> Result<FfiReturnType, String> {
    Ok(match vt {
        2 => FfiReturnType::Integer,
        3 => FfiReturnType::Long,
        4 => FfiReturnType::Single,
        5 | 7 => FfiReturnType::Double,
        6 | 20 => FfiReturnType::LongLong,
        VT_BSTR | VT_DISPATCH => FfiReturnType::LongPtr,
        11 => FfiReturnType::Boolean,
        17 => FfiReturnType::Byte,
        other => return Err(format!("unsupported Automation type {other}")),
    })
}

/// How many bytes of a typed cell a scalar of `vt` takes.
fn width(vt: u16) -> usize {
    match vt {
        17 => 1,
        2 | 11 => 2,
        3 | 4 => 4,
        _ => 8,
    }
}

fn kind(kind: RuntimeMemberInvokeKind) -> u16 {
    match kind {
        RuntimeMemberInvokeKind::Method => 1,
        RuntimeMemberInvokeKind::PropertyGet => 2,
        RuntimeMemberInvokeKind::PropertyLet => 4,
        RuntimeMemberInvokeKind::PropertySet => 8,
    }
}

unsafe fn build(
    context: *mut Context,
    table: *const usize,
    count: usize,
    metadata: &[u8],
) -> Result<Server, String> {
    let library: NativeComLibrary = serde_json::from_slice(metadata).map_err(|e| e.to_string())?;
    let entry = |index: u32| -> Result<usize, String> {
        if (index as usize) < count {
            // SAFETY: the generated caller filled `count` entry addresses.
            Ok(unsafe { table.add(index as usize).read() })
        } else {
            Err(format!("COM entry {index} is outside the image's table"))
        }
    };
    let prepare = |table: Vec<calcvba_rt_abi::native_export::NativeComMember>| {
        let mut members = Vec::new();
        for (position, member) in table.into_iter().enumerate() {
            let address = entry(member.entry)?;
            // this, the parameters, then the result's address.
            let mut signature = vec![FfiParamType::Scalar(FfiReturnType::LongPtr)];
            for vt in &member.parameters {
                signature.push(if vt & VT_BYREF != 0 {
                    FfiParamType::Scalar(FfiReturnType::LongPtr)
                } else if *vt == VT_VARIANT {
                    FfiParamType::Variant
                } else {
                    FfiParamType::Scalar(scalar(*vt)?)
                });
            }
            if let Some(vt) = member.result {
                if vt != VT_VARIANT {
                    scalar(vt)?;
                }
                signature.push(FfiParamType::Scalar(FfiReturnType::LongPtr));
            }
            members.push(Member {
                dispid: member.dispid,
                kind: member.kind,
                slot: u16::try_from(7 + position).map_err(|_| "too many members".to_string())?,
                address,
                parameters: member.parameters,
                result: member.result,
                call: PreparedNativeCall::new_with_params(address, &signature, FfiReturnType::Long),
            });
        }
        Ok::<_, String>(members)
    };
    let mut classes = Vec::new();
    for class in library.classes {
        let members = prepare(class.members)?;
        let mut interfaces = Vec::new();
        for interface in class.interfaces {
            interfaces.push(Interface {
                name: interface.name.to_lowercase(),
                iid: guid(&interface.iid)?,
                members: prepare(interface.members)?,
            });
        }
        let constructor = match class.constructor {
            // SAFETY: the entry is the compiled wrapper of `Function CvbComNew() As Class`.
            Some(index) => Some(unsafe { std::mem::transmute::<usize, Construct>(entry(index)?) }),
            None => None,
        };
        classes.push(Class {
            name: class.name.to_lowercase(),
            clsid: guid(&class.clsid)?,
            iid: guid(&class.iid)?,
            constructor,
            members,
            interfaces,
        });
    }
    Ok(Server {
        context,
        classes,
        bound: Mutex::new(HashMap::new()),
        invoker: Rc::new(RefCell::new(Invoker(context))),
    })
}

/// The image's class table, once its first `DllGetClassObject` built it.
fn server() -> Option<&'static Server> {
    // SAFETY: the table is never freed or changed; its owning thread built it.
    unsafe { SERVER.load(Ordering::Acquire).as_ref() }
}

/// Whether the calling thread owns the image; the first caller becomes its owner.
fn owner() -> bool {
    super::owner::cvb_enter_scalar() == 0
}

/// Run the `Class_Terminate` of the objects whose last reference went: on this thread
/// between statements of no VBA code, or on a foreign thread at any time.
unsafe fn drain(context: *mut Context) {
    if DRAINING.replace(true) {
        // The running drain takes what this one would.
        return;
    }
    // SAFETY: the owning thread, with this image's state.
    unsafe { super::classes::cvb_drain_terminations(context) };
    DRAINING.set(false);
}

/// The owning thread's final `Release` of an object that has a `Class_Terminate`: it runs
/// now when no VBA is running. Inside VBA code the compiled statement boundary runs it.
fn parked() {
    let Some(server) = server() else {
        return;
    };
    let context = server.context;
    // SAFETY: the image state lives for the process; this is the owning thread, which
    // alone writes the state's depth and initialization.
    unsafe {
        if (*context).depth == 0 && (*context).initialization == -2 {
            drain(context);
        }
    }
}

/// The COM identity of the project class `name`, when this image is a COM library that
/// exposes it.
pub(super) fn class(name: &str) -> Option<&'static Class> {
    let name = name.to_lowercase();
    server()?.classes.iter().find(|class| class.name == name)
}

impl Class {
    pub(super) fn iid(&self) -> Guid {
        self.iid
    }

    /// The COM identity of the interface this class has for `name`, a class it implements.
    pub(super) fn implemented(&self, name: &str) -> Option<Guid> {
        let name = name.to_lowercase();
        self.interfaces
            .iter()
            .find(|interface| interface.name == name)
            .map(|interface| interface.iid)
    }

    /// Give the class's dual vtable, and the vtable of each interface it implements, their
    /// compiled entries. `descriptor` is the class's own, with [`Class::iid`] as its default
    /// interface and [`Class::implemented`] as each implemented one, before its first
    /// instance exists.
    pub(super) fn bind(&'static self, descriptor: &'static RuntimeClassDescriptor) {
        let Some(server) = server() else {
            return;
        };
        let mut bound = Vec::new();
        // The class metadata and the COM table name one member by DISPID and kind; an entry
        // goes only into the slot both give it.
        let mut agree = |known: Option<&'static RuntimeInterfaceDescriptor>,
                         members: &'static [Member],
                         interface: Option<Guid>| {
            let mut entries = Vec::new();
            for member in members {
                let agreed = known.and_then(|known| {
                    known.members.iter().find(|known| {
                        known.dispatch_id == member.dispid
                            && kind(known.invoke_kind) == member.kind
                            && known.vtable_slot == Some(member.slot)
                    })
                });
                match agreed {
                    Some(known) => {
                        entries.push((member.slot, member.address as *const c_void));
                        bound.push((ptr::from_ref(known) as usize, Bound { member, interface }));
                    }
                    None => eprintln!(
                        "CalcVBA COM library: {} member {:#x} has no slot {} in its class",
                        self.name, member.dispid, member.slot
                    ),
                }
            }
            entries
        };
        let entries = agree(descriptor.dispatch_interface(), &self.members, None);
        // SAFETY: each entry is this image's compiled member with the dual-interface
        // signature of its slot; the image stays loaded while its objects live.
        unsafe {
            calcvba_runtime::class_dispatch::set_class_compiled_slots(descriptor, &entries);
        }
        for interface in &self.interfaces {
            let known = descriptor.interfaces.iter().find(|known| {
                known.id == RuntimeInterfaceId::Unsupported && known.identity.guid == interface.iid
            });
            let entries = agree(known, &interface.members, Some(interface.iid));
            // SAFETY: as above; these entries take the interface pointer.
            unsafe {
                calcvba_runtime::class_dispatch::set_interface_compiled_slots(
                    descriptor,
                    &interface.iid,
                    &entries,
                );
            }
        }
        if let Ok(mut all) = server.bound.lock() {
            all.extend(bound);
        }
    }
}

/// Every project object created under `owner` runs its members through the image's
/// compiled entries. Nothing happens in an image that is no COM library.
pub(super) fn adopt(owner: &RuntimeObjectOwner) {
    if let Some(server) = server() {
        owner.set_member_invoker(Rc::downgrade(&server.invoker));
    }
}

/// Count a new project object of a COM library until it is freed.
pub(super) fn track(object: &ObjectRef) {
    if server().is_none() {
        return;
    }
    LIVE.fetch_add(1, Ordering::AcqRel);
    // An object that does not take the state drops it here, which takes the count back.
    object.set_local_state(Rc::new(Live));
}

#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct Cell([u8; 24]);

impl Cell {
    const ZERO: Self = Self([0; 24]);
    fn pointer(value: *mut c_void) -> Self {
        let mut cell = Self::ZERO;
        cell.0[..8].copy_from_slice(&(value as usize).to_le_bytes());
        cell
    }
    fn address(&mut self) -> *mut c_void {
        self.0.as_mut_ptr().cast()
    }
}

/// An owning copy of the value at `pointer`, a typed cell of `vt`.
unsafe fn read_typed(pointer: *const u8, vt: u16) -> Result<Variant, i32> {
    // SAFETY: the caller keeps a live cell of exactly this type.
    unsafe {
        match vt {
            VT_VARIANT => Variant::from_trusted_cell(&*pointer.cast::<VariantCore>())
                .map_err(|_| TYPE_MISMATCH),
            VT_BSTR => BStr::clone_from_raw_bstr(pointer.cast::<*mut u16>().read())
                .map(Variant::from_string)
                .map_err(|_| TYPE_MISMATCH),
            VT_DISPATCH | VT_UNKNOWN => Ok(ObjectRef::from_raw_iunknown_addref(
                pointer.cast::<*mut RawRuntimeIUnknown>().read(),
            )
            .map_or_else(Variant::nothing, Variant::from_object_ref)),
            2..=7 | 11 | 17 | 20 => {
                let mut bytes = [0u8; 24];
                bytes[..2].copy_from_slice(&vt.to_le_bytes());
                ptr::copy_nonoverlapping(pointer, bytes.as_mut_ptr().add(8), width(vt));
                Variant::from_wire_bytes(bytes).map_err(|_| TYPE_MISMATCH)
            }
            _ => Err(TYPE_MISMATCH),
        }
    }
}

/// `value` as type `vt`, by VBA's conversion; the error is VBA's number.
fn coerce(value: &Variant, vt: u16) -> Result<Variant, i32> {
    if value.core().raw_vt() == vt {
        return value.try_clone().map_err(|_| TYPE_MISMATCH);
    }
    if vt == VT_DISPATCH {
        return if value.vtype() == calcvba_runtime::VarType::Object {
            value.try_clone().map_err(|_| TYPE_MISMATCH)
        } else {
            Err(TYPE_MISMATCH)
        };
    }
    calcvba_eval::arith::coerce_for_byref_target(value, vt).map_err(|error| error.code)
}

/// Store an owned `value` of type `vt` in a typed cell, releasing nothing: the cell is new.
unsafe fn store_typed(cell: *mut u8, vt: u16, value: Variant) -> Result<(), i32> {
    // SAFETY: the caller's writable, uninitialised cell of this type.
    unsafe {
        match vt {
            VT_VARIANT => cell.cast::<Variant>().write(value),
            VT_BSTR => {
                let text = value
                    .try_as_bstr()
                    .map_err(|_| TYPE_MISMATCH)?
                    .ok_or(TYPE_MISMATCH)?;
                cell.cast::<*mut u16>().write(text.into_raw_bstr());
            }
            VT_DISPATCH => {
                let object = dispatch_pointer(&value)?;
                cell.cast::<*mut c_void>().write(object);
            }
            _ => ptr::copy_nonoverlapping(value.to_wire_bytes().as_ptr().add(8), cell, width(vt)),
        }
    }
    Ok(())
}

/// An owned `IDispatch*` (or null for Nothing) of an object value.
fn dispatch_pointer(value: &Variant) -> Result<*mut c_void, i32> {
    if value.vtype() != calcvba_runtime::VarType::Object {
        return Err(TYPE_MISMATCH);
    }
    let Some(object) = value.as_object_ref() else {
        return Ok(ptr::null_mut());
    };
    if value.core().raw_vt() != VT_UNKNOWN {
        return Ok(object.into_raw_iunknown().cast());
    }
    let mut dispatch = ptr::null_mut();
    // SAFETY: a live interface; QueryInterface is its first slot.
    let status = unsafe {
        ((*object.vtbl()).query_interface)(
            object.raw_iunknown().cast(),
            &IID_IDISPATCH,
            &mut dispatch,
        )
    };
    if status < 0 || dispatch.is_null() {
        Err(TYPE_MISMATCH)
    } else {
        Ok(dispatch)
    }
}

/// Release what a typed cell owns.
unsafe fn clear_typed(cell: *mut u8, vt: u16) {
    // SAFETY: the caller's initialised cell of this type, not used afterwards.
    unsafe {
        match vt {
            VT_VARIANT => ptr::drop_in_place(cell.cast::<Variant>()),
            VT_BSTR => drop(BStr::from_raw_bstr(cell.cast::<*mut u16>().read())),
            VT_DISPATCH | VT_UNKNOWN => drop(ObjectRef::from_raw_iunknown_owned(
                cell.cast::<*mut RawRuntimeIUnknown>().read(),
            )),
            _ => {}
        }
    }
}

/// The error the entry that just failed left in the image's state.
unsafe fn last_error(context: *mut Context, status: i32) -> MemberFault {
    let text = |raw: *mut u16| {
        if raw.is_null() {
            Default::default()
        } else {
            // SAFETY: an owned BSTR the accessor allocated for this caller.
            unsafe { BStr::from_raw_bstr(raw) }.into()
        }
    };
    let (mut source, mut description, mut help_file) =
        (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    let mut help_context = 0;
    // SAFETY: the owning thread reads its image's error state into writable cells.
    let number = unsafe {
        let number = super::thread::cvb_get_last_error(context, &mut source, &mut description);
        super::thread::cvb_get_error_help(context, &mut help_file, &mut help_context);
        number
    };
    MemberFault {
        // An entry that failed outside VBA code has only its HRESULT.
        number: if number != 0 { number } else { status },
        description: text(description),
        source: text(source),
        help_file: text(help_file),
        help_context,
        compile: false,
    }
}

/// Run `member` of `object` through its compiled entry: each argument converted to its
/// parameter's type as VBA converts it, ByRef parameters written back to `arguments`.
unsafe fn run(
    context: *mut Context,
    object: &ObjectRef,
    member: &'static RuntimeMemberDescriptor,
    arguments: &mut [Variant],
    aliases: &[usize],
) -> Result<Variant, MemberFault> {
    let fault = MemberFault::from_number;
    let Some(server) = server() else {
        return Err(fault(NO_SUCH_MEMBER));
    };
    let Some(bound) = server
        .bound
        .lock()
        .ok()
        .and_then(|bound| bound.get(&(ptr::from_ref(member) as usize)).copied())
    else {
        return Err(fault(NO_SUCH_MEMBER));
    };
    let entry = bound.member;
    // An interface's entry takes that interface's pointer of the object, held for the call.
    let interface = match bound.interface {
        None => None,
        Some(iid) => {
            let mut pointer = ptr::null_mut();
            // SAFETY: a live object; QueryInterface is its first slot.
            let status = unsafe {
                ((*object.vtbl()).query_interface)(object.raw_iunknown().cast(), &iid, &mut pointer)
            };
            if status < 0 || pointer.is_null() {
                return Err(fault(NO_SUCH_MEMBER));
            }
            // SAFETY: the reference QueryInterface added, released when the call is over.
            unsafe { ObjectRef::from_raw_iunknown_owned(pointer.cast()) }
        }
    };
    let this = interface.as_ref().unwrap_or(object).raw_iunknown();
    let count = entry.parameters.len();
    if arguments.len() != count {
        return Err(fault(WRONG_ARGUMENTS));
    }
    // An object a foreign thread released ends before this member's body runs.
    // SAFETY: the owning thread, between statements of no VBA code of its own.
    unsafe { drain(context) };
    // cells[0] is the object; cells[1 + n] is parameter n.
    let mut cells = vec![Cell::ZERO; count + 1];
    // A ByRef parameter's storage of its own type, which stays in place.
    let mut references: Vec<Option<(Cell, u16)>> = vec![None; count];
    // By-value Strings, Objects and Variants the call borrows.
    let mut borrowed: Vec<(Cell, u16)> = Vec::new();
    cells[0] = Cell::pointer(this.cast());
    let mut prepared = Ok(());
    for parameter in 0..count {
        let declared = entry.parameters[parameter];
        let base = declared & !VT_BYREF;
        let value = &arguments[parameter];
        let omitted =
            value.core().raw_vt() == VT_ERROR && value.as_scode() == Some(DISP_E_PARAMNOTFOUND);
        let optional = member
            .params
            .get(parameter)
            .is_some_and(|known| known.optional);
        // SAFETY: each cell is new and of the parameter's type; `references` never moves.
        let step = unsafe {
            if omitted && !optional {
                Err(NOT_OPTIONAL)
            } else if declared & VT_BYREF == 0 {
                let mut cell = Cell::ZERO;
                coerce(value, base)
                    .and_then(|value| store_typed(cell.0.as_mut_ptr(), base, value))
                    .map(|()| {
                        cells[1 + parameter] = cell;
                        if matches!(base, VT_VARIANT | VT_BSTR | VT_DISPATCH) {
                            borrowed.push((cell, base));
                        }
                    })
            } else if let Some(first) = aliases
                .get(parameter)
                .copied()
                .filter(|first| *first < parameter && entry.parameters[*first] == declared)
                .filter(|first| references[*first].is_some())
            {
                // The caller passed one variable twice: both parameters are that variable.
                cells[1 + parameter] = cells[1 + first];
                Ok(())
            } else {
                let mut cell = Cell::ZERO;
                coerce(value, base)
                    .and_then(|value| store_typed(cell.0.as_mut_ptr(), base, value))
                    .map(|()| {
                        let slot = references[parameter].insert((cell, base));
                        cells[1 + parameter] = Cell::pointer(slot.0.address());
                    })
            }
        };
        if let Err(number) = step {
            prepared = Err(number);
            break;
        }
    }
    let mut output = Cell::ZERO;
    let mut status = 0i64;
    let mut failure = None;
    let called = prepared.is_ok();
    if called {
        let mut pointers: Vec<*mut c_void> = cells.iter_mut().map(Cell::address).collect();
        let mut out_pointer = Cell::pointer(output.address());
        if entry.result.is_some() {
            pointers.push(out_pointer.address());
        }
        // SAFETY: the cells match the entry's prepared signature and outlive the call. The
        // failed entry's error is read before anything of the call is released.
        unsafe {
            entry
                .call
                .invoke_cells(&mut pointers, (&raw mut status).cast());
            if (status as i32) < 0 {
                failure = Some(last_error(context, status as i32));
            }
        }
    }
    // SAFETY: every reference and borrowed cell is initialised and used once more here.
    unsafe {
        for (parameter, reference) in references.iter_mut().enumerate() {
            let Some((cell, vt)) = reference else {
                continue;
            };
            // Report writes made by the member even if it raised a run-time error.
            if called && let Ok(value) = read_typed(cell.0.as_ptr(), *vt) {
                arguments[parameter] = value;
            }
            clear_typed(cell.0.as_mut_ptr(), *vt);
        }
        if called {
            for parameter in 0..count {
                let first = aliases.get(parameter).copied().unwrap_or(parameter);
                if first < parameter
                    && references[parameter].is_none()
                    && references[first].is_some()
                    && let Ok(value) = arguments[first].try_clone()
                {
                    arguments[parameter] = value;
                }
            }
        }
        for (mut cell, vt) in borrowed {
            clear_typed(cell.0.as_mut_ptr(), vt);
        }
    }
    prepared.map_err(fault)?;
    if let Some(failure) = failure {
        return Err(failure);
    }
    match entry.result {
        // SAFETY: a successful entry initialised its result cell, read and released once.
        Some(vt) => unsafe {
            let value = read_typed(output.0.as_ptr(), vt);
            clear_typed(output.0.as_mut_ptr(), vt);
            value.map_err(fault)
        },
        None => Ok(Variant::empty()),
    }
}

/// The image's compiled members, as the runtime's `IDispatch::Invoke` calls them.
struct Invoker(*mut Context);

impl MemberInvoker for Invoker {
    fn invoke_member(
        &mut self,
        object: ObjectRef,
        member: &'static RuntimeMemberDescriptor,
        _: RuntimeMemberInvokeKind,
        arguments: &mut [Variant],
        aliases: &[usize],
    ) -> Result<Variant, MemberFault> {
        // A member this call reaches again (its own code calls out, and that calls back)
        // runs through the scope, not through the owner's cell this call holds.
        let mut nested = Invoker(self.0);
        // SAFETY: `nested` outlives the scope and nothing else uses it.
        let _scope = unsafe {
            MemberInvokerScope::enter(NonNull::from(&mut nested as &mut dyn MemberInvoker))
        };
        let context = self.0;
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: the runtime calls its invoker on the owning thread with a live object.
            unsafe { run(context, &object, member, arguments, aliases) }
        }))
        .unwrap_or_else(|_| Err(MemberFault::from_number(INTERNAL)))
    }
}

unsafe extern "system" fn factory_query(
    this: *mut ClassFactory,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: a live factory self and a writable out pointer.
    unsafe {
        out.write(ptr::null_mut());
        if iid.is_null() {
            return E_POINTER;
        }
        if *iid == IID_IUNKNOWN || *iid == IID_ICLASSFACTORY {
            factory_add(this);
            out.write(this.cast());
            0
        } else {
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn factory_add(this: *mut ClassFactory) -> u32 {
    // SAFETY: a live factory owns its atomic count.
    unsafe { (*this).references.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe extern "system" fn factory_release(this: *mut ClassFactory) -> u32 {
    // SAFETY: the caller transfers one reference; the last one frees the factory, which
    // holds no VBA state.
    unsafe {
        let remaining = (*this).references.fetch_sub(1, Ordering::AcqRel) - 1;
        if remaining == 0 {
            drop(Box::from_raw(this));
            LIVE.fetch_sub(1, Ordering::AcqRel);
        }
        remaining
    }
}

unsafe extern "system" fn factory_create(
    this: *mut ClassFactory,
    outer: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    let work = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: the pointers belong to the live factory and its caller; no compiled
        // constructor runs before the thread and aggregation checks.
        unsafe {
            out.write(ptr::null_mut());
            if !owner() {
                return E_WRONG_THREAD;
            }
            let Some(server) = server() else {
                return E_UNEXPECTED;
            };
            drain(server.context);
            if !outer.is_null() {
                return CLASS_E_NOAGGREGATION;
            }
            if iid.is_null() {
                return E_POINTER;
            }
            let Some(constructor) = (*(*this).class).constructor else {
                return CLASS_E_CLASSNOTAVAILABLE;
            };
            let mut instance = ptr::null_mut();
            let status = constructor(&mut instance);
            if status < 0 {
                return status;
            }
            // The new object is the project instance: it answers for its own interfaces,
            // and one that has none of `iid` ends here, as any object does.
            let Some(object) = ObjectRef::from_raw_iunknown_owned(instance.cast()) else {
                return E_FAIL;
            };
            ((*object.vtbl()).query_interface)(object.raw_iunknown().cast(), iid, out)
        }
    }));
    work.unwrap_or(E_UNEXPECTED)
}

unsafe extern "system" fn factory_lock(_: *mut ClassFactory, lock: i32) -> i32 {
    if lock != 0 {
        LIVE.fetch_add(1, Ordering::AcqRel);
    } else {
        // An unlock without its lock must not count a live object as gone.
        // `try_update` is the newer name, but Rust 1.94, with which DNA Calc builds, lacks it.
        #[allow(deprecated)]
        let _ = LIVE.fetch_update(Ordering::AcqRel, Ordering::Acquire, |live| {
            (live > 0).then(|| live - 1)
        });
    }
    0
}

/// `DllGetClassObject` of a compiled COM library: the class object of `clsid`.
///
/// # Safety
/// The generated export passes its image's state, its filled entry table of `count`
/// addresses and its class-table JSON; `clsid`, `iid` and `out` are the caller's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_com_class_object(
    context: *mut Context,
    table: *const usize,
    count: usize,
    metadata: *const u8,
    len: usize,
    clsid: *const Guid,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    let work = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: see the function's contract; the class table is built once, on the
        // owning thread, and never freed.
        unsafe {
            out.write(ptr::null_mut());
            if clsid.is_null() || iid.is_null() {
                return E_POINTER;
            }
            if !owner() {
                return E_WRONG_THREAD;
            }
            if server().is_none() {
                if metadata.is_null() {
                    return E_POINTER;
                }
                let metadata = std::slice::from_raw_parts(metadata, len);
                match build(context, table, count, metadata) {
                    Ok(built) => {
                        SERVER.store(Box::into_raw(Box::new(built)), Ordering::Release);
                        calcvba_runtime::object_owner::set_parked_termination_hook(Some(parked));
                    }
                    Err(message) => {
                        eprintln!("CalcVBA COM library: {message}");
                        return E_UNEXPECTED;
                    }
                }
            }
            drain(context);
            let Some(class) = server().and_then(|server| {
                server
                    .classes
                    .iter()
                    .find(|class| class.clsid == *clsid && class.constructor.is_some())
            }) else {
                return CLASS_E_CLASSNOTAVAILABLE;
            };
            let factory = Box::into_raw(Box::new(ClassFactory {
                table: &FACTORY_TABLE,
                references: AtomicU32::new(1),
                class,
            }));
            LIVE.fetch_add(1, Ordering::AcqRel);
            let status = factory_query(factory, iid, out);
            factory_release(factory);
            status
        }
    }));
    work.unwrap_or(E_UNEXPECTED)
}

/// `DllCanUnloadNow` of a compiled COM library: S_OK when no project object, class factory
/// or server lock is alive.
///
/// # Safety
/// The generated export passes its image's state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_com_can_unload(context: *mut Context) -> i32 {
    if super::owner::is_owner() && server().is_some() {
        // SAFETY: the owning thread ends the objects foreign threads released.
        unsafe { drain(context) };
    }
    if LIVE.load(Ordering::Acquire) == 0 {
        0
    } else {
        S_FALSE
    }
}
