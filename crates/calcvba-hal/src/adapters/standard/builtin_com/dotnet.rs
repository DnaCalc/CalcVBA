//! The .NET Framework classes VBA code creates: mscorlib's ArrayList, StringBuilder, text
//! encodings and hash algorithms, by the members .NET's reference documentation gives them.
//! Through COM the second and later overloads of a method are `_2`, `_3` and so on, in the order
//! the class declares them.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::ops::Range;
use std::rc::Rc;

use calcvba_com::DynamicCallArg;
use calcvba_com::call::ComFault;
use calcvba_com::platform::portable::DotNetClass;
use calcvba_runtime::coerce::coerce_to;
use calcvba_runtime::string_compare::compare_utf16;
use calcvba_runtime::{
    ObjectRef, ObjectRefExt, RuntimeValueType, VarType, Variant, decimal::Decimal96,
    safe_array::SafeArray, variant_to_vba_string,
};
use md5::Md5;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};

use super::text_stream::long_arg;
use super::{BuiltinObject, byte_array, byte_variant, fault, ordered_arguments};
use crate::adapters::standard::StandardHostServices;
use crate::{HalError, HalResult, model::CapabilityId};

pub struct DotNet {
    class: DotNetClass,
    state: State,
}

enum State {
    List(ArrayList),
    /// StringBuilder's UTF-16 text.
    Text(RefCell<Vec<u16>>),
    Encoding,
    Hash(Hash),
}

struct ArrayList {
    backing: Rc<ListStorage>,
    view: Option<Rc<ListView>>,
}

struct ListStorage {
    items: RefCell<Vec<Variant>>,
    capacity: Cell<usize>,
    version: Cell<u64>,
}

struct ListView {
    start: usize,
    count: Cell<usize>,
    version: Cell<u64>,
    parent: Option<Rc<ListView>>,
}

impl ArrayList {
    fn new(items: Vec<Variant>) -> Self {
        Self {
            backing: Rc::new(ListStorage {
                capacity: Cell::new(items.len()),
                items: RefCell::new(items),
                version: Cell::new(0),
            }),
            view: None,
        }
    }

    fn bounds(&self, host: &StandardHostServices) -> HalResult<Range<usize>> {
        let Some(view) = &self.view else {
            return Ok(0..self.backing.items.borrow().len());
        };
        if view.version.get() != self.backing.version.get() {
            return Err(exception(
                host,
                INVALID_OPERATION,
                "This range in the underlying list is invalid. A possible cause is that elements were removed.",
            ));
        }
        Ok(view.start..view.start + view.count.get())
    }

    fn subrange_bounds(
        &self,
        host: &StandardHostServices,
        start: &Variant,
        count: &Variant,
    ) -> HalResult<Range<usize>> {
        let window = self.bounds(host)?;
        let part = range(host, start, count, window.len())?;
        Ok(window.start + part.start..window.start + part.end)
    }

    fn subrange(&self, bounds: Range<usize>) -> Self {
        Self {
            backing: self.backing.clone(),
            view: Some(Rc::new(ListView {
                start: bounds.start,
                count: Cell::new(bounds.len()),
                version: Cell::new(self.backing.version.get()),
                parent: self.view.clone(),
            })),
        }
    }

    // A successful edit keeps this view and its ancestors usable. Any other
    // view of the same storage still holds the old version.
    fn change<T>(&self, edit: impl FnOnce(&mut Vec<Variant>) -> T) -> T {
        let (result, delta) = {
            let mut items = self.backing.items.borrow_mut();
            let before = items.len();
            let result = edit(&mut items);
            (result, items.len() as isize - before as isize)
        };
        let version = self.backing.version.get().wrapping_add(1);
        self.backing.version.set(version);
        let mut current = self.view.as_deref();
        while let Some(view) = current {
            view.version.set(version);
            view.count.set(
                view.count
                    .get()
                    .checked_add_signed(delta)
                    .expect("an edit adjusts only the size of its own range"),
            );
            current = view.parent.as_deref();
        }
        result
    }
}

struct Hash {
    algorithm: Algorithm,
    /// The key of an HMAC.
    key: Option<RefCell<Vec<u8>>>,
    /// `Hash`: the last value computed.
    value: RefCell<Option<Vec<u8>>>,
    disposed: Cell<bool>,
}

#[derive(Clone, Copy)]
enum Algorithm {
    Md5,
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl Algorithm {
    fn digest(self, parts: &[&[u8]]) -> Vec<u8> {
        fn hash<D: Digest>(parts: &[&[u8]]) -> Vec<u8> {
            let mut hash = D::new();
            for part in parts {
                hash.update(part);
            }
            hash.finalize().to_vec()
        }
        match self {
            Self::Md5 => hash::<Md5>(parts),
            Self::Sha1 => hash::<Sha1>(parts),
            Self::Sha256 => hash::<Sha256>(parts),
            Self::Sha384 => hash::<Sha384>(parts),
            Self::Sha512 => hash::<Sha512>(parts),
        }
    }

    fn bits(self) -> i32 {
        match self {
            Self::Md5 => 128,
            Self::Sha1 => 160,
            Self::Sha256 => 256,
            Self::Sha384 => 384,
            Self::Sha512 => 512,
        }
    }

    fn block_bytes(self) -> usize {
        match self {
            Self::Md5 | Self::Sha1 | Self::Sha256 => 64,
            Self::Sha384 | Self::Sha512 => 128,
        }
    }

    /// HMAC (RFC 2104).
    fn keyed_digest(self, key: &[u8], data: &[u8]) -> Vec<u8> {
        let mut block = if key.len() > self.block_bytes() {
            self.digest(&[key])
        } else {
            key.to_vec()
        };
        block.resize(self.block_bytes(), 0);
        let pad = |byte: u8| block.iter().map(|key| key ^ byte).collect::<Vec<_>>();
        let inner = self.digest(&[&pad(0x36), data]);
        self.digest(&[&pad(0x5C), &inner])
    }
}

/// The HRESULTs of .NET's exceptions, which are the error numbers VBA sees.
const ARGUMENT: i32 = 0x8007_0057_u32 as i32;
const ARGUMENT_OUT_OF_RANGE: i32 = 0x8013_1502_u32 as i32;
const INVALID_OPERATION: i32 = 0x8013_1509_u32 as i32;
const NOT_SUPPORTED: i32 = 0x8013_1515_u32 as i32;
const OBJECT_DISPOSED: i32 = 0x8013_1622_u32 as i32;

fn exception(host: &StandardHostServices, number: i32, message: &str) -> HalError {
    host.com_call_fault(
        "dispatch_invoke",
        ComFault {
            description: Some(message.into()),
            source: Some("mscorlib".into()),
            ..ComFault::number(number)
        },
    )
}

fn index_error(host: &StandardHostServices) -> HalError {
    range_error(host, "index")
}

fn range_error(host: &StandardHostServices, parameter: &str) -> HalError {
    exception(
        host,
        ARGUMENT_OUT_OF_RANGE,
        &format!(
            "Index was out of range. Must be non-negative and less than the size of the \
             collection.\r\nParameter name: {parameter}"
        ),
    )
}

/// An overload one of whose arguments no VBA value is: error 430 (Excel, portable-host-cpa1 c8).
fn no_such_value(host: &StandardHostServices) -> HalError {
    fault(host, 430)
}

/// A member .NET documents that has no portable implementation.
fn refused(host: &StandardHostServices) -> HalError {
    host.unsupported(CapabilityId::ComActivationDispatch, "dotnet_member")
}

/// The arguments of a method that takes exactly these; without one of them error 5, with another
/// 450 (Excel, portable-host-cpa1 c8).
fn all<'a, const N: usize>(
    host: &StandardHostServices,
    args: &'a [DynamicCallArg],
    names: [&str; N],
) -> HalResult<[&'a Variant; N]> {
    let values = ordered_arguments(host, args, names)?;
    if values.iter().any(Option::is_none) {
        return Err(fault(host, 5));
    }
    Ok(values.map(|value| value.expect("every argument is there")))
}

fn text(host: &StandardHostServices, value: &Variant) -> HalResult<Vec<u16>> {
    variant_to_vba_string(value)
        .map(|text| text.payload_units().to_vec())
        .map_err(|_| fault(host, 13))
}

/// The argument of a method that takes a Byte array, and no other value; nor a Variant variable
/// that holds one (Excel, portable-host-cpa1 c8).
fn bytes(host: &StandardHostServices, args: &[DynamicCallArg], name: &str) -> HalResult<Vec<u8>> {
    let [value] = all(host, args, [name])?;
    let variable = args[0]
        .by_ref
        .is_some_and(|slot| slot.expected_type == Some(RuntimeValueType::Variant));
    byte_array(value)
        .filter(|_| !variable)
        .ok_or_else(|| fault(host, 5))
}

/// The argument for an Int32. .NET refuses what is no number with error 430, where a native object
/// gives 13, and a number out of range with 6 (Excel 16.0.20625, `ArrayList.RemoveAt`).
fn int(host: &StandardHostServices, value: &Variant) -> HalResult<i32> {
    long_arg(host, Some(value), 0).map_err(|_| {
        let number = coerce_to(value, VarType::Double).is_ok();
        fault(host, if number { 6 } else { 430 })
    })
}

/// `start` and `count` as a range of `length` items.
fn range(
    host: &StandardHostServices,
    start: &Variant,
    count: &Variant,
    length: usize,
) -> HalResult<std::ops::Range<usize>> {
    let (start, count) = (int(host, start)?, int(host, count)?);
    match (usize::try_from(start), usize::try_from(count)) {
        (Ok(start), Ok(count)) if start.checked_add(count).is_some_and(|end| end <= length) => {
            Ok(start..start + count)
        }
        (Ok(_), Ok(_)) => Err(exception(
            host,
            ARGUMENT,
            "Offset and length were out of bounds for the array or count is greater than the \
             number of elements from index to the end of the source collection.",
        )),
        _ => Err(exception(
            host,
            ARGUMENT_OUT_OF_RANGE,
            "Non-negative number required.",
        )),
    }
}

fn int_variant(host: &StandardHostServices, value: usize) -> HalResult<Variant> {
    i32::try_from(value)
        .map(Variant::from_i32)
        .map_err(|_| fault(host, 6))
}

impl DotNet {
    pub fn new(host: &StandardHostServices, class: DotNetClass) -> HalResult<Self> {
        use DotNetClass as C;
        let hash = |algorithm, keyed: bool| -> HalResult<State> {
            let key = keyed
                .then(|| random_key(host))
                .transpose()?
                .map(RefCell::new);
            Ok(State::Hash(Hash {
                algorithm,
                key,
                value: RefCell::default(),
                disposed: Cell::default(),
            }))
        };
        let state = match class {
            C::ArrayList => State::List(ArrayList::new(Vec::new())),
            C::StringBuilder => State::Text(RefCell::default()),
            C::AsciiEncoding | C::UnicodeEncoding | C::Utf8Encoding => State::Encoding,
            C::Md5CryptoServiceProvider => hash(Algorithm::Md5, false)?,
            C::Sha1CryptoServiceProvider | C::Sha1Managed => hash(Algorithm::Sha1, false)?,
            C::Sha256Managed => hash(Algorithm::Sha256, false)?,
            C::Sha384Managed => hash(Algorithm::Sha384, false)?,
            C::Sha512Managed => hash(Algorithm::Sha512, false)?,
            C::HmacMd5 => hash(Algorithm::Md5, true)?,
            C::HmacSha1 => hash(Algorithm::Sha1, true)?,
            C::HmacSha256 => hash(Algorithm::Sha256, true)?,
            C::HmacSha384 => hash(Algorithm::Sha384, true)?,
            C::HmacSha512 => hash(Algorithm::Sha512, true)?,
        };
        Ok(Self { class, state })
    }

    pub fn name(&self) -> &'static str {
        self.class.name()
    }

    /// The class's indexer, or ToString.
    pub fn default_member(&self) -> &'static str {
        match self.state {
            State::List(..) => "item",
            State::Text(_) => "chars",
            _ => "tostring",
        }
    }

    /// The items `For Each` visits.
    pub fn items(&self, host: &StandardHostServices) -> HalResult<Option<Vec<Variant>>> {
        let State::List(list) = &self.state else {
            return Ok(None);
        };
        let bounds = list.bounds(host)?;
        Ok(Some(list.backing.items.borrow()[bounds].to_vec()))
    }

    /// `member` called on this object, which is `this`.
    pub fn call(
        &self,
        host: &StandardHostServices,
        this: &ObjectRef,
        member: &str,
        put: bool,
        args: &[DynamicCallArg],
    ) -> HalResult<Variant> {
        let found = match &self.state {
            State::List(state) => list(host, state, member, put, args)?,
            State::Text(units) => builder(host, this, units, member, put, args)?,
            State::Encoding if !put => self.encoding(host, member, args)?,
            State::Hash(hash) => hash.call(host, member, put, args)?,
            _ => None,
        };
        match (found, member) {
            (Some(value), _) => Ok(value),
            (None, "tostring") if !put && args.is_empty() => {
                Ok(Variant::from_string(self.class.full_name()))
            }
            (None, "equals") if !put => {
                let [other] = all(host, args, ["obj"])?;
                Ok(Variant::from_bool(equals(
                    other,
                    &Variant::from_object_ref(this.clone()),
                )))
            }
            (None, "gethashcode" | "gettype") if !put => Err(refused(host)),
            _ => Err(fault(host, 438)),
        }
    }

    fn encoding(
        &self,
        host: &StandardHostServices,
        member: &str,
        args: &[DynamicCallArg],
    ) -> HalResult<Option<Variant>> {
        use DotNetClass::{AsciiEncoding, UnicodeEncoding, Utf8Encoding};
        let encode = |units: &[u16]| match self.class {
            UnicodeEncoding => units.iter().flat_map(|unit| unit.to_le_bytes()).collect(),
            AsciiEncoding => char::decode_utf16(units.iter().copied())
                .map(|c| c.ok().filter(char::is_ascii).map_or(b'?', |c| c as u8))
                .collect(),
            _ => String::from_utf16_lossy(units).into_bytes(),
        };
        let decode = |bytes: &[u8]| -> Vec<u16> {
            match self.class {
                UnicodeEncoding => bytes
                    .chunks(2)
                    .map(|pair| match pair {
                        &[low, high] => u16::from_le_bytes([low, high]),
                        _ => 0xFFFD,
                    })
                    .collect(),
                AsciiEncoding => bytes
                    .iter()
                    .map(|&byte| u16::from(if byte.is_ascii() { byte } else { b'?' }))
                    .collect(),
                _ => String::from_utf8_lossy(bytes).encode_utf16().collect(),
            }
        };
        let (web_name, name, page) = match self.class {
            Utf8Encoding => ("utf-8", "Unicode (UTF-8)", 65001),
            UnicodeEncoding => ("utf-16", "Unicode", 1200),
            _ => ("us-ascii", "US-ASCII", 20127),
        };
        Ok(Some(match member {
            "getbytes_4" => {
                let [value] = all(host, args, ["s"])?;
                byte_variant(host, &encode(&text(host, value)?))?
            }
            "getbytecount_2" => {
                let [value] = all(host, args, ["s"])?;
                int_variant(host, encode(&text(host, value)?).len())?
            }
            "getstring" => Variant::from_utf16_units(&decode(&bytes(host, args, "bytes")?)),
            "getcharcount" => int_variant(host, decode(&bytes(host, args, "bytes")?).len())?,
            // Of a Char array.
            "getbytes" | "getbytecount" => return Err(fault(host, 5)),
            // A new UTF8Encoding writes no byte order mark.
            "getpreamble" => match self.class {
                UnicodeEncoding => byte_variant(host, &[0xFF, 0xFE])?,
                _ => byte_variant(host, &[])?,
            },
            "encodingname" => Variant::from_string(name),
            "webname" | "bodyname" | "headername" => Variant::from_string(web_name),
            "codepage" => Variant::from_i32(page),
            "issinglebyte" => Variant::from_bool(self.class == AsciiEncoding),
            "getbytes_2" | "getbytes_3" | "getbytecount_3" | "getchars" | "getchars_2"
            | "getdecoder" | "getencoder" | "clone" => {
                return Err(refused(host));
            }
            _ => return Ok(None),
        }))
    }
}

fn random_key(host: &StandardHostServices) -> HalResult<Vec<u8>> {
    let mut key = vec![0; 64];
    let filled = if host.runtime_class == crate::model::HalRuntimeClass::WasmBrowserSandbox {
        host.callbacks
            .as_ref()
            .is_some_and(|callbacks| callbacks.fill_secure_random(&mut key))
    } else {
        fill_os_random(&mut key)
    };
    if filled {
        Ok(key)
    } else {
        Err(HalError::capability_unavailable(
            host.profile,
            CapabilityId::ComActivationDispatch,
            "create_hmac_key",
        )
        .with_host_error_code(429))
    }
}

#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
fn fill_os_random(bytes: &mut [u8]) -> bool {
    getrandom::fill(bytes).is_ok()
}

#[cfg(all(target_family = "wasm", target_os = "unknown"))]
fn fill_os_random(_bytes: &mut [u8]) -> bool {
    false
}

impl Hash {
    fn call(
        &self,
        host: &StandardHostServices,
        member: &str,
        put: bool,
        args: &[DynamicCallArg],
    ) -> HalResult<Option<Variant>> {
        if let (Some(key), "key") = (&self.key, member) {
            if put {
                let [value] = all(host, args, ["value"])?;
                key.replace(byte_array(value).ok_or_else(|| fault(host, 5))?);
                return Ok(Some(Variant::empty()));
            }
            return byte_variant(host, &key.borrow()).map(Some);
        }
        if put {
            return Ok(None);
        }
        Ok(Some(match member {
            // Of a Stream.
            "computehash" => return Err(fault(host, 5)),
            "computehash_2" => self.compute(host, &bytes(host, args, "buffer")?)?,
            "computehash_3" => {
                let [buffer, offset, count] = all(host, args, ["buffer", "offset", "count"])?;
                let buffer = byte_array(buffer).ok_or_else(|| fault(host, 5))?;
                let part = range(host, offset, count, buffer.len())?;
                self.compute(host, &buffer[part])?
            }
            "hash" => match &*self.value.borrow() {
                Some(value) => byte_variant(host, value)?,
                None => {
                    return Err(exception(
                        host,
                        // E_POINTER.
                        0x8000_4003_u32 as i32,
                        "Object reference not set to an instance of an object.",
                    ));
                }
            },
            "hashsize" => Variant::from_i32(self.algorithm.bits()),
            "inputblocksize" | "outputblocksize" => Variant::from_i32(1),
            "cantransformmultipleblocks" | "canreusetransform" => Variant::from_bool(true),
            "initialize" if args.is_empty() => {
                self.value.take();
                Variant::empty()
            }
            "clear" | "dispose" if args.is_empty() => {
                self.disposed.set(true);
                Variant::empty()
            }
            "transformblock" | "transformfinalblock" | "hashname" => {
                return Err(refused(host));
            }
            _ => return Ok(None),
        }))
    }

    fn compute(&self, host: &StandardHostServices, data: &[u8]) -> HalResult<Variant> {
        if self.disposed.get() {
            return Err(exception(
                host,
                OBJECT_DISPOSED,
                "Cannot access a disposed object.",
            ));
        }
        let value = match &self.key {
            Some(key) => self.algorithm.keyed_digest(&key.borrow(), data),
            None => self.algorithm.digest(&[data]),
        };
        let result = byte_variant(host, &value);
        self.value.replace(Some(value));
        result
    }
}

/// StringBuilder's members.
fn builder(
    host: &StandardHostServices,
    this: &ObjectRef,
    units: &RefCell<Vec<u16>>,
    member: &str,
    put: bool,
    args: &[DynamicCallArg],
) -> HalResult<Option<Variant>> {
    let append = |added: &[u16]| {
        units.borrow_mut().extend_from_slice(added);
        Ok(Some(Variant::from_object_ref(this.clone())))
    };
    let index = |value: &Variant, length: usize| {
        usize::try_from(int(host, value)?)
            .ok()
            .filter(|&index| index <= length)
            .ok_or_else(|| index_error(host))
    };
    if put {
        match member {
            "length" => {
                let [value] = all(host, args, ["value"])?;
                let length = usize::try_from(int(host, value)?).map_err(|_| index_error(host))?;
                units.borrow_mut().resize(length, 0);
            }
            "chars" => return Err(refused(host)),
            _ => return Ok(None),
        }
        return Ok(Some(Variant::empty()));
    }
    Ok(Some(match member {
        "append_3" => {
            let [value] = all(host, args, ["value"])?;
            return append(&text(host, value)?);
        }
        "append_4" => {
            let [value, start, count] = all(host, args, ["value", "startIndex", "count"])?;
            let value = text(host, value)?;
            return append(&value[range(host, start, count, value.len())?]);
        }
        // Of a Char and of a Char array.
        "append" => return Err(no_such_value(host)),
        "append_2" => return Err(fault(host, 5)),
        "insert" | "insert_2" => {
            let (at, value, count) = if member == "insert" {
                let [at, value, count] = all(host, args, ["index", "value", "count"])?;
                let count = usize::try_from(int(host, count)?).map_err(|_| index_error(host))?;
                (at, value, count)
            } else {
                let [at, value] = all(host, args, ["index", "value"])?;
                (at, value, 1)
            };
            let value = text(host, value)?.repeat(count);
            let at = index(at, units.borrow().len())?;
            units.borrow_mut().splice(at..at, value);
            Variant::from_object_ref(this.clone())
        }
        "remove" => {
            let [start, count] = all(host, args, ["startIndex", "length"])?;
            let length = units.borrow().len();
            let (start, count) = (index(start, length)?, index(count, length)?);
            if start + count > length {
                return Err(index_error(host));
            }
            units.borrow_mut().drain(start..start + count);
            Variant::from_object_ref(this.clone())
        }
        "replace" | "replace_2" => {
            let [old, new, start, count] =
                ordered_arguments(host, args, ["oldValue", "newValue", "startIndex", "count"])?;
            let (Some(old), Some(new)) = (old, new) else {
                return Err(fault(host, 5));
            };
            let (old, new) = (text(host, old)?, text(host, new)?);
            if old.is_empty() {
                return Err(exception(
                    host,
                    ARGUMENT,
                    "String cannot be of zero length.\r\nParameter name: oldValue",
                ));
            }
            let current = units.take();
            let part = match (start, count) {
                (Some(start), Some(count)) => range(host, start, count, current.len()),
                _ => Ok(0..current.len()),
            };
            let replaced = part.as_ref().map(|part| {
                let mut replaced = current[..part.start].to_vec();
                let mut rest = &current[part.clone()];
                while let Some((&unit, after)) = rest.split_first() {
                    if let Some(after) = rest.strip_prefix(&old[..]) {
                        replaced.extend_from_slice(&new);
                        rest = after;
                    } else {
                        replaced.push(unit);
                        rest = after;
                    }
                }
                replaced.extend_from_slice(&current[part.end..]);
                replaced
            });
            match replaced {
                Ok(replaced) => units.replace(replaced),
                Err(_) => units.replace(current),
            };
            part?;
            Variant::from_object_ref(this.clone())
        }
        "clear" if args.is_empty() => {
            units.borrow_mut().clear();
            Variant::from_object_ref(this.clone())
        }
        "tostring" => {
            let [] = all(host, args, [])?;
            Variant::from_utf16_units(&units.borrow())
        }
        "tostring_2" => {
            let [start, count] = all(host, args, ["startIndex", "length"])?;
            let units = units.borrow();
            let (start, count) = (index(start, units.len())?, index(count, units.len())?);
            let part = units.get(start..start + count);
            Variant::from_utf16_units(part.ok_or_else(|| index_error(host))?)
        }
        "length" if args.is_empty() => int_variant(host, units.borrow().len())?,
        "chars" => {
            let [at] = all(host, args, ["index"])?;
            let at = usize::try_from(int(host, at)?).unwrap_or(usize::MAX);
            let unit = units.borrow().get(at).copied();
            Variant::from_u16(unit.ok_or_else(|| index_error(host))?)
        }
        // What a new one has room for; how it grows is not told.
        "capacity" if args.is_empty() && units.borrow().len() <= 16 => Variant::from_i32(16),
        "maxcapacity" if args.is_empty() => Variant::from_i32(i32::MAX),
        _ if member.starts_with("append_") || member.starts_with("insert_") => {
            return Err(refused(host));
        }
        "capacity" | "ensurecapacity" | "copyto" | "replace_3" | "replace_4" => {
            return Err(refused(host));
        }
        _ => return Ok(None),
    }))
}

/// ArrayList's members.
fn list(
    host: &StandardHostServices,
    array: &ArrayList,
    member: &str,
    put: bool,
    args: &[DynamicCallArg],
) -> HalResult<Option<Variant>> {
    let items = &array.backing.items;
    let capacity = &array.backing.capacity;
    let index = |value: &Variant| {
        let window = array.bounds(host)?;
        usize::try_from(int(host, value)?)
            .ok()
            .filter(|&index| index < window.len())
            .map(|index| window.start + index)
            .ok_or_else(|| index_error(host))
    };
    if put {
        match member {
            "item" => {
                let [at, value] = all(host, args, ["index", "value"])?;
                let at = index(at)?;
                let value = stored(value);
                let old = array.change(|items| std::mem::replace(&mut items[at], value));
                // Releasing an item may run the project's code, which may use the list.
                drop(old);
            }
            "capacity" => {
                let [value] = all(host, args, ["value"])?;
                let wanted = usize::try_from(int(host, value)?).ok();
                let count = array.bounds(host)?.len();
                let wanted = wanted.filter(|&wanted| wanted >= count).ok_or_else(|| {
                    exception(
                        host,
                        ARGUMENT_OUT_OF_RANGE,
                        "capacity was less than the current size.\r\nParameter name: value",
                    )
                })?;
                if array.view.is_none() {
                    capacity.set(wanted);
                }
            }
            _ => return Ok(None),
        }
        return Ok(Some(Variant::empty()));
    }
    Ok(Some(match member {
        "add" => {
            let [value] = all(host, args, ["value"])?;
            let window = array.bounds(host)?;
            let value = stored(value);
            array.change(|items| items.insert(window.end, value));
            int_variant(host, window.len())?
        }
        "addrange" => {
            let [added] = all(host, args, ["c"])?;
            let added = elements(host, added)?;
            let end = array.bounds(host)?.end;
            if !added.is_empty() {
                array.change(|items| {
                    items.splice(end..end, added);
                });
            }
            Variant::empty()
        }
        "insert" => {
            let [at, value] = all(host, args, ["index", "value"])?;
            let at = insertion_index(host, at, array.bounds(host)?)?;
            let value = stored(value);
            array.change(|items| items.insert(at, value));
            Variant::empty()
        }
        "insertrange" => {
            let [at, added] = all(host, args, ["index", "c"])?;
            let added = elements(host, added)?;
            let at = insertion_index(host, at, array.bounds(host)?)?;
            if !added.is_empty() {
                array.change(|items| {
                    items.splice(at..at, added);
                });
            }
            Variant::empty()
        }
        "item" => {
            let [at] = all(host, args, ["index"])?;
            let at = index(at)?;
            items.borrow()[at].clone()
        }
        "count" if args.is_empty() => int_variant(host, array.bounds(host)?.len())?,
        "contains" => {
            let [value] = all(host, args, ["item"])?;
            let value = stored(value);
            let window = array.bounds(host)?;
            Variant::from_bool(
                items.borrow()[window]
                    .iter()
                    .any(|item| equals(item, &value)),
            )
        }
        "indexof" | "indexof_2" | "indexof_3" => {
            let window = array.bounds(host)?;
            let borrowed = items.borrow();
            let items = &borrowed[window];
            let (value, start, count) = match member {
                "indexof" => {
                    let [value, start] = all(host, args, ["value", "startIndex"])?;
                    (value, Some(start), None)
                }
                "indexof_2" => {
                    let [value, start, count] = all(host, args, ["value", "startIndex", "count"])?;
                    (value, Some(start), Some(count))
                }
                _ => {
                    let [value] = all(host, args, ["value"])?;
                    (value, None, None)
                }
            };
            let part = |value: Option<&Variant>, most: usize, name: &str| match value {
                Some(value) => usize::try_from(int(host, value)?)
                    .ok()
                    .filter(|&value| value <= most)
                    .ok_or_else(|| range_error(host, name)),
                None => Ok(most),
            };
            let start = match start {
                Some(_) => part(start, items.len(), "startIndex")?,
                None => 0,
            };
            let count = part(count, items.len() - start, "count")?;
            let value = stored(value);
            let found = items[start..start + count]
                .iter()
                .position(|item| equals(item, &value));
            match found {
                Some(found) => int_variant(host, start + found)?,
                None => Variant::from_i32(-1),
            }
        }
        "lastindexof" => {
            let [value] = all(host, args, ["value"])?;
            let value = stored(value);
            let window = array.bounds(host)?;
            match items.borrow()[window]
                .iter()
                .rposition(|item| equals(item, &value))
            {
                Some(found) => int_variant(host, found)?,
                None => Variant::from_i32(-1),
            }
        }
        "remove" => {
            let [value] = all(host, args, ["obj"])?;
            let value = stored(value);
            let window = array.bounds(host)?;
            let start = window.start;
            let found = items.borrow()[window]
                .iter()
                .position(|item| equals(item, &value));
            let removed = found.map(|found| array.change(|items| items.remove(start + found)));
            drop(removed);
            Variant::empty()
        }
        "removeat" => {
            let [at] = all(host, args, ["index"])?;
            let at = index(at)?;
            let removed = array.change(|items| items.remove(at));
            drop(removed);
            Variant::empty()
        }
        "removerange" => {
            let [start, count] = all(host, args, ["index", "count"])?;
            let part = array.subrange_bounds(host, start, count)?;
            if !part.is_empty() {
                let removed: Vec<_> = array.change(|items| items.drain(part).collect());
                drop(removed);
            }
            Variant::empty()
        }
        "clear" if args.is_empty() => {
            let window = array.bounds(host)?;
            if array.view.is_none() || !window.is_empty() {
                let removed: Vec<_> = array.change(|items| items.drain(window).collect());
                drop(removed);
            }
            Variant::empty()
        }
        "reverse" if args.is_empty() => {
            let window = array.bounds(host)?;
            array.change(|items| items[window].reverse());
            Variant::empty()
        }
        "reverse" | "reverse_2" => {
            let [start, count] = all(host, args, ["index", "count"])?;
            let part = array.subrange_bounds(host, start, count)?;
            array.change(|items| items[part].reverse());
            Variant::empty()
        }
        "sort" if args.is_empty() => {
            let window = array.bounds(host)?;
            if window.len() > 1 {
                let borrowed = items.borrow();
                let items = &borrowed[window.clone()];
                let kind = items
                    .iter()
                    .map(Variant::vtype)
                    .find(|&ty| ty != VarType::Empty);
                let comparable = items
                    .iter()
                    .all(|item| item.vtype() == VarType::Empty || Some(item.vtype()) == kind)
                    && kind.is_none_or(sorts);
                if !comparable {
                    return Err(exception(
                        host,
                        INVALID_OPERATION,
                        "Failed to compare two elements in the array.",
                    ));
                }
            }
            array.change(|items| items[window].sort_by(order));
            Variant::empty()
        }
        "toarray" if args.is_empty() => {
            let window = array.bounds(host)?;
            Variant::from_safearray(SafeArray::from_variants(items.borrow()[window].to_vec()))
        }
        "clone" if args.is_empty() => {
            let window = array.bounds(host)?;
            let copy = ArrayList::new(items.borrow().clone());
            retain_list(
                host,
                if array.view.is_some() {
                    copy.subrange(window)
                } else {
                    copy
                },
            )?
        }
        "getrange" => {
            let [start, count] = all(host, args, ["index", "count"])?;
            let part = array.subrange_bounds(host, start, count)?;
            retain_list(host, array.subrange(part))?
        }
        "capacity" if args.is_empty() => {
            let count = items.borrow().len();
            if capacity.get() < count {
                // It starts at 4 and doubles.
                let grown =
                    std::iter::successors(Some(capacity.get().max(4)), |size| Some(size * 2))
                        .find(|&size| size >= count);
                capacity.set(grown.unwrap_or(count));
            }
            int_variant(host, capacity.get())?
        }
        // Between an array's bounds.
        "binarysearch" => return Err(no_such_value(host)),
        "isfixedsize" | "isreadonly" | "issynchronized" if args.is_empty() => {
            Variant::from_bool(false)
        }
        "trimtosize" if args.is_empty() => {
            if array.view.is_some() {
                return Err(exception(
                    host,
                    NOT_SUPPORTED,
                    "The specified operation is not supported on Ranges.",
                ));
            }
            capacity.set(items.borrow().len());
            Variant::empty()
        }
        "binarysearch_2" | "binarysearch_3" | "copyto" | "copyto_2" | "copyto_3"
        | "getenumerator" | "getenumerator_2" | "lastindexof_2" | "lastindexof_3" | "setrange"
        | "sort_2" | "sort_3" | "syncroot" | "toarray_2" => return Err(refused(host)),
        _ => return Ok(None),
    }))
}

fn retain_list(host: &StandardHostServices, list: ArrayList) -> HalResult<Variant> {
    BuiltinObject::DotNet(DotNet {
        class: DotNetClass::ArrayList,
        state: State::List(list),
    })
    .retain(host)
}

fn insertion_index(
    host: &StandardHostServices,
    value: &Variant,
    window: Range<usize>,
) -> HalResult<usize> {
    usize::try_from(int(host, value)?)
        .ok()
        .filter(|&index| index <= window.len())
        .map(|index| window.start + index)
        .ok_or_else(|| {
            exception(
                host,
                ARGUMENT_OUT_OF_RANGE,
                "Insertion index was out of range. Must be non-negative and less than or equal \
                 to size.\r\nParameter name: index",
            )
        })
}

/// `value` as .NET keeps it: a Currency becomes a Decimal, and Nothing is Empty (Excel,
/// portable-host-cpa1 c8).
fn stored(value: &Variant) -> Variant {
    match value.vtype() {
        VarType::Currency => variant_to_vba_string(value)
            .ok()
            .and_then(|text| Decimal96::parse_text(&text.as_str())?.ok())
            .map_or_else(|| value.clone(), Variant::from_decimal96),
        VarType::Object if value.as_object_ref().is_none() => Variant::empty(),
        _ => value.clone(),
    }
}

/// The items of an ArrayList, which an array or a Collection is not.
fn elements(host: &StandardHostServices, value: &Variant) -> HalResult<Vec<Variant>> {
    let state = value
        .as_object_ref()
        .and_then(|object| object.local_state::<BuiltinObject>());
    match state.as_deref() {
        Some(BuiltinObject::DotNet(object)) => object.items(host)?.ok_or_else(|| fault(host, 5)),
        _ => Err(fault(host, 5)),
    }
}

/// `Object.Equals`: values of one type that are equal, or one object.
fn equals(left: &Variant, right: &Variant) -> bool {
    if left.vtype() != right.vtype() {
        return false;
    }
    match left.vtype() {
        VarType::Empty | VarType::Null => true,
        VarType::String => {
            left.as_bstr().map(|text| text.payload_units().to_vec())
                == right.as_bstr().map(|text| text.payload_units().to_vec())
        }
        VarType::Object => match (left.as_object_ref(), right.as_object_ref()) {
            (Some(left), Some(right)) => crate::host_objects::same_object(&left, &right),
            _ => false,
        },
        ty => sorts(ty) && order(left, right) == Ordering::Equal,
    }
}

/// Whether .NET orders values of a type.
fn sorts(ty: VarType) -> bool {
    matches!(
        ty,
        VarType::Byte
            | VarType::Integer
            | VarType::Long
            | VarType::LongLong
            | VarType::Single
            | VarType::Double
            | VarType::Decimal
            | VarType::Date
            | VarType::Boolean
            | VarType::String
    )
}

/// The order of two values of one type that `sorts`, Empty before the others.
fn order(left: &Variant, right: &Variant) -> Ordering {
    use calcvba_eval::arith::{CmpOp, compare};
    match (left.vtype(), right.vtype()) {
        (VarType::Empty, VarType::Empty) => Ordering::Equal,
        (VarType::Empty, _) => Ordering::Less,
        (_, VarType::Empty) => Ordering::Greater,
        (VarType::String, _) => {
            let units = |value: &Variant| {
                value
                    .as_bstr()
                    .map(|text| text.payload_units().to_vec())
                    .unwrap_or_default()
            };
            text_order(&units(left), &units(right))
        }
        // False is before True.
        (VarType::Boolean, _) => left.as_bool().cmp(&right.as_bool()),
        _ => {
            let holds = |op| {
                let mode = calcvba_bundle::StringCompareMode::Binary;
                compare(left, right, mode, op)
                    .ok()
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false)
            };
            if holds(CmpOp::Lt) {
                Ordering::Less
            } else if holds(CmpOp::Gt) {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        }
    }
}

/// A culture's order of strings: as VBA's text comparison, and where only case differs a small
/// letter before its capital.
fn text_order(left: &[u16], right: &[u16]) -> Ordering {
    compare_utf16(left, right, true).then_with(|| {
        let lower = |unit: u16| char::from_u32(u32::from(unit)).is_some_and(char::is_lowercase);
        left.iter()
            .zip(right)
            .find(|(left, right)| left != right)
            .map_or(left.len().cmp(&right.len()), |(&left, &right)| {
                match (lower(left), lower(right)) {
                    (true, false) => Ordering::Less,
                    (false, true) => Ordering::Greater,
                    _ => left.cmp(&right),
                }
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        callbacks::{DefaultHostCallbacks, HostCallbacks},
        error::HalErrorKind,
        model::{HalProfileId, HalRuntimeClass, HostPolicy},
    };
    use std::sync::Arc;

    const HMAC: &str = "System.Security.Cryptography.HMACSHA256";

    struct FixtureEntropy;

    impl HostCallbacks for FixtureEntropy {
        fn on_msg_box(&self, _prompt: &str, _style: i32) -> i32 {
            1
        }

        fn on_input_box(&self, _prompt: &str, default: &str) -> String {
            default.into()
        }

        fn on_status_bar(&self, _text: &str) {}
        fn on_debug_print(&self, _text: &str) {}

        fn fill_secure_random(&self, bytes: &mut [u8]) -> bool {
            bytes.fill(0xa6);
            true
        }
    }

    fn browser(callbacks: Arc<dyn HostCallbacks>) -> StandardHostServices {
        StandardHostServices::new_with_runtime_class(
            HalProfileId::Wasm,
            HalRuntimeClass::WasmBrowserSandbox,
            HostPolicy::default(),
        )
        .with_callbacks(callbacks)
    }

    #[test]
    fn browser_hmac_constructor_uses_host_entropy() {
        let host = browser(Arc::new(FixtureEntropy));
        let value = BuiltinObject::create(&host, HMAC).unwrap().unwrap();
        let object = value.as_object_ref().unwrap();
        let state = object.local_state::<BuiltinObject>().unwrap();
        let BuiltinObject::DotNet(DotNet {
            state: State::Hash(hash),
            ..
        }) = &*state
        else {
            panic!("expected a keyed hash");
        };
        assert!(hash.key.as_ref().unwrap().borrow().as_slice() == [0xa6; 64]);
    }

    #[test]
    fn browser_hmac_constructor_requires_secure_entropy() {
        let host = browser(Arc::new(DefaultHostCallbacks));
        let error = BuiltinObject::create(&host, HMAC).unwrap_err();
        assert_eq!(error.kind, HalErrorKind::CapabilityUnavailable);
        assert_eq!(error.host_error_code, Some(429));
    }
}
