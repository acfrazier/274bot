//! Typed conversion between V8 values and Rust data.
//!
//! This is local marshalling inside the isolate, never a host transport: the
//! FlatBuffer stays the only isolate/host wire, and no JSON text is produced
//! or parsed here. A Rust type names the shape it reads ([`from_v8`]) or
//! builds ([`to_v8`]); the V8 object graph is walked directly.
//!
//! # Reading ([`from_v8`])
//!
//! - A self-describing read (`serde_json::Value`, an untagged enum) follows
//!   the JS value: a boolean, a number (an unsigned 32-bit integer, a signed
//!   32-bit integer, otherwise a double), a string, an array, a typed-array
//!   or `ArrayBuffer` as bytes, any other object as a map of its own
//!   enumerable string-keyed properties, and `null`/`undefined` as unit. A
//!   BigInt or a Symbol is refused.
//! - A property whose value is `undefined` is absent: a struct field or map
//!   entry with it is skipped, so `Option` fields and `#[serde(default)]`
//!   read as they do from a missing key.
//! - Property reads are ordinary `[[Get]]`s (getters run). A read that throws
//!   or is terminated is an error of the conversion; the caller's `TryCatch`
//!   still holds the thrown value.
//!
//! # Building ([`to_v8`])
//!
//! - Structs and maps become objects with a `null` prototype, sequences and
//!   tuples become arrays, `None` and unit become `null`.
//! - A 64-bit integer inside the safe-integer range is a number, otherwise a
//!   BigInt.
//! - Enums use serde's external tagging: a unit variant is its name, any
//!   other variant is `{ Variant: payload }`.

use serde::de::{self, DeserializeOwned, DeserializeSeed, IntoDeserializer, Visitor};
use serde::ser::{self, Serialize};
use std::fmt;

/// Why a conversion failed.
#[derive(Debug)]
pub(crate) struct Error(String);

impl Error {
    fn expected(what: &str, got: v8::Local<v8::Value>) -> Self {
        Self(format!("expected {what}, got {}", kind(got)))
    }

    /// A V8 operation returned no value: it threw or was terminated.
    fn interrupted(what: &str) -> Self {
        Self(format!("{what} threw"))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl de::Error for Error {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self(message.to_string())
    }
}

impl ser::Error for Error {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self(message.to_string())
    }
}

/// The JS kind of `value`, for an error message.
fn kind(value: v8::Local<v8::Value>) -> &'static str {
    if value.is_undefined() {
        "undefined"
    } else if value.is_null() {
        "null"
    } else if value.is_boolean() {
        "a boolean"
    } else if value.is_number() {
        "a number"
    } else if value.is_string() {
        "a string"
    } else if value.is_big_int() {
        "a bigint"
    } else if value.is_symbol() {
        "a symbol"
    } else if value.is_array() {
        "an array"
    } else if value.is_function() {
        "a function"
    } else {
        "an object"
    }
}

/// Read `value` as `T`.
pub(crate) fn from_v8<'s, T: DeserializeOwned>(
    scope: &v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Result<T, Error> {
    T::deserialize(Reader { scope, value })
}

/// Build the V8 value of `value`.
pub(crate) fn to_v8<'s, T: Serialize + ?Sized>(
    scope: &v8::PinScope<'s, '_>,
    value: &T,
) -> Result<v8::Local<'s, v8::Value>, Error> {
    value.serialize(Writer { scope })
}

/// `2^53 - 1`: the largest integer a JS number holds exactly.
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

struct Reader<'a, 's, 'i> {
    scope: &'a v8::PinScope<'s, 'i>,
    value: v8::Local<'s, v8::Value>,
}

impl<'a, 's, 'i> Reader<'a, 's, 'i> {
    fn at(&self, value: v8::Local<'s, v8::Value>) -> Self {
        Self {
            scope: self.scope,
            value,
        }
    }

    fn object(&self) -> Result<v8::Local<'s, v8::Object>, Error> {
        v8::Local::<v8::Object>::try_from(self.value)
            .map_err(|_| Error::expected("an object", self.value))
    }

    fn integer(&self) -> Result<IntegerSource<'s>, Error> {
        if let Ok(number) = v8::Local::<v8::Number>::try_from(self.value) {
            Ok(IntegerSource::Number(number.value()))
        } else if let Ok(bigint) = v8::Local::<v8::BigInt>::try_from(self.value) {
            Ok(IntegerSource::BigInt(bigint))
        } else {
            Err(Error::expected("an integer", self.value))
        }
    }

    fn string(&self) -> Result<String, Error> {
        if !(self.value.is_string() || self.value.is_string_object()) {
            return Err(Error::expected("a string", self.value));
        }
        let text = self
            .value
            .to_string(self.scope)
            .ok_or_else(|| Error::interrupted("string conversion"))?;
        Ok(text.to_rust_string_lossy(self.scope))
    }

    fn bytes(&self) -> Result<Vec<u8>, Error> {
        if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(self.value) {
            let mut bytes = vec![0; view.byte_length()];
            let copied = view.copy_contents(&mut bytes);
            bytes.truncate(copied);
            return Ok(bytes);
        }
        let Ok(buffer) = v8::Local::<v8::ArrayBuffer>::try_from(self.value) else {
            return Err(Error::expected("a buffer", self.value));
        };
        let view = v8::Uint8Array::new(self.scope, buffer, 0, buffer.byte_length())
            .ok_or_else(|| Error::interrupted("buffer view"))?;
        let mut bytes = vec![0; view.byte_length()];
        let copied = view.copy_contents(&mut bytes);
        bytes.truncate(copied);
        Ok(bytes)
    }

    /// The object's own enumerable string-keyed property names, as strings.
    fn own_keys(
        &self,
        object: v8::Local<'s, v8::Object>,
    ) -> Result<v8::Local<'s, v8::Array>, Error> {
        object
            .get_own_property_names(
                self.scope,
                v8::GetPropertyNamesArgsBuilder::new()
                    .key_conversion(v8::KeyConversionMode::ConvertToString)
                    .build(),
            )
            .ok_or_else(|| Error::interrupted("property enumeration"))
    }
}

enum IntegerSource<'s> {
    Number(f64),
    BigInt(v8::Local<'s, v8::BigInt>),
}

macro_rules! read_signed {
    ($($method:ident => $visit:ident as $ty:ty;)*) => {$(
        fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            visitor.$visit(match self.integer()? {
                IntegerSource::Number(number) => number as $ty,
                IntegerSource::BigInt(bigint) => bigint.i64_value().0 as $ty,
            })
        }
    )*};
}

macro_rules! read_unsigned {
    ($($method:ident => $visit:ident as $ty:ty;)*) => {$(
        fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            visitor.$visit(match self.integer()? {
                IntegerSource::Number(number) => number as $ty,
                IntegerSource::BigInt(bigint) => bigint.u64_value().0 as $ty,
            })
        }
    )*};
}

/// A BigInt as the nearest double (infinite past 1024 bits).
fn bigint_to_f64(bigint: v8::Local<v8::BigInt>) -> f64 {
    let mut words = [0u64; 16];
    if bigint.word_count() > words.len() {
        let (negative, _) = bigint.to_words_array(&mut words);
        return if negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let (negative, words) = bigint.to_words_array(&mut words);
    let magnitude: f64 = words
        .iter()
        .enumerate()
        .map(|(index, word)| (*word as f64) * 2.0f64.powi(64 * index as i32))
        .sum();
    if negative {
        -magnitude
    } else {
        magnitude
    }
}

impl<'de> de::Deserializer<'de> for Reader<'_, '_, '_> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let value = self.value;
        if value.is_boolean() {
            self.deserialize_bool(visitor)
        } else if value.is_number() {
            if value.is_uint32() {
                self.deserialize_u32(visitor)
            } else if value.is_int32() {
                self.deserialize_i32(visitor)
            } else {
                self.deserialize_f64(visitor)
            }
        } else if value.is_string() {
            self.deserialize_string(visitor)
        } else if value.is_array() {
            self.deserialize_seq(visitor)
        } else if value.is_array_buffer() || value.is_array_buffer_view() {
            self.deserialize_byte_buf(visitor)
        } else if value.is_big_int() || value.is_symbol() {
            Err(Error(format!("unsupported value: {}", kind(value))))
        } else if value.is_object() {
            self.deserialize_map(visitor)
        } else {
            visitor.visit_unit()
        }
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_bool(self.value.is_true())
    }

    read_signed! {
        deserialize_i8 => visit_i8 as i8;
        deserialize_i16 => visit_i16 as i16;
        deserialize_i32 => visit_i32 as i32;
        deserialize_i64 => visit_i64 as i64;
    }

    read_unsigned! {
        deserialize_u8 => visit_u8 as u8;
        deserialize_u16 => visit_u16 as u16;
        deserialize_u32 => visit_u32 as u32;
        deserialize_u64 => visit_u64 as u64;
    }

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_f64(visitor)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        if let Ok(number) = v8::Local::<v8::Number>::try_from(self.value) {
            visitor.visit_f64(number.value())
        } else if let Ok(bigint) = v8::Local::<v8::BigInt>::try_from(self.value) {
            visitor.visit_f64(bigint_to_f64(bigint))
        } else {
            Err(Error::expected("a number", self.value))
        }
    }

    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_string(visitor)
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_string(visitor)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_string(self.string()?)
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_byte_buf(visitor)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_byte_buf(self.bytes()?)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        if self.value.is_null_or_undefined() {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_unit()
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_unit()
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let array = v8::Local::<v8::Array>::try_from(self.value)
            .map_err(|_| Error::expected("an array", self.value))?;
        visitor.visit_seq(Elements {
            reader: self.at(self.value),
            object: array.into(),
            range: 0..array.length(),
        })
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value, Error> {
        let object = self.object()?;
        if let Ok(array) = v8::Local::<v8::Array>::try_from(self.value) {
            let found = array.length() as usize;
            if found != len {
                return Err(Error(format!(
                    "expected an array of {len} elements, got {found}"
                )));
            }
        }
        let len = u32::try_from(len).map_err(|_| Error("tuple is too long".into()))?;
        visitor.visit_seq(Elements {
            reader: self.at(self.value),
            object,
            range: 0..len,
        })
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.deserialize_tuple(len, visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let object = self.object()?;
        if let Ok(map) = v8::Local::<v8::Map>::try_from(self.value) {
            let pairs = map.as_array(self.scope);
            return visitor.visit_map(Pairs {
                reader: self.at(self.value),
                pairs,
                range: 0..pairs.length(),
            });
        }
        let keys = self.own_keys(object)?;
        visitor.visit_map(Properties {
            reader: self.at(self.value),
            object,
            keys,
            range: 0..keys.length(),
            pending: None,
        })
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        if fields.is_empty() {
            return self.deserialize_map(visitor);
        }
        let object = self.object()?;
        visitor.visit_map(Fields {
            reader: self.at(self.value),
            object,
            fields: fields.iter(),
            pending: None,
        })
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        if self.value.is_string() || self.value.is_string_object() {
            let payload = v8::undefined(self.scope).into();
            return visitor.visit_enum(Variant {
                tag: self.at(self.value),
                payload: self.at(payload),
            });
        }
        let Ok(object) = v8::Local::<v8::Object>::try_from(self.value) else {
            return Err(Error::expected("an enum", self.value));
        };
        let keys = self.own_keys(object)?;
        if keys.length() != 1 {
            return Err(Error(format!(
                "expected an enum object with one key, got {}",
                keys.length()
            )));
        }
        let tag = keys
            .get_index(self.scope, 0)
            .ok_or_else(|| Error::interrupted("enum tag read"))?;
        let payload = object
            .get(self.scope, tag)
            .ok_or_else(|| Error::interrupted("enum payload read"))?;
        visitor.visit_enum(Variant {
            tag: self.at(tag),
            payload: self.at(payload),
        })
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_string(visitor)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_unit()
    }
}

/// Indexed reads `object[range]`.
struct Elements<'a, 's, 'i> {
    reader: Reader<'a, 's, 'i>,
    object: v8::Local<'s, v8::Object>,
    range: std::ops::Range<u32>,
}

impl<'de> de::SeqAccess<'de> for Elements<'_, '_, '_> {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Error> {
        let Some(index) = self.range.next() else {
            return Ok(None);
        };
        let value = self
            .object
            .get_index(self.reader.scope, index)
            .ok_or_else(|| Error::interrupted("element read"))?;
        seed.deserialize(self.reader.at(value)).map(Some)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.range.len())
    }
}

/// An object's own enumerable properties, `undefined` values skipped.
struct Properties<'a, 's, 'i> {
    reader: Reader<'a, 's, 'i>,
    object: v8::Local<'s, v8::Object>,
    keys: v8::Local<'s, v8::Array>,
    range: std::ops::Range<u32>,
    pending: Option<v8::Local<'s, v8::Value>>,
}

impl<'de> de::MapAccess<'de> for Properties<'_, '_, '_> {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Error> {
        for index in self.range.by_ref() {
            let scope = self.reader.scope;
            let key = self
                .keys
                .get_index(scope, index)
                .ok_or_else(|| Error::interrupted("property name read"))?;
            let value = self
                .object
                .get(scope, key)
                .ok_or_else(|| Error::interrupted("property read"))?;
            if value.is_undefined() {
                continue;
            }
            self.pending = Some(value);
            return seed.deserialize(self.reader.at(key)).map(Some);
        }
        Ok(None)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Error> {
        let value = self
            .pending
            .take()
            .ok_or_else(|| Error("map value read before its key".into()))?;
        seed.deserialize(self.reader.at(value))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.range.len())
    }
}

/// A `Map`'s entries as its flat `[key, value, ...]` array.
struct Pairs<'a, 's, 'i> {
    reader: Reader<'a, 's, 'i>,
    pairs: v8::Local<'s, v8::Array>,
    range: std::ops::Range<u32>,
}

impl Pairs<'_, '_, '_> {
    fn next<'de, T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>, Error> {
        let Some(index) = self.range.next() else {
            return Ok(None);
        };
        let value = self
            .pairs
            .get_index(self.reader.scope, index)
            .ok_or_else(|| Error::interrupted("map entry read"))?;
        seed.deserialize(self.reader.at(value)).map(Some)
    }
}

impl<'de> de::MapAccess<'de> for Pairs<'_, '_, '_> {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Error> {
        self.next(seed)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Error> {
        self.next(seed)?
            .ok_or_else(|| Error("map value read before its key".into()))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.range.len() / 2)
    }
}

/// A struct's declared fields, read by name; `undefined` is absent.
struct Fields<'a, 's, 'i> {
    reader: Reader<'a, 's, 'i>,
    object: v8::Local<'s, v8::Object>,
    fields: std::slice::Iter<'static, &'static str>,
    pending: Option<v8::Local<'s, v8::Value>>,
}

impl<'de> de::MapAccess<'de> for Fields<'_, '_, '_> {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Error> {
        for field in self.fields.by_ref() {
            let scope = self.reader.scope;
            let key = field_key(scope, field)?;
            let value = self
                .object
                .get(scope, key.into())
                .ok_or_else(|| Error::interrupted("field read"))?;
            if value.is_undefined() {
                continue;
            }
            self.pending = Some(value);
            return seed.deserialize((*field).into_deserializer()).map(Some);
        }
        Ok(None)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Error> {
        let value = self
            .pending
            .take()
            .ok_or_else(|| Error("field value read before its key".into()))?;
        seed.deserialize(self.reader.at(value))
    }
}

/// An internalized V8 string for a struct field or variant name: V8 keeps one
/// copy however often the name is used.
fn field_key<'s>(
    scope: &v8::PinScope<'s, '_>,
    name: &str,
) -> Result<v8::Local<'s, v8::String>, Error> {
    v8::String::new_from_utf8(scope, name.as_bytes(), v8::NewStringType::Internalized)
        .ok_or_else(|| Error("field name exceeds the V8 string limit".into()))
}

struct Variant<'a, 's, 'i> {
    tag: Reader<'a, 's, 'i>,
    payload: Reader<'a, 's, 'i>,
}

impl<'de> de::EnumAccess<'de> for Variant<'_, '_, '_> {
    type Error = Error;
    type Variant = Self;

    fn variant_seed<V: DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Self), Error> {
        let tag = seed.deserialize(self.tag.at(self.tag.value))?;
        Ok((tag, self))
    }
}

impl<'de> de::VariantAccess<'de> for Variant<'_, '_, '_> {
    type Error = Error;

    fn unit_variant(self) -> Result<(), Error> {
        Ok(())
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, Error> {
        seed.deserialize(self.payload)
    }

    fn tuple_variant<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value, Error> {
        de::Deserializer::deserialize_tuple(self.payload, len, visitor)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        de::Deserializer::deserialize_struct(self.payload, "", fields, visitor)
    }
}

#[derive(Clone, Copy)]
struct Writer<'a, 's, 'i> {
    scope: &'a v8::PinScope<'s, 'i>,
}

impl<'s> Writer<'_, 's, '_> {
    fn string(self, text: &str) -> Result<v8::Local<'s, v8::Value>, Error> {
        v8::String::new(self.scope, text)
            .map(Into::into)
            .ok_or_else(|| Error("string exceeds the V8 string limit".into()))
    }

    /// `{ [variant]: payload }`.
    fn tagged(
        self,
        variant: &'static str,
        payload: v8::Local<'s, v8::Value>,
    ) -> Result<v8::Local<'s, v8::Value>, Error> {
        let key = field_key(self.scope, variant)?;
        let prototype = v8::null(self.scope).into();
        Ok(v8::Object::with_prototype_and_properties(
            self.scope,
            prototype,
            &[key.into()],
            &[payload],
        )
        .into())
    }
}

impl<'a, 's, 'i> ser::Serializer for Writer<'a, 's, 'i> {
    type Ok = v8::Local<'s, v8::Value>;
    type Error = Error;
    type SerializeSeq = ArrayWriter<'a, 's, 'i>;
    type SerializeTuple = ArrayWriter<'a, 's, 'i>;
    type SerializeTupleStruct = ArrayWriter<'a, 's, 'i>;
    type SerializeTupleVariant = ArrayWriter<'a, 's, 'i>;
    type SerializeMap = ObjectWriter<'a, 's, 'i>;
    type SerializeStruct = ObjectWriter<'a, 's, 'i>;
    type SerializeStructVariant = ObjectWriter<'a, 's, 'i>;

    fn serialize_bool(self, value: bool) -> Result<Self::Ok, Error> {
        Ok(v8::Boolean::new(self.scope, value).into())
    }

    fn serialize_i8(self, value: i8) -> Result<Self::Ok, Error> {
        self.serialize_i32(value.into())
    }

    fn serialize_i16(self, value: i16) -> Result<Self::Ok, Error> {
        self.serialize_i32(value.into())
    }

    fn serialize_i32(self, value: i32) -> Result<Self::Ok, Error> {
        Ok(v8::Integer::new(self.scope, value).into())
    }

    fn serialize_i64(self, value: i64) -> Result<Self::Ok, Error> {
        Ok(if (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&value) {
            v8::Number::new(self.scope, value as f64).into()
        } else {
            v8::BigInt::new_from_i64(self.scope, value).into()
        })
    }

    fn serialize_u8(self, value: u8) -> Result<Self::Ok, Error> {
        self.serialize_u32(value.into())
    }

    fn serialize_u16(self, value: u16) -> Result<Self::Ok, Error> {
        self.serialize_u32(value.into())
    }

    fn serialize_u32(self, value: u32) -> Result<Self::Ok, Error> {
        Ok(v8::Integer::new_from_unsigned(self.scope, value).into())
    }

    fn serialize_u64(self, value: u64) -> Result<Self::Ok, Error> {
        Ok(if value <= MAX_SAFE_INTEGER as u64 {
            v8::Number::new(self.scope, value as f64).into()
        } else {
            v8::BigInt::new_from_u64(self.scope, value).into()
        })
    }

    fn serialize_f32(self, value: f32) -> Result<Self::Ok, Error> {
        self.serialize_f64(value.into())
    }

    fn serialize_f64(self, value: f64) -> Result<Self::Ok, Error> {
        Ok(v8::Number::new(self.scope, value).into())
    }

    fn serialize_char(self, value: char) -> Result<Self::Ok, Error> {
        self.string(value.encode_utf8(&mut [0; 4]))
    }

    fn serialize_str(self, value: &str) -> Result<Self::Ok, Error> {
        self.string(value)
    }

    fn serialize_bytes(self, value: &[u8]) -> Result<Self::Ok, Error> {
        let store = v8::ArrayBuffer::new_backing_store_from_vec(value.to_vec()).make_shared();
        let buffer = v8::ArrayBuffer::with_backing_store(self.scope, &store);
        v8::Uint8Array::new(self.scope, buffer, 0, value.len())
            .map(Into::into)
            .ok_or_else(|| Error::interrupted("byte array construction"))
    }

    fn serialize_none(self) -> Result<Self::Ok, Error> {
        Ok(v8::null(self.scope).into())
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<Self::Ok, Error> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<Self::Ok, Error> {
        Ok(v8::null(self.scope).into())
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<Self::Ok, Error> {
        Ok(v8::null(self.scope).into())
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<Self::Ok, Error> {
        field_key(self.scope, variant).map(Into::into)
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Error> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Error> {
        let payload = value.serialize(self)?;
        self.tagged(variant, payload)
    }

    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq, Error> {
        Ok(ArrayWriter::new(self, len.unwrap_or(0), None))
    }

    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple, Error> {
        Ok(ArrayWriter::new(self, len, None))
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleStruct, Error> {
        Ok(ArrayWriter::new(self, len, None))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant, Error> {
        Ok(ArrayWriter::new(self, len, Some(variant)))
    }

    fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap, Error> {
        Ok(ObjectWriter::new(self, len.unwrap_or(0), None))
    }

    fn serialize_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStruct, Error> {
        Ok(ObjectWriter::new(self, len, None))
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStructVariant, Error> {
        Ok(ObjectWriter::new(self, len, Some(variant)))
    }
}

struct ArrayWriter<'a, 's, 'i> {
    writer: Writer<'a, 's, 'i>,
    elements: Vec<v8::Local<'s, v8::Value>>,
    variant: Option<&'static str>,
}

impl<'a, 's, 'i> ArrayWriter<'a, 's, 'i> {
    fn new(writer: Writer<'a, 's, 'i>, len: usize, variant: Option<&'static str>) -> Self {
        Self {
            writer,
            elements: Vec::with_capacity(len),
            variant,
        }
    }

    fn push<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
        self.elements.push(value.serialize(self.writer)?);
        Ok(())
    }

    fn finish(self) -> Result<v8::Local<'s, v8::Value>, Error> {
        let array = v8::Array::new_with_elements(self.writer.scope, &self.elements).into();
        match self.variant {
            Some(variant) => self.writer.tagged(variant, array),
            None => Ok(array),
        }
    }
}

impl<'s> ser::SerializeSeq for ArrayWriter<'_, 's, '_> {
    type Ok = v8::Local<'s, v8::Value>;
    type Error = Error;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
        self.push(value)
    }

    fn end(self) -> Result<Self::Ok, Error> {
        self.finish()
    }
}

impl<'s> ser::SerializeTuple for ArrayWriter<'_, 's, '_> {
    type Ok = v8::Local<'s, v8::Value>;
    type Error = Error;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
        self.push(value)
    }

    fn end(self) -> Result<Self::Ok, Error> {
        self.finish()
    }
}

impl<'s> ser::SerializeTupleStruct for ArrayWriter<'_, 's, '_> {
    type Ok = v8::Local<'s, v8::Value>;
    type Error = Error;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
        self.push(value)
    }

    fn end(self) -> Result<Self::Ok, Error> {
        self.finish()
    }
}

impl<'s> ser::SerializeTupleVariant for ArrayWriter<'_, 's, '_> {
    type Ok = v8::Local<'s, v8::Value>;
    type Error = Error;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
        self.push(value)
    }

    fn end(self) -> Result<Self::Ok, Error> {
        self.finish()
    }
}

struct ObjectWriter<'a, 's, 'i> {
    writer: Writer<'a, 's, 'i>,
    keys: Vec<v8::Local<'s, v8::Name>>,
    values: Vec<v8::Local<'s, v8::Value>>,
    variant: Option<&'static str>,
}

impl<'a, 's, 'i> ObjectWriter<'a, 's, 'i> {
    fn new(writer: Writer<'a, 's, 'i>, len: usize, variant: Option<&'static str>) -> Self {
        Self {
            writer,
            keys: Vec::with_capacity(len),
            values: Vec::with_capacity(len),
            variant,
        }
    }

    fn field<T: Serialize + ?Sized>(&mut self, key: &'static str, value: &T) -> Result<(), Error> {
        let value = value.serialize(self.writer)?;
        self.keys.push(field_key(self.writer.scope, key)?.into());
        self.values.push(value);
        Ok(())
    }

    fn finish(self) -> Result<v8::Local<'s, v8::Value>, Error> {
        let prototype = v8::null(self.writer.scope).into();
        let object: v8::Local<v8::Value> = v8::Object::with_prototype_and_properties(
            self.writer.scope,
            prototype,
            &self.keys,
            &self.values,
        )
        .into();
        match self.variant {
            Some(variant) => self.writer.tagged(variant, object),
            None => Ok(object),
        }
    }
}

impl<'s> ser::SerializeMap for ObjectWriter<'_, 's, '_> {
    type Ok = v8::Local<'s, v8::Value>;
    type Error = Error;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Error> {
        let key = key.serialize(self.writer)?;
        let key = v8::Local::<v8::Name>::try_from(key)
            .map_err(|_| Error("a map key must be a string".into()))?;
        self.keys.push(key);
        Ok(())
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
        self.values.push(value.serialize(self.writer)?);
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Error> {
        self.finish()
    }
}

impl<'s> ser::SerializeStruct for ObjectWriter<'_, 's, '_> {
    type Ok = v8::Local<'s, v8::Value>;
    type Error = Error;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Error> {
        self.field(key, value)
    }

    fn end(self) -> Result<Self::Ok, Error> {
        self.finish()
    }
}

impl<'s> ser::SerializeStructVariant for ObjectWriter<'_, 's, '_> {
    type Ok = v8::Local<'s, v8::Value>;
    type Error = Error;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Error> {
        self.field(key, value)
    }

    fn end(self) -> Result<Self::Ok, Error> {
        self.finish()
    }
}
