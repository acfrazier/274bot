//! v1 `Firemaking` helpers (frozen `bot/api/firemaking/Firemaking.ts`) as one
//! native call each: `__rs2b0t_firemaking(op, ...args)`.
//!
//! - `localFirePlot(Tile, origin, half)`: the frozen `±half` box around the
//!   origin (half-width policy in [`script::economy::fire::plots::local_fire_half`]).
//! - `runInDir(from, plot, dir, occupied, walkable, canStep, cap)`: the frozen
//!   lane walk, calling the caller's `occupied.has`, `walkable(cur)` and
//!   `canStep(cur, next)` once per visited tile in the frozen order.
//! - `noLight*`: the `NoLightTiles` set held in Rust ([`script::economy::fire::plots`]); the JS
//!   instance passes only its slot.
//! - The pure parsing, log-level, spot-selection and local-plot helpers are
//!   native operations over the existing Firemaking/content facts.

mod burn_lane;

use super::callback_v8::{self as cb, get, not_impl, number, Callback, Flow, ForOf, JsResult};
use crate::runtime::v8_runtime::Runtime;
use burn_lane::{find_burn_lane, run_in_dir, tile_key, FindBurnLaneArgs, RunArgs};
use script::economy::fire::plots;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_firemaking", firemaking)
}

fn firemaking<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = run(scope, &args);
    cb::finish(scope, rv, result);
}

fn run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let op = args.get(0).to_rust_string_lossy(scope);
    match op.as_str() {
        "localFirePlot" | "expandLocalFirePlot" | "runInDir" | "findBurnLane" => {
            plot_op(scope, &op, args)
        }
        "burnModeOptions"
        | "parseBurnMode"
        | "logsForTree"
        | "firemakingLevelForLogs"
        | "shouldBurnFullLoad"
        | "resolveFireSpot"
        | "nearestFireSpot" => spot_op(scope, &op, args),
        _ => no_light_op(scope, &op, args),
    }
}

/// Plot operations: the local plot, its expansion, the lane walk and the burn lane search.
fn plot_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: &str,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match op {
        "localFirePlot" => local_fire_plot(scope, args.get(1), args.get(2), args.get(3)),
        "expandLocalFirePlot" => {
            expand_local_fire_plot(scope, args.get(1), args.get(2), args.get(3), args.get(4))
        }
        "runInDir" => run_in_dir_op(scope, args),
        "findBurnLane" => find_burn_lane(
            scope,
            FindBurnLaneArgs {
                tile_ctor: args.get(1),
                plot: args.get(2),
                here: args.get(3),
                occupied: args.get(4),
                want: args.get(5),
                walkable: args.get(6),
                can_step: args.get(7),
                directions: args.get(8),
            },
        ),
        _ => Err(not_impl(scope, "Firemaking")),
    }
}

/// Spot, mode and level queries over the burn and fire facts.
fn spot_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: &str,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match op {
        "burnModeOptions" => burn_mode_options(scope),
        "parseBurnMode" => parse_burn_mode(scope, args.get(1)),
        "logsForTree" => logs_for_tree(scope, args.get(1)),
        "firemakingLevelForLogs" => firemaking_level_for_logs(scope, args.get(1)),
        "shouldBurnFullLoad" => {
            should_burn_full_load(scope, args.get(1), args.get(2), args.get(3), args.get(4))
        }
        "resolveFireSpot" => resolve_fire_spot(scope, args.get(1), args.get(2)),
        _ => nearest_fire_spot(scope, args.get(1), args.get(2)),
    }
}

/// `runInDir(from, plot, dir, occupied, walkable, canStep, cap)`: the lane length.
fn run_in_dir_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let walkable = Callback::plain(scope, args.get(5), "walkable");
    let can_step = Callback::plain(scope, args.get(6), "canStep");
    let run = run_in_dir(
        scope,
        RunArgs {
            from: args.get(1),
            plot: args.get(2),
            dir: args.get(3),
            occupied: args.get(4),
            walkable,
            can_step,
            cap: args.get(7),
        },
    )?;
    Ok(cb::num(scope, run))
}

/// The `NoLightTiles` set held in Rust, one slot per JS instance.
fn no_light_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: &str,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match op {
        "noLightNew" => Ok(cb::num(scope, plots::no_light_new() as f64)),
        "noLightMerge" => no_light_merge(scope, args.get(1), args.get(2)),
        _ => no_light_slot_op(scope, op, args),
    }
}

/// The `NoLightTiles` operations on one slot: add, membership, size and clear.
fn no_light_slot_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: &str,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match op {
        "noLightAdd" | "noLightHas" => no_light_member_op(scope, op, args),
        "noLightSize" => {
            let slot = slot(scope, args.get(1))?;
            let size = plots::no_light_size(slot).ok_or_else(|| bad_slot(scope))?;
            Ok(cb::num(scope, size as f64))
        }
        "noLightClear" => {
            let slot = slot(scope, args.get(1))?;
            plots::no_light_clear(slot).ok_or_else(|| bad_slot(scope))?;
            Ok(v8::undefined(scope).into())
        }
        _ => Err(not_impl(scope, "Firemaking")),
    }
}

/// Adding a key to a slot, and testing membership of one.
fn no_light_member_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: &str,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let slot = slot(scope, args.get(1))?;
    let key = registry_key(scope, args.get(2))?;
    if op == "noLightAdd" {
        plots::no_light_add(slot, key).ok_or_else(|| bad_slot(scope))?;
        Ok(v8::undefined(scope).into())
    } else {
        let has = plots::no_light_has(slot, &key).ok_or_else(|| bad_slot(scope))?;
        Ok(v8::Boolean::new(scope, has).into())
    }
}

/// Frozen `localFirePlot(origin, half = 8)`:
///
/// ```text
/// const h = Math.max(2, Math.floor(half));
/// return { bank: new Tile(origin.x, origin.z, origin.level),
///          x0: origin.x - h, x1: origin.x + h, z0: origin.z - h, z1: origin.z + h };
/// ```
fn local_fire_plot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_class: v8::Local<'s, v8::Value>,
    origin: v8::Local<'s, v8::Value>,
    half: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let half = if half.is_undefined() {
        None
    } else {
        Some(number(scope, half)?)
    };
    let h = cb::num(scope, plots::local_fire_half(half));
    let x = get(scope, origin, "x")?;
    let z = get(scope, origin, "z")?;
    let level = get(scope, origin, "level")?;
    let bank = cb::construct(scope, tile_class, &[x, z, level], "Tile")?;
    let x = get(scope, origin, "x")?;
    let x0 = cb::sub(scope, x, h)?;
    let x = get(scope, origin, "x")?;
    let x1 = cb::add(scope, x, h)?;
    let z = get(scope, origin, "z")?;
    let z0 = cb::sub(scope, z, h)?;
    let z = get(scope, origin, "z")?;
    let z1 = cb::add(scope, z, h)?;
    cb::object(
        scope,
        &[
            ("bank", bank),
            ("x0", x0),
            ("x1", x1),
            ("z0", z0),
            ("z1", z1),
        ],
    )
}

fn normalized_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    trim_label: &'static str,
    lower_label: &'static str,
) -> JsResult<'s, String> {
    let trim = get(scope, value, "trim")?;
    let trimmed = Callback::method(trim, value, trim_label).call(scope, &[])?;
    let lowercase = get(scope, trimmed, "toLowerCase")?;
    let normalized = Callback::method(lowercase, trimmed, lower_label).call(scope, &[])?;
    if normalized.is_string() {
        cb::to_string(scope, normalized)
    } else {
        Ok(String::new())
    }
}

fn burn_mode_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let array = v8::Array::new(scope, plots::BURN_MODE_OPTIONS.len() as i32);
    for (index, mode) in plots::BURN_MODE_OPTIONS.iter().enumerate() {
        let value = cb::string(scope, mode);
        array
            .set_index(scope, index as u32, value)
            .ok_or_else(|| cb::type_error(scope, "Firemaking.burnModeOptions"))?;
    }
    Ok(array.into())
}

fn parse_burn_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    label: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let label = normalized_string(
        scope,
        label,
        "Firemaking.parseBurnMode.trim",
        "Firemaking.parseBurnMode.toLowerCase",
    )?;
    Ok(cb::string(scope, plots::parse_burn_mode(&label)))
}

fn logs_for_tree<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tree_name: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let tree_name = normalized_string(
        scope,
        tree_name,
        "Firemaking.logsForTree.trim",
        "Firemaking.logsForTree.toLowerCase",
    )?;
    Ok(cb::string(scope, plots::logs_for_tree(&tree_name)))
}

fn firemaking_level_for_logs<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    log_name: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let log_name = cb::to_string(scope, log_name)?;
    Ok(match plots::firemaking_level_for_logs(&log_name) {
        Some(level) => cb::num(scope, f64::from(level)),
        None => v8::undefined(scope).into(),
    })
}

fn should_burn_full_load<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    mode: v8::Local<'s, v8::Value>,
    inventory_full: v8::Local<'s, v8::Value>,
    log_count: v8::Local<'s, v8::Value>,
    has_tinderbox: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let chop_then_burn = cb::string(scope, "chop-then-burn");
    let mode_matches = mode.strict_equals(chop_then_burn);
    if !mode_matches || !cb::truthy(scope, inventory_full) {
        return Ok(v8::Boolean::new(scope, false).into());
    }
    let zero = cb::num(scope, 0.0);
    let log_count_positive = cb::gt(scope, log_count, zero)?;
    let has_tinderbox = cb::truthy(scope, has_tinderbox);
    let load = plots::BurnLoad {
        mode_matches,
        inventory_full: true,
        log_count_positive,
        has_tinderbox,
    };
    Ok(v8::Boolean::new(scope, load.burns()).into())
}

fn resolve_fire_spot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: v8::Local<'s, v8::Value>,
    fire_spots: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let name = normalized_string(
        scope,
        name,
        "Firemaking.resolveFireSpot.trim",
        "Firemaking.resolveFireSpot.toLowerCase",
    )?;
    let Some(spot) = plots::resolve_fire_spot(&name) else {
        return Ok(v8::null(scope).into());
    };
    let plot = get(scope, fire_spots, spot.name)?;
    let name = cb::string(scope, spot.name);
    cb::object(scope, &[("name", name), ("plot", plot)])
}

fn nearest_fire_spot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    from: v8::Local<'s, v8::Value>,
    fire_spots: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let x = get(scope, from, "x")?;
    let x = number(scope, x)?;
    let z = get(scope, from, "z")?;
    let z = number(scope, z)?;
    let Some(spot) = plots::nearest_fire_spot(x, z) else {
        return Ok(v8::null(scope).into());
    };
    let plot = get(scope, fire_spots, spot.name)?;
    let name = cb::string(scope, spot.name);
    cb::object(scope, &[("name", name), ("plot", plot)])
}

fn expand_local_fire_plot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_class: v8::Local<'s, v8::Value>,
    plot: v8::Local<'s, v8::Value>,
    grow_by: v8::Local<'s, v8::Value>,
    max_half: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let (center_x, center_z, half_x, half_z) = plot_box(scope, plot)?;
    let grow_by = if grow_by.is_undefined() {
        4.0
    } else {
        number(scope, grow_by)?
    };
    let next = plots::expanded_local_fire_half(half_x, half_z, grow_by);
    let max_half = if max_half.is_undefined() {
        cb::num(scope, 24.0)
    } else {
        max_half
    };
    let next_value = cb::num(scope, next);
    if cb::gt(scope, next_value, max_half)? {
        return Ok(v8::null(scope).into());
    }
    let bank = get(scope, plot, "bank")?;
    let level = get(scope, bank, "level")?;
    let x = cb::num(scope, center_x);
    let z = cb::num(scope, center_z);
    let origin = cb::object(scope, &[("x", x), ("z", z), ("level", level)])?;
    local_fire_plot(scope, tile_class, origin, next_value)
}

/// The floored center and floored half-spans of a plot record `{ x0, x1, z0, z1 }`,
/// as `(center_x, center_z, half_x, half_z)`.
fn plot_box<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    plot: v8::Local<'s, v8::Value>,
) -> JsResult<'s, (f64, f64, f64, f64)> {
    let x0 = get(scope, plot, "x0")?;
    let x1 = get(scope, plot, "x1")?;
    let z0 = get(scope, plot, "z0")?;
    let z1 = get(scope, plot, "z1")?;
    let two = cb::num(scope, 2.0);
    let center_x = axis_center(scope, x0, x1, two)?;
    let center_z = axis_center(scope, z0, z1, two)?;
    let half_x = axis_half(scope, x0, x1, two)?;
    let half_z = axis_half(scope, z0, z1, two)?;
    Ok((center_x, center_z, half_x, half_z))
}

/// `floor((low + high) / 2)` of one axis, in the frozen operation order.
fn axis_center<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    low: v8::Local<'s, v8::Value>,
    high: v8::Local<'s, v8::Value>,
    two: v8::Local<'s, v8::Value>,
) -> JsResult<'s, f64> {
    let sum = cb::add(scope, low, high)?;
    let middle = cb::div(scope, sum, two)?;
    Ok(number(scope, middle)?.floor())
}

/// `floor((high - low) / 2)` of one axis, in the frozen operation order.
fn axis_half<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    low: v8::Local<'s, v8::Value>,
    high: v8::Local<'s, v8::Value>,
    two: v8::Local<'s, v8::Value>,
) -> JsResult<'s, f64> {
    let span = cb::sub(scope, high, low)?;
    let half = cb::div(scope, span, two)?;
    Ok(number(scope, half)?.floor())
}

/// The registry key for a tile (the frozen `Set<string>` key).
fn registry_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    t: v8::Local<'s, v8::Value>,
) -> JsResult<'s, String> {
    let key = tile_key(scope, t)?;
    Ok(key.to_rust_string_lossy(scope))
}

fn slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, usize> {
    let slot = number(scope, value)?;
    if slot.is_finite() && slot >= 0.0 && slot.fract() == 0.0 {
        Ok(slot as usize)
    } else {
        Err(bad_slot(scope))
    }
}

fn bad_slot<'s>(scope: &mut v8::PinScope<'s, '_>) -> cb::Throw<'s> {
    not_impl(scope, "Firemaking.NoLightTiles")
}

/// Frozen `merge(occupied)`: `new Set(occupied)`, then every refused key.
fn no_light_merge<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    slot_value: v8::Local<'s, v8::Value>,
    occupied: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let slot = slot(scope, slot_value)?;
    let all = v8::Set::new(scope);
    if !occupied.is_null_or_undefined() {
        let keys = ForOf::open(scope, occupied, "occupied")?;
        loop {
            v8::escapable_handle_scope!(let scope, scope);
            let flow = merge_iteration(scope, &keys, all);
            if let Flow::Break(_) = cb::iteration(scope, flow)? {
                break;
            }
        }
    }
    let refused = plots::no_light_keys(slot).ok_or_else(|| bad_slot(scope))?;
    for key in refused {
        let key = cb::string(scope, &key);
        cb::catching(scope, |s| all.add(s, key))?;
    }
    Ok(all.into())
}

/// `all.add(key)` for one key of the caller's `occupied` iterable.
fn merge_iteration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    keys: &ForOf<'s>,
    all: v8::Local<'s, v8::Set>,
) -> JsResult<'s, Flow<'s>> {
    let Some(key) = keys.step(scope)? else {
        return Ok(Flow::Break(None));
    };
    let added = cb::catching(scope, |s| all.add(s, key));
    keys.body(scope, added)?;
    Ok(Flow::Continue(None))
}
