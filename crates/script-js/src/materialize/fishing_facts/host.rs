//! The fishing-gear host over the caller's world: the gear array, the count
//! functions and the `opts.near` position, read the way the frozen loops read them.

use super::*;

/// How the caller's count functions are reached.
pub(super) enum Counts<'js> {
    /// `count(name)`, a plain call.
    Plain(Val<'js>),
    /// `w.heldCount(name)`, `w.invCount(name)`, `w.bankCount(name)`, methods of the world.
    World(Val<'js>),
}

/// The caller's gear array and count functions, read the way the frozen loops read them.
pub(super) struct JsGear<'a, 'js> {
    pub(super) scope: &'a Scope<'js>,
    pub(super) pieces: Vec<Val<'js>>,
    pub(super) names: Vec<Option<Val<'js>>>,
    pub(super) counts: Counts<'js>,
    pub(super) opts: Option<Val<'js>>,
}

/// `value.toLowerCase()` as text; a value without the method earns the engine's `TypeError`.
pub(super) fn lowercase<'js>(scope: &Scope<'js>, value: &Val<'js>) -> JsResult<'js, String> {
    let lowered = cb::call_method(scope, value, "toLowerCase", &[], "name.toLowerCase")?;
    cb::to_string(scope, &lowered)
}

/// `Math.hypot(near.x - stand.x, near.z - stand.z)` for Harry then Gerrant, or `None` when `near` is falsy.
pub(super) fn near_distances<'js>(
    scope: &Scope<'js>,
    near: &Val<'js>,
    harry: &fishing_gear::FishingVendor,
    gerrant: &fishing_gear::FishingVendor,
) -> JsResult<'js, Option<(f64, f64)>> {
    if !cb::truthy(near) {
        return Ok(None);
    }
    let distance = |stand: api::snapshot::WorldTile| {
        let x = cb::get(scope, near, "x")?;
        let dx = cb::sub(scope, x, scope.int(stand.x))?;
        let z = cb::get(scope, near, "z")?;
        let dz = cb::sub(scope, z, scope.int(stand.z))?;
        let dx = cb::number(scope, &dx)?;
        let dz = cb::number(scope, &dz)?;
        Ok(dx.hypot(dz))
    };
    let to_harry = distance(harry.stand)?;
    let to_gerrant = distance(gerrant.stand)?;
    Ok(Some((to_harry, to_gerrant)))
}

pub(super) fn method_gear<'js>(scope: &Scope<'js>, method: &Val<'js>) -> JsResult<'js, Val<'js>> {
    cb::get(scope, method, "gear")
}

impl<'a, 'js> JsGear<'a, 'js> {
    /// `gear` is the caller's array; `iterate` names the array method the frozen code calls on it (empty for a
    /// `for...of`), for the `TypeError` a non-array earns.
    pub(super) fn open(
        scope: &'a Scope<'js>,
        gear: &Val<'js>,
        iterate: &str,
        counts: Counts<'js>,
        opts: Option<Val<'js>>,
    ) -> JsResult<'js, Self> {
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
    pub(super) fn name_value(&mut self, piece: usize) -> JsResult<'js, Val<'js>> {
        if let Some(name) = &self.names[piece] {
            return Ok(name.clone());
        }
        let name = cb::get(self.scope, &self.pieces[piece], "name")?;
        self.names[piece] = Some(name.clone());
        Ok(name)
    }
}

impl<'js> crate::fishing_gear::GearHost for JsGear<'_, 'js> {
    type Error = cb::Throw<'js>;

    fn facts(&mut self, error: api::selected::FactError) -> cb::Throw<'js> {
        cb::type_error(self.scope, &format!("fishing facts: {error:?}"))
    }

    fn pieces(&self) -> usize {
        self.pieces.len()
    }

    fn min(&mut self, piece: usize) -> JsResult<'js, f64> {
        let min = cb::get(self.scope, &self.pieces[piece], "min")?;
        cb::number(self.scope, &min)
    }

    fn restock(&mut self, piece: usize) -> JsResult<'js, f64> {
        let restock = cb::get(self.scope, &self.pieces[piece], "restock")?;
        cb::number(self.scope, &restock)
    }

    fn lowered(&mut self, piece: usize) -> JsResult<'js, String> {
        let name = self.name_value(piece)?;
        lowercase(self.scope, &name)
    }

    fn count(
        &mut self,
        which: crate::fishing_gear::Count,
        item: crate::fishing_gear::Item,
    ) -> JsResult<'js, f64> {
        let argument = match item {
            crate::fishing_gear::Item::Piece(piece) => self.name_value(piece)?,
            crate::fishing_gear::Item::Coins => cb::string(self.scope, "Coins"),
        };
        let scope = self.scope;
        let result = match (&self.counts, which) {
            (Counts::Plain(count), _) => {
                cb::call(scope, count, scope.undefined(), &[argument], "count")?
            }
            (Counts::World(world), crate::fishing_gear::Count::Held) => {
                cb::call_method(scope, world, "heldCount", &[argument], "w.heldCount")?
            }
            (Counts::World(world), crate::fishing_gear::Count::Inv) => {
                cb::call_method(scope, world, "invCount", &[argument], "w.invCount")?
            }
            (Counts::World(world), _) => {
                cb::call_method(scope, world, "bankCount", &[argument], "w.bankCount")?
            }
        };
        cb::number(scope, &result)
    }

    fn near(
        &mut self,
        harry: &fishing_gear::FishingVendor,
        gerrant: &fishing_gear::FishingVendor,
    ) -> JsResult<'js, Option<(f64, f64)>> {
        let near = match &self.opts {
            Some(opts) => cb::get(self.scope, opts, "near")?,
            None => self.scope.undefined(),
        };
        near_distances(self.scope, &near, harry, gerrant)
    }
}
