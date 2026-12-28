//! `Declare` calls over the runtime cells (design doc, step 9): the callee gets the caller's
//! storage itself wherever VBA passes it, and copies are made only where VBA makes them.
//!
//! - A ByRef scalar, Variant, typed array or array element is the address of the caller's
//!   storage (the `VT_BYREF` reference's target), so the callee writes the variable directly and
//!   two arguments naming one variable are one address. A ByRef argument of another type (an
//!   expression, or a variable of a different type) gets a temporary of the parameter's type,
//!   written back through the reference after the call.
//! - A String (ByVal or ByRef, also inside `As Any`) is an ANSI BSTR temporary, as VBA converts
//!   it (best-fit `CP_ACP`; Windows-1252 off Windows); a null BSTR is a null pointer. After the call the temporary is
//!   converted back at its full byte length into the variable when there is one (a ByVal String
//!   variable binds as a reference for that copy-back, the pre-sized-buffer idiom).
//! - String arrays and records holding Strings are ANSI copies converted back after the call;
//!   other arrays pass the `SAFEARRAY*` slot itself.
//! - ByVal scalars take VBA's argument coercion (rounding, overflow), never truncation; a ByVal
//!   object is its interface pointer; a ByVal Variant is a pointer to a copy of the cell (x64).
//! - A Variant result moves into the runtime as it is.
//!
//! The library, the entry point and a libffi CIF are prepared once per `Declare` and kept.
use super::StandardHostServices;
use crate::error::{HalError, HalResult};
use crate::model::{CapabilityId, HalProfileId, native_host_profile};
use crate::traits::{DynLinkDescriptorView, write_through_reference};
use calcvba_com::call::{ComArg, ComArgValue};
use calcvba_com::windows_ffi_bridge::{
    FfiParamType, FfiReturnType, OwnedLibrary, PreparedNativeCall, get_proc_address,
    get_proc_address_ordinal,
};
use calcvba_runtime::ObjectRefExt;
use calcvba_runtime::ansi::{ansi_decode_units, ansi_encode_units};
use calcvba_runtime::bstr::BStr;
use calcvba_runtime::win32_declare::RecordParam;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use calcvba_runtime::win32_declare::Win32Declare;
use calcvba_runtime::{VarType, Variant};
use std::rc::Rc;
use std::sync::Arc;

/// The byte length of a live BSTR (its length prefix), as `SysStringByteLen`.
///
/// # Safety
/// `bstr` is a live, non-null BSTR.
unsafe fn bstr_byte_len(bstr: *const u16) -> usize {
    // SAFETY: a BSTR's byte length is the u32 just before its payload.
    unsafe { bstr.cast::<u8>().sub(4).cast::<u32>().read_unaligned() as usize }
}

/// Frees a BSTR the call owns (null is allowed), as `SysFreeString`.
///
/// # Safety
/// `bstr` is null or a BSTR allocated by the runtime's BSTR allocator (oleaut32 on Windows).
unsafe fn free_bstr(bstr: *mut u16) {
    // SAFETY: guaranteed by the caller; the owner frees it on drop.
    drop(unsafe { BStr::from_raw_bstr(bstr) });
}

/// SAFEARRAY field offsets for this target: `pvData` after the three 32-bit header words
/// (`cDims`/`fFeatures`, `cbElements`, `cLocks`), aligned to a pointer, then `rgsabound`.
const SA_PV_DATA: usize = if core::mem::size_of::<usize>() == 8 {
    16
} else {
    12
};
const SA_BOUNDS: usize = SA_PV_DATA + core::mem::size_of::<usize>();

const VT_I2: u16 = 0x0002;
const VT_I4: u16 = 0x0003;
const VT_R4: u16 = 0x0004;
const VT_R8: u16 = 0x0005;
const VT_CY: u16 = 0x0006;
const VT_DATE: u16 = 0x0007;
const VT_BSTR: u16 = 0x0008;
const VT_BOOL: u16 = 0x000B;
const VT_VARIANT: u16 = 0x000C;
const VT_UI1: u16 = 0x0011;
const VT_I8: u16 = 0x0014;
const VT_ARRAY: u16 = 0x2000;

/// A `Declare` prepared once: its library (kept loaded), entry point and CIF.
pub(crate) struct DeclarePlan {
    /// The loaded DLL, kept for the plan; `None` for one of the runtime's own exports.
    _library: Option<Arc<OwnedLibrary>>,
    runtime_storage: bool,
    capture_os_error: bool,
    host_argument: bool,
    /// The arguments an emulated entry reads or writes as Win32 structures.
    record_params: &'static [RecordParam],
    call: PreparedNativeCall,
    result: ResultShape,
}

#[derive(Clone)]
enum ResultShape {
    /// A scalar, String (an ANSI BSTR) or nothing, decoded by type name.
    Scalar(Option<String>),
    /// A VARIANT returned through the hidden result pointer.
    Variant,
    /// A record returned by value, in its declared (ANSI) shape.
    Record(Arc<calcvba_runtime::vba_record::VbaRecordLayout>),
}

/// The prepared-plan cache key: everything the signature depends on.
pub(crate) type PlanKey = (u32, String, String, Vec<String>, Vec<bool>, Option<String>);

fn fault(host: &StandardHostServices, message: impl Into<String>) -> HalError {
    HalError::adapter_fault(
        host.profile,
        CapabilityId::DynamicLinking,
        "invoke_symbol",
        message,
    )
}

fn vba_fault(host: &StandardHostServices, number: i32, message: impl Into<String>) -> HalError {
    fault(host, message).with_host_error_code(number)
}

/// Why a DLL or its entry point cannot be called, in words `Err.Description` keeps.
fn dll_fault(host: &StandardHostServices, number: i32, message: String) -> HalError {
    let info = crate::error::HostErrorInfo {
        description: Some(message.as_str().into()),
        ..Default::default()
    };
    vba_fault(host, number, message).with_host_error_info(info)
}

impl StandardHostServices {
    /// A built-in shim refuses the call it is running; `invoke` raises `error` when it returns.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn refuse_declare(&self, error: HalError) {
        if let Ok(mut state) = self.dynlink_state.try_borrow_mut() {
            state.shim_refusal = Some(error);
        }
    }
}

/// The native type of one argument slot.
fn slot_type(param_type: &str, by_ref: bool) -> FfiParamType {
    if by_ref {
        return FfiParamType::Scalar(FfiReturnType::LongPtr);
    }
    match param_type {
        "Long" => FfiParamType::Scalar(FfiReturnType::Long),
        "Integer" => FfiParamType::Scalar(FfiReturnType::Integer),
        "Byte" => FfiParamType::Scalar(FfiReturnType::Byte),
        "Boolean" => FfiParamType::Scalar(FfiReturnType::Boolean),
        "Double" | "Date" => FfiParamType::Scalar(FfiReturnType::Double),
        "Single" => FfiParamType::Scalar(FfiReturnType::Single),
        "LongLong" | "Currency" => FfiParamType::Scalar(FfiReturnType::LongLong),
        "Variant" => FfiParamType::Variant,
        // LongPtr, String (an LPSTR), Any, Array.
        _ => FfiParamType::Scalar(FfiReturnType::LongPtr),
    }
}

fn scalar_result(return_type: Option<&str>) -> FfiReturnType {
    match return_type {
        None => FfiReturnType::Void,
        Some("Long") => FfiReturnType::Long,
        Some("Integer") => FfiReturnType::Integer,
        Some("Byte") => FfiReturnType::Byte,
        Some("Boolean") => FfiReturnType::Boolean,
        Some("Double" | "Date") => FfiReturnType::Double,
        Some("Single") => FfiReturnType::Single,
        Some("LongLong" | "Currency") => FfiReturnType::LongLong,
        Some(_) => FfiReturnType::LongPtr,
    }
}

/// The `VARTYPE` a typed parameter's storage has.
fn param_vt(param_type: &str) -> Option<u16> {
    Some(match param_type {
        "Long" => VT_I4,
        "Integer" => VT_I2,
        "Byte" => VT_UI1,
        "Boolean" => VT_BOOL,
        "Double" => VT_R8,
        "Single" => VT_R4,
        "Currency" => VT_CY,
        "Date" => VT_DATE,
        "LongLong" => VT_I8,
        "LongPtr" => {
            if core::mem::size_of::<usize>() == 8 {
                VT_I8
            } else {
                VT_I4
            }
        }
        "String" => VT_BSTR,
        "Variant" => VT_VARIANT,
        _ => return None,
    })
}

// The HAL checks execution policy before planning the call. This checks dialect availability.
fn supports_faithful_native_declare(
    native_profile: HalProfileId,
    active_profile: HalProfileId,
    mac_dialect: bool,
    library: &str,
) -> bool {
    if mac_dialect {
        native_profile == HalProfileId::MacOs
            && active_profile == HalProfileId::MacOs
            && library
                .rsplit_once('.')
                .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case("dylib"))
    } else {
        native_profile == HalProfileId::Windows
            || (matches!(native_profile, HalProfileId::Linux | HalProfileId::MacOs)
                && active_profile == native_profile)
    }
}

fn library_cache_key(library: &str) -> String {
    if cfg!(windows) {
        library.to_ascii_lowercase()
    } else {
        library.to_owned()
    }
}

/// Retain a loader reference for every call through the module.
pub(super) fn native_module(
    host: &StandardHostServices,
    state: &mut super::dynlink::DynLinkBindingState,
    library: &str,
) -> HalResult<Arc<OwnedLibrary>> {
    let key = library_cache_key(library);
    if let Some(module) = state.native_modules.get(&key) {
        return Ok(Arc::clone(module));
    }
    let module = Arc::new(open_native_library(host, library)?);
    state.native_modules.insert(key, Arc::clone(&module));
    Ok(module)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn open_native_library(host: &StandardHostServices, name: &str) -> HalResult<OwnedLibrary> {
    OwnedLibrary::load(name).map_err(|message| dll_fault(host, 48, message))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_native_library(host: &StandardHostServices, name: &str) -> HalResult<OwnedLibrary> {
    use std::path::Path;

    let missing = || dll_fault(host, 53, format!("File not found: {name}"));
    let lower = name.to_ascii_lowercase();
    let versioned_so = lower.rsplit_once(".so.").is_some_and(|(_, version)| {
        version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    });
    if name.contains('/') || lower.ends_with(".so") || versioned_so || lower.ends_with(".dylib") {
        let path = Path::new(name);
        return OwnedLibrary::load_exact(path.as_os_str()).map_err(|message| {
            if path.is_file() {
                dll_fault(host, 48, message)
            } else {
                missing()
            }
        });
    }

    let stem = match lower.rsplit_once('.') {
        Some((_, "dll")) => &name[..name.len() - 4],
        Some(_) => return Err(missing()),
        None => name,
    };
    if stem.is_empty() || stem.contains(['\\', ':']) {
        return Err(missing());
    }
    let extension = std::env::consts::DLL_EXTENSION;
    let candidates = [
        format!("{stem}.{extension}"),
        format!("lib{stem}.{extension}"),
    ];
    for directory in &host.policy.native_library_dirs {
        for candidate in &candidates {
            let path = directory.join(candidate);
            if path.is_file() {
                // A path containing a slash prevents dlopen from consulting the library path.
                let absolute = std::path::absolute(path)
                    .map_err(|error| dll_fault(host, 48, error.to_string()))?;
                return OwnedLibrary::load_exact(absolute.as_os_str())
                    .map_err(|message| dll_fault(host, 48, message));
            }
        }
    }
    Err(missing())
}

/// Loads (or reuses) the plan for `descriptor`.
pub(super) fn plan(
    host: &StandardHostServices,
    descriptor: &DynLinkDescriptorView<'_>,
) -> HalResult<Rc<DeclarePlan>> {
    if descriptor.return_type.as_deref() == Some("Array") {
        return Err(fault(host, super::dynlink::ARRAY_RETURN));
    }
    let key: PlanKey = (
        descriptor.descriptor_id,
        library_cache_key(descriptor.library),
        descriptor.alias.to_string(),
        descriptor.param_types.to_vec(),
        descriptor.param_by_ref.to_vec(),
        descriptor.return_type.as_deref().map(str::to_string),
    );
    let mut state = host
        .dynlink_state
        .try_borrow_mut()
        .map_err(|_| fault(host, "dynlink binding table already borrowed"))?;
    if let Some(plan) = state.declare_plans.get(&key) {
        return Ok(Rc::clone(plan));
    }
    // The VBA runtime's own exports are CalcVBA's (it is the runtime); the rest load the DLL.
    if let Some(address) = runtime_export(descriptor.library, descriptor.alias) {
        let mut plan = prepare(host, descriptor, None, address, false)?;
        plan.runtime_storage = true;
        let plan = Rc::new(plan);
        state.declare_plans.insert(key, Rc::clone(&plan));
        return Ok(plan);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if !host.policy.mac_dialect
        && let Some(shim) = win32_shim(descriptor)
    {
        let mut plan = prepare(
            host,
            descriptor,
            None,
            super::win32_declare::address(shim),
            super::win32_declare::takes_host(shim),
        )?;
        plan.capture_os_error = false;
        plan.record_params = shim.record_params();
        let plan = Rc::new(plan);
        state.declare_plans.insert(key, Rc::clone(&plan));
        return Ok(plan);
    }
    if host.policy.windows_faithful
        && !supports_faithful_native_declare(
            native_host_profile(),
            host.profile(),
            host.policy.mac_dialect,
            descriptor.library,
        )
    {
        return Err(dll_fault(
            host,
            53,
            format!(
                "No portable implementation for {}!{}",
                descriptor.library, descriptor.alias
            ),
        ));
    }
    let library = native_module(host, &mut state, descriptor.library)?;
    let address = if descriptor.ordinal_alias {
        let digits = descriptor
            .alias
            .strip_prefix('#')
            .unwrap_or(descriptor.alias);
        let ordinal: u16 = digits
            .parse()
            .map_err(|_| fault(host, format!("invalid ordinal `{}`", descriptor.alias)))?;
        get_proc_address_ordinal(library.handle(), ordinal)
    } else {
        get_proc_address(library.handle(), descriptor.alias)
    }
    .map_err(|_| {
        let entry = descriptor
            .alias
            .strip_prefix('#')
            .unwrap_or(descriptor.alias);
        dll_fault(
            host,
            if descriptor.ordinal_alias { 452 } else { 453 },
            format!(
                "Can't find DLL entry point {entry} in {}",
                descriptor.library
            ),
        )
    })?;
    let plan = Rc::new(prepare(host, descriptor, Some(library), address, false)?);
    state.declare_plans.insert(key, Rc::clone(&plan));
    Ok(plan)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn win32_shim(descriptor: &DynLinkDescriptorView<'_>) -> Option<Win32Declare> {
    if descriptor.ordinal_alias
        || descriptor.return_record_layout.is_some()
        || descriptor.param_types.len() != descriptor.param_count
        || descriptor.param_by_ref.len() != descriptor.param_count
    {
        return None;
    }
    let params: Vec<_> = descriptor
        .param_types
        .iter()
        .map(String::as_str)
        .zip(descriptor.param_by_ref.iter().copied())
        .collect();
    Win32Declare::resolve(
        descriptor.library,
        descriptor.alias,
        &params,
        descriptor.return_type.as_deref(),
    )
}

/// The VBA runtime's own exports a `Declare` may name, which CalcVBA, being the runtime,
/// provides itself: `Lib "VBE7" Alias "VarPtr"` (also `vbe6`, `msvbvm60`) returns its
/// argument, so `ByRef a() As Any` gives the address of the array's `SAFEARRAY*`.
fn runtime_export(library: &str, entry: &str) -> Option<usize> {
    extern "system" fn var_ptr(pointer: usize) -> usize {
        pointer
    }
    let file = library
        .trim()
        .rsplit(['\\', '/'])
        .next()?
        .to_ascii_lowercase();
    let stem = file.strip_suffix(".dll").unwrap_or(&file);
    let runtime = matches!(stem, "vbe7" | "vbe6" | "msvbvm60" | "msvbvm50");
    (runtime && entry.eq_ignore_ascii_case("VarPtr"))
        .then_some((var_ptr as *const ()).expose_provenance())
}

/// The address a runtime export (`VarPtr`) gets for a ByRef UDT array: the variable's own
/// `SAFEARRAY*` slot, as VBA passes it, Strings and all (the former variant-layout probe of Excel's
/// `fFeatures` through a VBE7 `VarPtr` Declare was removed as clean-room-forbidden, dc-y9xxo;
/// this behaviour now rests on the Declare-cells tests only). A DLL gets an Automation-layout copy
/// instead, which lives only for the call; the identity export needs no conversion, and its
/// result must stay valid while the variable does. `None` for anything else (marshalled as for
/// any `Declare`).
fn runtime_own_storage(arg: ComArgValue<'_>) -> Option<u64> {
    let ComArgValue::Reference(reference) = arg else {
        return None;
    };
    // Cloning a reference reads its target: the array value.
    let value = reference.clone();
    value.record_array_layout()?;
    match reference.byref_target()? {
        // A typed array variable: its own SAFEARRAY* slot.
        (vt, pointer) if vt & VT_ARRAY != 0 => Some(pointer.expose_provenance() as u64),
        // A cell holding the array: the parray field of that cell.
        (VT_VARIANT, pointer) => {
            Some(Variant::payload_ptr(pointer.cast()).expose_provenance() as u64)
        }
        _ => None,
    }
}

/// The prepared call (CIF and result shape) for `address`.
fn prepare(
    host: &StandardHostServices,
    descriptor: &DynLinkDescriptorView<'_>,
    library: Option<Arc<OwnedLibrary>>,
    address: usize,
    host_argument: bool,
) -> HalResult<DeclarePlan> {
    let declared_slots = (0..descriptor.param_count).map(|index| {
        slot_type(
            descriptor
                .param_types
                .get(index)
                .map_or("Long", String::as_str),
            descriptor.param_by_ref.get(index).copied().unwrap_or(false),
        )
    });
    let slots: Vec<FfiParamType> = host_argument
        .then_some(FfiParamType::Scalar(FfiReturnType::LongPtr))
        .into_iter()
        .chain(declared_slots)
        .collect();
    let (call, result) = if let Some(layout) = &descriptor.return_record_layout {
        #[cfg(any(all(target_os = "linux", target_arch = "x86_64"), target_os = "macos"))]
        let call = PreparedNativeCall::record_return(address, &slots, layout)
            .map_err(|message| fault(host, message))?;
        #[cfg(not(any(all(target_os = "linux", target_arch = "x86_64"), target_os = "macos")))]
        let call = {
            let bytes = layout
                .declare_shape()
                .map_err(|message| fault(host, message))?
                .0;
            PreparedNativeCall::aggregate_return_with_params(address, &slots, bytes)
        };
        (call, ResultShape::Record(layout.clone()))
    } else if descriptor.return_type.as_deref() == Some("Variant") {
        (
            PreparedNativeCall::aggregate_return_with_params(
                address,
                &slots,
                calcvba_runtime::WIRE_SIZE,
            ),
            ResultShape::Variant,
        )
    } else {
        let return_type = descriptor.return_type.as_deref();
        (
            PreparedNativeCall::new_with_params(address, &slots, scalar_result(return_type)),
            ResultShape::Scalar(return_type.map(str::to_string)),
        )
    };
    Ok(DeclarePlan {
        _library: library,
        runtime_storage: false,
        capture_os_error: true,
        host_argument,
        record_params: &[],
        call,
        result,
    })
}

/// An ANSI BSTR of `units` (`CP_ACP`, best fit, as VBA converts a `Declare` String).
fn ansi_bstr(units: &[u16]) -> Result<*mut u16, String> {
    let bytes = ansi_encode_units(units);
    Ok(BStr::from_bytes(&bytes)
        .map_err(|_| "ANSI BSTR allocation failed".to_string())?
        .into_raw_bstr())
}

/// The Unicode String an ANSI BSTR converts back to, at its full byte length.
///
/// # Safety
/// `bstr` is null or a live BSTR.
unsafe fn unicode_from_ansi(bstr: *mut u16) -> Variant {
    if bstr.is_null() {
        return Variant::from_string(BStr::empty());
    }
    // SAFETY: a live BSTR's byte length and payload.
    let bytes = unsafe { core::slice::from_raw_parts(bstr.cast::<u8>(), bstr_byte_len(bstr)) };
    Variant::from_utf16_units(&ansi_decode_units(bytes))
}

/// The UTF-16 units of a String value (empty for a non-String) and whether it is a null BSTR.
fn string_units(value: &Variant) -> (Vec<u16>, bool) {
    if value.vtype() == VarType::String && value.raw_bstr_ptr().is_null() {
        return (Vec::new(), true);
    }
    (
        value
            .as_bstr()
            .map(|text| text.payload_units().to_vec())
            .unwrap_or_default(),
        false,
    )
}

/// A value on the heap whose address the callee gets. It is a raw box: moving a `Box` (into
/// `After`, or as that vector grows) would claim sole access to what the callee points at.
struct HeapCell<T>(core::ptr::NonNull<T>, core::marker::PhantomData<T>);

impl<T> HeapCell<T> {
    fn new(value: T) -> Self {
        let pointer = core::ptr::NonNull::from(Box::leak(Box::new(value)));
        Self(pointer, core::marker::PhantomData)
    }

    fn as_ptr(&self) -> *mut T {
        self.0.as_ptr()
    }

    fn into_inner(self) -> T {
        let cell = core::mem::ManuallyDrop::new(self);
        // SAFETY: `new`'s box, taken back once: the wrapper is not dropped.
        *unsafe { Box::from_raw(cell.0.as_ptr()) }
    }
}

impl<T> core::ops::Deref for HeapCell<T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: `new`'s box, live while this owns it.
        unsafe { self.0.as_ref() }
    }
}

impl<T> core::ops::DerefMut for HeapCell<T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as for `deref`, and `self` is borrowed alone.
        unsafe { self.0.as_mut() }
    }
}

impl<T> Drop for HeapCell<T> {
    fn drop(&mut self) {
        // SAFETY: `new`'s box, freed once (`into_inner` forgets the wrapper).
        drop(unsafe { Box::from_raw(self.0.as_ptr()) });
    }
}

/// A heap-held ANSI BSTR temporary. It frees what it still holds when dropped, so an early
/// return between marshalling and the copy-backs does not leak it.
struct AnsiCell(HeapCell<*mut u16>);

impl AnsiCell {
    /// The BSTR now held (the callee may have replaced it), leaving the cell empty.
    fn take(&mut self) -> *mut u16 {
        core::mem::replace(&mut *self.0, core::ptr::null_mut())
    }
}

impl Drop for AnsiCell {
    fn drop(&mut self) {
        // SAFETY: the cell holds null or a BSTR this call owns; freed once.
        unsafe { free_bstr(self.take()) };
    }
}

/// What happens to one argument after the call.
enum After<'a> {
    /// An ANSI BSTR temporary (boxed, so `&*cell` is the `BSTR*` a ByRef String passes),
    /// converted back into `target` when there is one, then freed.
    Ansi {
        cell: AnsiCell,
        target: Option<&'a Variant>,
    },
    /// A temporary cell of the parameter's type, written back through `target`; `before` is
    /// what it owned before the call (the callee may take that over).
    Temp {
        cell: HeapCell<Variant>,
        target: Option<&'a Variant>,
        before: calcvba_runtime::live_counters::OwnedPayload,
    },
    /// An ANSI record copy converted back through `target`.
    Record {
        record: calcvba_runtime::pointer_helpers::AutomationRecord,
        target: Option<&'a Variant>,
    },
    /// A record-array copy converted back through `target`.
    RecordArray {
        array: calcvba_runtime::pointer_helpers::AutomationRecordArray,
        target: Option<&'a Variant>,
    },
    /// A String array whose elements were made ANSI, converted back through `target`.
    AnsiArray {
        cell: HeapCell<Variant>,
        target: Option<&'a Variant>,
    },
    /// A cell kept alive for the call (a ByVal Variant copy, a project object's IDispatch).
    Keep(HeapCell<Variant>),
    /// Caller storage passed directly (a Variant cell or an array's `SAFEARRAY*` slot), which the
    /// callee may take over: what it owned before the call, for the live-handle accounting.
    Watch {
        storage: *const u8,
        slot_vt: Option<u16>,
        before: calcvba_runtime::live_counters::OwnedPayload,
    },
}

/// What a temporary cell owns, for the live-handle accounting.
fn temp_payload(cell: &Variant) -> calcvba_runtime::live_counters::OwnedPayload {
    // SAFETY: a live cell.
    unsafe {
        calcvba_runtime::live_counters::owned_payload((cell as *const Variant).cast::<u8>(), None)
    }
}

/// Passes caller storage directly, watching what it owns.
fn direct<'a>(pointer: *mut u8, slot_vt: Option<u16>, after: &mut Vec<After<'a>>) -> u64 {
    // SAFETY: the reference's target is live storage of that shape for the call.
    let before = unsafe { calcvba_runtime::live_counters::owned_payload(pointer, slot_vt) };
    after.push(After::Watch {
        storage: pointer,
        slot_vt,
        before,
    });
    pointer.expose_provenance() as u64
}

/// Writes `value` into the storage `reference` names, with VBA's assignment coercion.
fn write_back(host: &StandardHostServices, reference: &Variant, value: Variant) -> HalResult<()> {
    write_through_reference(reference, value).map_err(|error| {
        let number = error.host_error_code.unwrap_or(13);
        vba_fault(host, number, error.message)
    })
}

/// VBA's argument coercion of `value` to a typed parameter's `VARTYPE`.
fn coerce(host: &StandardHostServices, value: &Variant, vt: u16) -> HalResult<Variant> {
    if value.core().raw_vt() == vt {
        return Ok(value.clone());
    }
    calcvba_eval::arith::coerce_for_byref_target(value, vt)
        .map_err(|error| vba_fault(host, error.code, error.message))
}

/// The 8 payload bytes of a cell as a slot value.
fn payload_word(value: &Variant) -> u64 {
    let bytes = value.to_wire_bytes();
    u64::from_le_bytes(bytes[8..16].try_into().expect("8 payload bytes"))
}

/// An array's element `VARTYPE` (`VT_BSTR` for String arrays), from a cell holding or referring
/// to it.
fn array_element_vt(value: &Variant) -> Option<u16> {
    let vt = match value.byref_target() {
        Some((vt, _)) => vt,
        None => value.core().raw_vt(),
    };
    (vt & VT_ARRAY != 0).then_some(vt & 0x0FFF)
}

/// One marshalled argument slot for `libffi::low::call_return_into`.
enum MarshalledSlot {
    /// A scalar or pointer value stored in `words[i]`; its libffi `avalue` is `&mut word`.
    Word(u64),
    /// A by-value `VARIANT` aggregate boxed in `After::Keep`; its libffi `avalue` is the
    /// `Variant*` directly so libffi handles the target ABI (hidden pointer on Win64, 16-byte
    /// stack struct on Win32 stdcall, 24-byte stack struct on SysV x86-64).
    ByValVariant(*mut Variant),
}

/// One argument's slot plus what follows the call.
fn marshal<'a>(
    host: &StandardHostServices,
    param_type: &str,
    by_ref: bool,
    arg: ComArgValue<'a>,
    after: &mut Vec<After<'a>>,
) -> HalResult<MarshalledSlot> {
    let (value, reference): (Variant, Option<&'a Variant>) = match arg {
        ComArgValue::Value(value) | ComArgValue::ByValOverride(value) => (value.clone(), None),
        // Cloning a reference reads its target.
        ComArgValue::Reference(reference) => (reference.clone(), Some(reference)),
        // An omitted optional parameter (VBA's `Optional` in a Declare) is the type's zero.
        ComArgValue::Missing => (Variant::empty(), None),
    };
    let target = reference.and_then(Variant::byref_target);
    let address = |pointer: *mut u8| pointer.expose_provenance() as u64;

    // Strings: an ANSI BSTR temporary, ByVal or ByRef.
    if param_type == "String" || (param_type == "Any" && value.vtype() == VarType::String) {
        let (units, null) = string_units(&value);
        let bstr = if null {
            core::ptr::null_mut()
        } else {
            ansi_bstr(&units).map_err(|message| fault(host, message))?
        };
        let cell = HeapCell::new(bstr);
        let word = if by_ref {
            address(cell.as_ptr().cast())
        } else {
            bstr.expose_provenance() as u64
        };
        after.push(After::Ansi {
            cell: AnsiCell(cell),
            target: reference,
        });
        return Ok(MarshalledSlot::Word(word));
    }

    if !by_ref {
        return match param_type {
            "Variant" => {
                let cell = HeapCell::new(value);
                let ptr = cell.as_ptr();
                after.push(After::Keep(cell));
                Ok(MarshalledSlot::ByValVariant(ptr))
            }
            "Any" | "Array" => {
                // The pointer refers into this copy (an array descriptor), which must
                // outlive the call.
                let cell = HeapCell::new(value);
                let word = byval_any(&cell);
                after.push(After::Keep(cell));
                Ok(MarshalledSlot::Word(word))
            }
            _ => {
                let vt = param_vt(param_type).unwrap_or(VT_I4);
                Ok(MarshalledSlot::Word(payload_word(&coerce(
                    host, &value, vt,
                )?)))
            }
        };
    }

    // ByRef arrays: the SAFEARRAY* slot, except String and record arrays (copies).
    if param_type == "Array" || (param_type == "Any" && value.holds_array()) {
        if let Some(layout) = value.record_array_layout() {
            let array = value
                .try_as_safearray()
                .map_err(|message| fault(host, message))?;
            let mut array = calcvba_runtime::pointer_helpers::AutomationRecordArray::from_array(
                layout,
                array.as_ref(),
            )
            .map_err(|message| fault(host, message))?;
            let word = array.as_cell_ptr().expose_provenance() as u64;
            after.push(After::RecordArray {
                array,
                target: reference,
            });
            return Ok(MarshalledSlot::Word(word));
        }
        if array_element_vt(&value) == Some(VT_BSTR) {
            let cell = HeapCell::new(ansi_array(host, value)?);
            let word = address(Variant::payload_ptr(cell.as_ptr()));
            after.push(After::AnsiArray {
                cell,
                target: reference,
            });
            return Ok(MarshalledSlot::Word(word));
        }
        return match target {
            // A typed array variable: its own SAFEARRAY* slot.
            Some((vt, pointer)) if vt & VT_ARRAY != 0 => {
                Ok(MarshalledSlot::Word(direct(pointer, Some(vt), after)))
            }
            // A Variant holding the array: the parray field of its cell.
            Some((VT_VARIANT, pointer)) if value.holds_array() => {
                direct(pointer, None, after);
                Ok(MarshalledSlot::Word(address(Variant::payload_ptr(
                    pointer.cast(),
                ))))
            }
            _ => {
                let cell = HeapCell::new(value);
                let word = address(Variant::payload_ptr(cell.as_ptr()));
                // The callee may take over what the temporary owns (VariantClear): watched.
                let before = temp_payload(&cell);
                after.push(After::Temp {
                    cell,
                    target: reference,
                    before,
                });
                Ok(MarshalledSlot::Word(word))
            }
        };
    }

    // Records (a UDT `As Any`): the record's own storage when it holds no Strings, otherwise an
    // ANSI copy converted back after the call.
    if value.vtype() == VarType::Record {
        // A record variable arrives as a reference to the cell holding it.
        if let Some((VT_VARIANT, pointer)) = target
            && value
                .vba_record_layout()
                .is_some_and(|layout| !layout.holds_text())
            // SAFETY: the reference's target is the live record variable for the call.
            && let Some(data) = unsafe { Variant::vba_record_data_at(pointer.cast()) }
        {
            return Ok(MarshalledSlot::Word(address(data)));
        }
        let record = value
            .as_vba_record()
            .ok_or_else(|| fault(host, "native ByRef record requires a VBA record value"))?;
        let mut record =
            calcvba_runtime::pointer_helpers::AutomationRecord::from_declared_record(&record)
                .map_err(|message| fault(host, message))?;
        let word = record.as_mut_ptr().expose_provenance() as u64;
        after.push(After::Record {
            record,
            target: reference,
        });
        return Ok(MarshalledSlot::Word(word));
    }

    // The caller's storage itself when it has the parameter's type (or any type for As Any).
    let wanted = match param_type {
        "Any" => None,
        other => param_vt(other),
    };
    if let Some((vt, pointer)) = target {
        let matches = match wanted {
            Some(wanted) => vt == wanted,
            None => true,
        };
        if matches {
            return Ok(MarshalledSlot::Word(if vt == VT_VARIANT {
                direct(pointer, None, after)
            } else {
                address(pointer)
            }));
        }
    }
    // A temporary of the parameter's type.
    let cell = HeapCell::new(match wanted {
        Some(VT_VARIANT) => value,
        Some(vt) => coerce(host, &value, vt)?,
        None => value,
    });
    let pointer = if wanted == Some(VT_VARIANT) {
        cell.as_ptr().cast::<u8>()
    } else {
        Variant::payload_ptr(cell.as_ptr())
    };
    let word = address(pointer);
    // The callee may take over what the temporary owns (VariantClear): watched.
    let before = temp_payload(&cell);
    after.push(After::Temp {
        cell,
        target: reference,
        before,
    });
    Ok(MarshalledSlot::Word(word))
}

/// A ByVal `As Any` (or ByVal array) argument: a pointer value, an object's interface pointer,
/// or a scalar's payload.
fn byval_any(value: &Variant) -> u64 {
    match value.vtype() {
        VarType::Object => {
            let Some(object) = value.as_object_ref() else {
                return 0;
            };
            if object.is_nothing_placeholder() {
                return 0;
            }
            // Project objects carry their own ClassDualVtbl (`&primary`), so every object
            // crosses as its own COM interface pointer with no wrapper.
            payload_word(value)
        }
        VarType::ArrayVariant => value.raw_safearray_ptr().expose_provenance() as u64,
        _ => payload_word(value),
    }
}

/// A copy of a String array whose elements are ANSI BSTRs.
fn ansi_array(host: &StandardHostServices, value: Variant) -> HalResult<Variant> {
    let Ok(Some(array)) = value.try_as_safearray() else {
        return Ok(value);
    };
    let copy = Variant::from_safearray(array);
    let pointer = copy.raw_safearray_ptr();
    for index in 0..raw_len(pointer) {
        // SAFETY: element `index` of a live BSTR array copy this frame owns.
        unsafe {
            let slot = raw_element(pointer, index).cast::<*mut u16>();
            let unicode = *slot;
            let units = if unicode.is_null() {
                Vec::new()
            } else {
                let len = bstr_byte_len(unicode) / 2;
                core::slice::from_raw_parts(unicode, len).to_vec()
            };
            let ansi = if unicode.is_null() {
                core::ptr::null_mut()
            } else {
                ansi_bstr(&units).map_err(|message| fault(host, message))?
            };
            // The copy's own element, freed as the runtime allocated it.
            drop(calcvba_runtime::bstr::BStr::from_raw_bstr(unicode));
            *slot = ansi;
        }
    }
    // VBA's ANSI String() temporary retains FADF_BSTR ownership, but its
    // hidden VARTYPE is VT_EMPTY. Native callees use that metadata to tell
    // byte BSTRs apart from ordinary Unicode String() elements.
    // SAFETY: this frame owns the String array copy and its descriptor.
    unsafe { set_string_array_vartype(pointer, 0) };
    Ok(copy)
}

/// Converts an ANSI String array (what the callee left, possibly redimensioned) back to Unicode.
fn unicode_array(cell: &mut Variant) {
    let pointer = cell.raw_safearray_ptr();
    for index in 0..raw_len(pointer) {
        // SAFETY: element `index` of the live BSTR array the cell owns.
        unsafe {
            let slot = raw_element(pointer, index).cast::<*mut u16>();
            let ansi = *slot;
            let unicode = unicode_from_ansi(ansi);
            free_bstr(ansi);
            *slot = if ansi.is_null() {
                core::ptr::null_mut()
            } else {
                unicode
                    .as_bstr()
                    .and_then(|text| text.clone_raw_bstr().ok())
                    .unwrap_or(core::ptr::null_mut())
            };
        }
    }
    // The temporary is a runtime Unicode String() again, including when the
    // callee replaced its descriptor with ReDim.
    // SAFETY: the call frame owns the returned String array descriptor.
    unsafe { set_string_array_vartype(pointer, VT_BSTR) };
}

/// # Safety
/// `pointer` is null or a live String SAFEARRAY owned by this call frame.
unsafe fn set_string_array_vartype(pointer: *mut core::ffi::c_void, vartype: u16) {
    if pointer.is_null() {
        return;
    }
    // SAFETY: FADF_HAVEVARTYPE reserves the four bytes immediately before
    // the descriptor for its VARTYPE; FADF_BSTR continues to own the strings.
    unsafe {
        let features = pointer.cast::<u8>().add(2).cast::<u16>().read_unaligned();
        if features & calcvba_runtime::safe_array::FADF_HAVEVARTYPE_VALUE != 0 {
            pointer
                .cast::<u8>()
                .sub(4)
                .cast::<u32>()
                .write(u32::from(vartype));
        }
    }
}

/// The element count of a raw SAFEARRAY: 0 for null, and for a descriptor with no dimension, no
/// data or bounds past the address space, as a callee may leave.
fn raw_len(pointer: *mut core::ffi::c_void) -> usize {
    if pointer.is_null() {
        return 0;
    }
    // SAFETY: a live descriptor: cDims at 0, rgsabound (8 bytes each) at SA_BOUNDS.
    unsafe {
        let base = pointer.cast::<u8>();
        let dims = base.cast::<u16>().read_unaligned() as usize;
        let data = base.add(SA_PV_DATA).cast::<*mut u8>().read_unaligned();
        if dims == 0 || data.is_null() {
            return 0;
        }
        (0..dims)
            .map(|d| base.add(SA_BOUNDS + d * 8).cast::<u32>().read_unaligned() as usize)
            .try_fold(1usize, usize::checked_mul)
            .unwrap_or(0)
    }
}

/// The address of flat element `index` of a raw SAFEARRAY.
///
/// # Safety
/// `pointer` is a live descriptor and `index` is in bounds.
unsafe fn raw_element(pointer: *mut core::ffi::c_void, index: usize) -> *mut u8 {
    // SAFETY: cbElements at 4, pvData at SA_PV_DATA.
    unsafe {
        let base = pointer.cast::<u8>();
        let size = base.add(4).cast::<u32>().read_unaligned() as usize;
        let data = base.add(SA_PV_DATA).cast::<*mut u8>().read_unaligned();
        data.add(index * size)
    }
}

/// Refuses an argument an emulated entry would read or write past: a record smaller than the
/// Win32 structure, or a String, Variant or temporary passed by reference. A raw address passed
/// `ByVal`, or a numeric variable or array element by reference (a byte buffer's first element),
/// is the caller's to vouch for, as it is for a DLL; null only where the API documents it.
fn check_record_argument(
    host: &StandardHostServices,
    descriptor: &DynLinkDescriptorView<'_>,
    param: RecordParam,
    by_ref: bool,
    arg: ComArgValue<'_>,
) -> HalResult<()> {
    let value = match arg {
        // Cloning a reference reads its target.
        ComArgValue::Reference(reference) => Some(reference.clone()),
        ComArgValue::Value(value) | ComArgValue::ByValOverride(value) => Some(value.clone()),
        ComArgValue::Missing => None,
    };
    let fits = value.is_some_and(|value| {
        if !by_ref {
            let null = calcvba_eval::arith::coerce_for_byref_target(&value, VT_I8)
                .is_ok_and(|address| payload_word(&address) == 0);
            return param.nullable || !null;
        }
        if let Some(layout) = value.vba_record_layout() {
            let bytes = if layout.holds_text() {
                layout.declare_shape().map_or(0, |(bytes, _)| bytes)
            } else {
                layout.size()
            };
            return bytes >= param.bytes;
        }
        let ComArgValue::Reference(reference) = arg else {
            return false;
        };
        reference.byref_target().is_some_and(|(vt, _)| {
            matches!(
                vt,
                VT_UI1 | VT_I2 | VT_I4 | VT_I8 | VT_R4 | VT_R8 | VT_CY | VT_DATE | VT_BOOL
            )
        })
    });
    if fits {
        return Ok(());
    }
    Err(dll_fault(
        host,
        53,
        format!(
            "No portable implementation for {}!{} with argument {}",
            descriptor.library,
            descriptor.alias,
            param.index + 1
        ),
    ))
}

/// Calls the `Declare` with `args` (design doc, step 9); returns the result.
pub(super) fn invoke(
    host: &StandardHostServices,
    descriptor: &DynLinkDescriptorView<'_>,
    args: &[ComArg<'_>],
) -> HalResult<Variant> {
    if args.len() != descriptor.param_count {
        return Err(vba_fault(host, 450, "Wrong number of arguments"));
    }
    let plan = plan(host, descriptor)?;
    // The thread's last error as a built-in entry finds it. Excel 16.0.20625 (vbe2): after
    // `SetLastError 5`, an entry that leaves the last error alone reads LastDllError 5 when it
    // follows at once, and 0 when VBA built a string in between (a concatenation, `CStr`) or
    // passes a String, whose ANSI copy VBA makes for the call.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let built_string = !plan.capture_os_error && calcvba_runtime::bstr::take_built_on_thread();
    let mut after: Vec<After<'_>> = Vec::with_capacity(args.len());
    let mut slots: Vec<MarshalledSlot> =
        Vec::with_capacity(args.len() + usize::from(plan.host_argument));
    if plan.host_argument {
        // A host-aware shim receives the current host ahead of the VBA arguments.
        slots.push(MarshalledSlot::Word(
            std::ptr::from_ref(host).expose_provenance() as u64,
        ));
    }
    for (index, arg) in args.iter().enumerate() {
        let param_type = descriptor
            .param_types
            .get(index)
            .map_or("Long", String::as_str);
        // An explicit call-site `ByVal` overrides a `ByRef` Declare parameter (e.g. `ByRef As Any`
        // receiving `ByVal pMem`, `ByVal 0&`, or `ByVal "abc"`). Keep `ByRef` for `Variant`
        // because the prepared CIF slot is a pointer, not a by-value VARIANT aggregate.
        let by_ref =
            if matches!(arg.value, ComArgValue::ByValOverride(_)) && param_type != "Variant" {
                false
            } else {
                descriptor.param_by_ref.get(index).copied().unwrap_or(false)
            };
        if let Some(param) = plan.record_params.iter().find(|param| param.index == index) {
            check_record_argument(host, descriptor, *param, by_ref, arg.value)?;
        }
        if plan.runtime_storage
            && by_ref
            && let Some(word) = runtime_own_storage(arg.value)
        {
            slots.push(MarshalledSlot::Word(word));
            continue;
        }
        let slot = calcvba_runtime::bstr::copying_arguments(|| {
            marshal(host, param_type, by_ref, arg.value, &mut after)
        })?;
        slots.push(slot);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if !plan.capture_os_error
        && (built_string
            || after.iter().any(
                |argument| matches!(argument, After::Ansi { cell, .. } if !(*cell.0).is_null()),
            ))
    {
        host.last_dll_error.set(0);
    }
    let mut cells: Vec<*mut core::ffi::c_void> = slots
        .iter_mut()
        .map(|slot| match slot {
            MarshalledSlot::Word(word) => (word as *mut u64).cast(),
            MarshalledSlot::ByValVariant(ptr) => (*ptr).cast(),
        })
        .collect();
    // The result: up to a VARIANT, or a record's declared shape.
    let result_bytes = match &plan.result {
        ResultShape::Record(layout) => layout
            .declare_shape()
            .map_err(|message| fault(host, message))?
            .0
            .max(8),
        _ => calcvba_runtime::WIRE_SIZE,
    };
    let mut result = vec![0u64; result_bytes.div_ceil(8)];
    let mut record = match &plan.result {
        ResultShape::Record(layout) => Some(
            calcvba_runtime::pointer_helpers::AutomationRecord::empty_declared(layout.clone())
                .map_err(|message| fault(host, message))?,
        ),
        _ => None,
    };
    let result_pointer = match &mut record {
        Some(record) => record.as_mut_ptr().cast(),
        None => result.as_mut_ptr().cast(),
    };
    // SAFETY: the plan's CIF is the descriptor's signature; every slot holds a value of its
    // native type or the address of live storage (the caller's, or a temporary in `after`),
    // all of which outlive the call; the result storage fits the declared result.
    let last_error = unsafe { plan.call.invoke_cells(&mut cells, result_pointer) };
    if plan.capture_os_error {
        host.last_dll_error.set(last_error as i32);
    }
    if let Some(refusal) = host
        .dynlink_state
        .try_borrow_mut()
        .ok()
        .and_then(|mut state| state.shim_refusal.take())
    {
        return Err(refusal);
    }

    let value = match &plan.result {
        ResultShape::Scalar(return_type) => {
            super::dynlink::unmarshal_ffi_to_variant(result[0] as i64, return_type.as_deref())
        }
        ResultShape::Variant => {
            // SAFETY: the callee's VARIANT result, in `result`, is ours to take.
            match unsafe { Variant::adopt_automation_cell(result.as_ptr().cast()) } {
                Ok(value) => value,
                Err(vt) => {
                    // SAFETY: nothing took the callee's VARIANT, which this frame owns and
                    // does not read again.
                    unsafe {
                        calcvba_runtime::oleaut::variant_clear(result.as_mut_ptr().cast());
                    }
                    return Err(vba_fault(
                        host,
                        i32::from(Variant::adoption_error_number(vt)),
                        "unsupported Variant result type",
                    ));
                }
            }
        }
        ResultShape::Record(_) => record
            .as_ref()
            .expect("record result")
            .read()
            .map_err(|message| fault(host, message))?,
    };

    // Copy-backs, in argument order.
    let mut first_fault = None;
    // Storage passed twice (one variable for two parameters) is accounted once.
    let mut watched = std::collections::HashSet::new();
    for step in after {
        let outcome = match step {
            After::Ansi { mut cell, target } => {
                let bstr = cell.take();
                let result = match target {
                    // A null string needs no ANSI copy in either direction.
                    Some(target) if !bstr.is_null() => {
                        // SAFETY: the temporary (possibly replaced by the callee) is ours.
                        let unicode = unsafe { unicode_from_ansi(bstr) };
                        write_back(host, target, unicode)
                    }
                    _ => Ok(()),
                };
                // SAFETY: as above; freed once.
                unsafe { free_bstr(bstr) };
                result
            }
            After::Temp {
                cell,
                target,
                before,
            } => {
                calcvba_runtime::live_counters::account_foreign_rewrite(
                    before,
                    temp_payload(&cell),
                );
                match target {
                    Some(target) => write_back(host, target, (*cell).clone()),
                    None => Ok(()),
                }
            }
            After::Record { record, target } => match target {
                Some(target) => record
                    .read()
                    .map_err(|message| fault(host, message))
                    .and_then(|value| write_back(host, target, value)),
                None => Ok(()),
            },
            After::RecordArray { array, target } => match target {
                Some(target) => array
                    .read()
                    .map_err(|message| fault(host, message))
                    .and_then(|value| write_back(host, target, value)),
                None => Ok(()),
            },
            After::AnsiArray { mut cell, target } => {
                unicode_array(&mut cell);
                match target {
                    Some(target) => write_back(host, target, cell.into_inner()),
                    None => Ok(()),
                }
            }
            After::Watch {
                storage,
                slot_vt,
                before,
            } => {
                if !watched.insert(storage as usize) {
                    continue;
                }
                // SAFETY: the caller's storage, still live after the call.
                let now =
                    unsafe { calcvba_runtime::live_counters::owned_payload(storage, slot_vt) };
                calcvba_runtime::live_counters::account_foreign_rewrite(before, now);
                Ok(())
            }
            After::Keep(cell) => {
                // Kept alive until the call returned; released now.
                drop(cell);
                Ok(())
            }
        };
        if let Err(error) = outcome {
            first_fault.get_or_insert(error);
        }
    }
    if let Some(error) = first_fault {
        return Err(error);
    }
    Ok(value)
}

impl std::fmt::Debug for DeclarePlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeclarePlan")
    }
}

#[cfg(test)]
mod tests {
    use super::{
        After, AnsiCell, ComArgValue, HeapCell, MarshalledSlot, ansi_bstr, byval_any, marshal,
        supports_faithful_native_declare,
    };
    use crate::adapters::standard::StandardHostServices;
    use calcvba_runtime::{Variant, safe_array::SafeArray};

    #[test]
    fn byval_any_array_pointer_stays_alive_for_the_call() {
        // Review row 82: the copy behind the SAFEARRAY* was freed before the call.
        let host = StandardHostServices::new(Linux, crate::HostPolicy::native());
        let array = Variant::from_safearray(SafeArray::from_variants(vec![
            Variant::from_i32(1),
            Variant::from_i32(2),
        ]));
        let mut after = Vec::new();
        let slot = marshal(&host, "Any", false, ComArgValue::Value(&array), &mut after)
            .unwrap_or_else(|_| panic!("marshal"));
        let MarshalledSlot::Word(word) = slot else {
            panic!("a word slot");
        };
        assert_ne!(word, 0);
        let kept = after
            .iter()
            .any(|step| matches!(step, After::Keep(cell) if byval_any(cell) == word));
        assert!(kept, "the array copy behind {word:#x} was not kept alive");
    }

    #[test]
    fn unconsumed_ansi_cell_frees_its_bstr() {
        // Review row 87: an early return before the copy-backs leaked the BSTR.
        let before = calcvba_runtime::live_counters::current_thread_live_handle_counts();
        let cell = AnsiCell(HeapCell::new(ansi_bstr(&[104, 105]).expect("bstr")));
        let held = calcvba_runtime::live_counters::current_thread_live_handle_counts();
        assert_eq!(before.balance_to(held).bstrs, 1, "live-counters not active");
        drop(cell);
        let after = calcvba_runtime::live_counters::current_thread_live_handle_counts();
        assert!(before.balance_to(after).is_zero());
    }

    use crate::model::HalProfileId::{Linux, MacOs, Wasm, Windows};

    #[test]
    fn faithful_mac_dylibs_are_native_only_on_the_matching_host() {
        assert!(supports_faithful_native_declare(
            MacOs,
            MacOs,
            true,
            "libSystem.B.dylib"
        ));
        assert!(supports_faithful_native_declare(
            MacOs,
            MacOs,
            true,
            "/project/libExample.DYLIB"
        ));
        assert!(supports_faithful_native_declare(
            MacOs,
            MacOs,
            false,
            "fixture.dll"
        ));
        assert!(!supports_faithful_native_declare(
            MacOs,
            Windows,
            false,
            "fixture.dll"
        ));
        assert!(!supports_faithful_native_declare(
            MacOs,
            MacOs,
            true,
            "kernel32.dll"
        ));
        assert!(!supports_faithful_native_declare(
            Linux,
            Linux,
            true,
            "libSystem.B.dylib"
        ));
        assert!(!supports_faithful_native_declare(
            Wasm,
            Wasm,
            true,
            "libSystem.B.dylib"
        ));
        assert!(!supports_faithful_native_declare(
            Windows,
            Windows,
            true,
            "libSystem.B.dylib"
        ));
        assert!(!supports_faithful_native_declare(
            Linux,
            MacOs,
            true,
            "libSystem.B.dylib"
        ));
        assert!(supports_faithful_native_declare(
            Windows,
            Windows,
            false,
            "kernel32.dll"
        ));
        assert!(supports_faithful_native_declare(
            Linux,
            Linux,
            false,
            "fixture.dll"
        ));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn selecting_the_windows_profile_cannot_load_unix_libraries_in_faithful_mode() {
        use crate::model::HostPolicy;
        use crate::traits::DynLinkDescriptorView;

        let host = super::StandardHostServices::new(
            Windows,
            HostPolicy {
                windows_faithful: true,
                ..HostPolicy::native()
            },
        );
        let descriptor = DynLinkDescriptorView {
            descriptor_id: 1,
            declared_name: "GetPid",
            library: if cfg!(target_os = "macos") {
                "libSystem.B.dylib"
            } else {
                "libc.so.6"
            },
            alias: "getpid",
            ordinal_alias: false,
            symbol: 1.into(),
            marshal_lane: "m1-native-ffi",
            calling_convention: "platform-default",
            selection_policy: "case-insensitive-canonical",
            param_count: 0,
            param_types: &[],
            param_by_ref: &[],
            return_type: None,
            return_record_layout: None,
        };
        let err = super::plan(&host, &descriptor).expect_err("Unix library must be refused");
        assert_eq!(err.host_error_code, Some(53));
    }
}
