//! Serialization of sequences, maps and structs: the compound writers that
//! `Writer` hands to serde.

use super::read_access::field_key;
use super::write::Writer;
use super::Error;
use serde::ser::{self, Serialize};

pub(super) struct ArrayWriter<'a, 's, 'i> {
    writer: Writer<'a, 's, 'i>,
    elements: Vec<v8::Local<'s, v8::Value>>,
    variant: Option<&'static str>,
}

impl<'a, 's, 'i> ArrayWriter<'a, 's, 'i> {
    pub(super) fn new(
        writer: Writer<'a, 's, 'i>,
        len: usize,
        variant: Option<&'static str>,
    ) -> Self {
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

pub(super) struct ObjectWriter<'a, 's, 'i> {
    writer: Writer<'a, 's, 'i>,
    keys: Vec<v8::Local<'s, v8::Name>>,
    values: Vec<v8::Local<'s, v8::Value>>,
    variant: Option<&'static str>,
}

impl<'a, 's, 'i> ObjectWriter<'a, 's, 'i> {
    pub(super) fn new(
        writer: Writer<'a, 's, 'i>,
        len: usize,
        variant: Option<&'static str>,
    ) -> Self {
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
        ser::SerializeStruct::serialize_field(self, key, value)
    }

    fn end(self) -> Result<Self::Ok, Error> {
        self.finish()
    }
}
