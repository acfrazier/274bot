//! JS conversion for the shared typed gathering-location helpers.
//!
//! The shim only maps public names to this callback. Location rows remain
//! caller-owned JS values, and each exported helper makes one native call.

use super::callback_v8::{self as cb, CallArgs, JsResult, RootVal, Scope, Val};
use crate::gather_locations::{
    self, Axis, Resolution, Resolver, AUTO_LEGACY, DEFAULT_BOOTH_NAME, DEFAULT_BOOTH_OP,
    DEFAULT_CAMP_RADIUS, DEFAULT_CHASE_RADIUS, MAP_SQUARE, NONE_LEGACY, USE_CLOSEST,
    USE_CUSTOM_POSITION, USE_START_POSITION,
};
use crate::runtime::v8_runtime::Runtime;
use std::ops::ControlFlow;

const BOOTH_NAME: i32 = 0;
const BOOTH_OP: i32 = 1;
const MAP_SQUARE_OP: i32 = 2;
const SAME_MAP_SQUARE: i32 = 3;
const LOCATION_OPTIONS: i32 = 4;
const BOOTH_FIELDS: i32 = 5;
const RESOLVE: i32 = 6;
const USE_CLOSEST_OP: i32 = 7;
const USE_START_POSITION_OP: i32 = 8;
const USE_CUSTOM_POSITION_OP: i32 = 9;
const AUTO_LEGACY_OP: i32 = 10;
const NONE_LEGACY_OP: i32 = 11;
const DEFAULT_CAMP_RADIUS_OP: i32 = 12;
const DEFAULT_CHASE_RADIUS_OP: i32 = 13;
const RESOLVE_CAMP_RADIUS: i32 = 14;
const RESOLVE_CHASE_RADIUS: i32 = 15;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_gathering_locations", gathering_callback)
}

fn gathering_callback<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let Some(operation) = args.get(scope, 0).as_small_integer() else {
        return Err(cb::not_impl(scope, "gathering location helper"));
    };
    match i32::try_from(operation).unwrap_or(-1) {
        SAME_MAP_SQUARE => {
            let same = same_map_square(scope, &args.get(scope, 1), &args.get(scope, 2))?;
            Ok(scope.bool(same))
        }
        LOCATION_OPTIONS => location_options(scope, &args.get(scope, 1)),
        BOOTH_FIELDS => booth_fields(scope, &args.get(scope, 1)),
        RESOLVE => resolve_gathering_location(
            scope,
            &args.get(scope, 1),
            args.get(scope, 2),
            args.get(scope, 3),
        ),
        RESOLVE_CAMP_RADIUS | RESOLVE_CHASE_RADIUS => {
            resolve_radius(scope, &args.get(scope, 1), &args.get(scope, 2))
        }
        other => match constant(scope, other) {
            Some(value) => Ok(value),
            None => Err(cb::not_impl(scope, "gathering location helper")),
        },
    }
}

/// The helper operations that take no argument: their frozen constants.
fn constant<'js>(scope: &Scope<'js>, operation: i32) -> Option<Val<'js>> {
    match operation {
        BOOTH_NAME
        | BOOTH_OP
        | USE_CLOSEST_OP
        | USE_START_POSITION_OP
        | USE_CUSTOM_POSITION_OP
        | AUTO_LEGACY_OP
        | NONE_LEGACY_OP => text_constant(scope, operation),
        MAP_SQUARE_OP | DEFAULT_CAMP_RADIUS_OP | DEFAULT_CHASE_RADIUS_OP => {
            number_constant(scope, operation)
        }
        _ => None,
    }
}

fn text_constant<'js>(scope: &Scope<'js>, operation: i32) -> Option<Val<'js>> {
    Some(match operation {
        BOOTH_NAME => cb::string(scope, DEFAULT_BOOTH_NAME),
        BOOTH_OP => cb::string(scope, DEFAULT_BOOTH_OP),
        USE_CLOSEST_OP => cb::string(scope, USE_CLOSEST),
        USE_START_POSITION_OP => cb::string(scope, USE_START_POSITION),
        USE_CUSTOM_POSITION_OP => cb::string(scope, USE_CUSTOM_POSITION),
        AUTO_LEGACY_OP => cb::string(scope, AUTO_LEGACY),
        NONE_LEGACY_OP => cb::string(scope, NONE_LEGACY),
        _ => return None,
    })
}

fn number_constant<'js>(scope: &Scope<'js>, operation: i32) -> Option<Val<'js>> {
    Some(match operation {
        MAP_SQUARE_OP => cb::num(scope, MAP_SQUARE),
        DEFAULT_CAMP_RADIUS_OP => cb::num(scope, DEFAULT_CAMP_RADIUS),
        DEFAULT_CHASE_RADIUS_OP => cb::num(scope, DEFAULT_CHASE_RADIUS),
        _ => return None,
    })
}

/// Frozen `resolveCampRadius` / `resolveChaseRadius` (`gatheringLocations.ts:55-63`):
/// `Math.max(2, Math.floor(raw))` where `raw` is the input when `input != null && Number.isFinite(input)`
/// (a finite primitive number) and otherwise the fallback, converted as `Math.floor` converts it.
fn resolve_radius<'js>(
    scope: &Scope<'js>,
    input: &Val<'js>,
    fallback: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let finite = input.as_f64().filter(|value| value.is_finite());
    let fallback = match finite {
        Some(_) => 0.0,
        None => cb::number(scope, fallback)?,
    };
    Ok(cb::num(
        scope,
        gather_locations::resolve_radius(finite, fallback),
    ))
}

/// Frozen `sameMapSquare`: strict level equality, then floor-divided x and z
/// chunks. Read only the fields reached before the frozen `&&` short circuit.
fn same_map_square<'js>(scope: &Scope<'js>, a: &Val<'js>, b: &Val<'js>) -> JsResult<'js, bool> {
    let a_level = cb::get(scope, a, "level")?;
    let b_level = cb::get(scope, b, "level")?;
    gather_locations::same_square_with(a_level.strict_equals(&b_level), |axis| {
        let coordinate = match axis {
            Axis::X => "x",
            Axis::Z => "z",
        };
        let a_chunk = floor_chunk(scope, a, coordinate)?;
        let b_chunk = floor_chunk(scope, b, coordinate)?;
        Ok(a_chunk.strict_equals(&b_chunk))
    })
}

fn floor_chunk<'js>(
    scope: &Scope<'js>,
    tile: &Val<'js>,
    coordinate: &str,
) -> JsResult<'js, Val<'js>> {
    let math = scope.global().get(scope, "Math")?;
    let floor = cb::get(scope, &math, "floor")?;
    let value = cb::get(scope, tile, coordinate)?;
    let map_square = cb::num(scope, MAP_SQUARE);
    let quotient = cb::div(scope, value, map_square)?;
    cb::call(scope, &floor, math, &[quotient], "floor")
}

/// Frozen `[...constants, ...table.map(location => location.name)]`.
pub(super) fn location_options<'js>(
    scope: &Scope<'js>,
    table: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let prefix = gather_locations::OPTION_PREFIX.map(|name| cb::string(scope, name));
    let output = scope.new_array_from(&prefix)?;
    let map = cb::get(scope, table, "map")?;
    let map_callback = scope
        .new_fn(|scope, args| cb::get(scope, &args.get(scope, 0), "name"))?
        .into_val();
    let mapped = cb::call(scope, &map, table.clone(), &[map_callback], "map")?;
    let iterator = cb::ForOf::open(scope, mapped, "location options")?;
    let mut index = prefix.len();
    while let Some(value) = iterator.step(scope)? {
        let append = output.set(scope, index, value);
        iterator.body(scope, append)?;
        index += 1;
    }
    Ok(output.into_val())
}

/// Frozen `loc?.boothName ?? DEFAULT_BOOTH_NAME` and `loc?.boothOp ?? ...`.
fn booth_fields<'js>(scope: &Scope<'js>, location: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let name = if location.is_null_or_undefined() {
        None
    } else {
        let value = cb::get(scope, location, "boothName")?;
        (!value.is_null_or_undefined()).then_some(value)
    };
    let booth_name = gather_locations::booth_name(name, |default| cb::string(scope, default));
    let op = if location.is_null_or_undefined() {
        None
    } else {
        let value = cb::get(scope, location, "boothOp")?;
        (!value.is_null_or_undefined()).then_some(value)
    };
    let booth_op = gather_locations::booth_op(op, |default| cb::string(scope, default));
    cb::object(scope, &[("boothName", booth_name), ("boothOp", booth_op)])
}

/// Frozen `setting.trim().toLowerCase()` and its aliases, pool, stable rank,
/// or first exact name match. A found row is returned as its original JS value.
pub(super) fn resolve_gathering_location<'js>(
    scope: &Scope<'js>,
    setting: &Val<'js>,
    start_tile: Val<'js>,
    table: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let trim = cb::get(scope, setting, "trim")?;
    let trimmed = cb::call(scope, &trim, setting.clone(), &[], "trim")?;
    let to_lower_case = cb::get(scope, &trimmed, "toLowerCase")?;
    let normalized = cb::call(scope, &to_lower_case, trimmed, &[], "toLowerCase")?;

    let mode = resolution_mode(&normalized);
    let found = gather_locations::resolve_with(
        mode,
        &mut ForeignResolver {
            scope,
            start_tile,
            table,
            normalized,
        },
    )?;
    Ok(found.unwrap_or_else(|| scope.null()))
}

fn resolution_mode(normalized: &Val<'_>) -> Resolution {
    let Some(text) = normalized.as_rust_string() else {
        return Resolution::Named;
    };
    if text.encode_utf16().count() > gather_locations::MAX_ALIAS_LEN {
        return Resolution::Named;
    }
    gather_locations::resolution(|alias| text.encode_utf16().eq(alias.bytes().map(u16::from)))
}

fn filtered_same_square<'js>(
    scope: &Scope<'js>,
    table: &Val<'js>,
    start_tile: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let filter = cb::get(scope, table, "filter")?;
    let start_tile = RootVal::new(scope, start_tile.clone());
    let predicate = scope
        .new_fn(move |scope, args| {
            let spot = cb::get(scope, &args.get(scope, 0), "spot")?;
            let same = same_map_square(scope, &start_tile.open(scope), &spot)?;
            Ok(scope.bool(same))
        })?
        .into_val();
    cb::call(scope, &filter, table.clone(), &[predicate], "filter")
}

struct ForeignPool<'js> {
    rows: Val<'js>,
    index: f64,
}

struct ForeignResolver<'a, 'js> {
    scope: &'a Scope<'js>,
    start_tile: Val<'js>,
    table: Val<'js>,
    normalized: Val<'js>,
}

impl<'js> Resolver for ForeignResolver<'_, 'js> {
    type Pool = ForeignPool<'js>;
    type Row = Val<'js>;
    type Error = cb::Throw<'js>;

    fn pool(&mut self, local_only: bool) -> JsResult<'js, Self::Pool> {
        let rows = if local_only {
            filtered_same_square(self.scope, &self.table, &self.start_tile)?
        } else {
            self.table.clone()
        };
        Ok(ForeignPool { rows, index: 1.0 })
    }

    fn first(&mut self, pool: &mut Self::Pool) -> JsResult<'js, Option<(Self::Row, f64)>> {
        let length = cb::get(self.scope, &pool.rows, "length")?;
        if length.strict_equals(&cb::num(self.scope, 0.0)) {
            return Ok(None);
        }
        let row = cb::get_index(self.scope, &pool.rows, 0)?;
        let spot = cb::get(self.scope, &row, "spot")?;
        let distance = bank_distance(self.scope, &self.start_tile, &spot)?;
        Ok(Some((row, distance)))
    }

    fn next(
        &mut self,
        pool: &mut Self::Pool,
        prefer: impl FnOnce(f64) -> bool,
    ) -> JsResult<'js, ControlFlow<(), Option<Self::Row>>> {
        let scope = self.scope;
        let length = cb::get(scope, &pool.rows, "length")?;
        let index_value = cb::num(scope, pool.index);
        if !cb::lt(scope, index_value, length)? {
            return Ok(ControlFlow::Break(()));
        }
        let row = cb::get_index(scope, &pool.rows, pool.index as u32)?;
        let spot = cb::get(scope, &row, "spot")?;
        let distance = bank_distance(scope, &self.start_tile, &spot)?;
        let candidate = prefer(distance).then_some(row);
        pool.index += 1.0;
        Ok(ControlFlow::Continue(candidate))
    }

    fn find_named(&mut self) -> JsResult<'js, Option<Self::Row>> {
        find_named_row(self.scope, &self.table, &self.normalized)
    }
}

/// Read the frozen bankDistance operands in order. `sub` performs the engine's
/// ToPrimitive/ToNumeric, then the shared typed core applies `hypot` to both
/// deltas. No coordinate object or row is copied into a Rust collection.
fn bank_distance<'js>(scope: &Scope<'js>, from: &Val<'js>, bank: &Val<'js>) -> JsResult<'js, f64> {
    let bank_x = cb::get(scope, bank, "x")?;
    let from_x = cb::get(scope, from, "x")?;
    let dx = cb::sub(scope, bank_x, from_x)?;

    let bank_z = cb::get(scope, bank, "z")?;
    let from_z = cb::get(scope, from, "z")?;
    let dz = cb::sub(scope, bank_z, from_z)?;

    let dx = cb::number(scope, &dx)?;
    let dz = cb::number(scope, &dz)?;
    Ok(gather_locations::distance_delta(dx, dz))
}

fn find_named_row<'js>(
    scope: &Scope<'js>,
    table: &Val<'js>,
    normalized: &Val<'js>,
) -> JsResult<'js, Option<Val<'js>>> {
    let find = cb::get(scope, table, "find")?;
    let normalized = RootVal::new(scope, normalized.clone());
    let predicate = scope
        .new_fn(move |scope, args| {
            let name = cb::get(scope, &args.get(scope, 0), "name")?;
            let to_lower_case = cb::get(scope, &name, "toLowerCase")?;
            let lowered = cb::call(scope, &to_lower_case, name, &[], "toLowerCase")?;
            Ok(scope.bool(lowered.strict_equals(&normalized.open(scope))))
        })?
        .into_val();
    let found = cb::call(scope, &find, table.clone(), &[predicate], "find")?;
    Ok((!found.is_null_or_undefined()).then_some(found))
}
