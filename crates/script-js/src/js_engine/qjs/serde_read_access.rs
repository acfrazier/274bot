//! Serde seq/map/enum accessors over QuickJS-ng values.

use super::serde_bridge::SerdeError;
use super::serde_budget::{ContainerGuard, TraversalBudget};
use super::serde_read::Reader;
use super::{Arr, Obj, Scope, Val};
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};

pub(super) struct ArrAccess<'a, 'js> {
    scope: &'a Scope<'js>,
    budget: &'a TraversalBudget<'js>,
    arr: Arr<'js>,
    index: usize,
    len: usize,
    _guard: ContainerGuard<'a, 'js>,
}

impl<'a, 'js> ArrAccess<'a, 'js> {
    pub(super) fn new(
        scope: &'a Scope<'js>,
        budget: &'a TraversalBudget<'js>,
        arr: Arr<'js>,
    ) -> Result<Self, SerdeError> {
        let guard = budget.enter(scope, &arr.as_obj())?;
        let len = arr.len();
        Ok(Self {
            scope,
            budget,
            arr,
            index: 0,
            len,
            _guard: guard,
        })
    }
}

impl<'de, 'a, 'js> SeqAccess<'de> for ArrAccess<'a, 'js> {
    type Error = SerdeError;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        if self.index >= self.len {
            return Ok(None);
        }
        self.budget.tick(self.scope)?;
        let val = self
            .arr
            .get(self.scope, self.index)
            .map_err(|t| SerdeError::from_throw(self.scope, t))?;
        self.index += 1;
        seed.deserialize(Reader {
            scope: self.scope,
            budget: self.budget,
            value: val,
        })
        .map(Some)
    }
}

pub(super) struct ObjAccess<'a, 'js> {
    scope: &'a Scope<'js>,
    budget: &'a TraversalBudget<'js>,
    obj: Obj<'js>,
    keys: std::vec::IntoIter<String>,
    pending: Option<Val<'js>>,
    _guard: ContainerGuard<'a, 'js>,
}

impl<'a, 'js> ObjAccess<'a, 'js> {
    pub(super) fn new(
        scope: &'a Scope<'js>,
        budget: &'a TraversalBudget<'js>,
        obj: Obj<'js>,
    ) -> Result<Self, SerdeError> {
        let guard = budget.enter(scope, &obj)?;
        let keys = obj
            .own_enumerable_keys(scope)
            .map_err(|t| SerdeError::from_throw(scope, t))?;
        let key_bytes: usize = keys.iter().map(String::len).sum();
        budget.charge_bytes(scope, key_bytes)?;
        Ok(Self {
            scope,
            budget,
            obj,
            keys: keys.into_iter(),
            pending: None,
            _guard: guard,
        })
    }
}

impl<'de, 'a, 'js> MapAccess<'de> for ObjAccess<'a, 'js> {
    type Error = SerdeError;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        for key in self.keys.by_ref() {
            self.budget.tick(self.scope)?;
            let val = self
                .obj
                .get(self.scope, &key)
                .map_err(|t| SerdeError::from_throw(self.scope, t))?;
            if val.is_undefined() {
                continue;
            }
            self.pending = Some(val);
            let k = self
                .scope
                .string(&key)
                .map_err(|t| SerdeError::from_throw(self.scope, t))?;
            return seed
                .deserialize(Reader {
                    scope: self.scope,
                    budget: self.budget,
                    value: k,
                })
                .map(Some);
        }
        Ok(None)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        let value = self
            .pending
            .take()
            .ok_or_else(|| SerdeError::msg("value without key".to_owned()))?;
        seed.deserialize(Reader {
            scope: self.scope,
            budget: self.budget,
            value,
        })
    }
}

pub(super) struct EnumAccess<'a, 'js> {
    scope: &'a Scope<'js>,
    budget: &'a TraversalBudget<'js>,
    variant: String,
    payload: Val<'js>,
    guard: ContainerGuard<'a, 'js>,
}

impl<'a, 'js> EnumAccess<'a, 'js> {
    pub(super) fn new(
        scope: &'a Scope<'js>,
        budget: &'a TraversalBudget<'js>,
        obj: Obj<'js>,
    ) -> Result<Self, SerdeError> {
        let guard = budget.enter(scope, &obj)?;
        let keys = obj
            .own_enumerable_keys(scope)
            .map_err(|t| SerdeError::from_throw(scope, t))?;
        let Some(variant) = keys.into_iter().next() else {
            return Err(SerdeError::msg("empty enum object".to_owned()));
        };
        let payload = obj
            .get(scope, &variant)
            .map_err(|t| SerdeError::from_throw(scope, t))?;
        Ok(Self {
            scope,
            budget,
            variant,
            payload,
            guard,
        })
    }
}

impl<'de, 'a, 'js> de::EnumAccess<'de> for EnumAccess<'a, 'js> {
    type Error = SerdeError;
    type Variant = VariantAccess<'a, 'js>;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), Self::Error> {
        let v = seed.deserialize(de::value::StringDeserializer::new(self.variant))?;
        Ok((
            v,
            VariantAccess {
                scope: self.scope,
                budget: self.budget,
                payload: self.payload,
                _guard: self.guard,
            },
        ))
    }
}

pub(super) struct VariantAccess<'a, 'js> {
    scope: &'a Scope<'js>,
    budget: &'a TraversalBudget<'js>,
    payload: Val<'js>,
    _guard: ContainerGuard<'a, 'js>,
}

impl<'de, 'a, 'js> de::VariantAccess<'de> for VariantAccess<'a, 'js> {
    type Error = SerdeError;

    fn unit_variant(self) -> Result<(), Self::Error> {
        Ok(())
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<T::Value, Self::Error> {
        seed.deserialize(Reader {
            scope: self.scope,
            budget: self.budget,
            value: self.payload,
        })
    }

    fn tuple_variant<V: Visitor<'de>>(
        self,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        de::Deserializer::deserialize_seq(
            Reader {
                scope: self.scope,
                budget: self.budget,
                value: self.payload,
            },
            visitor,
        )
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        de::Deserializer::deserialize_struct(
            Reader {
                scope: self.scope,
                budget: self.budget,
                value: self.payload,
            },
            "",
            fields,
            visitor,
        )
    }
}
