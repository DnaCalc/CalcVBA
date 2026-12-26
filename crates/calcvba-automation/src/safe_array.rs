use crate::{
    Decimal96, VarType, Variant, VbaRecord, VbaRecordLayout,
    bstr::{BStr, borrow_raw_bstr},
    object_ref::{ObjectRef, RawRuntimeIUnknown},
};
use core::ptr::NonNull;
use std::sync::Arc;

pub const ARRAY_TAG_BASE: i32 = -1_000_000_000;
pub const ARRAY_TAG_LIMIT: i32 = ARRAY_TAG_BASE + 1_000_000;
const DISPATCH_ARRAY_PAYLOAD_BASE: i32 = 20_000;

pub const VT_I2_VALUE: u16 = 0x0002;
pub const VT_I4_VALUE: u16 = 0x0003;
pub const VT_R4_VALUE: u16 = 0x0004;
pub const VT_R8_VALUE: u16 = 0x0005;
pub const VT_CY_VALUE: u16 = 0x0006;
pub const VT_DATE_VALUE: u16 = 0x0007;
pub const VT_BSTR_VALUE: u16 = 0x0008;
pub const VT_DISPATCH_VALUE: u16 = 0x0009;
pub const VT_BOOL_VALUE: u16 = 0x000B;
pub const VT_VARIANT_VALUE: u16 = 0x000C;
pub const VT_UNKNOWN_VALUE: u16 = 0x000D;
pub const VT_DECIMAL_VALUE: u16 = 0x000E;
pub const VT_ERROR_VALUE: u16 = 0x000A;
pub const VT_I1_VALUE: u16 = 0x0010;
pub const VT_UI1_VALUE: u16 = 0x0011;
pub const VT_UI2_VALUE: u16 = 0x0012;
pub const VT_UI4_VALUE: u16 = 0x0013;
pub const VT_I8_VALUE: u16 = 0x0014;
pub const VT_UI8_VALUE: u16 = 0x0015;
pub const VT_INT_VALUE: u16 = 0x0016;
pub const VT_UINT_VALUE: u16 = 0x0017;
pub const VT_RECORD_VALUE: u16 = 0x0024;

/// `FADF_STATIC` (0x0002): the payload is not the allocator's to free. VBA sets it, with
/// `FADF_FIXEDSIZE`, on every fixed-size array.
pub const FADF_STATIC_VALUE: u16 = 0x0002;
/// `FADF_FIXEDSIZE` (0x0010): the SAFEARRAY may not be resized or reallocated.
/// VBA sets this on a fixed-size array (`Dim a(1 To 3)`), where `Erase`
/// reinitializes each element to its type default and keeps the array, in
/// contrast to a dynamic array (`Dim a()` + `ReDim`) whose `Erase` deallocates.
pub const FADF_FIXEDSIZE_VALUE: u16 = 0x0010;
pub const FADF_RECORD_VALUE: u16 = 0x0020;
/// `FADF_HAVEIID` (0x0040): the interface IID is in the 16 bytes before the descriptor.
pub const FADF_HAVEIID_VALUE: u16 = 0x0040;
pub const FADF_HAVEVARTYPE_VALUE: u16 = 0x0080;
pub const FADF_BSTR_VALUE: u16 = 0x0100;
pub const FADF_UNKNOWN_VALUE: u16 = 0x0200;
pub const FADF_DISPATCH_VALUE: u16 = 0x0400;
pub const FADF_VARIANT_VALUE: u16 = 0x0800;
/// The bits VBA sets on a fixed-size array (`&H12`, measured in Excel 2026-11-14).
const FADF_FIXED_ARRAY: u16 = FADF_STATIC_VALUE | FADF_FIXEDSIZE_VALUE;

/// The bytes oleaut32 keeps before every descriptor: the IID (`FADF_HAVEIID`), the
/// `IRecordInfo*` in the last pointer (`FADF_RECORD`), or the `VARTYPE` in the last four bytes
/// (`FADF_HAVEVARTYPE`).
const HIDDEN_SIZE: usize = 16;
const IID_IUNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46];
const IID_IDISPATCH: [u8; 16] = [0, 4, 2, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46];

#[cfg(test)]
std::thread_local! {
    static PAYLOAD_ALLOCATION_EVENTS: core::cell::Cell<(usize, usize)> = const {
        core::cell::Cell::new((0, 0))
    };
}

#[cfg(test)]
fn note_payload_allocation() {
    PAYLOAD_ALLOCATION_EVENTS.with(|events| {
        let (allocated, freed) = events.get();
        events.set((allocated + 1, freed));
    });
}

#[cfg(test)]
fn note_payload_free() {
    PAYLOAD_ALLOCATION_EVENTS.with(|events| {
        let (allocated, freed) = events.get();
        events.set((allocated, freed + 1));
    });
}

#[cfg(test)]
fn payload_allocation_events() -> (usize, usize) {
    PAYLOAD_ALLOCATION_EVENTS.with(core::cell::Cell::get)
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SafeArrayBound {
    pub count: u32,
    pub lower: i32,
}

#[repr(C)]
struct RawSafeArray {
    c_dims: u16,
    f_features: u16,
    cb_elements: u32,
    c_locks: u32,
    pv_data: *mut core::ffi::c_void,
    rgsabound: [SafeArrayBound; 1],
}

/// Byte offsets in a `SAFEARRAY` descriptor for compiled element access. The bounds are those
/// of the first `rgsabound` entry, which is the last dimension's; the others follow, each
/// `BOUND_SIZE` further.
pub mod layout {
    use super::{RawSafeArray, SafeArrayBound};
    use core::mem::offset_of;

    pub const DIMENSIONS: usize = offset_of!(RawSafeArray, c_dims);
    pub const DATA: usize = offset_of!(RawSafeArray, pv_data);
    pub const COUNT: usize =
        offset_of!(RawSafeArray, rgsabound) + offset_of!(SafeArrayBound, count);
    pub const LOWER_BOUND: usize =
        offset_of!(RawSafeArray, rgsabound) + offset_of!(SafeArrayBound, lower);
    pub const BOUND_SIZE: usize = size_of::<SafeArrayBound>();
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawDecimalArrayElement {
    reserved: u16,
    scale: u8,
    sign: u8,
    hi32: u32,
    lo32: u32,
    mid32: u32,
}

impl RawDecimalArrayElement {
    fn from_decimal96(value: Decimal96) -> Self {
        Self {
            reserved: 0,
            scale: value.scale(),
            sign: if value.is_negative() { 0x80 } else { 0 },
            hi32: value.hi,
            lo32: value.lo,
            mid32: value.mid,
        }
    }

    fn to_decimal96(self) -> Decimal96 {
        Decimal96::from_scale_sign(
            self.lo32,
            self.mid32,
            self.hi32,
            (u16::from(self.sign) << 8) | u16::from(self.scale),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SafeArrayElementKind {
    Variant,
    I1,
    Ui1,
    I2,
    Ui2,
    I4,
    Ui4,
    I8,
    Ui8,
    Int,
    UInt,
    R4,
    R8,
    Currency,
    Date,
    Bool,
    BStr,
    Dispatch,
    Unknown,
    Decimal,
    Error,
}

impl SafeArrayElementKind {
    fn from_vartype(value: u16) -> Option<Self> {
        match value {
            VT_VARIANT_VALUE => Some(Self::Variant),
            VT_I1_VALUE => Some(Self::I1),
            VT_UI1_VALUE => Some(Self::Ui1),
            VT_I2_VALUE => Some(Self::I2),
            VT_UI2_VALUE => Some(Self::Ui2),
            VT_I4_VALUE => Some(Self::I4),
            VT_UI4_VALUE => Some(Self::Ui4),
            VT_I8_VALUE => Some(Self::I8),
            VT_UI8_VALUE => Some(Self::Ui8),
            VT_INT_VALUE => Some(Self::Int),
            VT_UINT_VALUE => Some(Self::UInt),
            VT_R4_VALUE => Some(Self::R4),
            VT_R8_VALUE => Some(Self::R8),
            VT_CY_VALUE => Some(Self::Currency),
            VT_DATE_VALUE => Some(Self::Date),
            VT_BOOL_VALUE => Some(Self::Bool),
            VT_BSTR_VALUE => Some(Self::BStr),
            VT_DISPATCH_VALUE => Some(Self::Dispatch),
            VT_UNKNOWN_VALUE => Some(Self::Unknown),
            VT_DECIMAL_VALUE => Some(Self::Decimal),
            VT_ERROR_VALUE => Some(Self::Error),
            _ => None,
        }
    }

    fn element_size(self) -> usize {
        match self {
            Self::Variant => core::mem::size_of::<Variant>(),
            Self::I1 | Self::Ui1 => 1,
            Self::I2 | Self::Ui2 | Self::Bool => 2,
            Self::I4 | Self::Ui4 | Self::Int | Self::UInt | Self::R4 | Self::Error => 4,
            Self::I8 | Self::Ui8 | Self::R8 | Self::Currency | Self::Date => 8,
            Self::BStr | Self::Dispatch | Self::Unknown => crate::abi::POINTER_SLOT_SIZE,
            Self::Decimal => core::mem::size_of::<RawDecimalArrayElement>(),
        }
    }

    /// Whether elements own resources (strings, objects, Variants) that must be released
    /// before the payload is freed.
    fn owns_resources(self) -> bool {
        matches!(
            self,
            Self::Variant | Self::BStr | Self::Dispatch | Self::Unknown
        )
    }

    /// `fFeatures` as `SafeArrayAllocDescriptorEx` and VBA set them for this element type
    /// (Excel 2026-11-14: Long `&H80`, String `&H180`, Variant `&H880`, Object `&H440`).
    fn feature_flags(self) -> u16 {
        match self {
            Self::Variant => FADF_HAVEVARTYPE_VALUE | FADF_VARIANT_VALUE,
            Self::BStr => FADF_HAVEVARTYPE_VALUE | FADF_BSTR_VALUE,
            Self::Dispatch => FADF_HAVEIID_VALUE | FADF_DISPATCH_VALUE,
            Self::Unknown => FADF_HAVEIID_VALUE | FADF_UNKNOWN_VALUE,
            _ => FADF_HAVEVARTYPE_VALUE,
        }
    }
}

/// The storage a new descriptor gets.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Payload {
    None,
    Zeroed,
    /// For elements that own nothing, all of which the caller writes.
    Unset,
}

/// What a descriptor's elements are: an Automation type, or a VBA `Type` whose layout the
/// declaration supplies (VBA keeps no layout, vt or `IRecordInfo` in a UDT array's descriptor).
#[derive(Clone)]
enum ElementType {
    Intrinsic(SafeArrayElementKind),
    Record(Arc<VbaRecordLayout>),
}

impl ElementType {
    fn element_size(&self) -> usize {
        match self {
            Self::Intrinsic(kind) => kind.element_size(),
            Self::Record(layout) => layout.size(),
        }
    }
}

/// An array descriptor as oleaut32 lays it out: the header, `rgsabound` with the last
/// dimension first, and the 16 hidden bytes before it. On Windows oleaut32 allocates and
/// frees descriptors and payloads, so foreign code may `SafeArrayRedim` or destroy them
/// exactly as it may VBA's; elsewhere [`sys`] provides the same layout.
///
/// A UDT array's record layout travels with the handle (and with the cell holding it), not in
/// the descriptor: VBA knows it from the declaration.
pub struct SafeArray {
    header: NonNull<RawSafeArray>,
    record: Option<Arc<VbaRecordLayout>>,
}

// SAFETY: ASSUMPTION — `SafeArray` exclusively owns its descriptor and payload
// (allocated in `allocate`, freed only in `Drop`), and scalar/BStr elements are plain data or
// independently owned allocations, so those move freely between threads. Object
// (VT_DISPATCH/VT_UNKNOWN) elements hold a retained reference whose
// AddRef/Release counter is an `AtomicU32`, but the FINAL release parks the
// object in a `thread_local!` termination queue and touches `Cell` state
// (`compat_release` in object_ref.rs), so soundness additionally requires that
// arrays holding object elements are dropped on the VM thread that manages
// those objects' lifecycle.
unsafe impl Send for SafeArray {}
// SAFETY: no `&self` method mutates the descriptor or payload (this module has
// no interior mutability; `c_locks` is changed only through `lock_raw` /
// `unlock_raw`, atomically),
// so shared access performs only reads plus atomic AddRefs when object elements
// are cloned out — data-race-free.
unsafe impl Sync for SafeArray {}

unsafe fn free_raw_bstr(ptr: *mut u16) {
    // SAFETY: the caller transfers ownership of `ptr` (null or the raw BSTR a
    // SAFEARRAY slot owned, written there by `encode_element_variant`), which
    // is exactly `BStr::from_raw_bstr`'s contract; dropping the wrapper frees
    // the allocation exactly once.
    let _ = unsafe { BStr::from_raw_bstr(ptr) };
}

/// Largest SAFEARRAY rank: the `cDims` field of the Automation SAFEARRAY is 16 bits, so the
/// rank is stored exactly and a larger rank is rejected before any allocation. VBA source
/// limits (60 dimensions) are enforced above this layer.
pub const MAX_SAFEARRAY_RANK: usize = u16::MAX as usize;

/// The size of a header with `dimensions` bounds, as `SafeArrayAllocDescriptor` allocates it.
#[cfg(not(windows))]
fn header_size(dimensions: usize) -> Result<usize, String> {
    let header = std::alloc::Layout::new::<RawSafeArray>();
    let extra = std::alloc::Layout::array::<SafeArrayBound>(dimensions.saturating_sub(1))
        .map_err(|_| "SAFEARRAY bounds layout overflow".to_string())?;
    header
        .extend(extra)
        .map(|(layout, _)| layout.pad_to_align().size())
        .map_err(|_| "SAFEARRAY header layout overflow".to_string())
}

/// Descriptor and payload allocation. On Windows this is oleaut32 itself; elsewhere the same
/// layout (16 hidden bytes, then the header) from the Rust allocator, with a size word in front
/// of each block so a free needs nothing from the (mutable) descriptor.
#[cfg(windows)]
mod sys {
    use super::RawSafeArray;
    use windows_sys::Win32::System::Ole::{
        SafeArrayAllocData, SafeArrayAllocDescriptorEx, SafeArrayDestroy,
    };

    /// A descriptor of `dims` dimensions with its hidden bytes, `cDims` set. A UDT array (`vt`
    /// `None`) is allocated as a Byte array, which reserves the same hidden bytes; the caller
    /// rewrites `fFeatures`, `cbElements` and the hidden bytes either way.
    pub(super) fn alloc_descriptor(dims: u16, vt: Option<u16>) -> Option<*mut RawSafeArray> {
        let mut psa = core::ptr::null_mut();
        // SAFETY: `psa` is a valid out pointer; the call allocates a descriptor with `dims`
        // bounds and its hidden prefix, or fails without writing it.
        let hr = unsafe {
            SafeArrayAllocDescriptorEx(vt.unwrap_or(super::VT_UI1_VALUE), u32::from(dims), &mut psa)
        };
        (hr >= 0 && !psa.is_null()).then_some(psa.cast())
    }

    /// Allocates `cbElements` × the cell count for a descriptor whose bounds are set.
    ///
    /// # Safety
    /// `header` is a live descriptor from [`alloc_descriptor`] with null `pvData`.
    pub(super) unsafe fn alloc_data(header: *mut RawSafeArray, zeroed: bool) -> bool {
        // SAFETY: forwarded from the caller; the payload it makes has `cbElements` × the cell
        // count bytes, which oleaut32 does not promise to be zero.
        unsafe {
            if SafeArrayAllocData(header.cast()) < 0 {
                return false;
            }
            if zeroed {
                let count = super::bounds_total_len(super::raw_bounds_slice(header)).unwrap_or(0);
                let bytes = count * (*header).cb_elements as usize;
                core::ptr::write_bytes((*header).pv_data.cast::<u8>(), 0, bytes);
            }
        }
        true
    }

    /// Frees the payload and the descriptor.
    ///
    /// # Safety
    /// `header` is a live, unlocked descriptor whose owning elements were already released
    /// (and zeroed), with `FADF_STATIC` clear so oleaut32 frees the payload.
    pub(super) unsafe fn destroy(header: *mut RawSafeArray) {
        // SAFETY: forwarded from the caller; nothing touches the descriptor afterwards.
        let _ = unsafe { SafeArrayDestroy(header.cast()) };
    }
}

#[cfg(not(windows))]
mod sys {
    use super::{HIDDEN_SIZE, RawSafeArray, header_size};

    /// Every block starts with its size, then pads to this alignment.
    const BLOCK_ALIGN: usize = 16;

    fn alloc_block(size: usize, zeroed: bool) -> Option<*mut u8> {
        let total = size.checked_add(BLOCK_ALIGN)?;
        let layout = std::alloc::Layout::from_size_align(total, BLOCK_ALIGN).ok()?;
        // SAFETY: `layout` has non-zero size.
        let base = unsafe {
            if zeroed {
                std::alloc::alloc_zeroed(layout)
            } else {
                std::alloc::alloc(layout)
            }
        };
        if base.is_null() {
            return None;
        }
        // SAFETY: `base` has at least `BLOCK_ALIGN` bytes, aligned for `usize`.
        unsafe {
            base.cast::<usize>().write(total);
            Some(base.add(BLOCK_ALIGN))
        }
    }

    /// # Safety
    /// `block` came from [`alloc_block`] and is freed once.
    unsafe fn free_block(block: *mut u8) {
        // SAFETY: `alloc_block` returned `base + BLOCK_ALIGN` and stored the total at `base`.
        unsafe {
            let base = block.sub(BLOCK_ALIGN);
            let total = base.cast::<usize>().read();
            std::alloc::dealloc(
                base,
                std::alloc::Layout::from_size_align_unchecked(total, BLOCK_ALIGN),
            );
        }
    }

    pub(super) fn alloc_descriptor(dims: u16, _vt: Option<u16>) -> Option<*mut RawSafeArray> {
        let size = HIDDEN_SIZE.checked_add(header_size(usize::from(dims)).ok()?)?;
        let block = alloc_block(size, true)?;
        // SAFETY: the block holds the hidden bytes and then the header, 16-byte aligned.
        unsafe {
            let header = block.add(HIDDEN_SIZE).cast::<RawSafeArray>();
            (*header).c_dims = dims;
            Some(header)
        }
    }

    /// # Safety
    /// `header` is a live descriptor from [`alloc_descriptor`] with its bounds set and null
    /// `pvData`. The caller initializes the elements unless it asks for zeroes.
    pub(super) unsafe fn alloc_data(header: *mut RawSafeArray, zeroed: bool) -> bool {
        // SAFETY: forwarded from the caller.
        let (count, size) = unsafe {
            let bounds = super::raw_bounds_slice(header);
            (
                super::bounds_total_len(bounds).ok(),
                (*header).cb_elements as usize,
            )
        };
        let Some(bytes) = count.and_then(|count| count.checked_mul(size)) else {
            return false;
        };
        let Some(data) = alloc_block(bytes, zeroed) else {
            return false;
        };
        // SAFETY: forwarded from the caller.
        unsafe { (*header).pv_data = data.cast() };
        true
    }

    /// # Safety
    /// As the Windows `destroy`: a live descriptor whose owning elements were released.
    pub(super) unsafe fn destroy(header: *mut RawSafeArray) {
        // SAFETY: both blocks came from `alloc_block` and are freed once here.
        unsafe {
            let data = (*header).pv_data.cast::<u8>();
            if !data.is_null() {
                free_block(data);
            }
            free_block(header.cast::<u8>().sub(HIDDEN_SIZE));
        }
    }
}

/// Read `SAFEARRAY.fFeatures` from a live raw descriptor (0 for null), on every platform.
///
/// # Safety
/// `raw` must be null or point to a live `SAFEARRAY`.
pub(crate) unsafe fn raw_features(raw: *const core::ffi::c_void) -> u16 {
    if raw.is_null() {
        return 0;
    }
    // SAFETY: `SAFEARRAY` begins with `cDims: u16, fFeatures: u16` on every platform.
    unsafe { (*raw.cast::<RawSafeArray>()).f_features }
}

/// True when `raw` is a non-null `SAFEARRAY` with `FADF_RECORD` set, on every platform.
///
/// # Safety
/// `raw` must be null or point to a live `SAFEARRAY`.
pub(crate) unsafe fn raw_is_record_array(raw: *const core::ffi::c_void) -> bool {
    // SAFETY: forwarded from caller.
    (unsafe { raw_features(raw) } & FADF_RECORD_VALUE) != 0
}

/// Set or clear `FADF_FIXEDSIZE` on a live raw descriptor (no-op for null).
///
/// # Safety
/// `raw` must be null or point to an exclusively writable live `SAFEARRAY`.
pub(crate) unsafe fn raw_set_fixed_size(raw: *mut core::ffi::c_void, fixed: bool) {
    if raw.is_null() {
        return;
    }
    // SAFETY: caller grants exclusive access to the live `SAFEARRAY`.
    unsafe {
        let header = raw.cast::<RawSafeArray>();
        if fixed {
            (*header).f_features |= FADF_FIXEDSIZE_VALUE;
        } else {
            (*header).f_features &= !FADF_FIXEDSIZE_VALUE;
        }
    }
}

/// Portable `SafeArrayGetVartype` off Windows.
///
/// # Safety
/// `raw` must be null or a live `SAFEARRAY` and `out` a writable `u16`.
#[cfg(not(windows))]
pub(crate) unsafe fn raw_get_vartype(raw: *const core::ffi::c_void, out: *mut u16) -> i32 {
    const S_OK: i32 = 0;
    const E_INVALIDARG: i32 = 0x8007_0057_u32 as i32;
    if raw.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `raw` is a live descriptor.
    let Some(vt) = (unsafe { descriptor_vartype(raw.cast::<RawSafeArray>()) }) else {
        return E_INVALIDARG;
    };
    // SAFETY: `out` is a writable `u16`.
    unsafe { out.write(vt) };
    S_OK
}

/// Portable `SafeArrayCopyData` for intrinsic (non-record) arrays off Windows.
///
/// # Safety
/// `source` and `target` must be live non-record `SAFEARRAY` descriptors.
#[cfg(not(windows))]
pub(crate) unsafe fn raw_copy_data_intrinsic(
    source: *mut core::ffi::c_void,
    target: *mut core::ffi::c_void,
) -> i32 {
    const S_OK: i32 = 0;
    const E_INVALIDARG: i32 = 0x8007_0057_u32 as i32;
    const E_OUTOFMEMORY: i32 = 0x8007_000E_u32 as i32;
    if source.is_null() || target.is_null() {
        return E_INVALIDARG;
    }
    if core::ptr::eq(source, target) {
        return S_OK;
    }
    // SAFETY: both descriptors are live for this call.
    let (Some(src), Some(mut dst)) = (unsafe { SafeArray::borrow_raw(source, None) }, unsafe {
        SafeArray::borrow_raw(target, None)
    }) else {
        return E_INVALIDARG;
    };
    let Ok(src_kind) = src.intrinsic_kind() else {
        return E_INVALIDARG;
    };
    let Ok(dst_kind) = dst.intrinsic_kind() else {
        return E_INVALIDARG;
    };
    if src_kind != dst_kind
        || src.dimensions() != dst.dimensions()
        || src.raw_bounds().len() != dst.raw_bounds().len()
        || src
            .raw_bounds()
            .iter()
            .zip(dst.raw_bounds().iter())
            .any(|(a, b)| a.count != b.count)
    {
        return E_INVALIDARG;
    }
    let len = src.len();
    if len == 0 {
        return S_OK;
    }
    let src_data = src.data();
    let dst_data = dst.data();
    if src_data.is_null() || dst_data.is_null() {
        return E_INVALIDARG;
    }
    // Decode all source values first so a failure cannot partially overwrite `target`.
    let mut values = Vec::with_capacity(len);
    for index in 0..len {
        // SAFETY: `index < len` and `src_data` holds `len` elements of `src_kind`.
        match unsafe { decode_element_variant(src_kind, src_data, index) } {
            Ok(v) => values.push(v),
            Err(_) => return E_OUTOFMEMORY,
        }
    }
    for (index, value) in values.iter().enumerate() {
        // SAFETY: `index < len` and `dst_data` holds `len` live elements of `dst_kind`.
        if unsafe { replace_element_variant(dst_kind, dst_data, index, value) }.is_err() {
            return E_OUTOFMEMORY;
        }
    }
    let _ = &mut dst;
    S_OK
}

/// Portable `FADF_RECORD` `SAFEARRAY` primitives backing [`crate::oleaut`] off Windows.
///
/// Mirrors oleaut32's exact descriptor layout (`IRecordInfo*` in the last pointer-sized slot
/// of the 16 hidden bytes before the `SAFEARRAY` header, `rgsabound` stored rightmost dimension
/// first, `pvData` allocated via `sys::alloc_data`) and drives the `IRecordInfo` COM vtable
/// (`AddRef`, `Release`, `RecordInit`, `RecordClear`, `RecordCopy`, `GetSize`). These descriptors
/// are foreign/Automation allocations (not tracked in `live_counters::safearray_*`, matching
/// `oleaut32!SafeArrayCreateEx` / `SafeArrayDestroy` on Windows).
#[cfg(not(windows))]
pub(crate) mod record_oleaut {
    use super::{
        FADF_FIXEDSIZE_VALUE, FADF_RECORD_VALUE, HIDDEN_SIZE, MAX_SAFEARRAY_RANK, RawSafeArray,
        SafeArrayBound, VT_RECORD_VALUE, bounds_total_len, element_index, hidden_bytes,
        raw_bounds_slice, sys,
    };
    use core::ffi::c_void;

    const S_OK: i32 = 0;
    const E_INVALIDARG: i32 = 0x8007_0057_u32 as i32;
    const E_OUTOFMEMORY: i32 = 0x8007_000E_u32 as i32;
    const DISP_E_BADINDEX: i32 = 0x8002_000B_u32 as i32;
    const DISP_E_ARRAYISLOCKED: i32 = 0x8002_000D_u32 as i32;

    /// Prefix of the COM `IRecordInfo` vtable (slots 0..=15).
    #[repr(C)]
    struct RecordInfoVtbl {
        query_interface: *const c_void,
        add_ref: unsafe extern "system" fn(this: *mut c_void) -> u32,
        release: unsafe extern "system" fn(this: *mut c_void) -> u32,
        record_init: unsafe extern "system" fn(this: *mut c_void, pvnew: *mut c_void) -> i32,
        record_clear:
            unsafe extern "system" fn(this: *mut c_void, pvexisting: *const c_void) -> i32,
        record_copy: unsafe extern "system" fn(
            this: *mut c_void,
            pvexisting: *const c_void,
            pvnew: *mut c_void,
        ) -> i32,
        get_guid: *const c_void,
        get_name: *const c_void,
        get_size: unsafe extern "system" fn(this: *mut c_void, pcbsize: *mut u32) -> i32,
        get_type_info: *const c_void,
        get_field: *const c_void,
        get_field_no_copy: *const c_void,
        put_field: *const c_void,
        put_field_no_copy: *const c_void,
        get_field_names: *const c_void,
        is_matching_type: unsafe extern "system" fn(this: *mut c_void, other: *mut c_void) -> i32,
    }

    unsafe fn vtbl(info: *mut c_void) -> &'static RecordInfoVtbl {
        // SAFETY: `info` is a live COM `IRecordInfo` pointer whose first field is its vtable.
        unsafe { &*(*info.cast::<*const RecordInfoVtbl>()) }
    }

    unsafe fn record_info_slot(header: *const RawSafeArray) -> *mut *mut c_void {
        // SAFETY: `HIDDEN_SIZE` (16) bytes precede every descriptor; `FADF_RECORD` stores
        // `IRecordInfo*` in the last pointer-sized slot immediately before `header`.
        unsafe {
            hidden_bytes(header)
                .add(HIDDEN_SIZE - core::mem::size_of::<*mut c_void>())
                .cast::<*mut c_void>()
        }
    }

    /// True when `raw` is a non-null `SAFEARRAY` with `FADF_RECORD` set.
    pub(crate) unsafe fn is_record_array(raw: *const c_void) -> bool {
        if raw.is_null() {
            return false;
        }
        // SAFETY: caller passes a live descriptor.
        unsafe { ((*raw.cast::<RawSafeArray>()).f_features & FADF_RECORD_VALUE) != 0 }
    }

    /// `SafeArrayCreateEx(VT_RECORD, dims, bounds, pvExtra)`.
    pub(crate) unsafe fn create_ex(
        vt: u16,
        dims: u32,
        bounds: *const SafeArrayBound,
        extra: *mut c_void,
    ) -> *mut c_void {
        if vt != VT_RECORD_VALUE
            || extra.is_null()
            || bounds.is_null()
            || dims == 0
            || dims as usize > MAX_SAFEARRAY_RANK
        {
            return core::ptr::null_mut();
        }
        let mut cb_elements = 0u32;
        // SAFETY: `extra` is a live `IRecordInfo`; `GetSize` writes the record byte width.
        let hr = unsafe { (vtbl(extra).get_size)(extra, &mut cb_elements) };
        if hr < 0 {
            return core::ptr::null_mut();
        }
        // SAFETY: caller supplies `dims` contiguous `SafeArrayBound` entries (dim 1 first).
        let bounds_slice = unsafe { core::slice::from_raw_parts(bounds, dims as usize) };
        let Ok(len) = bounds_total_len(bounds_slice) else {
            return core::ptr::null_mut();
        };
        if len.checked_mul(cb_elements as usize).is_none() {
            return core::ptr::null_mut();
        }
        let Some(header) = sys::alloc_descriptor(dims as u16, None) else {
            return core::ptr::null_mut();
        };
        // SAFETY: `header` is a fresh zeroed descriptor with `HIDDEN_SIZE` prefix and `dims` bounds.
        unsafe {
            (*header).f_features = FADF_RECORD_VALUE;
            (*header).cb_elements = cb_elements;
            (*header).c_locks = 0;
            (*header).pv_data = core::ptr::null_mut();
            // Store `rgsabound` rightmost dimension first, matching oleaut32.
            let dst = core::ptr::addr_of_mut!((*header).rgsabound).cast::<SafeArrayBound>();
            for (slot, bound) in bounds_slice.iter().rev().enumerate() {
                dst.add(slot).write(*bound);
            }
            (vtbl(extra).add_ref)(extra);
            record_info_slot(header).write(extra);
        }
        if len > 0 {
            // SAFETY: `header` has bounds and `cb_elements` set and null `pv_data`.
            if !unsafe { sys::alloc_data(header, true) } {
                // SAFETY: undo the retained `IRecordInfo` reference and free descriptor.
                unsafe {
                    (vtbl(extra).release)(extra);
                    sys::destroy(header);
                }
                return core::ptr::null_mut();
            }
            // SAFETY: `pv_data` holds `len * cb_elements` bytes; initialize each record slot.
            unsafe {
                let data = (*header).pv_data.cast::<u8>();
                let stride = cb_elements as usize;
                for index in 0..len {
                    let elem = data.add(index * stride).cast::<c_void>();
                    if (vtbl(extra).record_init)(extra, elem) < 0 {
                        for prev in 0..index {
                            let _ = (vtbl(extra).record_clear)(
                                extra,
                                data.add(prev * stride).cast::<c_void>(),
                            );
                        }
                        (vtbl(extra).release)(extra);
                        sys::destroy(header);
                        return core::ptr::null_mut();
                    }
                }
            }
        }
        header.cast()
    }

    pub(crate) unsafe fn get_dim(raw: *const c_void) -> u32 {
        if raw.is_null() {
            return 0;
        }
        // SAFETY: caller passes a live descriptor.
        u32::from(unsafe { (*raw.cast::<RawSafeArray>()).c_dims })
    }

    pub(crate) unsafe fn get_elemsize(raw: *const c_void) -> u32 {
        if raw.is_null() {
            return 0;
        }
        // SAFETY: caller passes a live descriptor.
        unsafe { (*raw.cast::<RawSafeArray>()).cb_elements }
    }

    pub(crate) unsafe fn get_lbound(raw: *const c_void, dim: u32, out: *mut i32) -> i32 {
        if raw.is_null() || out.is_null() {
            return E_INVALIDARG;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: live descriptor; `raw_bounds_slice` lists rightmost dim first.
        let bounds = unsafe { raw_bounds_slice(header) };
        let dim = dim as usize;
        if dim == 0 || dim > bounds.len() {
            return DISP_E_BADINDEX;
        }
        // SAFETY: `out` is a valid writable `i32`.
        unsafe { out.write(bounds[bounds.len() - dim].lower) };
        S_OK
    }

    pub(crate) unsafe fn get_ubound(raw: *const c_void, dim: u32, out: *mut i32) -> i32 {
        if raw.is_null() || out.is_null() {
            return E_INVALIDARG;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: live descriptor; `raw_bounds_slice` lists rightmost dim first.
        let bounds = unsafe { raw_bounds_slice(header) };
        let dim = dim as usize;
        if dim == 0 || dim > bounds.len() {
            return DISP_E_BADINDEX;
        }
        let bound = bounds[bounds.len() - dim];
        let Ok(upper) = i32::try_from(i64::from(bound.lower) + i64::from(bound.count) - 1) else {
            return DISP_E_BADINDEX;
        };
        // SAFETY: `out` is a valid writable `i32`.
        unsafe { out.write(upper) };
        S_OK
    }

    pub(crate) unsafe fn get_record_info(raw: *const c_void, out: *mut *mut c_void) -> i32 {
        if raw.is_null() || out.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: caller passes a live descriptor.
        if !unsafe { is_record_array(raw) } {
            return E_INVALIDARG;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: `FADF_RECORD` stores `IRecordInfo*` at `record_info_slot`.
        unsafe {
            let info = record_info_slot(header).read();
            if !info.is_null() {
                (vtbl(info).add_ref)(info);
            }
            out.write(info);
        }
        S_OK
    }

    pub(crate) unsafe fn ptr_of_index(
        raw: *mut c_void,
        indices: *const i32,
        out: *mut *mut c_void,
    ) -> i32 {
        if raw.is_null() || indices.is_null() || out.is_null() {
            return E_INVALIDARG;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: live descriptor and `c_dims` caller indices (dim 1 first).
        let (bounds, subscripts, data, cb_elements) = unsafe {
            let mut bounds = raw_bounds_slice(header).to_vec();
            bounds.reverse();
            let raw_indices = core::slice::from_raw_parts(indices, bounds.len());
            let subscripts: Vec<i64> = raw_indices.iter().copied().map(i64::from).collect();
            (
                bounds,
                subscripts,
                (*header).pv_data.cast::<u8>(),
                (*header).cb_elements as usize,
            )
        };
        let Some(flat) = element_index(&bounds, &subscripts) else {
            return DISP_E_BADINDEX;
        };
        if data.is_null() {
            return DISP_E_BADINDEX;
        }
        // SAFETY: `flat` is in bounds of `pv_data` (`len * cb_elements`).
        unsafe { out.write(data.add(flat * cb_elements).cast()) };
        S_OK
    }

    pub(crate) unsafe fn put_element(
        raw: *mut c_void,
        indices: *const i32,
        value: *const c_void,
    ) -> i32 {
        if raw.is_null() || indices.is_null() || value.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: live descriptor.
        if !unsafe { is_record_array(raw) } {
            return E_INVALIDARG;
        }
        let mut elem = core::ptr::null_mut();
        // SAFETY: forwarded from caller.
        let hr = unsafe { ptr_of_index(raw, indices, &mut elem) };
        if hr < 0 {
            return hr;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: `FADF_RECORD` owns a live `IRecordInfo*`; `RecordCopy` deep-copies `value` into `elem`.
        unsafe {
            let info = record_info_slot(header).read();
            if info.is_null() {
                return E_INVALIDARG;
            }
            (vtbl(info).record_copy)(info, value, elem)
        }
    }

    pub(crate) unsafe fn destroy(raw: *mut c_void) -> i32 {
        if raw.is_null() {
            return S_OK;
        }
        // SAFETY: live descriptor.
        if !unsafe { is_record_array(raw) } {
            return E_INVALIDARG;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: caller transfers ownership of this live `FADF_RECORD` descriptor.
        unsafe {
            if (*header).c_locks > 0 {
                return DISP_E_ARRAYISLOCKED;
            }
            if ((*header).f_features & FADF_FIXEDSIZE_VALUE) != 0 {
                return E_INVALIDARG;
            }
            let info = record_info_slot(header).read();
            let data = (*header).pv_data.cast::<u8>();
            let len = bounds_total_len(raw_bounds_slice(header)).unwrap_or(0);
            let stride = (*header).cb_elements as usize;
            if !data.is_null() && !info.is_null() {
                for index in 0..len {
                    let _ = (vtbl(info).record_clear)(info, data.add(index * stride).cast());
                }
            }
            if !info.is_null() {
                (vtbl(info).release)(info);
            }
            sys::destroy(header);
        }
        S_OK
    }

    pub(crate) unsafe fn copy_data(source: *mut c_void, target: *mut c_void) -> i32 {
        if source.is_null() || target.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: live descriptors.
        if !unsafe { is_record_array(source) } || !unsafe { is_record_array(target) } {
            return E_INVALIDARG;
        }
        if core::ptr::eq(source, target) {
            return S_OK;
        }
        let src_header = source.cast::<RawSafeArray>();
        let dst_header = target.cast::<RawSafeArray>();
        // SAFETY: live `FADF_RECORD` descriptors.
        unsafe {
            if (*src_header).c_dims != (*dst_header).c_dims
                || (*src_header).cb_elements != (*dst_header).cb_elements
            {
                return E_INVALIDARG;
            }
            let src_bounds = raw_bounds_slice(src_header);
            let dst_bounds = raw_bounds_slice(dst_header);
            if src_bounds
                .iter()
                .zip(dst_bounds.iter())
                .any(|(a, b)| a.count != b.count)
            {
                return E_INVALIDARG;
            }
            let src_info = record_info_slot(src_header).read();
            let dst_info = record_info_slot(dst_header).read();
            if src_info.is_null() || dst_info.is_null() {
                return E_INVALIDARG;
            }
            if !core::ptr::eq(src_info, dst_info)
                && (vtbl(dst_info).is_matching_type)(dst_info, src_info) == 0
            {
                return E_INVALIDARG;
            }
            let len = bounds_total_len(src_bounds).unwrap_or(0);
            if len == 0 {
                return S_OK;
            }
            let src_data = (*src_header).pv_data.cast::<u8>();
            let dst_data = (*dst_header).pv_data.cast::<u8>();
            if src_data.is_null() || dst_data.is_null() {
                return E_INVALIDARG;
            }
            let stride = (*dst_header).cb_elements as usize;
            for index in 0..len {
                let hr = (vtbl(dst_info).record_copy)(
                    dst_info,
                    src_data.add(index * stride).cast(),
                    dst_data.add(index * stride).cast(),
                );
                if hr < 0 {
                    return hr;
                }
            }
        }
        S_OK
    }

    pub(crate) unsafe fn copy(raw: *mut c_void, out: *mut *mut c_void) -> i32 {
        if out.is_null() {
            return E_INVALIDARG;
        }
        if raw.is_null() {
            // SAFETY: writable out slot.
            unsafe { out.write(core::ptr::null_mut()) };
            return S_OK;
        }
        // SAFETY: live descriptor.
        if !unsafe { is_record_array(raw) } {
            return E_INVALIDARG;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: read source descriptor metadata and retained `IRecordInfo`.
        let (info, bounds, len, stride, src_data) = unsafe {
            let info = record_info_slot(header).read();
            let mut bounds = raw_bounds_slice(header).to_vec();
            bounds.reverse();
            let len = bounds_total_len(&bounds).unwrap_or(0);
            (
                info,
                bounds,
                len,
                (*header).cb_elements as usize,
                (*header).pv_data.cast::<u8>(),
            )
        };
        if info.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: `info` and `bounds` match the live source array.
        let copy =
            unsafe { create_ex(VT_RECORD_VALUE, bounds.len() as u32, bounds.as_ptr(), info) };
        if copy.is_null() {
            return E_OUTOFMEMORY;
        }
        if len > 0 && !src_data.is_null() {
            // SAFETY: both `src_data` and `dst_data` hold `len * stride` initialized record slots.
            unsafe {
                let dst_data = (*copy.cast::<RawSafeArray>()).pv_data.cast::<u8>();
                for index in 0..len {
                    let hr = (vtbl(info).record_copy)(
                        info,
                        src_data.add(index * stride).cast(),
                        dst_data.add(index * stride).cast(),
                    );
                    if hr < 0 {
                        let _ = destroy(copy);
                        return hr;
                    }
                }
            }
        }
        // SAFETY: writable out slot.
        unsafe { out.write(copy) };
        S_OK
    }
}

fn default_bounds_for_len(len: usize) -> Result<Vec<SafeArrayBound>, String> {
    Ok(vec![SafeArrayBound {
        count: u32::try_from(len).map_err(|_| {
            format!("SAFEARRAY length {len} exceeds supported u32 element capacity")
        })?,
        lower: 0,
    }])
}

fn bounds_total_len(bounds: &[SafeArrayBound]) -> Result<usize, String> {
    // Reject a hostile rank before any payload or descriptor is allocated.
    if bounds.len() > MAX_SAFEARRAY_RANK {
        return Err(format!(
            "SAFEARRAY rank {} exceeds the {MAX_SAFEARRAY_RANK}-dimension limit",
            bounds.len()
        ));
    }
    if bounds.is_empty() {
        return Ok(0);
    }
    let mut total = 1usize;
    for bound in bounds {
        total = total
            .checked_mul(bound.count as usize)
            .ok_or_else(|| "SAFEARRAY total element count overflowed".to_string())?;
    }
    Ok(total)
}

/// The descriptor's `rgsabound` as stored: the last dimension first.
unsafe fn raw_bounds_slice<'a>(header: *const RawSafeArray) -> &'a [SafeArrayBound] {
    // SAFETY: callers pass a live descriptor. Reading c_dims and forming the slice over the
    // inline rgsabound tail mirrors `SafeArray::raw_bounds` without allocating.
    let dims = unsafe { (*header).c_dims as usize };
    if dims == 0 {
        return &[];
    }
    // SAFETY: a descriptor has exactly `dims` bounds at rgsabound.
    let ptr = unsafe { core::ptr::addr_of!((*header).rgsabound).cast::<SafeArrayBound>() };
    // SAFETY: `ptr` addresses the first of `dims` contiguous bounds in the live descriptor.
    unsafe { core::slice::from_raw_parts(ptr, dims) }
}

/// The hidden bytes before a descriptor.
fn hidden_bytes(header: *const RawSafeArray) -> *mut u8 {
    // SAFETY: every descriptor has `HIDDEN_SIZE` bytes before it in the same allocation
    // (`SafeArrayAllocDescriptor[Ex]`, or `sys::alloc_descriptor`).
    unsafe { header.cast::<u8>().cast_mut().sub(HIDDEN_SIZE) }
}

/// The element `VARTYPE` as `SafeArrayGetVartype` derives it, or `None` for a descriptor that
/// names none (a VBA UDT array, or a foreign array of an unknown kind).
///
/// # Safety
/// `header` is a live descriptor.
unsafe fn descriptor_vartype(header: *const RawSafeArray) -> Option<u16> {
    // SAFETY: forwarded from the caller.
    let features = unsafe { (*header).f_features };
    if features & FADF_RECORD_VALUE != 0 {
        Some(VT_RECORD_VALUE)
    } else if features & FADF_HAVEIID_VALUE != 0 || features & FADF_DISPATCH_VALUE != 0 {
        Some(if features & FADF_DISPATCH_VALUE != 0 {
            VT_DISPATCH_VALUE
        } else {
            VT_UNKNOWN_VALUE
        })
    } else if features & FADF_VARIANT_VALUE != 0 {
        Some(VT_VARIANT_VALUE)
    } else if features & FADF_BSTR_VALUE != 0 {
        Some(VT_BSTR_VALUE)
    } else if features & FADF_UNKNOWN_VALUE != 0 {
        Some(VT_UNKNOWN_VALUE)
    } else if features & FADF_HAVEVARTYPE_VALUE != 0 {
        // SAFETY: a `FADF_HAVEVARTYPE` descriptor keeps its VARTYPE in the last four hidden
        // bytes.
        Some(unsafe {
            hidden_bytes(header)
                .add(HIDDEN_SIZE - 4)
                .cast::<u32>()
                .read_unaligned()
        } as u16)
    } else {
        None
    }
}

fn payload_offset(kind: SafeArrayElementKind, index: usize) -> usize {
    kind.element_size() * index
}

fn record_payload_offset(layout: &VbaRecordLayout, index: usize) -> usize {
    layout.size() * index
}

/// The owned interface pointer an object element stores: null for `Nothing`.
fn object_element(value: &Variant) -> Result<*mut RawRuntimeIUnknown, String> {
    if value.vtype() != VarType::Object {
        return Err(format!("expected Object SAFEARRAY element, got {value:?}"));
    }
    Ok(value
        .as_object_ref()
        .map_or(core::ptr::null_mut(), ObjectRef::into_raw_iunknown))
}

/// An integer element of any exact subtype (VT_I1 to VT_UI8), widened so a VT_UI8 above
/// `i64::MAX` still fits; each writer range-checks it into its own width.
fn variant_i64(value: &Variant) -> Result<i128, String> {
    if matches!(value.vtype(), VarType::Empty) {
        return Ok(0);
    }
    value
        .as_i64()
        .map(i128::from)
        .or_else(|| value.as_u64().map(i128::from))
        .or_else(|| value.as_i32().map(i128::from))
        .or_else(|| value.as_u32().map(i128::from))
        .or_else(|| value.as_i16().map(i128::from))
        .or_else(|| value.as_u16().map(i128::from))
        .or_else(|| value.as_i8().map(i128::from))
        .or_else(|| value.as_u8().map(i128::from))
        .ok_or_else(|| format!("expected integer-compatible SAFEARRAY element, got {value:?}"))
}

fn variant_f64(value: &Variant) -> Result<f64, String> {
    value
        .as_f64()
        .or_else(|| value.as_f32().map(f64::from))
        .or_else(|| value.as_date_f64())
        .ok_or_else(|| format!("expected floating-point SAFEARRAY element, got {value:?}"))
}

unsafe fn decode_element_variant(
    kind: SafeArrayElementKind,
    payload: *const u8,
    index: usize,
) -> Result<Variant, String> {
    // SAFETY: the caller guarantees `payload` is the live element buffer built
    // by `prepare_payload_from_variants` for this same `kind`, holding more than
    // `index` fully initialized elements, so the offset stays inside that
    // allocation and `ptr` is aligned for the element type matched below.
    let ptr = unsafe { payload.add(payload_offset(kind, index)) };
    Ok(match kind {
        // SAFETY: kind == Variant, so this slot was initialized as a `Variant`
        // at encode time; it is only borrowed here long enough to clone.
        SafeArrayElementKind::Variant => unsafe { &*ptr.cast::<Variant>() }.try_clone()?,
        // SAFETY: kind == I1, so encode initialized this slot as an i8.
        SafeArrayElementKind::I1 => Variant::from_i16(i16::from(unsafe { *ptr.cast::<i8>() })),
        // SAFETY: kind == Ui1, so encode initialized this slot as a u8.
        SafeArrayElementKind::Ui1 => Variant::from_u8(unsafe { *ptr.cast::<u8>() }),
        // SAFETY: kind == I2, so encode initialized this slot as an i16.
        SafeArrayElementKind::I2 => Variant::from_i16(unsafe { *ptr.cast::<i16>() }),
        // SAFETY: kind == Ui2, so encode initialized this slot as a u16.
        SafeArrayElementKind::Ui2 => Variant::from_i32(i32::from(unsafe { *ptr.cast::<u16>() })),
        SafeArrayElementKind::I4 | SafeArrayElementKind::Int => {
            // SAFETY: kind == I4/Int, so encode initialized this slot as an i32.
            Variant::from_i32(unsafe { *ptr.cast::<i32>() })
        }
        SafeArrayElementKind::Ui4 | SafeArrayElementKind::UInt => {
            // SAFETY: kind == Ui4/UInt, so encode initialized this slot as a u32.
            Variant::from_i64(i64::from(unsafe { *ptr.cast::<u32>() }))
        }
        // SAFETY: kind == I8, so encode initialized this slot as an i64.
        SafeArrayElementKind::I8 => Variant::from_i64(unsafe { *ptr.cast::<i64>() }),
        SafeArrayElementKind::Ui8 => {
            // SAFETY: kind == Ui8, so encode initialized this slot as a u64.
            let value = unsafe { *ptr.cast::<u64>() };
            match i64::try_from(value) {
                Ok(value) => Variant::from_i64(value),
                Err(_) => Variant::from_u64(value),
            }
        }
        // SAFETY: kind == Error, so this slot holds a 4-byte `SCODE`.
        SafeArrayElementKind::Error => Variant::from_scode(unsafe { *ptr.cast::<i32>() }),
        // SAFETY: kind == R4, so encode initialized this slot as an f32.
        SafeArrayElementKind::R4 => Variant::from_f32(unsafe { *ptr.cast::<f32>() }),
        // SAFETY: kind == R8, so encode initialized this slot as an f64.
        SafeArrayElementKind::R8 => Variant::from_f64(unsafe { *ptr.cast::<f64>() }),
        SafeArrayElementKind::Currency => {
            // SAFETY: kind == Currency, so encode initialized this slot as the
            // scaled-i64 currency carrier.
            Variant::from_currency_scaled_i64(unsafe { *ptr.cast::<i64>() })
        }
        // SAFETY: kind == Date, so encode initialized this slot as an f64 date serial.
        SafeArrayElementKind::Date => Variant::from_date_f64(unsafe { *ptr.cast::<f64>() }),
        // SAFETY: kind == Bool, so encode initialized this slot as a VARIANT_BOOL i16.
        SafeArrayElementKind::Bool => Variant::from_bool(unsafe { *ptr.cast::<i16>() } != 0),
        SafeArrayElementKind::BStr => {
            // SAFETY: kind == BStr, so this slot holds the raw BSTR pointer the
            // array owns. BorrowedBStr has no destructor, so cloning cannot
            // consume the slot's allocation on error or unwind.
            Variant::from_string(
                unsafe { borrow_raw_bstr(*ptr.cast::<*mut u16>()) }.try_to_owned()?,
            )
        }
        SafeArrayElementKind::Dispatch | SafeArrayElementKind::Unknown => {
            // SAFETY: kind == Dispatch/Unknown, so the slot holds null (Nothing) or an
            // interface pointer the array holds one reference on, live here;
            // `from_raw_iunknown_addref` takes an additional independent reference.
            match unsafe {
                ObjectRef::from_raw_iunknown_addref(*ptr.cast::<*mut RawRuntimeIUnknown>())
            } {
                Some(object) => Variant::from_object_ref_with_vt(
                    object,
                    if kind == SafeArrayElementKind::Unknown {
                        0x000D
                    } else {
                        9
                    },
                ),
                None => Variant::null_object_with_vt(if kind == SafeArrayElementKind::Unknown {
                    0x000D
                } else {
                    9
                }),
            }
        }
        SafeArrayElementKind::Decimal => {
            // SAFETY: kind == Decimal, so encode initialized this slot as a
            // plain-data RawDecimalArrayElement.
            Variant::from_decimal96(unsafe { *ptr.cast::<RawDecimalArrayElement>() }.to_decimal96())
        }
    })
}

unsafe fn encode_element_variant(
    kind: SafeArrayElementKind,
    payload: *mut u8,
    index: usize,
    value: &Variant,
) -> Result<(), String> {
    // SAFETY: the caller guarantees `payload` is an allocation laid out by
    // `payload_layout(kind, len)` with `index < len`, so the offset stays
    // in-bounds and `ptr` is aligned for `kind`'s element type.
    let ptr = unsafe { payload.add(payload_offset(kind, index)) };
    if kind == SafeArrayElementKind::Variant {
        // SAFETY: kind == Variant, so the in-bounds slot computed above has
        // `Variant` size/alignment; the slot is written exactly once into the
        // fresh zeroed buffer, so `write` correctly skips dropping old contents.
        unsafe { ptr.cast::<Variant>().write(value.try_clone()?) };
        return Ok(());
    }
    match kind {
        SafeArrayElementKind::Variant => unreachable!("handled above"),
        // SAFETY: kind == I1 sized/aligned the slot for i8; plain-data write,
        // exactly once into the zeroed buffer.
        SafeArrayElementKind::I1 => unsafe {
            ptr.cast::<i8>()
                .write(i8::try_from(variant_i64(value)?).map_err(|_| {
                    format!("value {value:?} does not fit VT_I1 SAFEARRAY element")
                })?);
        },
        // SAFETY: kind == Ui1 sized/aligned the slot for u8; plain-data write,
        // exactly once into the zeroed buffer.
        SafeArrayElementKind::Ui1 => unsafe {
            ptr.cast::<u8>().write(
                u8::try_from(variant_i64(value)?).map_err(|_| {
                    format!("value {value:?} does not fit VT_UI1 SAFEARRAY element")
                })?,
            );
        },
        // SAFETY: kind == I2 sized/aligned the slot for i16; plain-data write,
        // exactly once into the zeroed buffer.
        SafeArrayElementKind::I2 => unsafe {
            ptr.cast::<i16>()
                .write(i16::try_from(variant_i64(value)?).map_err(|_| {
                    format!("value {value:?} does not fit VT_I2 SAFEARRAY element")
                })?);
        },
        // SAFETY: kind == Ui2 sized/aligned the slot for u16; plain-data write,
        // exactly once into the zeroed buffer.
        SafeArrayElementKind::Ui2 => unsafe {
            ptr.cast::<u16>().write(
                u16::try_from(variant_i64(value)?).map_err(|_| {
                    format!("value {value:?} does not fit VT_UI2 SAFEARRAY element")
                })?,
            );
        },
        // SAFETY: kind == I4/Int sized/aligned the slot for i32; plain-data
        // write, exactly once into the zeroed buffer.
        SafeArrayElementKind::I4 | SafeArrayElementKind::Int => unsafe {
            ptr.cast::<i32>()
                .write(i32::try_from(variant_i64(value)?).map_err(|_| {
                    format!("value {value:?} does not fit VT_I4 SAFEARRAY element")
                })?);
        },
        // SAFETY: kind == Ui4/UInt sized/aligned the slot for u32; plain-data
        // write, exactly once into the zeroed buffer.
        SafeArrayElementKind::Ui4 | SafeArrayElementKind::UInt => unsafe {
            ptr.cast::<u32>().write(
                u32::try_from(variant_i64(value)?).map_err(|_| {
                    format!("value {value:?} does not fit VT_UI4 SAFEARRAY element")
                })?,
            );
        },
        // SAFETY: kind == I8 sized/aligned the slot for i64; plain-data write,
        // exactly once into the zeroed buffer.
        SafeArrayElementKind::I8 => unsafe {
            ptr.cast::<i64>().write(
                i64::try_from(variant_i64(value)?)
                    .map_err(|_| "LongLong SAFEARRAY element out of range".to_string())?,
            );
        },
        // SAFETY: kind == Ui8 sized/aligned the slot for u64; plain-data write,
        // exactly once into the zeroed buffer.
        SafeArrayElementKind::Ui8 => unsafe {
            ptr.cast::<u64>().write(
                u64::try_from(variant_i64(value)?).map_err(|_| {
                    format!("value {value:?} does not fit VT_UI8 SAFEARRAY element")
                })?,
            );
        },
        // SAFETY: kind == R4 sized/aligned the slot for f32; plain-data write,
        // exactly once into the zeroed buffer.
        SafeArrayElementKind::R4 => unsafe {
            ptr.cast::<f32>().write(variant_f64(value)? as f32);
        },
        // SAFETY: kind == R8 sized/aligned the slot for f64; plain-data write,
        // exactly once into the zeroed buffer.
        SafeArrayElementKind::R8 => unsafe {
            ptr.cast::<f64>().write(variant_f64(value)?);
        },
        // SAFETY: kind == Currency sized/aligned the slot for the scaled-i64
        // currency carrier; plain-data write, exactly once into the zeroed buffer.
        SafeArrayElementKind::Currency => unsafe {
            ptr.cast::<i64>().write(
                value
                    .as_currency_scaled_i64()
                    .ok_or_else(|| format!("expected Currency SAFEARRAY element, got {value:?}"))?,
            );
        },
        // SAFETY: kind == Date sized/aligned the slot for the f64 date serial;
        // plain-data write, exactly once into the zeroed buffer.
        SafeArrayElementKind::Date => unsafe {
            ptr.cast::<f64>().write(
                value
                    .as_date_f64()
                    .or_else(|| value.as_f64())
                    .ok_or_else(|| format!("expected Date SAFEARRAY element, got {value:?}"))?,
            );
        },
        // SAFETY: kind == Error sized/aligned the slot for the i32 SCODE; plain-data write,
        // exactly once into the zeroed buffer.
        SafeArrayElementKind::Error => unsafe {
            ptr.cast::<i32>().write(
                value
                    .as_scode()
                    .ok_or_else(|| format!("expected Error SAFEARRAY element, got {value:?}"))?,
            );
        },
        // SAFETY: kind == Bool sized/aligned the slot for the VARIANT_BOOL i16;
        // plain-data write, exactly once into the zeroed buffer.
        SafeArrayElementKind::Bool => unsafe {
            ptr.cast::<i16>().write(
                if value
                    .as_bool()
                    .ok_or_else(|| format!("expected Bool SAFEARRAY element, got {value:?}"))?
                {
                    -1
                } else {
                    0
                },
            );
        },
        // SAFETY: kind == BStr sized/aligned the slot for a pointer; ownership
        // of the freshly allocated raw BSTR transfers into the slot, to be
        // freed exactly once by `drop_element`.
        SafeArrayElementKind::BStr => unsafe {
            let text = value
                .try_as_bstr()?
                .ok_or_else(|| format!("expected String SAFEARRAY element, got {value:?}"))?;
            ptr.cast::<*mut u16>().write(text.into_raw_bstr());
        },
        // SAFETY: kind == Dispatch/Unknown sized/aligned the slot for a pointer; the
        // element's retained reference (or null for Nothing) transfers into the slot, so the
        // array owns exactly one reference, released by `drop_element`.
        SafeArrayElementKind::Dispatch | SafeArrayElementKind::Unknown => unsafe {
            ptr.cast::<*mut RawRuntimeIUnknown>()
                .write(object_element(value)?);
        },
        // SAFETY: kind == Decimal sized/aligned the slot for the plain-data
        // RawDecimalArrayElement; written exactly once into the zeroed buffer.
        SafeArrayElementKind::Decimal => unsafe {
            ptr.cast::<RawDecimalArrayElement>()
                .write(RawDecimalArrayElement::from_decimal96(
                    value.as_decimal96().ok_or_else(|| {
                        format!("expected Decimal SAFEARRAY element, got {value:?}")
                    })?,
                ));
        },
    }
    Ok(())
}

/// # Safety
/// `payload` must point at this array's element buffer holding more than `index`
/// initialized elements of `kind`, so the `index`-th slot is live and writable.
unsafe fn replace_element_variant(
    kind: SafeArrayElementKind,
    payload: *mut u8,
    index: usize,
    value: &Variant,
) -> Result<(), String> {
    // SAFETY: `payload_offset` is `element_size(kind) * index`, and the contract
    // guarantees `index` is in range, so this lands on the `index`-th element slot.
    let ptr = unsafe { payload.add(payload_offset(kind, index)) };
    match kind {
        SafeArrayElementKind::Variant => {
            // SAFETY: kind == Variant, so the slot holds an initialized `Variant`;
            // `replace` writes the new clone and yields the old value to drop.
            let old = unsafe { ptr.cast::<Variant>().replace(value.try_clone()?) };
            drop(old);
        }
        // SAFETY: kind == I1, so the slot is a live, aligned `i8` scalar.
        SafeArrayElementKind::I1 => unsafe {
            *ptr.cast::<i8>() = i8::try_from(variant_i64(value)?)
                .map_err(|_| format!("value {value:?} does not fit VT_I1 SAFEARRAY element"))?;
        },
        // SAFETY: kind == Ui1, so the slot is a live, aligned `u8` scalar.
        SafeArrayElementKind::Ui1 => unsafe {
            *ptr.cast::<u8>() = u8::try_from(variant_i64(value)?)
                .map_err(|_| format!("value {value:?} does not fit VT_UI1 SAFEARRAY element"))?;
        },
        // SAFETY: kind == I2, so the slot is a live, aligned `i16` scalar.
        SafeArrayElementKind::I2 => unsafe {
            *ptr.cast::<i16>() = i16::try_from(variant_i64(value)?)
                .map_err(|_| format!("value {value:?} does not fit VT_I2 SAFEARRAY element"))?;
        },
        // SAFETY: kind == Ui2, so the slot is a live, aligned `u16` scalar.
        SafeArrayElementKind::Ui2 => unsafe {
            *ptr.cast::<u16>() = u16::try_from(variant_i64(value)?)
                .map_err(|_| format!("value {value:?} does not fit VT_UI2 SAFEARRAY element"))?;
        },
        // SAFETY: kind == I4/Int, so the slot is a live, aligned `i32` scalar.
        SafeArrayElementKind::I4 | SafeArrayElementKind::Int => unsafe {
            *ptr.cast::<i32>() = i32::try_from(variant_i64(value)?)
                .map_err(|_| format!("value {value:?} does not fit VT_I4 SAFEARRAY element"))?;
        },
        // SAFETY: kind == Ui4/UInt, so the slot is a live, aligned `u32` scalar.
        SafeArrayElementKind::Ui4 | SafeArrayElementKind::UInt => unsafe {
            *ptr.cast::<u32>() = u32::try_from(variant_i64(value)?)
                .map_err(|_| format!("value {value:?} does not fit VT_UI4 SAFEARRAY element"))?;
        },
        // SAFETY: kind == I8, so the slot is a live, aligned `i64` scalar.
        SafeArrayElementKind::I8 => unsafe {
            *ptr.cast::<i64>() = i64::try_from(variant_i64(value)?)
                .map_err(|_| "LongLong SAFEARRAY element out of range".to_string())?;
        },
        // SAFETY: kind == Ui8, so the slot is a live, aligned `u64` scalar.
        SafeArrayElementKind::Ui8 => unsafe {
            *ptr.cast::<u64>() = u64::try_from(variant_i64(value)?)
                .map_err(|_| format!("value {value:?} does not fit VT_UI8 SAFEARRAY element"))?;
        },
        // SAFETY: kind == R4, so the slot is a live, aligned `f32` scalar.
        SafeArrayElementKind::R4 => unsafe {
            *ptr.cast::<f32>() = variant_f64(value)? as f32;
        },
        // SAFETY: kind == R8, so the slot is a live, aligned `f64` scalar.
        SafeArrayElementKind::R8 => unsafe {
            *ptr.cast::<f64>() = variant_f64(value)?;
        },
        // SAFETY: kind == Currency, stored as a scaled `i64`; slot is an aligned `i64`.
        SafeArrayElementKind::Currency => unsafe {
            *ptr.cast::<i64>() = value
                .as_currency_scaled_i64()
                .ok_or_else(|| format!("expected Currency SAFEARRAY element, got {value:?}"))?;
        },
        // SAFETY: kind == Date, stored as an `f64` serial; slot is an aligned `f64`.
        SafeArrayElementKind::Date => unsafe {
            *ptr.cast::<f64>() = value
                .as_date_f64()
                .or_else(|| value.as_f64())
                .ok_or_else(|| format!("expected Date SAFEARRAY element, got {value:?}"))?;
        },
        // SAFETY: kind == Error, stored as an `i32` SCODE; slot is an aligned `i32`.
        SafeArrayElementKind::Error => unsafe {
            *ptr.cast::<i32>() = value
                .as_scode()
                .ok_or_else(|| format!("expected Error SAFEARRAY element, got {value:?}"))?;
        },
        // SAFETY: kind == Bool, stored as a VBA `i16` (-1/0); slot is an aligned `i16`.
        SafeArrayElementKind::Bool => unsafe {
            *ptr.cast::<i16>() = if value
                .as_bool()
                .ok_or_else(|| format!("expected Bool SAFEARRAY element, got {value:?}"))?
            {
                -1
            } else {
                0
            };
        },
        // SAFETY: kind == BStr, so the slot owns a BSTR carrier pointer; replace it
        // with the freshly allocated BSTR and free the previous one.
        SafeArrayElementKind::BStr => unsafe {
            let text = value
                .try_as_bstr()?
                .ok_or_else(|| format!("expected String SAFEARRAY element, got {value:?}"))?;
            let old = ptr.cast::<*mut u16>().replace(text.into_raw_bstr());
            free_raw_bstr(old);
        },
        // SAFETY: kind == Dispatch/Unknown, so the slot owns an interface pointer (or null);
        // store the new owned reference and release the previous one.
        SafeArrayElementKind::Dispatch | SafeArrayElementKind::Unknown => unsafe {
            let old = ptr
                .cast::<*mut RawRuntimeIUnknown>()
                .replace(object_element(value)?);
            drop(ObjectRef::from_raw_iunknown_owned(old));
        },
        // SAFETY: kind == Decimal, so the slot is a live, aligned `RawDecimalArrayElement`.
        SafeArrayElementKind::Decimal => unsafe {
            *ptr.cast::<RawDecimalArrayElement>() = RawDecimalArrayElement::from_decimal96(
                value
                    .as_decimal96()
                    .ok_or_else(|| format!("expected Decimal SAFEARRAY element, got {value:?}"))?,
            );
        },
    }
    Ok(())
}

unsafe fn drop_element(kind: SafeArrayElementKind, payload: *mut u8, index: usize) {
    // SAFETY: the caller guarantees `payload` holds more than `index`
    // initialized (or zeroed) elements of `kind` and visits each index at most once, so
    // the offset is in-bounds and the slot still owns its resource.
    let ptr = unsafe { payload.add(payload_offset(kind, index)) };
    match kind {
        // SAFETY: kind == Variant, so the slot holds an initialized `Variant` (a zeroed slot
        // is `Empty`), dropped exactly once.
        SafeArrayElementKind::Variant => unsafe { core::ptr::drop_in_place(ptr.cast::<Variant>()) },
        // SAFETY: kind == BStr, so the slot holds the array-owned raw BSTR pointer (or null);
        // ownership transfers to `free_raw_bstr`, which frees it exactly once.
        SafeArrayElementKind::BStr => unsafe { free_raw_bstr(*ptr.cast::<*mut u16>()) },
        // SAFETY: kind == Dispatch/Unknown, so the slot holds the array's single retained
        // reference (or null); `from_raw_iunknown_owned` adopts and releases exactly that.
        SafeArrayElementKind::Dispatch | SafeArrayElementKind::Unknown => unsafe {
            drop(ObjectRef::from_raw_iunknown_owned(
                *ptr.cast::<*mut RawRuntimeIUnknown>(),
            ));
        },
        _ => {}
    }
}

/// Hidden bytes for a new descriptor: the element vt, or the interface IID.
fn hidden_prefix(element: &ElementType) -> [u8; HIDDEN_SIZE] {
    let mut hidden = [0u8; HIDDEN_SIZE];
    if let ElementType::Intrinsic(kind) = element {
        match kind {
            SafeArrayElementKind::Dispatch => hidden = IID_IDISPATCH,
            SafeArrayElementKind::Unknown => hidden = IID_IUNKNOWN,
            _ => hidden[HIDDEN_SIZE - 4..]
                .copy_from_slice(&u32::from(kind_vartype(*kind)).to_le_bytes()),
        }
    }
    hidden
}

fn kind_vartype(kind: SafeArrayElementKind) -> u16 {
    match kind {
        SafeArrayElementKind::Variant => VT_VARIANT_VALUE,
        SafeArrayElementKind::I1 => VT_I1_VALUE,
        SafeArrayElementKind::Ui1 => VT_UI1_VALUE,
        SafeArrayElementKind::I2 => VT_I2_VALUE,
        SafeArrayElementKind::Ui2 => VT_UI2_VALUE,
        SafeArrayElementKind::I4 => VT_I4_VALUE,
        SafeArrayElementKind::Ui4 => VT_UI4_VALUE,
        SafeArrayElementKind::I8 => VT_I8_VALUE,
        SafeArrayElementKind::Ui8 => VT_UI8_VALUE,
        SafeArrayElementKind::Int => VT_INT_VALUE,
        SafeArrayElementKind::UInt => VT_UINT_VALUE,
        SafeArrayElementKind::R4 => VT_R4_VALUE,
        SafeArrayElementKind::R8 => VT_R8_VALUE,
        SafeArrayElementKind::Currency => VT_CY_VALUE,
        SafeArrayElementKind::Date => VT_DATE_VALUE,
        SafeArrayElementKind::Bool => VT_BOOL_VALUE,
        SafeArrayElementKind::BStr => VT_BSTR_VALUE,
        SafeArrayElementKind::Dispatch => VT_DISPATCH_VALUE,
        SafeArrayElementKind::Unknown => VT_UNKNOWN_VALUE,
        SafeArrayElementKind::Decimal => VT_DECIMAL_VALUE,
        SafeArrayElementKind::Error => VT_ERROR_VALUE,
    }
}

impl SafeArray {
    pub fn supports_intrinsic_element_vartype(element_vt: u16) -> bool {
        SafeArrayElementKind::from_vartype(element_vt).is_some()
    }

    fn supports_zeroed_scalar_payload(kind: SafeArrayElementKind) -> bool {
        !kind.owns_resources()
    }

    /// A descriptor of `bounds` with a `payload` (when the array has elements), else with null
    /// `pvData`. Zeroed elements are valid for every element type
    /// (Empty, a null BSTR, Nothing, a default record), so the returned array may be dropped
    /// at any point while its elements are filled in.
    fn allocate(
        bounds: &[SafeArrayBound],
        element: ElementType,
        payload: Payload,
    ) -> Result<Self, String> {
        let c_dims = u16::try_from(bounds.len()).map_err(|_| {
            format!(
                "SAFEARRAY rank {} exceeds the {MAX_SAFEARRAY_RANK}-dimension limit",
                bounds.len()
            )
        })?;
        if c_dims == 0 {
            return Err("SAFEARRAY must have at least one dimension".to_string());
        }
        let len = bounds_total_len(bounds)?;
        let cb_elements = u32::try_from(element.element_size())
            .map_err(|_| "SAFEARRAY cbElements exceeds u32 capacity".to_string())?;
        len.checked_mul(element.element_size())
            .ok_or_else(|| "SAFEARRAY payload layout overflow".to_string())?;
        let (f_features, vt) = match &element {
            ElementType::Intrinsic(kind) => (kind.feature_flags(), Some(kind_vartype(*kind))),
            ElementType::Record(_) => (0, None),
        };
        crate::vba_record::owning_boundary("safearray-header-adoption")?;
        let header = sys::alloc_descriptor(c_dims, vt)
            .and_then(NonNull::new)
            .ok_or_else(|| "failed to allocate SAFEARRAY header".to_string())?;
        crate::live_counters::safearray_allocated();
        // SAFETY: `header` is a fresh descriptor with `c_dims` bounds and its hidden bytes;
        // every write below stays inside it.
        unsafe {
            let raw = header.as_ptr();
            hidden_bytes(raw)
                .copy_from_nonoverlapping(hidden_prefix(&element).as_ptr(), HIDDEN_SIZE);
            (*raw).f_features = f_features;
            (*raw).cb_elements = cb_elements;
            (*raw).c_locks = 0;
            (*raw).pv_data = core::ptr::null_mut();
            // `rgsabound` lists the last dimension first, as oleaut32 and VBA store it.
            let dst = core::ptr::addr_of_mut!((*raw).rgsabound).cast::<SafeArrayBound>();
            for (slot, bound) in bounds.iter().rev().enumerate() {
                dst.add(slot).write(*bound);
            }
        }
        let array = Self {
            header,
            record: match element {
                ElementType::Record(layout) => Some(layout),
                ElementType::Intrinsic(_) => None,
            },
        };
        if payload != Payload::None && len != 0 {
            crate::vba_record::owning_boundary(if array.record.is_some() {
                "safearray-record-payload-allocation"
            } else {
                "safearray-intrinsic-payload-allocation"
            })?;
            // SAFETY: the descriptor is live, its bounds and cbElements are set, pvData null.
            if !unsafe { sys::alloc_data(header.as_ptr(), payload == Payload::Zeroed) } {
                return Err("failed to allocate SAFEARRAY payload".to_string());
            }
            #[cfg(test)]
            note_payload_allocation();
        }
        Ok(array)
    }

    /// The address of element `flat` (storage order), or `None` past the end or without a
    /// payload.
    pub fn element_address(&self, flat: usize) -> Option<*mut u8> {
        let data = self.data();
        if data.is_null() || flat >= self.len() {
            return None;
        }
        // SAFETY: `flat < len`, so the offset lies inside the `len * cbElements` payload.
        Some(unsafe { data.add(flat * element_size_of(self)) })
    }

    /// The text of element `flat` (storage order) where it is: of a String array, or a String in
    /// a Variant array.
    pub fn element_text(&self, flat: usize) -> Option<&[u16]> {
        let element = self.element_address(flat)?;
        // SAFETY: the address is of a live element of the type the descriptor names, which this
        // array owns and nothing changes while `self` is borrowed.
        unsafe {
            match self.element_vartype() {
                VT_BSTR_VALUE => Some(crate::bstr::raw_bstr_payload_units(
                    *element.cast::<*mut u16>(),
                )),
                VT_VARIANT_VALUE => (*element.cast::<Variant>()).borrowed_string_units(),
                _ => None,
            }
        }
    }

    /// The texts of the elements in storage order with `between` between them, or `None` when
    /// one is not a text.
    pub fn joined_text(&self, between: &[u16]) -> Option<Result<BStr, String>> {
        let count = self.len();
        if count == 0 {
            return Some(BStr::joined(0, between, |_| &[]));
        }
        let data = self.data();
        if data.is_null() {
            return None;
        }
        // SAFETY: an array with elements has storage for `count` of the type its descriptor
        // names, and nothing changes them while `self` is borrowed.
        unsafe {
            match self.element_vartype() {
                VT_BSTR_VALUE => {
                    let text = |index: usize| {
                        let slot = data.add(index * crate::abi::POINTER_SLOT_SIZE);
                        *slot.cast::<*mut u16>()
                    };
                    Some(BStr::joined(count, between, |index| {
                        crate::bstr::raw_bstr_payload_units(text(index))
                    }))
                }
                VT_VARIANT_VALUE => {
                    let cells = core::slice::from_raw_parts(data.cast::<Variant>(), count);
                    let texts = cells
                        .iter()
                        .all(|cell| cell.raw_vt() == VarType::String as u16);
                    texts.then(|| {
                        BStr::joined(count, between, |index| {
                            cells[index].borrowed_string_units().unwrap_or_default()
                        })
                    })
                }
                _ => None,
            }
        }
    }

    /// Whether a reference into the storage is out ([`lock_raw`]).
    fn is_locked(&self) -> bool {
        // SAFETY: `self.header` is this value's live descriptor.
        unsafe { is_locked_raw(self.header.as_ptr().cast()) }
    }

    fn data(&self) -> *mut u8 {
        // SAFETY: `self.header` is this value's live descriptor.
        unsafe { (*self.header.as_ptr()).pv_data.cast::<u8>() }
    }

    fn from_bounds_and_variants(
        bounds: Vec<SafeArrayBound>,
        element_vt: u16,
        values: Option<Vec<Variant>>,
    ) -> Result<Self, String> {
        let kind = SafeArrayElementKind::from_vartype(element_vt).ok_or_else(|| {
            format!("unsupported intrinsic SAFEARRAY element vartype 0x{element_vt:04X}")
        })?;
        let expected_len = bounds_total_len(&bounds)?;
        if let Some(values) = &values
            && values.len() != expected_len
        {
            return Err(format!(
                "SAFEARRAY payload length {} does not match shape length {}",
                values.len(),
                expected_len
            ));
        }
        let array = Self::allocate(
            &bounds,
            ElementType::Intrinsic(kind),
            if values.is_some() {
                Payload::Zeroed
            } else {
                Payload::None
            },
        )?;
        if let Some(values) = values {
            let data = array.data();
            for (index, value) in values.into_iter().enumerate() {
                crate::vba_record::owning_boundary("safearray-intrinsic-element-clone")?;
                if kind == SafeArrayElementKind::Variant {
                    // SAFETY: as below; the slot takes the value over.
                    unsafe { data.cast::<Variant>().add(index).write(value) };
                    continue;
                }
                // SAFETY: the payload has `values.len()` zeroed slots of `kind`; each index is
                // written once over its zeroed (resource-free) state.
                unsafe { encode_element_variant(kind, data, index, &value)? };
            }
        }
        Ok(array)
    }

    pub fn from_vba_records_nd(
        bounds: Vec<SafeArrayBound>,
        layout: Arc<VbaRecordLayout>,
        values: Vec<VbaRecord>,
    ) -> Result<Self, String> {
        let expected_len = bounds_total_len(&bounds)?;
        if values.len() != expected_len {
            return Err(format!(
                "SAFEARRAY payload length {} does not match shape length {}",
                values.len(),
                expected_len
            ));
        }
        let array = Self::allocate(
            &bounds,
            ElementType::Record(Arc::clone(&layout)),
            Payload::Zeroed,
        )?;
        let data = array.data();
        for (index, value) in values.iter().enumerate() {
            if !value.layout().matches_nominal(layout.as_ref()) {
                return Err("SAFEARRAY record element layout mismatch".to_string());
            }
            crate::vba_record::owning_boundary("safearray-record-element-clone")?;
            // SAFETY: the zeroed `index`-th same-layout record slot owns nothing yet;
            // `clone_into_raw` leaves it untouched on failure.
            unsafe { value.clone_into_raw(data.add(record_payload_offset(&layout, index)))? };
        }
        Ok(array)
    }

    /// A UDT array of default records (zeroed memory is VBA's default record).
    pub fn from_default_records_nd(
        bounds: Vec<SafeArrayBound>,
        layout: Arc<VbaRecordLayout>,
    ) -> Result<Self, String> {
        Self::allocate(&bounds, ElementType::Record(layout), Payload::Zeroed)
    }

    pub fn vector(len: usize) -> Self {
        Self::from_bounds_and_variants(
            default_bounds_for_len(len).expect("vector bounds should fit SAFEARRAY capacity"),
            VT_VARIANT_VALUE,
            None,
        )
        .expect("shape-only SAFEARRAY allocation should succeed")
    }

    pub fn from_shape(bounds: Vec<SafeArrayBound>) -> Result<Self, String> {
        Self::from_bounds_and_variants(bounds, VT_VARIANT_VALUE, None)
    }

    pub fn from_shape_typed(bounds: Vec<SafeArrayBound>, element_vt: u16) -> Result<Self, String> {
        Self::from_bounds_and_variants(bounds, element_vt, None)
    }

    /// Allocate an intrinsic SAFEARRAY with every element initialized to its zero value.
    pub fn from_zeroed_intrinsic_nd(
        bounds: &[SafeArrayBound],
        element_vt: u16,
    ) -> Result<Self, String> {
        let kind = SafeArrayElementKind::from_vartype(element_vt).ok_or_else(|| {
            format!("unsupported intrinsic SAFEARRAY element vartype 0x{element_vt:04X}")
        })?;
        Self::allocate(bounds, ElementType::Intrinsic(kind), Payload::Zeroed)
    }

    pub fn from_zeroed_typed_scalars_nd(
        bounds: Vec<SafeArrayBound>,
        element_vt: u16,
    ) -> Result<Self, String> {
        let kind = SafeArrayElementKind::from_vartype(element_vt).ok_or_else(|| {
            format!("unsupported intrinsic SAFEARRAY element vartype 0x{element_vt:04X}")
        })?;
        if !Self::supports_zeroed_scalar_payload(kind) {
            return Err(format!(
                "SAFEARRAY element vartype 0x{element_vt:04X} cannot be defaulted by zeroed scalar payload"
            ));
        }
        Self::allocate(&bounds, ElementType::Intrinsic(kind), Payload::Zeroed)
    }

    /// A one-dimensional array of zeroes of a number type.
    pub fn zeroed_vector(bound: SafeArrayBound, element_vt: u16) -> Result<Self, String> {
        let kind = SafeArrayElementKind::from_vartype(element_vt)
            .filter(|kind| Self::supports_zeroed_scalar_payload(*kind))
            .ok_or_else(|| "the elements are not numbers".to_string())?;
        Self::allocate(&[bound], ElementType::Intrinsic(kind), Payload::Zeroed)
    }

    pub fn from_variants(values: Vec<Variant>) -> Self {
        let len = values.len();
        Self::from_bounds_and_variants(
            default_bounds_for_len(len).expect("value bounds should fit SAFEARRAY capacity"),
            VT_VARIANT_VALUE,
            Some(values),
        )
        .expect("SAFEARRAY payload allocation should succeed for supported canonical variants")
    }

    /// The array `Array(...)` (or a `ParamArray`) builds: a one-dimensional Variant array
    /// based at `lower`. An empty one has vt 0 at `psa-4`, as Excel's has (the Variant
    /// features stay, so its elements are still Variants).
    pub fn array_literal(lower: i32, values: Vec<Variant>) -> Result<Self, String> {
        let mut values = values.into_iter();
        let count = values.len();
        Self::array_literal_of(lower, count, || values.next())?
            .ok_or_else(|| "array literal ended early".to_string())
    }

    /// [`Self::array_literal`] with the elements made one by one in their places; `None` when
    /// `next` gives none for one of them.
    pub fn array_literal_of(
        lower: i32,
        elements: usize,
        mut next: impl FnMut() -> Option<Variant>,
    ) -> Result<Option<Self>, String> {
        let count = u32::try_from(elements).map_err(|_| "array literal too long")?;
        let kind = ElementType::Intrinsic(SafeArrayElementKind::Variant);
        let array = Self::allocate(&[SafeArrayBound { count, lower }], kind, Payload::Zeroed)?;
        let data = array.data().cast::<Variant>();
        for index in 0..elements {
            crate::vba_record::owning_boundary("safearray-intrinsic-element-clone")?;
            let Some(value) = next() else {
                return Ok(None);
            };
            // SAFETY: the payload has `elements` zeroed slots, which own nothing.
            unsafe { data.add(index).write(value) };
        }
        if elements == 0 {
            // SAFETY: a live descriptor this handle owns; its last four hidden bytes are the vt.
            unsafe {
                hidden_bytes(array.header.as_ptr())
                    .add(HIDDEN_SIZE - 4)
                    .cast::<u32>()
                    .write_unaligned(0);
            }
        }
        Ok(Some(array))
    }

    pub fn from_variants_nd(bounds: Vec<SafeArrayBound>, values: Vec<Variant>) -> Self {
        Self::from_bounds_and_variants(bounds, VT_VARIANT_VALUE, Some(values)).expect(
            "SAFEARRAY nd payload allocation should succeed for supported canonical variants",
        )
    }

    pub fn from_typed_variants(element_vt: u16, values: Vec<Variant>) -> Result<Self, String> {
        let len = values.len();
        Self::from_bounds_and_variants(default_bounds_for_len(len)?, element_vt, Some(values))
    }

    pub fn from_typed_variants_nd(
        bounds: Vec<SafeArrayBound>,
        element_vt: u16,
        values: Vec<Variant>,
    ) -> Result<Self, String> {
        Self::from_bounds_and_variants(bounds, element_vt, Some(values))
    }

    pub fn from_shape_and_variants(
        bounds: Vec<SafeArrayBound>,
        values: Vec<Variant>,
    ) -> Result<Self, String> {
        Self::from_bounds_and_variants(bounds, VT_VARIANT_VALUE, Some(values))
    }

    pub fn dimensions(&self) -> u16 {
        // SAFETY: `self.header` is this value's live descriptor.
        unsafe { (*self.header.as_ptr()).c_dims }
    }

    /// The element `VARTYPE`: `VT_RECORD` for a VBA UDT array, else as the descriptor gives it.
    pub fn element_vartype(&self) -> u16 {
        if self.record.is_some() {
            return VT_RECORD_VALUE;
        }
        // SAFETY: `self.header` is this value's live descriptor.
        unsafe { descriptor_vartype(self.header.as_ptr()) }.unwrap_or(0)
    }

    pub fn feature_flags(&self) -> u16 {
        // SAFETY: `self.header` is this value's live descriptor.
        unsafe { (*self.header.as_ptr()).f_features }
    }

    /// Whether this is a fixed-size array (`Dim a(1 To 3)`, `FADF_FIXEDSIZE`), whose `Erase`
    /// resets elements rather than freeing the storage. The bit lives in the descriptor's
    /// `fFeatures`, so it travels with [`Clone`] and across the COM boundary.
    pub fn is_fixed_size(&self) -> bool {
        self.feature_flags() & FADF_FIXEDSIZE_VALUE != 0
    }

    /// Mark the array fixed-size or dynamic in place: VBA sets `FADF_STATIC` and
    /// `FADF_FIXEDSIZE` together on a fixed-size array and neither on a dynamic one.
    pub fn set_fixed_size(&mut self, fixed: bool) {
        // SAFETY: `&mut self` gives exclusive access to this value's live descriptor.
        unsafe {
            let header = self.header.as_ptr();
            if fixed {
                (*header).f_features |= FADF_FIXED_ARRAY;
            } else {
                (*header).f_features &= !FADF_FIXED_ARRAY;
            }
        }
    }

    /// Consume `self`, marking it fixed-size or dynamic — a builder-style convenience over
    /// [`Self::set_fixed_size`].
    #[must_use]
    pub fn with_fixed_size(mut self, fixed: bool) -> Self {
        self.set_fixed_size(fixed);
        self
    }

    /// The 16-byte interface IID stored at `psa - 16` when `FADF_HAVEIID` is set
    /// (`SafeArrayGetIID`).
    pub fn iid(&self) -> Option<[u8; 16]> {
        if self.feature_flags() & FADF_HAVEIID_VALUE == 0 {
            return None;
        }
        let mut out = [0u8; HIDDEN_SIZE];
        // SAFETY: `self.header` is a live descriptor with its 16 hidden prefix bytes.
        unsafe {
            core::ptr::copy_nonoverlapping(
                hidden_bytes(self.header.as_ptr()),
                out.as_mut_ptr(),
                HIDDEN_SIZE,
            );
        }
        Some(out)
    }

    /// Write the 16-byte interface IID at `psa - 16` when `FADF_HAVEIID` is set
    /// (`SafeArraySetIID`).
    pub fn set_iid(&mut self, iid: [u8; 16]) {
        if self.feature_flags() & FADF_HAVEIID_VALUE == 0 {
            return;
        }
        // SAFETY: `&mut self` gives exclusive access to this live descriptor and its
        // 16 hidden prefix bytes.
        unsafe {
            hidden_bytes(self.header.as_ptr()).copy_from_nonoverlapping(iid.as_ptr(), HIDDEN_SIZE);
        }
    }

    /// Consume `self`, writing its `FADF_HAVEIID` interface IID.
    #[must_use]
    pub fn with_iid(mut self, iid: [u8; 16]) -> Self {
        self.set_iid(iid);
        self
    }

    fn element_kind(&self) -> Option<SafeArrayElementKind> {
        if self.record.is_some() {
            return None;
        }
        SafeArrayElementKind::from_vartype(self.element_vartype())
    }

    fn intrinsic_kind(&self) -> Result<SafeArrayElementKind, String> {
        self.element_kind().ok_or_else(|| {
            format!(
                "unsupported SAFEARRAY element type (fFeatures 0x{:04X}, vt 0x{:04X})",
                self.feature_flags(),
                self.element_vartype()
            )
        })
    }

    /// The record layout of a VBA UDT array.
    pub fn vba_record_layout(&self) -> Option<Arc<VbaRecordLayout>> {
        self.record.clone()
    }

    /// Bounds in declared order (dimension 1 first); `rgsabound` stores them reversed.
    pub(crate) fn raw_bounds(&self) -> Vec<SafeArrayBound> {
        // SAFETY: `self.header` is this value's live descriptor.
        let mut bounds = unsafe { raw_bounds_slice(self.header.as_ptr()) }.to_vec();
        bounds.reverse();
        bounds
    }

    pub fn len(&self) -> usize {
        // SAFETY: `self.header` is this value's live descriptor.
        bounds_total_len(unsafe { raw_bounds_slice(self.header.as_ptr()) }).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn effective_len(&self) -> usize {
        self.len()
    }

    pub fn bounds(&self) -> Option<Vec<SafeArrayBound>> {
        let bounds = self.raw_bounds();
        if bounds.is_empty() {
            return None;
        }
        Some(bounds)
    }

    fn bounds_for_shape(&self) -> Vec<SafeArrayBound> {
        self.bounds()
            .unwrap_or_else(|| default_bounds_for_len(self.len()).unwrap_or_default())
    }

    pub fn variant_elements(&self) -> Option<Vec<Variant>> {
        self.try_variant_elements()
            .expect("SAFEARRAY payload should decode into canonical Variants")
    }

    /// VBA `For Each` walks the elements in storage order (first dimension fastest).
    pub fn enumeration_elements(&self) -> Option<Vec<Variant>> {
        self.variant_elements()
    }

    pub fn try_variant_elements(&self) -> Result<Option<Vec<Variant>>, String> {
        let data = self.data();
        if data.is_null() {
            return Ok(None);
        }
        let len = self.len();
        let mut values = Vec::with_capacity(len);
        for index in 0..len {
            values.push(self.element_at(data, index)?);
        }
        Ok(Some(values))
    }

    /// Element `index` of the non-null payload `data`, cloned out as a Variant.
    fn element_at(&self, data: *mut u8, index: usize) -> Result<Variant, String> {
        if let Some(layout) = &self.record {
            // SAFETY: `data` is the record payload of `self.len()` records strided by
            // `layout.size()`, and callers pass `index < self.len()`.
            let ptr = unsafe { data.add(record_payload_offset(layout, index)) };
            // SAFETY: `ptr` references the live `index`-th record; `clone_from_raw` copies it.
            return Ok(Variant::from_vba_record(unsafe {
                VbaRecord::clone_from_raw(ptr, Arc::clone(layout))
            }?));
        }
        // SAFETY: `data` is the payload of `self.len()` elements of this kind, and callers
        // pass `index < self.len()`.
        unsafe { decode_element_variant(self.intrinsic_kind()?, data, index) }
    }

    pub fn variant_element(&self, index: usize) -> Result<Variant, String> {
        let len = self.len();
        if index >= len {
            return Err(format!(
                "SAFEARRAY index {index} out of range for length {len}"
            ));
        }
        let data = self.data();
        if data.is_null() {
            return Err("SAFEARRAY has no materialized element payload".to_string());
        }
        self.element_at(data, index)
    }

    pub fn replace_variant_elements(&self, values: Vec<Variant>) -> Result<Self, String> {
        let bounds = self.bounds_for_shape();
        let mut array = if let Some(layout) = &self.record {
            let records = values
                .iter()
                .map(|value| {
                    value
                        .vba_record_ref()
                        .ok_or_else(|| "expected VBA record SAFEARRAY element".to_string())
                        .and_then(VbaRecord::try_clone)
                })
                .collect::<Result<Vec<_>, _>>()?;
            Self::from_vba_records_nd(bounds, Arc::clone(layout), records)?
        } else {
            Self::from_bounds_and_variants(bounds, self.element_vartype(), Some(values))?
        };
        array.copy_descriptor_traits_from(self);
        Ok(array)
    }

    /// Give `self` the fixed-size bits and hidden bytes (the IID, or the vt) of `source`: a
    /// copy keeps them, as `SafeArrayCopy` does (an empty `Array()`'s vt 0 among them).
    fn copy_descriptor_traits_from(&mut self, source: &Self) {
        self.set_fixed_size(source.is_fixed_size());
        let hidden = FADF_HAVEIID_VALUE | FADF_HAVEVARTYPE_VALUE;
        if source.feature_flags() & hidden != 0
            && source.feature_flags() & hidden == self.feature_flags() & hidden
        {
            // SAFETY: both descriptors are live and have their hidden bytes.
            unsafe {
                hidden_bytes(self.header.as_ptr())
                    .copy_from_nonoverlapping(hidden_bytes(source.header.as_ptr()), HIDDEN_SIZE);
            }
        }
    }

    pub fn set_variant_element(&mut self, index: usize, value: &Variant) -> Result<(), String> {
        let len = self.len();
        if index >= len {
            return Err(format!(
                "SAFEARRAY index {index} out of range for length {len}"
            ));
        }
        let data = self.data();
        if data.is_null() {
            return Err("SAFEARRAY has no materialized element payload".to_string());
        }
        if let Some(layout) = &self.record {
            let Some(source) = value.vba_record_ref() else {
                return Err(format!(
                    "expected VBA record SAFEARRAY element, got {:?}",
                    value.vtype()
                ));
            };
            if !source.layout().matches_nominal(layout.as_ref()) {
                return Err("VBA record SAFEARRAY element layout mismatch".to_string());
            }
            let mut replacement = source.try_clone()?;
            // SAFETY: `index < self.len()` (checked above) and `data` is the record payload
            // strided by `layout.size()`, so this offset is the in-bounds slot.
            let ptr = unsafe { data.add(record_payload_offset(layout, index)) };
            // SAFETY: replacement is a complete same-layout owner and `ptr` is the live
            // `index`-th record. The byte swap cannot fail; replacement then drops the prior
            // element after the array already owns the new payload.
            unsafe { replacement.swap_with_raw(ptr) };
            return Ok(());
        }
        // SAFETY: `data` is the non-null payload of `self.len()` elements of this kind, and
        // `index < self.len()`, so the slot is writable.
        unsafe { replace_element_variant(self.intrinsic_kind()?, data, index, value) }
    }

    pub fn i32_element(&self, index: usize) -> Result<Option<i32>, String> {
        let Some(kind @ (SafeArrayElementKind::I4 | SafeArrayElementKind::Int)) =
            self.element_kind()
        else {
            return Ok(None);
        };
        let len = self.len();
        if index >= len {
            return Err(format!(
                "SAFEARRAY index {index} out of range for length {len}"
            ));
        }
        let data = self.data();
        if data.is_null() {
            return Err("SAFEARRAY has no materialized element payload".to_string());
        }
        // SAFETY: kind/len checks above prove this is an in-bounds, aligned i32 slot.
        Ok(Some(unsafe {
            *data.add(payload_offset(kind, index)).cast::<i32>()
        }))
    }

    pub fn set_i32_element(&mut self, index: usize, value: i32) -> Result<bool, String> {
        let Some(kind @ (SafeArrayElementKind::I4 | SafeArrayElementKind::Int)) =
            self.element_kind()
        else {
            return Ok(false);
        };
        let len = self.len();
        if index >= len {
            return Err(format!(
                "SAFEARRAY index {index} out of range for length {len}"
            ));
        }
        let data = self.data();
        if data.is_null() {
            return Err("SAFEARRAY has no materialized element payload".to_string());
        }
        // SAFETY: kind/len checks above and exclusive `&mut self` make this a unique, aligned
        // live i32 slot.
        unsafe { *data.add(payload_offset(kind, index)).cast::<i32>() = value };
        Ok(true)
    }

    /// Exchanges this array's bounds and storage with `other`'s, keeping both descriptors where
    /// they are: how `ReDim` and `ReDim Preserve` keep an array's descriptor (VBA's
    /// `SafeArrayRedim`; Excel: `ArrPtr` slot and `SAFEARRAY*` unchanged, `pvData` new). `false`,
    /// with nothing changed, unless both have the same rank and element layout and neither is
    /// locked.
    pub fn swap_storage(&mut self, other: &mut SafeArray) -> bool {
        let same_record = match (&self.record, &other.record) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.matches_nominal(b),
            _ => false,
        };
        if !same_record
            || self.dimensions() != other.dimensions()
            || self.element_vartype() != other.element_vartype()
            || self.iid() != other.iid()
            || element_size_of(self) != element_size_of(other)
            || self.is_locked()
            || other.is_locked()
        {
            return false;
        }
        let (a, b) = (self.header.as_ptr(), other.header.as_ptr());
        let dimensions = usize::from(self.dimensions());
        // SAFETY: `&mut` access to both owned descriptors, which are distinct allocations with
        // `dimensions` bounds each; swapping `pvData` and the bounds moves each payload, with the
        // bounds that size it, to the other owner.
        unsafe {
            core::ptr::swap(
                core::ptr::addr_of_mut!((*a).pv_data),
                core::ptr::addr_of_mut!((*b).pv_data),
            );
            core::ptr::swap_nonoverlapping(
                core::ptr::addr_of_mut!((*a).rgsabound).cast::<SafeArrayBound>(),
                core::ptr::addr_of_mut!((*b).rgsabound).cast::<SafeArrayBound>(),
                dimensions,
            );
        }
        true
    }

    /// `ReDim Preserve` in place: give the last dimension another upper bound, keeping the
    /// descriptor and moving (not copying) the elements that stay. New elements are zero, or ""
    /// in a String array. `false`, with nothing changed, unless `bounds` differ from the
    /// array's own in that bound alone, or when it holds VBA UDTs, is fixed-size, locked or not
    /// allocated, or memory for the new storage cannot be had.
    ///
    /// The storage starts with the elements of the smallest last subscript, so those that stay
    /// are a prefix of both the old and the new one.
    pub fn resize_last_dimension(&mut self, bounds: &[SafeArrayBound]) -> bool {
        let Some(old_bounds) = self.bounds() else {
            return false;
        };
        let (Some((last, rest)), Some((old_last, old_rest))) =
            (bounds.split_last(), old_bounds.split_last())
        else {
            return false;
        };
        if rest != old_rest
            || last.lower != old_last.lower
            || self.record.is_some()
            || self.is_fixed_size()
            || self.is_locked()
            || self.data().is_null()
        {
            return false;
        }
        let (Ok(old_len), Ok(len)) = (bounds_total_len(&old_bounds), bounds_total_len(bounds))
        else {
            return false;
        };
        let Some(kind) = SafeArrayElementKind::from_vartype(self.element_vartype()) else {
            return false;
        };
        let Ok(mut other) = Self::allocate(bounds, ElementType::Intrinsic(kind), Payload::Zeroed)
        else {
            return false;
        };
        if let Some(iid) = self.iid() {
            other.set_iid(iid);
        }
        if kind == SafeArrayElementKind::BStr {
            for index in old_len..len {
                let Ok(empty) = BStr::from_utf16_units(&[]) else {
                    return false;
                };
                // SAFETY: `other` has `len` BSTR elements, all null so far.
                unsafe {
                    let data = (*other.header.as_ptr()).pv_data.cast::<u8>();
                    let element = data.add(index * crate::abi::POINTER_SLOT_SIZE);
                    element.cast::<*mut u16>().write(empty.into_raw_bstr());
                }
            }
        }
        if !self.swap_storage(&mut other) {
            return false;
        }
        let kept = old_len.min(len) * element_size_of(self);
        if kept != 0 {
            // SAFETY: both storages are live, distinct and hold at least `kept` bytes. The
            // elements move: zeroed ones (Empty, a null BSTR, Nothing) own nothing, so `other`
            // drops only the elements the new bounds leave out.
            unsafe {
                let to = (*self.header.as_ptr()).pv_data.cast::<u8>();
                let from = (*other.header.as_ptr()).pv_data.cast::<u8>();
                to.copy_from_nonoverlapping(from, kept);
                from.write_bytes(0, kept);
            }
        }
        true
    }

    pub fn raw_safearray_ptr(&self) -> *mut core::ffi::c_void {
        self.header.as_ptr().cast()
    }

    /// Transfer the descriptor to an owner that will release it with
    /// [`Self::from_raw_safearray_owned`] (passing the same record layout) on the owning
    /// thread. A UDT array's layout is not in the descriptor; the owner keeps it.
    pub fn into_raw_safearray_ptr(self) -> *mut core::ffi::c_void {
        let owner = core::mem::ManuallyDrop::new(self);
        // SAFETY: `owner` is never dropped, so moving its layout out once is sound.
        drop(unsafe { core::ptr::read(&owner.record) });
        owner.header.as_ptr().cast()
    }

    pub fn clone_raw_safearray_ptr(&self) -> *mut core::ffi::c_void {
        self.clone().into_raw_safearray_ptr()
    }

    /// A non-owning view of a raw descriptor (with the record layout its owner keeps).
    ///
    /// # Safety
    /// `raw` must remain a live descriptor for the complete returned view lifetime, with
    /// shared or exclusive access appropriate to its use, and `record` must be its elements'
    /// layout when it is a VBA UDT array.
    pub unsafe fn borrow_raw(
        raw: *mut core::ffi::c_void,
        record: Option<Arc<VbaRecordLayout>>,
    ) -> Option<BorrowedSafeArray> {
        let header = NonNull::new(raw.cast::<RawSafeArray>())?;
        Some(BorrowedSafeArray(core::mem::ManuallyDrop::new(Self {
            header,
            record,
        })))
    }

    /// # Safety
    /// As [`Self::borrow_raw`].
    unsafe fn borrow_raw_result(
        raw: *mut core::ffi::c_void,
        record: Option<Arc<VbaRecordLayout>>,
    ) -> Result<BorrowedSafeArray, String> {
        // SAFETY: forwarded from the caller.
        unsafe { Self::borrow_raw(raw, record) }
            .ok_or_else(|| "SAFEARRAY raw pointer is null".to_string())
    }

    /// Takes ownership of a raw SAFEARRAY descriptor: one this runtime handed out with
    /// [`Self::into_raw_safearray_ptr`], or one oleaut32 allocated (a callee's
    /// `SafeArrayCreate`, which Automation lets the caller own).
    ///
    /// # Safety
    /// `raw` must be null or a live descriptor the caller owns, and `record` its elements'
    /// layout when it is a VBA UDT array. Returns `None` (leaving `raw` alone) for null or for
    /// an element type this runtime cannot hold.
    pub unsafe fn from_raw_safearray_owned(
        raw: *mut core::ffi::c_void,
        record: Option<Arc<VbaRecordLayout>>,
    ) -> Option<Self> {
        let header = NonNull::new(raw.cast::<RawSafeArray>())?;
        let array = Self { header, record };
        if array.record.is_none() && array.element_kind().is_none() {
            let _ = core::mem::ManuallyDrop::new(array);
            return None;
        }
        Some(array)
    }

    /// Clones a raw SAFEARRAY descriptor.
    ///
    /// # Safety
    /// `raw` must be null or a live descriptor (with `record` its UDT layout, if any). The
    /// clone receives independent descriptor/payload storage; ownership of `raw` is unchanged.
    pub unsafe fn clone_from_raw_safearray(
        raw: *mut core::ffi::c_void,
        record: Option<Arc<VbaRecordLayout>>,
    ) -> Option<Self> {
        // SAFETY: forwards this public helper's raw descriptor contract.
        unsafe { Self::try_clone_from_raw_safearray(raw, record) }
            .expect("cloning a live canonical SAFEARRAY should succeed")
    }

    /// # Safety
    /// As [`Self::clone_from_raw_safearray`].
    pub unsafe fn try_clone_from_raw_safearray(
        raw: *mut core::ffi::c_void,
        record: Option<Arc<VbaRecordLayout>>,
    ) -> Result<Option<Self>, String> {
        // SAFETY: forwards this function's raw descriptor contract; the view cannot claim
        // source ownership during error or unwind.
        let Some(borrowed) = (unsafe { Self::borrow_raw(raw, record) }) else {
            return Ok(None);
        };
        crate::vba_record::owning_boundary("borrowed-safearray-clone")?;
        Ok(Some(borrowed.try_clone()?))
    }

    /// Mutates one element of a raw SAFEARRAY descriptor.
    ///
    /// # Safety
    /// `raw` must point at a live descriptor (with `record` its UDT layout, if any), and the
    /// caller must have exclusive access to it for the duration of this call.
    pub unsafe fn set_raw_safearray_variant_element(
        raw: *mut core::ffi::c_void,
        record: Option<Arc<VbaRecordLayout>>,
        index: usize,
        value: &Variant,
    ) -> Result<(), String> {
        // SAFETY: forwards this function's raw descriptor contract.
        let mut borrowed = unsafe { Self::borrow_raw_result(raw, record) }?;
        crate::vba_record::owning_boundary("borrowed-safearray-variant-set")?;
        borrowed.set_variant_element(index, value)
    }

    /// Reads one element of a raw SAFEARRAY descriptor **without cloning the array** — O(1)
    /// in array length, the read primitive that keeps `arr(i)` constant-time.
    ///
    /// # Safety
    /// `raw` must point at a live descriptor (with `record` its UDT layout, if any), and the
    /// caller must have shared access to it for the duration of this call.
    pub unsafe fn raw_safearray_variant_element(
        raw: *mut core::ffi::c_void,
        record: Option<Arc<VbaRecordLayout>>,
        index: usize,
    ) -> Result<Variant, String> {
        // SAFETY: forwards this function's raw descriptor contract.
        let borrowed = unsafe { Self::borrow_raw_result(raw, record) }?;
        crate::vba_record::owning_boundary("borrowed-safearray-variant-read")?;
        borrowed.variant_element(index)
    }

    /// Reads an I4/Int element from a raw SAFEARRAY descriptor.
    ///
    /// # Safety
    /// `raw` must point at a live descriptor, and the caller must have shared access to it for
    /// the duration of this call. Ownership of the descriptor remains with the caller.
    pub unsafe fn raw_safearray_i32_element(
        raw: *mut core::ffi::c_void,
        index: usize,
    ) -> Result<Option<i32>, String> {
        // SAFETY: forwards this function's raw descriptor contract.
        let borrowed = unsafe { Self::borrow_raw_result(raw, None) }?;
        crate::vba_record::owning_boundary("borrowed-safearray-i32-read")?;
        borrowed.i32_element(index)
    }

    /// Mutates an I4/Int element of a raw SAFEARRAY descriptor.
    ///
    /// # Safety
    /// `raw` must point at a live descriptor, and the caller must have exclusive access to it
    /// for the duration of this call. Ownership of the descriptor remains with the caller.
    pub unsafe fn set_raw_safearray_i32_element(
        raw: *mut core::ffi::c_void,
        index: usize,
        value: i32,
    ) -> Result<bool, String> {
        // SAFETY: forwards this function's raw descriptor contract.
        let mut borrowed = unsafe { Self::borrow_raw_result(raw, None) }?;
        crate::vba_record::owning_boundary("borrowed-safearray-i32-set")?;
        borrowed.set_i32_element(index, value)
    }

    /// Reads the bounds and element count of a raw SAFEARRAY descriptor **without cloning the
    /// element payload** — O(rank).
    ///
    /// # Safety
    /// `raw` must be null or point at a live descriptor, with shared access for this call.
    pub unsafe fn raw_safearray_bounds_len(
        raw: *mut core::ffi::c_void,
    ) -> Option<(Vec<SafeArrayBound>, usize)> {
        // SAFETY: forwarded from the caller.
        let borrowed = unsafe { Self::borrow_raw(raw, None) }?;
        crate::vba_record::owning_boundary("borrowed-safearray-bounds").ok()?;
        let bounds = borrowed.raw_bounds();
        let len = bounds_total_len(&bounds).ok()?;
        if bounds.is_empty() {
            None
        } else {
            Some((bounds, len))
        }
    }

    /// Reads one element of a 1D raw SAFEARRAY descriptor without allocating a bounds `Vec`.
    /// Returns `None` if `raw` is null or not 1-dimensional (caller falls back to general path).
    ///
    /// # Safety
    /// `raw` must be null or a live descriptor with shared access, and `record_layout` must be
    /// null or point to its live `VbaRecordLayout` (held by an `Arc`).
    pub unsafe fn raw_safearray_1d_read(
        raw: *mut core::ffi::c_void,
        record_layout: *const VbaRecordLayout,
        subscript: i32,
    ) -> Option<Result<Variant, (i32, String)>> {
        if raw.is_null() {
            return None;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: `raw` is non-null and live per caller contract.
        let c_dims = unsafe { (*header).c_dims };
        if c_dims != 1 {
            return None;
        }
        // SAFETY: `c_dims == 1`, so `rgsabound[0]` holds the sole dimension's bound.
        let bound = unsafe { (*header).rgsabound[0] };
        let offset = i64::from(subscript) - i64::from(bound.lower);
        if offset < 0 || offset >= i64::from(bound.count) {
            return Some(Err((9, "Subscript out of range".to_string())));
        }
        let index = offset as usize;
        // SAFETY: `header` is live.
        let data = unsafe { (*header).pv_data.cast::<u8>() };
        if data.is_null() {
            return Some(Err((
                13,
                "SAFEARRAY has no materialized element payload".to_string(),
            )));
        }
        if !record_layout.is_null() {
            // SAFETY: caller guarantees `record_layout` points to the live `Arc`-owned layout.
            let layout = unsafe {
                Arc::increment_strong_count(record_layout);
                Arc::from_raw(record_layout)
            };
            // SAFETY: `index < bound.count` and `data` is strided by `layout.size()`.
            let ptr = unsafe { data.add(record_payload_offset(&layout, index)) };
            return Some(
                // SAFETY: `ptr` addresses an initialized `layout` record inside the live array.
                unsafe { VbaRecord::clone_from_raw(ptr, layout) }
                    .map(Variant::from_vba_record)
                    .map_err(|e| (13, e)),
            );
        }
        // SAFETY: `header` is live.
        let Some(vt) = (unsafe { descriptor_vartype(header) }) else {
            return Some(Err((13, "unsupported SAFEARRAY element type".to_string())));
        };
        match vt {
            VT_I4_VALUE | VT_INT_VALUE => {
                // SAFETY: `index < bound.count` and element type is 4-byte aligned `i32`.
                Some(Ok(Variant::from_i32(unsafe {
                    *data.cast::<i32>().add(index)
                })))
            }
            VT_R8_VALUE => {
                // SAFETY: `index < bound.count` and element type is 8-byte aligned `f64`.
                Some(Ok(Variant::from_f64(unsafe {
                    *data.cast::<f64>().add(index)
                })))
            }
            VT_VARIANT_VALUE => {
                // SAFETY: `index < bound.count` and element type is `Variant`.
                Some(
                    unsafe { &*data.cast::<Variant>().add(index) }
                        .try_clone()
                        .map_err(|e| (13, e)),
                )
            }
            _ => {
                let Some(kind) = SafeArrayElementKind::from_vartype(vt) else {
                    return Some(Err((13, "unsupported SAFEARRAY element type".to_string())));
                };
                // SAFETY: `data` has `bound.count` elements of `kind` and `index < bound.count`.
                Some(unsafe { decode_element_variant(kind, data, index) }.map_err(|e| (13, e)))
            }
        }
    }

    /// Writes one element of a 1D raw SAFEARRAY descriptor without allocating a bounds `Vec`.
    /// Returns `None` if `raw` is null or not 1-dimensional (caller falls back to general path).
    ///
    /// # Safety
    /// `raw` must be null or a live descriptor with exclusive access, and `record_layout` must be
    /// null or point to its live `VbaRecordLayout`.
    pub unsafe fn raw_safearray_1d_write(
        raw: *mut core::ffi::c_void,
        record_layout: *const VbaRecordLayout,
        subscript: i32,
        value: &Variant,
    ) -> Option<Result<(), (i32, String)>> {
        if raw.is_null() {
            return None;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: `raw` is non-null and live per caller contract.
        let c_dims = unsafe { (*header).c_dims };
        if c_dims != 1 {
            return None;
        }
        // SAFETY: `c_dims == 1`, so `rgsabound[0]` holds the sole dimension's bound.
        let bound = unsafe { (*header).rgsabound[0] };
        let offset = i64::from(subscript) - i64::from(bound.lower);
        if offset < 0 || offset >= i64::from(bound.count) {
            return Some(Err((9, "Subscript out of range".to_string())));
        }
        let index = offset as usize;
        // SAFETY: `header` is live.
        let data = unsafe { (*header).pv_data.cast::<u8>() };
        if data.is_null() {
            return Some(Err((
                13,
                "SAFEARRAY has no materialized element payload".to_string(),
            )));
        }
        if !record_layout.is_null() {
            // SAFETY: caller guarantees `record_layout` points to the live layout.
            let layout = unsafe { &*record_layout };
            let Some(source) = value.vba_record_ref() else {
                return Some(Err((
                    13,
                    format!(
                        "expected VBA record SAFEARRAY element, got {:?}",
                        value.vtype()
                    ),
                )));
            };
            if !source.layout().matches_nominal(layout) {
                return Some(Err((
                    13,
                    "VBA record SAFEARRAY element layout mismatch".to_string(),
                )));
            }
            let mut replacement = match source.try_clone() {
                Ok(r) => r,
                Err(e) => return Some(Err((13, e))),
            };
            // SAFETY: `index < bound.count` and `data` is strided by `layout.size()`.
            let ptr = unsafe { data.add(record_payload_offset(layout, index)) };
            // SAFETY: exclusive access to the `index`-th record; swap then drop prior element.
            unsafe { replacement.swap_with_raw(ptr) };
            return Some(Ok(()));
        }
        // SAFETY: `header` is live.
        let Some(vt) = (unsafe { descriptor_vartype(header) }) else {
            return Some(Err((13, "unsupported SAFEARRAY element type".to_string())));
        };
        match vt {
            VT_I4_VALUE | VT_INT_VALUE => {
                if let Some(v) = value.as_i32() {
                    // SAFETY: exclusive access to in-bounds aligned `i32` slot.
                    unsafe { *data.cast::<i32>().add(index) = v };
                    return Some(Ok(()));
                }
            }
            VT_R8_VALUE => {
                if let Some(v) = value.as_f64() {
                    // SAFETY: exclusive access to in-bounds aligned `f64` slot.
                    unsafe { *data.cast::<f64>().add(index) = v };
                    return Some(Ok(()));
                }
                if let Some(v) = value.as_i32() {
                    // SAFETY: exclusive access to in-bounds aligned `f64` slot.
                    unsafe { *data.cast::<f64>().add(index) = f64::from(v) };
                    return Some(Ok(()));
                }
            }
            VT_VARIANT_VALUE => {
                let replacement = match value.try_clone() {
                    Ok(v) => v,
                    Err(e) => return Some(Err((13, e))),
                };
                // SAFETY: exclusive access to in-bounds `Variant` slot.
                let previous = unsafe { data.cast::<Variant>().add(index).replace(replacement) };
                drop(previous);
                return Some(Ok(()));
            }
            _ => {}
        }
        let Some(kind) = SafeArrayElementKind::from_vartype(vt) else {
            return Some(Err((13, "unsupported SAFEARRAY element type".to_string())));
        };
        // SAFETY: exclusive access to in-bounds slot of `kind`.
        Some(unsafe { replace_element_variant(kind, data, index, value) }.map_err(|e| (13, e)))
    }

    /// Reads a single field of an element inside a 1D UDT `SAFEARRAY` in place, without
    /// cloning the record or any sibling owning fields (BSTRs, arrays, Variants).
    ///
    /// # Safety
    /// `raw` must be null or a live record SAFEARRAY descriptor with shared access, and
    /// `layout` must be its exact `VbaRecordLayout`.
    pub unsafe fn raw_safearray_1d_record_field_read(
        raw: *mut core::ffi::c_void,
        layout: &VbaRecordLayout,
        subscript: i32,
        field_index: usize,
    ) -> Option<Result<Variant, (i32, String)>> {
        if raw.is_null() {
            return None;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: `raw` is non-null and live per caller contract.
        if unsafe { (*header).c_dims } != 1 {
            return None;
        }
        // SAFETY: `c_dims == 1`, so `rgsabound[0]` holds the sole dimension's bound.
        let bound = unsafe { (*header).rgsabound[0] };
        let offset = i64::from(subscript) - i64::from(bound.lower);
        if offset < 0 || offset >= i64::from(bound.count) {
            return Some(Err((9, "Subscript out of range".to_string())));
        }
        let index = offset as usize;
        // SAFETY: `header` is live.
        let data = unsafe { (*header).pv_data.cast::<u8>() };
        if data.is_null() {
            return Some(Err((
                13,
                "SAFEARRAY has no materialized element payload".to_string(),
            )));
        }
        let Some(field) = layout.fields().get(field_index) else {
            return Some(Err((
                13,
                format!("record field {field_index} out of range"),
            )));
        };
        // SAFETY: `index < bound.count` and `field.offset() + field.size() <= layout.size()`
        // (validated by `VbaRecordLayout::new`).
        let field_ptr = unsafe { data.add(record_payload_offset(layout, index) + field.offset()) };
        // SAFETY: `field_ptr` points to the live, aligned field of `field.kind()`.
        Some(
            unsafe { crate::vba_record::read_field_variant_at(field_ptr, field.kind()) }
                .map_err(|e| (13, e)),
        )
    }

    /// Writes a single field of an element inside a 1D UDT `SAFEARRAY` in place, without
    /// cloning the record or reallocating sibling owning fields.
    ///
    /// # Safety
    /// `raw` must be null or a live record SAFEARRAY descriptor with exclusive access, and
    /// `layout` must be its exact `VbaRecordLayout`.
    pub unsafe fn raw_safearray_1d_record_field_write(
        raw: *mut core::ffi::c_void,
        layout: &VbaRecordLayout,
        subscript: i32,
        field_index: usize,
        value: &Variant,
    ) -> Option<Result<(), (i32, String)>> {
        if raw.is_null() {
            return None;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: `raw` is non-null and live per caller contract.
        if unsafe { (*header).c_dims } != 1 {
            return None;
        }
        // SAFETY: `c_dims == 1`, so `rgsabound[0]` holds the sole dimension's bound.
        let bound = unsafe { (*header).rgsabound[0] };
        let offset = i64::from(subscript) - i64::from(bound.lower);
        if offset < 0 || offset >= i64::from(bound.count) {
            return Some(Err((9, "Subscript out of range".to_string())));
        }
        let index = offset as usize;
        // SAFETY: `header` is live.
        let data = unsafe { (*header).pv_data.cast::<u8>() };
        if data.is_null() {
            return Some(Err((
                13,
                "SAFEARRAY has no materialized element payload".to_string(),
            )));
        }
        let Some(field) = layout.fields().get(field_index) else {
            return Some(Err((
                13,
                format!("record field {field_index} out of range"),
            )));
        };
        // SAFETY: `index < bound.count` and `field.offset() + field.size() <= layout.size()`.
        let field_ptr = unsafe { data.add(record_payload_offset(layout, index) + field.offset()) };
        // SAFETY: exclusive access to the live, aligned field of `field.kind()`.
        Some(
            unsafe { crate::vba_record::write_field_variant_at(field_ptr, field.kind(), value) }
                .map_err(|e| (13, e)),
        )
    }

    /// Reads an `i32` from a known `VT_ARRAY | VT_I4` 1D descriptor directly into `dst`.
    ///
    /// # Safety
    /// `raw` must be null or a live `VT_I4` descriptor with shared access.
    #[inline]
    pub unsafe fn raw_safearray_1d_read_i32_into(
        raw: *mut core::ffi::c_void,
        subscript: i32,
        dst: &mut Variant,
    ) -> Option<Result<(), (i32, String)>> {
        if raw.is_null() {
            return None;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: `raw` is non-null and live per caller contract.
        if unsafe { (*header).c_dims } != 1 {
            return None;
        }
        // SAFETY: `c_dims == 1`, so `rgsabound[0]` holds the sole dimension's bound.
        let bound = unsafe { (*header).rgsabound[0] };
        let offset = i64::from(subscript) - i64::from(bound.lower);
        if offset < 0 || offset >= i64::from(bound.count) {
            return Some(Err((9, "Subscript out of range".to_string())));
        }
        // SAFETY: `header` is live.
        let data = unsafe { (*header).pv_data.cast::<i32>() };
        if data.is_null() {
            return None;
        }
        // SAFETY: `offset < bound.count` and element type is aligned `i32`.
        dst.set_i32(unsafe { *data.add(offset as usize) });
        Some(Ok(()))
    }

    /// Reads an `f64` from a known `VT_ARRAY | VT_R8` 1D descriptor directly into `dst`.
    ///
    /// # Safety
    /// `raw` must be null or a live `VT_R8` descriptor with shared access.
    #[inline]
    pub unsafe fn raw_safearray_1d_read_f64_into(
        raw: *mut core::ffi::c_void,
        subscript: i32,
        dst: &mut Variant,
    ) -> Option<Result<(), (i32, String)>> {
        if raw.is_null() {
            return None;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: `raw` is non-null and live per caller contract.
        if unsafe { (*header).c_dims } != 1 {
            return None;
        }
        // SAFETY: `c_dims == 1`, so `rgsabound[0]` holds the sole dimension's bound.
        let bound = unsafe { (*header).rgsabound[0] };
        let offset = i64::from(subscript) - i64::from(bound.lower);
        if offset < 0 || offset >= i64::from(bound.count) {
            return Some(Err((9, "Subscript out of range".to_string())));
        }
        // SAFETY: `header` is live.
        let data = unsafe { (*header).pv_data.cast::<f64>() };
        if data.is_null() {
            return None;
        }
        // SAFETY: `offset < bound.count` and element type is aligned `f64`.
        dst.set_f64(unsafe { *data.add(offset as usize) });
        Some(Ok(()))
    }

    /// Writes an `i32` into a known `VT_ARRAY | VT_I4` 1D descriptor.
    ///
    /// # Safety
    /// `raw` must be null or a live `VT_I4` descriptor with exclusive access.
    #[inline]
    pub unsafe fn raw_safearray_1d_write_i32_typed(
        raw: *mut core::ffi::c_void,
        subscript: i32,
        value: i32,
    ) -> Option<Result<(), (i32, String)>> {
        if raw.is_null() {
            return None;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: `raw` is non-null and live per caller contract.
        if unsafe { (*header).c_dims } != 1 {
            return None;
        }
        // SAFETY: `c_dims == 1`, so `rgsabound[0]` holds the sole dimension's bound.
        let bound = unsafe { (*header).rgsabound[0] };
        let offset = i64::from(subscript) - i64::from(bound.lower);
        if offset < 0 || offset >= i64::from(bound.count) {
            return Some(Err((9, "Subscript out of range".to_string())));
        }
        // SAFETY: `header` is live.
        let data = unsafe { (*header).pv_data.cast::<i32>() };
        if data.is_null() {
            return None;
        }
        // SAFETY: exclusive access to in-bounds aligned `i32` slot.
        unsafe { *data.add(offset as usize) = value };
        Some(Ok(()))
    }

    /// Writes an `f64` into a known `VT_ARRAY | VT_R8` 1D descriptor.
    ///
    /// # Safety
    /// `raw` must be null or a live `VT_R8` descriptor with exclusive access.
    #[inline]
    pub unsafe fn raw_safearray_1d_write_f64_typed(
        raw: *mut core::ffi::c_void,
        subscript: i32,
        value: f64,
    ) -> Option<Result<(), (i32, String)>> {
        if raw.is_null() {
            return None;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: `raw` is non-null and live per caller contract.
        if unsafe { (*header).c_dims } != 1 {
            return None;
        }
        // SAFETY: `c_dims == 1`, so `rgsabound[0]` holds the sole dimension's bound.
        let bound = unsafe { (*header).rgsabound[0] };
        let offset = i64::from(subscript) - i64::from(bound.lower);
        if offset < 0 || offset >= i64::from(bound.count) {
            return Some(Err((9, "Subscript out of range".to_string())));
        }
        // SAFETY: `header` is live.
        let data = unsafe { (*header).pv_data.cast::<f64>() };
        if data.is_null() {
            return None;
        }
        // SAFETY: exclusive access to in-bounds aligned `f64` slot.
        unsafe { *data.add(offset as usize) = value };
        Some(Ok(()))
    }

    /// Reads a 1D element directly into `dst`, avoiding temporary `Variant` construction for
    /// `VT_I4` and `VT_R8` arrays.
    ///
    /// # Safety
    /// Same safety contract as [`Self::raw_safearray_1d_read`].
    pub unsafe fn raw_safearray_1d_read_into(
        raw: *mut core::ffi::c_void,
        record_layout: *const VbaRecordLayout,
        subscript: i32,
        dst: &mut Variant,
    ) -> Option<Result<(), (i32, String)>> {
        if raw.is_null() {
            return None;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: `raw` is non-null and live per caller contract.
        if unsafe { (*header).c_dims } != 1 {
            return None;
        }
        // SAFETY: `c_dims == 1`, so `rgsabound[0]` holds the sole dimension's bound.
        let bound = unsafe { (*header).rgsabound[0] };
        let offset = i64::from(subscript) - i64::from(bound.lower);
        if offset < 0 || offset >= i64::from(bound.count) {
            return Some(Err((9, "Subscript out of range".to_string())));
        }
        let index = offset as usize;
        // SAFETY: `header` is live.
        let data = unsafe { (*header).pv_data.cast::<u8>() };
        if data.is_null() {
            return Some(Err((
                13,
                "SAFEARRAY has no materialized element payload".to_string(),
            )));
        }
        if record_layout.is_null() {
            // SAFETY: `header` is live.
            let Some(vt) = (unsafe { descriptor_vartype(header) }) else {
                return Some(Err((13, "unsupported SAFEARRAY element type".to_string())));
            };
            match vt {
                VT_I4_VALUE | VT_INT_VALUE => {
                    // SAFETY: `index < bound.count` and element type is 4-byte aligned `i32`.
                    dst.set_i32(unsafe { *data.cast::<i32>().add(index) });
                    return Some(Ok(()));
                }
                VT_R8_VALUE => {
                    // SAFETY: `index < bound.count` and element type is 8-byte aligned `f64`.
                    dst.set_f64(unsafe { *data.cast::<f64>().add(index) });
                    return Some(Ok(()));
                }
                VT_VARIANT_VALUE => {
                    // SAFETY: `index < bound.count` and element type is `Variant`.
                    let src = unsafe { &*data.cast::<Variant>().add(index) };
                    if dst.copy_trivial_from(src) {
                        return Some(Ok(()));
                    }
                    return Some(match src.try_clone() {
                        Ok(v) => {
                            *dst = v;
                            Ok(())
                        }
                        Err(e) => Err((13, e)),
                    });
                }
                _ => {}
            }
        }
        // SAFETY: forwards this function's raw descriptor contract.
        match unsafe { Self::raw_safearray_1d_read(raw, record_layout, subscript) }? {
            Ok(v) => {
                *dst = v;
                Some(Ok(()))
            }
            Err(e) => Some(Err(e)),
        }
    }

    /// Writes an `i32` into a 1D `VT_I4`/`VT_R8`/`VT_VARIANT` array without temporary `Variant`
    /// construction. Returns `None` to fall back to the general path for other element types.
    ///
    /// # Safety
    /// `raw` must be null or a live non-record descriptor with exclusive access.
    pub unsafe fn raw_safearray_1d_write_i32(
        raw: *mut core::ffi::c_void,
        subscript: i32,
        value: i32,
    ) -> Option<Result<(), (i32, String)>> {
        if raw.is_null() {
            return None;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: `raw` is non-null and live per caller contract.
        if unsafe { (*header).c_dims } != 1 {
            return None;
        }
        // SAFETY: `c_dims == 1`, so `rgsabound[0]` holds the sole dimension's bound.
        let bound = unsafe { (*header).rgsabound[0] };
        let offset = i64::from(subscript) - i64::from(bound.lower);
        if offset < 0 || offset >= i64::from(bound.count) {
            return Some(Err((9, "Subscript out of range".to_string())));
        }
        let index = offset as usize;
        // SAFETY: `header` is live.
        let data = unsafe { (*header).pv_data.cast::<u8>() };
        if data.is_null() {
            return None;
        }
        // SAFETY: `header` is live.
        let vt = unsafe { descriptor_vartype(header) }?;
        match vt {
            VT_I4_VALUE | VT_INT_VALUE => {
                // SAFETY: exclusive access to in-bounds aligned `i32` slot.
                unsafe { *data.cast::<i32>().add(index) = value };
                Some(Ok(()))
            }
            VT_R8_VALUE => {
                // SAFETY: exclusive access to in-bounds aligned `f64` slot.
                unsafe { *data.cast::<f64>().add(index) = f64::from(value) };
                Some(Ok(()))
            }
            VT_VARIANT_VALUE => {
                // SAFETY: exclusive access to in-bounds `Variant` slot.
                unsafe { (&mut *data.cast::<Variant>().add(index)).set_i32(value) };
                Some(Ok(()))
            }
            _ => None,
        }
    }

    /// Writes an `f64` into a 1D `VT_R8`/`VT_VARIANT` array without temporary `Variant`
    /// construction. Returns `None` to fall back to the general path for other element types.
    ///
    /// # Safety
    /// `raw` must be null or a live non-record descriptor with exclusive access.
    pub unsafe fn raw_safearray_1d_write_f64(
        raw: *mut core::ffi::c_void,
        subscript: i32,
        value: f64,
    ) -> Option<Result<(), (i32, String)>> {
        if raw.is_null() {
            return None;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: `raw` is non-null and live per caller contract.
        if unsafe { (*header).c_dims } != 1 {
            return None;
        }
        // SAFETY: `c_dims == 1`, so `rgsabound[0]` holds the sole dimension's bound.
        let bound = unsafe { (*header).rgsabound[0] };
        let offset = i64::from(subscript) - i64::from(bound.lower);
        if offset < 0 || offset >= i64::from(bound.count) {
            return Some(Err((9, "Subscript out of range".to_string())));
        }
        let index = offset as usize;
        // SAFETY: `header` is live.
        let data = unsafe { (*header).pv_data.cast::<u8>() };
        if data.is_null() {
            return None;
        }
        // SAFETY: `header` is live.
        let vt = unsafe { descriptor_vartype(header) }?;
        match vt {
            VT_R8_VALUE => {
                // SAFETY: exclusive access to in-bounds aligned `f64` slot.
                unsafe { *data.cast::<f64>().add(index) = value };
                Some(Ok(()))
            }
            VT_VARIANT_VALUE => {
                // SAFETY: exclusive access to in-bounds `Variant` slot.
                unsafe { (&mut *data.cast::<Variant>().add(index)).set_f64(value) };
                Some(Ok(()))
            }
            _ => None,
        }
    }

    /// Reads a single field of an element inside a 1D UDT `SAFEARRAY` directly into `dst`,
    /// avoiding temporary `Variant` construction for `Long` and `Double` fields.
    ///
    /// # Safety
    /// Same safety contract as [`Self::raw_safearray_1d_record_field_read`].
    pub unsafe fn raw_safearray_1d_record_field_read_into(
        raw: *mut core::ffi::c_void,
        layout: &VbaRecordLayout,
        subscript: i32,
        field_index: usize,
        dst: &mut Variant,
    ) -> Option<Result<(), (i32, String)>> {
        if raw.is_null() {
            return None;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: `raw` is non-null and live per caller contract.
        if unsafe { (*header).c_dims } != 1 {
            return None;
        }
        // SAFETY: `c_dims == 1`, so `rgsabound[0]` holds the sole dimension's bound.
        let bound = unsafe { (*header).rgsabound[0] };
        let offset = i64::from(subscript) - i64::from(bound.lower);
        if offset < 0 || offset >= i64::from(bound.count) {
            return Some(Err((9, "Subscript out of range".to_string())));
        }
        let index = offset as usize;
        // SAFETY: `header` is live.
        let data = unsafe { (*header).pv_data.cast::<u8>() };
        if data.is_null() {
            return Some(Err((
                13,
                "SAFEARRAY has no materialized element payload".to_string(),
            )));
        }
        let Some(field) = layout.fields().get(field_index) else {
            return Some(Err((
                13,
                format!("record field {field_index} out of range"),
            )));
        };
        // SAFETY: `index < bound.count` and `field.offset() + field.size() <= layout.size()`.
        let field_ptr = unsafe { data.add(record_payload_offset(layout, index) + field.offset()) };
        match field.kind() {
            crate::vba_record::VbaRecordFieldKind::Double => {
                // SAFETY: `field_ptr` points to a live, aligned `f64` field.
                dst.set_f64(unsafe { *field_ptr.cast::<f64>() });
                Some(Ok(()))
            }
            crate::vba_record::VbaRecordFieldKind::Long => {
                // SAFETY: `field_ptr` points to a live, aligned `i32` field.
                dst.set_i32(unsafe { *field_ptr.cast::<i32>() });
                Some(Ok(()))
            }
            kind => {
                // SAFETY: `field_ptr` points to a live, aligned field of `kind`.
                match unsafe { crate::vba_record::read_field_variant_at(field_ptr, kind) } {
                    Ok(v) => {
                        *dst = v;
                        Some(Ok(()))
                    }
                    Err(e) => Some(Err((13, e))),
                }
            }
        }
    }

    /// Writes an `f64` directly into a `Double` field of a 1D UDT `SAFEARRAY` element.
    /// Returns `None` if the target field is not `Double` (caller falls back to general write).
    ///
    /// # Safety
    /// Same safety contract as [`Self::raw_safearray_1d_record_field_write`].
    pub unsafe fn raw_safearray_1d_record_field_write_f64(
        raw: *mut core::ffi::c_void,
        layout: &VbaRecordLayout,
        subscript: i32,
        field_index: usize,
        value: f64,
    ) -> Option<Result<(), (i32, String)>> {
        if raw.is_null() {
            return None;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: `raw` is non-null and live per caller contract.
        if unsafe { (*header).c_dims } != 1 {
            return None;
        }
        // SAFETY: `c_dims == 1`, so `rgsabound[0]` holds the sole dimension's bound.
        let bound = unsafe { (*header).rgsabound[0] };
        let offset = i64::from(subscript) - i64::from(bound.lower);
        if offset < 0 || offset >= i64::from(bound.count) {
            return Some(Err((9, "Subscript out of range".to_string())));
        }
        let index = offset as usize;
        // SAFETY: `header` is live.
        let data = unsafe { (*header).pv_data.cast::<u8>() };
        if data.is_null() {
            return None;
        }
        let field = layout.fields().get(field_index)?;
        if !matches!(field.kind(), crate::vba_record::VbaRecordFieldKind::Double) {
            return None;
        }
        // SAFETY: `index < bound.count`, exclusive access, aligned `f64` field.
        unsafe {
            *data
                .add(record_payload_offset(layout, index) + field.offset())
                .cast::<f64>() = value;
        }
        Some(Ok(()))
    }

    /// Writes an `i32` directly into a `Long` or `Double` field of a 1D UDT `SAFEARRAY` element.
    /// Returns `None` if the target field is neither `Long` nor `Double`.
    ///
    /// # Safety
    /// Same safety contract as [`Self::raw_safearray_1d_record_field_write`].
    pub unsafe fn raw_safearray_1d_record_field_write_i32(
        raw: *mut core::ffi::c_void,
        layout: &VbaRecordLayout,
        subscript: i32,
        field_index: usize,
        value: i32,
    ) -> Option<Result<(), (i32, String)>> {
        if raw.is_null() {
            return None;
        }
        let header = raw.cast::<RawSafeArray>();
        // SAFETY: `raw` is non-null and live per caller contract.
        if unsafe { (*header).c_dims } != 1 {
            return None;
        }
        // SAFETY: `c_dims == 1`, so `rgsabound[0]` holds the sole dimension's bound.
        let bound = unsafe { (*header).rgsabound[0] };
        let offset = i64::from(subscript) - i64::from(bound.lower);
        if offset < 0 || offset >= i64::from(bound.count) {
            return Some(Err((9, "Subscript out of range".to_string())));
        }
        let index = offset as usize;
        // SAFETY: `header` is live.
        let data = unsafe { (*header).pv_data.cast::<u8>() };
        if data.is_null() {
            return None;
        }
        let field = layout.fields().get(field_index)?;
        // SAFETY: `index < bound.count`, exclusive access, aligned scalar field.
        let field_ptr = unsafe { data.add(record_payload_offset(layout, index) + field.offset()) };
        match field.kind() {
            crate::vba_record::VbaRecordFieldKind::Long => {
                // SAFETY: aligned `i32` field.
                unsafe { *field_ptr.cast::<i32>() = value };
                Some(Ok(()))
            }
            crate::vba_record::VbaRecordFieldKind::Double => {
                // SAFETY: aligned `f64` field.
                unsafe { *field_ptr.cast::<f64>() = f64::from(value) };
                Some(Ok(()))
            }
            _ => None,
        }
    }

    pub(crate) fn try_clone(&self) -> Result<Self, String> {
        let bounds = self.raw_bounds();
        let data = self.data();
        let element = match &self.record {
            Some(layout) => ElementType::Record(Arc::clone(layout)),
            None => ElementType::Intrinsic(self.intrinsic_kind()?),
        };
        let plain = self.record.is_none() && !self.intrinsic_kind()?.owns_resources();
        let payload = match (data.is_null(), plain) {
            (true, _) => Payload::None,
            // Numbers, all of which are copied below.
            (false, true) => Payload::Unset,
            (false, false) => Payload::Zeroed,
        };
        let mut copy = Self::allocate(&bounds, element, payload)?;
        if !data.is_null() && plain {
            crate::vba_record::owning_boundary("safearray-intrinsic-element-clone")?;
            // SAFETY: both payloads hold `self.len()` elements of the same size, which own
            // nothing, and the new one overlaps no other.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    data,
                    copy.data(),
                    self.len() * element_size_of(self),
                );
            }
        } else if !data.is_null() {
            let target = copy.data();
            let variants = element_size_of(self) == size_of::<Variant>()
                && self.record.is_none()
                && self.intrinsic_kind()? == SafeArrayElementKind::Variant;
            for index in 0..self.len() {
                if variants {
                    // SAFETY: both payloads hold `self.len()` Variants; one that owns nothing
                    // is its bits, and the zeroed target slot is written once.
                    unsafe {
                        let held = data.cast::<Variant>().add(index);
                        if Variant::raw_vt_is_trivial_copy((*held).raw_vt()) {
                            core::ptr::copy_nonoverlapping(
                                held,
                                target.cast::<Variant>().add(index),
                                1,
                            );
                            continue;
                        }
                    }
                }
                match &self.record {
                    Some(layout) => {
                        crate::vba_record::owning_boundary("safearray-record-element-clone")?;
                        let offset = record_payload_offset(layout, index);
                        // SAFETY: both payloads hold `self.len()` records of `layout`; the
                        // source record is copied into the zeroed target slot.
                        unsafe {
                            VbaRecord::clone_from_raw(data.add(offset), Arc::clone(layout))?
                                .clone_into_raw(target.add(offset))?
                        };
                    }
                    None => {
                        crate::vba_record::owning_boundary("safearray-intrinsic-element-clone")?;
                        let kind = self.intrinsic_kind()?;
                        // SAFETY: both payloads hold `self.len()` elements of `kind`; the
                        // zeroed target slot is written once.
                        unsafe {
                            if kind == SafeArrayElementKind::Variant {
                                let held = &*data.cast::<Variant>().add(index);
                                target.cast::<Variant>().add(index).write(held.try_clone()?);
                                continue;
                            }
                            if kind == SafeArrayElementKind::BStr {
                                let at = index * crate::abi::POINTER_SLOT_SIZE;
                                let text = borrow_raw_bstr(*data.add(at).cast::<*mut u16>());
                                let text = text.try_to_owned()?.into_raw_bstr();
                                target.add(at).cast::<*mut u16>().write(text);
                                continue;
                            }
                            let value = decode_element_variant(kind, data, index)?;
                            encode_element_variant(kind, target, index, &value)?;
                        }
                    }
                }
            }
        }
        copy.copy_descriptor_traits_from(self);
        Ok(copy)
    }
}

/// The element size of an allocated array.
fn element_size_of(array: &SafeArray) -> usize {
    // SAFETY: `array.header` is a live descriptor.
    unsafe { (*array.header.as_ptr()).cb_elements as usize }
}

/// A [`SafeArray`] view over a descriptor owned elsewhere: dropping it releases only its
/// handle on the record layout, never the descriptor.
pub struct BorrowedSafeArray(core::mem::ManuallyDrop<SafeArray>);

impl core::ops::Deref for BorrowedSafeArray {
    type Target = SafeArray;
    fn deref(&self) -> &SafeArray {
        &self.0
    }
}

impl core::ops::DerefMut for BorrowedSafeArray {
    fn deref_mut(&mut self) -> &mut SafeArray {
        &mut self.0
    }
}

impl Drop for BorrowedSafeArray {
    fn drop(&mut self) {
        drop(self.0.record.take());
    }
}

impl Clone for SafeArray {
    fn clone(&self) -> Self {
        self.try_clone()
            .expect("cloning canonical SAFEARRAY should succeed")
    }
}

impl Drop for SafeArray {
    fn drop(&mut self) {
        // A locked descriptor is still referred to (an element passed ByRef, a `For Each` in
        // progress): VBA's `SafeArrayDestroy` refuses it and the storage stays alive, so a
        // record assignment that replaces a locked field array leaves the reference writing to
        // the detached array. The last `unlock_raw` frees it.
        if self.is_locked() && orphans::park_locked(self.header, &mut self.record) {
            return;
        }
        let len = self.len();
        let data = self.data();
        if !data.is_null() {
            if let Some(layout) = &self.record {
                for index in 0..len {
                    // SAFETY: each `index < len` names a live (or zeroed) record of `layout`,
                    // dropped exactly once.
                    unsafe {
                        VbaRecord::drop_raw(data.add(record_payload_offset(layout, index)), layout)
                    };
                }
            } else if let Some(kind) = self.element_kind()
                && kind.owns_resources()
            {
                for index in 0..len {
                    // SAFETY: each `index < len` names a live (or zeroed) element of `kind`,
                    // dropped exactly once.
                    unsafe { drop_element(kind, data, index) };
                }
                // SAFETY: the payload has `len * cbElements` bytes. Zeroed, oleaut32's own
                // element clear in `SafeArrayDestroy` finds nothing left to release.
                unsafe { core::ptr::write_bytes(data, 0, len * element_size_of(self)) };
            }
            #[cfg(test)]
            note_payload_free();
        }
        // SAFETY: this value owns the live descriptor. Clearing `FADF_STATIC` lets the
        // allocator free the payload; nothing touches the descriptor after `destroy`.
        unsafe {
            (*self.header.as_ptr()).f_features &= !FADF_STATIC_VALUE;
            sys::destroy(self.header.as_ptr());
        }
        crate::live_counters::safearray_freed();
    }
}

/// Locked descriptors whose owner let go of them (see `Drop for SafeArray`), with the record
/// layout needed to free them.
mod orphans {
    use super::{RawSafeArray, VbaRecordLayout, c_locks_cell};
    use core::{ptr::NonNull, sync::atomic::Ordering};
    use std::sync::{Arc, Mutex};

    type Orphan = (usize, Option<Arc<VbaRecordLayout>>);

    static ORPHANS: Mutex<Vec<Orphan>> = Mutex::new(Vec::new());

    /// Leaves a descriptor that is still locked to its last [`unlock`]. `false`, with `record`
    /// left alone, when the last lock went in the meantime: the owner frees it.
    pub(super) fn park_locked(
        header: NonNull<RawSafeArray>,
        record: &mut Option<Arc<VbaRecordLayout>>,
    ) -> bool {
        let mut orphans = ORPHANS.lock().unwrap_or_else(|poison| poison.into_inner());
        // SAFETY: the owner calls this with its live descriptor.
        if unsafe { c_locks_cell(header.as_ptr()) }.load(Ordering::Acquire) == 0 {
            return false;
        }
        let raw: *mut core::ffi::c_void = header.as_ptr().cast();
        orphans.push((raw.expose_provenance(), record.take()));
        true
    }

    /// Takes one lock off, and with the last one takes the descriptor out of the orphan list,
    /// with its layout; `None` when it is still locked or still has an owner. The count changes
    /// under the list's lock, so an owner that lets go at the same moment either sees no lock or
    /// is in the list.
    ///
    /// # Safety
    /// `header` is a live descriptor locked by a matching [`super::lock_raw`].
    pub(super) unsafe fn unlock(header: *mut RawSafeArray) -> Option<Option<Arc<VbaRecordLayout>>> {
        let mut orphans = ORPHANS.lock().unwrap_or_else(|poison| poison.into_inner());
        // SAFETY: forwarded from the caller; the lock being released keeps it alive.
        let cell = unsafe { c_locks_cell(header) };
        // `try_update` is the newer name, but Rust 1.94, with which DNA Calc builds, lacks it.
        #[allow(deprecated)]
        let previous = cell
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |locks| {
                locks.checked_sub(1)
            })
            .unwrap_or(0);
        if previous > 1 {
            return None;
        }
        let address = header.addr();
        let index = orphans.iter().position(|(at, _)| *at == address)?;
        Some(orphans.swap_remove(index).1)
    }
}

/// `SafeArrayLock`: one more reference into the array's storage. While locked, `ReDim`, `Erase`
/// and replacing the array raise error 10, and dropping it keeps the storage alive.
///
/// # Safety
/// `raw` is a live descriptor.
pub unsafe fn lock_raw(raw: *mut core::ffi::c_void) {
    let header = raw.cast::<RawSafeArray>();
    // SAFETY: forwarded from the caller; `cLocks` is accessed only atomically.
    let before = unsafe { c_locks_cell(header) }.fetch_add(1, core::sync::atomic::Ordering::AcqRel);
    // A count that wrapped would free the storage under its references.
    if before == u32::MAX {
        std::process::abort();
    }
}

/// `cLocks` as an atomic: a shared `SafeArray` may be locked from several threads.
///
/// # Safety
/// `header` is a live descriptor; `cLocks` is a naturally aligned `u32`.
unsafe fn c_locks_cell<'a>(header: *mut RawSafeArray) -> &'a core::sync::atomic::AtomicU32 {
    // SAFETY: forwarded from the caller.
    unsafe { core::sync::atomic::AtomicU32::from_ptr(core::ptr::addr_of_mut!((*header).c_locks)) }
}

/// `SafeArrayUnlock`: releases a [`lock_raw`]. The last release of an orphaned descriptor frees
/// it.
///
/// # Safety
/// `raw` is a live descriptor locked by a matching [`lock_raw`].
pub unsafe fn unlock_raw(raw: *mut core::ffi::c_void) {
    let header = raw.cast::<RawSafeArray>();
    // SAFETY: forwarded from the caller.
    if let Some(record) = unsafe { orphans::unlock(header) } {
        // SAFETY: an orphan is a live descriptor nothing else owns; this takes ownership once.
        drop(unsafe { SafeArray::from_raw_safearray_owned(raw, record) });
    }
}

/// A held [`lock_raw`], released when dropped: a `MakeRef` reference holds one for each array on
/// its path until the call it was made for returns (or the statement or procedure ends).
#[derive(Debug)]
pub struct ArrayLock(core::ptr::NonNull<core::ffi::c_void>);

// SAFETY: a lock only adjusts `cLocks` on the VM thread that runs the program; like
// `SafeArray`, it may move with the frame that holds it.
unsafe impl Send for ArrayLock {}

impl ArrayLock {
    /// Locks the live descriptor `raw` (`None` for null, an unallocated array).
    ///
    /// # Safety
    /// `raw` is null or a live descriptor that stays allocated while the lock is held (a locked
    /// descriptor is orphaned rather than freed, so the engine keeps that promise).
    pub unsafe fn new(raw: *mut core::ffi::c_void) -> Option<Self> {
        let raw = core::ptr::NonNull::new(raw)?;
        // SAFETY: forwarded from the caller.
        unsafe { lock_raw(raw.as_ptr()) };
        Some(Self(raw))
    }
}

impl Drop for ArrayLock {
    fn drop(&mut self) {
        // SAFETY: `new` locked this live descriptor, which stays allocated while locked.
        unsafe { unlock_raw(self.0.as_ptr()) };
    }
}

/// Whether the descriptor `raw` (null for an unallocated array) is locked.
///
/// # Safety
/// `raw` is null or a live descriptor.
pub unsafe fn is_locked_raw(raw: *mut core::ffi::c_void) -> bool {
    // SAFETY: forwarded from the caller.
    !raw.is_null()
        && unsafe { c_locks_cell(raw.cast::<RawSafeArray>()) }
            .load(core::sync::atomic::Ordering::Acquire)
            > 0
}

impl core::fmt::Debug for SafeArray {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SafeArray")
            .field("dimensions", &self.dimensions())
            .field("len", &self.len())
            .field(
                "element_vartype",
                &format_args!("{:#06X}", self.element_vartype()),
            )
            .field("bounds", &self.bounds())
            .field("elements", &self.try_variant_elements().ok().flatten())
            .finish()
    }
}

impl PartialEq for SafeArray {
    fn eq(&self, other: &Self) -> bool {
        self.dimensions() == other.dimensions()
            && self.len() == other.len()
            && self.element_vartype() == other.element_vartype()
            && self.bounds() == other.bounds()
            && self.variant_elements() == other.variant_elements()
    }
}

impl Eq for SafeArray {}

pub fn is_array_tag(value: i32) -> bool {
    (ARRAY_TAG_BASE..=ARRAY_TAG_LIMIT).contains(&value)
}

pub fn array_len_from_tag(value: i32) -> Option<usize> {
    if !is_array_tag(value) {
        return None;
    }
    let count = value.checked_sub(ARRAY_TAG_BASE)?;
    usize::try_from(count).ok()
}

pub fn safe_array_from_tag(value: i32) -> Option<SafeArray> {
    array_len_from_tag(value).map(SafeArray::vector)
}

pub fn array_tag_from_safe_array(array: &SafeArray) -> Option<i32> {
    if array.dimensions() == 0 {
        return None;
    }
    let len_i32 = i32::try_from(array.effective_len()).ok()?;
    ARRAY_TAG_BASE
        .checked_add(len_i32)
        .filter(|v| *v <= ARRAY_TAG_LIMIT)
}

pub fn marshal_dispatch_argument(value: i32) -> i32 {
    let Some(array) = safe_array_from_tag(value) else {
        return value;
    };
    match i32::try_from(array.len()) {
        Ok(len) => DISPATCH_ARRAY_PAYLOAD_BASE.saturating_add(len),
        Err(_) => DISPATCH_ARRAY_PAYLOAD_BASE,
    }
}

#[cfg(test)]
// Test-support code exercising the documented production raw-pointer paths.
#[allow(clippy::undocumented_unsafe_blocks)]
mod tests {
    use super::{
        ARRAY_TAG_BASE, FADF_BSTR_VALUE, FADF_DISPATCH_VALUE, FADF_HAVEVARTYPE_VALUE,
        FADF_UNKNOWN_VALUE, FADF_VARIANT_VALUE, RawSafeArray, SafeArray, SafeArrayBound,
        VT_BOOL_VALUE, VT_BSTR_VALUE, VT_CY_VALUE, VT_DATE_VALUE, VT_DECIMAL_VALUE,
        VT_DISPATCH_VALUE, VT_I2_VALUE, VT_I4_VALUE, VT_RECORD_VALUE, VT_UNKNOWN_VALUE,
        VT_VARIANT_VALUE, advance_subscripts, array_len_from_tag, array_tag_from_safe_array,
        element_index, element_subscripts, marshal_dispatch_argument, payload_allocation_events,
        preserved_element_index, raw_bounds_slice, safe_array_from_tag,
    };
    use crate::live_counters::thread_live_handle_counts;
    use crate::vba_record::{
        OwningFailureMode, clear_owning_boundary_failure, inject_owning_boundary_failure,
        record_buffer_event_counts, take_owning_boundary_trace,
    };
    use crate::{
        Decimal96, ObjectRef, Variant, VbaRecord, VbaRecordFieldKind, VbaRecordFieldSpec,
        VbaRecordLayout, bstr::BStr,
    };
    use std::{
        panic::{AssertUnwindSafe, catch_unwind},
        sync::Arc,
    };

    fn offset_of<T, U>(field: fn(*const T) -> *const U) -> usize {
        let value = core::mem::MaybeUninit::<T>::uninit();
        let base = value.as_ptr();
        field(base) as usize - base as usize
    }

    fn transactional_record_layouts() -> (Arc<VbaRecordLayout>, Arc<VbaRecordLayout>) {
        let inner = Arc::new(
            VbaRecordLayout::new(vec![
                VbaRecordFieldSpec::named("InnerText", VbaRecordFieldKind::String),
                VbaRecordFieldSpec::named("InnerValue", VbaRecordFieldKind::Variant),
            ])
            .expect("transactional inner layout"),
        );
        let outer = Arc::new(
            VbaRecordLayout::new(vec![
                VbaRecordFieldSpec::named("Text", VbaRecordFieldKind::String),
                VbaRecordFieldSpec::named("Value", VbaRecordFieldKind::Variant),
                VbaRecordFieldSpec::named("Nested", VbaRecordFieldKind::Record(Arc::clone(&inner))),
            ])
            .expect("transactional record SAFEARRAY layout"),
        );
        (inner, outer)
    }

    fn transactional_record(
        inner_layout: &Arc<VbaRecordLayout>,
        outer_layout: &Arc<VbaRecordLayout>,
        label: &str,
        identity: i32,
    ) -> VbaRecord {
        let mut nested =
            VbaRecord::new_default(Arc::clone(inner_layout)).expect("nested record value");
        nested
            .write_field_variant(0, &Variant::from_string(format!("{label} nested")))
            .expect("nested String");
        nested
            .write_field_variant(
                1,
                &Variant::from_object_ref(ObjectRef::from_compat_identity(identity + 100)),
            )
            .expect("nested Variant");

        let mut record =
            VbaRecord::new_default(Arc::clone(outer_layout)).expect("outer record value");
        record
            .write_field_variant(0, &Variant::from_string(format!("{label} text")))
            .expect("outer String");
        record
            .write_field_variant(
                1,
                &Variant::from_object_ref(ObjectRef::from_compat_identity(identity)),
            )
            .expect("outer Variant");
        record
            .write_field_variant(2, &Variant::from_vba_record(nested))
            .expect("outer nested record");
        record
    }

    fn assert_transactional_record(value: &Variant, label: &str, identity: i32) {
        let record = value.vba_record_ref().expect("VBA record Variant");
        assert_eq!(
            record
                .read_field_variant(0)
                .expect("outer String read")
                .as_bstr()
                .expect("outer String")
                .as_str(),
            format!("{label} text")
        );
        assert_eq!(
            record
                .read_field_variant(1)
                .expect("outer Variant read")
                .as_object_ref()
                .expect("outer Object")
                .compat_identity(),
            identity
        );
        let nested = record.read_field_variant(2).expect("nested record read");
        let nested = nested.vba_record_ref().expect("nested VBA record");
        assert_eq!(
            nested
                .read_field_variant(0)
                .expect("nested String read")
                .as_bstr()
                .expect("nested String")
                .as_str(),
            format!("{label} nested")
        );
        assert_eq!(
            nested
                .read_field_variant(1)
                .expect("nested Variant read")
                .as_object_ref()
                .expect("nested Object")
                .compat_identity(),
            identity + 100
        );
    }

    fn transactional_record_array(
        inner_layout: &Arc<VbaRecordLayout>,
        outer_layout: &Arc<VbaRecordLayout>,
        label: &str,
        identity: i32,
    ) -> SafeArray {
        SafeArray::from_vba_records_nd(
            vec![SafeArrayBound { count: 1, lower: 7 }],
            Arc::clone(outer_layout),
            vec![transactional_record(
                inner_layout,
                outer_layout,
                label,
                identity,
            )],
        )
        .expect("record SAFEARRAY")
    }

    fn record_array_element_bytes(array: &SafeArray, layout: &VbaRecordLayout) -> Vec<u8> {
        // SAFETY: this helper is restricted to the one-element record SAFEARRAY
        // constructed above; its payload is non-null and exactly `layout.size()`.
        let data = unsafe { (*array.header.as_ptr()).pv_data.cast::<u8>() };
        assert!(!data.is_null());
        // SAFETY: the descriptor owns one initialized record of this exact layout.
        unsafe { core::slice::from_raw_parts(data, layout.size()) }.to_vec()
    }

    fn descriptor_fingerprint(
        array: &SafeArray,
    ) -> (usize, u16, u16, u32, u32, usize, Vec<SafeArrayBound>) {
        // SAFETY: `array.0` is its live descriptor for the duration of this borrow.
        let header = unsafe { &*array.header.as_ptr() };
        (
            array.header.as_ptr() as usize,
            header.c_dims,
            header.f_features,
            header.cb_elements,
            header.c_locks,
            header.pv_data as usize,
            array.raw_bounds(),
        )
    }

    fn assert_borrowed_bstr_array_source(
        array: &SafeArray,
        descriptor: &(usize, u16, u16, u32, u32, usize, Vec<SafeArrayBound>),
        expected: &[u8],
    ) {
        assert_eq!(&descriptor_fingerprint(array), descriptor);
        assert_eq!(
            array
                .variant_element(0)
                .expect("borrowed BSTR source remains readable")
                .string_bytes(),
            Some(expected.to_vec())
        );
        take_owning_boundary_trace();
    }

    fn assert_payload_event_balance(before: (usize, usize), label: &str) {
        let after = payload_allocation_events();
        assert_eq!(
            after.0 - before.0,
            after.1 - before.1,
            "{label} must free every raw payload allocation"
        );
    }

    fn assert_payload_constructor_sweep<T>(
        label: &str,
        make_values: impl Fn() -> T,
        construct: impl Fn(T) -> Result<SafeArray, String>,
        element_boundary: &'static str,
        expected_elements: usize,
    ) {
        let handles_before = thread_live_handle_counts();
        let payloads_before = payload_allocation_events();
        let values = make_values();
        take_owning_boundary_trace();
        let successful = construct(values).expect("uninjected SAFEARRAY payload construction");
        let success_trace = take_owning_boundary_trace();
        assert_eq!(successful.len(), expected_elements);
        assert_eq!(success_trace.first(), Some(&"safearray-header-adoption"));
        let element_boundaries = success_trace
            .iter()
            .filter(|boundary| **boundary == element_boundary)
            .count();
        assert!(
            element_boundaries >= expected_elements,
            "{label} trace must include every top-level element-clone boundary; \
             nested carrier clones may add more ({element_boundaries} observed)"
        );
        drop(successful);
        assert_eq!(
            thread_live_handle_counts(),
            handles_before,
            "uninjected {label} construction must balance every owned handle"
        );
        assert_payload_event_balance(payloads_before, label);

        for mode in [OwningFailureMode::Error, OwningFailureMode::Panic] {
            for nth in 0..success_trace.len() {
                let handles_before = thread_live_handle_counts();
                let payloads_before = payload_allocation_events();
                let values = make_values();
                inject_owning_boundary_failure(nth, mode);
                let outcome = catch_unwind(AssertUnwindSafe(|| construct(values)));
                clear_owning_boundary_failure();
                let failure_trace = take_owning_boundary_trace();
                assert_eq!(
                    failure_trace.as_slice(),
                    &success_trace[..=nth],
                    "{label} {mode:?} sweep missed boundary {nth}"
                );
                match (mode, outcome) {
                    (OwningFailureMode::Error, Ok(Err(error))) => assert!(
                        error.contains("injected owning clone/allocation failure"),
                        "unexpected {label} constructor error: {error}"
                    ),
                    (OwningFailureMode::Error, Err(_)) => {
                        panic!("fallible {label} constructor unexpectedly unwound")
                    }
                    (OwningFailureMode::Error, Ok(Ok(_))) => {
                        panic!("injected {label} constructor error unexpectedly succeeded")
                    }
                    (OwningFailureMode::Panic, Err(_)) => {}
                    (OwningFailureMode::Panic, Ok(result)) => {
                        panic!("injected {label} constructor panic did not unwind: {result:?}")
                    }
                }
                assert_eq!(
                    thread_live_handle_counts(),
                    handles_before,
                    "{label} {mode:?} boundary {nth} leaked an owned handle"
                );
                assert_payload_event_balance(
                    payloads_before,
                    &format!("{label} {mode:?} boundary {nth}"),
                );
            }
        }
        take_owning_boundary_trace();
    }

    #[test]
    fn safearray_descriptor_layout_matches_com_header_shape() {
        let pointer_sized_offsets = core::mem::size_of::<usize>() == 8;
        assert_eq!(core::mem::size_of::<SafeArrayBound>(), 8);
        assert_eq!(core::mem::align_of::<SafeArrayBound>(), 4);
        assert_eq!(
            core::mem::size_of::<RawSafeArray>(),
            if pointer_sized_offsets { 32 } else { 24 }
        );
        assert_eq!(
            core::mem::align_of::<RawSafeArray>(),
            core::mem::align_of::<*mut core::ffi::c_void>()
        );
        assert_eq!(
            offset_of::<RawSafeArray, _>(|base| unsafe { core::ptr::addr_of!((*base).c_dims) }),
            0
        );
        assert_eq!(
            offset_of::<RawSafeArray, _>(|base| unsafe { core::ptr::addr_of!((*base).f_features) }),
            2
        );
        assert_eq!(
            offset_of::<RawSafeArray, _>(|base| unsafe {
                core::ptr::addr_of!((*base).cb_elements)
            }),
            4
        );
        assert_eq!(
            offset_of::<RawSafeArray, _>(|base| unsafe { core::ptr::addr_of!((*base).c_locks) }),
            8
        );
        assert_eq!(
            offset_of::<RawSafeArray, _>(|base| unsafe { core::ptr::addr_of!((*base).pv_data) }),
            if pointer_sized_offsets { 16 } else { 12 }
        );
        assert_eq!(
            offset_of::<RawSafeArray, _>(|base| unsafe { core::ptr::addr_of!((*base).rgsabound) }),
            if pointer_sized_offsets { 24 } else { 16 }
        );
    }

    #[test]
    fn storage_order_is_first_dimension_fastest_with_reversed_rgsabound() {
        // Excel x64 (`arr6`): `f(0 To 1, 0 To 2)` stores `f(1,0)` at element 1 and `f(0,1)`
        // at element 2, with `rgsabound = {3,0},{2,0}`.
        let bounds = vec![
            SafeArrayBound { lower: 0, count: 2 },
            SafeArrayBound { lower: 0, count: 3 },
        ];
        assert_eq!(element_index(&bounds, &[1, 0]), Some(1));
        assert_eq!(element_index(&bounds, &[0, 1]), Some(2));
        assert_eq!(element_index(&bounds, &[1, 2]), Some(5));
        assert_eq!(element_index(&bounds, &[2, 0]), None);
        assert_eq!(element_index(&bounds, &[0]), None);
        assert_eq!(element_subscripts(&bounds, 3), Some(vec![1, 1]));
        assert_eq!(element_subscripts(&bounds, 6), None);
        let mut subscripts = [0, 0];
        let mut walked = vec![subscripts];
        while advance_subscripts(&mut subscripts, &bounds) {
            walked.push(subscripts);
        }
        assert_eq!(walked, [[0, 0], [1, 0], [0, 1], [1, 1], [0, 2], [1, 2]]);
        assert_eq!(subscripts, [0, 0]);
        let grown = vec![bounds[0], SafeArrayBound { lower: 0, count: 5 }];
        assert!((0..6).all(|i| preserved_element_index(i, &bounds, &grown) == Some(i)));
        let shrunk = vec![bounds[0], SafeArrayBound { lower: 0, count: 1 }];
        assert_eq!(preserved_element_index(1, &bounds, &shrunk), Some(1));
        assert_eq!(preserved_element_index(2, &bounds, &shrunk), None);

        let array =
            SafeArray::from_variants_nd(bounds.clone(), (0..6).map(Variant::from_i32).collect());
        assert_eq!(array.bounds(), Some(bounds.clone()));
        // SAFETY: the live descriptor has two bounds.
        let stored = unsafe { raw_bounds_slice(array.header.as_ptr()) };
        assert_eq!(stored, [bounds[1], bounds[0]]);
    }

    #[test]
    fn safe_array_tag_roundtrip_for_vector_shape() {
        let tag = ARRAY_TAG_BASE + 3;
        let array = safe_array_from_tag(tag).expect("array tag should decode");
        assert_eq!(array.len(), 3);
        assert_eq!(array.dimensions(), 1);
        assert_eq!(array.element_vartype(), VT_VARIANT_VALUE);
        assert_eq!(array_tag_from_safe_array(&array), Some(tag));
    }

    #[test]
    fn marshal_dispatch_argument_distinguishes_array_tags() {
        assert_eq!(marshal_dispatch_argument(9), 9);
        assert_eq!(marshal_dispatch_argument(ARRAY_TAG_BASE + 4), 20_004);
        assert_eq!(array_len_from_tag(ARRAY_TAG_BASE + 2), Some(2));
    }

    #[test]
    fn safe_array_from_values_preserves_owned_payload_shape() {
        let array = SafeArray::from_variants(vec![Variant::from_i32(4), Variant::from_i32(9)]);
        assert_eq!(array.dimensions(), 1);
        assert_eq!(array.len(), 2);
        assert_eq!(array.effective_len(), 2);
        assert_eq!(array.element_vartype(), VT_VARIANT_VALUE);
        assert_eq!(
            array.variant_elements(),
            Some(vec![Variant::from_i32(4), Variant::from_i32(9)])
        );
        assert_eq!(array_tag_from_safe_array(&array), Some(ARRAY_TAG_BASE + 2));
    }

    #[test]
    fn safe_array_variant_api_preserves_canonical_payload_shape() {
        let array = SafeArray::from_variants(vec![
            Variant::from_i32(4),
            Variant::from_string(BStr::from("A")),
        ]);
        let elements = array
            .variant_elements()
            .expect("variant SAFEARRAY should expose variants");
        assert_eq!(elements[0], Variant::from_i32(4));
        assert_eq!(elements[1], Variant::from_string(BStr::from("A")));
        let replaced = array
            .replace_variant_elements(vec![
                Variant::from_i32(9),
                Variant::from_string(BStr::from("B")),
            ])
            .expect("replace variant elements");
        assert_eq!(
            replaced.variant_elements(),
            Some(vec![
                Variant::from_i32(9),
                Variant::from_string(BStr::from("B"))
            ])
        );
    }

    #[test]
    fn safearray_descriptor_advertises_variant_vartype_metadata() {
        let array = SafeArray::from_variants(vec![Variant::from_i32(4)]);
        assert_eq!(array.element_vartype(), VT_VARIANT_VALUE);
        assert_eq!(
            array.feature_flags(),
            FADF_HAVEVARTYPE_VALUE | FADF_VARIANT_VALUE
        );
    }

    #[test]
    fn raw_safearray_adoption_reads_the_element_type_from_the_descriptor() {
        let array = SafeArray::from_variants(vec![Variant::from_i32(4)]);
        let raw = array.clone_raw_safearray_ptr();
        // A descriptor that names no element type (a UDT array without its layout) is
        // refused and left with its owner.
        let header = raw.cast::<RawSafeArray>();
        let features = unsafe { (*header).f_features };
        unsafe { (*header).f_features = 0 };
        assert!(unsafe { SafeArray::from_raw_safearray_owned(raw, None) }.is_none());
        unsafe { (*header).f_features = features };
        let adopted = unsafe { SafeArray::from_raw_safearray_owned(raw, None) }
            .expect("a Variant SAFEARRAY is adopted");
        assert_eq!(
            adopted.variant_elements().expect("elements"),
            vec![Variant::from_i32(4)]
        );
    }

    /// `fFeatures`, `cbElements` and the hidden bytes as Excel x64 shows them (2026-11-14,
    /// `temp/variant-layout-probe/arr6b`): Long `&H80` with vt 3 at `psa-4`, String `&H180`,
    /// Variant `&H880`, Object `&H440` with IID_IDispatch at `psa-16`, a UDT `0` with no vt,
    /// and a fixed-size array adds `FADF_STATIC | FADF_FIXEDSIZE` (`&H92`, `&H892`, `&H12`).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn descriptors_carry_the_features_and_hidden_bytes_vba_writes() {
        check_descriptors(core::mem::size_of::<usize>() as u32);
    }

    #[test]
    #[cfg(target_arch = "wasm32")]
    fn wasm_descriptors_use_win64_pointer_slots() {
        check_descriptors(8);
    }

    fn check_descriptors(pointer: u32) {
        fn hidden(array: &SafeArray) -> [u8; 16] {
            let mut out = [0u8; 16];
            unsafe {
                out.copy_from_slice(core::slice::from_raw_parts(
                    super::hidden_bytes(array.header.as_ptr()),
                    16,
                ))
            };
            out
        }
        fn cb(array: &SafeArray) -> u32 {
            unsafe { (*array.header.as_ptr()).cb_elements }
        }
        let long = SafeArray::from_typed_variants(VT_I4_VALUE, vec![Variant::from_i32(1)]).unwrap();
        assert_eq!((long.feature_flags(), cb(&long)), (0x80, 4));
        assert_eq!(hidden(&long)[12..], 3u32.to_le_bytes());
        let fixed = long.clone().with_fixed_size(true);
        assert_eq!(fixed.feature_flags(), 0x92);
        assert_eq!(fixed.with_fixed_size(false).feature_flags(), 0x80);

        let text =
            SafeArray::from_typed_variants(VT_BSTR_VALUE, vec![Variant::from_string("a")]).unwrap();
        assert_eq!((text.feature_flags(), cb(&text)), (0x180, pointer));
        assert_eq!(hidden(&text)[12..], 8u32.to_le_bytes());

        let variants = SafeArray::from_variants(vec![Variant::empty()]).with_fixed_size(true);
        assert_eq!(
            (variants.feature_flags(), cb(&variants) as usize),
            (0x892, core::mem::size_of::<Variant>())
        );

        let objects =
            SafeArray::from_typed_variants(VT_DISPATCH_VALUE, vec![Variant::nothing()]).unwrap();
        assert_eq!((objects.feature_flags(), cb(&objects)), (0x440, pointer));
        assert_eq!(
            hidden(&objects),
            [0, 4, 2, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46]
        );
        assert_eq!(objects.element_vartype(), VT_DISPATCH_VALUE);
        assert_eq!(objects.variant_element(0).unwrap(), Variant::nothing());
        assert_eq!(objects.clone().feature_flags(), 0x440);

        let (_, layout) = transactional_record_layouts();
        let records = SafeArray::from_default_records_nd(
            vec![SafeArrayBound { count: 2, lower: 0 }],
            Arc::clone(&layout),
        )
        .unwrap();
        assert_eq!(
            (records.feature_flags(), cb(&records) as usize),
            (0, layout.size())
        );
        assert_eq!(hidden(&records), [0; 16]);
        assert_eq!(records.element_vartype(), VT_RECORD_VALUE);
        assert_eq!(records.with_fixed_size(true).feature_flags(), 0x12);
    }

    #[test]
    fn fixed_size_flag_surfaces_in_feature_flags_and_survives_clone() {
        use super::FADF_FIXEDSIZE_VALUE;

        let dynamic = SafeArray::from_variants(vec![Variant::from_i32(7)]);
        assert!(!dynamic.is_fixed_size());
        assert_eq!(dynamic.feature_flags() & FADF_FIXEDSIZE_VALUE, 0);

        let fixed = SafeArray::from_variants(vec![Variant::from_i32(7)]).with_fixed_size(true);
        assert!(fixed.is_fixed_size());
        assert_eq!(
            fixed.feature_flags() & FADF_FIXEDSIZE_VALUE,
            FADF_FIXEDSIZE_VALUE
        );
        // The non-fixed FADF metadata is untouched alongside the fixed bits.
        assert_eq!(
            fixed.feature_flags(),
            dynamic.feature_flags() | FADF_FIXEDSIZE_VALUE | super::FADF_STATIC_VALUE
        );

        // The descriptor flag travels with the value copy (Variant assignment,
        // ByVal/ByRef copies all clone the SafeArray).
        let cloned = fixed.clone();
        assert!(cloned.is_fixed_size());
        assert_eq!(cloned.variant_elements(), Some(vec![Variant::from_i32(7)]));

        // Clearing the bit is observable, and a cleared array clones as dynamic.
        let recleared = cloned.with_fixed_size(false);
        assert!(!recleared.is_fixed_size());
        assert!(!recleared.clone().is_fixed_size());
    }

    #[test]
    fn vt_ui8_element_above_i64_max_reads_as_unsigned() {
        // Review row 50.
        let array = SafeArray::from_typed_variants(
            super::VT_UI8_VALUE,
            vec![Variant::from_u64(u64::MAX), Variant::from_u64(5)],
        )
        .expect("typed array");
        assert_eq!(
            array.variant_element(0).expect("read"),
            Variant::from_u64(u64::MAX)
        );
        assert_eq!(
            array.variant_element(1).expect("read"),
            Variant::from_i64(5)
        );
    }

    #[test]
    fn fixed_size_flag_travels_through_raw_descriptor_roundtrip() {
        let fixed = SafeArray::from_typed_variants(VT_I2_VALUE, vec![Variant::from_i16(3)])
            .expect("typed array")
            .with_fixed_size(true);
        let raw = fixed.clone_raw_safearray_ptr();
        let adopted = unsafe { SafeArray::from_raw_safearray_owned(raw, None) }
            .expect("OxVba-owned descriptor should adopt");
        assert!(adopted.is_fixed_size());
    }

    #[test]
    fn safe_array_from_values_nd_preserves_multi_dimensional_shape() {
        let bounds = vec![
            SafeArrayBound { lower: 1, count: 3 },
            SafeArrayBound { lower: 1, count: 2 },
        ];
        let values = vec![
            Variant::from_i32(1),
            Variant::from_i32(2),
            Variant::from_i32(3),
            Variant::from_i32(4),
            Variant::from_i32(5),
            Variant::from_i32(6),
        ];
        let array = SafeArray::from_variants_nd(bounds.clone(), values.clone());
        assert_eq!(array.dimensions(), 2);
        assert_eq!(array.len(), 6);
        assert_eq!(array.effective_len(), 6);
        assert_eq!(array.bounds().as_ref(), Some(&bounds));
        assert_eq!(array.variant_elements().as_ref(), Some(&values));
    }

    fn unit_bounds(rank: usize) -> Vec<SafeArrayBound> {
        vec![SafeArrayBound { lower: 0, count: 1 }; rank]
    }

    #[test]
    fn safe_array_dimension_layout_keeps_exact_rank_at_boundaries() {
        for rank in [1usize, 2, 60, 61, 127, 128, 254, 255, 256, 257, 1000, 65535] {
            let before = thread_live_handle_counts();
            let array =
                SafeArray::from_shape_and_variants(unit_bounds(rank), vec![Variant::from_i32(7)])
                    .unwrap_or_else(|e| panic!("rank {rank}: {e}"));
            assert_eq!(array.dimensions() as usize, rank);
            assert_eq!(array.bounds().map(|b| b.len()), Some(rank));
            let clone = array.clone();
            assert_eq!(clone.dimensions() as usize, rank);
            assert_eq!(clone, array);
            drop(clone);
            drop(array);
            assert_eq!(thread_live_handle_counts(), before, "rank {rank} drifted");
        }
    }

    #[test]
    fn safe_array_dimension_layout_rejects_oversized_rank_before_allocation() {
        let before = thread_live_handle_counts();
        let payloads = payload_allocation_events();
        for rank in [65536usize, 65537, 70000] {
            assert!(
                SafeArray::from_shape_and_variants(unit_bounds(rank), vec![Variant::from_i32(1)])
                    .is_err(),
                "rank {rank}"
            );
            assert!(
                SafeArray::from_shape(unit_bounds(rank)).is_err(),
                "rank {rank}"
            );
        }
        assert_eq!(thread_live_handle_counts(), before);
        assert_eq!(payload_allocation_events(), payloads);
    }

    #[test]
    fn safe_array_vector_exposes_descriptor_bounds() {
        let array = SafeArray::vector(5);
        assert_eq!(array.dimensions(), 1);
        assert_eq!(
            array.bounds(),
            Some(vec![SafeArrayBound { lower: 0, count: 5 }])
        );
        assert_eq!(array.variant_elements(), None);
    }

    #[test]
    fn safe_array_zeroed_typed_scalar_payload_is_materialized_and_writable() {
        let mut array = SafeArray::from_zeroed_typed_scalars_nd(
            vec![SafeArrayBound {
                lower: -1,
                count: 3,
            }],
            VT_I4_VALUE,
        )
        .expect("zeroed Long payload");
        assert_eq!(
            array.variant_elements(),
            Some(vec![
                Variant::from_i32(0),
                Variant::from_i32(0),
                Variant::from_i32(0),
            ])
        );
        array
            .set_variant_element(1, &Variant::from_i32(42))
            .expect("write zeroed payload");
        assert_eq!(array.variant_element(1), Ok(Variant::from_i32(42)));
    }

    #[test]
    fn safe_array_replace_elements_preserves_shape() {
        let shape = SafeArray::from_shape(vec![
            SafeArrayBound { lower: 1, count: 2 },
            SafeArrayBound { lower: 4, count: 2 },
        ])
        .expect("shape");
        let replaced = shape
            .replace_variant_elements(vec![
                Variant::from_i32(1),
                Variant::from_i32(2),
                Variant::from_i32(3),
                Variant::from_i32(4),
            ])
            .expect("replace");
        assert_eq!(replaced.bounds(), shape.bounds());
        assert_eq!(replaced.variant_elements().expect("elements").len(), 4);
    }

    #[test]
    fn safe_array_set_variant_element_mutates_payload_without_rebuilding_descriptor() {
        let mut array = SafeArray::from_typed_variants(
            VT_I2_VALUE,
            vec![Variant::from_i16(4), Variant::from_i16(9)],
        )
        .expect("typed array");
        let raw = array.raw_safearray_ptr();

        array
            .set_variant_element(1, &Variant::from_i16(42))
            .expect("set element");

        assert_eq!(array.raw_safearray_ptr(), raw);
        assert_eq!(
            array.variant_elements(),
            Some(vec![Variant::from_i16(4), Variant::from_i16(42)])
        );
    }

    #[test]
    fn safe_array_set_variant_element_replaces_owned_bstr_payload() {
        let mut array =
            SafeArray::from_typed_variants(VT_BSTR_VALUE, vec![Variant::from_string("before")])
                .expect("typed bstr array");
        let raw = array.raw_safearray_ptr();

        array
            .set_variant_element(0, &Variant::from_string("after"))
            .expect("set bstr element");

        assert_eq!(array.raw_safearray_ptr(), raw);
        assert_eq!(
            array.variant_elements(),
            Some(vec![Variant::from_string("after")])
        );
    }

    #[test]
    fn safe_array_set_variant_element_replaces_variant_payload() {
        let mut array = SafeArray::from_variants(vec![Variant::from_i32(1)]);
        let raw = array.raw_safearray_ptr();

        array
            .set_variant_element(0, &Variant::from_string("variant"))
            .expect("set variant element");

        assert_eq!(array.raw_safearray_ptr(), raw);
        assert_eq!(
            array.variant_elements(),
            Some(vec![Variant::from_string("variant")])
        );
    }

    #[test]
    fn native_record_safearray_stores_contiguous_record_payloads() {
        let layout = Arc::new(
            VbaRecordLayout::new(vec![VbaRecordFieldSpec::named(
                "Value",
                VbaRecordFieldKind::Long,
            )])
            .expect("layout"),
        );
        let make_record = |value: i32| {
            let mut record = VbaRecord::new_default(layout.clone()).expect("record");
            let field = record.field_handle(0).expect("record field handle");
            unsafe {
                record
                    .field_mut_ptr(&field)
                    .expect("record field pointer")
                    .cast::<i32>()
                    .write(value);
            }
            record
        };
        let mut array = SafeArray::from_vba_records_nd(
            vec![SafeArrayBound { count: 2, lower: 0 }],
            layout.clone(),
            vec![make_record(10), make_record(20)],
        )
        .expect("record array");

        // A VBA UDT array names no element type in its descriptor (Excel: fFeatures 0).
        assert_eq!(array.element_vartype(), VT_RECORD_VALUE);
        assert_eq!(array.feature_flags(), 0);
        assert!(array.vba_record_layout().is_some());
        assert_eq!(
            array
                .variant_element(1)
                .expect("element")
                .as_vba_record()
                .expect("record")
                .read_field_variant(0)
                .expect("field")
                .as_i32(),
            Some(20)
        );

        array
            .set_variant_element(1, &Variant::from_vba_record(make_record(99)))
            .expect("replace record element");
        assert_eq!(
            array.variant_elements().expect("elements")[1]
                .as_vba_record()
                .expect("record")
                .read_field_variant(0)
                .expect("field")
                .as_i32(),
            Some(99)
        );
    }

    #[test]
    #[cfg_attr(target_family = "wasm", ignore = "catches a panic")]
    fn safe_array_record_transactional_write_preserves_element_and_descriptor_until_commit() {
        let before_buffers = record_buffer_event_counts();
        {
            let (inner_layout, outer_layout) = transactional_record_layouts();
            let replacement = Variant::from_vba_record(transactional_record(
                &inner_layout,
                &outer_layout,
                "new",
                72,
            ));

            let mut successful =
                transactional_record_array(&inner_layout, &outer_layout, "old", 71);
            let descriptor_before = descriptor_fingerprint(&successful);
            take_owning_boundary_trace();
            successful
                .set_variant_element(0, &replacement)
                .expect("uninjected record SAFEARRAY replacement");
            let success_trace = take_owning_boundary_trace();
            assert!(
                !success_trace.is_empty(),
                "record SAFEARRAY replacement must expose owning boundaries"
            );
            assert_eq!(descriptor_fingerprint(&successful), descriptor_before);
            assert_transactional_record(
                &successful.variant_element(0).expect("new array element"),
                "new",
                72,
            );
            drop(successful);

            for mode in [OwningFailureMode::Error, OwningFailureMode::Panic] {
                for nth in 0..success_trace.len() {
                    let mut target =
                        transactional_record_array(&inner_layout, &outer_layout, "old", 71);
                    let descriptor_before = descriptor_fingerprint(&target);
                    let element_before = record_array_element_bytes(&target, &outer_layout);
                    inject_owning_boundary_failure(nth, mode);
                    let outcome = catch_unwind(AssertUnwindSafe(|| {
                        target.set_variant_element(0, &replacement)
                    }));
                    clear_owning_boundary_failure();
                    let failure_trace = take_owning_boundary_trace();
                    assert_eq!(
                        failure_trace.as_slice(),
                        &success_trace[..=nth],
                        "injected {mode:?} failure missed SAFEARRAY boundary {nth}"
                    );
                    match (mode, outcome) {
                        (OwningFailureMode::Error, Ok(Err(error))) => assert!(
                            error.contains("injected owning clone/allocation failure"),
                            "unexpected record SAFEARRAY error: {error}"
                        ),
                        (OwningFailureMode::Error, Err(_)) => {
                            panic!("injected record SAFEARRAY error unexpectedly unwound")
                        }
                        (OwningFailureMode::Panic, Err(_)) => {}
                        (OwningFailureMode::Error, Ok(Ok(()))) => {
                            panic!("injected record SAFEARRAY error unexpectedly committed")
                        }
                        (OwningFailureMode::Panic, Ok(result)) => {
                            panic!("injected record SAFEARRAY panic did not unwind: {result:?}")
                        }
                    }
                    assert_eq!(descriptor_fingerprint(&target), descriptor_before);
                    assert_eq!(
                        record_array_element_bytes(&target, &outer_layout),
                        element_before,
                        "record SAFEARRAY element bytes changed after {mode:?} boundary {nth}"
                    );
                    assert_transactional_record(
                        &target
                            .variant_element(0)
                            .expect("old array element after failure"),
                        "old",
                        71,
                    );
                }
            }
        }
        clear_owning_boundary_failure();
        take_owning_boundary_trace();
        let after_buffers = record_buffer_event_counts();
        assert_eq!(
            after_buffers.0 - before_buffers.0,
            after_buffers.1 - before_buffers.1,
            "record SAFEARRAY success, error, and unwind paths must balance record owners"
        );
    }

    #[test]
    #[cfg_attr(target_family = "wasm", ignore = "catches a panic")]
    fn borrowed_carrier_unwind_safety_safearray_bstr_clone_read_and_set_helpers() {
        let handles_before = thread_live_handle_counts();
        {
            let original_bytes = vec![0x41, 0x00, 0x00, 0x42, 0x7f];
            let replacement_bytes = vec![0x52, 0x00, 0x00, 0x53, 0x7e];
            let mut source = SafeArray::from_typed_variants(
                VT_BSTR_VALUE,
                vec![Variant::from_bstr_bytes(&original_bytes)],
            )
            .expect("typed BSTR SAFEARRAY");
            let descriptor = descriptor_fingerprint(&source);
            let raw = source.raw_safearray_ptr();

            for mode in [OwningFailureMode::Error, OwningFailureMode::Panic] {
                inject_owning_boundary_failure(0, mode);
                let outcome = catch_unwind(AssertUnwindSafe(|| source.variant_element(0)));
                clear_owning_boundary_failure();
                assert_eq!(take_owning_boundary_trace(), vec!["borrowed-bstr-clone"]);
                match (mode, outcome) {
                    (OwningFailureMode::Error, Ok(Err(error))) => assert!(
                        error.contains("injected owning clone/allocation failure"),
                        "unexpected typed BSTR read error: {error}"
                    ),
                    (OwningFailureMode::Panic, Err(_)) => {}
                    (OwningFailureMode::Error, Err(_)) => {
                        panic!("fallible typed BSTR read unexpectedly unwound")
                    }
                    (OwningFailureMode::Error, Ok(Ok(_))) => {
                        panic!("injected typed BSTR read unexpectedly succeeded")
                    }
                    (OwningFailureMode::Panic, Ok(result)) => {
                        panic!("injected typed BSTR read panic did not unwind: {result:?}")
                    }
                }
                assert_borrowed_bstr_array_source(&source, &descriptor, &original_bytes);

                // Failure zero happens after the ManuallyDrop raw-descriptor view
                // exists; failure one reaches the nested destructor-free BSTR view.
                for nth in 0..=1 {
                    inject_owning_boundary_failure(nth, mode);
                    let outcome = catch_unwind(AssertUnwindSafe(|| {
                        // SAFETY: `raw` is the live descriptor owned by `source`.
                        unsafe { SafeArray::raw_safearray_variant_element(raw, None, 0) }
                    }));
                    clear_owning_boundary_failure();
                    let expected_trace = if nth == 0 {
                        vec!["borrowed-safearray-variant-read"]
                    } else {
                        vec!["borrowed-safearray-variant-read", "borrowed-bstr-clone"]
                    };
                    assert_eq!(take_owning_boundary_trace(), expected_trace);
                    match (mode, outcome) {
                        (OwningFailureMode::Error, Ok(Err(error))) => assert!(
                            error.contains("injected owning clone/allocation failure"),
                            "unexpected raw typed BSTR read error: {error}"
                        ),
                        (OwningFailureMode::Panic, Err(_)) => {}
                        (OwningFailureMode::Error, Err(_)) => {
                            panic!("fallible raw typed BSTR read unexpectedly unwound")
                        }
                        (OwningFailureMode::Error, Ok(Ok(_))) => {
                            panic!("injected raw typed BSTR read unexpectedly succeeded")
                        }
                        (OwningFailureMode::Panic, Ok(result)) => {
                            panic!("injected raw typed BSTR read panic did not unwind: {result:?}")
                        }
                    }
                    assert_borrowed_bstr_array_source(&source, &descriptor, &original_bytes);
                }

                // A clone allocates the descriptor and payload, then copies each element.
                let clone_trace = [
                    "borrowed-safearray-clone",
                    "safearray-header-adoption",
                    "safearray-intrinsic-payload-allocation",
                    "safearray-intrinsic-element-clone",
                    "borrowed-bstr-clone",
                ];
                for nth in 0..clone_trace.len() {
                    inject_owning_boundary_failure(nth, mode);
                    let outcome = catch_unwind(AssertUnwindSafe(|| {
                        // SAFETY: `raw` remains a live shared descriptor for this clone.
                        unsafe { SafeArray::try_clone_from_raw_safearray(raw, None) }
                    }));
                    clear_owning_boundary_failure();
                    let expected_trace = clone_trace[..=nth].to_vec();
                    assert_eq!(take_owning_boundary_trace(), expected_trace);
                    match (mode, outcome) {
                        (OwningFailureMode::Error, Ok(Err(error))) => assert!(
                            error.contains("injected owning clone/allocation failure"),
                            "unexpected raw SAFEARRAY clone error: {error}"
                        ),
                        (OwningFailureMode::Panic, Err(_)) => {}
                        (OwningFailureMode::Error, Err(_)) => {
                            panic!("fallible raw SAFEARRAY clone unexpectedly unwound")
                        }
                        (OwningFailureMode::Error, Ok(Ok(_))) => {
                            panic!("injected raw SAFEARRAY clone unexpectedly succeeded")
                        }
                        (OwningFailureMode::Panic, Ok(result)) => {
                            panic!("injected raw SAFEARRAY clone panic did not unwind: {result:?}")
                        }
                    }
                    assert_borrowed_bstr_array_source(&source, &descriptor, &original_bytes);
                }

                let replacement = Variant::from_bstr_bytes(&replacement_bytes);
                for nth in 0..=1 {
                    inject_owning_boundary_failure(nth, mode);
                    let outcome = catch_unwind(AssertUnwindSafe(|| {
                        // SAFETY: `raw` is the live, exclusively borrowed descriptor
                        // owned by `source` throughout this mutation attempt.
                        unsafe {
                            SafeArray::set_raw_safearray_variant_element(raw, None, 0, &replacement)
                        }
                    }));
                    clear_owning_boundary_failure();
                    let expected_trace = if nth == 0 {
                        vec!["borrowed-safearray-variant-set"]
                    } else {
                        vec!["borrowed-safearray-variant-set", "borrowed-bstr-clone"]
                    };
                    assert_eq!(take_owning_boundary_trace(), expected_trace);
                    match (mode, outcome) {
                        (OwningFailureMode::Error, Ok(Err(error))) => assert!(
                            error.contains("injected owning clone/allocation failure"),
                            "unexpected raw SAFEARRAY set error: {error}"
                        ),
                        (OwningFailureMode::Panic, Err(_)) => {}
                        (OwningFailureMode::Error, Err(_)) => {
                            panic!("fallible raw SAFEARRAY set unexpectedly unwound")
                        }
                        (OwningFailureMode::Error, Ok(Ok(()))) => {
                            panic!("injected raw SAFEARRAY set unexpectedly committed")
                        }
                        (OwningFailureMode::Panic, Ok(result)) => {
                            panic!("injected raw SAFEARRAY set panic did not unwind: {result:?}")
                        }
                    }
                    assert_borrowed_bstr_array_source(&source, &descriptor, &original_bytes);
                    assert_eq!(replacement.string_bytes(), Some(replacement_bytes.clone()));
                    take_owning_boundary_trace();
                }
            }

            source
                .set_variant_element(0, &Variant::from_bstr_bytes(&replacement_bytes))
                .expect("source remains mutable after injected failures");
            assert_eq!(
                source
                    .variant_element(0)
                    .expect("replacement read")
                    .string_bytes(),
                Some(replacement_bytes)
            );
            take_owning_boundary_trace();
        }
        clear_owning_boundary_failure();
        take_owning_boundary_trace();
        assert_eq!(
            thread_live_handle_counts(),
            handles_before,
            "SAFEARRAY BSTR clone/read/set failures and final drops must balance"
        );
    }

    #[test]
    #[cfg_attr(target_family = "wasm", ignore = "catches a panic")]
    fn borrowed_carrier_unwind_safety_safearray_scalar_and_composite_raw_helpers() {
        let handles_before = thread_live_handle_counts();
        {
            let mut scalars = SafeArray::from_typed_variants(
                VT_I4_VALUE,
                vec![Variant::from_i32(17), Variant::from_i32(29)],
            )
            .expect("typed I4 SAFEARRAY");
            let scalar_descriptor = descriptor_fingerprint(&scalars);
            let scalar_raw = scalars.raw_safearray_ptr();

            for mode in [OwningFailureMode::Error, OwningFailureMode::Panic] {
                inject_owning_boundary_failure(0, mode);
                let read = catch_unwind(AssertUnwindSafe(|| {
                    // SAFETY: the descriptor remains live and shared for this read.
                    unsafe { SafeArray::raw_safearray_i32_element(scalar_raw, 1) }
                }));
                clear_owning_boundary_failure();
                assert_eq!(
                    take_owning_boundary_trace(),
                    vec!["borrowed-safearray-i32-read"]
                );
                match (mode, read) {
                    (OwningFailureMode::Error, Ok(Err(error))) => assert!(
                        error.contains("injected owning clone/allocation failure"),
                        "unexpected raw I4 read error: {error}"
                    ),
                    (OwningFailureMode::Panic, Err(_)) => {}
                    (OwningFailureMode::Error, Err(_)) => {
                        panic!("fallible raw I4 read unexpectedly unwound")
                    }
                    (OwningFailureMode::Error, Ok(Ok(_))) => {
                        panic!("injected raw I4 read unexpectedly succeeded")
                    }
                    (OwningFailureMode::Panic, Ok(result)) => {
                        panic!("injected raw I4 read panic did not unwind: {result:?}")
                    }
                }
                assert_eq!(descriptor_fingerprint(&scalars), scalar_descriptor);
                assert_eq!(scalars.i32_element(1), Ok(Some(29)));

                inject_owning_boundary_failure(0, mode);
                let set = catch_unwind(AssertUnwindSafe(|| {
                    // SAFETY: the descriptor is exclusively borrowed through
                    // `scalars` for this attempted mutation.
                    unsafe { SafeArray::set_raw_safearray_i32_element(scalar_raw, 1, 99) }
                }));
                clear_owning_boundary_failure();
                assert_eq!(
                    take_owning_boundary_trace(),
                    vec!["borrowed-safearray-i32-set"]
                );
                match (mode, set) {
                    (OwningFailureMode::Error, Ok(Err(error))) => assert!(
                        error.contains("injected owning clone/allocation failure"),
                        "unexpected raw I4 set error: {error}"
                    ),
                    (OwningFailureMode::Panic, Err(_)) => {}
                    (OwningFailureMode::Error, Err(_)) => {
                        panic!("fallible raw I4 set unexpectedly unwound")
                    }
                    (OwningFailureMode::Error, Ok(Ok(_))) => {
                        panic!("injected raw I4 set unexpectedly committed")
                    }
                    (OwningFailureMode::Panic, Ok(result)) => {
                        panic!("injected raw I4 set panic did not unwind: {result:?}")
                    }
                }
                assert_eq!(descriptor_fingerprint(&scalars), scalar_descriptor);
                assert_eq!(scalars.i32_element(1), Ok(Some(29)));

                inject_owning_boundary_failure(0, mode);
                let bounds = catch_unwind(AssertUnwindSafe(|| {
                    // SAFETY: the descriptor remains live and shared for this query.
                    unsafe { SafeArray::raw_safearray_bounds_len(scalar_raw) }
                }));
                clear_owning_boundary_failure();
                assert_eq!(
                    take_owning_boundary_trace(),
                    vec!["borrowed-safearray-bounds"]
                );
                match (mode, bounds) {
                    (OwningFailureMode::Error, Ok(None)) => {}
                    (OwningFailureMode::Panic, Err(_)) => {}
                    (OwningFailureMode::Error, Err(_)) => {
                        panic!("fallible raw bounds query unexpectedly unwound")
                    }
                    (OwningFailureMode::Error, Ok(Some(result))) => {
                        panic!("injected raw bounds error returned a value: {result:?}")
                    }
                    (OwningFailureMode::Panic, Ok(result)) => {
                        panic!("injected raw bounds panic did not unwind: {result:?}")
                    }
                }
                assert_eq!(descriptor_fingerprint(&scalars), scalar_descriptor);
                assert_eq!(scalars.i32_element(1), Ok(Some(29)));
            }
            scalars
                .set_i32_element(1, 31)
                .expect("post-failure scalar mutation");
            assert_eq!(scalars.i32_element(1), Ok(Some(31)));

            let (inner_layout, outer_layout) = transactional_record_layouts();
            let composite = SafeArray::from_variants(vec![
                Variant::from_string("composite text"),
                Variant::from_object_ref(ObjectRef::from_compat_identity(631)),
                Variant::from_safearray(SafeArray::from_variants(vec![Variant::from_string(
                    "nested array text",
                )])),
                Variant::from_vba_record(transactional_record(
                    &inner_layout,
                    &outer_layout,
                    "composite record",
                    632,
                )),
            ]);
            let composite_descriptor = descriptor_fingerprint(&composite);
            let composite_raw = composite.raw_safearray_ptr();
            for mode in [OwningFailureMode::Error, OwningFailureMode::Panic] {
                inject_owning_boundary_failure(0, mode);
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    // SAFETY: `composite` owns this live descriptor throughout.
                    unsafe { SafeArray::try_clone_from_raw_safearray(composite_raw, None) }
                }));
                clear_owning_boundary_failure();
                assert_eq!(
                    take_owning_boundary_trace(),
                    vec!["borrowed-safearray-clone"]
                );
                match (mode, outcome) {
                    (OwningFailureMode::Error, Ok(Err(error))) => assert!(
                        error.contains("injected owning clone/allocation failure"),
                        "unexpected composite raw-clone error: {error}"
                    ),
                    (OwningFailureMode::Panic, Err(_)) => {}
                    (OwningFailureMode::Error, Err(_)) => {
                        panic!("fallible composite raw clone unexpectedly unwound")
                    }
                    (OwningFailureMode::Error, Ok(Ok(_))) => {
                        panic!("injected composite raw clone unexpectedly succeeded")
                    }
                    (OwningFailureMode::Panic, Ok(result)) => {
                        panic!("injected composite raw-clone panic did not unwind: {result:?}")
                    }
                }
                assert_eq!(descriptor_fingerprint(&composite), composite_descriptor);
                let values = composite
                    .variant_elements()
                    .expect("composite source remains readable");
                assert_eq!(
                    values[0].as_bstr().expect("String value").as_str(),
                    "composite text"
                );
                assert_eq!(
                    values[1]
                        .as_object_ref()
                        .expect("Object value")
                        .compat_identity(),
                    631
                );
                assert_eq!(
                    values[2]
                        .safearray_element(0)
                        .expect("nested SAFEARRAY")
                        .expect("nested element")
                        .as_bstr()
                        .expect("nested String")
                        .as_str(),
                    "nested array text"
                );
                assert_transactional_record(&values[3], "composite record", 632);
                take_owning_boundary_trace();
            }
        }
        clear_owning_boundary_failure();
        take_owning_boundary_trace();
        assert_eq!(
            thread_live_handle_counts(),
            handles_before,
            "scalar/composite raw-helper failures and final drops must balance every carrier"
        );
    }

    #[test]
    #[cfg_attr(target_family = "wasm", ignore = "catches a panic")]
    fn safe_array_payload_transactional_construction_cleans_prefix_and_header_failures() {
        let (inner_layout, outer_layout) = transactional_record_layouts();

        assert_payload_constructor_sweep(
            "record payload",
            || {
                vec![
                    transactional_record(&inner_layout, &outer_layout, "first", 81),
                    transactional_record(&inner_layout, &outer_layout, "second", 82),
                ]
            },
            |values| {
                SafeArray::from_vba_records_nd(
                    vec![SafeArrayBound {
                        count: 2,
                        lower: -1,
                    }],
                    Arc::clone(&outer_layout),
                    values,
                )
            },
            "safearray-record-element-clone",
            2,
        );

        assert_payload_constructor_sweep(
            "intrinsic Variant payload",
            || {
                vec![
                    Variant::from_string("prefix BSTR"),
                    Variant::from_object_ref(ObjectRef::from_compat_identity(91)),
                    Variant::from_safearray(SafeArray::from_variants(vec![
                        Variant::from_string("nested SAFEARRAY BSTR"),
                        Variant::from_object_ref(ObjectRef::from_compat_identity(92)),
                    ])),
                    Variant::from_vba_record(transactional_record(
                        &inner_layout,
                        &outer_layout,
                        "record Variant",
                        93,
                    )),
                ]
            },
            |values| {
                SafeArray::from_shape_and_variants(
                    vec![SafeArrayBound { count: 4, lower: 3 }],
                    values,
                )
            },
            "safearray-intrinsic-element-clone",
            4,
        );

        clear_owning_boundary_failure();
        take_owning_boundary_trace();
    }

    #[test]
    fn safe_array_variant_element_reads_one_typed_payload_slot() {
        let array = SafeArray::from_typed_variants(
            VT_I2_VALUE,
            vec![
                Variant::from_i16(4),
                Variant::from_i16(9),
                Variant::from_i16(16),
            ],
        )
        .expect("typed array");

        assert_eq!(
            array.variant_element(1).expect("element"),
            Variant::from_i16(9)
        );
        assert_eq!(
            array.variant_element(3).expect_err("out of range"),
            "SAFEARRAY index 3 out of range for length 3"
        );
    }

    #[test]
    fn safe_array_variant_element_reads_owned_bstr_payload_slot() {
        let array = SafeArray::from_typed_variants(
            VT_BSTR_VALUE,
            vec![
                Variant::from_string("first"),
                Variant::from_string("second"),
            ],
        )
        .expect("typed bstr array");

        assert_eq!(
            array.variant_element(1).expect("element"),
            Variant::from_string("second")
        );
    }

    #[test]
    fn typed_i2_safearray_preserves_intrinsic_element_vartype() {
        let array = SafeArray::from_typed_variants(
            VT_I2_VALUE,
            vec![Variant::from_i16(4), Variant::from_i16(9)],
        )
        .expect("typed array");
        assert_eq!(array.element_vartype(), VT_I2_VALUE);
        assert_eq!(array.feature_flags(), FADF_HAVEVARTYPE_VALUE);
        assert_eq!(
            array.variant_elements(),
            Some(vec![Variant::from_i16(4), Variant::from_i16(9)])
        );
    }

    #[test]
    fn safearray_descriptor_advertises_special_typed_element_metadata() {
        let bstr = SafeArray::from_typed_variants(
            VT_BSTR_VALUE,
            vec![Variant::from_string(BStr::from("Alpha"))],
        )
        .expect("typed bstr array");
        assert_eq!(
            bstr.feature_flags(),
            FADF_HAVEVARTYPE_VALUE | FADF_BSTR_VALUE
        );

        let dispatch = SafeArray::from_typed_variants(
            VT_DISPATCH_VALUE,
            vec![Variant::from_object_ref(ObjectRef::from_compat_identity(
                41,
            ))],
        )
        .expect("typed dispatch array");
        assert_eq!(
            dispatch.feature_flags(),
            super::FADF_HAVEIID_VALUE | FADF_DISPATCH_VALUE
        );

        let unknown = SafeArray::from_typed_variants(
            VT_UNKNOWN_VALUE,
            vec![Variant::from_object_ref(ObjectRef::from_compat_identity(
                77,
            ))],
        )
        .expect("typed unknown array");
        assert_eq!(
            unknown.feature_flags(),
            super::FADF_HAVEIID_VALUE | FADF_UNKNOWN_VALUE
        );
        assert_eq!(
            dispatch.iid(),
            Some(crate::com::IID_IDISPATCH.to_le_bytes())
        );
        assert_eq!(unknown.iid(), Some(crate::com::IID_IUNKNOWN.to_le_bytes()));
        assert_eq!(bstr.iid(), None);

        let custom_iid = crate::com::IID_VBA_COLLECTION.to_le_bytes();
        let mut classed =
            SafeArray::from_typed_variants(VT_DISPATCH_VALUE, vec![Variant::nothing()])
                .expect("typed dispatch array")
                .with_iid(custom_iid);
        assert_eq!(classed.iid(), Some(custom_iid));
        assert_eq!(classed.clone().iid(), Some(custom_iid));

        let mut other_same = SafeArray::from_typed_variants(
            VT_DISPATCH_VALUE,
            vec![Variant::nothing(), Variant::nothing()],
        )
        .expect("typed dispatch array")
        .with_iid(custom_iid);
        assert!(classed.swap_storage(&mut other_same));
        assert_eq!(classed.iid(), Some(custom_iid));
        assert_eq!(classed.len(), 2);

        let mut other_diff =
            SafeArray::from_typed_variants(VT_DISPATCH_VALUE, vec![Variant::nothing()])
                .expect("typed dispatch array");
        assert!(!classed.swap_storage(&mut other_diff));
    }

    #[test]
    fn typed_safearray_variant_elements_preserve_intrinsic_carriers_before_projection() {
        let array = SafeArray::from_typed_variants(
            VT_I2_VALUE,
            vec![Variant::from_i16(4), Variant::from_i16(9)],
        )
        .expect("typed array");

        assert_eq!(
            array.variant_elements().expect("variant elements"),
            vec![Variant::from_i16(4), Variant::from_i16(9)]
        );
    }

    #[test]
    fn typed_safearray_variant_construction_encodes_intrinsic_carriers_directly() {
        let array = SafeArray::from_typed_variants(
            VT_I2_VALUE,
            vec![Variant::from_i16(4), Variant::from_i16(9)],
        )
        .expect("typed array from Variants");

        assert_eq!(array.element_vartype(), VT_I2_VALUE);
        assert_eq!(
            array.variant_elements().expect("variant elements"),
            vec![Variant::from_i16(4), Variant::from_i16(9)]
        );
    }

    #[test]
    fn typed_exact_safearray_carriers_preserve_intrinsic_payloads() {
        let currency = SafeArray::from_typed_variants(
            VT_CY_VALUE,
            vec![Variant::from_currency_scaled_i64(-42_500)],
        )
        .expect("typed currency array");
        assert_eq!(
            currency.variant_elements().expect("currency elements")[0].as_currency_scaled_i64(),
            Some(-42_500)
        );

        let decimal_value = Decimal96::from_parts(123_450, 0, 0, 3, true);
        let decimal = SafeArray::from_typed_variants(
            VT_DECIMAL_VALUE,
            vec![Variant::from_decimal96(decimal_value)],
        )
        .expect("typed decimal array");
        assert_eq!(
            decimal.variant_elements().expect("decimal elements")[0].as_decimal96(),
            Some(decimal_value)
        );

        let date =
            SafeArray::from_typed_variants(VT_DATE_VALUE, vec![Variant::from_date_f64(46_081.25)])
                .expect("typed date array");
        assert_eq!(
            date.variant_elements().expect("date elements")[0].as_date_f64(),
            Some(46_081.25)
        );

        let boolean = SafeArray::from_typed_variants(VT_BOOL_VALUE, vec![Variant::from_bool(true)])
            .expect("typed bool array");
        assert_eq!(
            boolean.variant_elements().expect("bool elements")[0].as_bool(),
            Some(true)
        );
    }

    #[test]
    fn joined_text_reads_each_string_slot() {
        let array = SafeArray::from_typed_variants(
            VT_BSTR_VALUE,
            ["12", ".", "5 x"].map(Variant::from_string).into(),
        )
        .unwrap();
        assert_eq!(
            array.joined_text(&[]).unwrap().unwrap(),
            BStr::from("12.5 x")
        );
    }

    #[test]
    fn typed_bstr_safearray_roundtrips_strings_without_variant_normalization() {
        let array = SafeArray::from_typed_variants(
            VT_BSTR_VALUE,
            vec![
                Variant::from_string(BStr::from("Alpha")),
                Variant::from_string(BStr::from("Beta")),
            ],
        )
        .expect("typed bstr array");
        assert_eq!(array.element_vartype(), VT_BSTR_VALUE);
        assert_eq!(
            array.variant_elements(),
            Some(vec![
                Variant::from_string(BStr::from("Alpha")),
                Variant::from_string(BStr::from("Beta")),
            ])
        );
    }

    #[test]
    fn typed_dispatch_safearray_preserves_intrinsic_object_payloads() {
        let object = ObjectRef::from_compat_identity(41);
        let array = SafeArray::from_typed_variants(
            VT_DISPATCH_VALUE,
            vec![Variant::from_object_ref(object.clone())],
        )
        .expect("typed dispatch array");
        assert_eq!(array.element_vartype(), VT_DISPATCH_VALUE);
        let elements = array.variant_elements().expect("typed dispatch elements");
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0], Variant::from_object_ref(object));
    }

    #[test]
    fn typed_unknown_safearray_preserves_intrinsic_object_payloads() {
        let object = ObjectRef::from_compat_identity(77);
        let array = SafeArray::from_typed_variants(
            VT_UNKNOWN_VALUE,
            vec![Variant::from_object_ref(object.clone())],
        )
        .expect("typed unknown array");
        assert_eq!(array.element_vartype(), VT_UNKNOWN_VALUE);
        let elements = array.variant_elements().expect("typed unknown elements");
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0], Variant::from_object_ref(object));
    }
}

#[cfg(test)]
mod proptests {
    use super::{ARRAY_TAG_BASE, ARRAY_TAG_LIMIT, array_tag_from_safe_array, safe_array_from_tag};
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn prop_safe_array_tag_roundtrip(len in 0..=1_000_000usize) {
            let tag = ARRAY_TAG_BASE + len as i32;
            prop_assert!((ARRAY_TAG_BASE..=ARRAY_TAG_LIMIT).contains(&tag));

            let array = safe_array_from_tag(tag)
                .expect("tag in valid range should decode to SafeArray");
            prop_assert_eq!(array.len(), len);
            prop_assert_eq!(array.dimensions(), 1);

            let recovered_tag = array_tag_from_safe_array(&array)
                .expect("decoded SafeArray should encode back to a tag");
            prop_assert_eq!(recovered_tag, tag);
        }
    }
}

/// The storage index of `subscripts` (absolute, declared order) in an array with `bounds`
/// (declared order). Elements are stored first dimension fastest, as VBA and oleaut32 store
/// them: in `a(0 To 1, 0 To 2)`, `a(1, 0)` is element 1 and `a(0, 1)` element 2. `None` when
/// the rank differs or a subscript is outside its dimension (VBA error 9).
pub fn element_index(bounds: &[SafeArrayBound], subscripts: &[i64]) -> Option<usize> {
    if bounds.len() != subscripts.len() {
        return None;
    }
    let mut index = 0usize;
    let mut stride = 1usize;
    for (bound, &subscript) in bounds.iter().zip(subscripts) {
        let offset = subscript.checked_sub(i64::from(bound.lower))?;
        if offset < 0 || offset >= i64::from(bound.count) {
            return None;
        }
        index = index.checked_add(usize::try_from(offset).ok()?.checked_mul(stride)?)?;
        stride = stride.checked_mul(bound.count as usize)?;
    }
    Some(index)
}

/// The absolute subscripts (declared order) of storage element `index`; the inverse of
/// [`element_index`]. `None` when `index` is past the last element.
pub fn element_subscripts(bounds: &[SafeArrayBound], mut index: usize) -> Option<Vec<i64>> {
    let mut subscripts = Vec::with_capacity(bounds.len());
    for bound in bounds {
        let count = bound.count as usize;
        if count == 0 {
            return None;
        }
        subscripts.push(i64::from(bound.lower) + (index % count) as i64);
        index /= count;
    }
    (index == 0).then_some(subscripts)
}

/// Step absolute subscripts (declared order) to the next element in storage order, first
/// dimension fastest; the order `SafeArrayGetElement` tuples must follow to pair with storage
/// indices. Returns `false`, with every subscript back at its lower bound, after the last
/// element.
pub fn advance_subscripts(subscripts: &mut [i32], bounds: &[SafeArrayBound]) -> bool {
    for (subscript, bound) in subscripts.iter_mut().zip(bounds) {
        let next = i64::from(*subscript) + 1;
        if next < i64::from(bound.lower) + i64::from(bound.count)
            && let Ok(next) = i32::try_from(next)
        {
            *subscript = next;
            return true;
        }
        *subscript = bound.lower;
    }
    false
}

/// Where element `old_index` of an array with `old_bounds` lands after `ReDim Preserve` to
/// `new_bounds` (same rank), keeping its subscripts; `None` when the new bounds drop it.
/// Since VBA only lets `ReDim Preserve` change the last dimension's upper bound, the
/// surviving elements keep their storage index.
pub fn preserved_element_index(
    old_index: usize,
    old_bounds: &[SafeArrayBound],
    new_bounds: &[SafeArrayBound],
) -> Option<usize> {
    element_index(new_bounds, &element_subscripts(old_bounds, old_index)?)
}
