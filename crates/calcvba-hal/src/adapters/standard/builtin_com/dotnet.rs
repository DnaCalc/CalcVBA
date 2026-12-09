//! The .NET Framework classes VBA code creates: mscorlib's ArrayList, StringBuilder, text
//! encodings and hash algorithms, by the members .NET's reference documentation gives them.
//! Through COM the second and later overloads of a method are `_2`, `_3` and so on, in the order
//! the class declares them.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;

use calcvba_com::DynamicCallArg;
use calcvba_com::call::ComFault;
use calcvba_com::platform::portable::DotNetClass;
use calcvba_runtime::string_compare::compare_utf16;
use calcvba_runtime::{
    ObjectRef, ObjectRefExt, VarType, Variant, coerce::coerce_to, safe_array::SafeArray,
    variant_to_vba_string,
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
    List(RefCell<Vec<Variant>>),
    /// StringBuilder's UTF-16 text.
    Text(RefCell<Vec<u16>>),
    Encoding,
    Hash(Hash),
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
const ARGUMENT_OUT_OF_RANGE: i32 = 0x8013_1502_u32 as i32;
const INVALID_OPERATION: i32 = 0x8013_1509_u32 as i32;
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
    exception(
        host,
        ARGUMENT_OUT_OF_RANGE,
        "Index was out of range. Must be non-negative and less than the size of the collection.\r\n\
         Parameter name: index",
    )
}

/// A member .NET documents that has no portable implementation.
fn refused(host: &StandardHostServices) -> HalError {
    host.unsupported(CapabilityId::ComActivationDispatch, "dotnet_member")
}

/// The arguments of a method that takes exactly these.
fn all<'a, const N: usize>(
    host: &StandardHostServices,
    args: &'a [DynamicCallArg],
    names: [&str; N],
) -> HalResult<[&'a Variant; N]> {
    let values = ordered_arguments(host, args, names)?;
    if values.iter().any(Option::is_none) {
        return Err(fault(host, 450));
    }
    Ok(values.map(|value| value.expect("every argument is there")))
}

fn text(host: &StandardHostServices, value: &Variant) -> HalResult<Vec<u16>> {
    variant_to_vba_string(value)
        .map(|text| text.payload_units().to_vec())
        .map_err(|_| fault(host, 13))
}

fn int(host: &StandardHostServices, value: &Variant) -> HalResult<i32> {
    long_arg(host, Some(value), 0)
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
        // An ArgumentException (E_INVALIDARG), which VBA reads as error 5.
        (Ok(_), Ok(_)) => Err(exception(
            host,
            5,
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
    pub fn new(class: DotNetClass) -> Self {
        use DotNetClass as C;
        let hash = |algorithm, keyed: bool| {
            State::Hash(Hash {
                algorithm,
                key: keyed.then(|| RefCell::new(random_key())),
                value: RefCell::default(),
                disposed: Cell::default(),
            })
        };
        let state = match class {
            C::ArrayList => State::List(RefCell::default()),
            C::StringBuilder => State::Text(RefCell::default()),
            C::AsciiEncoding | C::UnicodeEncoding | C::Utf8Encoding => State::Encoding,
            C::Md5CryptoServiceProvider => hash(Algorithm::Md5, false),
            C::Sha1CryptoServiceProvider | C::Sha1Managed => hash(Algorithm::Sha1, false),
            C::Sha256Managed => hash(Algorithm::Sha256, false),
            C::Sha384Managed => hash(Algorithm::Sha384, false),
            C::Sha512Managed => hash(Algorithm::Sha512, false),
            C::HmacMd5 => hash(Algorithm::Md5, true),
            C::HmacSha1 => hash(Algorithm::Sha1, true),
            C::HmacSha256 => hash(Algorithm::Sha256, true),
            C::HmacSha384 => hash(Algorithm::Sha384, true),
            C::HmacSha512 => hash(Algorithm::Sha512, true),
        };
        Self { class, state }
    }

    pub fn name(&self) -> &'static str {
        self.class.name()
    }

    /// The class's indexer, or ToString.
    pub fn default_member(&self) -> &'static str {
        match self.state {
            State::List(_) => "item",
            State::Text(_) => "chars",
            _ => "tostring",
        }
    }

    /// The items `For Each` visits.
    pub fn items(&self) -> Option<Vec<Variant>> {
        match &self.state {
            State::List(items) => Some(items.borrow().clone()),
            _ => None,
        }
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
            State::List(items) => list(host, items, member, put, args)?,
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
            "getstring" | "getstring_2" => {
                let [bytes, start, count] =
                    ordered_arguments(host, args, ["bytes", "index", "count"])?;
                let bytes = bytes
                    .and_then(byte_array)
                    .ok_or_else(|| fault(host, if bytes.is_some() { 13 } else { 450 }))?;
                let part = match (start, count) {
                    (None, None) => &bytes[..],
                    (Some(start), Some(count)) => &bytes[range(host, start, count, bytes.len())?],
                    _ => return Err(fault(host, 450)),
                };
                Variant::from_utf16_units(&decode(part))
            }
            "getcharcount" => {
                let [bytes] = all(host, args, ["bytes"])?;
                let bytes = byte_array(bytes).ok_or_else(|| fault(host, 13))?;
                int_variant(host, decode(&bytes).len())?
            }
            // A new UTF8Encoding writes no byte order mark.
            "getpreamble" => match self.class {
                UnicodeEncoding => byte_variant(host, &[0xFF, 0xFE])?,
                _ => byte_variant(host, &[])?,
            },
            "encodingname" => Variant::from_string(name),
            "webname" | "bodyname" | "headername" => Variant::from_string(web_name),
            "codepage" => Variant::from_i32(page),
            "issinglebyte" => Variant::from_bool(self.class == AsciiEncoding),
            "getbytes" | "getbytes_2" | "getbytes_3" | "getbytecount" | "getbytecount_3"
            | "getchars" | "getchars_2" | "getdecoder" | "getencoder" | "clone" => {
                return Err(refused(host));
            }
            _ => return Ok(None),
        }))
    }
}

/// A new HMAC's key: 64 random bytes.
fn random_key() -> Vec<u8> {
    use std::hash::{BuildHasher, RandomState};
    (0..8u8)
        .flat_map(|part| RandomState::new().hash_one(part).to_le_bytes())
        .collect()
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
                key.replace(byte_array(value).ok_or_else(|| fault(host, 13))?);
                return Ok(Some(Variant::empty()));
            }
            return byte_variant(host, &key.borrow()).map(Some);
        }
        if put {
            return Ok(None);
        }
        let bytes = |value: &Variant| byte_array(value).ok_or_else(|| fault(host, 13));
        Ok(Some(match member {
            "computehash_2" => {
                let [buffer] = all(host, args, ["buffer"])?;
                self.compute(host, &bytes(buffer)?)?
            }
            "computehash_3" => {
                let [buffer, offset, count] = all(host, args, ["buffer", "offset", "count"])?;
                let buffer = bytes(buffer)?;
                let part = range(host, offset, count, buffer.len())?;
                self.compute(host, &buffer[part])?
            }
            "hash" => match &*self.value.borrow() {
                Some(value) => byte_variant(host, value)?,
                None => {
                    return Err(exception(
                        host,
                        // CryptographicUnexpectedOperationException.
                        0x8013_1431_u32 as i32,
                        "Hash must be finalized before the hash value is retrieved.",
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
            "computehash" | "transformblock" | "transformfinalblock" | "hashname" => {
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
    const NEW_LINE: [u16; 2] = [13, 10];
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
        "appendline" if args.is_empty() => return append(&NEW_LINE),
        "appendline_2" => {
            let [value] = all(host, args, ["value"])?;
            let mut line = text(host, value)?;
            line.extend(NEW_LINE);
            return append(&line);
        }
        "insert" | "insert_2" => {
            let [at, value, count] = ordered_arguments(host, args, ["index", "value", "count"])?;
            let (Some(at), Some(value)) = (at, value) else {
                return Err(fault(host, 450));
            };
            let count =
                usize::try_from(long_arg(host, count, 1)?).map_err(|_| index_error(host))?;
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
                return Err(fault(host, 450));
            };
            let (old, new) = (text(host, old)?, text(host, new)?);
            if old.is_empty() {
                return Err(exception(
                    host,
                    5,
                    "Empty name is not legal.\r\nParameter name: oldValue",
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
        "tostring" if args.is_empty() => Variant::from_utf16_units(&units.borrow()),
        "tostring" | "tostring_2" => {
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
        _ if member.starts_with("append") || member.starts_with("insert_") => {
            return Err(refused(host));
        }
        "capacity" | "maxcapacity" | "ensurecapacity" | "copyto" | "replace_3" | "replace_4" => {
            return Err(refused(host));
        }
        _ => return Ok(None),
    }))
}

/// ArrayList's members.
fn list(
    host: &StandardHostServices,
    items: &RefCell<Vec<Variant>>,
    member: &str,
    put: bool,
    args: &[DynamicCallArg],
) -> HalResult<Option<Variant>> {
    let index = |value: &Variant, length: usize| {
        usize::try_from(int(host, value)?)
            .ok()
            .filter(|&index| index < length)
            .ok_or_else(|| index_error(host))
    };
    if put {
        match member {
            "item" => {
                let [at, value] = all(host, args, ["index", "value"])?;
                let at = index(at, items.borrow().len())?;
                let old = std::mem::replace(&mut items.borrow_mut()[at], stored(value));
                // Releasing an item may run the project's code, which may use the list.
                drop(old);
            }
            "capacity" => return Err(refused(host)),
            _ => return Ok(None),
        }
        return Ok(Some(Variant::empty()));
    }
    Ok(Some(match member {
        "add" => {
            let [value] = all(host, args, ["value"])?;
            items.borrow_mut().push(stored(value));
            int_variant(host, items.borrow().len() - 1)?
        }
        "addrange" => {
            let [added] = all(host, args, ["c"])?;
            let added = elements(host, added)?;
            items.borrow_mut().extend(added);
            Variant::empty()
        }
        "insert" => {
            let [at, value] = all(host, args, ["index", "value"])?;
            let at = insertion_index(host, at, items.borrow().len())?;
            items.borrow_mut().insert(at, stored(value));
            Variant::empty()
        }
        "insertrange" => {
            let [at, added] = all(host, args, ["index", "c"])?;
            let added = elements(host, added)?;
            let at = insertion_index(host, at, items.borrow().len())?;
            items.borrow_mut().splice(at..at, added);
            Variant::empty()
        }
        "item" => {
            let [at] = all(host, args, ["index"])?;
            let items = items.borrow();
            items[index(at, items.len())?].clone()
        }
        "count" if args.is_empty() => int_variant(host, items.borrow().len())?,
        "contains" => {
            let [value] = all(host, args, ["item"])?;
            let value = stored(value);
            Variant::from_bool(items.borrow().iter().any(|item| equals(item, &value)))
        }
        "indexof" | "indexof_2" | "indexof_3" => {
            let [value, start, count] =
                ordered_arguments(host, args, ["value", "startIndex", "count"])?;
            let value = stored(value.ok_or_else(|| fault(host, 450))?);
            let items = items.borrow();
            let start = match start {
                Some(start) => insertion_index(host, start, items.len())?,
                None => 0,
            };
            let count = match count {
                Some(count) => insertion_index(host, count, items.len() - start)?,
                None => items.len() - start,
            };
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
            match items.borrow().iter().rposition(|item| equals(item, &value)) {
                Some(found) => int_variant(host, found)?,
                None => Variant::from_i32(-1),
            }
        }
        "remove" => {
            let [value] = all(host, args, ["obj"])?;
            let value = stored(value);
            let found = items.borrow().iter().position(|item| equals(item, &value));
            let removed = found.map(|found| items.borrow_mut().remove(found));
            drop(removed);
            Variant::empty()
        }
        "removeat" => {
            let [at] = all(host, args, ["index"])?;
            let at = index(at, items.borrow().len())?;
            let removed = items.borrow_mut().remove(at);
            drop(removed);
            Variant::empty()
        }
        "removerange" => {
            let [start, count] = all(host, args, ["index", "count"])?;
            let part = range(host, start, count, items.borrow().len())?;
            let removed: Vec<_> = items.borrow_mut().drain(part).collect();
            drop(removed);
            Variant::empty()
        }
        "clear" if args.is_empty() => {
            drop(items.take());
            Variant::empty()
        }
        "reverse" if args.is_empty() => {
            items.borrow_mut().reverse();
            Variant::empty()
        }
        "reverse" | "reverse_2" => {
            let [start, count] = all(host, args, ["index", "count"])?;
            let mut items = items.borrow_mut();
            let part = range(host, start, count, items.len())?;
            items[part].reverse();
            Variant::empty()
        }
        "sort" if args.is_empty() => {
            let mut items = items.borrow_mut();
            if items.len() > 1 {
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
                items.sort_by(order);
            }
            Variant::empty()
        }
        "toarray" if args.is_empty() => {
            Variant::from_safearray(SafeArray::from_variants(items.borrow().clone()))
        }
        "clone" if args.is_empty() => BuiltinObject::DotNet(DotNet {
            class: DotNetClass::ArrayList,
            state: State::List(items.clone()),
        })
        .retain(host)?,
        "isfixedsize" | "isreadonly" | "issynchronized" if args.is_empty() => {
            Variant::from_bool(false)
        }
        "trimtosize" if args.is_empty() => Variant::empty(),
        "binarysearch" | "binarysearch_2" | "binarysearch_3" | "capacity" | "copyto"
        | "copyto_2" | "copyto_3" | "getenumerator" | "getenumerator_2" | "getrange"
        | "lastindexof_2" | "lastindexof_3" | "setrange" | "sort_2" | "sort_3" | "syncroot"
        | "toarray_2" => return Err(refused(host)),
        _ => return Ok(None),
    }))
}

fn insertion_index(
    host: &StandardHostServices,
    value: &Variant,
    length: usize,
) -> HalResult<usize> {
    usize::try_from(int(host, value)?)
        .ok()
        .filter(|&index| index <= length)
        .ok_or_else(|| {
            exception(
                host,
                ARGUMENT_OUT_OF_RANGE,
                "Insertion index was out of range. Must be non-negative and less than or equal \
                 to size.\r\nParameter name: index",
            )
        })
}

/// `value` as .NET keeps it: a Currency becomes a Decimal.
fn stored(value: &Variant) -> Variant {
    match value.vtype() {
        VarType::Currency => coerce_to(value, VarType::Decimal).unwrap_or_else(|_| value.clone()),
        _ => value.clone(),
    }
}

/// The items of an ArrayList or an array.
fn elements(host: &StandardHostServices, value: &Variant) -> HalResult<Vec<Variant>> {
    if let Some(object) = value.as_object_ref() {
        return object
            .local_state::<BuiltinObject>()
            .and_then(|state| match &*state {
                BuiltinObject::DotNet(object) => object.items(),
                _ => None,
            })
            .ok_or_else(|| fault(host, 13));
    }
    let (_, length) = value
        .safearray_bounds_len()
        .ok_or_else(|| fault(host, 13))?;
    (0..length)
        .map(|index| match value.safearray_element(index) {
            Some(Ok(item)) => Ok(stored(&item)),
            _ => Err(fault(host, 13)),
        })
        .collect()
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
            (Some(left), Some(right)) => left.raw_iunknown() == right.raw_iunknown(),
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
