//! World readers: scene projection, the local and world tile conversions, the
//! collision and walk path reads, the bank state and the run controls.

use super::*;
mod locs;
pub(super) use self::locs::*;

pub(super) fn walk_to_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    lx: v8::Local<'s, v8::Value>,
    lz: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let (Some(lx), Some(lz)) = (js_i32(scope, lx)?, js_i32(scope, lz)?) else {
        return Ok(json_null(scope));
    };
    let reach = property(scope, snapshot, "reach")?;
    if !bool_property(scope, reach, "available")? {
        return Ok(json_null(scope));
    }
    let field = |scope: &mut v8::PinScope<'s, '_>, key: &str| -> Result<Option<i32>, String> {
        let value = property(scope, reach, key)?;
        js_i32(scope, value)
    };
    let (Some(base_x), Some(base_z), Some(level), Some(width), Some(height)) = (
        field(scope, "base_x")?,
        field(scope, "base_z")?,
        field(scope, "level")?,
        field(scope, "width")?,
        field(scope, "height")?,
    ) else {
        return Ok(json_null(scope));
    };
    if width <= 0 || height <= 0 || lx < 0 || lz < 0 || lx >= width || lz >= height {
        return Ok(json_null(scope));
    }
    let (Some(x), Some(z)) = (base_x.checked_add(lx), base_z.checked_add(lz)) else {
        return Ok(json_null(scope));
    };
    let items = [x, z, level].map(|value| v8::Integer::new(scope, value).into());
    Ok(v8::Array::new_with_elements(scope, &items).into())
}

/// Raise this isolate's projection demand (read by the slot publisher).
pub(super) fn request_projection(scope: &mut v8::PinScope<'_, '_>) -> Result<(), String> {
    crate::runtime::v8_runtime::slot::<Arc<AtomicBool>>(scope)
        .ok_or_else(|| "loc projection interest is not installed".to_string())?
        .store(true, Ordering::Release);
    Ok(())
}

pub(super) fn snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let context = scope.get_current_context();
    let global: v8::Local<v8::Value> = context.global(scope).into();
    let host = property(scope, global, "__rs2b0t_host")?;
    property(scope, host, "snapshot")
}

pub(super) fn npc_box<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    index: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(index) = js_i32(scope, index)? else {
        return Ok(v8::null(scope).into());
    };
    let Some(points) = npc_box_points(scope, snapshot, index)? else {
        return Ok(v8::null(scope).into());
    };
    let Some(corners) = box_corner_points(scope, points)? else {
        return Ok(v8::null(scope).into());
    };
    Ok(corners.into())
}

/// The eight box points of the NPC with `index`, when the row has exactly eight.
fn npc_box_points<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    index: i32,
) -> Result<Option<v8::Local<'s, v8::Array>>, String> {
    if index < 0 {
        return Ok(None);
    }
    let rows = property(scope, snapshot, "npc_boxes")?;
    let Some(rows) = array(rows) else {
        return Ok(None);
    };
    let mut found = None;
    for at in 0..rows.length() {
        let row = rows
            .get_index(scope, at)
            .ok_or_else(|| PENDING.to_string())?;
        if object_i32(scope, row, "index")? == Some(index) {
            found = Some(row);
            break;
        }
    }
    let Some(row) = found else {
        return Ok(None);
    };
    let points = property(scope, row, "points")?;
    let Some(points) = array(points) else {
        return Ok(None);
    };
    if points.length() != 8 {
        return Ok(None);
    }
    Ok(Some(points))
}

/// The eight corner `Point` objects of a box, or `None` when a corner has no `x` or `y`.
fn box_corner_points<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    points: v8::Local<'s, v8::Array>,
) -> Result<Option<v8::Local<'s, v8::Array>>, String> {
    let output = v8::Array::new(scope, 8);
    for at in 0..8 {
        let point = points
            .get_index(scope, at)
            .ok_or_else(|| PENDING.to_string())?;
        let Some(x) = object_i32(scope, point, "x")? else {
            return Ok(None);
        };
        let Some(y) = object_i32(scope, point, "y")? else {
            return Ok(None);
        };
        let p = new_object(scope, ClientAdapterObjectShape::Point)?;
        set_i32(scope, p, "x", x);
        set_i32(scope, p, "y", y);
        output
            .set_index(scope, at, p.into())
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(Some(output))
}

pub(super) fn self_face_entity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let kind = number_property(scope, snapshot, "self_target_kind", 0)?;
    let index = number_property(scope, snapshot, "self_target_index", -1)?;
    let kind = kind.int32_value(scope).unwrap_or(0);
    let index = index.int32_value(scope).unwrap_or(-1);
    let face = match kind {
        1 => index,
        2 => index.saturating_add(32_768),
        _ => -1,
    };
    Ok(v8::Integer::new(scope, face).into())
}

pub(super) fn camera_yaw<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let yaw = object_i32(scope, snapshot, "camera_yaw")?.unwrap_or(0) & 0x7ff;
    Ok(v8::Integer::new(scope, yaw).into())
}

pub(super) fn bank_snapshot_ready<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let open = bool_property(scope, snapshot, "bank_loaded")?;
    let component = object_i32(scope, facts, "bank_com_id")?.unwrap_or(-1);
    Ok(v8::Boolean::new(scope, open && component >= 0).into())
}

pub(super) fn bank_side_snapshot_ready<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let ready = bool_property(scope, snapshot, "bank_side_ready")?;
    let side = object_i32(scope, snapshot, "side_modal_id")?.unwrap_or(-1);
    Ok(v8::Boolean::new(scope, ready && side >= 0).into())
}

pub(super) fn bank_snapshot_generation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let component = object_i32(scope, facts, "bank_com_id")?.unwrap_or(-1);
    let open = bool_property(scope, snapshot, "bank_open")?;
    let generation = object_i32(scope, snapshot, "bank_snapshot_generation")?.unwrap_or(-1);
    Ok(v8::Integer::new(
        scope,
        if component >= 0 && open {
            generation
        } else {
            -1
        },
    )
    .into())
}

pub(super) fn run_controls<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let on = object_i32(scope, facts, "run_on_com_id")?.unwrap_or(-1);
    let off = object_i32(scope, facts, "run_off_com_id")?.unwrap_or(-1);
    if on < 0 || off < 0 {
        return Ok(v8::null(scope).into());
    }
    let result = new_object(scope, ClientAdapterObjectShape::RunControls)?;
    set_i32(scope, result, "onComId", on);
    set_i32(scope, result, "offComId", off);
    Ok(result.into())
}

pub(super) fn map_build_base<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if !bool_property(scope, facts, "attached")? {
        return Ok(v8::null(scope).into());
    }
    let base = property(scope, facts, "map_build_base")?;
    let Some(x) = object_i32(scope, base, "x")? else {
        return Ok(v8::null(scope).into());
    };
    let Some(z) = object_i32(scope, base, "z")? else {
        return Ok(v8::null(scope).into());
    };
    let result = new_object(scope, ClientAdapterObjectShape::MapBuildBase)?;
    set_i32(scope, result, "x", x);
    set_i32(scope, result, "z", z);
    Ok(result.into())
}

pub(super) fn to_world<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    x: v8::Local<'s, v8::Value>,
    z: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if !bool_property(scope, facts, "attached")? {
        return Ok(v8::null(scope).into());
    }
    let Some(x) = js_i32(scope, x)? else {
        return Ok(v8::null(scope).into());
    };
    let Some(z) = js_i32(scope, z)? else {
        return Ok(v8::null(scope).into());
    };
    let base = property(scope, facts, "map_build_base")?;
    let Some(base_x) = object_i32(scope, base, "x")? else {
        return Ok(v8::null(scope).into());
    };
    let Some(base_z) = object_i32(scope, base, "z")? else {
        return Ok(v8::null(scope).into());
    };
    let here = property(scope, snapshot, "here")?;
    let level = object_i32(scope, here, "level")?.unwrap_or(0);
    tile_object(
        scope,
        base_x.saturating_add(x),
        base_z.saturating_add(z),
        level,
    )
}

pub(super) fn to_local<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    x: v8::Local<'s, v8::Value>,
    z: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some((x, z, base_x, base_z)) = attached_offset_inputs(scope, facts, x, z)? else {
        return Ok(v8::null(scope).into());
    };
    let lx = x - base_x;
    let lz = z - base_z;
    if !(0..104).contains(&lx) || !(0..104).contains(&lz) {
        return Ok(v8::null(scope).into());
    }
    let result = new_object(scope, ClientAdapterObjectShape::LocalTile)?;
    set_i32(scope, result, "lx", lx);
    set_i32(scope, result, "lz", lz);
    Ok(result.into())
}

/// The attached client's tile inputs and its build base: `(x, z, base_x, base_z)`, or `None`
/// when detached or a value is not a number.
fn attached_offset_inputs<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    x: v8::Local<'s, v8::Value>,
    z: v8::Local<'s, v8::Value>,
) -> Result<Option<(i32, i32, i32, i32)>, String> {
    if !bool_property(scope, facts, "attached")? {
        return Ok(None);
    }
    let Some(x) = js_i32(scope, x)? else {
        return Ok(None);
    };
    let Some(z) = js_i32(scope, z)? else {
        return Ok(None);
    };
    let base = property(scope, facts, "map_build_base")?;
    let Some(base_x) = object_i32(scope, base, "x")? else {
        return Ok(None);
    };
    let Some(base_z) = object_i32(scope, base, "z")? else {
        return Ok(None);
    };
    Ok(Some((x, z, base_x, base_z)))
}

/// Reference `ClientAdapter.reader.locReachable(x, z, size = 2)`: tests whether
/// the local player's tile can operate a `size x size` footprint at `(x, z)`
/// against the scene collision flags. Returns `true` when detached or when the
/// player/target/collision grid is unavailable (matching upstream).
pub(super) fn loc_reachable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    x: v8::Local<'s, v8::Value>,
    z: v8::Local<'s, v8::Value>,
    size: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some((to_x, to_z, base_x, base_z)) = attached_offset_inputs(scope, facts, x, z)? else {
        return Ok(v8::Boolean::new(scope, true).into());
    };
    let here = property(scope, snapshot, "here")?;
    let (Some(me_x), Some(me_z)) = (object_i32(scope, here, "x")?, object_i32(scope, here, "z")?)
    else {
        return Ok(v8::Boolean::new(scope, true).into());
    };
    let level = object_i32(scope, here, "level")?.unwrap_or(0);
    let (from_lx, from_lz) = (me_x - base_x, me_z - base_z);
    let (to_lx, to_lz) = (to_x - base_x, to_z - base_z);
    if !(0..104).contains(&from_lx)
        || !(0..104).contains(&from_lz)
        || !(0..104).contains(&to_lx)
        || !(0..104).contains(&to_lz)
    {
        return Ok(v8::Boolean::new(scope, true).into());
    }
    let Some((collision, width, height)) = available_collision(scope, snapshot)? else {
        return Ok(v8::Boolean::new(scope, true).into());
    };
    let flag_val = collision_value(scope, collision, width, height, (from_lx, from_lz))?;
    let Some(flags) = js_i32(scope, flag_val)? else {
        return Ok(v8::Boolean::new(scope, true).into());
    };
    let size = if size.is_undefined() {
        2
    } else {
        js_i32(scope, size)?.unwrap_or(0)
    };
    let Ok(side) = u8::try_from(size) else {
        return Ok(v8::Boolean::new(scope, false).into());
    };
    let reachable = api::query::loc_approach::LocApproach {
        width: side,
        length: side,
        blocked_sides: 0,
    }
    .can_operate(
        api::snapshot::WorldTile {
            x: to_lx,
            z: to_lz,
            level,
        },
        api::snapshot::WorldTile {
            x: from_lx,
            z: from_lz,
            level,
        },
        flags,
    );
    Ok(v8::Boolean::new(scope, reachable).into())
}

/// Validate `actions.woodcutBatchRaw(knife, carrier, loc, op, makeOne = 8889)`
/// and return the 11 integer packet fields `[knife_id, knife_slot, knife_com_id,
/// carrier_id, carrier_slot, carrier_com_id, loc_id, loc_x, loc_z, loc_op, make_one]`,
/// or `null` when detached or any input is invalid.
pub(super) fn woodcut_batch_raw<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    args: [v8::Local<'s, v8::Value>; 5],
) -> Result<v8::Local<'s, v8::Value>, String> {
    if !bool_property(scope, facts, "attached")? {
        return Ok(json_null(scope));
    }
    let [knife, carrier, loc, op_val, make_one_val] = args;
    let Some((knife_id, knife_slot, knife_com_id)) = read_item_triplet(scope, knife)? else {
        return Ok(json_null(scope));
    };
    let Some((carrier_id, carrier_slot, carrier_com_id)) = read_item_triplet(scope, carrier)?
    else {
        return Ok(json_null(scope));
    };
    let Some((loc_id, loc_x, loc_z, loc_op)) = read_loc_op_tuple(scope, loc, op_val)? else {
        return Ok(json_null(scope));
    };
    let make_one = if make_one_val.is_undefined() {
        8889
    } else {
        let Some(value) = js_i32(scope, make_one_val)? else {
            return Ok(json_null(scope));
        };
        value
    };
    if !(0..=65535).contains(&make_one) {
        return Ok(json_null(scope));
    }
    let fields = [
        knife_id,
        knife_slot,
        knife_com_id,
        carrier_id,
        carrier_slot,
        carrier_com_id,
        loc_id,
        loc_x,
        loc_z,
        loc_op,
        make_one,
    ]
    .map(|value| v8::Integer::new(scope, value).into());
    Ok(v8::Array::new_with_elements(scope, &fields).into())
}

fn read_item_triplet<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: v8::Local<'s, v8::Value>,
) -> Result<Option<(i32, i32, i32)>, String> {
    let (Some(id), Some(slot), Some(com_id)) = (
        object_i32(scope, item, "id")?,
        object_i32(scope, item, "slot")?,
        object_i32(scope, item, "comId")?,
    ) else {
        return Ok(None);
    };
    if !(0..=65535).contains(&id) || !(0..=65535).contains(&slot) || !(0..=65535).contains(&com_id)
    {
        return Ok(None);
    }
    Ok(Some((id, slot, com_id)))
}

fn read_loc_op_tuple<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    loc: v8::Local<'s, v8::Value>,
    op_val: v8::Local<'s, v8::Value>,
) -> Result<Option<(i32, i32, i32, i32)>, String> {
    let (Some(id), Some(x), Some(z)) = (
        object_i32(scope, loc, "id")?,
        object_i32(scope, loc, "x")?,
        object_i32(scope, loc, "z")?,
    ) else {
        return Ok(None);
    };
    if !(0..=65535).contains(&id) || !(0..=65535).contains(&x) || !(0..=65535).contains(&z) {
        return Ok(None);
    }
    let Some(op_str) = op_val
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
    else {
        return Ok(None);
    };
    let ops = property(scope, loc, "ops")?;
    let Some(ops) = array(ops) else {
        return Ok(None);
    };
    let limit = ops.length().min(5);
    for idx in 0..limit {
        let Some(entry) = ops.get_index(scope, idx) else {
            continue;
        };
        if entry.is_null() || entry.is_undefined() {
            continue;
        }
        if let Some(s) = entry.to_string(scope) {
            if s.to_rust_string_lossy(scope).eq_ignore_ascii_case(&op_str) {
                return Ok(Some((id, x, z, idx as i32 + 1)));
            }
        }
    }
    Ok(None)
}

pub(super) fn collision_flags<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    lx: v8::Local<'s, v8::Value>,
    lz: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if !bool_property(scope, facts, "attached")? {
        return Ok(v8::null(scope).into());
    }
    let Some(lx) = js_i32(scope, lx)? else {
        return Ok(v8::null(scope).into());
    };
    let Some(lz) = js_i32(scope, lz)? else {
        return Ok(v8::null(scope).into());
    };
    let Some((collision, width, height)) = available_collision(scope, snapshot)? else {
        return Ok(v8::null(scope).into());
    };
    collision_value(scope, collision, width, height, (lx, lz))
}

/// The collision grid of the snapshot as `(collision, width, height)`, when it is available.
fn available_collision<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<Option<(v8::Local<'s, v8::Value>, i32, i32)>, String> {
    let collision = property(scope, snapshot, "collision")?;
    if !bool_property(scope, collision, "available")? {
        return Ok(None);
    }
    let width = object_i32(scope, collision, "width")?.unwrap_or(0);
    let height = object_i32(scope, collision, "height")?.unwrap_or(0);
    Ok(Some((collision, width, height)))
}

/// The collision flag at `(lx, lz)` of an in-range grid cell, or `null`.
fn collision_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    collision: v8::Local<'s, v8::Value>,
    width: i32,
    height: i32,
    (lx, lz): (i32, i32),
) -> Result<v8::Local<'s, v8::Value>, String> {
    if lx < 0 || lz < 0 || lx >= width || lz >= height {
        return Ok(v8::null(scope).into());
    }
    let flags = property(scope, collision, "flags")?;
    if flags.is_null() || flags.is_undefined() {
        return Ok(v8::null(scope).into());
    }
    let Some(index) = u32::try_from(i64::from(lx) * i64::from(height) + i64::from(lz)).ok() else {
        return Ok(v8::null(scope).into());
    };
    flag_at(scope, flags, index)
}

/// Calls the grid's `at(index)` and returns its value when it is a number, else `null`.
fn flag_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    flags: v8::Local<'s, v8::Value>,
    index: u32,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let at = property(scope, flags, "at")?;
    let Ok(at) = v8::Local::<v8::Function>::try_from(at) else {
        return Ok(v8::null(scope).into());
    };
    let index = v8::Integer::new_from_unsigned(scope, index);
    let Some(value) = at.call(scope, flags, &[index.into()]) else {
        return Err(PENDING.to_string());
    };
    if value.is_number() {
        Ok(value)
    } else {
        Ok(v8::null(scope).into())
    }
}

pub(super) fn last_walk_path_world<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if !bool_property(scope, facts, "attached")? {
        return Ok(empty_array(scope).into());
    }
    let path = property(scope, facts, "last_walk_path_local")?;
    let Some(path) = array(path) else {
        return Ok(empty_array(scope).into());
    };
    if path.length() == 0 {
        return Ok(empty_array(scope).into());
    }
    let (base_x, base_z, level) = walk_path_frame(scope, facts, snapshot)?;
    Ok(walk_path_tiles(scope, path, base_x, base_z, level)?.into())
}

/// The walk path's build base and level: the server tile's level, else the here level, else 0.
fn walk_path_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<(i32, i32, i32), String> {
    let base = property(scope, facts, "map_build_base")?;
    let base_x = object_i32(scope, base, "x")?.unwrap_or(0);
    let base_z = object_i32(scope, base, "z")?.unwrap_or(0);
    let server_tile = property(scope, facts, "server_tile")?;
    let here = property(scope, snapshot, "here")?;
    let here_level = object_i32(scope, here, "level")?;
    let level = object_i32(scope, server_tile, "level")?
        .or(here_level)
        .unwrap_or(0);
    Ok((base_x, base_z, level))
}

/// The world tiles of a flat local path of `x, z` pairs, from the build base.
fn walk_path_tiles<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    path: v8::Local<'s, v8::Array>,
    base_x: i32,
    base_z: i32,
    level: i32,
) -> Result<v8::Local<'s, v8::Array>, String> {
    let output = v8::Array::new(scope, (path.length() / 2) as i32);
    let mut at = 0;
    let mut index = 0;
    while index + 1 < path.length() {
        let x = path
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        let z = path
            .get_index(scope, index + 1)
            .ok_or_else(|| PENDING.to_string())?;
        let x = js_i32(scope, x)?.unwrap_or(0);
        let z = js_i32(scope, z)?.unwrap_or(0);
        let tile = tile_object(
            scope,
            base_x.saturating_add(x),
            base_z.saturating_add(z),
            level,
        )?;
        output
            .set_index(scope, at, tile)
            .ok_or_else(|| PENDING.to_string())?;
        at += 1;
        index += 2;
    }
    Ok(output)
}

pub(super) struct ProjectionContext<'s> {
    level: i32,
    camera_x: i32,
    camera_y: i32,
    camera_z: i32,
    sin_pitch: i32,
    cos_pitch: i32,
    sin_yaw: i32,
    cos_yaw: i32,
    heights: v8::Local<'s, v8::Value>,
    heights_above: v8::Local<'s, v8::Value>,
    link_below: v8::Local<'s, v8::Value>,
    locs: v8::Local<'s, v8::Value>,
}

pub(super) fn projection_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<Option<ProjectionContext<'s>>, String> {
    if !bool_property(scope, facts, "attached")? {
        return Ok(None);
    }
    let scene = property(scope, facts, "projection_scene")?;
    if !scene.is_object() || scene.is_null() || scene.is_undefined() {
        return Ok(None);
    }
    Ok(Some(ProjectionContext {
        level: object_i32(scope, scene, "level")?.unwrap_or(0),
        camera_x: object_i32(scope, scene, "camera_x")?.unwrap_or(0),
        camera_y: object_i32(scope, scene, "camera_y")?.unwrap_or(0),
        camera_z: object_i32(scope, scene, "camera_z")?.unwrap_or(0),
        sin_pitch: object_i32(scope, scene, "sin_pitch")?.unwrap_or(0),
        cos_pitch: object_i32(scope, scene, "cos_pitch")?.unwrap_or(0),
        sin_yaw: object_i32(scope, scene, "sin_yaw")?.unwrap_or(0),
        cos_yaw: object_i32(scope, scene, "cos_yaw")?.unwrap_or(0),
        heights: property(scope, scene, "heights")?,
        heights_above: property(scope, scene, "heights_above")?,
        link_below: property(scope, scene, "link_below")?,
        locs: property(scope, scene, "locs")?,
    }))
}

pub(super) fn world_tile_to_scene<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    x: v8::Local<'s, v8::Value>,
    z: v8::Local<'s, v8::Value>,
    u: v8::Local<'s, v8::Value>,
    v: v8::Local<'s, v8::Value>,
) -> Result<Option<(i32, i32)>, String> {
    let base = property(scope, facts, "map_build_base")?;
    let Some(base_x) = object_i32(scope, base, "x")? else {
        return Ok(None);
    };
    let Some(base_z) = object_i32(scope, base, "z")? else {
        return Ok(None);
    };
    let lx = js_number(scope, x)? - f64::from(base_x);
    let lz = js_number(scope, z)? - f64::from(base_z);
    if lx < 0.0 || lz < 0.0 || lx >= 104.0 || lz >= 104.0 {
        return Ok(None);
    }
    let u = if u.is_undefined() {
        0.5
    } else {
        js_number(scope, u)?
    };
    let v = if v.is_undefined() {
        0.5
    } else {
        js_number(scope, v)?
    };
    let scene_x = (lx as i32).wrapping_shl(7).wrapping_add(scene_fraction(u));
    let scene_z = (lz as i32).wrapping_shl(7).wrapping_add(scene_fraction(v));
    Ok(Some((scene_x, scene_z)))
}

pub(super) fn scene_fraction(value: f64) -> i32 {
    let clamped = if value.is_nan() {
        f64::NAN
    } else {
        value.clamp(0.0, 1.0)
    };
    (clamped * 128.0).floor().min(127.0) as i32
}

pub(super) fn overlay_pos_world<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    arguments: [v8::Local<'s, v8::Value>; 5],
    area_game: bool,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let [x, z, height, u, v] = arguments;
    let Some(context) = projection_context(scope, facts)? else {
        return Ok(v8::null(scope).into());
    };
    let Some((scene_x, scene_z)) = world_tile_to_scene(scope, facts, x, z, u, v)? else {
        return Ok(v8::null(scope).into());
    };
    let height = js_i32(scope, height)?.unwrap_or(0);
    let Some((x, y)) = project_scene_point(scope, &context, scene_x, scene_z, height, area_game)?
    else {
        return Ok(v8::null(scope).into());
    };
    point_object(scope, x, y)
}

pub(super) fn project_scene_point<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: &ProjectionContext<'s>,
    x: i32,
    z: i32,
    height: i32,
    area_game: bool,
) -> Result<Option<(i32, i32)>, String> {
    if !(128..=13_056).contains(&x) || !(128..=13_056).contains(&z) {
        return Ok(None);
    }
    let Some(ground_y) = projection_height_at(scope, context, x, z)? else {
        return Ok(None);
    };
    let y = ground_y.wrapping_sub(height);
    let dx = x.wrapping_sub(context.camera_x);
    let dy = y.wrapping_sub(context.camera_y);
    let dz = z.wrapping_sub(context.camera_z);
    let projected_x = dz
        .wrapping_mul(context.sin_yaw)
        .wrapping_add(dx.wrapping_mul(context.cos_yaw))
        >> 16;
    let depth_yaw = dz
        .wrapping_mul(context.cos_yaw)
        .wrapping_sub(dx.wrapping_mul(context.sin_yaw))
        >> 16;
    let projected_y = dy
        .wrapping_mul(context.cos_pitch)
        .wrapping_sub(depth_yaw.wrapping_mul(context.sin_pitch))
        >> 16;
    let depth = dy
        .wrapping_mul(context.sin_pitch)
        .wrapping_add(depth_yaw.wrapping_mul(context.cos_pitch))
        >> 16;
    if depth < 50 {
        return Ok(None);
    }
    let origin_offset = if area_game { 0 } else { 4 };
    let px = 256i32
        .wrapping_add(origin_offset)
        .wrapping_add(projected_x.wrapping_shl(9) / depth);
    let py = 167i32
        .wrapping_add(origin_offset)
        .wrapping_add(projected_y.wrapping_shl(9) / depth);
    Ok(Some((px, py)))
}

pub(super) fn projection_height_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: &ProjectionContext<'s>,
    x: i32,
    z: i32,
) -> Result<Option<i32>, String> {
    if !(0..=103).contains(&(x >> 7)) || !(0..=103).contains(&(z >> 7)) {
        return Ok(Some(0));
    }
    if !(0..=3).contains(&context.level) {
        return Ok(None);
    }
    let tile_x = x >> 7;
    let tile_z = z >> 7;
    let link_index = (tile_x * 104 + tile_z) as u32;
    let linked = context.level < 3
        && integer_at(scope, context.link_below, link_index)?.unwrap_or(0) & 1 != 0;
    let heights = if linked {
        context.heights_above
    } else {
        context.heights
    };
    let tile_local_x = x & 0x7f;
    let tile_local_z = z & 0x7f;
    let base = (tile_x * 105 + tile_z) as u32;
    let Some((h00, h10, h01, h11)) = corner_heights(scope, heights, base)? else {
        return Ok(None);
    };
    let y00 = (h00
        .wrapping_mul(128 - tile_local_x)
        .wrapping_add(h10.wrapping_mul(tile_local_x)))
        >> 7;
    let y11 = (h01
        .wrapping_mul(128 - tile_local_x)
        .wrapping_add(h11.wrapping_mul(tile_local_x)))
        >> 7;
    Ok(Some(
        y00.wrapping_mul(128 - tile_local_z)
            .wrapping_add(y11.wrapping_mul(tile_local_z))
            >> 7,
    ))
}

/// The four corner heights of a tile in the height grid, or `None` when one is missing.
fn corner_heights<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    heights: v8::Local<'s, v8::Value>,
    base: u32,
) -> Result<Option<(i32, i32, i32, i32)>, String> {
    let Some(h00) = integer_at(scope, heights, base)? else {
        return Ok(None);
    };
    let Some(h10) = integer_at(scope, heights, base + 105)? else {
        return Ok(None);
    };
    let Some(h01) = integer_at(scope, heights, base + 1)? else {
        return Ok(None);
    };
    let Some(h11) = integer_at(scope, heights, base + 106)? else {
        return Ok(None);
    };
    Ok(Some((h00, h10, h01, h11)))
}

pub(super) fn item_icon_pixels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    id: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(id) = attached_icon_id(scope, facts, id)? else {
        return Ok(v8::null(scope).into());
    };
    let Some(pixels) = client_adapter::snapshot::client_adapter_cache()
        .and_then(|cache| cache.item_icon_pixels(id))
    else {
        return Ok(v8::null(scope).into());
    };
    let data = pixel_array(scope, pixels.data())?;
    icon_pixels_object(scope, pixels.width(), pixels.height(), data)
}

/// The icon id when the client is attached and the id is a number.
fn attached_icon_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    id: v8::Local<'s, v8::Value>,
) -> Result<Option<i32>, String> {
    if !bool_property(scope, facts, "attached")? {
        return Ok(None);
    }
    js_i32(scope, id)
}

/// The `{ width, height, data }` object of an item icon.
fn icon_pixels_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    width: i32,
    height: i32,
    data: v8::Local<'s, v8::Int32Array>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let result = new_object(scope, ClientAdapterObjectShape::ItemIconPixels)?;
    set_i32(scope, result, "width", width);
    set_i32(scope, result, "height", height);
    set_key(scope, result, "data", data.into());
    Ok(result.into())
}

/// A fresh `Int32Array` holding the native-endian icon pixels.
fn pixel_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &[i32],
) -> Result<v8::Local<'s, v8::Int32Array>, String> {
    let byte_len = values
        .len()
        .checked_mul(std::mem::size_of::<i32>())
        .ok_or_else(|| "item icon byte length".to_string())?;
    let buffer = v8::ArrayBuffer::new(scope, byte_len);
    if !values.is_empty() {
        let backing = buffer.get_backing_store();
        let Some(ptr) = backing.data() else {
            return Err("item icon backing store".to_string());
        };
        let dest = ptr.as_ptr() as *mut i32;
        for (index, value) in values.iter().enumerate() {
            // SAFETY: V8 allocated `byte_len` bytes and `values` supplies
            // exactly the corresponding number of native-endian i32 pixels.
            unsafe { dest.add(index).write_unaligned(*value) };
        }
    }
    v8::Int32Array::new(scope, buffer, 0, values.len())
        .ok_or_else(|| "item icon Int32Array".to_string())
}
