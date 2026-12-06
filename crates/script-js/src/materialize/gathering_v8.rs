//! V8 conversion for the shared typed gathering-location helpers.
//!
//! The shim only maps public names to this callback. Location rows remain
//! caller-owned V8 values, and each exported helper makes one native call.

use super::callback_v8::{self as cb, Flow, JsResult};
use crate::runtime::v8_runtime::Runtime;
use script::gather_locations::{
    self, Axis, Resolution, Resolver, AUTO_LEGACY, DEFAULT_BOOTH_NAME, DEFAULT_BOOTH_OP,
    DEFAULT_CAMP_RADIUS, DEFAULT_CHASE_RADIUS, MAP_SQUARE, NONE_LEGACY, USE_CLOSEST,
    USE_CUSTOM_POSITION, USE_START_POSITION,
};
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

fn gathering_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = dispatch(scope, &args);
    cb::finish(scope, rv, result);
}

fn dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let operation = args.get(0);
    if !operation.is_int32() {
        return Err(cb::not_impl(scope, "gathering location helper"));
    }
    match operation.int32_value(scope).unwrap_or(-1) {
        SAME_MAP_SQUARE => {
            let same = same_map_square(scope, args.get(1), args.get(2))?;
            Ok(v8::Boolean::new(scope, same).into())
        }
        LOCATION_OPTIONS => location_options(scope, args.get(1)),
        BOOTH_FIELDS => booth_fields(scope, args.get(1)),
        RESOLVE => resolve_gathering_location(scope, args.get(1), args.get(2), args.get(3)),
        RESOLVE_CAMP_RADIUS | RESOLVE_CHASE_RADIUS => {
            resolve_radius(scope, args.get(1), args.get(2))
        }
        other => match constant(scope, other) {
            Some(value) => Ok(value),
            None => Err(cb::not_impl(scope, "gathering location helper")),
        },
    }
}

/// The helper operations that take no argument: their frozen constants.
fn constant<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    operation: i32,
) -> Option<v8::Local<'s, v8::Value>> {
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

fn text_constant<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    operation: i32,
) -> Option<v8::Local<'s, v8::Value>> {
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

fn number_constant<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    operation: i32,
) -> Option<v8::Local<'s, v8::Value>> {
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
fn resolve_radius<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    input: v8::Local<'s, v8::Value>,
    fallback: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let finite = input
        .is_number()
        .then(|| input.number_value(scope))
        .flatten()
        .filter(|value| value.is_finite());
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
fn same_map_square<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    a: v8::Local<'s, v8::Value>,
    b: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    let a_level = cb::get(scope, a, "level")?;
    let b_level = cb::get(scope, b, "level")?;
    gather_locations::same_square_with(a_level.strict_equals(b_level), |axis| {
        let coordinate = match axis {
            Axis::X => "x",
            Axis::Z => "z",
        };
        let a_chunk = floor_chunk(scope, a, coordinate)?;
        let b_chunk = floor_chunk(scope, b, coordinate)?;
        Ok(a_chunk.strict_equals(b_chunk))
    })
}

fn floor_chunk<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile: v8::Local<'s, v8::Value>,
    coordinate: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    let math = cb::get(scope, global.into(), "Math")?;
    let floor = cb::get(scope, math, "floor")?;
    let value = cb::get(scope, tile, coordinate)?;
    let map_square = cb::num(scope, MAP_SQUARE);
    let quotient = cb::div(scope, value, map_square)?;
    cb::call(scope, floor, math, &[quotient], "floor")
}

/// Frozen `[...constants, ...table.map(location => location.name)]`.
pub(super) fn location_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    table: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let prefix = gather_locations::OPTION_PREFIX.map(|name| cb::string(scope, name));
    let output = v8::Array::new_with_elements(scope, &prefix);
    let map = cb::get(scope, table, "map")?;
    let map_callback = map_name_function(scope)?;
    let mapped = cb::call(scope, map, table, &[map_callback], "map")?;
    let iterator = cb::ForOf::open(scope, mapped, "location options")?;
    let mut index = prefix.len() as u32;

    loop {
        let flow = {
            v8::escapable_handle_scope!(let inner, scope);
            let flow = match iterator.step(inner) {
                Ok(Some(value)) => Ok(Flow::Continue(Some(value))),
                Ok(None) => Ok(Flow::Break(None)),
                Err(error) => Err(error),
            };
            cb::iteration(inner, flow)
        }?;
        match flow {
            Flow::Continue(Some(value)) => {
                if index == u32::MAX {
                    let error = cb::type_error(scope, "gathering options exceed V8 array length");
                    return iterator.body(scope, Err(error));
                }
                let append = append_option(scope, &output, index, value);
                iterator.body(scope, append)?;
                index += 1;
            }
            Flow::Break(_) => break,
            Flow::Continue(None) => unreachable!("gathering spread yielded no value"),
        }
    }
    Ok(output.into())
}

/// The `(location) => location.name` callback handed to `table.map`.
fn map_name_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let Some(map_callback) = v8::Function::builder(map_name_callback).build(scope) else {
        return Err(cb::type_error(
            scope,
            "could not create gathering map callback",
        ));
    };
    Ok(map_callback.into())
}

/// Store one option at `index` of `output`.
fn append_option<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    output: &v8::Local<'s, v8::Array>,
    index: u32,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    match cb::catching(scope, |s| output.set_index(s, index, value)) {
        Ok(true) => Ok(()),
        Ok(false) => Err(cb::type_error(scope, "could not append gathering option")),
        Err(error) => Err(error),
    }
}

fn map_name_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = cb::get(scope, args.get(0), "name");
    cb::finish(scope, rv, result);
}

/// Frozen `loc?.boothName ?? DEFAULT_BOOTH_NAME` and `loc?.boothOp ?? ...`.
fn booth_fields<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    location: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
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
/// or first exact name match. A found row is returned as its original V8 value.
pub(super) fn resolve_gathering_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    setting: v8::Local<'s, v8::Value>,
    start_tile: v8::Local<'s, v8::Value>,
    table: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let trim = cb::get(scope, setting, "trim")?;
    let trimmed = cb::call(scope, trim, setting, &[], "trim")?;
    let to_lower_case = cb::get(scope, trimmed, "toLowerCase")?;
    let normalized = cb::call(scope, to_lower_case, trimmed, &[], "toLowerCase")?;

    let mode = resolution_mode(scope, normalized);
    let found = gather_locations::resolve_with(
        mode,
        &mut ForeignResolver {
            scope,
            start_tile,
            table,
            normalized,
        },
    )?;
    Ok(found.unwrap_or_else(|| v8::null(scope).into()))
}

fn resolution_mode(scope: &mut v8::PinScope, normalized: v8::Local<v8::Value>) -> Resolution {
    let Ok(text) = v8::Local::<v8::String>::try_from(normalized) else {
        return Resolution::Named;
    };
    let length = text.length();
    if length > gather_locations::MAX_ALIAS_LEN {
        return Resolution::Named;
    }
    let mut units = [0_u16; gather_locations::MAX_ALIAS_LEN];
    let units = &mut units[..length];
    text.write_v2(scope, 0, units, v8::WriteFlags::empty());
    gather_locations::resolution(|alias| units.iter().copied().eq(alias.bytes().map(u16::from)))
}

fn filtered_same_square<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    table: v8::Local<'s, v8::Value>,
    start_tile: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let filter = cb::get(scope, table, "filter")?;
    let Some(predicate) = v8::Function::builder(filter_same_square_callback)
        .data(start_tile)
        .build(scope)
    else {
        return Err(cb::type_error(
            scope,
            "could not create gathering filter callback",
        ));
    };
    let predicate: v8::Local<v8::Value> = predicate.into();
    cb::call(scope, filter, table, &[predicate], "filter")
}

fn filter_same_square_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let location = args.get(0);
        let spot = cb::get(scope, location, "spot")?;
        let same = same_map_square(scope, args.data(), spot)?;
        Ok(v8::Boolean::new(scope, same).into())
    })();
    cb::finish(scope, rv, result);
}

struct ForeignPool<'s> {
    rows: v8::Local<'s, v8::Value>,
    index: f64,
}

struct ForeignResolver<'a, 's, 'i> {
    scope: &'a mut v8::PinScope<'s, 'i>,
    start_tile: v8::Local<'s, v8::Value>,
    table: v8::Local<'s, v8::Value>,
    normalized: v8::Local<'s, v8::Value>,
}

impl<'s> Resolver for ForeignResolver<'_, 's, '_> {
    type Pool = ForeignPool<'s>;
    type Row = v8::Local<'s, v8::Value>;
    type Error = cb::Throw<'s>;

    fn pool(&mut self, local_only: bool) -> JsResult<'s, Self::Pool> {
        let rows = if local_only {
            filtered_same_square(self.scope, self.table, self.start_tile)?
        } else {
            self.table
        };
        Ok(ForeignPool { rows, index: 1.0 })
    }

    fn first(&mut self, pool: &mut Self::Pool) -> JsResult<'s, Option<(Self::Row, f64)>> {
        let length = cb::get(self.scope, pool.rows, "length")?;
        if length.strict_equals(cb::num(self.scope, 0.0)) {
            return Ok(None);
        }
        let row = cb::get_index(self.scope, pool.rows, 0)?;
        let spot = cb::get(self.scope, row, "spot")?;
        let distance = bank_distance(self.scope, self.start_tile, spot)?;
        Ok(Some((row, distance)))
    }

    fn next(
        &mut self,
        pool: &mut Self::Pool,
        prefer: impl FnOnce(f64) -> bool,
    ) -> JsResult<'s, ControlFlow<(), Option<Self::Row>>> {
        v8::escapable_handle_scope!(let inner, self.scope);
        let result = (|| {
            let length = cb::get(inner, pool.rows, "length")?;
            let index_value = cb::num(inner, pool.index);
            if !cb::lt(inner, index_value, length)? {
                return Ok(Flow::Break(None));
            }
            let row = cb::get_index(inner, pool.rows, pool.index as u32)?;
            let spot = cb::get(inner, row, "spot")?;
            let distance = bank_distance(inner, self.start_tile, spot)?;
            Ok(Flow::Continue(prefer(distance).then_some(row)))
        })();
        match cb::iteration(inner, result)? {
            Flow::Continue(candidate) => {
                pool.index += 1.0;
                Ok(ControlFlow::Continue(candidate))
            }
            Flow::Break(_) => Ok(ControlFlow::Break(())),
        }
    }

    fn find_named(&mut self) -> JsResult<'s, Option<Self::Row>> {
        find_named_row(self.scope, self.table, self.normalized)
    }
}

/// Read the frozen bankDistance operands in order. `sub` performs V8
/// ToPrimitive/ToNumeric, then the shared typed core applies `hypot` to both
/// deltas. No coordinate object or row is copied into a Rust collection.
fn bank_distance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    from: v8::Local<'s, v8::Value>,
    bank: v8::Local<'s, v8::Value>,
) -> JsResult<'s, f64> {
    let bank_x = cb::get(scope, bank, "x")?;
    let from_x = cb::get(scope, from, "x")?;
    let dx = cb::sub(scope, bank_x, from_x)?;

    let bank_z = cb::get(scope, bank, "z")?;
    let from_z = cb::get(scope, from, "z")?;
    let dz = cb::sub(scope, bank_z, from_z)?;

    let dx = cb::number(scope, dx)?;
    let dz = cb::number(scope, dz)?;
    Ok(gather_locations::distance_delta(dx, dz))
}

fn find_named_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    table: v8::Local<'s, v8::Value>,
    normalized: v8::Local<'s, v8::Value>,
) -> JsResult<'s, Option<v8::Local<'s, v8::Value>>> {
    let find = cb::get(scope, table, "find")?;
    let Some(predicate) = v8::Function::builder(find_named_callback)
        .data(normalized)
        .build(scope)
    else {
        return Err(cb::type_error(
            scope,
            "could not create gathering find callback",
        ));
    };
    let predicate: v8::Local<v8::Value> = predicate.into();
    let found = cb::call(scope, find, table, &[predicate], "find")?;
    Ok((!found.is_null_or_undefined()).then_some(found))
}

fn find_named_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = (|| {
        let name = cb::get(scope, args.get(0), "name")?;
        let to_lower_case = cb::get(scope, name, "toLowerCase")?;
        let lowered = cb::call(scope, to_lower_case, name, &[], "toLowerCase")?;
        Ok(v8::Boolean::new(scope, lowered.strict_equals(args.data())).into())
    })();
    cb::finish(scope, rv, result);
}
