//! Deserialization of V8 arrays, objects and enum payloads: the access types
//! `Reader` hands to serde for sequences, maps, struct fields and variants.

use super::read::Reader;
use super::Error;
use serde::de::{self, DeserializeSeed, IntoDeserializer, Visitor};

pub(super) struct Elements<'a, 's, 'i> {
    pub(super) reader: Reader<'a, 's, 'i>,
    pub(super) object: v8::Local<'s, v8::Object>,
    pub(super) range: std::ops::Range<u32>,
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
pub(super) struct Properties<'a, 's, 'i> {
    pub(super) reader: Reader<'a, 's, 'i>,
    pub(super) object: v8::Local<'s, v8::Object>,
    pub(super) keys: v8::Local<'s, v8::Array>,
    pub(super) range: std::ops::Range<u32>,
    pub(super) pending: Option<v8::Local<'s, v8::Value>>,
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
pub(super) struct Pairs<'a, 's, 'i> {
    pub(super) reader: Reader<'a, 's, 'i>,
    pub(super) pairs: v8::Local<'s, v8::Array>,
    pub(super) range: std::ops::Range<u32>,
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
pub(super) struct Fields<'a, 's, 'i> {
    pub(super) reader: Reader<'a, 's, 'i>,
    pub(super) object: v8::Local<'s, v8::Object>,
    pub(super) fields: std::slice::Iter<'static, &'static str>,
    pub(super) pending: Option<v8::Local<'s, v8::Value>>,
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
pub(super) fn field_key<'s>(
    scope: &v8::PinScope<'s, '_>,
    name: &str,
) -> Result<v8::Local<'s, v8::String>, Error> {
    v8::String::new_from_utf8(scope, name.as_bytes(), v8::NewStringType::Internalized)
        .ok_or_else(|| Error("field name exceeds the V8 string limit".into()))
}

pub(super) struct Variant<'a, 's, 'i> {
    pub(super) tag: Reader<'a, 's, 'i>,
    pub(super) payload: Reader<'a, 's, 'i>,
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
