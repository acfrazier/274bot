//! Serde deserializer (Reader) for QuickJS values.
//!
//! Matches `materialize/value.rs` semantics:
//! - Reading: `null`/`undefined` as unit/None, `undefined` object fields skipped,
//!   `Uint8Array`/`ArrayBuffer` as bytes, BigInt/Symbol refused on untagged reads.

use super::serde_bridge::SerdeError;
use super::serde_budget::TraversalBudget;
use super::serde_read_access::{ArrAccess, EnumAccess, ObjAccess};
use super::values::ValueKind;
use super::{Scope, Val};
use serde::de::{self, Visitor};

pub(super) struct Reader<'a, 'js> {
    pub(super) scope: &'a Scope<'js>,
    pub(super) budget: &'a TraversalBudget<'js>,
    pub(super) value: Val<'js>,
}

impl<'a, 'js> Reader<'a, 'js> {
    fn num(&self, what: &str) -> Result<f64, SerdeError> {
        self.value
            .as_f64()
            .ok_or_else(|| SerdeError::expected(what, &self.value))
    }

    fn string(&self) -> Result<String, SerdeError> {
        let s = self
            .value
            .as_rust_string()
            .ok_or_else(|| SerdeError::expected("a string", &self.value))?;
        self.budget.charge_bytes(self.scope, s.len())?;
        Ok(s)
    }
}

impl<'de, 'a, 'js> de::Deserializer<'de> for Reader<'a, 'js> {
    type Error = SerdeError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.value.kind() {
            ValueKind::Undefined | ValueKind::Null => visitor.visit_unit(),
            ValueKind::Boolean => visitor.visit_bool(self.value.as_bool().unwrap_or(false)),
            ValueKind::Number => {
                self.deserialize_number(self.value.as_f64().unwrap_or(f64::NAN), visitor)
            }
            ValueKind::String => visitor.visit_string(self.string()?),
            ValueKind::Array => match self.value.as_arr() {
                Some(arr) => visitor.visit_seq(ArrAccess::new(self.scope, self.budget, arr)?),
                None => Err(SerdeError::expected("an array", &self.value)),
            },
            ValueKind::BigInt | ValueKind::Symbol => {
                Err(SerdeError::expected("a JSON-compatible value", &self.value))
            }
            ValueKind::Object | ValueKind::Function => self.deserialize_object_any(visitor),
        }
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let b = self
            .value
            .as_bool()
            .ok_or_else(|| SerdeError::expected("a boolean", &self.value))?;
        visitor.visit_bool(b)
    }

    fn deserialize_i8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_i8(self.num("an integer")? as i8)
    }

    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_i16(self.num("an integer")? as i16)
    }

    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_i32(self.num("an integer")? as i32)
    }

    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        if self.value.is_big_int() {
            let n = self
                .value
                .as_big_int_i64()
                .ok_or_else(|| SerdeError::msg("BigInt is outside the i64 range".to_owned()))?;
            return visitor.visit_i64(n);
        }
        visitor.visit_i64(self.num("an integer")? as i64)
    }

    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_u8(self.num("an unsigned integer")? as u8)
    }

    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_u16(self.num("an unsigned integer")? as u16)
    }

    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_u32(self.num("an unsigned integer")? as u32)
    }

    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        if self.value.is_big_int() {
            let n = self
                .value
                .as_big_int_u64()
                .ok_or_else(|| SerdeError::msg("BigInt is outside the u64 range".to_owned()))?;
            return visitor.visit_u64(n);
        }
        visitor.visit_u64(self.num("an unsigned integer")? as u64)
    }

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_f32(self.num("a number")? as f32)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_f64(self.num("a number")?)
    }

    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let s = self.string()?;
        let mut chars = s.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) => visitor.visit_char(c),
            _ => Err(SerdeError::msg("expected a single character".to_owned())),
        }
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_string(self.string()?)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_string(self.string()?)
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.deserialize_byte_buf(visitor)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        if let Some(bytes) = self.value.as_bytes() {
            self.budget.charge_bytes(self.scope, bytes.len())?;
            return visitor.visit_byte_buf(bytes);
        }
        if let Some(arr) = self.value.as_arr() {
            return visitor.visit_seq(ArrAccess::new(self.scope, self.budget, arr)?);
        }
        Err(SerdeError::expected("bytes", &self.value))
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        if self.value.is_null_or_undefined() {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_unit()
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_unit(visitor)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let arr = self
            .value
            .as_arr()
            .ok_or_else(|| SerdeError::expected("an array", &self.value))?;
        visitor.visit_seq(ArrAccess::new(self.scope, self.budget, arr)?)
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        let obj = self
            .value
            .as_obj()
            .ok_or_else(|| SerdeError::expected("an object", &self.value))?;
        visitor.visit_map(ObjAccess::new(self.scope, self.budget, obj)?)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_map(visitor)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        if let Some(s) = self.value.as_rust_string() {
            return visitor.visit_enum(de::value::StringDeserializer::new(s));
        }
        let obj = self
            .value
            .as_obj()
            .ok_or_else(|| SerdeError::expected("an enum string or object", &self.value))?;
        visitor.visit_enum(EnumAccess::new(self.scope, self.budget, obj)?)
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.deserialize_string(visitor)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_unit()
    }
}

impl<'de, 'a, 'js> Reader<'a, 'js> {
    fn deserialize_number<V: Visitor<'de>>(
        &self,
        n: f64,
        visitor: V,
    ) -> Result<V::Value, SerdeError> {
        if n.fract() == 0.0 && n >= 0.0 && n <= f64::from(u32::MAX) {
            return visitor.visit_u32(n as u32);
        }
        if n.fract() == 0.0 && n >= f64::from(i32::MIN) && n <= f64::from(i32::MAX) {
            return visitor.visit_i32(n as i32);
        }
        visitor.visit_f64(n)
    }

    fn deserialize_object_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, SerdeError> {
        if let Some(bytes) = self.value.as_bytes() {
            self.budget.charge_bytes(self.scope, bytes.len())?;
            return visitor.visit_byte_buf(bytes);
        }
        match self.value.as_obj() {
            Some(obj) => visitor.visit_map(ObjAccess::new(self.scope, self.budget, obj)?),
            None => Err(SerdeError::expected("a value", &self.value)),
        }
    }
}
