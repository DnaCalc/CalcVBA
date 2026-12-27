use crate::{
    Decimal96,
    bstr::{BStr, OwnedBStrCore, borrow_raw_bstr},
    com_record::{ComRecord, ComRecordRef},
    object_ref::{ObjectRef, RawRuntimeIUnknown},
    safe_array::{SafeArray, SafeArrayBound, VT_VARIANT_VALUE},
    vba_record::{VbaRecord, VbaRecordLayout},
};
use std::num::NonZeroU32;
use std::sync::Arc;

const OBSERVATION_TAG_MARKER: u16 = 0x4a5e;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum VarType {
    Empty = 0x0000,
    Null = 0x0001,
    Integer = 0x0002,
    Long = 0x0003,
    Single = 0x0004,
    Double = 0x0005,
    Currency = 0x0006,
    Date = 0x0007,
    String = 0x0008,
    Object = 0x0009,
    Error = 0x000A,
    Boolean = 0x000B,
    Decimal = 0x000E,
    SignedByte = 0x0010,
    Byte = 0x0011,
    UnsignedInteger = 0x0012,
    UnsignedLong = 0x0013,
    LongLong = 0x0014,
    UnsignedLongLong = 0x0015,
    /// `VT_INT`: a machine int (32 bits), as COM servers such as .NET return a boxed `IntPtr`.
    Int = 0x0016,
    UnsignedInt = 0x0017,
    Record = 0x0024,
    ArrayVariant = 0x200C,
    /// `VT_BYREF | vt`: a reference to storage of type `vt` (a typed variable bound to a ByRef
    /// Variant parameter, as VBA binds it). Reading the cell reads the target.
    ByRef = 0x4000,
    ProcRef = 0xFFF0,
}

impl VarType {
    /// The type a raw `VARTYPE` stands for. Every read of a cell asks, so the types that are no
    /// array and no reference come from a table.
    #[inline]
    pub const fn from_u16(value: u16) -> Option<Self> {
        const PLAIN: [Option<VarType>; 0x25] = {
            let mut table = [None; 0x25];
            let mut value = 0;
            while value < table.len() {
                table[value] = VarType::decode(value as u16);
                value += 1;
            }
            table
        };
        if (value as usize) < PLAIN.len() {
            PLAIN[value as usize]
        } else {
            Self::decode(value)
        }
    }

    const fn decode(value: u16) -> Option<Self> {
        match value {
            0x0000 => Some(Self::Empty),
            0x0001 => Some(Self::Null),
            0x0002 => Some(Self::Integer),
            0x0003 => Some(Self::Long),
            0x0004 => Some(Self::Single),
            0x0005 => Some(Self::Double),
            0x0006 => Some(Self::Currency),
            0x0007 => Some(Self::Date),
            0x0008 => Some(Self::String),
            0x0009 | 0x000D => Some(Self::Object),
            0x000A => Some(Self::Error),
            0x000B => Some(Self::Boolean),
            0x000E => Some(Self::Decimal),
            0x0010 => Some(Self::SignedByte),
            0x0011 => Some(Self::Byte),
            0x0012 => Some(Self::UnsignedInteger),
            0x0013 => Some(Self::UnsignedLong),
            0x0014 => Some(Self::LongLong),
            0x0015 => Some(Self::UnsignedLongLong),
            0x0016 => Some(Self::Int),
            0x0017 => Some(Self::UnsignedInt),
            0x0024 => Some(Self::Record),
            raw if raw & 0xF000 == 0x2000 && is_array_element_vartype(raw & 0x0FFF) => {
                Some(Self::ArrayVariant)
            }
            raw if raw & 0xF000 == 0x4000 && is_byref_target_vartype(raw & 0x0FFF) => {
                Some(Self::ByRef)
            }
            raw if raw & 0xF000 == 0x6000 && is_array_element_vartype(raw & 0x0FFF) => {
                Some(Self::ByRef)
            }
            0xFFF0 => Some(Self::ProcRef),
            _ => None,
        }
    }
}

/// Target types a `VT_BYREF` (non-array) tag may carry.
const fn is_byref_target_vartype(vt: u16) -> bool {
    matches!(vt, 0x02..=0x0C | 0x0E | 0x10..=0x15 | 0x16 | 0x17)
}

/// Element types a `VT_ARRAY` tag may carry (a SAFEARRAY's `vt`).
const fn is_array_element_vartype(vt: u16) -> bool {
    matches!(
        vt,
        0x02..=0x0E | 0x10..=0x15 | 0x16 | 0x17 | 0x24
    )
}

/// The value union of a `VARIANT` (offset 8): the platform's `llVal`/`dblVal`/... scalars, one
/// pointer (`bstrVal`, `punkVal`, `pdispVal`, `parray`, `byref`), or `BRECORD`.
///
/// Pointers are stored as pointers, so they keep their provenance; integers and floats as
/// their bytes. Every constructor initialises the whole union (it starts zeroed), so the
/// safe byte reads ([`Self::bytes`], [`Self::tail`]) never see uninitialised memory.
///
/// ```compile_fail
/// use calcvba_automation::variant::VariantData;
///
/// // The union's fields are private: a payload is built by the constructors only.
/// let _partial = VariantData { i16_val: 7 };
/// ```
///
/// The pointer members make the carrier neither `Send` nor `Sync`:
///
/// ```compile_fail
/// use calcvba_automation::VariantData;
/// fn require_send<T: Send>() {}
/// require_send::<VariantData>();
/// ```
///
/// ```compile_fail
/// use calcvba_automation::VariantData;
/// fn require_sync<T: Sync>() {}
/// require_sync::<VariantData>();
/// ```
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct VariantData {
    union: Payload,
}

/// `BRECORD { pvRecord, pRecInfo }`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Brecord {
    record: *mut core::ffi::c_void,
    #[cfg(target_arch = "wasm32")]
    record_hi: u32,
    record_info: *mut core::ffi::c_void,
    #[cfg(target_arch = "wasm32")]
    record_info_hi: u32,
}

impl Brecord {
    const fn new(record: *mut core::ffi::c_void, record_info: *mut core::ffi::c_void) -> Self {
        Self {
            record,
            #[cfg(target_arch = "wasm32")]
            record_hi: 0,
            record_info,
            #[cfg(target_arch = "wasm32")]
            record_info_hi: 0,
        }
    }
}

const _: () = assert!(core::mem::offset_of!(Brecord, record_info) == crate::abi::POINTER_SLOT_SIZE);

#[repr(C)]
#[derive(Clone, Copy)]
union Payload {
    bytes: [u8; crate::abi::PAYLOAD_SIZE],
    pointer: *mut core::ffi::c_void,
    record: Brecord,
}

const _: () = assert!(core::mem::size_of::<Payload>() == crate::abi::PAYLOAD_SIZE);
const _: () = assert!(core::mem::size_of::<VariantData>() == crate::abi::PAYLOAD_SIZE);

impl core::fmt::Debug for VariantData {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("VariantData")
            .field("bytes", &self.bytes())
            .field("tail", &self.tail())
            .finish()
    }
}

impl PartialEq for VariantData {
    fn eq(&self, other: &Self) -> bool {
        self.all_bytes() == other.all_bytes()
    }
}

impl Eq for VariantData {}

/// Bytes of the value union after the first eight.
pub const PAYLOAD_TAIL: usize = crate::abi::PAYLOAD_SIZE - 8;
/// Bytes of a whole cell, and of its wire form: the platform `VARIANT` size.
pub const WIRE_SIZE: usize = crate::abi::VARIANT_SIZE;

impl VariantData {
    const ZERO: Self = Self {
        union: Payload {
            bytes: [0; crate::abi::PAYLOAD_SIZE],
        },
    };

    /// A payload whose first eight union bytes are `bytes` (little-endian scalars) and whose
    /// tail is zero. The bytes are not validated and own nothing; an integer stored here is not
    /// a pointer (it has no provenance), which is why only the unsafe trusted decoders turn
    /// such bytes into owned values.
    #[inline]
    pub const fn from_bytes(bytes: [u8; 8]) -> Self {
        let mut all = [0u8; crate::abi::PAYLOAD_SIZE];
        let mut index = 0;
        while index < 8 {
            all[index] = bytes[index];
            index += 1;
        }
        Self {
            union: Payload { bytes: all },
        }
    }

    /// Encode an `i16` into the low two little-endian bytes (the rest zero).
    pub const fn from_i16(value: i16) -> Self {
        let value = value.to_le_bytes();
        Self::from_bytes([value[0], value[1], 0, 0, 0, 0, 0, 0])
    }

    /// Encode an `i32` into the low four little-endian bytes (the rest zero).
    pub const fn from_i32(value: i32) -> Self {
        let value = value.to_le_bytes();
        Self::from_bytes([value[0], value[1], value[2], value[3], 0, 0, 0, 0])
    }

    /// Encode an `i64` into the eight little-endian bytes.
    pub const fn from_i64(value: i64) -> Self {
        Self::from_bytes(value.to_le_bytes())
    }

    /// Encode an IEEE-754 `f64` into the eight little-endian bytes.
    pub const fn from_f64(value: f64) -> Self {
        Self::from_bytes(value.to_le_bytes())
    }

    /// A payload holding one pointer (`bstrVal`, `punkVal`, `parray`, `byref`, ...), with its
    /// provenance. Owns nothing by itself.
    pub const fn from_pointer<T>(pointer: *const T) -> Self {
        let mut data = Self::ZERO;
        data.union.pointer = pointer.cast_mut().cast();
        data
    }

    /// The pointer member (`bstrVal`, `punkVal`, `parray`, `byref`, `pvRecord`).
    pub const fn pointer(self) -> *mut core::ffi::c_void {
        // SAFETY: every union byte is initialised (constructors start from zero); reading the
        // pointer member is a plain load of pointer-sized bytes.
        unsafe { self.union.pointer }
    }

    const fn from_record(
        record: *mut core::ffi::c_void,
        record_info: *mut core::ffi::c_void,
    ) -> Self {
        let mut data = Self::ZERO;
        data.union.record = Brecord::new(record, record_info);
        data
    }

    /// `BRECORD`'s two pointers.
    const fn record(self) -> (*mut core::ffi::c_void, *mut core::ffi::c_void) {
        // SAFETY: as for `pointer`; `Brecord` is two pointer-sized members.
        let record = unsafe { self.union.record };
        (record.record, record.record_info)
    }

    #[inline]
    fn all_bytes(self) -> [u8; crate::abi::PAYLOAD_SIZE] {
        // SAFETY: every union byte is initialised; reading pointer bytes as integers is a
        // pointer-to-integer transmute, which keeps only the address.
        unsafe { self.union.bytes }
    }

    /// The first eight union bytes, little-endian (a pointer as its address).
    #[inline]
    pub fn bytes(self) -> [u8; 8] {
        let mut out = [0u8; 8];
        out.copy_from_slice(&self.all_bytes()[..8]);
        out
    }

    /// The union bytes after the first eight (see [`PAYLOAD_TAIL`]).
    pub fn tail(self) -> [u8; PAYLOAD_TAIL] {
        let mut out = [0u8; PAYLOAD_TAIL];
        out.copy_from_slice(&self.all_bytes()[8..]);
        out
    }

    /// Rebuilds the pointer member (`two`: both `BRECORD` members) from addresses exposed
    /// earlier with `expose_provenance`, for the trusted decoders of wire bytes.
    fn with_exposed_pointers(self, two: bool) -> Self {
        let all = self.all_bytes();
        let address = |at: usize| {
            let mut word = [0u8; POINTER_SIZE];
            word.copy_from_slice(&all[at..at + POINTER_SIZE]);
            core::ptr::with_exposed_provenance_mut(usize::from_le_bytes(word))
        };
        let mut data = Self {
            union: Payload { bytes: all },
        };
        if two {
            data.union.record = Brecord::new(address(0), address(crate::abi::POINTER_SLOT_SIZE));
        } else {
            data.union.pointer = address(0);
        }
        data
    }
}

/// The Automation `VARIANT` layout for the VBA host. WASM uses 24-byte Win64 cells
/// with zero-extended pointers (`crate::abi`).
///
/// The fields are private so safe downstream code must use fully initialized
/// constructors. This changes only Rust source access: `repr(C)`, size,
/// alignment, offsets, and byte representation remain unchanged. Direct field
/// construction migrates to [`Self::from_parts`], and reads migrate to the
/// accessors below.
///
/// ```compile_fail
/// use calcvba_automation::{VarType, VariantCore};
/// use calcvba_automation::variant::VariantData;
///
/// // Direct field construction is intentionally sealed at the safe boundary.
/// let _core = VariantCore {
///     vtype: VarType::Integer,
///     reserved1: 0,
///     reserved2: 0,
///     reserved3: 0,
///     data: VariantData::from_i16(7),
/// };
/// ```
///
/// `VariantCore` retains the former union's cross-thread ownership boundary:
///
/// ```compile_fail
/// use calcvba_automation::VariantCore;
/// fn require_send<T: Send>() {}
/// require_send::<VariantCore>();
/// ```
///
/// ```compile_fail
/// use calcvba_automation::VariantCore;
/// fn require_sync<T: Sync>() {}
/// require_sync::<VariantCore>();
/// ```
#[derive(Clone, Copy)]
#[repr(C)]
pub struct VariantCore {
    /// The raw `VARTYPE`: an Automation tag, `VT_ARRAY | element` for arrays, or one of the
    /// engine's internal tags ([`VarType::ProcRef`]).
    vt: u16,
    reserved1: u16,
    reserved2: u16,
    reserved3: u16,
    data: VariantData,
}

impl core::fmt::Debug for VariantCore {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("VariantCore")
            .field("vt", &format_args!("{:#06X}", self.vt))
            .field("reserved1", &self.reserved1)
            .field("reserved2", &self.reserved2)
            .field("reserved3", &self.reserved3)
            .field("data", &self.data_bytes())
            .finish()
    }
}

impl PartialEq for VariantCore {
    fn eq(&self, other: &Self) -> bool {
        self.vt == other.vt
            && self.value_reserved() == other.value_reserved()
            && self.value_bytes() == other.value_bytes()
            && self.value_tail() == other.value_tail()
    }
}

impl Eq for VariantCore {}

impl VariantCore {
    fn permits_observation_tag(&self) -> bool {
        matches!(
            VarType::from_u16(self.vt),
            Some(
                VarType::Empty
                    | VarType::Null
                    | VarType::Integer
                    | VarType::Long
                    | VarType::Single
                    | VarType::Double
                    | VarType::Currency
                    | VarType::Date
                    | VarType::String
                    | VarType::Error
                    | VarType::Boolean
            )
        )
    }

    pub(crate) fn observation_tag(&self) -> Option<NonZeroU32> {
        if self.reserved1 != OBSERVATION_TAG_MARKER || !self.permits_observation_tag() {
            return None;
        }
        NonZeroU32::new(u32::from(self.reserved2) | (u32::from(self.reserved3) << 16))
    }

    fn clear_observation_tag(&mut self) {
        if self.observation_tag().is_some() {
            self.reserved1 = 0;
            self.reserved2 = 0;
            self.reserved3 = 0;
        }
    }

    /// Construct a fully initialized raw core with zero reserved words.
    ///
    /// `bytes` use the simulated x64 little-endian carrier representation. The
    /// result is initialized but unvalidated and non-owning; tag/payload
    /// canonicality is not checked, and pointer-looking bytes gain no lifetime,
    /// provenance, or ownership. Safe downstream code cannot turn this core into
    /// an owning/dereferenceable [`Variant`]. Use [`Self::from_wire_bytes`] to
    /// validate untrusted raw cores; pointer-bearing owning recovery is only via
    /// unsafe [`Variant::from_trusted_wire_bytes`].
    #[inline]
    pub const fn from_bytes(vtype: VarType, bytes: [u8; 8]) -> Self {
        Self::from_parts(vtype, 0, 0, 0, bytes)
    }

    /// Construct a fully initialized raw core with explicit header words.
    ///
    /// This is the documented source migration for direct field construction,
    /// not an untrusted decoder. All bytes are initialized in simulated x64
    /// little-endian form, but noncanonical reserved words, tag/payload pairs,
    /// and pointer addresses are deliberately not validated. The returned Copy
    /// carrier is non-owning and cannot be safely promoted to an owning
    /// [`Variant`]. Use [`Self::from_wire_bytes`] for untrusted validation and
    /// unsafe [`Variant::from_trusted_wire_bytes`] only when its live-pointer
    /// preconditions hold.
    #[inline]
    pub const fn from_parts(
        vtype: VarType,
        reserved1: u16,
        reserved2: u16,
        reserved3: u16,
        bytes: [u8; 8],
    ) -> Self {
        // A `VarType` is always a tag `VarType::from_u16` knows.
        Self {
            vt: vtype as u16,
            reserved1,
            reserved2,
            reserved3,
            data: VariantData::from_bytes(bytes),
        }
    }

    /// As [`Self::from_parts`], with the raw `VARTYPE` (e.g. `VT_ARRAY | VT_I4`). The tag must
    /// decode with [`VarType::from_u16`].
    pub const fn from_raw_parts(
        vt: u16,
        reserved1: u16,
        reserved2: u16,
        reserved3: u16,
        bytes: [u8; 8],
    ) -> Self {
        assert!(VarType::from_u16(vt).is_some(), "unsupported VARTYPE");
        Self {
            vt,
            reserved1,
            reserved2,
            reserved3,
            data: VariantData::from_bytes(bytes),
        }
    }

    #[inline]
    pub const fn vtype(&self) -> VarType {
        match VarType::from_u16(self.vt) {
            Some(vtype) => vtype,
            None => panic!("VariantCore holds an unsupported VARTYPE"),
        }
    }

    /// The raw `VARTYPE`, including `VT_ARRAY`'s element type.
    #[inline]
    pub const fn raw_vt(&self) -> u16 {
        self.vt
    }

    /// How many of the eight low union bytes this type gives meaning to. As in COM, the rest of
    /// the union, and the reserved words of every type except Decimal, carry no value.
    pub const fn value_width(&self) -> usize {
        match self.vtype() {
            VarType::Empty | VarType::Null => 0,
            VarType::SignedByte | VarType::Byte => 1,
            VarType::Integer | VarType::Boolean | VarType::UnsignedInteger => 2,
            VarType::Long
            | VarType::Single
            | VarType::Error
            | VarType::UnsignedLong
            | VarType::Int
            | VarType::UnsignedInt => 4,
            VarType::String | VarType::Object | VarType::ArrayVariant | VarType::ByRef => {
                crate::abi::POINTER_SLOT_SIZE
            }
            // `BRECORD`: `pvRecord` here and `pRecInfo` after it. Each uses one VBA pointer slot.
            VarType::Record => 8,
            VarType::LongLong
            | VarType::UnsignedLongLong
            | VarType::Double
            | VarType::Currency
            | VarType::Date
            | VarType::Decimal
            | VarType::ProcRef => 8,
        }
    }

    /// The union bytes this type uses (the others read as zero): the basis of equality.
    pub fn value_bytes(&self) -> [u8; 8] {
        let mut out = [0u8; 8];
        let width = self.value_width();
        out[..width].copy_from_slice(&self.data_bytes()[..width]);
        out
    }

    /// The header words this type uses: `DECIMAL`'s scale, sign and `Hi32` for Decimal, none
    /// (zero) for every other type.
    pub const fn value_reserved(&self) -> [u16; 3] {
        if self.vt == VarType::Decimal as u16 {
            [self.reserved1, self.reserved2, self.reserved3]
        } else {
            [0; 3]
        }
    }

    /// The union bytes after the first eight that this type uses: `BRECORD.pRecInfo` for
    /// `VT_RECORD` (and the record layout of a UDT array) on 64-bit targets, zero for every
    /// other type.
    pub fn value_tail(&self) -> [u8; PAYLOAD_TAIL] {
        if self.vt == VarType::Record as u16 || self.vt == VT_ARRAY_OF_RECORDS {
            self.data.tail()
        } else {
            [0; PAYLOAD_TAIL]
        }
    }

    /// A `VT_RECORD` core: `BRECORD { pvRecord, pRecInfo }`.
    fn record(record_data: *mut core::ffi::c_void, record_info: *mut core::ffi::c_void) -> Self {
        Self::two_pointers(VarType::Record as u16, record_data, record_info)
    }

    /// A UDT array's core: the `SAFEARRAY*` where `parray` is, and the record layout in the
    /// `pRecInfo` position. VBA keeps a UDT array's layout in its compiled code, never in a
    /// Variant (a UDT array cannot enter one), so this cell is internal to the engine.
    fn record_array(parray: *mut core::ffi::c_void, layout: *const VbaRecordLayout) -> Self {
        Self::two_pointers(VT_ARRAY_OF_RECORDS, parray, layout.cast_mut().cast())
    }

    fn two_pointers(
        vt: u16,
        first: *mut core::ffi::c_void,
        second: *mut core::ffi::c_void,
    ) -> Self {
        Self {
            vt,
            reserved1: 0,
            reserved2: 0,
            reserved3: 0,
            data: VariantData::from_record(first, second),
        }
    }

    /// A core holding one pointer member (`bstrVal`, `punkVal`, `parray`, `byref`) for `vt`.
    pub const fn from_pointer<T>(vt: u16, pointer: *const T) -> Self {
        assert!(VarType::from_u16(vt).is_some(), "unsupported VARTYPE");
        Self {
            vt,
            reserved1: 0,
            reserved2: 0,
            reserved3: 0,
            data: VariantData::from_pointer(pointer),
        }
    }

    /// The pointer member (`bstrVal`, `punkVal`, `parray`, `byref`, `pvRecord`).
    pub const fn pointer(&self) -> *mut core::ffi::c_void {
        self.data.pointer()
    }

    /// `(pvRecord, pRecInfo)` of a `VT_RECORD` core, or `(parray, layout)` of a UDT array's.
    fn record_pointers(&self) -> (*mut core::ffi::c_void, *mut core::ffi::c_void) {
        self.data.record()
    }

    /// The same core with its pointer members rebuilt from exposed addresses (see
    /// [`VariantData::with_exposed_pointers`]); scalars are unchanged.
    fn with_exposed_pointers(mut self) -> Self {
        let two = self.vt == VarType::Record as u16 || self.vt == VT_ARRAY_OF_RECORDS;
        let pointer = matches!(
            self.vtype(),
            VarType::String | VarType::Object | VarType::ArrayVariant | VarType::ByRef
        );
        if two || pointer {
            self.data = self.data.with_exposed_pointers(two);
        }
        self
    }

    pub const fn reserved1(&self) -> u16 {
        self.reserved1
    }

    pub const fn reserved2(&self) -> u16 {
        self.reserved2
    }

    pub const fn reserved3(&self) -> u16 {
        self.reserved3
    }

    #[inline]
    pub fn data_bytes(&self) -> [u8; 8] {
        self.data.bytes()
    }

    pub fn to_wire_bytes(&self) -> [u8; WIRE_SIZE] {
        // Wire bytes carry addresses only; exposing the pointer members lets the trusted
        // decoders (`Variant::from_trusted_wire_bytes`) rebuild them in this process.
        let (first, second) = self.data.record();
        let _ = (first.expose_provenance(), second.expose_provenance());
        let mut out = [0u8; WIRE_SIZE];
        out[0..2].copy_from_slice(&self.vt.to_le_bytes());
        if self.observation_tag().is_none() {
            out[2..4].copy_from_slice(&self.reserved1.to_le_bytes());
            out[4..6].copy_from_slice(&self.reserved2.to_le_bytes());
            out[6..8].copy_from_slice(&self.reserved3.to_le_bytes());
        }
        out[8..16].copy_from_slice(&self.data_bytes());
        out[16..].copy_from_slice(&self.data.tail());
        out
    }

    /// Decode an untrusted raw core after validating its tag.
    ///
    /// Reserved words (except Decimal's) and union bytes beyond the type's member carry no
    /// value, as in COM (see [`Self::value_bytes`]).
    ///
    /// The result is still a non-owning byte carrier. Pointer payloads are not
    /// recovered or dereferenced here; safe owning [`Variant`] admission rejects
    /// them, while trusted live-pointer recovery is explicitly unsafe.
    pub fn from_wire_bytes(bytes: [u8; WIRE_SIZE]) -> Result<Self, String> {
        let vtype_raw = u16::from_le_bytes([bytes[0], bytes[1]]);
        if VarType::from_u16(vtype_raw).is_none() {
            return Err(format!("unsupported VARENUM value: 0x{vtype_raw:04X}"));
        }
        let reserved1 = u16::from_le_bytes([bytes[2], bytes[3]]);
        let reserved2 = u16::from_le_bytes([bytes[4], bytes[5]]);
        let reserved3 = u16::from_le_bytes([bytes[6], bytes[7]]);
        let mut payload = [0u8; 8];
        payload.copy_from_slice(&bytes[8..16]);
        let mut core = Self::from_raw_parts(vtype_raw, reserved1, reserved2, reserved3, payload);
        core.clear_observation_tag();
        if vtype_raw == VarType::Record as u16 || vtype_raw == VT_ARRAY_OF_RECORDS {
            let mut all = [0u8; crate::abi::PAYLOAD_SIZE];
            all.copy_from_slice(&bytes[8..]);
            core.data = VariantData {
                union: Payload { bytes: all },
            };
        }
        Ok(core)
    }
}

/// # Safety
/// `core` must be a `VT_RECORD` core produced by [`Variant::from_com_record`] or
/// [`Variant::from_vba_record`] whose cell is still live for `'a`.
unsafe fn record_cell_of<'a>(core: &VariantCore) -> Option<RecordCell<'a>> {
    let (data, info) = core.record_pointers();
    if data.is_null() {
        return None;
    }
    Some(if !info.is_null() {
        // SAFETY: guaranteed by the caller.
        RecordCell::Com(unsafe { ComRecordRef::from_raw_parts(info, data) })
    } else {
        // SAFETY: guaranteed by the caller.
        RecordCell::Vba(unsafe { &*data.cast::<VbaRecord>() })
    })
}

const POINTER_SIZE: usize = core::mem::size_of::<usize>();
/// `VT_ARRAY | VT_RECORD`: a UDT array, whose cell also carries the record layout.
const VT_ARRAY_OF_RECORDS: u16 = 0x2024;

/// What a `VT_RECORD` cell holds. A COM record is the `BRECORD` of an Automation `VARIANT`
/// (`pvRecord` and its `IRecordInfo`); an engine UDT value has no `IRecordInfo` (VBA gives its
/// own Types none) and keeps a boxed [`VbaRecord`] in `pvRecord`.
#[derive(Debug)]
enum RecordCell<'a> {
    Com(ComRecordRef<'a>),
    Vba(&'a VbaRecord),
}

/// Whether a callee's `VARIANT` of type `vt` can move into the runtime as it is. Scalars: every
/// type the runtime cell holds, including the ones VBA has no declared type for (`VT_I1`,
/// `VT_UI2`, `VT_UI4`, `VT_UI8`): Office VBA keeps those in a Variant (`VarType` 16, 18, 19, 21)
/// and converts them like any number. Arrays: of the types VBA declares (Integer, Long,
/// Single, Double, Currency, Date, String, Object, Error, Boolean, Variant, Unknown, Decimal,
/// Byte, LongLong); an array of the other integer types raises 458 in VBA. Records never move
/// in (see [`Variant::adoption_error_number`]).
fn adoptable_vt(vt: u16) -> bool {
    let element = vt & 0x0FFF;
    let array_element = matches!(element, 0x02..=0x0B | 0x0D | 0x0E | 0x11 | 0x14 | 0x0C);
    match vt & 0xF000 {
        0 => matches!(
            element,
            0x00..=0x0B | 0x0D | 0x0E | 0x10..=0x17
        ),
        0x2000 => array_element,
        _ => false,
    }
}

/// Owning runtime Variant.
///
/// Runtime values retain their historical single-thread ownership boundary.
/// Cross-thread object/carrier transfer requires an explicit, reviewed runtime
/// protocol rather than an accidental auto-trait derived from scalar payloads.
///
/// ```compile_fail
/// use calcvba_automation::Variant;
/// fn require_send<T: Send>() {}
/// require_send::<Variant>();
/// ```
///
/// ```compile_fail
/// use calcvba_automation::Variant;
/// fn require_sync<T: Sync>() {}
/// require_sync::<Variant>();
/// ```
#[repr(transparent)]
pub struct Variant {
    core: VariantCore,
}

impl Variant {
    #[inline]
    fn from_core(core: VariantCore) -> Self {
        #[cfg(any(test, feature = "live-counters"))]
        crate::live_counters::variant_constructed();
        Self { core }
    }

    /// Whether a raw VARTYPE owns a heap resource that requires Drop cleanup.
    #[inline]
    pub const fn raw_vt_needs_drop(vt: u16) -> bool {
        vt >= 0x0008 && (matches!(vt, 0x0008 | 0x0009 | 0x000D | 0x0024) || (vt & 0xF000 == 0x2000))
    }

    /// Whether a raw VARTYPE can be cloned by a plain bitwise copy of `VariantCore`
    /// (no heap allocation, refcount bump, or `VT_BYREF` dereference).
    #[inline]
    pub const fn raw_vt_is_trivial_copy(vt: u16) -> bool {
        vt <= 0x0007 || (vt >= 0x000A && vt <= 0x0017 && vt != 0x000D) || vt == 0xFFF0
    }

    #[cold]
    #[inline(never)]
    fn drop_replaced_core(core: VariantCore) {
        drop(Self { core });
    }

    /// Overwrite this slot with a scalar `VariantCore` in place, running Drop only
    /// when the previous payload owned a heap resource.
    #[inline]
    fn overwrite_scalar_core(&mut self, core: VariantCore) {
        let old_vt = self.core.raw_vt();
        if old_vt < 8 || old_vt == 11 {
            self.core = core;
        } else if Self::raw_vt_needs_drop(old_vt) {
            Self::drop_replaced_core(core::mem::replace(&mut self.core, core));
        } else {
            self.core = core;
        }
    }

    /// Overwrite a known-non-owning scalar slot with `Empty` in place.
    #[inline]
    pub fn set_empty_over_scalar(&mut self) {
        debug_assert!(!Self::raw_vt_needs_drop(self.core.raw_vt()));
        self.core = VariantCore::from_bytes(VarType::Empty, [0; 8]);
    }

    /// Overwrite a known-non-owning scalar slot with a `Long` (`i32`) in place.
    #[inline]
    pub fn set_i32_over_scalar(&mut self, value: i32) {
        debug_assert!(!Self::raw_vt_needs_drop(self.core.raw_vt()));
        let b = value.to_le_bytes();
        self.core = VariantCore::from_bytes(VarType::Long, [b[0], b[1], b[2], b[3], 0, 0, 0, 0]);
    }

    /// Overwrite a known-non-owning scalar slot with a `Double` (`f64`) in place.
    #[inline]
    pub fn set_f64_over_scalar(&mut self, value: f64) {
        debug_assert!(!Self::raw_vt_needs_drop(self.core.raw_vt()));
        self.core = VariantCore::from_bytes(VarType::Double, value.to_le_bytes());
    }

    /// Overwrite a known-non-owning scalar slot with a `Boolean` in place.
    #[inline]
    pub fn set_bool_over_scalar(&mut self, value: bool) {
        debug_assert!(!Self::raw_vt_needs_drop(self.core.raw_vt()));
        let vb_bool: i16 = if value { -1 } else { 0 };
        let b = vb_bool.to_le_bytes();
        self.core = VariantCore::from_bytes(VarType::Boolean, [b[0], b[1], 0, 0, 0, 0, 0, 0]);
    }

    /// Overwrite this slot with `Empty` in place.
    #[inline]
    pub fn set_empty(&mut self) {
        self.overwrite_scalar_core(VariantCore::from_bytes(VarType::Empty, [0; 8]));
    }

    /// Overwrite this slot with a `Long` (`i32`) in place.
    #[inline]
    pub fn set_i32(&mut self, value: i32) {
        let b = value.to_le_bytes();
        self.overwrite_scalar_core(VariantCore::from_bytes(
            VarType::Long,
            [b[0], b[1], b[2], b[3], 0, 0, 0, 0],
        ));
    }

    /// Overwrite this slot with a `Double` (`f64`) in place.
    #[inline]
    pub fn set_f64(&mut self, value: f64) {
        self.overwrite_scalar_core(VariantCore::from_bytes(
            VarType::Double,
            value.to_le_bytes(),
        ));
    }

    /// Overwrite this slot with a `Boolean` in place.
    #[inline]
    pub fn set_bool(&mut self, value: bool) {
        let vb_bool: i16 = if value { -1 } else { 0 };
        let b = vb_bool.to_le_bytes();
        self.overwrite_scalar_core(VariantCore::from_bytes(
            VarType::Boolean,
            [b[0], b[1], 0, 0, 0, 0, 0, 0],
        ));
    }

    /// Overwrite this slot with a `Date` (`f64` serial) in place.
    #[inline]
    pub fn set_date_f64(&mut self, value: f64) {
        self.overwrite_scalar_core(VariantCore::from_bytes(VarType::Date, value.to_le_bytes()));
    }

    /// Overwrite this slot in place with a non-owning scalar `VariantCore`.
    /// Returns `false` (leaving `self` untouched) if `core` is not a trivially copyable scalar.
    #[inline]
    pub fn overwrite_trivial_core(&mut self, core: VariantCore) -> bool {
        if Self::raw_vt_is_trivial_copy(core.raw_vt()) {
            self.overwrite_scalar_core(core);
            true
        } else {
            false
        }
    }

    /// Copy a trivially copyable scalar from `src` into `self` in place (avoiding
    /// `Variant::clone` and intermediate `Variant` construction).
    #[inline]
    pub fn copy_trivial_from(&mut self, src: &Variant) -> bool {
        self.overwrite_trivial_core(src.core)
    }

    /// The raw `VARTYPE` tag without decoding into `VarType`.
    #[inline]
    pub const fn raw_vt(&self) -> u16 {
        self.core.raw_vt()
    }

    pub fn zeroed(vtype: VarType) -> Self {
        Self::from_core(VariantCore::from_bytes(vtype, [0; 8]))
    }

    /// `vbNullString`: a String cell whose BSTR is null.
    pub fn null_string() -> Self {
        Self::zeroed(VarType::String)
    }

    /// An unallocated UDT array (`Dim a() As T`): a null `SAFEARRAY*` with the declared
    /// record layout, which a later `ReDim` or a callee that allocates the array needs.
    pub fn unallocated_record_array(layout: Arc<VbaRecordLayout>) -> Self {
        Self::from_core(VariantCore::record_array(
            core::ptr::null_mut(),
            Arc::into_raw(layout),
        ))
    }

    /// The record layout a UDT array cell carries (allocated or not).
    pub fn record_array_layout(&self) -> Option<Arc<VbaRecordLayout>> {
        let raw = self.record_array_layout_ptr();
        if raw.is_null() {
            return None;
        }
        // SAFETY: a UDT array cell holds one strong reference from `Arc::into_raw`
        // (`from_safearray` / `unallocated_record_array`) until drop; this takes another.
        unsafe {
            Arc::increment_strong_count(raw);
            Some(Arc::from_raw(raw))
        }
    }

    fn record_array_layout_ptr(&self) -> *const VbaRecordLayout {
        let core = &self.referenced_cell().core;
        if core.raw_vt() != VT_ARRAY_OF_RECORDS {
            return core::ptr::null();
        }
        core.record_pointers().1.cast_const().cast()
    }

    pub fn unallocated_array(element_vartype: u16) -> Self {
        let element_vartype = if element_vartype == 0 {
            VT_VARIANT_VALUE
        } else {
            element_vartype
        };
        // An unallocated typed array is `VT_ARRAY | vt` with a null SAFEARRAY*, as in VBA.
        Self::from_core(VariantCore::from_raw_parts(
            0x2000 | element_vartype,
            0,
            0,
            0,
            [0; 8],
        ))
    }

    #[inline]
    pub fn vtype(&self) -> VarType {
        self.core.vtype()
    }

    #[inline]
    pub fn core(&self) -> VariantCore {
        self.core
    }

    /// Associate a host observation with a scalar value in a Variant slot.
    /// The tag survives value copies and is excluded from VBA equality and wire bytes.
    pub fn set_observation_tag(&mut self, tag: NonZeroU32) -> bool {
        if !self.core.permits_observation_tag() {
            return false;
        }
        self.core.reserved1 = OBSERVATION_TAG_MARKER;
        self.core.reserved2 = tag.get() as u16;
        self.core.reserved3 = (tag.get() >> 16) as u16;
        true
    }

    /// Host observation associated with this scalar, if any.
    pub fn observation_tag(&self) -> Option<NonZeroU32> {
        self.core.observation_tag()
    }

    pub(crate) fn clear_observation_tag(&mut self) {
        self.core.clear_observation_tag();
    }

    pub fn reserved1(&self) -> u16 {
        self.core.reserved1()
    }

    pub fn reserved2(&self) -> u16 {
        self.core.reserved2()
    }

    pub fn reserved3(&self) -> u16 {
        self.core.reserved3()
    }

    #[inline]
    pub fn data_bytes(&self) -> [u8; 8] {
        self.core.data_bytes()
    }

    /// See [`VariantCore::value_bytes`].
    pub fn value_bytes(&self) -> [u8; 8] {
        self.core.value_bytes()
    }

    /// See [`VariantCore::value_reserved`].
    pub fn value_reserved(&self) -> [u16; 3] {
        self.core.value_reserved()
    }

    /// This cell as the `VARIANT` a native call reads.
    pub fn as_variant_cell_ptr(&self) -> *const core::ffi::c_void {
        (&raw const *self).cast()
    }

    /// This cell as the `VARIANT` a native call reads and writes.
    pub fn as_variant_cell_mut_ptr(&mut self) -> *mut core::ffi::c_void {
        (&raw mut *self).cast()
    }

    pub fn to_wire_bytes(&self) -> [u8; WIRE_SIZE] {
        // An unallocated array (no bounds) is `VT_ARRAY | vt` with a null SAFEARRAY*, as in VBA,
        // even when the engine keeps a bounds-less descriptor to remember a record layout.
        if self.vtype() == VarType::ArrayVariant && self.safearray_bounds_len().is_none() {
            return VariantCore::from_raw_parts(self.core.raw_vt(), 0, 0, 0, [0; 8])
                .to_wire_bytes();
        }
        self.core.to_wire_bytes()
    }

    /// Decode an untrusted wire value into an owning Variant when no process-local
    /// pointer carrier is involved.
    ///
    /// String, Object, ArrayVariant, Record, and ByRef tags are rejected even when their
    /// address bytes are zero. Callers with a live process-local source must use
    /// [`Self::from_trusted_wire_bytes`] and satisfy its unsafe preconditions.
    pub fn from_wire_bytes(bytes: [u8; WIRE_SIZE]) -> Result<Self, String> {
        let core = VariantCore::from_wire_bytes(bytes)?;
        match core.vtype() {
            VarType::String
            | VarType::Object
            | VarType::ArrayVariant
            | VarType::Record
            | VarType::ByRef => Err(format!(
                "pointer-carrying VARIANT wire bytes for {:?} require trusted in-process provenance",
                core.vtype()
            )),
            _ => Ok(Self::from_core(core)),
        }
    }

    /// Takes ownership of an Automation `VARIANT` a COM callee produced (an `[out, retval]`, or
    /// a value a callee stored through a reference): the cell moves into the runtime as it is, no
    /// copy, with its `vt` kept (`VT_UNKNOWN` stays 13, `VT_I1` stays 16, `VT_UI8` 21).
    /// `Err(vt)` for a cell VBA does not take (an array of `VT_I1`, `VT_UI2`, `VT_UI4` or
    /// `VT_UI8`, `VT_INT`, `VT_UINT`, a reference, a record or an array of records, or any other
    /// `vt` the runtime cell does not hold): the caller still owns `bytes`, clears it and raises
    /// [`Self::adoption_error_number`].
    ///
    /// # Safety
    /// `bytes` is a `VARIANT` the caller owns (its BSTR, interface, `SAFEARRAY` or record are
    /// owned by it and allocated by oleaut32), which nothing frees afterwards on success.
    pub unsafe fn adopt_automation(bytes: [u8; WIRE_SIZE]) -> Result<Self, u16> {
        let vt = u16::from_le_bytes([bytes[0], bytes[1]]);
        if !adoptable_vt(vt) {
            return Err(vt);
        }
        let core = VariantCore::from_wire_bytes(bytes)
            .map_err(|_| vt)?
            .with_exposed_pointers();
        Ok(Self::adopt_core(core))
    }

    /// As [`Self::adopt_automation`], reading the `VARIANT` in place, so its pointers keep their
    /// provenance (no exposed addresses involved).
    ///
    /// # Safety
    /// `cell` points at a readable `VARIANT` the caller owns, with [`Self::adopt_automation`]'s
    /// ownership contract; on success the caller must not clear it.
    pub unsafe fn adopt_automation_cell(cell: *const core::ffi::c_void) -> Result<Self, u16> {
        // SAFETY: a readable VARIANT; its first two bytes are the vt.
        let vt = unsafe { cell.cast::<u16>().read_unaligned() };
        if !adoptable_vt(vt) {
            return Err(vt);
        }
        // SAFETY: a readable, initialised VARIANT laid out as `VariantCore`; the read keeps
        // the provenance of its pointer members.
        let core = unsafe { cell.cast::<VariantCore>().read_unaligned() };
        Ok(Self::adopt_core(core))
    }

    /// The VBA error for a callee's `VARIANT` that [`Self::adopt_automation`] refused: 13 (Type
    /// mismatch) for a record or an array of records, as Office VBA raises at `v = obj.Member`
    /// when the member returns a `VT_RECORD` (whose `IRecordInfo` names no type the project
    /// knows); 458 (a variable uses an Automation type not supported in Visual Basic) for
    /// everything else.
    pub const fn adoption_error_number(vt: u16) -> u16 {
        if vt & 0x0FFF == VarType::Record as u16 {
            13
        } else {
            458
        }
    }

    fn adopt_core(mut core: VariantCore) -> Self {
        core.clear_observation_tag();
        // The callee allocated what the cell holds; from here the runtime frees it, so the live
        // counters see it as one of its own.
        let vt = core.raw_vt();
        let payload = !core.pointer().is_null();
        if payload && vt == 0x0008 {
            crate::live_counters::bstr_allocated();
        } else if payload && vt & 0x2000 != 0 {
            crate::live_counters::safearray_allocated();
        }
        Self::from_core(core)
    }

    /// Rebuilds a Variant from wire bytes that may contain process-local pointer
    /// carriers (`BSTR`, runtime object identity, OxVba-owned SAFEARRAY, or
    /// runtime-owned record payload).
    ///
    /// # Safety
    /// For `String`, `Object`, `ArrayVariant`, and `Record` payloads, the pointer
    /// encoded in the wire bytes must have been produced by `Variant::to_wire_bytes`
    /// in this process and the source allocation/object must still be live for the
    /// whole call. Arbitrary or stale pointer bytes are undefined behavior.
    pub unsafe fn from_trusted_wire_bytes(bytes: [u8; WIRE_SIZE]) -> Result<Self, String> {
        let core = VariantCore::from_wire_bytes(bytes)?.with_exposed_pointers();
        // SAFETY: guaranteed by this unsafe fn's caller.
        unsafe { Self::from_trusted_cell(&core) }
    }

    /// An owning copy of a borrowed cell (`VariantCopy`): strings, arrays and records are copied
    /// and objects `AddRef`'d. The cell's pointers keep their provenance.
    ///
    /// # Safety
    /// `core` is a copy of a live cell (from [`Self::core`] or a `VARIANT` in memory) whose
    /// payload stays live for the call.
    pub unsafe fn from_trusted_cell(core: &VariantCore) -> Result<Self, String> {
        let core = *core;
        match core.vtype() {
            VarType::String => {
                let ptr = core.pointer().cast::<u16>();
                // SAFETY: guaranteed by this unsafe fn's caller.
                let cloned = unsafe { borrow_raw_bstr(ptr) }.try_to_owned()?;
                Ok(Self::copied_string(core, cloned))
            }
            VarType::Object => {
                let ptr = core.pointer().cast::<RawRuntimeIUnknown>();
                // SAFETY: guaranteed by this unsafe fn's caller.
                let object = unsafe { ObjectRef::from_raw_iunknown_addref(ptr) };
                Ok(match object {
                    Some(value) => Self::from_object_ref_with_vt(value, core.raw_vt()),
                    None => Self::null_object_with_vt(core.raw_vt()),
                })
            }
            VarType::ArrayVariant => {
                let ptr = core.pointer();
                let view = Self { core };
                let layout = view.record_array_layout();
                // The view only borrows the wire's pointers.
                core::mem::forget(view);
                // SAFETY: guaranteed by this unsafe fn's caller.
                let Some(array) =
                    (unsafe { SafeArray::try_clone_from_raw_safearray(ptr, layout.clone()) })?
                else {
                    return Ok(match layout {
                        Some(layout) => Self::unallocated_record_array(layout),
                        None => Self::from_core(core),
                    });
                };
                Ok(Self::from_safearray(array))
            }
            VarType::Record => {
                // SAFETY: guaranteed by this unsafe fn's caller.
                match unsafe { record_cell_of(&core) } {
                    Some(RecordCell::Com(record)) => {
                        Ok(Self::from_com_record(record.try_to_owned()?))
                    }
                    Some(RecordCell::Vba(record)) => Ok(Self::from_vba_record(record.try_clone()?)),
                    None => Ok(Self::zeroed(VarType::Record)),
                }
            }
            _ => Ok(Self::from_core(core)),
        }
    }

    #[inline]
    pub fn empty() -> Self {
        Self::from_core(VariantCore::from_bytes(VarType::Empty, [0; 8]))
    }

    #[inline]
    pub fn null() -> Self {
        Self::from_core(VariantCore::from_bytes(VarType::Null, [0; 8]))
    }

    #[inline]
    pub fn from_i16(value: i16) -> Self {
        let b = value.to_le_bytes();
        Self::from_core(VariantCore::from_bytes(
            VarType::Integer,
            [b[0], b[1], 0, 0, 0, 0, 0, 0],
        ))
    }

    #[inline]
    pub fn as_i16(&self) -> Option<i16> {
        if self.core.raw_vt() != VarType::Integer as u16 {
            return None;
        }
        let bytes = self.data_bytes();
        Some(i16::from_le_bytes([bytes[0], bytes[1]]))
    }

    #[inline]
    pub fn from_i32(value: i32) -> Self {
        let b = value.to_le_bytes();
        Self::from_core(VariantCore::from_bytes(
            VarType::Long,
            [b[0], b[1], b[2], b[3], 0, 0, 0, 0],
        ))
    }

    /// A `VT_INT` value (VarType 22), as a COM server returns a machine int.
    #[inline]
    pub fn from_int(value: i32) -> Self {
        let b = value.to_le_bytes();
        Self::from_core(VariantCore::from_bytes(
            VarType::Int,
            [b[0], b[1], b[2], b[3], 0, 0, 0, 0],
        ))
    }

    #[inline]
    pub fn as_i32(&self) -> Option<i32> {
        let vt = self.core.raw_vt();
        if vt != VarType::Long as u16 && vt != VarType::Int as u16 {
            return None;
        }
        let bytes = self.data_bytes();
        Some(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    #[inline]
    pub fn from_i64(value: i64) -> Self {
        Self::from_core(VariantCore::from_bytes(
            VarType::LongLong,
            value.to_le_bytes(),
        ))
    }

    #[inline]
    pub fn as_i64(&self) -> Option<i64> {
        if self.core.raw_vt() != VarType::LongLong as u16 {
            return None;
        }
        Some(i64::from_le_bytes(self.data_bytes()))
    }

    #[inline]
    pub fn from_proc_ref(proc: usize) -> Self {
        Self::from_core(VariantCore::from_bytes(
            VarType::ProcRef,
            (proc as u64).to_le_bytes(),
        ))
    }

    #[inline]
    pub fn as_proc_ref(&self) -> Option<usize> {
        if self.core.raw_vt() != VarType::ProcRef as u16 {
            return None;
        }
        usize::try_from(u64::from_le_bytes(self.data_bytes())).ok()
    }

    #[inline]
    pub fn from_f32(value: f32) -> Self {
        let b = value.to_le_bytes();
        Self::from_core(VariantCore::from_bytes(
            VarType::Single,
            [b[0], b[1], b[2], b[3], 0, 0, 0, 0],
        ))
    }

    #[inline]
    pub fn as_f32(&self) -> Option<f32> {
        if self.core.raw_vt() != VarType::Single as u16 {
            return None;
        }
        let bytes = self.data_bytes();
        Some(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    #[inline]
    pub fn from_f64(value: f64) -> Self {
        Self::from_core(VariantCore::from_bytes(
            VarType::Double,
            value.to_le_bytes(),
        ))
    }

    #[inline]
    pub fn as_f64(&self) -> Option<f64> {
        if self.core.raw_vt() != VarType::Double as u16 {
            return None;
        }
        Some(f64::from_le_bytes(self.data_bytes()))
    }

    #[inline]
    pub fn from_currency_scaled_i64(value: i64) -> Self {
        Self::from_core(VariantCore::from_bytes(
            VarType::Currency,
            value.to_le_bytes(),
        ))
    }

    #[inline]
    pub fn as_currency_scaled_i64(&self) -> Option<i64> {
        if self.core.raw_vt() != VarType::Currency as u16 {
            return None;
        }
        Some(i64::from_le_bytes(self.data_bytes()))
    }

    pub fn from_decimal96(value: Decimal96) -> Self {
        let mut bytes = [0u8; 8];
        bytes[0..4].copy_from_slice(&value.lo.to_le_bytes());
        bytes[4..8].copy_from_slice(&value.mid.to_le_bytes());
        Self::from_core(VariantCore::from_parts(
            VarType::Decimal,
            value.scale_sign,
            (value.hi & 0xFFFF) as u16,
            (value.hi >> 16) as u16,
            bytes,
        ))
    }

    pub fn as_decimal96(&self) -> Option<Decimal96> {
        if self.vtype() != VarType::Decimal {
            return None;
        }
        let bytes = self.data_bytes();
        let lo = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let mid = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let hi = u32::from(self.reserved2()) | (u32::from(self.reserved3()) << 16);
        Some(Decimal96::from_scale_sign(lo, mid, hi, self.reserved1()))
    }

    #[inline]
    pub fn from_date_f64(value: f64) -> Self {
        Self::from_core(VariantCore::from_bytes(VarType::Date, value.to_le_bytes()))
    }

    #[inline]
    pub fn as_date_f64(&self) -> Option<f64> {
        if self.core.raw_vt() != VarType::Date as u16 {
            return None;
        }
        Some(f64::from_le_bytes(self.data_bytes()))
    }

    #[inline]
    pub fn from_bool(value: bool) -> Self {
        let vb_bool: i16 = if value { -1 } else { 0 };
        let b = vb_bool.to_le_bytes();
        Self::from_core(VariantCore::from_bytes(
            VarType::Boolean,
            [b[0], b[1], 0, 0, 0, 0, 0, 0],
        ))
    }

    #[inline]
    pub fn as_bool(&self) -> Option<bool> {
        if self.core.raw_vt() != VarType::Boolean as u16 {
            return None;
        }
        let bytes = self.data_bytes();
        let v = i16::from_le_bytes([bytes[0], bytes[1]]);
        Some(v != 0)
    }

    pub fn from_i8(value: i8) -> Self {
        let mut bytes = [0u8; 8];
        bytes[0] = value as u8;
        Self::from_core(VariantCore::from_bytes(VarType::SignedByte, bytes))
    }

    pub fn as_i8(&self) -> Option<i8> {
        if self.vtype() != VarType::SignedByte {
            return None;
        }
        Some(self.data_bytes()[0] as i8)
    }

    pub fn from_u8(value: u8) -> Self {
        let mut bytes = [0u8; 8];
        bytes[0] = value;
        Self::from_core(VariantCore::from_bytes(VarType::Byte, bytes))
    }

    pub fn as_u8(&self) -> Option<u8> {
        if self.vtype() != VarType::Byte {
            return None;
        }
        Some(self.data_bytes()[0])
    }

    pub fn from_u16(value: u16) -> Self {
        let mut bytes = [0u8; 8];
        bytes[0..2].copy_from_slice(&value.to_le_bytes());
        Self::from_core(VariantCore::from_bytes(VarType::UnsignedInteger, bytes))
    }

    pub fn as_u16(&self) -> Option<u16> {
        if self.vtype() != VarType::UnsignedInteger {
            return None;
        }
        let bytes = self.data_bytes();
        Some(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    pub fn from_u32(value: u32) -> Self {
        let mut bytes = [0u8; 8];
        bytes[0..4].copy_from_slice(&value.to_le_bytes());
        Self::from_core(VariantCore::from_bytes(VarType::UnsignedLong, bytes))
    }

    pub fn from_uint(value: u32) -> Self {
        let mut bytes = [0u8; 8];
        bytes[0..4].copy_from_slice(&value.to_le_bytes());
        Self::from_core(VariantCore::from_bytes(VarType::UnsignedInt, bytes))
    }

    pub fn as_u32(&self) -> Option<u32> {
        if self.vtype() != VarType::UnsignedLong && self.vtype() != VarType::UnsignedInt {
            return None;
        }
        let bytes = self.data_bytes();
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn from_u64(value: u64) -> Self {
        Self::from_core(VariantCore::from_bytes(
            VarType::UnsignedLongLong,
            value.to_le_bytes(),
        ))
    }

    pub fn as_u64(&self) -> Option<u64> {
        if self.vtype() != VarType::UnsignedLongLong {
            return None;
        }
        Some(u64::from_le_bytes(self.data_bytes()))
    }

    /// A `VT_ERROR` cell for VBA error number `code` (`CVErr(code)`). The cell holds the
    /// SCODE, as VBA's does (Excel: `CVErr(2042)` is `&H800A07FA`): a VBA number 0..=65535 is
    /// `FACILITY_CONTROL` (`0x800A0000 | code`); any other value is already an SCODE
    /// (`DISP_E_PARAMNOTFOUND` for a missing argument) and is kept as it is.
    pub fn from_error_code(code: i32) -> Self {
        Self::from_scode(if (0..=0xFFFF).contains(&code) {
            (0x800A_0000u32 | code as u32) as i32
        } else {
            code
        })
    }

    /// A `VT_ERROR` cell holding `scode` exactly.
    pub fn from_scode(scode: i32) -> Self {
        let mut bytes = [0u8; 8];
        bytes[0..4].copy_from_slice(&scode.to_le_bytes());
        Self::from_core(VariantCore::from_bytes(VarType::Error, bytes))
    }

    /// The VBA error number of a `VT_ERROR` cell (`CLng(CVErr(2042))` is 2042): the low word of
    /// a `FACILITY_CONTROL` SCODE, otherwise the SCODE itself.
    pub fn as_error_code(&self) -> Option<i32> {
        let scode = self.as_scode()?;
        Some(if (scode as u32) & 0xFFFF_0000 == 0x800A_0000 {
            scode & 0xFFFF
        } else {
            scode
        })
    }

    /// The SCODE a `VT_ERROR` cell holds.
    pub fn as_scode(&self) -> Option<i32> {
        if self.vtype() != VarType::Error {
            return None;
        }
        let bytes = self.data_bytes();
        Some(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    #[inline]
    pub fn from_string(value: impl Into<BStr>) -> Self {
        let text = value.into();
        let raw = text.into_raw_bstr();
        Self::from_core(VariantCore::from_pointer(VarType::String as u16, raw))
    }

    /// Build a `String` Variant DIRECTLY from raw UTF-16 code units, preserving any
    /// lone/paired surrogate halves verbatim. Unlike [`from_string`] (which goes
    /// through a Rust `&str`/`String` and so can only carry Unicode SCALAR values),
    /// this is the faithful path for `ChrW(&HD83D)` and code-unit-level string
    /// concatenation — VBA strings are UTF-16 sequences that may hold unpaired
    /// surrogates, which a UTF-8 round-trip would replace with U+FFFD.
    pub fn from_utf16_units(units: &[u16]) -> Self {
        Self::from_string(BStr::from_utf16_units(units).expect("BSTR allocation should succeed"))
    }

    pub fn from_utf16_concat(a: &[u16], b: &[u16]) -> Self {
        Self::from_string(BStr::from_utf16_concat(a, b).expect("BSTR allocation should succeed"))
    }

    pub fn from_bstr_bytes(bytes: &[u8]) -> Self {
        Self::from_string(BStr::from_bytes(bytes).expect("BSTR allocation should succeed"))
    }

    /// Borrow a String Variant's UTF-16 code units directly without cloning its BSTR.
    #[inline]
    pub fn borrowed_string_units(&self) -> Option<&[u16]> {
        if self.core.raw_vt() != VarType::String as u16 {
            return None;
        }
        // SAFETY: `self` owns its live BSTR (or null) for the lifetime of `&self`.
        Some(unsafe { crate::bstr::raw_bstr_payload_units(self.core.pointer().cast::<u16>()) })
    }

    /// Borrow a String Variant's raw BSTR bytes directly without cloning its BSTR.
    #[inline]
    pub fn borrowed_string_bytes(&self) -> Option<&[u8]> {
        if self.core.raw_vt() != VarType::String as u16 {
            return None;
        }
        // SAFETY: `self` owns its live BSTR (or null) for the lifetime of `&self`.
        Some(unsafe { crate::bstr::raw_bstr_payload_bytes(self.core.pointer().cast::<u16>()) })
    }

    /// The String Variant's raw UTF-16 code units (none for a non-string), preserving
    /// surrogate halves verbatim — the faithful counterpart to a lossy `as_str`.
    pub fn string_units(&self) -> Option<Vec<u16>> {
        self.borrowed_string_units().map(<[u16]>::to_vec)
    }

    pub fn string_bytes(&self) -> Option<Vec<u8>> {
        self.borrowed_string_bytes().map(<[u8]>::to_vec)
    }

    #[inline]
    pub fn string_byte_len(&self) -> Option<u32> {
        if self.core.raw_vt() != VarType::String as u16 {
            return None;
        }
        // SAFETY: `self` owns its live BSTR (or null) for the lifetime of `&self`.
        Some(unsafe { crate::bstr::raw_bstr_byte_len(self.core.pointer().cast::<u16>()) })
    }

    pub fn as_bstr(&self) -> Option<BStr> {
        self.try_as_bstr()
            .expect("String Variant BSTR clone should succeed")
    }

    pub fn try_as_bstr(&self) -> Result<Option<BStr>, String> {
        if self.vtype() != VarType::String {
            return Ok(None);
        }
        // SAFETY: vtype was checked to be String above, so the payload is null or the BSTR
        // pointer this Variant owns until drop. BorrowedBStr has no destructor, so
        // error or unwind while cloning cannot take the source allocation with it.
        Ok(Some(
            unsafe { borrow_raw_bstr(self.core.pointer().cast::<u16>()) }.try_to_owned()?,
        ))
    }

    pub fn string_core(&self) -> Option<OwnedBStrCore> {
        self.as_bstr().map(|text| text.owned_core())
    }

    pub fn from_object_ref(value: ObjectRef) -> Self {
        let raw = value.into_raw_iunknown();
        Self::from_core(VariantCore::from_pointer(VarType::Object as u16, raw))
    }

    /// Takes ownership of an interface reference as an Automation VT_UNKNOWN value.
    pub fn from_unknown_ref(value: ObjectRef) -> Self {
        Self::from_core(VariantCore::from_pointer(0x000D, value.into_raw_iunknown()))
    }

    /// An object cell keeping `vt` (`VT_DISPATCH` 9, or `VT_UNKNOWN` 13 for an interface that was
    /// never queried for `IDispatch`).
    pub(crate) fn from_object_ref_with_vt(value: ObjectRef, vt: u16) -> Self {
        if vt == 0x000D {
            Self::from_unknown_ref(value)
        } else {
            Self::from_object_ref(value)
        }
    }

    /// A null interface cell keeping `VT_UNKNOWN` (13); any other `vt` is `Nothing`.
    pub(crate) fn null_object_with_vt(vt: u16) -> Self {
        if vt == 0x000D {
            Self::from_core(VariantCore::from_pointer(0x000D, std::ptr::null::<u8>()))
        } else {
            Self::nothing()
        }
    }

    pub fn nothing() -> Self {
        Self::from_core(VariantCore::from_bytes(VarType::Object, [0; 8]))
    }

    #[inline]
    pub fn as_object_ref(&self) -> Option<ObjectRef> {
        let vt = self.core.raw_vt();
        if vt != VarType::Object as u16 && vt != 0x000D {
            return None;
        }
        // SAFETY: vtype was checked to be Object above, so the payload is null or the
        // IUnknown pointer on which this Variant holds one retained reference until drop,
        // keeping the object alive for the AddRef taken here on behalf of the returned
        // ObjectRef.
        unsafe {
            ObjectRef::from_raw_iunknown_addref(self.core.pointer().cast::<RawRuntimeIUnknown>())
        }
    }

    /// A `VT_BYREF | vt` cell referring to storage of type `vt` at `target` (for `VT_ARRAY | vt`
    /// the `SAFEARRAY*` slot), as VBA passes a typed variable to a ByRef Variant parameter. The
    /// cell owns nothing.
    ///
    /// # Safety
    /// `target` is live storage of type `vt` for as long as the cell is read or written.
    pub unsafe fn by_ref(vt: u16, target: *mut u8) -> Self {
        Self::from_core(VariantCore::from_pointer(0x4000 | vt, target))
    }

    /// A copy of a `VT_BYREF` cell that refers to the same target (a reference passed on to a
    /// nested call is the same reference). Any other cell clones as usual.
    pub fn clone_reference(&self) -> Self {
        if self.vtype() == VarType::ByRef {
            Self::from_core(self.core)
        } else {
            self.clone()
        }
    }

    /// Whether this cell holds an object, directly or through a `VT_BYREF` reference (a typed
    /// object variable or a Variant holding one, passed ByRef).
    pub fn holds_object_through_ref(&self) -> bool {
        let Some(cell) = self.end_of_references() else {
            return false;
        };
        match cell.byref_target() {
            None => cell.vtype() == VarType::Object,
            Some((target, _)) => matches!(target, 0x09 | 0x0D),
        }
    }

    /// The Variant at the end of a chain of `VT_BYREF | VT_VARIANT` cells, this one when it is
    /// none. `None` for a chain longer than any call makes, such as one that runs in a circle.
    fn end_of_references(&self) -> Option<&Variant> {
        const MOST_REFERENCES: usize = 32;
        let mut cell = self;
        for _ in 0..=MOST_REFERENCES {
            let Some((0x0C, target)) = cell.byref_target() else {
                return Some(cell);
            };
            // SAFETY: a VT_BYREF | VT_VARIANT cell refers to a live Variant (`by_ref`'s
            // contract), which outlives the cell that refers to it.
            cell = unsafe { &*target.cast::<Variant>() };
        }
        None
    }

    /// The target type (`vt` without `VT_BYREF`, `VT_ARRAY` kept) and address of a `VT_BYREF`
    /// cell.
    #[inline]
    pub fn byref_target(&self) -> Option<(u16, *mut u8)> {
        let vt = self.core.raw_vt();
        let hi = vt & 0xF000;
        if hi != 0x4000 && hi != 0x6000 {
            return None;
        }
        Some((vt & !0x4000, self.core.pointer().cast()))
    }

    /// The value a `VT_BYREF` cell refers to (VBA's `VariantCopyInd`).
    fn byref_value(&self) -> Result<Variant, String> {
        let (vt, ptr) = self
            .byref_target()
            .ok_or_else(|| "not a VT_BYREF cell".to_string())?;
        if vt & 0x2000 != 0 {
            // SAFETY: a VT_BYREF | VT_ARRAY cell refers to a live SAFEARRAY* slot.
            let raw = unsafe { ptr.cast::<*mut core::ffi::c_void>().read() };
            // SAFETY: the slot holds a live descriptor or null.
            return Ok(
                match unsafe { SafeArray::try_clone_from_raw_safearray(raw, None) }? {
                    Some(array) => Self::from_safearray(array),
                    None => Self::unallocated_array(vt & 0x0FFF),
                },
            );
        }
        // SAFETY: a VT_BYREF cell refers to live storage of type `vt` (`by_ref`'s contract).
        unsafe {
            Ok(match vt {
                0x02 => Self::from_i16(ptr.cast::<i16>().read_unaligned()),
                0x03 => Self::from_i32(ptr.cast::<i32>().read_unaligned()),
                0x04 => Self::from_f32(ptr.cast::<f32>().read_unaligned()),
                0x05 => Self::from_f64(ptr.cast::<f64>().read_unaligned()),
                0x06 => Self::from_currency_scaled_i64(ptr.cast::<i64>().read_unaligned()),
                0x07 => Self::from_date_f64(ptr.cast::<f64>().read_unaligned()),
                0x08 => Self::from_string(
                    borrow_raw_bstr(ptr.cast::<*mut u16>().read_unaligned()).try_to_owned()?,
                ),
                0x09 | 0x0D => {
                    let raw = ptr.cast::<*mut RawRuntimeIUnknown>().read_unaligned();
                    match ObjectRef::from_raw_iunknown_addref(raw) {
                        Some(object) => Self::from_object_ref_with_vt(object, vt),
                        None => Self::null_object_with_vt(vt),
                    }
                }
                0x0A => Self::from_scode(ptr.cast::<i32>().read_unaligned()),
                0x0B => Self::from_bool(ptr.cast::<i16>().read_unaligned() != 0),
                0x0C => self
                    .end_of_references()
                    .ok_or("a VT_BYREF Variant refers to itself")?
                    .try_clone()?,
                0x0E => {
                    // DECIMAL: wReserved(2) scale+sign(2) Hi32(4) Lo32(4) Mid32(4).
                    let scale_sign = ptr.add(2).cast::<u16>().read_unaligned();
                    let hi = ptr.add(4).cast::<u32>().read_unaligned();
                    let lo = ptr.add(8).cast::<u32>().read_unaligned();
                    let mid = ptr.add(12).cast::<u32>().read_unaligned();
                    Self::from_decimal96(Decimal96::from_scale_sign(lo, mid, hi, scale_sign))
                }
                0x10 => Self::from_i8(ptr.cast::<i8>().read_unaligned()),
                0x11 => Self::from_u8(ptr.read()),
                0x12 => Self::from_u16(ptr.cast::<u16>().read_unaligned()),
                0x13 => Self::from_u32(ptr.cast::<u32>().read_unaligned()),
                0x14 => Self::from_i64(ptr.cast::<i64>().read_unaligned()),
                0x15 => Self::from_u64(ptr.cast::<u64>().read_unaligned()),
                0x16 => Self::from_int(ptr.cast::<i32>().read_unaligned()),
                0x17 => Self::from_uint(ptr.cast::<u32>().read_unaligned()),
                other => return Err(format!("unsupported VT_BYREF target type {other:#06X}")),
            })
        }
    }

    /// Store `value` into the storage a `VT_BYREF` cell refers to. `value` already has the
    /// target's type (the caller applies VBA's assignment coercion); the target's previous
    /// value is released.
    ///
    /// # Safety
    /// This is a `VT_BYREF` cell whose target is live and not otherwise borrowed.
    pub unsafe fn write_through(&self, value: Variant) -> Result<(), String> {
        let (vt, ptr) = self
            .byref_target()
            .ok_or_else(|| "not a VT_BYREF cell".to_string())?;
        let mismatch = || format!("VT_BYREF {vt:#06X} target given {:?}", value.vtype());
        if vt & 0x2000 != 0 {
            if value.vtype() != VarType::ArrayVariant || value.core.raw_vt() != vt {
                return Err(mismatch());
            }
            let raw = match value.try_as_safearray()? {
                Some(array) => array.into_raw_safearray_ptr(),
                None => core::ptr::null_mut(),
            };
            // SAFETY: the target is a live SAFEARRAY* slot that owns its previous descriptor.
            unsafe {
                let previous = ptr.cast::<*mut core::ffi::c_void>().replace(raw);
                drop(SafeArray::from_raw_safearray_owned(previous, None));
            }
            return Ok(());
        }
        // SAFETY: the target is live storage of type `vt` (this fn's contract); each arm writes
        // exactly that type and releases what the slot owned.
        unsafe {
            match vt {
                0x0C => drop(ptr.cast::<Variant>().replace(value)),
                0x08 => {
                    let text = value.try_as_bstr()?.ok_or_else(mismatch)?;
                    let previous = ptr.cast::<*mut u16>().replace(text.into_raw_bstr());
                    drop(BStr::from_raw_bstr(previous));
                }
                0x09 | 0x0D => {
                    if value.vtype() != VarType::Object {
                        return Err(mismatch());
                    }
                    let raw = value
                        .as_object_ref()
                        .map_or(core::ptr::null_mut(), ObjectRef::into_raw_iunknown);
                    let previous = ptr.cast::<*mut RawRuntimeIUnknown>().replace(raw);
                    drop(ObjectRef::from_raw_iunknown_owned(previous));
                }
                0x0E => {
                    let decimal = value.as_decimal96().ok_or_else(mismatch)?;
                    // Only the 12 payload bytes after wReserved are the target's.
                    ptr.add(2).cast::<u16>().write_unaligned(decimal.scale_sign);
                    ptr.add(4).cast::<u32>().write_unaligned(decimal.hi);
                    ptr.add(8).cast::<u32>().write_unaligned(decimal.lo);
                    ptr.add(12).cast::<u32>().write_unaligned(decimal.mid);
                }
                _ => {
                    let target = Self::from_core(VariantCore::from_raw_parts(vt, 0, 0, 0, [0; 8]));
                    if value.vtype() != target.vtype() {
                        return Err(mismatch());
                    }
                    let width = value.core.value_width();
                    ptr.copy_from_nonoverlapping(value.data_bytes().as_ptr(), width);
                }
            }
        }
        Ok(())
    }

    pub fn from_safearray(value: SafeArray) -> Self {
        // The tag carries the element type: `VT_ARRAY | vt`, as Automation stores it.
        let vt = 0x2000 | value.element_vartype();
        if let Some(layout) = value.vba_record_layout() {
            let raw = value.into_raw_safearray_ptr();
            return Self::from_core(VariantCore::record_array(raw, Arc::into_raw(layout)));
        }
        let raw = value.into_raw_safearray_ptr();
        Self::from_core(VariantCore::from_pointer(vt, raw))
    }

    /// A non-owning array view of a SAFEARRAY descriptor owned elsewhere (a record's
    /// dynamic-array field), for in-place element access. It is never dropped.
    ///
    /// # Safety
    /// `raw` is a live, non-null SAFEARRAY descriptor with element type `element_vt` (and
    /// record layout `record` for a UDT array) that outlives the view.
    pub(crate) unsafe fn borrowed_array_view(
        raw: *mut core::ffi::c_void,
        element_vt: u16,
        record: Option<&Arc<VbaRecordLayout>>,
    ) -> core::mem::ManuallyDrop<Self> {
        if let Some(layout) = record {
            // The view borrows the caller's layout reference; it is never dropped.
            return core::mem::ManuallyDrop::new(Self {
                core: VariantCore::record_array(raw, Arc::as_ptr(layout)),
            });
        }
        core::mem::ManuallyDrop::new(Self {
            core: VariantCore::from_pointer(0x2000 | element_vt, raw),
        })
    }

    pub fn as_safearray(&self) -> Option<SafeArray> {
        self.try_as_safearray()
            .expect("Array Variant SAFEARRAY clone should succeed")
    }

    pub fn try_as_safearray(&self) -> Result<Option<SafeArray>, String> {
        if self.vtype() == VarType::ByRef {
            return self.byref_value()?.try_as_safearray();
        }
        if self.vtype() != VarType::ArrayVariant {
            return Ok(None);
        }
        // SAFETY: vtype was checked to be ArrayVariant above, so the payload is null or
        // the OxVba SAFEARRAY descriptor this Variant owns until drop (set by
        // `from_safearray`/clone); `clone_from_raw_safearray` verifies the provenance
        // prefix and deep-clones, leaving ownership with this Variant.
        unsafe {
            SafeArray::try_clone_from_raw_safearray(self.core.pointer(), self.record_array_layout())
        }
    }

    /// The `SAFEARRAY*` an array cell holds (null when unallocated or not an array).
    pub fn raw_safearray_ptr(&self) -> *mut core::ffi::c_void {
        self.array_descriptor().unwrap_or(core::ptr::null_mut())
    }

    /// The `SAFEARRAY*` this cell holds, or refers to through `VT_BYREF | VT_ARRAY` or
    /// `VT_BYREF | VT_VARIANT` (null when unallocated); `None` for a non-array. In-place element
    /// access uses it, so a ByRef parameter bound to an array reads and writes the caller's.
    fn array_descriptor(&self) -> Option<*mut core::ffi::c_void> {
        match self.vtype() {
            VarType::ArrayVariant => Some(self.core.pointer()),
            VarType::ByRef => {
                let (vt, target) = self.byref_target()?;
                if vt == VT_VARIANT_VALUE {
                    return self.referenced_cell().array_descriptor();
                }
                // SAFETY: a `VT_BYREF | VT_ARRAY` reference targets a live `SAFEARRAY*` slot.
                (vt & 0x2000 != 0)
                    .then(|| unsafe { target.cast::<*mut core::ffi::c_void>().read() })
            }
            _ => None,
        }
    }

    /// The BSTR a String cell holds (null for `vbNullString` or a non-String).
    #[inline]
    pub fn raw_bstr_ptr(&self) -> *mut u16 {
        if self.vtype() != VarType::String {
            return core::ptr::null_mut();
        }
        self.core.pointer().cast::<u16>()
    }

    /// A pointer to the union payload (offset 8) of the cell at `cell`, with the cell's
    /// provenance: the storage a `VT_BYREF` reference to a typed variable points at.
    pub fn payload_ptr(cell: *mut Variant) -> *mut u8 {
        cell.cast::<u8>().wrapping_add(crate::abi::PAYLOAD_OFFSET)
    }

    /// The address of this cell's union payload (offset 8): where a typed variable's value,
    /// a String's BSTR or an object's interface pointer is stored.
    pub fn payload_address(&self) -> usize {
        (self as *const Self)
            .expose_provenance()
            .wrapping_add(crate::abi::PAYLOAD_OFFSET)
    }

    /// The memory and layout of the engine UDT value this cell holds.
    #[doc(hidden)]
    pub fn engine_record_memory(&self) -> Option<(*mut u8, Arc<VbaRecordLayout>)> {
        if self.vtype() != VarType::Record {
            return None;
        }
        let (data, info) = self.core.record_pointers();
        if data.is_null() || !info.is_null() {
            return None;
        }
        let record = data.cast::<VbaRecord>();
        // SAFETY: an engine record cell owns this box (`from_vba_record`); the record's
        // memory is its own allocation, addressed without borrowing the cell.
        unsafe { Some(((*record).data_mut_ptr(), Arc::clone((*record).layout()))) }
    }

    /// Whether this holds an allocated fixed-size array (`FADF_FIXEDSIZE`).
    pub fn is_fixed_size_array(&self) -> bool {
        if self.vtype() != VarType::ArrayVariant {
            return false;
        }
        // SAFETY: an ArrayVariant owns its descriptor (or null) until drop; the view only
        // reads `fFeatures`.
        unsafe { SafeArray::borrow_raw(self.core.pointer(), None) }
            .is_some_and(|array| array.is_fixed_size())
    }

    /// The Variant this refers to (`VT_BYREF | VT_VARIANT`), or this one.
    pub fn referenced_cell(&self) -> &Variant {
        match self.byref_target() {
            // SAFETY: a `VT_BYREF | VT_VARIANT` reference targets a live engine cell.
            Some((0x0C, target)) => unsafe { &*target.cast::<Variant>() },
            _ => self,
        }
    }

    /// [`Self::referenced_cell`], to change it.
    pub fn referenced_cell_mut(&mut self) -> &mut Variant {
        match self.byref_target() {
            // SAFETY: as above; the reference is the one path to that cell this call uses.
            Some((0x0C, target)) => unsafe { &mut *target.cast::<Variant>() },
            _ => self,
        }
    }

    /// Whether this holds, or refers to, a fixed-size array.
    pub fn refers_to_fixed_size_array(&self) -> bool {
        self.referenced_cell()
            .array_descriptor()
            .is_some_and(|raw| {
                // SAFETY: an array cell (or the slot a reference targets) owns its descriptor or
                // null; the view only reads `fFeatures`.
                unsafe { SafeArray::borrow_raw(raw, None) }
                    .is_some_and(|array| array.is_fixed_size())
            })
    }

    /// Give an array being assigned into `target` the storage kind VBA gives it: a copy is a
    /// dynamic array (Excel: `v = fixedLongs` is `&H80`, not `&H92`), unless `target` is itself
    /// a fixed-size array being written back (a ByRef copy-out into its own variable).
    pub fn adopt_assignment_target_fixedness(&mut self, target: &Variant) {
        if self.vtype() != VarType::ArrayVariant {
            return;
        }
        let fixed = target.is_fixed_size_array();
        if self.is_fixed_size_array() == fixed {
            return;
        }
        let raw = self.core.pointer();
        // SAFETY: `&mut self` gives exclusive access to the descriptor this ArrayVariant owns;
        // the view only rewrites its fixed-size bits.
        let view = unsafe { SafeArray::borrow_raw(raw, None) };
        if let Some(mut array) = view {
            array.set_fixed_size(fixed);
        }
    }

    /// `ReDim` into this cell as VBA does it (`SafeArrayRedim`): when the cell holds, or refers
    /// to, an allocated array of `array`'s rank and element layout, `array`'s bounds and storage
    /// move into that descriptor, which keeps its address, and the old storage comes back to be
    /// dropped. `Err(array)` when there is no such descriptor (unallocated, another rank or
    /// element type): the caller stores `array` as a new value. The caller checks locks first.
    pub fn redim_in_place(&mut self, mut array: SafeArray) -> Result<SafeArray, SafeArray> {
        let Some(raw) = self.array_descriptor() else {
            return Err(array);
        };
        // SAFETY: an array cell (or the slot a reference targets) owns its descriptor or null;
        // `&mut self` gives exclusive access while the storage is exchanged.
        let Some(mut current) = (unsafe { SafeArray::borrow_raw(raw, array.vba_record_layout()) })
        else {
            return Err(array);
        };
        if current.bounds().is_none() || !current.swap_storage(&mut array) {
            return Err(array);
        }
        Ok(array)
    }

    /// `ReDim Preserve` of the array this cell holds or refers to
    /// ([`SafeArray::resize_last_dimension`]). `false`, with nothing changed, when that cannot
    /// do it or the array is locked; the caller then builds the new array and reports errors.
    pub fn resize_array_in_place(&mut self, bounds: &[SafeArrayBound]) -> bool {
        if self.holds_locked_array() || self.record_array_layout().is_some() {
            return false;
        }
        self.array_descriptor().is_some_and(|raw| {
            // SAFETY: an array cell (or the slot a reference targets) owns its descriptor or
            // null; `&mut self` gives exclusive access while its storage is replaced.
            unsafe { SafeArray::borrow_raw(raw, None) }
                .is_some_and(|mut array| array.resize_last_dimension(bounds))
        })
    }

    /// A lock on the array this cell holds or refers to (`None` for a non-array or an
    /// unallocated one): what `For Each` holds while it walks the array.
    pub fn lock_array(&self) -> Option<crate::safe_array::ArrayLock> {
        let cell = match self.byref_target() {
            // SAFETY: a `VT_BYREF | VT_VARIANT` reference targets a live engine cell.
            Some((0x0C, target)) => unsafe { &*target.cast::<Variant>() },
            _ => self,
        };
        // SAFETY: an array cell's descriptor is null or live, and a locked descriptor is
        // orphaned rather than freed, so it outlives the lock.
        unsafe { crate::safe_array::ArrayLock::new(cell.array_descriptor()?) }
    }

    /// Whether this holds, or refers to, an array that is locked (an element of it is out as a
    /// ByRef argument): replacing it raises error 10 in VBA.
    #[inline]
    pub fn holds_locked_array(&self) -> bool {
        let hi = self.core.raw_vt() & 0xF000;
        if hi != 0x2000 && hi != 0x4000 && hi != 0x6000 {
            return false;
        }
        self.holds_locked_array_slow()
    }

    #[cold]
    #[inline(never)]
    fn holds_locked_array_slow(&self) -> bool {
        let cell = match self.byref_target() {
            // SAFETY: a `VT_BYREF | VT_VARIANT` reference targets a live engine cell.
            Some((0x0C, target)) => unsafe { &*target.cast::<Variant>() },
            _ => self,
        };
        cell.array_descriptor()
            // SAFETY: an array cell's descriptor is null or live.
            .is_some_and(|raw| unsafe { crate::safe_array::is_locked_raw(raw) })
    }

    /// Whether this is an array cell or a `VT_BYREF | VT_ARRAY` reference to one (an array
    /// element or UDT field passed ByRef): element access works the same on both.
    pub fn holds_array(&self) -> bool {
        self.array_descriptor().is_some()
    }

    pub fn array_element_vartype(&self) -> Option<u16> {
        self.array_descriptor()?;
        Some(self.referenced_cell().core.raw_vt() & 0x0FFF)
    }

    /// The array this cell holds or refers to, where it is; `None` for no array or an
    /// unallocated one.
    pub fn borrow_array(&self) -> Option<impl std::ops::Deref<Target = SafeArray> + '_> {
        let raw = self.array_descriptor()?;
        // SAFETY: an array cell's descriptor is null or live, and the view, which only reads,
        // ends before `self` can change.
        unsafe { SafeArray::borrow_raw(raw, self.record_array_layout()) }
    }

    /// The 16-byte interface IID (`psa - 16` / `SafeArrayGetIID`) of an allocated
    /// `FADF_HAVEIID` array this cell holds or refers to.
    pub fn array_element_iid(&self) -> Option<[u8; 16]> {
        let cell = match self.byref_target() {
            // SAFETY: a `VT_BYREF | VT_VARIANT` reference targets a live engine cell.
            Some((0x0C, target)) => unsafe { &*target.cast::<Variant>() },
            _ => self,
        };
        let raw = cell.array_descriptor()?;
        // SAFETY: an array cell's descriptor is null or live; the view only reads its
        // `fFeatures` and hidden prefix.
        unsafe { SafeArray::borrow_raw(raw, None) }.and_then(|array| array.iid())
    }

    pub fn set_safearray_element(&mut self, index: usize, value: &Variant) -> Result<(), String> {
        let Some(raw) = self.array_descriptor() else {
            return Err(format!(
                "expected Array Variant for SAFEARRAY element write, got {:?}",
                self.vtype()
            ));
        };
        // SAFETY: `&mut self` proves exclusive access to this Variant. An
        // ArrayVariant owns its raw SAFEARRAY descriptor until drop, so mutating
        // one element through the descriptor preserves ownership and aliases no
        // other safe reference to the same descriptor.
        unsafe {
            SafeArray::set_raw_safearray_variant_element(
                raw,
                self.record_array_layout(),
                index,
                value,
            )
        }
    }

    pub fn safearray_i32_element(&self, index: usize) -> Option<Result<Option<i32>, String>> {
        let raw = self.array_descriptor()?;
        // SAFETY: vtype was checked to be ArrayVariant, so the payload is this
        // Variant's owned raw OxVba descriptor. The raw helper borrows without
        // taking ownership and returns `Ok(None)` for non-i32 element arrays.
        Some(unsafe { SafeArray::raw_safearray_i32_element(raw, index) })
    }

    pub fn set_safearray_i32_element(
        &mut self,
        index: usize,
        value: i32,
    ) -> Option<Result<bool, String>> {
        let raw = self.array_descriptor()?;
        // SAFETY: `&mut self` proves exclusive access to this ArrayVariant's
        // owned descriptor. The raw helper returns `Ok(false)` for non-i32
        // element arrays so callers can keep the generic fallback.
        Some(unsafe { SafeArray::set_raw_safearray_i32_element(raw, index, value) })
    }

    /// Reads one SAFEARRAY element **without cloning the whole array** — O(1) in
    /// array length. `None` if this Variant does not hold an array. This is the
    /// O(1) element-read counterpart to [`Self::set_safearray_element`]; reading
    /// via [`Self::as_safearray`] deep-clones the entire backing store (O(N)) and
    /// must not be used for per-element access in a loop.
    pub fn safearray_element(&self, index: usize) -> Option<Result<Variant, String>> {
        let raw = self.array_descriptor()?;
        // SAFETY: vtype was checked to be ArrayVariant, so the payload is this
        // Variant's owned raw OxVba descriptor; the raw reader borrows it without
        // taking ownership (leaving this Variant the owner until drop).
        Some(unsafe {
            SafeArray::raw_safearray_variant_element(raw, self.record_array_layout(), index)
        })
    }

    /// Reads the array's bounds and element count **without cloning the element
    /// payload** — O(rank). `None` if this Variant does not hold an array.
    pub fn safearray_bounds_len(&self) -> Option<(Vec<SafeArrayBound>, usize)> {
        let raw = self.array_descriptor()?;
        // SAFETY: as in `safearray_element` — borrow the owned descriptor without
        // taking ownership.
        unsafe { SafeArray::raw_safearray_bounds_len(raw) }
    }

    /// [`Self::safearray_bounds_len`], also for a reference to a Variant that holds an array (a
    /// ByRef parameter bound to an element of an array of arrays).
    pub fn array_bounds(&self) -> Option<Vec<SafeArrayBound>> {
        self.end_of_references()?
            .safearray_bounds_len()
            .map(|(bounds, _)| bounds)
    }

    /// Reads one element of a 1D array without allocating a bounds `Vec`.
    /// Returns `None` if this Variant is not an allocated 1D array.
    #[inline]
    pub fn safearray_1d_read(&self, subscript: i32) -> Option<Result<Variant, (i32, String)>> {
        let raw = self.array_descriptor()?;
        let layout = self.record_array_layout_ptr();
        if layout.is_null() && self.array_element_vartype() == Some(0x0024) {
            return None;
        }
        // SAFETY: `self` owns the live descriptor (and record layout if `VT_ARRAY | VT_RECORD`).
        unsafe { SafeArray::raw_safearray_1d_read(raw, layout, subscript) }
    }

    /// Writes one element of a 1D array in place without allocating a bounds `Vec`.
    /// Returns `None` if this Variant is not an allocated 1D array.
    #[inline]
    pub fn safearray_1d_write(
        &mut self,
        subscript: i32,
        value: &Variant,
    ) -> Option<Result<(), (i32, String)>> {
        let raw = self.array_descriptor()?;
        let layout = self.record_array_layout_ptr();
        if layout.is_null() && self.array_element_vartype() == Some(0x0024) {
            return None;
        }
        // SAFETY: `&mut self` grants exclusive access to the owned descriptor and layout.
        unsafe { SafeArray::raw_safearray_1d_write(raw, layout, subscript, value) }
    }

    /// Reads a single field of an element in a 1D UDT array in place, with zero record cloning.
    /// Returns `None` if this Variant is not an allocated 1D UDT (`VT_ARRAY | VT_RECORD`) array.
    #[inline]
    pub fn safearray_1d_record_field_read(
        &self,
        subscript: i32,
        field_index: usize,
    ) -> Option<Result<Variant, (i32, String)>> {
        let core = &self.referenced_cell().core;
        if core.raw_vt() != VT_ARRAY_OF_RECORDS {
            return None;
        }
        let (raw, layout_raw) = core.record_pointers();
        if raw.is_null() || layout_raw.is_null() {
            return None;
        }
        // SAFETY: `VT_ARRAY_OF_RECORDS` owns its live SAFEARRAY and `Arc<VbaRecordLayout>`.
        let layout = unsafe { &*layout_raw.cast::<VbaRecordLayout>() };
        // SAFETY: `self` grants shared access to the live record array and its layout.
        unsafe {
            SafeArray::raw_safearray_1d_record_field_read(raw, layout, subscript, field_index)
        }
    }

    /// Writes a single field of an element in a 1D UDT array in place, with zero record cloning.
    /// Returns `None` if this Variant is not an allocated 1D UDT (`VT_ARRAY | VT_RECORD`) array.
    #[inline]
    pub fn safearray_1d_record_field_write(
        &mut self,
        subscript: i32,
        field_index: usize,
        value: &Variant,
    ) -> Option<Result<(), (i32, String)>> {
        let core = &self.referenced_cell().core;
        if core.raw_vt() != VT_ARRAY_OF_RECORDS {
            return None;
        }
        let (raw, layout_raw) = core.record_pointers();
        if raw.is_null() || layout_raw.is_null() {
            return None;
        }
        // SAFETY: `VT_ARRAY_OF_RECORDS` owns its live SAFEARRAY and `Arc<VbaRecordLayout>`.
        let layout = unsafe { &*layout_raw.cast::<VbaRecordLayout>() };
        // SAFETY: `&mut self` grants exclusive access to the live record array and its layout.
        unsafe {
            SafeArray::raw_safearray_1d_record_field_write(
                raw,
                layout,
                subscript,
                field_index,
                value,
            )
        }
    }

    /// Reads an element of a 1D array directly into `dst`, avoiding temporary `Variant`
    /// construction for `Long` and `Double` arrays.
    #[inline]
    pub fn safearray_1d_read_into(
        &self,
        subscript: i32,
        dst: &mut Variant,
    ) -> Option<Result<(), (i32, String)>> {
        let vt = self.core.raw_vt();
        if vt == 0x2003 {
            let raw = self.core.pointer();
            // SAFETY: `VT_ARRAY | VT_I4` owns its live descriptor (or null) for `&self`.
            return unsafe { SafeArray::raw_safearray_1d_read_i32_into(raw, subscript, dst) };
        }
        if vt == 0x2005 {
            let raw = self.core.pointer();
            // SAFETY: `VT_ARRAY | VT_R8` owns its live descriptor (or null) for `&self`.
            return unsafe { SafeArray::raw_safearray_1d_read_f64_into(raw, subscript, dst) };
        }
        let raw = self.array_descriptor()?;
        let layout = self.record_array_layout_ptr();
        if layout.is_null() && self.array_element_vartype() == Some(0x0024) {
            return None;
        }
        // SAFETY: `self` owns its descriptor and layout for the borrow.
        unsafe { SafeArray::raw_safearray_1d_read_into(raw, layout, subscript, dst) }
    }

    /// Writes an `i32` into a 1D non-record array without temporary `Variant` construction.
    #[inline]
    pub fn safearray_1d_write_i32(
        &mut self,
        subscript: i32,
        value: i32,
    ) -> Option<Result<(), (i32, String)>> {
        let vt = self.core.raw_vt();
        if vt == 0x2003 {
            let raw = self.core.pointer();
            // SAFETY: `&mut self` grants exclusive access to the `VT_I4` descriptor (or null).
            return unsafe { SafeArray::raw_safearray_1d_write_i32_typed(raw, subscript, value) };
        }
        let raw = self.array_descriptor()?;
        if self.array_element_vartype() == Some(0x0024) {
            return None;
        }
        // SAFETY: `&mut self` grants exclusive access to the non-record descriptor.
        unsafe { SafeArray::raw_safearray_1d_write_i32(raw, subscript, value) }
    }

    /// Writes an `f64` into a 1D non-record array without temporary `Variant` construction.
    #[inline]
    pub fn safearray_1d_write_f64(
        &mut self,
        subscript: i32,
        value: f64,
    ) -> Option<Result<(), (i32, String)>> {
        let vt = self.core.raw_vt();
        if vt == 0x2005 {
            let raw = self.core.pointer();
            // SAFETY: `&mut self` grants exclusive access to the `VT_R8` descriptor (or null).
            return unsafe { SafeArray::raw_safearray_1d_write_f64_typed(raw, subscript, value) };
        }
        let raw = self.array_descriptor()?;
        if self.array_element_vartype() == Some(0x0024) {
            return None;
        }
        // SAFETY: `&mut self` grants exclusive access to the non-record descriptor.
        unsafe { SafeArray::raw_safearray_1d_write_f64(raw, subscript, value) }
    }

    /// Reads a single field of a 1D UDT array element directly into `dst`.
    #[inline]
    pub fn safearray_1d_record_field_read_into(
        &self,
        subscript: i32,
        field_index: usize,
        dst: &mut Variant,
    ) -> Option<Result<(), (i32, String)>> {
        let core = &self.referenced_cell().core;
        if core.raw_vt() != VT_ARRAY_OF_RECORDS {
            return None;
        }
        let (raw, layout_raw) = core.record_pointers();
        if raw.is_null() || layout_raw.is_null() {
            return None;
        }
        // SAFETY: `VT_ARRAY_OF_RECORDS` owns its live SAFEARRAY and `Arc<VbaRecordLayout>`.
        let layout = unsafe { &*layout_raw.cast::<VbaRecordLayout>() };
        // SAFETY: `self` grants shared access to the live record array and its layout.
        unsafe {
            SafeArray::raw_safearray_1d_record_field_read_into(
                raw,
                layout,
                subscript,
                field_index,
                dst,
            )
        }
    }

    /// Writes an `f64` directly into a `Double` field of a 1D UDT array element.
    #[inline]
    pub fn safearray_1d_record_field_write_f64(
        &mut self,
        subscript: i32,
        field_index: usize,
        value: f64,
    ) -> Option<Result<(), (i32, String)>> {
        let core = &self.referenced_cell().core;
        if core.raw_vt() != VT_ARRAY_OF_RECORDS {
            return None;
        }
        let (raw, layout_raw) = core.record_pointers();
        if raw.is_null() || layout_raw.is_null() {
            return None;
        }
        // SAFETY: `VT_ARRAY_OF_RECORDS` owns its live SAFEARRAY and `Arc<VbaRecordLayout>`.
        let layout = unsafe { &*layout_raw.cast::<VbaRecordLayout>() };
        // SAFETY: `&mut self` grants exclusive access to the live record array and its layout.
        unsafe {
            SafeArray::raw_safearray_1d_record_field_write_f64(
                raw,
                layout,
                subscript,
                field_index,
                value,
            )
        }
    }

    /// Writes an `i32` directly into a `Long` or `Double` field of a 1D UDT array element.
    #[inline]
    pub fn safearray_1d_record_field_write_i32(
        &mut self,
        subscript: i32,
        field_index: usize,
        value: i32,
    ) -> Option<Result<(), (i32, String)>> {
        let core = &self.referenced_cell().core;
        if core.raw_vt() != VT_ARRAY_OF_RECORDS {
            return None;
        }
        let (raw, layout_raw) = core.record_pointers();
        if raw.is_null() || layout_raw.is_null() {
            return None;
        }
        // SAFETY: `VT_ARRAY_OF_RECORDS` owns its live SAFEARRAY and `Arc<VbaRecordLayout>`.
        let layout = unsafe { &*layout_raw.cast::<VbaRecordLayout>() };
        // SAFETY: `&mut self` grants exclusive access to the live record array and its layout.
        unsafe {
            SafeArray::raw_safearray_1d_record_field_write_i32(
                raw,
                layout,
                subscript,
                field_index,
                value,
            )
        }
    }

    /// Read the next VBA For Each element without cloning the array payload; `For Each`
    /// walks storage order.
    pub fn safearray_enumeration_element(&self, ordinal: usize) -> Option<Result<Variant, String>> {
        let (_, length) = self.safearray_bounds_len()?;
        if ordinal >= length {
            return None;
        }
        self.safearray_element(ordinal)
    }

    /// A `VT_RECORD` cell holding `value` as its `BRECORD`.
    pub fn from_com_record(value: ComRecord) -> Self {
        let (record_info, record_data) = value.into_raw_parts();
        // A null `pRecInfo` marks an engine record; a COM record always has its IRecordInfo.
        assert!(!record_info.is_null(), "COM record without IRecordInfo");
        Self::from_core(VariantCore::record(record_data, record_info))
    }

    /// A `VT_RECORD` cell holding an engine UDT value (no `IRecordInfo`).
    pub fn from_vba_record(value: VbaRecord) -> Self {
        let raw = Box::into_raw(Box::new(value));
        Self::from_core(VariantCore::record(raw.cast(), core::ptr::null_mut()))
    }

    /// Whether this is a record that lies in other storage ([`VbaRecord::view`]).
    #[inline]
    pub fn is_record_view(&self) -> bool {
        self.raw_vt() == VarType::Record as u16
            && self.vba_record_ref().is_some_and(VbaRecord::is_view)
    }

    /// Give the storage a record view names the record in `value`; `Err` when `value` holds no
    /// record of that shape.
    pub fn assign_to_record_view(&mut self, value: &Variant) -> Result<(), String> {
        match (self.vba_record_mut(), value.vba_record_ref()) {
            (Some(view), Some(value)) => view.assign_to_view(value),
            _ => Err("Type mismatch".to_string()),
        }
    }

    fn record_cell(&self) -> Option<RecordCell<'_>> {
        if self.vtype() != VarType::Record {
            return None;
        }
        // SAFETY: an owning Record Variant holds either a COM record it owns or a boxed
        // engine record (`from_com_record` / `from_vba_record`), live until drop.
        unsafe { record_cell_of(&self.core) }
    }

    /// The in-place data of the engine record the live cell at `cell` holds, or `None` for any
    /// other cell: what VBA passes for a UDT without String fields.
    ///
    /// # Safety
    ///
    /// `cell` points to a live cell, with write provenance, that nothing else accesses while the
    /// result is used.
    pub unsafe fn vba_record_data_at(cell: *mut Variant) -> Option<*mut u8> {
        // SAFETY: the caller's exclusive live cell.
        unsafe { (*cell).vba_record_mut().map(VbaRecord::data_mut_ptr) }
    }

    fn vba_record_mut(&mut self) -> Option<&mut VbaRecord> {
        if self.vtype() != VarType::Record {
            return None;
        }
        let (data, info) = self.core.record_pointers();
        if data.is_null() || !info.is_null() {
            return None;
        }
        // SAFETY: `&mut self` proves exclusive access to the boxed engine record it owns.
        Some(unsafe { &mut *data.cast::<VbaRecord>() })
    }

    /// The COM record (`BRECORD`) this cell holds, borrowed.
    pub fn as_com_record(&self) -> Option<ComRecordRef<'_>> {
        match self.record_cell()? {
            RecordCell::Com(record) => Some(record),
            RecordCell::Vba(_) => None,
        }
    }

    pub fn as_vba_record(&self) -> Option<VbaRecord> {
        Some(self.vba_record_ref()?.clone())
    }

    /// The layout of the engine record this cell holds.
    pub fn vba_record_layout(&self) -> Option<&Arc<VbaRecordLayout>> {
        self.vba_record_ref().map(VbaRecord::layout)
    }

    pub(crate) fn vba_record_ref(&self) -> Option<&VbaRecord> {
        match self.record_cell()? {
            RecordCell::Com(_) => None,
            RecordCell::Vba(record) => Some(record),
        }
    }

    pub fn vba_record_file_len(&self) -> Option<Result<usize, String>> {
        Some(self.vba_record_ref()?.file_len())
    }

    /// VBA's `Len` of a UDT value (see [`VbaRecordLayout::vba_len`]).
    pub fn vba_record_len(&self) -> Option<usize> {
        Some(self.vba_record_ref()?.layout().vba_len())
    }

    pub fn vba_record_memory_len(&self) -> Option<usize> {
        Some(self.vba_record_ref()?.memory_len())
    }

    pub fn read_record_field_variant(&self, index: usize) -> Result<Variant, String> {
        match self.record_cell() {
            Some(RecordCell::Vba(record)) => record.read_field_variant(index),
            Some(RecordCell::Com(_)) => Err("COM record fields require COM metadata".into()),
            None => Err(format!("expected Record Variant, got {:?}", self.vtype())),
        }
    }

    pub fn write_record_field_variant(
        &mut self,
        index: usize,
        value: &Variant,
    ) -> Result<(), String> {
        if self.as_com_record().is_some() {
            return Err("COM record fields require COM metadata".into());
        }
        let vtype = self.vtype();
        match self.vba_record_mut() {
            Some(record) => record.write_field_variant(index, value),
            None => Err(format!("expected Record Variant, got {vtype:?}")),
        }
    }

    pub fn lset_record_from(&mut self, source: &Variant) -> Result<(), String> {
        if self.as_com_record().is_some() || source.as_com_record().is_some() {
            return Err("COM record LSet requires COM metadata".into());
        }
        match (self.vba_record_mut(), source.vba_record_ref()) {
            (Some(target), Some(source)) => target.lset_from(source),
            _ => Err("Type mismatch".into()),
        }
    }

    pub fn record_array_field_bounds_len(
        &self,
        index: usize,
    ) -> Result<Option<(Vec<SafeArrayBound>, usize)>, String> {
        match self.record_cell() {
            Some(RecordCell::Vba(record)) => record.array_field_bounds_len(index),
            Some(RecordCell::Com(_)) => Err("COM record fields require COM metadata".into()),
            None => Err(format!("expected Record Variant, got {:?}", self.vtype())),
        }
    }

    pub fn record_array_field_element(
        &self,
        index: usize,
        flat: usize,
    ) -> Result<Option<Variant>, String> {
        match self.record_cell() {
            Some(RecordCell::Vba(record)) => record.read_array_field_element(index, flat),
            Some(RecordCell::Com(_)) => Err("COM record fields require COM metadata".into()),
            None => Err(format!("expected Record Variant, got {:?}", self.vtype())),
        }
    }

    pub fn set_record_array_field_element(
        &mut self,
        index: usize,
        flat: usize,
        value: &Variant,
    ) -> Result<Option<()>, String> {
        if self.as_com_record().is_some() {
            return Err("COM record fields require COM metadata".into());
        }
        let vtype = self.vtype();
        match self.vba_record_mut() {
            Some(record) => record.write_array_field_element(index, flat, value),
            None => Err(format!("expected Record Variant, got {vtype:?}")),
        }
    }

    pub fn try_clone(&self) -> Result<Self, String> {
        match self.vtype() {
            VarType::String => {
                crate::vba_record::owning_boundary("variant-bstr-clone")?;
                let source = self.core.pointer().cast::<u16>();
                // SAFETY: this String Variant keeps `source` live for the borrow.
                let cloned = unsafe { borrow_raw_bstr(source) }.try_to_owned()?;
                Ok(Self::copied_string(self.core, cloned))
            }
            VarType::Object => {
                crate::vba_record::owning_boundary("variant-object-clone")?;
                Ok(match self.as_object_ref() {
                    Some(object) => Self::from_object_ref_with_vt(object, self.core.raw_vt()),
                    None => Self::from_core(self.core),
                })
            }
            VarType::ArrayVariant => {
                crate::vba_record::owning_boundary("variant-safearray-clone")?;
                Ok(match self.try_as_safearray()? {
                    Some(array) => Self::from_safearray(array),
                    None => match self.record_array_layout() {
                        Some(layout) => Self::unallocated_record_array(layout),
                        None => Self::from_core(self.core),
                    },
                })
            }
            // Reading a reference reads its target (VBA's `VariantCopyInd`).
            VarType::ByRef => self.byref_value(),
            VarType::Record => {
                crate::vba_record::owning_boundary("variant-record-clone")?;
                Ok(match self.record_cell() {
                    Some(RecordCell::Com(record)) => Self::from_com_record(record.try_to_owned()?),
                    Some(RecordCell::Vba(record)) => Self::from_vba_record(record.try_clone()?),
                    None => Self::zeroed(VarType::Record),
                })
            }
            _ => Ok(Self::from_core(self.core)),
        }
    }

    fn copied_string(source: VariantCore, cloned: BStr) -> Self {
        let mut value = Self::from_core(VariantCore::from_pointer(
            VarType::String as u16,
            cloned.into_raw_bstr(),
        ));
        if let Some(tag) = source.observation_tag() {
            value.set_observation_tag(tag);
        }
        value
    }
    #[cold]
    #[inline(never)]
    fn clone_slow(&self) -> Self {
        self.try_clone()
            .expect("Variant clone should deep-copy owning payload")
    }

    #[cold]
    #[inline(never)]
    fn drop_slow(&mut self) {
        match self.vtype() {
            // SAFETY: a String Variant owns its BSTR payload until drop (VARIANT owns its
            // BSTR until cleared), so reconstituting the `BStr` here takes that ownership
            // and its drop frees the allocation exactly once.
            VarType::String => unsafe {
                let _ = BStr::from_raw_bstr(self.core.pointer().cast::<u16>());
            },
            VarType::Object => {
                let raw = self.core.pointer().cast::<RawRuntimeIUnknown>();
                if !raw.is_null() {
                    // SAFETY: `raw` was checked non-null above and an Object Variant holds
                    // exactly one retained reference taken at construction
                    // (`from_object_ref` / `from_raw_iunknown_addref`), so the object is
                    // still alive — every COM object's first field is its vtbl — and this
                    // release balances that AddRef.
                    unsafe {
                        let vtbl = (*raw).vtbl;
                        ((*vtbl).release)(raw.cast());
                    }
                }
            }
            VarType::ArrayVariant => {
                let raw = self.core.pointer();
                let layout = self.record_array_layout_ptr();
                // SAFETY: a UDT array cell owns one strong layout reference from
                // `Arc::into_raw`; it is released exactly once here.
                let layout = (!layout.is_null()).then(|| unsafe { Arc::from_raw(layout) });
                // SAFETY: an ArrayVariant owns its descriptor (moved in by `from_safearray`);
                // ownership transfers back here, so it is freed exactly once.
                drop(unsafe { SafeArray::from_raw_safearray_owned(raw, layout) });
            }
            VarType::Record => {
                let (data, info) = self.core.record_pointers();
                if !info.is_null() {
                    // SAFETY: a COM record cell owns its `BRECORD` (`from_com_record`); this
                    // releases it once, as `VariantClear` does.
                    drop(unsafe { ComRecord::from_raw_parts(info, data) });
                } else if !data.is_null() {
                    // SAFETY: an engine record cell owns the box from `from_vba_record`.
                    drop(unsafe { Box::from_raw(data.cast::<VbaRecord>()) });
                }
            }
            _ => {}
        }
    }
}

impl Clone for Variant {
    #[inline]
    fn clone(&self) -> Self {
        if Self::raw_vt_is_trivial_copy(self.core.raw_vt()) {
            Self::from_core(self.core)
        } else {
            self.clone_slow()
        }
    }
}

impl Drop for Variant {
    #[inline]
    fn drop(&mut self) {
        if Self::raw_vt_needs_drop(self.core.raw_vt()) {
            self.drop_slow();
        }
    }
}

impl core::fmt::Debug for Variant {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut dbg = f.debug_struct("Variant");
        dbg.field("vtype", &self.vtype())
            .field("reserved1", &self.reserved1())
            .field("reserved2", &self.reserved2())
            .field("reserved3", &self.reserved3());
        match self.vtype() {
            VarType::String => {
                dbg.field("string", &self.as_bstr());
            }
            VarType::Object => {
                dbg.field(
                    "object",
                    &self.as_object_ref().map(|value| value.raw_iunknown()),
                );
            }
            VarType::ArrayVariant => {
                dbg.field("array", &self.as_safearray());
            }
            VarType::Record => {
                dbg.field("record", &self.record_cell());
            }
            VarType::ByRef => {
                dbg.field("by_ref", &format_args!("{:#06X}", self.core.raw_vt()))
                    .field("target", &self.byref_value().ok());
            }
            _ => {
                dbg.field("data", &self.data_bytes());
            }
        }
        dbg.finish()
    }
}

impl PartialEq for Variant {
    fn eq(&self, other: &Self) -> bool {
        if self.vtype() != other.vtype()
            || self.core.value_reserved() != other.core.value_reserved()
        {
            return false;
        }
        match self.vtype() {
            VarType::String => self.as_bstr() == other.as_bstr(),
            VarType::Object => {
                self.core.pointer().cast::<RawRuntimeIUnknown>()
                    == other.core.pointer().cast::<RawRuntimeIUnknown>()
            }
            VarType::ArrayVariant => self.as_safearray() == other.as_safearray(),
            VarType::ByRef => self.byref_target() == other.byref_target(),
            VarType::Record => match (self.record_cell(), other.record_cell()) {
                (Some(RecordCell::Com(left)), Some(RecordCell::Com(right))) => {
                    left.record_info_ptr() == right.record_info_ptr()
                        && left.record_data_ptr() == right.record_data_ptr()
                }
                (Some(RecordCell::Vba(left)), Some(RecordCell::Vba(right))) => {
                    left.data_ptr() == right.data_ptr()
                }
                (None, None) => true,
                _ => false,
            },
            _ => self.core.value_bytes() == other.core.value_bytes(),
        }
    }
}

impl Eq for Variant {}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use crate::live_counters::thread_live_handle_counts;
    use crate::vba_record::{
        OwningFailureMode, clear_owning_boundary_failure, inject_owning_boundary_failure,
        take_owning_boundary_trace,
    };
    use crate::{
        Decimal96, ObjectRef, VbaRecord, VbaRecordFieldKind, VbaRecordFieldSpec, VbaRecordLayout,
        bstr::BStr,
        safe_array::{SafeArray, VT_I4_VALUE},
    };

    use super::{VarType, Variant, VariantCore, VariantData, WIRE_SIZE};

    fn offset_of<T, U>(field: fn(*const T) -> *const U) -> usize {
        let value = core::mem::MaybeUninit::<T>::uninit();
        let base = value.as_ptr();
        field(base) as usize - base as usize
    }

    fn automation_bytes(vt: u16, payload: u64) -> [u8; WIRE_SIZE] {
        let mut bytes = [0u8; WIRE_SIZE];
        bytes[..2].copy_from_slice(&vt.to_le_bytes());
        bytes[8..16].copy_from_slice(&payload.to_le_bytes());
        bytes
    }

    #[test]
    fn adoption_keeps_the_integer_subtypes_vba_does_not_declare() {
        // Excel (COM datatype oracle): `v = obj.Member` keeps VT_I1, VT_UI2, VT_UI4, VT_UI8, VT_INT
        // (VarType 22) and VT_UINT (VarType 23).
        let cases = [
            (0x0010, 0xFB, VarType::SignedByte),
            (0x0012, 65000, VarType::UnsignedInteger),
            (0x0013, 4_000_000_000, VarType::UnsignedLong),
            (0x0015, 9_000_000_000, VarType::UnsignedLongLong),
            (0x0016, 0xFFFF_FFF9, VarType::Int),
            (0x0017, 4_000_000_000, VarType::UnsignedInt),
        ];
        for (vt, payload, expected) in cases {
            // SAFETY: a scalar VARIANT owns nothing.
            let value = unsafe { Variant::adopt_automation(automation_bytes(vt, payload)) }
                .unwrap_or_else(|vt| panic!("vt {vt:#06x} refused"));
            assert_eq!(value.vtype(), expected);
            assert_eq!(value.core.raw_vt(), vt);
        }
        // SAFETY: as above.
        let signed = unsafe { Variant::adopt_automation(automation_bytes(0x0010, 0xFB)) }.unwrap();
        assert_eq!(signed.as_i8(), Some(-5));
        // SAFETY: as above.
        let wide = unsafe { Variant::adopt_automation(automation_bytes(0x0015, 9_000_000_000)) };
        assert_eq!(wide.unwrap().as_u64(), Some(9_000_000_000));
        // SAFETY: as above.
        let int = unsafe { Variant::adopt_automation(automation_bytes(0x0016, 0xFFFF_FFF9)) };
        assert_eq!(int.unwrap().as_i32(), Some(-7));
    }

    #[test]
    fn adoption_refuses_arrays_of_those_types_with_458_and_records_with_13() {
        // Excel: arrays of VT_I1/UI2/UI4/UI8 raise 458; a VT_RECORD or an array of them, 13.
        for (vt, number) in [
            (0x2010, 458),
            (0x2012, 458),
            (0x2013, 458),
            (0x2015, 458),
            (0x0024, 13),
            (0x2024, 13),
        ] {
            // SAFETY: null payloads; a refused cell stays the caller's.
            let refused = unsafe { Variant::adopt_automation(automation_bytes(vt, 0)) };
            assert_eq!(refused.err(), Some(vt), "vt {vt:#06x}");
            assert_eq!(Variant::adoption_error_number(vt), number, "vt {vt:#06x}");
            // SAFETY: as above.
            let in_place =
                unsafe { Variant::adopt_automation_cell(automation_bytes(vt, 0).as_ptr().cast()) };
            assert_eq!(in_place.err(), Some(vt), "vt {vt:#06x} in place");
        }
        // Arrays of the declared types still move in (a null SAFEARRAY* here; read in place,
        // so no address is rebuilt from an integer).
        for vt in [0x2002, 0x2003, 0x2008, 0x200C, 0x2011, 0x2014] {
            let cell = automation_bytes(vt, 0);
            // SAFETY: an unallocated array owns nothing.
            assert!(unsafe { Variant::adopt_automation_cell(cell.as_ptr().cast()) }.is_ok());
        }
    }

    #[test]
    fn numeric_roundtrip() {
        let i16v = Variant::from_i16(-12);
        assert_eq!(i16v.as_i16(), Some(-12));

        let i32v = Variant::from_i32(1024);
        assert_eq!(i32v.as_i32(), Some(1024));

        let i64v = Variant::from_i64(5_000_000_000);
        assert_eq!(i64v.as_i64(), Some(5_000_000_000));

        let f32v = Variant::from_f32(3.5);
        assert_eq!(f32v.as_f32(), Some(3.5));

        let f64v = Variant::from_f64(3.5);
        assert_eq!(f64v.as_f64(), Some(3.5));

        let cyv = Variant::from_currency_scaled_i64(125_000);
        assert_eq!(cyv.as_currency_scaled_i64(), Some(125_000));

        let decv = Variant::from_decimal96(Decimal96::from_parts(123_450, 0, 0, 3, true));
        assert_eq!(
            decv.as_decimal96(),
            Some(Decimal96::from_parts(123_450, 0, 0, 3, true))
        );

        let datev = Variant::from_date_f64(45200.25);
        assert_eq!(datev.as_date_f64(), Some(45200.25));
    }

    #[test]
    fn string_roundtrip_preserves_owned_pointer_payload() {
        let value = Variant::from_string("abc");
        assert_eq!(value.vtype(), VarType::String);
        assert_eq!(value.as_bstr(), Some(BStr::from("abc")));
        assert!(value.string_core().is_some());
        assert_ne!(u64::from_le_bytes(value.data_bytes()), 0);
    }

    #[test]
    fn string_variant_preserves_raw_odd_bstr_bytes() {
        let value = Variant::from_bstr_bytes(&[0x00, 0x43, 0x00]);
        assert_eq!(value.vtype(), VarType::String);
        assert_eq!(value.string_byte_len(), Some(3));
        assert_eq!(value.string_bytes(), Some(vec![0x00, 0x43, 0x00]));
        assert_eq!(value.string_units(), Some(vec![0x4300]));

        let cloned = value.clone();
        assert_eq!(cloned.string_byte_len(), Some(3));
        assert_eq!(cloned.string_bytes(), Some(vec![0x00, 0x43, 0x00]));
        assert_eq!(cloned.string_units(), Some(vec![0x4300]));
    }

    #[test]
    #[cfg_attr(target_family = "wasm", ignore = "catches a panic")]
    fn borrowed_carrier_unwind_safety_variant_bstr_and_safearray_projections() {
        let handles_before = thread_live_handle_counts();
        {
            let source_bytes = vec![0x41, 0x00, 0x00, 0x42, 0x7f];
            let source = Variant::from_bstr_bytes(&source_bytes);
            let source_carrier = source.data_bytes();

            for mode in [OwningFailureMode::Error, OwningFailureMode::Panic] {
                inject_owning_boundary_failure(0, mode);
                let outcome = catch_unwind(AssertUnwindSafe(|| source.try_as_bstr()));
                clear_owning_boundary_failure();
                assert_eq!(take_owning_boundary_trace(), vec!["borrowed-bstr-clone"]);
                match (mode, outcome) {
                    (OwningFailureMode::Error, Ok(Err(error))) => assert!(
                        error.contains("injected owning clone/allocation failure"),
                        "unexpected Variant BSTR projection error: {error}"
                    ),
                    (OwningFailureMode::Panic, Err(_)) => {}
                    (OwningFailureMode::Error, Err(_)) => {
                        panic!("fallible Variant BSTR projection unexpectedly unwound")
                    }
                    (OwningFailureMode::Error, Ok(Ok(_))) => {
                        panic!("injected Variant BSTR projection error unexpectedly succeeded")
                    }
                    (OwningFailureMode::Panic, Ok(result)) => {
                        panic!("injected Variant BSTR projection panic did not unwind: {result:?}")
                    }
                }
                assert_eq!(source.data_bytes(), source_carrier);
                assert_eq!(source.string_bytes(), Some(source_bytes.clone()));

                // The first clone boundary is Variant-level admission; failing at
                // the second reaches the destructor-free raw BSTR view itself.
                inject_owning_boundary_failure(1, mode);
                let outcome = catch_unwind(AssertUnwindSafe(|| source.try_clone()));
                clear_owning_boundary_failure();
                assert_eq!(
                    take_owning_boundary_trace(),
                    vec!["variant-bstr-clone", "borrowed-bstr-clone"]
                );
                match (mode, outcome) {
                    (OwningFailureMode::Error, Ok(Err(error))) => assert!(
                        error.contains("injected owning clone/allocation failure"),
                        "unexpected Variant BSTR clone error: {error}"
                    ),
                    (OwningFailureMode::Panic, Err(_)) => {}
                    (OwningFailureMode::Error, Err(_)) => {
                        panic!("fallible Variant BSTR clone unexpectedly unwound")
                    }
                    (OwningFailureMode::Error, Ok(Ok(_))) => {
                        panic!("injected Variant BSTR clone error unexpectedly succeeded")
                    }
                    (OwningFailureMode::Panic, Ok(result)) => {
                        panic!("injected Variant BSTR clone panic did not unwind: {result:?}")
                    }
                }
                assert_eq!(source.data_bytes(), source_carrier);
                assert_eq!(source.string_bytes(), Some(source_bytes.clone()));

                inject_owning_boundary_failure(0, mode);
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    // SAFETY: a copy of `source`'s cell, which stays live for this
                    // complete trusted reconstruction.
                    unsafe { Variant::from_trusted_cell(&source.core()) }
                }));
                clear_owning_boundary_failure();
                assert_eq!(take_owning_boundary_trace(), vec!["borrowed-bstr-clone"]);
                match (mode, outcome) {
                    (OwningFailureMode::Error, Ok(Err(error))) => assert!(
                        error.contains("injected owning clone/allocation failure"),
                        "unexpected trusted BSTR reconstruction error: {error}"
                    ),
                    (OwningFailureMode::Panic, Err(_)) => {}
                    (OwningFailureMode::Error, Err(_)) => {
                        panic!("fallible trusted BSTR reconstruction unexpectedly unwound")
                    }
                    (OwningFailureMode::Error, Ok(Ok(_))) => {
                        panic!("injected trusted BSTR reconstruction unexpectedly succeeded")
                    }
                    (OwningFailureMode::Panic, Ok(result)) => {
                        panic!("injected trusted BSTR reconstruction did not unwind: {result:?}")
                    }
                }
                assert_eq!(source.data_bytes(), source_carrier);
                assert_eq!(source.string_bytes(), Some(source_bytes.clone()));
            }

            let array_source = Variant::from_safearray(SafeArray::from_variants(vec![
                Variant::from_string("array text"),
                Variant::from_object_ref(ObjectRef::from_compat_identity(411)),
            ]));
            let array_carrier = array_source.data_bytes();
            for mode in [OwningFailureMode::Error, OwningFailureMode::Panic] {
                inject_owning_boundary_failure(0, mode);
                let outcome = catch_unwind(AssertUnwindSafe(|| array_source.try_as_safearray()));
                clear_owning_boundary_failure();
                assert_eq!(
                    take_owning_boundary_trace(),
                    vec!["borrowed-safearray-clone"]
                );
                match (mode, outcome) {
                    (OwningFailureMode::Error, Ok(Err(error))) => assert!(
                        error.contains("injected owning clone/allocation failure"),
                        "unexpected Variant SAFEARRAY projection error: {error}"
                    ),
                    (OwningFailureMode::Panic, Err(_)) => {}
                    (OwningFailureMode::Error, Err(_)) => {
                        panic!("fallible Variant SAFEARRAY projection unexpectedly unwound")
                    }
                    (OwningFailureMode::Error, Ok(Ok(_))) => {
                        panic!("injected Variant SAFEARRAY projection error unexpectedly succeeded")
                    }
                    (OwningFailureMode::Panic, Ok(result)) => {
                        panic!(
                            "injected Variant SAFEARRAY projection panic did not unwind: {result:?}"
                        )
                    }
                }
                assert_eq!(array_source.data_bytes(), array_carrier);
                assert_eq!(
                    array_source
                        .safearray_element(0)
                        .expect("array carrier")
                        .expect("readable source element")
                        .as_bstr()
                        .expect("String element")
                        .as_str(),
                    "array text"
                );
                assert_eq!(
                    array_source
                        .safearray_element(1)
                        .expect("array carrier")
                        .expect("readable source element")
                        .as_object_ref()
                        .expect("Object element")
                        .compat_identity(),
                    411
                );
                take_owning_boundary_trace();

                inject_owning_boundary_failure(0, mode);
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    // SAFETY: a copy of the cell of the still-live
                    // `array_source` and is consumed within this call only.
                    unsafe { Variant::from_trusted_cell(&array_source.core()) }
                }));
                clear_owning_boundary_failure();
                assert_eq!(
                    take_owning_boundary_trace(),
                    vec!["borrowed-safearray-clone"]
                );
                match (mode, outcome) {
                    (OwningFailureMode::Error, Ok(Err(error))) => assert!(
                        error.contains("injected owning clone/allocation failure"),
                        "unexpected trusted SAFEARRAY reconstruction error: {error}"
                    ),
                    (OwningFailureMode::Panic, Err(_)) => {}
                    (OwningFailureMode::Error, Err(_)) => {
                        panic!("fallible trusted SAFEARRAY reconstruction unexpectedly unwound")
                    }
                    (OwningFailureMode::Error, Ok(Ok(_))) => {
                        panic!("injected trusted SAFEARRAY reconstruction unexpectedly succeeded")
                    }
                    (OwningFailureMode::Panic, Ok(result)) => {
                        panic!(
                            "injected trusted SAFEARRAY reconstruction did not unwind: {result:?}"
                        )
                    }
                }
                assert_eq!(array_source.data_bytes(), array_carrier);
                assert_eq!(
                    array_source
                        .safearray_element(0)
                        .expect("array carrier")
                        .expect("source remains readable")
                        .as_bstr()
                        .expect("String element")
                        .as_str(),
                    "array text"
                );
                take_owning_boundary_trace();
            }
        }
        clear_owning_boundary_failure();
        take_owning_boundary_trace();
        assert_eq!(
            thread_live_handle_counts(),
            handles_before,
            "Variant BSTR/SAFEARRAY projections and final source drops must balance"
        );
    }

    #[test]
    fn nothing_is_null_object_variant() {
        let value = Variant::nothing();
        assert_eq!(value.vtype(), VarType::Object);
        assert!(value.as_object_ref().is_none());
        assert_eq!(value.data_bytes(), [0; 8]);
        assert_eq!(value.clone(), value);
    }

    #[test]
    fn boolean_roundtrip_vba_encoding() {
        let t = Variant::from_bool(true);
        let f = Variant::from_bool(false);
        assert_eq!(t.vtype(), VarType::Boolean);
        assert_eq!(f.vtype(), VarType::Boolean);
        assert_eq!(t.as_bool(), Some(true));
        assert_eq!(f.as_bool(), Some(false));
    }

    #[test]
    fn com_variant_layout_shape() {
        assert_eq!(
            core::mem::size_of::<VariantCore>(),
            crate::abi::VARIANT_SIZE
        );
        assert_eq!(core::mem::align_of::<VariantCore>(), 8);
        assert_eq!(
            core::mem::size_of::<VariantData>(),
            crate::abi::PAYLOAD_SIZE
        );
        assert_eq!(core::mem::align_of::<VariantData>(), 8);
        assert_eq!(core::mem::size_of::<Variant>(), crate::abi::VARIANT_SIZE);
        assert_eq!(core::mem::align_of::<Variant>(), 8);
        // SAFETY (all five): `offset_of` calls the closure with `base` pointing to
        // live, aligned `MaybeUninit<VariantCore>` storage; `addr_of!` computes the
        // field's address without ever reading the (uninitialized) field.
        assert_eq!(
            offset_of::<VariantCore, _>(|base|
                // SAFETY: see above — address-of only, no read.
                unsafe { core::ptr::addr_of!((*base).vt) }),
            0
        );
        assert_eq!(
            offset_of::<VariantCore, _>(|base|
                // SAFETY: see above — address-of only, no read.
                unsafe { core::ptr::addr_of!((*base).reserved1) }),
            2
        );
        assert_eq!(
            offset_of::<VariantCore, _>(|base|
                // SAFETY: see above — address-of only, no read.
                unsafe { core::ptr::addr_of!((*base).reserved2) }),
            4
        );
        assert_eq!(
            offset_of::<VariantCore, _>(|base|
                // SAFETY: see above — address-of only, no read.
                unsafe { core::ptr::addr_of!((*base).reserved3) }),
            6
        );
        assert_eq!(
            offset_of::<VariantCore, _>(|base|
                // SAFETY: see above — address-of only, no read.
                unsafe { core::ptr::addr_of!((*base).data) }),
            8
        );
    }

    #[test]
    fn com_variant_wire_roundtrip_for_numeric_value() {
        let original = Variant::from_i32(42);
        let wire = original.to_wire_bytes();
        let roundtrip = Variant::from_wire_bytes(wire).expect("wire roundtrip");
        assert_eq!(roundtrip.vtype(), VarType::Long);
        assert_eq!(roundtrip.as_i32(), Some(42));
    }

    #[test]
    // Wire bytes carry exposed addresses: under Miri this runs with permissive provenance
    // (`scripts/run-miri.sh`, the `exposed_wire` tests).
    fn exposed_wire_string_roundtrip_clones_bstr_payload() {
        let original = Variant::from_string("A\0BC");
        let wire = original.to_wire_bytes();
        // SAFETY: `wire` was just produced from `original`, which stays live for
        // the full call.
        let roundtrip = unsafe { Variant::from_trusted_wire_bytes(wire) }.expect("wire roundtrip");
        assert_eq!(roundtrip.as_bstr(), Some(BStr::from("A\0BC")));
    }

    #[test]
    fn array_variant_set_element_preserves_owned_safearray_pointer() {
        let array = crate::safe_array::SafeArray::from_variants(vec![Variant::from_i32(1)]);
        let mut value = Variant::from_safearray(array);
        let raw_before = u64::from_le_bytes(value.data_bytes());

        value
            .set_safearray_element(0, &Variant::from_i32(2))
            .expect("set element");

        assert_eq!(u64::from_le_bytes(value.data_bytes()), raw_before);
        assert_eq!(
            value
                .as_safearray()
                .and_then(|array| array.variant_elements()),
            Some(vec![Variant::from_i32(2)])
        );
    }

    #[test]
    fn array_cells_carry_vt_array_with_their_element_type() {
        // Excel x64: a Long() in a Variant is &H2003, an Array(...) result &H200C (variant-layout oracle).
        let longs = Variant::from_safearray(
            SafeArray::from_typed_variants(VT_I4_VALUE, vec![Variant::from_i32(1)]).unwrap(),
        );
        assert_eq!(longs.vtype(), VarType::ArrayVariant);
        assert_eq!(longs.core().raw_vt(), 0x2003);
        assert_eq!(longs.array_element_vartype(), Some(VT_I4_VALUE));
        assert_eq!(
            u16::from_le_bytes([longs.to_wire_bytes()[0], longs.to_wire_bytes()[1]]),
            0x2003
        );
        let variants = Variant::from_safearray(SafeArray::from_variants(vec![Variant::empty()]));
        assert_eq!(variants.core().raw_vt(), 0x200C);
        let unallocated = Variant::unallocated_array(VT_I4_VALUE);
        assert_eq!(unallocated.core().raw_vt(), 0x2003);
        assert_eq!(unallocated.reserved1(), 0);
        assert_eq!(unallocated.array_element_vartype(), Some(VT_I4_VALUE));
        assert_eq!(VarType::from_u16(0x2003), Some(VarType::ArrayVariant));
        assert_eq!(VarType::from_u16(0x2001), None);
    }

    #[test]
    fn unallocated_array_marker_projects_typed_wire_tag_without_reserved_words() {
        let value = Variant::unallocated_array(VT_I4_VALUE);
        let wire = value.to_wire_bytes();

        assert_eq!(u16::from_le_bytes([wire[0], wire[1]]), 0x2000 | VT_I4_VALUE);
        assert_eq!(&wire[2..8], &[0, 0, 0, 0, 0, 0]);
        assert!(wire[8..].iter().all(|byte| *byte == 0));
    }

    fn test_record_variant(value: i32) -> Variant {
        let info = crate::com_record::test_support::TestRecordInfo::create(4);
        // SAFETY: a live test IRecordInfo whose reference moves into the record.
        let record = unsafe { crate::ComRecord::create(info) }.expect("test record");
        // SAFETY: the record holds four writable bytes.
        unsafe { *record.record_data_ptr().cast::<i32>() = value };
        Variant::from_com_record(record)
    }

    #[test]
    fn record_variant_clone_deep_copies_record_payload() {
        let original = test_record_variant(41);
        let cloned = original.clone();
        let original_record = original.as_com_record().expect("original record");
        let cloned_record = cloned.as_com_record().expect("cloned record");

        assert_ne!(
            original_record.record_data_ptr(),
            cloned_record.record_data_ptr()
        );
        // SAFETY: both records' data pointers reference the boxed `i32` payloads
        // created by `test_record_variant`; they stay live for the whole test.
        assert_eq!(
            // SAFETY: original record's data is a live `i32` (see above).
            unsafe { *original_record.record_data_ptr().cast::<i32>() },
            41
        );
        assert_eq!(
            // SAFETY: cloned record's data is a live `i32` (deep-copied box).
            unsafe { *cloned_record.record_data_ptr().cast::<i32>() },
            41
        );
        // SAFETY: original record's data is a live, uniquely-owned `i32` slot we mutate.
        unsafe {
            *original_record.record_data_ptr().cast::<i32>() = 99;
        }
        assert_eq!(
            // SAFETY: re-reads the original's live `i32` after the mutation above.
            unsafe { *original_record.record_data_ptr().cast::<i32>() },
            99
        );
        assert_eq!(
            // SAFETY: clone is an independent box, still holding its original `i32`.
            unsafe { *cloned_record.record_data_ptr().cast::<i32>() },
            41
        );
    }

    #[test]
    fn vba_record_variant_clone_deep_copies_native_payload() {
        let layout = std::sync::Arc::new(
            VbaRecordLayout::new(vec![VbaRecordFieldSpec::named(
                "Value",
                VbaRecordFieldKind::Long,
            )])
            .expect("layout"),
        );
        let mut record = VbaRecord::new_default(layout).expect("record");
        let field = record.field_handle(0).expect("record field handle");
        // SAFETY: `field` is this record's own `Long` field, so `field_mut_ptr` yields
        // an in-bounds, `i32`-aligned slot to overwrite.
        unsafe {
            record
                .field_mut_ptr(&field)
                .expect("record field pointer")
                .cast::<i32>()
                .write(41);
        }
        let original = Variant::from_vba_record(record);
        let cloned = original.clone();

        assert!(original.as_com_record().is_none());
        assert!(cloned.as_com_record().is_none());
        let original_record = original.as_vba_record().expect("original record");
        let cloned_record = cloned.as_vba_record().expect("cloned record");
        assert_ne!(original_record.data_ptr(), cloned_record.data_ptr());
        assert_eq!(
            original_record
                .read_field_variant(0)
                .expect("original field")
                .as_i32(),
            Some(41)
        );
        assert_eq!(
            cloned_record
                .read_field_variant(0)
                .expect("cloned field")
                .as_i32(),
            Some(41)
        );
    }

    #[test]
    fn safe_variant_wire_rejects_pointer_carriers() {
        let wire = Variant::from_string("A\0BC").to_wire_bytes();
        assert_eq!(
            Variant::from_wire_bytes(wire).expect_err("safe wire must reject pointers"),
            "pointer-carrying VARIANT wire bytes for String require trusted in-process provenance"
        );
    }

    #[test]
    fn a_value_is_its_type_member_only() {
        // A Long is its four union bytes; bytes outside the member have no meaning in a
        // VARIANT, so they do not affect reading or equality.
        let mut wire = Variant::from_i32(42).to_wire_bytes();
        wire[2..4].copy_from_slice(&1u16.to_le_bytes());
        wire[12..16].copy_from_slice(&[0x9A, 0x02, 0, 0]);
        wire[16..].fill(0xCC);
        let value = Variant::from_wire_bytes(wire).expect("a Long VARIANT");
        assert_eq!(value.as_i32(), Some(42));
        assert_eq!(value, Variant::from_i32(42));
        assert_ne!(value, Variant::from_i32(43));

        // Decimal's header words are its scale, sign and Hi32: they do count.
        let a = Variant::from_decimal96(Decimal96::from_parts(1, 0, 0, 1, false));
        let b = Variant::from_decimal96(Decimal96::from_parts(1, 0, 0, 2, false));
        assert_ne!(a, b);
        assert_ne!(a.value_reserved(), b.value_reserved());
    }

    #[test]
    fn string_copy_preserves_the_host_observation() {
        let plain = Variant::from_string("cached text");
        let mut original = plain.clone();
        let tag = std::num::NonZeroU32::new(0x10_0017).unwrap();
        assert!(original.set_observation_tag(tag));
        let copied = original.try_clone().unwrap();
        assert_eq!(copied, plain);
        assert_eq!(copied.observation_tag(), Some(tag));
        // SAFETY: the owning original keeps the BSTR alive during the copy.
        let trusted_copy = unsafe { Variant::from_trusted_cell(&original.core()) }.unwrap();
        assert_eq!(trusted_copy.observation_tag(), Some(tag));

        let mut number = Variant::from_f64(10.5);
        assert!(number.set_observation_tag(tag));
        let wire = number.to_wire_bytes();
        assert_eq!(wire, Variant::from_f64(10.5).to_wire_bytes());
        assert_eq!(
            Variant::from_wire_bytes(wire).unwrap().observation_tag(),
            None
        );
        number.set_f64_over_scalar(10.5);
        assert_eq!(number.observation_tag(), None);
    }

    #[test]
    fn byref_decimal_and_extended_integers_read_and_write_through() {
        // Review row 45: VT_BYREF|VT_DECIMAL cloned (panicked) and wrote only 8 bytes at 0.
        let decimal = Decimal96::from_parts(123_450, 7, 0x0002_0001, 3, true);
        let mut cell = [0u8; 16];
        cell[0] = 0xAA; // wReserved is not part of the value
        let first = Variant::from_decimal96(decimal);
        // SAFETY: `cell` outlives the reference cells below and is 16 bytes of DECIMAL.
        let byref = unsafe { Variant::by_ref(0x0E, cell.as_mut_ptr()) };
        // SAFETY: the target is live and not otherwise borrowed.
        unsafe { byref.write_through(first.clone()) }.expect("write");
        assert_eq!(cell[0], 0xAA, "wReserved overwritten");
        assert_eq!(byref.clone().as_decimal96(), Some(decimal));

        let mut wide = 0xFFFF_FFFF_FFFF_FFFFu64;
        // SAFETY: `wide` is live u64 storage.
        let byref = unsafe { Variant::by_ref(0x15, (&raw mut wide).cast()) };
        assert_eq!(byref.clone().as_u64(), Some(u64::MAX));
    }

    #[test]
    fn decimal_variant_wire_accepts_reserved_payload_words() {
        let original =
            Variant::from_decimal96(Decimal96::from_parts(123_450, 7, 0x0002_0001, 3, true));
        let roundtrip = Variant::from_wire_bytes(original.to_wire_bytes()).expect("decimal wire");

        assert_eq!(
            roundtrip.as_decimal96(),
            Some(Decimal96::from_parts(123_450, 7, 0x0002_0001, 3, true))
        );
    }
}
