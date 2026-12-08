//! The fishing-gear host over the caller's world: the gear array, the count
//! functions and the `opts.near` position, read the way the frozen loops read them.

use super::*;

/// How the caller's count functions are reached.
pub(super) enum Counts<'s> {
    /// `count(name)`, a plain call.
    Plain(Value<'s>),
    /// `w.heldCount(name)`, `w.invCount(name)`, `w.bankCount(name)`, methods of the world.
    World(Value<'s>),
}

/// The caller's gear array and count functions, read the way the frozen loops read them.
pub(super) struct V8Gear<'a, 's, 'i> {
    pub(super) scope: &'a mut v8::PinScope<'s, 'i>,
    pub(super) pieces: Vec<Value<'s>>,
    pub(super) names: Vec<Option<Value<'s>>>,
    pub(super) counts: Counts<'s>,
    pub(super) opts: Option<Value<'s>>,
}

/// `value.toLowerCase()` as text; a value without the method earns the engine's `TypeError`.
pub(super) fn lowercase<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: Value<'s>,
) -> JsResult<'s, String> {
    let lowered = cb::call_method(scope, value, "toLowerCase", &[], "name.toLowerCase")?;
    cb::to_string(scope, lowered)
}

/// `Math.hypot(near.x - stand.x, near.z - stand.z)` for Harry then Gerrant, or `None` when `near` is falsy.
pub(super) fn near_distances<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    near: Value<'s>,
    harry: &fishing_gear::FishingVendor,
    gerrant: &fishing_gear::FishingVendor,
) -> JsResult<'s, Option<(f64, f64)>> {
    if !cb::truthy(scope, near) {
        return Ok(None);
    }
    let distance = |scope: &mut v8::PinScope<'s, '_>, stand: api::snapshot::WorldTile| {
        let x = cb::get(scope, near, "x")?;
        let stand_x = int(scope, stand.x);
        let dx = cb::sub(scope, x, stand_x)?;
        let z = cb::get(scope, near, "z")?;
        let stand_z = int(scope, stand.z);
        let dz = cb::sub(scope, z, stand_z)?;
        let dx = cb::number(scope, dx)?;
        let dz = cb::number(scope, dz)?;
        Ok(dx.hypot(dz))
    };
    let to_harry = distance(scope, harry.stand)?;
    let to_gerrant = distance(scope, gerrant.stand)?;
    Ok(Some((to_harry, to_gerrant)))
}

pub(super) fn method_gear<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: Value<'s>,
) -> JsResult<'s, Value<'s>> {
    cb::get(scope, method, "gear")
}

impl<'a, 's, 'i> V8Gear<'a, 's, 'i> {
    /// `gear` is the caller's array; `iterate` names the array method the frozen code calls on it (empty for a
    /// `for...of`), for the `TypeError` a non-array earns.
    pub(super) fn open(
        scope: &'a mut v8::PinScope<'s, 'i>,
        gear: Value<'s>,
        iterate: &str,
        counts: Counts<'s>,
        opts: Option<Value<'s>>,
    ) -> JsResult<'s, Self> {
        if gear.is_null_or_undefined() {
            let seen = if gear.is_null() { "null" } else { "undefined" };
            let message = if iterate.is_empty() {
                format!("method.gear is not iterable (found {seen})")
            } else {
                format!("Cannot read properties of {seen} (reading '{iterate}')")
            };
            return Err(cb::type_error(scope, &message));
        }
        if !gear.is_array() {
            let message = if iterate.is_empty() {
                "method.gear is not iterable".to_string()
            } else {
                format!("method.gear.{iterate} is not a function")
            };
            return Err(cb::type_error(scope, &message));
        }
        let length = cb::array_length(scope, gear)?;
        let mut pieces = Vec::with_capacity(length as usize);
        for index in 0..length {
            pieces.push(cb::get_index(scope, gear, index)?);
        }
        let names = vec![None; pieces.len()];
        Ok(Self {
            scope,
            pieces,
            names,
            counts,
            opts,
        })
    }

    /// `g.name`, read once and kept: the value the callbacks receive and the plans return.
    pub(super) fn name_value(&mut self, piece: usize) -> JsResult<'s, Value<'s>> {
        if let Some(name) = self.names[piece] {
            return Ok(name);
        }
        let name = cb::get(self.scope, self.pieces[piece], "name")?;
        self.names[piece] = Some(name);
        Ok(name)
    }
}

impl<'s> script::fishing_gear::GearHost for V8Gear<'_, 's, '_> {
    type Error = cb::Throw<'s>;

    fn facts(&mut self, error: api::selected::FactError) -> cb::Throw<'s> {
        cb::type_error(self.scope, &format!("fishing facts: {error:?}"))
    }

    fn pieces(&self) -> usize {
        self.pieces.len()
    }

    fn min(&mut self, piece: usize) -> JsResult<'s, f64> {
        let min = cb::get(self.scope, self.pieces[piece], "min")?;
        cb::number(self.scope, min)
    }

    fn restock(&mut self, piece: usize) -> JsResult<'s, f64> {
        let restock = cb::get(self.scope, self.pieces[piece], "restock")?;
        cb::number(self.scope, restock)
    }

    fn lowered(&mut self, piece: usize) -> JsResult<'s, String> {
        let name = self.name_value(piece)?;
        lowercase(self.scope, name)
    }

    fn count(
        &mut self,
        which: script::fishing_gear::Count,
        item: script::fishing_gear::Item,
    ) -> JsResult<'s, f64> {
        let argument = match item {
            script::fishing_gear::Item::Piece(piece) => self.name_value(piece)?,
            script::fishing_gear::Item::Coins => cb::string(self.scope, "Coins"),
        };
        let nothing = undefined(self.scope);
        let result = match (&self.counts, which) {
            (Counts::Plain(count), _) => {
                cb::call(self.scope, *count, nothing, &[argument], "count")?
            }
            (Counts::World(world), script::fishing_gear::Count::Held) => {
                cb::call_method(self.scope, *world, "heldCount", &[argument], "w.heldCount")?
            }
            (Counts::World(world), script::fishing_gear::Count::Inv) => {
                cb::call_method(self.scope, *world, "invCount", &[argument], "w.invCount")?
            }
            (Counts::World(world), _) => {
                cb::call_method(self.scope, *world, "bankCount", &[argument], "w.bankCount")?
            }
        };
        cb::number(self.scope, result)
    }

    fn near(
        &mut self,
        harry: &fishing_gear::FishingVendor,
        gerrant: &fishing_gear::FishingVendor,
    ) -> JsResult<'s, Option<(f64, f64)>> {
        let near = match self.opts {
            Some(opts) => cb::get(self.scope, opts, "near")?,
            None => undefined(self.scope),
        };
        near_distances(self.scope, near, harry, gerrant)
    }
}
