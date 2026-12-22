//! Serde serializer (Writer) for QuickJS values.
//!
//! - Writing: structs/maps -> `Object.create(null)`, sequences -> `Array`,
//!   `None`/unit -> `null`, 64-bit integers outside `[-2^53+1, 2^53-1]` -> `BigInt`.

use super::serde_bridge::SerdeError;
use super::serde_write_access::{
    MapWriter, ObjWriter, SeqWriter, StructVariantWriter, TupleVariantWriter,
};
use super::{Scope, Val};
use serde::ser::{self, Serialize};

const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

pub(super) struct Writer<'a, 'js> {
    pub(super) scope: &'a Scope<'js>,
}

impl<'a, 'js> ser::Serializer for Writer<'a, 'js> {
    type Ok = Val<'js>;
    type Error = SerdeError;
    type SerializeSeq = SeqWriter<'a, 'js>;
    type SerializeTuple = SeqWriter<'a, 'js>;
    type SerializeTupleStruct = SeqWriter<'a, 'js>;
    type SerializeTupleVariant = TupleVariantWriter<'a, 'js>;
    type SerializeMap = MapWriter<'a, 'js>;
    type SerializeStruct = ObjWriter<'a, 'js>;
    type SerializeStructVariant = StructVariantWriter<'a, 'js>;

    fn serialize_bool(self, v: bool) -> Result<Self::Ok, Self::Error> {
        Ok(self.scope.bool(v))
    }

    fn serialize_i8(self, v: i8) -> Result<Self::Ok, Self::Error> {
        Ok(self.scope.int(i32::from(v)))
    }

    fn serialize_i16(self, v: i16) -> Result<Self::Ok, Self::Error> {
        Ok(self.scope.int(i32::from(v)))
    }

    fn serialize_i32(self, v: i32) -> Result<Self::Ok, Self::Error> {
        Ok(self.scope.int(v))
    }

    fn serialize_i64(self, v: i64) -> Result<Self::Ok, Self::Error> {
        if (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&v) {
            Ok(self.scope.num(v as f64))
        } else {
            self.scope
                .big_int_i64(v)
                .map_err(|t| SerdeError::from_throw(self.scope, t))
        }
    }

    fn serialize_u8(self, v: u8) -> Result<Self::Ok, Self::Error> {
        Ok(self.scope.int(i32::from(v)))
    }

    fn serialize_u16(self, v: u16) -> Result<Self::Ok, Self::Error> {
        Ok(self.scope.int(i32::from(v)))
    }

    fn serialize_u32(self, v: u32) -> Result<Self::Ok, Self::Error> {
        Ok(self.scope.num(f64::from(v)))
    }

    fn serialize_u64(self, v: u64) -> Result<Self::Ok, Self::Error> {
        if v <= MAX_SAFE_INTEGER as u64 {
            Ok(self.scope.num(v as f64))
        } else {
            self.scope
                .big_int_u64(v)
                .map_err(|t| SerdeError::from_throw(self.scope, t))
        }
    }

    fn serialize_f32(self, v: f32) -> Result<Self::Ok, Self::Error> {
        Ok(self.scope.num(f64::from(v)))
    }

    fn serialize_f64(self, v: f64) -> Result<Self::Ok, Self::Error> {
        Ok(self.scope.num(v))
    }

    fn serialize_char(self, v: char) -> Result<Self::Ok, Self::Error> {
        let mut buf = [0u8; 4];
        self.serialize_str(v.encode_utf8(&mut buf))
    }

    fn serialize_str(self, v: &str) -> Result<Self::Ok, Self::Error> {
        self.scope
            .string(v)
            .map_err(|t| SerdeError::from_throw(self.scope, t))
    }

    fn serialize_bytes(self, v: &[u8]) -> Result<Self::Ok, Self::Error> {
        self.scope
            .new_uint8_array(v)
            .map_err(|t| SerdeError::from_throw(self.scope, t))
    }

    fn serialize_none(self) -> Result<Self::Ok, Self::Error> {
        Ok(self.scope.null())
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<Self::Ok, Self::Error> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<Self::Ok, Self::Error> {
        Ok(self.scope.null())
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<Self::Ok, Self::Error> {
        Ok(self.scope.null())
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _idx: u32,
        variant: &'static str,
    ) -> Result<Self::Ok, Self::Error> {
        self.serialize_str(variant)
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _idx: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Self::Ok, Self::Error> {
        let obj = self
            .scope
            .new_null_proto_object()
            .map_err(|t| SerdeError::from_throw(self.scope, t))?;
        let val = value.serialize(Writer { scope: self.scope })?;
        obj.set(self.scope, variant, val)
            .map_err(|t| SerdeError::from_throw(self.scope, t))?;
        Ok(obj.into_val())
    }

    fn serialize_seq(self, _len: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        let arr = self
            .scope
            .new_array()
            .map_err(|t| SerdeError::from_throw(self.scope, t))?;
        Ok(SeqWriter {
            scope: self.scope,
            arr,
            idx: 0,
        })
    }

    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple, Self::Error> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleStruct, Self::Error> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _idx: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        let seq = self.serialize_seq(Some(len))?;
        Ok(TupleVariantWriter { variant, seq })
    }

    fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        let obj = self
            .scope
            .new_null_proto_object()
            .map_err(|t| SerdeError::from_throw(self.scope, t))?;
        Ok(MapWriter {
            scope: self.scope,
            obj,
            next_key: None,
        })
    }

    fn serialize_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStruct, Self::Error> {
        let obj = self
            .scope
            .new_null_proto_object()
            .map_err(|t| SerdeError::from_throw(self.scope, t))?;
        Ok(ObjWriter {
            scope: self.scope,
            obj,
        })
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _idx: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        let inner = self.serialize_struct("", len)?;
        Ok(StructVariantWriter { variant, inner })
    }
}
