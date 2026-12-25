//! A compact binary form of what serde writes, for compiled code that a program reads at every
//! start.
//!
//! It names nothing: a reader needs the types of the build that wrote it. The fields of a struct
//! follow each other in their order. Where `skip_serializing_if` leaves one out, the fields after
//! it carry their number, so those attributes work as they do in JSON.
//!
//! - Whole numbers have seven bits in a byte, the low ones first; signed ones put their sign in
//!   the lowest bit. Real numbers are little-endian.
//! - A text, a list or a map starts with its length, an enum with the number of its variant. An
//!   item of a list takes a byte or more, so that a false length is refused before any is read.
//! - A struct starts with 0 when it has all its fields. Otherwise that byte is one more than the
//!   number of the first field left out, and after the fields before it comes the count of the
//!   others.

use serde::de::{self, DeserializeOwned, DeserializeSeed, IntoDeserializer, Visitor};
use serde::{Serialize, ser};
use std::fmt::{self, Display};

/// How deep values may lie in one another.
const MAX_DEPTH: u32 = 128;

/// Why a value has no packed form, or bytes are not one.
#[derive(Debug)]
pub struct PackedError(String);

impl Display for PackedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PackedError {}

impl ser::Error for PackedError {
    fn custom<T: Display>(message: T) -> Self {
        Self(message.to_string())
    }
}

impl de::Error for PackedError {
    fn custom<T: Display>(message: T) -> Self {
        Self(message.to_string())
    }
}

type Result<T> = std::result::Result<T, PackedError>;

fn fault<T>(message: &str) -> Result<T> {
    Err(PackedError(message.into()))
}

pub fn to_bytes<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>> {
    let mut writer = Writer(Vec::new());
    value.serialize(&mut writer)?;
    Ok(writer.0)
}

pub fn from_bytes<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    decode(bytes, None).map(|(value, _)| value)
}

/// Also return the original packed bytes of each occurrence of a named
/// struct, in completion order. A loader can fingerprint individual programs
/// without encoding them again or relying on their position in the image.
pub fn from_bytes_with_structs<'a, T: DeserializeOwned>(
    bytes: &'a [u8],
    name: &'static str,
) -> Result<(T, Vec<&'a [u8]>)> {
    decode(bytes, Some(name))
}

fn decode<'a, T: DeserializeOwned>(
    bytes: &'a [u8],
    capture: Option<&'static str>,
) -> Result<(T, Vec<&'a [u8]>)> {
    let mut reader = Reader {
        rest: bytes,
        depth: 0,
        capture,
        matched: Vec::new(),
    };
    let value = T::deserialize(&mut reader)?;
    if reader.rest.is_empty() {
        Ok((value, reader.matched))
    } else {
        fault("more bytes than the value has")
    }
}

struct Writer(Vec<u8>);

impl Writer {
    fn number(&mut self, mut number: u64) {
        while number > 0x7f {
            self.0.push(number as u8 | 0x80);
            number >>= 7;
        }
        self.0.push(number as u8);
    }

    fn length(&mut self, length: Option<usize>) -> Result<()> {
        match length {
            Some(length) => {
                self.number(length as u64);
                Ok(())
            }
            None => fault("a list of unknown length"),
        }
    }

    fn fields(&mut self) -> Fields<'_> {
        let start = self.0.len();
        self.0.push(0);
        Fields {
            writer: self,
            start,
            next: 0,
            numbered: None,
        }
    }
}

/// A struct on its way out.
struct Fields<'a> {
    writer: &'a mut Writer,
    start: usize,
    /// The number of the next field.
    next: u8,
    /// Where the count of the numbered fields stands, once a field was left out.
    numbered: Option<usize>,
}

impl Fields<'_> {
    fn count(&mut self) -> Result<u8> {
        let field = self.next;
        self.next = match field.checked_add(1) {
            Some(next) => next,
            None => return fault("a struct with more than 255 fields"),
        };
        Ok(field)
    }

    fn write<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        let field = self.count()?;
        if let Some(count) = self.numbered {
            self.writer.0[count] += 1;
            self.writer.0.push(field);
        }
        value.serialize(&mut *self.writer)
    }

    fn leave_out(&mut self) -> Result<()> {
        let field = self.count()?;
        if self.numbered.is_none() {
            self.writer.0[self.start] = field + 1;
            self.numbered = Some(self.writer.0.len());
            self.writer.0.push(0);
        }
        Ok(())
    }
}

macro_rules! write_numbers {
    ($($name:ident $type:ty),*) => {
        $(fn $name(self, value: $type) -> Result<()> {
            self.number(value.into());
            Ok(())
        })*
    };
}

macro_rules! write_signed {
    ($($name:ident $type:ty),*) => {
        $(fn $name(self, value: $type) -> Result<()> {
            self.serialize_i64(value.into())
        })*
    };
}

impl<'a> ser::Serializer for &'a mut Writer {
    type Ok = ();
    type Error = PackedError;
    type SerializeSeq = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeMap = Self;
    type SerializeStruct = Fields<'a>;
    type SerializeStructVariant = Fields<'a>;

    write_numbers!(serialize_bool bool, serialize_u8 u8, serialize_u16 u16, serialize_u32 u32, serialize_u64 u64, serialize_char char);
    write_signed!(serialize_i8 i8, serialize_i16 i16, serialize_i32 i32);

    fn serialize_i64(self, value: i64) -> Result<()> {
        self.number(((value << 1) ^ (value >> 63)) as u64);
        Ok(())
    }

    fn serialize_f32(self, value: f32) -> Result<()> {
        self.0.extend(value.to_le_bytes());
        Ok(())
    }

    fn serialize_f64(self, value: f64) -> Result<()> {
        self.0.extend(value.to_le_bytes());
        Ok(())
    }

    fn serialize_str(self, value: &str) -> Result<()> {
        self.serialize_bytes(value.as_bytes())
    }

    fn serialize_bytes(self, value: &[u8]) -> Result<()> {
        self.number(value.len() as u64);
        self.0.extend(value);
        Ok(())
    }

    fn serialize_none(self) -> Result<()> {
        self.serialize_bool(false)
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<()> {
        self.0.push(1);
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<()> {
        Ok(())
    }

    fn serialize_unit_struct(self, _: &'static str) -> Result<()> {
        Ok(())
    }

    fn serialize_unit_variant(self, _: &'static str, variant: u32, _: &'static str) -> Result<()> {
        self.serialize_u32(variant)
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<()> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        variant: u32,
        _: &'static str,
        value: &T,
    ) -> Result<()> {
        self.number(variant.into());
        value.serialize(self)
    }

    fn serialize_seq(self, length: Option<usize>) -> Result<Self> {
        self.length(length)?;
        Ok(self)
    }

    fn serialize_tuple(self, _: usize) -> Result<Self> {
        Ok(self)
    }

    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self> {
        Ok(self)
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        variant: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self> {
        self.number(variant.into());
        Ok(self)
    }

    fn serialize_map(self, length: Option<usize>) -> Result<Self> {
        self.length(length)?;
        Ok(self)
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Fields<'a>> {
        Ok(self.fields())
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        variant: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Fields<'a>> {
        self.number(variant.into());
        Ok(self.fields())
    }

    fn is_human_readable(&self) -> bool {
        false
    }
}

macro_rules! write_items {
    ($($trait:ident $method:ident),*) => {
        $(impl ser::$trait for &mut Writer {
            type Ok = ();
            type Error = PackedError;

            fn $method<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
                value.serialize(&mut **self)
            }

            fn end(self) -> Result<()> {
                Ok(())
            }
        })*
    };
}

write_items!(SerializeSeq serialize_element, SerializeTuple serialize_element,
    SerializeTupleStruct serialize_field, SerializeTupleVariant serialize_field);

impl ser::SerializeMap for &mut Writer {
    type Ok = ();
    type Error = PackedError;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<()> {
        key.serialize(&mut **self)
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        value.serialize(&mut **self)
    }

    fn end(self) -> Result<()> {
        Ok(())
    }
}

macro_rules! write_fields {
    ($($trait:ident),*) => {
        $(impl ser::$trait for Fields<'_> {
            type Ok = ();
            type Error = PackedError;

            fn serialize_field<T: Serialize + ?Sized>(&mut self, _: &'static str, value: &T) -> Result<()> {
                self.write(value)
            }

            fn skip_field(&mut self, _: &'static str) -> Result<()> {
                self.leave_out()
            }

            fn end(self) -> Result<()> {
                Ok(())
            }
        })*
    };
}

write_fields!(SerializeStruct, SerializeStructVariant);

struct Reader<'de> {
    capture: Option<&'static str>,
    matched: Vec<&'de [u8]>,
    rest: &'de [u8],
    depth: u32,
}

impl<'de> Reader<'de> {
    fn byte(&mut self) -> Result<u8> {
        let Some((&byte, rest)) = self.rest.split_first() else {
            return fault("the bytes end too soon");
        };
        self.rest = rest;
        Ok(byte)
    }

    fn take(&mut self, length: usize) -> Result<&'de [u8]> {
        let Some((taken, rest)) = self.rest.split_at_checked(length) else {
            return fault("the bytes end too soon");
        };
        self.rest = rest;
        Ok(taken)
    }

    fn number(&mut self) -> Result<u64> {
        let first = self.byte()?;
        if first < 0x80 {
            return Ok(first.into());
        }
        let mut number = u64::from(first & 0x7f);
        for shift in (7..64).step_by(7) {
            let byte = self.byte()?;
            if shift == 63 && byte > 1 {
                break;
            }
            number |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Ok(number);
            }
        }
        fault("a number that is too long")
    }

    fn signed(&mut self) -> Result<i64> {
        let number = self.number()?;
        Ok((number >> 1) as i64 ^ -((number & 1) as i64))
    }

    /// The length of a text, a list or a map.
    fn length(&mut self) -> Result<usize> {
        match usize::try_from(self.number()?) {
            Ok(length) if length <= self.rest.len() => Ok(length),
            _ => fault("a length beyond the last byte"),
        }
    }

    fn text(&mut self) -> Result<&'de str> {
        let length = self.length()?;
        match std::str::from_utf8(self.take(length)?) {
            Ok(text) => Ok(text),
            Err(_) => fault("a text that is not UTF-8"),
        }
    }

    fn within<T>(&mut self, read: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.depth == MAX_DEPTH {
            return fault("values lie too deep in one another");
        }
        self.depth += 1;
        let value = read(self);
        self.depth -= 1;
        value
    }

    fn items<V: Visitor<'de>>(&mut self, count: usize, visitor: V) -> Result<V::Value> {
        self.within(|reader| {
            let mut items = Items {
                reader,
                left: count,
            };
            let value = visitor.visit_seq(&mut items)?;
            if items.left == 0 {
                Ok(value)
            } else {
                fault("a list with more items than its type")
            }
        })
    }

    fn fields<V: Visitor<'de>>(
        &mut self,
        names: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        match self.byte()? {
            0 => self.items(names.len(), visitor),
            left_out => self.within(|reader| {
                visitor.visit_map(SomeFields {
                    reader,
                    next: 0,
                    in_order: left_out - 1,
                    numbered: None,
                })
            }),
        }
    }
}

macro_rules! read_numbers {
    ($($name:ident $visit:ident $type:ty = $read:ident),*) => {
        $(fn $name<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
            match <$type>::try_from(self.$read()?) {
                Ok(number) => visitor.$visit(number),
                Err(_) => fault("a number that is too great for its type"),
            }
        })*
    };
}

impl<'de> de::Deserializer<'de> for &mut Reader<'de> {
    type Error = PackedError;

    read_numbers!(deserialize_u8 visit_u8 u8 = number, deserialize_u16 visit_u16 u16 = number,
        deserialize_u32 visit_u32 u32 = number, deserialize_u64 visit_u64 u64 = number,
        deserialize_i8 visit_i8 i8 = signed, deserialize_i16 visit_i16 i16 = signed,
        deserialize_i32 visit_i32 i32 = signed, deserialize_i64 visit_i64 i64 = signed);

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value> {
        fault("the packed form doesn't say what a value is")
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value> {
        fault("a field that the struct doesn't have")
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visitor.visit_u64(self.number()?)
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self.byte()? {
            0 => visitor.visit_bool(false),
            1 => visitor.visit_bool(true),
            _ => fault("neither true nor false"),
        }
    }

    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        let number = u32::try_from(self.number()?).ok();
        match number.and_then(char::from_u32) {
            Some(letter) => visitor.visit_char(letter),
            None => fault("not a character"),
        }
    }

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        let bytes = self.take(4)?.try_into().expect("four bytes");
        visitor.visit_f32(f32::from_le_bytes(bytes))
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        let bytes = self.take(8)?.try_into().expect("eight bytes");
        visitor.visit_f64(f64::from_le_bytes(bytes))
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visitor.visit_borrowed_str(self.text()?)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.deserialize_str(visitor)
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        let length = self.length()?;
        visitor.visit_borrowed_bytes(self.take(length)?)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.deserialize_bytes(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self.byte()? {
            0 => visitor.visit_none(),
            1 => self.within(|reader| visitor.visit_some(reader)),
            _ => fault("neither a value nor none"),
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visitor.visit_unit()
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value> {
        visitor.visit_unit()
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value> {
        self.within(|reader| visitor.visit_newtype_struct(reader))
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        let count = self.length()?;
        self.items(count, visitor)
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, count: usize, visitor: V) -> Result<V::Value> {
        self.items(count, visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        count: usize,
        visitor: V,
    ) -> Result<V::Value> {
        self.items(count, visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        let left = self.length()?;
        self.within(|reader| visitor.visit_map(Items { reader, left }))
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        let start = self.rest;
        let value = self.fields(fields, visitor)?;
        if self.capture == Some(name) {
            self.matched.push(&start[..start.len() - self.rest.len()]);
        }
        Ok(value)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        self.within(|reader| visitor.visit_enum(reader))
    }

    fn is_human_readable(&self) -> bool {
        false
    }
}

struct Items<'a, 'de> {
    reader: &'a mut Reader<'de>,
    left: usize,
}

impl<'de> de::SeqAccess<'de> for &mut Items<'_, 'de> {
    type Error = PackedError;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        seed.deserialize(&mut *self.reader).map(Some)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.left)
    }
}

impl<'de> de::MapAccess<'de> for Items<'_, 'de> {
    type Error = PackedError;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        seed.deserialize(&mut *self.reader).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value> {
        seed.deserialize(&mut *self.reader)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.left)
    }
}

/// The fields of a struct that lacks one or more.
struct SomeFields<'a, 'de> {
    reader: &'a mut Reader<'de>,
    next: u8,
    /// How many come first, without a number.
    in_order: u8,
    /// How many of the others are left, once the first of them was asked for.
    numbered: Option<u8>,
}

impl<'de> de::MapAccess<'de> for SomeFields<'_, 'de> {
    type Error = PackedError;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>> {
        let field = if self.next < self.in_order {
            self.next += 1;
            self.next - 1
        } else {
            let left = match self.numbered {
                Some(left) => left,
                None => self.reader.byte()?,
            };
            if left == 0 {
                return Ok(None);
            }
            self.numbered = Some(left - 1);
            self.reader.byte()?
        };
        seed.deserialize(u64::from(field).into_deserializer())
            .map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value> {
        seed.deserialize(&mut *self.reader)
    }
}

impl<'de> de::EnumAccess<'de> for &mut Reader<'de> {
    type Error = PackedError;
    type Variant = Self;

    fn variant_seed<V: DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Self)> {
        let variant = seed.deserialize(&mut *self)?;
        Ok((variant, self))
    }
}

impl<'de> de::VariantAccess<'de> for &mut Reader<'de> {
    type Error = PackedError;

    fn unit_variant(self) -> Result<()> {
        Ok(())
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value> {
        seed.deserialize(self)
    }

    fn tuple_variant<V: Visitor<'de>>(self, count: usize, visitor: V) -> Result<V::Value> {
        self.items(count, visitor)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        self.fields(fields, visitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use std::collections::BTreeMap;

    #[derive(Debug, PartialEq, Clone, Serialize, Deserialize)]
    enum Shape {
        Empty,
        Named(String),
        Pair(i32, char),
        Sized {
            width: f64,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            height: Option<f32>,
            filled: bool,
        },
    }

    #[derive(Debug, PartialEq, Clone, Default, Serialize, Deserialize)]
    struct Drawing {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        shapes: Vec<Shape>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        notes: Vec<Drawing>,
        numbers: (i64, u64, i8),
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        done: bool,
        names: BTreeMap<String, Option<u16>>,
    }

    fn drawings() -> Vec<Drawing> {
        let shapes = vec![
            Shape::Empty,
            Shape::Named("Größe".into()),
            Shape::Pair(-70_000, '€'),
            Shape::Sized {
                width: -0.0,
                height: None,
                filled: true,
            },
            Shape::Sized {
                width: f64::MAX,
                height: Some(1.5),
                filled: false,
            },
        ];
        let names = BTreeMap::from([("a".into(), None), ("b".into(), Some(u16::MAX))]);
        let numbers = (i64::MIN, u64::MAX, -1);
        let mut all = Vec::new();
        for left_out in 0..8 {
            all.push(Drawing {
                title: (left_out & 1 == 0).then(|| "T".into()),
                shapes: shapes.clone(),
                notes: if left_out & 2 == 0 {
                    vec![Drawing::default()]
                } else {
                    vec![]
                },
                numbers,
                done: left_out & 4 == 0,
                names: names.clone(),
            });
        }
        all
    }

    #[test]
    fn a_value_comes_back_whichever_fields_it_leaves_out() {
        for drawing in drawings() {
            let bytes = to_bytes(&drawing).unwrap();
            assert_eq!(from_bytes::<Drawing>(&bytes).unwrap(), drawing);
        }
    }

    #[test]
    fn bytes_cut_short_or_changed_are_refused_or_read_as_another_value() {
        let bytes = to_bytes(&drawings()).unwrap();
        for end in 0..bytes.len() {
            assert!(from_bytes::<Vec<Drawing>>(&bytes[..end]).is_err(), "{end}");
        }
        for at in 0..bytes.len() {
            for value in [0, 1, 0x7f, 0x80, 0xff] {
                let mut changed = bytes.clone();
                changed[at] = value;
                let _ = from_bytes::<Vec<Drawing>>(&changed);
            }
        }
        let mut longer = bytes;
        longer.push(0);
        assert!(from_bytes::<Vec<Drawing>>(&longer).is_err());
    }

    #[test]
    fn numbers_and_lengths_that_no_writer_gives_are_refused() {
        let greatest = to_bytes(&u64::MAX).unwrap();
        assert_eq!(from_bytes::<u64>(&greatest).unwrap(), u64::MAX);
        for last in [2, 0x7f, 0x81] {
            let mut greater = greatest.clone();
            greater[9] = last;
            assert!(from_bytes::<u64>(&greater).is_err(), "{last}");
        }
        assert!(from_bytes::<Vec<()>>(&greatest).is_err());
        assert!(from_bytes::<BTreeMap<u8, u8>>(&[2, 1]).is_err());
    }

    #[test]
    fn values_too_deep_in_one_another_are_refused() {
        let mut drawing = Drawing::default();
        for _ in 0..100 {
            drawing = Drawing {
                notes: vec![drawing],
                ..Drawing::default()
            };
        }
        let bytes = to_bytes(&drawing).unwrap();
        assert!(from_bytes::<Drawing>(&bytes).is_err());
        assert!(from_bytes::<Vec<u8>>(&[0xff, 0xff, 0xff, 0xff, 0x7f]).is_err());
    }
}
