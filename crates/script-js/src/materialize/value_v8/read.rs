//! Deserialization: `Reader` and its serde `Deserializer` over a V8 value.

use super::read_access::{Elements, Fields, Pairs, Properties, Variant};
use super::{kind, Error};
use serde::de::{self, Deserializer as _, Visitor};

pub(super) struct Reader<'a, 's, 'i> {
    pub(super) scope: &'a v8::PinScope<'s, 'i>,
    pub(super) value: v8::Local<'s, v8::Value>,
}

impl<'a, 's, 'i> Reader<'a, 's, 'i> {
    pub(super) fn at(&self, value: v8::Local<'s, v8::Value>) -> Self {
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
        match () {
            () if value.is_boolean() => self.deserialize_bool(visitor),
            () if value.is_number() => deserialize_number_any(self, visitor),
            () if value.is_string() => self.deserialize_string(visitor),
            () if value.is_array() => self.deserialize_seq(visitor),
            () if value.is_array_buffer() || value.is_array_buffer_view() => {
                self.deserialize_byte_buf(visitor)
            }
            () if value.is_big_int() || value.is_symbol() => {
                Err(Error(format!("unsupported value: {}", kind(value))))
            }
            () if value.is_object() => self.deserialize_map(visitor),
            () => visitor.visit_unit(),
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

/// `deserialize_any` for a number: `u32`, `i32` or `f64` by its V8 representation.
fn deserialize_number_any<'de, V: Visitor<'de>>(
    reader: Reader<'_, '_, '_>,
    visitor: V,
) -> Result<V::Value, Error> {
    if reader.value.is_uint32() {
        reader.deserialize_u32(visitor)
    } else if reader.value.is_int32() {
        reader.deserialize_i32(visitor)
    } else {
        reader.deserialize_f64(visitor)
    }
}
