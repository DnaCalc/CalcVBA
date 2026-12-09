//! A compiled in-process COM server (`OutputType=ComLibrary`): class objects, instances
//! with a dual vtable over the image's compiled entries, and `IDispatch` answered from the
//! image's own class table. It needs no registry, no type library and no oleaut32, so the
//! same server loads where there is no system COM. Every VBA body, constructor and
//! `Class_Terminate` runs on the image's owning thread.
use calcvba_automation::{
    bstr::BStr,
    com::{Guid, IID_IDISPATCH, IID_IUNKNOWN},
    object_ref::{ObjectRef, RawRuntimeIUnknown},
    variant::VariantCore,
};
use calcvba_com::windows_ffi_bridge::{FfiParamType, FfiReturnType, PreparedNativeCall};
use calcvba_rt_abi::native_export::{Context, E_WRONG_THREAD, NativeComLibrary};
use calcvba_runtime::Variant;
use std::{
    ffi::c_void,
    ptr,
    sync::{
        Mutex,
        atomic::{AtomicPtr, AtomicU32, AtomicUsize, Ordering},
    },
};

const S_FALSE: i32 = 1;
const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
const E_POINTER: i32 = 0x8000_4003u32 as i32;
const E_FAIL: i32 = 0x8000_4005u32 as i32;
const E_UNEXPECTED: i32 = 0x8000_FFFFu32 as i32;
const CLASS_E_NOAGGREGATION: i32 = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: i32 = 0x8004_0111u32 as i32;
const DISP_E_MEMBERNOTFOUND: i32 = 0x8002_0003u32 as i32;
const DISP_E_PARAMNOTFOUND: i32 = 0x8002_0004u32 as i32;
const DISP_E_TYPEMISMATCH: i32 = 0x8002_0005u32 as i32;
const DISP_E_UNKNOWNNAME: i32 = 0x8002_0006u32 as i32;
const DISP_E_EXCEPTION: i32 = 0x8002_0009u32 as i32;
const DISP_E_OVERFLOW: i32 = 0x8002_000Au32 as i32;
const DISP_E_BADPARAMCOUNT: i32 = 0x8002_000Eu32 as i32;
const DISP_E_PARAMNOTOPTIONAL: i32 = 0x8002_000Fu32 as i32;
const IID_ICLASSFACTORY: Guid = Guid::new(1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const DISPID_UNKNOWN: i32 = -1;
const DISPID_PROPERTYPUT: i32 = -3;
const PUT: u16 = 4 | 8;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_ERROR: u16 = 10;
const VT_VARIANT: u16 = 12;
const VT_UNKNOWN: u16 = 13;
const VT_BYREF: u16 = 0x4000;

type Construct = unsafe extern "C" fn(*mut *mut c_void) -> i32;
type ReleaseInstance = unsafe extern "C" fn(*mut *mut c_void) -> i32;

struct Member {
    /// Lower-case, for `GetIDsOfNames`.
    name: String,
    parameter_names: Vec<String>,
    dispid: i32,
    kind: u16,
    parameters: Vec<u16>,
    optional: Vec<bool>,
    result: Option<u16>,
    call: PreparedNativeCall,
}

struct Class {
    clsid: Guid,
    iid: Guid,
    /// The dual interface: IUnknown, IDispatch, then the compiled entries.
    table: Vec<usize>,
    constructor: Construct,
    release: ReleaseInstance,
    members: Vec<Member>,
    context: *mut Context,
}

struct Server {
    classes: Vec<Class>,
}

#[repr(C)]
struct Object {
    table: *const usize,
    /// The compiled entries load this second word: the project instance.
    instance: *mut c_void,
    references: AtomicU32,
    class: *const Class,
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

#[repr(C)]
struct DispParams {
    arguments: *mut VariantCore,
    named: *const i32,
    count: u32,
    named_count: u32,
}

#[repr(C)]
struct ExcepInfo {
    code: u16,
    reserved: u16,
    source: *mut u16,
    description: *mut u16,
    help_file: *mut u16,
    help_context: u32,
    reserved_pointer: *mut c_void,
    deferred_fill_in: *mut c_void,
    scode: i32,
}

/// The image's class table, built on the owning thread by the first `DllGetClassObject`.
static SERVER: AtomicPtr<Server> = AtomicPtr::new(ptr::null_mut());
/// Live instances and server locks: `DllCanUnloadNow` answers S_OK at zero.
static LIVE: AtomicUsize = AtomicUsize::new(0);
/// Instances whose last reference a foreign thread released. Their `Class_Terminate` runs
/// at the owning thread's next call into the server.
static PENDING: Mutex<Vec<usize>> = Mutex::new(Vec::new());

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
    let mut classes = Vec::new();
    for class in library.classes {
        let mut slots = vec![
            query as *const () as usize,
            add as *const () as usize,
            release as *const () as usize,
            type_info_count as *const () as usize,
            type_info as *const () as usize,
            ids_of_names as *const () as usize,
            invoke as *const () as usize,
        ];
        let mut members = Vec::new();
        for member in class.members {
            let address = entry(member.entry)?;
            slots.push(address);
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
                name: member.name.to_lowercase(),
                parameter_names: member
                    .parameter_names
                    .iter()
                    .map(|name| name.to_lowercase())
                    .collect(),
                dispid: member.dispid,
                kind: member.kind,
                parameters: member.parameters,
                optional: member.optional,
                result: member.result,
                call: PreparedNativeCall::new_with_params(address, &signature, FfiReturnType::Long),
            });
        }
        // SAFETY: the entry table holds compiled wrappers of exactly these signatures.
        let (constructor, release) = unsafe {
            (
                std::mem::transmute::<usize, Construct>(entry(class.constructor)?),
                std::mem::transmute::<usize, ReleaseInstance>(entry(class.release)?),
            )
        };
        classes.push(Class {
            clsid: guid(&class.clsid)?,
            iid: guid(&class.iid)?,
            table: slots,
            constructor,
            release,
            members,
            context,
        });
    }
    Ok(Server { classes })
}

/// Whether the calling thread owns the image; the first caller becomes its owner.
fn owner() -> bool {
    super::owner::cvb_enter_scalar() == 0
}

/// Run the `Class_Terminate` of the instances foreign threads released.
unsafe fn drain() {
    let pending = match PENDING.lock() {
        Ok(mut pending) => std::mem::take(&mut *pending),
        Err(_) => return,
    };
    for object in pending {
        // SAFETY: a foreign final release queued this live, unreferenced instance once.
        unsafe { dispose(object as *mut Object) };
    }
}

unsafe fn dispose(this: *mut Object) {
    // SAFETY: the last reference went; the owning thread releases the project instance,
    // which runs its Class_Terminate.
    unsafe {
        let mut object = Box::from_raw(this);
        let status = ((*object.class).release)(&mut object.instance);
        if status < 0 {
            eprintln!("compiled object release failed: {status:#x}");
        }
        LIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "system" fn query(this: *mut Object, iid: *const Guid, out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: a live COM self and a writable out pointer; a null IID is refused.
    unsafe {
        out.write(ptr::null_mut());
        if iid.is_null() {
            return E_POINTER;
        }
        if *iid == IID_IUNKNOWN || *iid == IID_IDISPATCH || *iid == (*(*this).class).iid {
            add(this);
            out.write(this.cast());
            0
        } else {
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn add(this: *mut Object) -> u32 {
    // SAFETY: a live COM self; the count alone is thread-safe.
    unsafe { (*this).references.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe extern "system" fn release(this: *mut Object) -> u32 {
    // SAFETY: every caller owns one reference. No VBA body or finalizer runs on a foreign
    // thread: its final release queues the instance for the owning thread.
    unsafe {
        let remaining = (*this).references.fetch_sub(1, Ordering::AcqRel) - 1;
        if remaining == 0 {
            if super::owner::is_owner() {
                dispose(this);
            } else if let Ok(mut pending) = PENDING.lock() {
                pending.push(this as usize);
            }
        }
        remaining
    }
}

unsafe extern "system" fn type_info_count(_: *mut Object, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: the caller's writable UINT. The server carries no ITypeInfo.
    unsafe { out.write(0) };
    0
}

unsafe extern "system" fn type_info(_: *mut Object, _: u32, _: u32, out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: the caller's writable out pointer.
    unsafe { out.write(ptr::null_mut()) };
    E_NOTIMPL
}

unsafe fn wide(text: *const u16) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: a NUL-terminated UTF-16 name the caller keeps live.
    unsafe {
        let mut len = 0;
        while text.add(len).read() != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(text, len)).to_lowercase()
    }
}

/// The first name is a member; the others are its parameters, whose DISPID is their
/// position, as with a type library.
unsafe extern "system" fn ids_of_names(
    this: *mut Object,
    _: *const Guid,
    names: *const *const u16,
    count: u32,
    _: u32,
    ids: *mut i32,
) -> i32 {
    if names.is_null() || ids.is_null() || count == 0 {
        return E_POINTER;
    }
    // SAFETY: the caller supplies `count` names and writable DISPIDs; the class is immutable.
    unsafe {
        let class = &*(*this).class;
        let name = wide(names.read());
        let found: Vec<&Member> = class.members.iter().filter(|m| m.name == name).collect();
        let mut status = 0;
        ids.write(found.first().map_or(DISPID_UNKNOWN, |member| member.dispid));
        if found.is_empty() {
            status = DISP_E_UNKNOWNNAME;
        }
        for index in 1..count as usize {
            let parameter = wide(names.add(index).read());
            let position = found.iter().find_map(|member| {
                member
                    .parameter_names
                    .iter()
                    .position(|name| *name == parameter)
            });
            ids.add(index)
                .write(position.map_or(DISPID_UNKNOWN, |position| position as i32));
            if position.is_none() {
                status = DISP_E_UNKNOWNNAME;
            }
        }
        status
    }
}

/// One typed cell: a scalar in its first bytes, a pointer, or a whole `VARIANT`.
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

/// A coercion failure as `Invoke` reports it.
fn mismatch(code: i32) -> i32 {
    if code == 6 {
        DISP_E_OVERFLOW
    } else {
        DISP_E_TYPEMISMATCH
    }
}

/// An owning copy of the value at `pointer`, a typed cell of `vt`.
unsafe fn read_typed(pointer: *const u8, vt: u16) -> Result<Variant, i32> {
    // SAFETY: the caller keeps a live cell of exactly this type.
    unsafe {
        match vt {
            VT_VARIANT => Variant::from_trusted_cell(&*pointer.cast::<VariantCore>())
                .map_err(|_| DISP_E_TYPEMISMATCH),
            VT_BSTR => BStr::clone_from_raw_bstr(pointer.cast::<*mut u16>().read())
                .map(Variant::from_string)
                .map_err(|_| DISP_E_TYPEMISMATCH),
            VT_DISPATCH | VT_UNKNOWN => Ok(ObjectRef::from_raw_iunknown_addref(
                pointer.cast::<*mut RawRuntimeIUnknown>().read(),
            )
            .map_or_else(Variant::nothing, Variant::from_object_ref)),
            2..=7 | 11 | 17 | 20 => {
                let mut bytes = [0u8; 24];
                bytes[..2].copy_from_slice(&vt.to_le_bytes());
                ptr::copy_nonoverlapping(pointer, bytes.as_mut_ptr().add(8), width(vt));
                Variant::from_wire_bytes(bytes).map_err(|_| DISP_E_TYPEMISMATCH)
            }
            _ => Err(DISP_E_TYPEMISMATCH),
        }
    }
}

/// An owning copy of an argument's value, through its reference if it is one.
unsafe fn read_argument(argument: *const VariantCore) -> Result<Variant, i32> {
    // SAFETY: the caller's live VARIANTARG.
    unsafe {
        let vt = argument.cast::<u16>().read();
        if vt & VT_BYREF == 0 {
            return read_typed(argument.cast(), VT_VARIANT);
        }
        let pointer = argument.cast::<u8>().add(8).cast::<*const u8>().read();
        if pointer.is_null() {
            return Err(DISP_E_TYPEMISMATCH);
        }
        read_typed(pointer, vt & !VT_BYREF)
    }
}

/// `value` as type `vt`, by VBA's conversion.
fn coerce(value: &Variant, vt: u16) -> Result<Variant, i32> {
    if value.core().raw_vt() == vt {
        return value.try_clone().map_err(|_| DISP_E_TYPEMISMATCH);
    }
    if vt == VT_DISPATCH {
        return if value.vtype() == calcvba_runtime::VarType::Object {
            value.try_clone().map_err(|_| DISP_E_TYPEMISMATCH)
        } else {
            Err(DISP_E_TYPEMISMATCH)
        };
    }
    calcvba_eval::arith::coerce_for_byref_target(value, vt).map_err(|error| mismatch(error.code))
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
                    .map_err(|_| DISP_E_TYPEMISMATCH)?
                    .ok_or(DISP_E_TYPEMISMATCH)?;
                cell.cast::<*mut u16>().write(text.into_raw_bstr());
            }
            VT_DISPATCH => {
                let object = dispatch_pointer(&value)?;
                cell.cast::<*mut c_void>().write(object);
            }
            VT_UNKNOWN => {
                if value.vtype() != calcvba_runtime::VarType::Object {
                    return Err(DISP_E_TYPEMISMATCH);
                }
                let object = value
                    .as_object_ref()
                    .map_or(ptr::null_mut(), ObjectRef::into_raw_iunknown);
                cell.cast::<*mut RawRuntimeIUnknown>().write(object);
            }
            _ => ptr::copy_nonoverlapping(value.to_wire_bytes().as_ptr().add(8), cell, width(vt)),
        }
    }
    Ok(())
}

/// An owned `IDispatch*` (or null for Nothing) of an object value.
fn dispatch_pointer(value: &Variant) -> Result<*mut c_void, i32> {
    if value.vtype() != calcvba_runtime::VarType::Object {
        return Err(DISP_E_TYPEMISMATCH);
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
        Err(DISP_E_TYPEMISMATCH)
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

/// Where a ByRef parameter's temporary goes after the call.
enum CopyBack {
    None,
    /// The caller's `VARIANT`, which takes the parameter's type.
    Variant(*mut Variant),
    /// The caller's typed cell.
    Typed(*mut u8, u16),
}

struct Temporary {
    cell: Cell,
    vt: u16,
    live: bool,
    back: CopyBack,
}

unsafe fn call_member(
    this: *mut Object,
    member: &Member,
    params: &DispParams,
    result: *mut VariantCore,
    argument_error: *mut u32,
) -> Result<i32, i32> {
    let total = params.count as usize;
    let named = params.named_count as usize;
    let count = member.parameters.len();
    // Each parameter's VARIANTARG position, positional first, then by name.
    let mut positions: Vec<Option<usize>> = vec![None; count];
    let mut named_start = 0;
    // SAFETY: the caller's DISPPARAMS: `total` arguments in reverse order, `named` DISPIDs.
    unsafe {
        if named > total || (named > 0 && params.named.is_null()) {
            return Err(DISP_E_BADPARAMCOUNT);
        }
        if member.kind & PUT != 0 && named > 0 && params.named.read() == DISPID_PROPERTYPUT {
            // The new value is the last parameter.
            if count == 0 {
                return Err(DISP_E_BADPARAMCOUNT);
            }
            positions[count - 1] = Some(0);
            named_start = 1;
        }
        for index in named_start..named {
            let parameter = params.named.add(index).read();
            if parameter < 0 || parameter as usize >= count {
                return Err(DISP_E_PARAMNOTFOUND);
            }
            if positions[parameter as usize].replace(index).is_some() {
                return Err(DISP_E_BADPARAMCOUNT);
            }
        }
    }
    let positional = total - named;
    if positional > count {
        return Err(DISP_E_BADPARAMCOUNT);
    }
    for (parameter, position) in positions.iter_mut().enumerate().take(positional) {
        if position.replace(total - 1 - parameter).is_some() {
            return Err(DISP_E_BADPARAMCOUNT);
        }
    }
    let fail = |position: Option<usize>, code: i32| -> i32 {
        if let (Some(position), false) = (position, argument_error.is_null()) {
            // SAFETY: the caller's writable argument index.
            unsafe { argument_error.write(position as u32) };
        }
        code
    };
    // cells[0] is this; cells[1 + n] parameter n; the last one the result's address.
    let mut cells = vec![Cell::ZERO; count + 2];
    let mut temporaries: Vec<Temporary> = (0..count)
        .map(|_| Temporary {
            cell: Cell::ZERO,
            vt: 0,
            live: false,
            back: CopyBack::None,
        })
        .collect();
    // By-value Strings, Objects and Variants the call borrows.
    let mut borrowed: Vec<(Cell, u16)> = Vec::new();
    cells[0] = Cell::pointer(this.cast());
    let mut outcome = Ok(());
    for parameter in 0..count {
        let declared = member.parameters[parameter];
        let base = declared & !VT_BYREF;
        let position = positions[parameter];
        // SAFETY: a position selects one of the caller's live arguments.
        let argument = position.map(|position| unsafe { params.arguments.add(position) });
        let step = (|| -> Result<(), i32> {
            // SAFETY: each argument is the caller's live VARIANTARG; temporaries and borrowed
            // cells stay in place until the call returned.
            unsafe {
                let value = match argument {
                    Some(argument) => {
                        let value = read_argument(argument)?;
                        let omitted = value.core().raw_vt() == VT_ERROR
                            && value.as_scode() == Some(DISP_E_PARAMNOTFOUND);
                        if omitted && !member.optional.get(parameter).copied().unwrap_or(false) {
                            return Err(DISP_E_PARAMNOTOPTIONAL);
                        }
                        value
                    }
                    None if member.optional.get(parameter).copied().unwrap_or(false) => {
                        Variant::from_scode(DISP_E_PARAMNOTFOUND)
                    }
                    None => return Err(DISP_E_BADPARAMCOUNT),
                };
                if declared & VT_BYREF == 0 {
                    let mut cell = Cell::ZERO;
                    store_typed(cell.0.as_mut_ptr(), base, coerce(&value, base)?)?;
                    cells[1 + parameter] = cell;
                    if matches!(base, VT_VARIANT | VT_BSTR | VT_DISPATCH) {
                        borrowed.push((cell, base));
                    }
                    return Ok(());
                }
                let vt = argument.map_or(0, |argument| argument.cast::<u16>().read());
                let target = argument.map_or(ptr::null_mut(), |argument| {
                    argument.cast::<u8>().add(8).cast::<*mut u8>().read()
                });
                if vt == VT_BYREF | base && !target.is_null() {
                    // The caller's own storage has the parameter's type.
                    cells[1 + parameter] = Cell::pointer(target.cast());
                    return Ok(());
                }
                if vt == VT_BYREF | VT_VARIANT
                    && !target.is_null()
                    && target.cast::<u16>().read() == base
                    && base != VT_VARIANT
                {
                    // A Variant of the parameter's type: pass its payload.
                    cells[1 + parameter] = Cell::pointer(target.add(8).cast());
                    return Ok(());
                }
                let temporary = &mut temporaries[parameter];
                store_typed(temporary.cell.0.as_mut_ptr(), base, coerce(&value, base)?)?;
                temporary.vt = base;
                temporary.live = true;
                temporary.back = if vt == VT_BYREF | VT_VARIANT && !target.is_null() {
                    CopyBack::Variant(target.cast())
                } else if vt & VT_BYREF != 0 && !target.is_null() {
                    CopyBack::Typed(target, vt & !VT_BYREF)
                } else {
                    CopyBack::None
                };
                cells[1 + parameter] = Cell::pointer(temporary.cell.address());
                Ok(())
            }
        })();
        if let Err(code) = step {
            outcome = Err(fail(position, code));
            break;
        }
    }
    let mut output = Cell::ZERO;
    let mut status = 0i64;
    if outcome.is_ok() {
        let mut pointers: Vec<*mut c_void> = cells[..=count]
            .iter_mut()
            .map(|cell| cell.address())
            .collect();
        let mut out_pointer = Cell::pointer(output.address());
        if member.result.is_some() {
            pointers.push(out_pointer.address());
        }
        // SAFETY: the cells match the entry's prepared signature and outlive the call.
        unsafe {
            member
                .call
                .invoke_cells(&mut pointers, (&raw mut status).cast());
        }
    }
    let status = status as i32;
    // SAFETY: every temporary and borrowed cell is initialised and used once more here.
    unsafe {
        for temporary in &mut temporaries {
            if !temporary.live {
                continue;
            }
            let cell = temporary.cell.0.as_mut_ptr();
            match temporary.back {
                CopyBack::None => clear_typed(cell, temporary.vt),
                CopyBack::Variant(target) => {
                    // The caller's Variant takes the parameter's value and type.
                    let value = read_typed(cell, temporary.vt);
                    clear_typed(cell, temporary.vt);
                    if let Ok(value) = value {
                        *target = value;
                    }
                }
                CopyBack::Typed(target, vt) => {
                    let value = read_typed(cell, temporary.vt).and_then(|v| coerce(&v, vt));
                    clear_typed(cell, temporary.vt);
                    if let Ok(value) = value {
                        let mut converted = Cell::ZERO;
                        if store_typed(converted.0.as_mut_ptr(), vt, value).is_ok() {
                            clear_typed(target, vt);
                            ptr::copy_nonoverlapping(
                                converted.0.as_ptr(),
                                target,
                                if vt == VT_VARIANT { 24 } else { width(vt) },
                            );
                        }
                    }
                }
            }
        }
        for (mut cell, vt) in borrowed {
            clear_typed(cell.0.as_mut_ptr(), vt);
        }
    }
    outcome?;
    if status < 0 {
        return Ok(status);
    }
    // SAFETY: a successful entry initialised its result cell; `result` is null or the
    // caller's writable VARIANT.
    unsafe {
        let value = match member.result {
            Some(vt) => {
                let value = read_typed(output.0.as_ptr(), vt);
                clear_typed(output.0.as_mut_ptr(), vt);
                value?
            }
            None => Variant::empty(),
        };
        if !result.is_null() {
            result.cast::<Variant>().write(value);
        }
    }
    Ok(0)
}

unsafe extern "system" fn invoke(
    this: *mut Object,
    dispid: i32,
    _: *const Guid,
    _: u32,
    flags: u16,
    params: *mut DispParams,
    result: *mut VariantCore,
    exception: *mut ExcepInfo,
    argument_error: *mut u32,
) -> i32 {
    if !owner() {
        return E_WRONG_THREAD;
    }
    let work = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: a live COM self on the owning thread; the caller's DISPPARAMS, result,
        // EXCEPINFO and argument index are null or valid for the call.
        unsafe {
            drain();
            let class = &*(*this).class;
            let empty = DispParams {
                arguments: ptr::null_mut(),
                named: ptr::null(),
                count: 0,
                named_count: 0,
            };
            let params = if params.is_null() { &empty } else { &*params };
            let put = flags & PUT != 0;
            let Some(member) = class.members.iter().find(|member| {
                member.dispid == dispid
                    && member.kind & flags != 0
                    // A put and a get of one property differ only in what the caller asks.
                    && (member.kind & PUT != 0) == put
            }) else {
                return DISP_E_MEMBERNOTFOUND;
            };
            match call_member(this, member, params, result, argument_error) {
                Err(code) => code,
                Ok(0) => 0,
                Ok(status) => {
                    if !exception.is_null() {
                        let mut source = ptr::null_mut();
                        let mut description = ptr::null_mut();
                        let mut help_file = ptr::null_mut();
                        let mut help_context = 0;
                        super::thread::cvb_get_last_error(
                            class.context,
                            &mut source,
                            &mut description,
                        );
                        super::thread::cvb_get_error_help(
                            class.context,
                            &mut help_file,
                            &mut help_context,
                        );
                        exception.write(ExcepInfo {
                            code: 0,
                            reserved: 0,
                            source,
                            description,
                            help_file,
                            help_context: help_context as u32,
                            reserved_pointer: ptr::null_mut(),
                            deferred_fill_in: ptr::null_mut(),
                            scode: status,
                        });
                    }
                    DISP_E_EXCEPTION
                }
            }
        }
    }));
    work.unwrap_or(E_UNEXPECTED)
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
    // SAFETY: the pointers belong to the live factory and its caller; no compiled
    // constructor runs before the thread, aggregation and IID checks.
    unsafe {
        out.write(ptr::null_mut());
        if !owner() {
            return E_WRONG_THREAD;
        }
        drain();
        let class = &*(*this).class;
        if !outer.is_null() {
            return CLASS_E_NOAGGREGATION;
        }
        if iid.is_null() {
            return E_POINTER;
        }
        if *iid != IID_IUNKNOWN && *iid != IID_IDISPATCH && *iid != class.iid {
            return E_NOINTERFACE;
        }
        let mut instance = ptr::null_mut();
        let status = (class.constructor)(&mut instance);
        if status < 0 {
            return status;
        }
        if instance.is_null() {
            return E_FAIL;
        }
        LIVE.fetch_add(1, Ordering::AcqRel);
        out.write(
            Box::into_raw(Box::new(Object {
                table: class.table.as_ptr(),
                instance,
                references: AtomicU32::new(1),
                class,
            }))
            .cast(),
        );
        0
    }
}

unsafe extern "system" fn factory_lock(_: *mut ClassFactory, lock: i32) -> i32 {
    if lock != 0 {
        LIVE.fetch_add(1, Ordering::AcqRel);
    } else {
        LIVE.fetch_sub(1, Ordering::AcqRel);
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
            drain();
            let mut server = SERVER.load(Ordering::Acquire);
            if server.is_null() {
                let metadata = std::slice::from_raw_parts(metadata, len);
                match build(context, table, count, metadata) {
                    Ok(built) => {
                        server = Box::into_raw(Box::new(built));
                        SERVER.store(server, Ordering::Release);
                    }
                    Err(message) => {
                        eprintln!("CalcVBA COM library: {message}");
                        return E_UNEXPECTED;
                    }
                }
            }
            let Some(class) = (*server).classes.iter().find(|class| class.clsid == *clsid) else {
                return CLASS_E_CLASSNOTAVAILABLE;
            };
            let factory = Box::into_raw(Box::new(ClassFactory {
                table: &FACTORY_TABLE,
                references: AtomicU32::new(1),
                class,
            }));
            let status = factory_query(factory, iid, out);
            factory_release(factory);
            status
        }
    }));
    work.unwrap_or(E_UNEXPECTED)
}

/// `DllCanUnloadNow` of a compiled COM library: S_OK when no instance and no server lock
/// is alive.
///
/// # Safety
/// The generated export passes its image's state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_com_can_unload(_context: *mut Context) -> i32 {
    if super::owner::is_owner() {
        // SAFETY: the owning thread runs the queued finalizers.
        unsafe { drain() };
    }
    if LIVE.load(Ordering::Acquire) == 0 {
        0
    } else {
        S_FALSE
    }
}
