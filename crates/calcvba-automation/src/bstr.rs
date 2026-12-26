use core::ptr::NonNull;

#[cfg(all(target_os = "windows", not(miri)))]
use windows_sys::Win32::Foundation::{
    SysAllocStringByteLen, SysAllocStringLen, SysFreeString, SysStringByteLen,
};

#[cfg(any(not(target_os = "windows"), miri))]
const BSTR_PREFIX_BYTES: usize = core::mem::size_of::<u32>();
const BSTR_UNIT_BYTES: usize = core::mem::size_of::<u16>();

#[cfg(any(not(target_os = "windows"), miri))]
thread_local! {
    /// Whether VBA has built a string on this thread since [`take_built_on_thread`] last asked.
    static BUILT_ON_THREAD: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

/// Record a VBA string operation even when the backend reuses existing storage.
/// The next portable Declare samples this in the same way as a BSTR allocation.
#[inline]
pub fn record_string_build() {
    #[cfg(any(not(target_os = "windows"), miri))]
    BUILT_ON_THREAD.set(true);
}

/// Whether VBA built a string since the last call, which forgets it.
///
/// Excel reads `Err.LastDllError` 0 after a `Declare` call that leaves the thread's last error
/// alone when VBA built a string between `SetLastError 5` and the call, and 5 when it built
/// none (vbe2, Excel 16.0.20625: a concatenation, `CStr` of a Variant, a String argument's ANSI
/// copy). On Windows the strings come from the system's allocator and the thread's own last
/// error says so; the emulated last error of the other hosts asks here.
pub fn take_built_on_thread() -> bool {
    #[cfg(any(not(target_os = "windows"), miri))]
    {
        BUILT_ON_THREAD.replace(false)
    }
    #[cfg(all(target_os = "windows", not(miri)))]
    {
        false
    }
}

/// Runs `copy`, which copies values VBA already holds (a library call's arguments), and forgets
/// the strings it allocated: they are not strings VBA built, so [`take_built_on_thread`]
/// answers after it as it would have before.
pub fn copying_arguments<T>(copy: impl FnOnce() -> T) -> T {
    #[cfg(any(not(target_os = "windows"), miri))]
    {
        let built = BUILT_ON_THREAD.get();
        let copied = copy();
        BUILT_ON_THREAD.set(built);
        copied
    }
    #[cfg(all(target_os = "windows", not(miri)))]
    {
        copy()
    }
}

#[repr(transparent)]
pub struct BStr {
    raw: Option<NonNull<u16>>,
}

/// Shared view of a raw BSTR whose allocation remains owned elsewhere.
///
/// This type has no destructor and therefore cannot free `raw`, including when
/// cloning the payload returns an error or unwinds. Construction is unsafe so
/// the caller must tie `'a` to the lifetime of the actual source owner.
pub(crate) struct BorrowedBStr<'a> {
    raw: *mut u16,
    _source: core::marker::PhantomData<&'a BStr>,
}

impl BorrowedBStr<'_> {
    pub(crate) fn clone_raw_bstr(&self) -> Result<*mut u16, String> {
        crate::vba_record::owning_boundary("borrowed-bstr-clone")?;
        // SAFETY: BorrowedBStr construction requires `raw` to remain null or a
        // live BSTR for this view's lifetime; cloning does not consume it.
        unsafe { clone_raw_bstr(self.raw) }
    }

    pub(crate) fn try_to_owned(&self) -> Result<BStr, String> {
        let raw = self.clone_raw_bstr()?;
        // SAFETY: `clone_raw_bstr` returns null or one fresh allocation whose
        // ownership transfers directly into the returned BStr.
        Ok(unsafe { BStr::from_raw_bstr(raw) })
    }
}

/// Construct a destructor-free shared view over a raw BSTR carrier.
///
/// # Safety
/// `raw` must be null or point to a live BSTR that remains owned and allocated
/// for the complete returned lifetime `'a`.
pub(crate) unsafe fn borrow_raw_bstr<'a>(raw: *mut u16) -> BorrowedBStr<'a> {
    BorrowedBStr {
        raw,
        _source: core::marker::PhantomData,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedBStrCore {
    len_bytes: u32,
    units_with_nul: Box<[u16]>,
}

impl OwnedBStrCore {
    pub fn from_utf8(text: &str) -> Self {
        BStr::from(text).owned_core()
    }

    pub fn from_utf16_lossy(units: &[u16]) -> Self {
        BStr::from_utf16_lossy(units).owned_core()
    }

    pub fn len_bytes(&self) -> u32 {
        self.len_bytes
    }

    pub fn len_code_units(&self) -> usize {
        self.units_with_nul.len().saturating_sub(1)
    }

    pub fn payload_units(&self) -> &[u16] {
        &self.units_with_nul[..self.len_code_units()]
    }

    pub fn payload_units_with_nul(&self) -> &[u16] {
        &self.units_with_nul
    }

    pub fn payload_ptr(&self) -> *const u16 {
        self.units_with_nul.as_ptr()
    }

    pub fn to_utf8_lossy(&self) -> String {
        text_of_units(self.payload_units())
    }
}

impl BStr {
    /// `vbNullString`: no allocation (`StrPtr` 0).
    pub const fn null() -> Self {
        Self { raw: None }
    }

    pub fn empty() -> Self {
        Self::from_utf16_units(&[]).expect("zero-length BSTR allocation should succeed")
    }

    pub fn from_utf16_lossy(units: &[u16]) -> Self {
        let text = text_of_units(units);
        let units = text.encode_utf16().collect::<Vec<_>>();
        Self::from_utf16_units(&units).expect("BSTR payload length should fit in u32 byte count")
    }

    pub fn from_utf16_units(units: &[u16]) -> Result<Self, String> {
        Ok(Self {
            raw: NonNull::new(alloc_raw_bstr_from_units(units)?),
        })
    }

    /// `count` texts with `between` between them; `text` gives the one at an index, always the
    /// same for the same index.
    pub(crate) fn joined<'a>(
        count: usize,
        between: &[u16],
        text: impl Fn(usize) -> &'a [u16],
    ) -> Result<Self, String> {
        let gaps = between.len().checked_mul(count.saturating_sub(1));
        let total = (0..count)
            .try_fold(gaps.unwrap_or(usize::MAX), |total, index| {
                total.checked_add(text(index).len())
            })
            .ok_or_else(|| "BSTR payload size overflow".to_string())?;
        // SAFETY: the texts and what is between them are the units counted above, and the
        // check in the loop keeps them inside the room whatever `text` answers.
        let raw = unsafe {
            alloc_raw_bstr_filled(total, |to| {
                let mut at = 0;
                let mut push = |units: &[u16]| {
                    assert!(units.len() <= total - at, "a text changed its length");
                    core::ptr::copy_nonoverlapping(units.as_ptr(), to.add(at), units.len());
                    at += units.len();
                };
                for index in 0..count {
                    if index != 0 {
                        push(between);
                    }
                    push(text(index));
                }
                assert!(at == total, "a text changed its length");
            })
        }?;
        Ok(Self {
            raw: NonNull::new(raw),
        })
    }

    pub fn from_utf16_concat(a: &[u16], b: &[u16]) -> Result<Self, String> {
        Ok(Self {
            raw: NonNull::new(alloc_raw_bstr_from_units_pair(a, b)?),
        })
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        Ok(Self {
            raw: NonNull::new(alloc_raw_bstr_from_bytes(bytes)?),
        })
    }

    /// Construct a BSTR wrapper from an owned raw BSTR pointer.
    ///
    /// # Safety
    ///
    /// `raw` must either be null or point to a valid BSTR allocation owned by
    /// the caller. After this call, the returned `BStr` owns the pointer and
    /// will free it on drop.
    pub unsafe fn from_raw_bstr(raw: *mut u16) -> Self {
        Self {
            raw: NonNull::new(raw),
        }
    }

    pub fn raw_bstr(&self) -> *mut u16 {
        self.raw
            .map(NonNull::as_ptr)
            .unwrap_or(core::ptr::null_mut())
    }

    pub fn into_raw_bstr(mut self) -> *mut u16 {
        self.raw
            .take()
            .map(NonNull::as_ptr)
            .unwrap_or(core::ptr::null_mut())
    }

    /// Clone a borrowed raw BSTR without ever constructing a destructor-bearing
    /// owner over the source allocation.
    /// # Safety
    /// raw is null or a live BSTR allocation that remains owned through this call.
    pub unsafe fn clone_from_raw_bstr(raw: *mut u16) -> Result<Self, String> {
        // SAFETY: the caller retains the source; this produces a fresh allocation.
        let copy = unsafe { clone_raw_bstr(raw) }?;
        // SAFETY: consume exactly the fresh allocation returned by the clone.
        Ok(unsafe { Self::from_raw_bstr(copy) })
    }

    pub fn clone_raw_bstr(&self) -> Result<*mut u16, String> {
        // SAFETY: `self.raw_bstr()` is either null (the helper returns null for null) or
        // the live BSTR allocation this `BStr` owns until drop, which is exactly the
        // contract `clone_raw_bstr` requires.
        unsafe { clone_raw_bstr(self.raw_bstr()) }
    }

    pub fn as_str(&self) -> String {
        text_of_units(self.payload_units())
    }

    pub fn into_string(self) -> String {
        self.as_str()
    }

    pub fn len(&self) -> usize {
        self.as_str().len()
    }

    pub fn is_empty(&self) -> bool {
        self.raw.is_none() || self.utf16_len() == 0
    }

    pub fn to_utf16_units(&self) -> Vec<u16> {
        self.payload_units().to_vec()
    }

    pub fn utf16_len(&self) -> usize {
        // SAFETY: `self.raw_bstr()` is either null (the helper returns 0 for null) or the
        // live BSTR this `BStr` owns until drop, so its byte-length prefix at ptr-4
        // (SysStringLen on Windows) is readable.
        unsafe { raw_bstr_len_units(self.raw_bstr()) }
    }

    pub fn byte_len(&self) -> u32 {
        // SAFETY: `self.raw_bstr()` is either null (the helper returns 0 for null) or the
        // live BSTR this `BStr` owns until drop, so its byte-length prefix at ptr-4
        // (SysStringLen on Windows) is readable.
        unsafe { raw_bstr_len_bytes(self.raw_bstr()) }
    }

    pub fn payload_units(&self) -> &[u16] {
        let raw = self.raw_bstr();
        if raw.is_null() {
            return &[];
        }
        // SAFETY: `raw` was checked non-null above and is the BSTR allocation this `BStr`
        // owns; the length prefix records exactly the allocated payload unit count, and the
        // payload is neither freed nor mutated while the `&self` borrow (and thus the
        // returned slice) is live.
        unsafe { core::slice::from_raw_parts(raw.cast_const(), raw_bstr_len_units(raw)) }
    }

    pub fn payload_bytes(&self) -> &[u8] {
        let raw = self.raw_bstr();
        if raw.is_null() {
            return &[];
        }
        // SAFETY: `raw` was checked non-null above and is the BSTR allocation this `BStr`
        // owns. The byte-length prefix records exactly the initialized payload bytes,
        // including a possible odd trailing byte produced by `LeftB`/`RightB`.
        unsafe {
            core::slice::from_raw_parts(
                raw.cast_const().cast::<u8>(),
                usize::try_from(raw_bstr_len_bytes(raw)).unwrap_or(0),
            )
        }
    }

    pub fn payload_units_with_nul(&self) -> Vec<u16> {
        let mut units = self.to_utf16_units();
        units.push(0);
        units
    }

    pub fn payload_ptr(&self) -> *const u16 {
        self.raw_bstr().cast_const()
    }

    pub fn owned_core(&self) -> OwnedBStrCore {
        let mut units = self.to_utf16_units();
        units.push(0);
        OwnedBStrCore {
            len_bytes: self.byte_len(),
            units_with_nul: units.into_boxed_slice(),
        }
    }
}

// SAFETY: `BStr` uniquely owns its allocation (clones are deep copies; the raw pointer
// is never shared outside the owner), and both SysAllocStringLen/SysFreeString and the
// global allocator are thread-safe, so moving the sole owner to another thread is sound.
unsafe impl Send for BStr {}
// SAFETY: `BStr` has no interior mutability — the payload and its length prefix are
// written once at allocation and only read afterwards — so concurrent `&BStr` access
// performs only reads of immutable memory.
unsafe impl Sync for BStr {}

impl Clone for BStr {
    fn clone(&self) -> Self {
        let raw = self
            .clone_raw_bstr()
            .expect("cloning BSTR payload should succeed");
        // SAFETY: `raw` is a fresh allocation just returned by `clone_raw_bstr` that nothing
        // else references, so transferring its ownership to the new `BStr` satisfies
        // `from_raw_bstr`'s contract.
        unsafe { Self::from_raw_bstr(raw) }
    }
}

impl Drop for BStr {
    fn drop(&mut self) {
        if let Some(raw) = self.raw.take() {
            // SAFETY: `raw` came out of `self.raw`, which always holds a live BSTR this
            // `BStr` exclusively owns (allocated here or transferred in via
            // `from_raw_bstr`'s ownership contract); `take()` clears the field first, so
            // the allocation is freed exactly once.
            unsafe { free_raw_bstr(raw.as_ptr()) };
        }
    }
}

impl core::fmt::Debug for BStr {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("BStr").field(&self.as_str()).finish()
    }
}

impl PartialEq for BStr {
    fn eq(&self, other: &Self) -> bool {
        self.payload_bytes() == other.payload_bytes()
    }
}

impl Eq for BStr {}

/// The text of UTF-16 units, unpaired surrogates replaced. Most texts are plain ASCII, which
/// needs no decoding.
pub fn text_of_units(units: &[u16]) -> String {
    if units.iter().fold(0, |all, unit| all | unit) < 0x80 {
        let bytes: Vec<u8> = units.iter().map(|unit| *unit as u8).collect();
        String::from_utf8(bytes).expect("ASCII is UTF-8")
    } else {
        String::from_utf16_lossy(units)
    }
}

impl From<String> for BStr {
    fn from(value: String) -> Self {
        Self::from(value.as_str())
    }
}

impl From<&str> for BStr {
    fn from(value: &str) -> Self {
        const SHORT: usize = 64;
        let mut short = [0u16; SHORT];
        let long: Vec<u16>;
        let units = if !value.is_ascii() {
            long = value.encode_utf16().collect();
            &long[..]
        } else if value.len() <= SHORT {
            for (unit, byte) in short.iter_mut().zip(value.bytes()) {
                *unit = u16::from(byte);
            }
            &short[..value.len()]
        } else {
            long = value.bytes().map(u16::from).collect();
            &long[..]
        };
        Self::from_utf16_units(units).expect("BSTR payload length should fit in u32 byte count")
    }
}

impl core::fmt::Display for BStr {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.as_str())
    }
}

/// Lossless UTF-16 code-unit string for VBA runtime error text and metadata
/// (`Err.Description`, `Err.Source`, `Err.HelpFile`, HAL/COM fault text).
///
/// Unlike Rust's `String`, `Utf16String` preserves unpaired UTF-16 surrogates
/// (`0xD800..=0xDFFF`) and embedded NULs verbatim; unlike [`BStr`], it is a
/// pure Rust buffer that does not allocate Automation handles or perturb
/// [`crate::live_counters`] when held in long-lived runtime state such as `Err`.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
pub struct Utf16String(Vec<u16>);

impl Utf16String {
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    pub fn from_units(units: impl Into<Vec<u16>>) -> Self {
        Self(units.into())
    }

    pub fn from_bstr(bstr: &BStr) -> Self {
        Self(bstr.to_utf16_units())
    }

    pub fn as_units(&self) -> &[u16] {
        &self.0
    }

    pub fn len_units(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn to_bstr(&self) -> BStr {
        BStr::from_utf16_units(&self.0)
            .expect("Utf16String payload length should fit in u32 byte count")
    }

    pub fn to_string_lossy(&self) -> String {
        String::from_utf16_lossy(&self.0)
    }
}

impl core::fmt::Debug for Utf16String {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("Utf16String")
            .field(&self.to_string_lossy())
            .finish()
    }
}

impl core::fmt::Display for Utf16String {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.to_string_lossy())
    }
}

impl From<&str> for Utf16String {
    fn from(value: &str) -> Self {
        Self(value.encode_utf16().collect())
    }
}

impl From<String> for Utf16String {
    fn from(value: String) -> Self {
        Self::from(value.as_str())
    }
}

impl From<&String> for Utf16String {
    fn from(value: &String) -> Self {
        Self::from(value.as_str())
    }
}

impl From<BStr> for Utf16String {
    fn from(value: BStr) -> Self {
        Self::from_bstr(&value)
    }
}

impl From<&BStr> for Utf16String {
    fn from(value: &BStr) -> Self {
        Self::from_bstr(value)
    }
}

impl From<Vec<u16>> for Utf16String {
    fn from(units: Vec<u16>) -> Self {
        Self(units)
    }
}

impl From<&[u16]> for Utf16String {
    fn from(units: &[u16]) -> Self {
        Self(units.to_vec())
    }
}

impl From<Utf16String> for BStr {
    fn from(value: Utf16String) -> Self {
        value.to_bstr()
    }
}

impl From<&Utf16String> for BStr {
    fn from(value: &Utf16String) -> Self {
        value.to_bstr()
    }
}

impl From<Utf16String> for String {
    fn from(value: Utf16String) -> Self {
        value.to_string_lossy()
    }
}

impl From<&Utf16String> for String {
    fn from(value: &Utf16String) -> Self {
        value.to_string_lossy()
    }
}

impl PartialEq<str> for Utf16String {
    fn eq(&self, other: &str) -> bool {
        self.0.iter().copied().eq(other.encode_utf16())
    }
}

impl PartialEq<&str> for Utf16String {
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}

impl PartialEq<String> for Utf16String {
    fn eq(&self, other: &String) -> bool {
        self == other.as_str()
    }
}

impl PartialEq<Utf16String> for str {
    fn eq(&self, other: &Utf16String) -> bool {
        other == self
    }
}

impl PartialEq<Utf16String> for &str {
    fn eq(&self, other: &Utf16String) -> bool {
        other == *self
    }
}

impl PartialEq<Utf16String> for String {
    fn eq(&self, other: &Utf16String) -> bool {
        other == self.as_str()
    }
}

#[cfg(any(not(target_os = "windows"), miri))]
fn raw_bstr_layout_bytes(len_bytes: usize) -> Result<std::alloc::Layout, String> {
    let payload_bytes = len_bytes
        .checked_add(BSTR_UNIT_BYTES)
        .ok_or_else(|| "BSTR payload size overflow".to_string())?;
    let total = BSTR_PREFIX_BYTES
        .checked_add(payload_bytes)
        .ok_or_else(|| "BSTR allocation size overflow".to_string())?;
    std::alloc::Layout::from_size_align(total, core::mem::align_of::<u32>())
        .map_err(|_| "invalid BSTR allocation layout".to_string())
}

fn alloc_raw_bstr_from_units(units: &[u16]) -> Result<*mut u16, String> {
    #[cfg(all(target_os = "windows", not(miri)))]
    {
        let len = u32::try_from(units.len())
            .map_err(|_| "BSTR payload length should fit in u32 code-unit count".to_string())?;
        // SAFETY: `units` is a live slice and `len` was checked above to equal
        // `units.len()`, so SysAllocStringLen reads exactly `len` in-bounds UTF-16 units
        // when copying them into the new OS-owned BSTR.
        let raw = unsafe { SysAllocStringLen(units.as_ptr(), len) };
        if raw.is_null() {
            return Err("failed to allocate BSTR payload".to_string());
        }
        crate::live_counters::bstr_allocated();
        Ok(raw.cast_mut())
    }
    #[cfg(any(not(target_os = "windows"), miri))]
    {
        let len_bytes = units
            .len()
            .checked_mul(BSTR_UNIT_BYTES)
            .ok_or_else(|| "BSTR payload size overflow".to_string())?;
        // SAFETY: a `u16` slice is initialized contiguous memory; viewing its bytes is
        // valid for exactly `units.len() * 2` bytes and preserves native little-endian
        // UTF-16 storage on all supported Windows/VBA-compatible targets.
        let bytes = unsafe { core::slice::from_raw_parts(units.as_ptr().cast::<u8>(), len_bytes) };
        alloc_raw_bstr_from_bytes(bytes)
    }
}

fn alloc_raw_bstr_from_bytes(bytes: &[u8]) -> Result<*mut u16, String> {
    let len_bytes = u32::try_from(bytes.len())
        .map_err(|_| "BSTR payload length should fit in u32 byte count".to_string())?;
    #[cfg(all(target_os = "windows", not(miri)))]
    {
        // SAFETY: `bytes` is a live slice and `len_bytes` was checked above to equal
        // `bytes.len()`, so SysAllocStringByteLen copies exactly that many initialized
        // payload bytes into the new OS-owned BSTR.
        let raw = unsafe { SysAllocStringByteLen(bytes.as_ptr(), len_bytes) };
        if raw.is_null() {
            return Err("failed to allocate BSTR payload".to_string());
        }
        crate::live_counters::bstr_allocated();
        Ok(raw.cast_mut())
    }
    #[cfg(any(not(target_os = "windows"), miri))]
    {
        let layout = raw_bstr_layout_bytes(bytes.len())?;
        // SAFETY: `layout` from `raw_bstr_layout_bytes` always has non-zero size (the
        // 4-byte length prefix plus at least the terminating UTF-16 NUL bytes), as
        // `alloc` requires.
        let raw = unsafe { std::alloc::alloc(layout) };
        if raw.is_null() {
            return Err("failed to allocate BSTR payload".to_string());
        }
        crate::live_counters::bstr_allocated();
        record_string_build();
        // SAFETY: `raw` was checked non-null above and `layout` sized it for the prefix
        // plus the payload bytes and a terminating UTF-16 NUL. The prefix write, payload
        // copy, and two terminator byte writes all stay in bounds; byte writes avoid
        // unaligned u16 stores after odd-length payloads.
        unsafe {
            raw.cast::<u32>().write(len_bytes);
            let payload = raw.add(BSTR_PREFIX_BYTES);
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), payload, bytes.len());
            payload.add(bytes.len()).write(0);
            payload.add(bytes.len() + 1).write(0);
            Ok(payload.cast::<u16>())
        }
    }
}

/// Allocate a BSTR of `total_units` and let `fill` write them all.
///
/// # Safety
/// `fill` gets the address of room for `total_units` units and initializes each of them.
unsafe fn alloc_raw_bstr_filled(
    total_units: usize,
    fill: impl FnOnce(*mut u16),
) -> Result<*mut u16, String> {
    #[cfg(all(target_os = "windows", not(miri)))]
    {
        let len = u32::try_from(total_units)
            .map_err(|_| "BSTR payload length should fit in u32 code-unit count".to_string())?;
        // SAFETY: `SysAllocStringLen(null, len)` allocates an uninitialized BSTR of `len` UTF-16
        // code units plus a terminating NUL, which we initialize completely before returning.
        let raw = unsafe { SysAllocStringLen(core::ptr::null(), len) }.cast_mut();
        if raw.is_null() {
            return Err("failed to allocate BSTR payload".to_string());
        }
        crate::live_counters::bstr_allocated();
        // SAFETY: the new BSTR is this function's own; it is freed if `fill` panics.
        let owner = unsafe { BStr::from_raw_bstr(raw) };
        fill(raw);
        Ok(owner.into_raw_bstr())
    }
    #[cfg(any(not(target_os = "windows"), miri))]
    {
        let total_bytes = total_units
            .checked_mul(BSTR_UNIT_BYTES)
            .ok_or_else(|| "BSTR payload size overflow".to_string())?;
        let len_bytes = u32::try_from(total_bytes)
            .map_err(|_| "BSTR payload length should fit in u32 byte count".to_string())?;
        let layout = raw_bstr_layout_bytes(total_bytes)?;
        // SAFETY: `layout` has non-zero size (prefix + payload + NUL).
        let raw = unsafe { std::alloc::alloc(layout) };
        if raw.is_null() {
            return Err("failed to allocate BSTR payload".to_string());
        }
        crate::live_counters::bstr_allocated();
        record_string_build();
        // SAFETY: `raw` is sized for the 4-byte prefix, `total_bytes` payload, and 2 NUL bytes.
        unsafe {
            raw.cast::<u32>().write(len_bytes);
            let payload = raw.add(BSTR_PREFIX_BYTES);
            payload.add(total_bytes).write(0);
            payload.add(total_bytes + 1).write(0);
            // Freed if `fill` panics.
            let owner = BStr::from_raw_bstr(payload.cast::<u16>());
            fill(payload.cast::<u16>());
            Ok(owner.into_raw_bstr())
        }
    }
}

fn alloc_raw_bstr_from_units_pair(a: &[u16], b: &[u16]) -> Result<*mut u16, String> {
    let total_units = a
        .len()
        .checked_add(b.len())
        .ok_or_else(|| "BSTR payload size overflow".to_string())?;
    // SAFETY: the two copies fill the room for the units of both.
    unsafe {
        alloc_raw_bstr_filled(total_units, |to| {
            core::ptr::copy_nonoverlapping(a.as_ptr(), to, a.len());
            core::ptr::copy_nonoverlapping(b.as_ptr(), to.add(a.len()), b.len());
        })
    }
}

/// # Safety
/// `raw` must be null or a live BSTR allocation that outlives `'a`.
#[inline]
pub(crate) unsafe fn raw_bstr_payload_units<'a>(raw: *mut u16) -> &'a [u16] {
    if raw.is_null() {
        return &[];
    }
    // SAFETY: forwarded from caller contract; length prefix holds the allocated unit count.
    unsafe { core::slice::from_raw_parts(raw.cast_const(), raw_bstr_len_units(raw)) }
}

/// # Safety
/// `raw` must be null or a live BSTR allocation that outlives `'a`.
#[inline]
pub(crate) unsafe fn raw_bstr_payload_bytes<'a>(raw: *mut u16) -> &'a [u8] {
    if raw.is_null() {
        return &[];
    }
    // SAFETY: forwarded from caller contract; length prefix holds the allocated byte count.
    unsafe {
        core::slice::from_raw_parts(
            raw.cast_const().cast::<u8>(),
            usize::try_from(raw_bstr_len_bytes(raw)).unwrap_or(0),
        )
    }
}

/// # Safety
/// `raw` must be null or a live BSTR allocation.
#[inline]
pub(crate) unsafe fn raw_bstr_byte_len(raw: *mut u16) -> u32 {
    // SAFETY: forwarded from caller contract.
    unsafe { raw_bstr_len_bytes(raw) }
}

unsafe fn raw_bstr_len_bytes(ptr: *mut u16) -> u32 {
    if ptr.is_null() {
        return 0;
    }
    #[cfg(all(target_os = "windows", not(miri)))]
    {
        // SAFETY: `ptr` was checked non-null above and, per this fn's contract, points at
        // a live BSTR, so SysStringByteLen may read its 4-byte byte-length prefix.
        unsafe { SysStringByteLen(ptr) }
    }
    #[cfg(any(not(target_os = "windows"), miri))]
    {
        // SAFETY: per this fn's contract, the non-null `ptr` is the payload pointer of a
        // live allocation from `alloc_raw_bstr_from_units`, whose base sits
        // BSTR_PREFIX_BYTES before the payload, so the subtraction stays inside that
        // allocation.
        let prefix = unsafe { ptr.cast::<u8>().sub(BSTR_PREFIX_BYTES).cast::<u32>() };
        // SAFETY: the prefix u32 was initialized with the payload byte length at
        // allocation time, and `prefix` is u32-aligned because the allocation base is
        // align_of::<u32>()-aligned.
        unsafe { *prefix }
    }
}

unsafe fn raw_bstr_len_units(ptr: *mut u16) -> usize {
    // SAFETY: forwards this fn's own contract — `ptr` is null or points at a live BSTR —
    // unchanged to `raw_bstr_len_bytes`.
    usize::try_from(unsafe { raw_bstr_len_bytes(ptr) } / BSTR_UNIT_BYTES as u32).unwrap_or(0)
}

unsafe fn clone_raw_bstr(ptr: *mut u16) -> Result<*mut u16, String> {
    if ptr.is_null() {
        return Ok(core::ptr::null_mut());
    }
    // SAFETY: `ptr` was checked non-null above and, per this fn's contract, points at a
    // live BSTR whose length prefix is readable.
    let len = usize::try_from(unsafe { raw_bstr_len_bytes(ptr) }).unwrap_or(0);
    // SAFETY: the length prefix records exactly the initialized payload byte count, so
    // `len` bytes starting at `ptr` are live for the duration of this call. Copying bytes
    // preserves odd-byte BSTRs that do not contain a whole final UTF-16 code unit.
    let slice = unsafe { core::slice::from_raw_parts(ptr.cast_const().cast::<u8>(), len) };
    alloc_raw_bstr_from_bytes(slice)
}

unsafe fn free_raw_bstr(ptr: *mut u16) {
    if ptr.is_null() {
        return;
    }
    crate::live_counters::bstr_freed();
    #[cfg(all(target_os = "windows", not(miri)))]
    {
        // SAFETY: `ptr` was checked non-null above and, per this fn's contract, the caller
        // transfers ownership of a live Sys-allocated BSTR, so it is freed exactly once.
        unsafe { SysFreeString(ptr) };
    }
    #[cfg(any(not(target_os = "windows"), miri))]
    {
        // SAFETY: `ptr` was checked non-null above and, per this fn's contract, points at
        // a live BSTR payload, so its length prefix is readable.
        let len = usize::try_from(unsafe { raw_bstr_len_bytes(ptr) }).unwrap_or(0);
        if let Ok(layout) = raw_bstr_layout_bytes(len) {
            // SAFETY: allocations from `alloc_raw_bstr_from_units` begin
            // BSTR_PREFIX_BYTES before the payload pointer, so the subtraction lands on
            // the allocation base.
            let raw = unsafe { ptr.cast::<u8>().sub(BSTR_PREFIX_BYTES) };
            // SAFETY: `layout` recomputed from the stored unit count is identical to the
            // layout used at allocation, and the caller transferred ownership, so the
            // original block is deallocated exactly once.
            unsafe { std::alloc::dealloc(raw, layout) };
        }
    }
}

#[cfg(test)]
// Test-support code exercising the documented production BSTR prefix-layout paths.
#[allow(clippy::undocumented_unsafe_blocks)]
mod tests {
    use super::{BStr, OwnedBStrCore, borrow_raw_bstr};

    #[test]
    fn units_become_text_with_unpaired_surrogates_replaced() {
        for units in [
            &[][..],
            &[65, 0, 127],
            &[65, 128],
            &[0xe9, 0x20ac],
            &[0xd83d, 0xde00, 65],
            &[65, 0xd83d],
        ] {
            assert_eq!(super::text_of_units(units), String::from_utf16_lossy(units));
        }
    }

    #[test]
    fn text_of_every_length_and_alphabet_becomes_its_units() {
        for tail in ["", "\u{e9}", "\u{1f600}x", "\0"] {
            for length in [0, 1, 7, 63, 64, 65, 200] {
                let text = "ab~".repeat(67)[..length].to_string() + tail;
                let units: Vec<u16> = text.encode_utf16().collect();
                assert_eq!(BStr::from(text.as_str()).payload_units(), &units[..]);
                assert_eq!(BStr::from(text).payload_units(), &units[..]);
            }
        }
    }
    use crate::live_counters::thread_live_handle_counts;
    use crate::vba_record::{
        OwningFailureMode, clear_owning_boundary_failure, inject_owning_boundary_failure,
        take_owning_boundary_trace,
    };
    use std::panic::{AssertUnwindSafe, catch_unwind};

    #[test]
    fn owned_bstr_core_from_utf8_tracks_utf16_payload_and_nul() {
        let core = OwnedBStrCore::from_utf8("Hello");
        assert_eq!(core.len_code_units(), 5);
        assert_eq!(core.len_bytes(), 10);
        assert_eq!(core.payload_units(), &[72, 101, 108, 108, 111]);
        assert_eq!(core.payload_units_with_nul(), &[72, 101, 108, 108, 111, 0]);
        assert_ne!(core.payload_ptr(), core::ptr::null());
        assert_eq!(core.to_utf8_lossy(), "Hello");
    }

    #[test]
    fn owned_bstr_core_preserves_non_bmp_utf16_width() {
        let core = OwnedBStrCore::from_utf8("A😀");
        assert_eq!(core.len_code_units(), 3);
        assert_eq!(core.len_bytes(), 6);
        assert_eq!(core.payload_units_with_nul(), &[65, 0xD83D, 0xDE00, 0]);
        assert_eq!(core.to_utf8_lossy(), "A😀");
    }

    #[test]
    fn owned_bstr_core_from_utf16_lossy_roundtrips_lossy_text() {
        let core = OwnedBStrCore::from_utf16_lossy(&[0x0041, 0xD83D, 0xDE00]);
        assert_eq!(core.payload_units_with_nul(), &[0x0041, 0xD83D, 0xDE00, 0]);
        assert_eq!(core.to_utf8_lossy(), "A😀");
    }

    #[test]
    fn bstr_is_pointer_sized_native_bstr_owner() {
        assert_eq!(
            core::mem::size_of::<BStr>(),
            core::mem::size_of::<*mut u16>()
        );
        let value = BStr::from("Cafe");
        assert_ne!(value.raw_bstr(), core::ptr::null_mut());
        assert_eq!(value.byte_len(), 8);
        assert_eq!(value.payload_units(), &[67, 97, 102, 101]);
        assert_eq!(value.payload_units_with_nul(), &[67, 97, 102, 101, 0]);
        let prefix = unsafe { value.raw_bstr().cast::<u8>().sub(4).cast::<u32>() };
        assert_eq!(unsafe { *prefix }, 8);
    }

    #[test]
    fn bstr_clone_deep_copies_the_raw_bstr_payload() {
        let value = BStr::from("Cafe");
        let clone = value.clone();
        assert_eq!(value, clone);
        assert_ne!(value.raw_bstr(), clone.raw_bstr());
    }

    #[test]
    fn bstr_concat_preserves_utf16_units_and_terminator() {
        let first = [0x0041, 0x0000, 0xD83D];
        let second = [0xDE00, 0x0042];
        let value = BStr::from_utf16_concat(&first, &second).expect("concatenated BSTR");

        assert_eq!(value.byte_len(), 10);
        assert_eq!(
            value.payload_units_with_nul(),
            &[0x0041, 0x0000, 0xD83D, 0xDE00, 0x0042, 0x0000]
        );
    }

    #[test]
    #[cfg_attr(target_family = "wasm", ignore = "catches a panic")]
    fn borrowed_carrier_unwind_safety_bstr_view_never_claims_source() {
        let handles_before = thread_live_handle_counts();
        {
            let source =
                BStr::from_bytes(&[0x41, 0x00, 0x00, 0x42, 0x7f]).expect("odd-byte source BSTR");
            let source_raw = source.raw_bstr();
            let source_bytes = source.payload_bytes().to_vec();
            // SAFETY: `source` owns this live BSTR throughout every use of the
            // destructor-free view below.
            let borrowed = unsafe { borrow_raw_bstr(source_raw) };

            take_owning_boundary_trace();
            let cloned = borrowed.try_to_owned().expect("uninjected borrowed clone");
            assert_eq!(take_owning_boundary_trace(), vec!["borrowed-bstr-clone"]);
            assert_eq!(cloned.payload_bytes(), source_bytes);
            assert_ne!(cloned.raw_bstr(), source_raw);
            drop(cloned);

            for mode in [OwningFailureMode::Error, OwningFailureMode::Panic] {
                inject_owning_boundary_failure(0, mode);
                let outcome = catch_unwind(AssertUnwindSafe(|| borrowed.try_to_owned()));
                clear_owning_boundary_failure();
                assert_eq!(take_owning_boundary_trace(), vec!["borrowed-bstr-clone"]);
                match (mode, outcome) {
                    (OwningFailureMode::Error, Ok(Err(error))) => assert!(
                        error.contains("injected owning clone/allocation failure"),
                        "unexpected borrowed BSTR error: {error}"
                    ),
                    (OwningFailureMode::Panic, Err(_)) => {}
                    (OwningFailureMode::Error, Err(_)) => {
                        panic!("fallible borrowed BSTR clone unexpectedly unwound")
                    }
                    (OwningFailureMode::Error, Ok(Ok(_))) => {
                        panic!("injected borrowed BSTR error unexpectedly succeeded")
                    }
                    (OwningFailureMode::Panic, Ok(result)) => {
                        panic!("injected borrowed BSTR panic did not unwind: {result:?}")
                    }
                }

                assert_eq!(source.raw_bstr(), source_raw);
                assert_eq!(source.payload_bytes(), source_bytes);
                assert_eq!(
                    usize::try_from(source.byte_len()).expect("test BSTR length fits usize"),
                    source_bytes.len()
                );
                let post_failure_clone = source.clone();
                assert_eq!(post_failure_clone.payload_bytes(), source_bytes);
            }
        }
        clear_owning_boundary_failure();
        take_owning_boundary_trace();
        assert_eq!(
            thread_live_handle_counts(),
            handles_before,
            "borrowed BSTR success, error, unwind, and final source drop must balance"
        );
    }

    #[test]
    fn bstr_preserves_odd_byte_payloads() {
        let value = BStr::from_bytes(&[0x41]).expect("odd-byte BSTR");
        assert_eq!(value.byte_len(), 1);
        assert_eq!(value.payload_bytes(), &[0x41]);
        assert_eq!(value.payload_units(), &[] as &[u16]);
        assert_eq!(value.as_str(), "");

        let clone = value.clone();
        assert_eq!(clone.byte_len(), 1);
        assert_eq!(clone.payload_bytes(), &[0x41]);
        assert_eq!(clone.payload_units(), &[] as &[u16]);
        assert_ne!(value.raw_bstr(), clone.raw_bstr());

        let shifted = BStr::from_bytes(&[0x00, 0x43, 0x00]).expect("right-byte BSTR");
        assert_eq!(shifted.byte_len(), 3);
        assert_eq!(shifted.payload_bytes(), &[0x00, 0x43, 0x00]);
        assert_eq!(shifted.payload_units(), &[0x4300]);
    }

    #[test]
    fn bstr_exposes_windows_style_owned_core_view() {
        let value = BStr::from("Cafe");
        let core = value.owned_core();
        assert_eq!(value.as_str(), "Cafe");
        assert_eq!(value.byte_len(), 8);
        assert_eq!(value.to_utf16_units(), &[67, 97, 102, 101]);
        assert_eq!(core.payload_units_with_nul(), &[67, 97, 102, 101, 0]);
    }

    #[test]
    fn bstr_from_utf16_lossy_uses_native_bstr_path() {
        let value = BStr::from_utf16_lossy(&[0x0041, 0xD83D, 0xDE00]);
        assert_eq!(value.as_str(), "A😀");
        assert!(!value.is_empty());
    }

    #[test]
    fn utf16_string_preserves_lone_surrogates_without_handle_accounting() {
        use super::Utf16String;
        let handles_before = thread_live_handle_counts();
        let units = [0x0041u16, 0xD800, 0x002D, 0xDC00, 0x0000, 0xDFFF];
        let text = Utf16String::from_units(units);
        assert_eq!(text.as_units(), &units);
        assert_eq!(text.len_units(), units.len());
        assert!(!text.is_empty());
        assert_eq!(thread_live_handle_counts(), handles_before);
        // Must not compare equal to its lossy U+FFFD rendering.
        assert_ne!(text, text.to_string_lossy());
        let bstr = text.to_bstr();
        assert_eq!(bstr.payload_units(), &units);
        let roundtrip = Utf16String::from_bstr(&bstr);
        assert_eq!(roundtrip, text);
        assert_eq!(roundtrip.as_units(), &units);
        drop(bstr);
        assert_eq!(thread_live_handle_counts(), handles_before);
        assert_eq!(Utf16String::from("Overflow"), "Overflow");
    }
}
