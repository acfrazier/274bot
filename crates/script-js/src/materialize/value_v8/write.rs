//! Serialization: `Writer` and its serde `Serializer` into V8 values.

use super::read_access::field_key;
use super::write_access::{ArrayWriter, ObjectWriter};
use super::Error;
use super::MAX_SAFE_INTEGER;
use serde::ser::{self, Serialize};

#[derive(Clone, Copy)]
pub(super) struct Writer<'a, 's, 'i> {
    pub(super) scope: &'a v8::PinScope<'s, 'i>,
}

impl<'s> Writer<'_, 's, '_> {
    fn string(self, text: &str) -> Result<v8::Local<'s, v8::Value>, Error> {
        v8::String::new(self.scope, text)
            .map(Into::into)
            .ok_or_else(|| Error("string exceeds the V8 string limit".into()))
    }

    /// `{ [variant]: payload }`.
    pub(super) fn tagged(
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
