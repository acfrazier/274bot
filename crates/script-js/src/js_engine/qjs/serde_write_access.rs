//! Serde seq/map/struct/variant compound writers over QuickJS-ng values.

use super::serde_bridge::SerdeError;
use super::serde_write::Writer;
use super::{Arr, Obj, Scope, Val};
use serde::ser::{
    Serialize, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
    SerializeTupleStruct, SerializeTupleVariant,
};

pub(super) struct SeqWriter<'a, 'js> {
    pub(super) scope: &'a Scope<'js>,
    pub(super) arr: Arr<'js>,
    pub(super) idx: usize,
}

impl<'a, 'js> SerializeSeq for SeqWriter<'a, 'js> {
    type Ok = Val<'js>;
    type Error = SerdeError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        let v = value.serialize(Writer { scope: self.scope })?;
        self.arr
            .set(self.scope, self.idx, v)
            .map_err(|t| SerdeError::from_throw(self.scope, t))?;
        self.idx += 1;
        Ok(())
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(self.arr.into_val())
    }
}

impl<'a, 'js> SerializeTuple for SeqWriter<'a, 'js> {
    type Ok = Val<'js>;
    type Error = SerdeError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        SerializeSeq::serialize_element(self, value)
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        SerializeSeq::end(self)
    }
}

impl<'a, 'js> SerializeTupleStruct for SeqWriter<'a, 'js> {
    type Ok = Val<'js>;
    type Error = SerdeError;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        SerializeSeq::serialize_element(self, value)
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        SerializeSeq::end(self)
    }
}

pub(super) struct TupleVariantWriter<'a, 'js> {
    pub(super) variant: &'static str,
    pub(super) seq: SeqWriter<'a, 'js>,
}

impl<'a, 'js> SerializeTupleVariant for TupleVariantWriter<'a, 'js> {
    type Ok = Val<'js>;
    type Error = SerdeError;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        SerializeSeq::serialize_element(&mut self.seq, value)
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        let scope = self.seq.scope;
        let arr = SerializeSeq::end(self.seq)?;
        let outer = scope
            .new_null_proto_object()
            .map_err(|t| SerdeError::from_throw(scope, t))?;
        outer
            .set(scope, self.variant, arr)
            .map_err(|t| SerdeError::from_throw(scope, t))?;
        Ok(outer.into_val())
    }
}

pub(super) struct MapWriter<'a, 'js> {
    pub(super) scope: &'a Scope<'js>,
    pub(super) obj: Obj<'js>,
    pub(super) next_key: Option<Val<'js>>,
}

impl<'a, 'js> SerializeMap for MapWriter<'a, 'js> {
    type Ok = Val<'js>;
    type Error = SerdeError;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Self::Error> {
        self.next_key = Some(key.serialize(Writer { scope: self.scope })?);
        Ok(())
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Self::Error> {
        let key = self
            .next_key
            .take()
            .ok_or_else(|| SerdeError::msg("map value without key".to_owned()))?;
        let val = value.serialize(Writer { scope: self.scope })?;
        self.obj
            .set_val(self.scope, &key, val)
            .map_err(|t| SerdeError::from_throw(self.scope, t))
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(self.obj.into_val())
    }
}

pub(super) struct ObjWriter<'a, 'js> {
    pub(super) scope: &'a Scope<'js>,
    pub(super) obj: Obj<'js>,
}

impl<'a, 'js> SerializeStruct for ObjWriter<'a, 'js> {
    type Ok = Val<'js>;
    type Error = SerdeError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        let val = value.serialize(Writer { scope: self.scope })?;
        self.obj
            .set(self.scope, key, val)
            .map_err(|t| SerdeError::from_throw(self.scope, t))
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        Ok(self.obj.into_val())
    }
}

pub(super) struct StructVariantWriter<'a, 'js> {
    pub(super) variant: &'static str,
    pub(super) inner: ObjWriter<'a, 'js>,
}

impl<'a, 'js> SerializeStructVariant for StructVariantWriter<'a, 'js> {
    type Ok = Val<'js>;
    type Error = SerdeError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        SerializeStruct::serialize_field(&mut self.inner, key, value)
    }

    fn end(self) -> Result<Self::Ok, Self::Error> {
        let scope = self.inner.scope;
        let inner = SerializeStruct::end(self.inner)?;
        let outer = scope
            .new_null_proto_object()
            .map_err(|t| SerdeError::from_throw(scope, t))?;
        outer
            .set(scope, self.variant, inner)
            .map_err(|t| SerdeError::from_throw(scope, t))?;
        Ok(outer.into_val())
    }
}
