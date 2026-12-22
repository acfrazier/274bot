//! World readers: scene projection, the local and world tile conversions, the
//! collision and walk path reads, the bank state and the run controls.

use super::*;
mod locs;
pub(super) use self::locs::*;

pub(super) fn walk_to_tile<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    lx: &Val<'js>,
    lz: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let (Some(lx), Some(lz)) = (js_i32(lx), js_i32(lz)) else {
        return Ok(scope.null());
    };
    let reach = property(scope, snapshot, "reach")?;
    if !bool_property(scope, &reach, "available")? {
        return Ok(scope.null());
    }
    let field = |key: &str| -> JsResult<'js, Option<i32>> {
        let value = property(scope, &reach, key)?;
        Ok(js_i32(&value))
    };
    let (Some(base_x), Some(base_z), Some(level), Some(width), Some(height)) = (
        field("base_x")?,
        field("base_z")?,
        field("level")?,
        field("width")?,
        field("height")?,
    ) else {
        return Ok(scope.null());
    };
    if width <= 0 || height <= 0 || lx < 0 || lz < 0 || lx >= width || lz >= height {
        return Ok(scope.null());
    }
    let (Some(x), Some(z)) = (base_x.checked_add(lx), base_z.checked_add(lz)) else {
        return Ok(scope.null());
    };
    let items = [x, z, level].map(|value| scope.int(value));
    Ok(scope.new_array_from(&items)?.into_val())
}

/// Raise this isolate's projection demand (read by the slot publisher).
pub(super) fn request_projection<'js>(scope: &Scope<'js>) -> JsResult<'js, ()> {
    crate::runtime::v8_runtime::slot::<Arc<AtomicBool>>(scope)
        .ok_or_else(|| fail(scope, "loc projection interest is not installed"))?
        .store(true, Ordering::Release);
    Ok(())
}

pub(super) fn snapshot<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let host = property(scope, &scope.global().into_val(), "__rs2b0t_host")?;
    property(scope, &host, "snapshot")
}

pub(super) fn npc_box<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    index: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(index) = js_i32(index) else {
        return Ok(scope.null());
    };
    let Some(points) = npc_box_points(scope, snapshot, index)? else {
        return Ok(scope.null());
    };
    let Some(corners) = box_corner_points(scope, &points)? else {
        return Ok(scope.null());
    };
    Ok(corners.into_val())
}

/// The eight box points of the NPC with `index`, when the row has exactly eight.
fn npc_box_points<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    index: i32,
) -> JsResult<'js, Option<Arr<'js>>> {
    if index < 0 {
        return Ok(None);
    }
    let rows = property(scope, snapshot, "npc_boxes")?;
    let Some(rows) = array(&rows) else {
        return Ok(None);
    };
    let mut found = None;
    for at in 0..rows.len() {
        let row = rows.get(scope, at)?;
        if object_i32(scope, &row, "index")? == Some(index) {
            found = Some(row);
            break;
        }
    }
    let Some(row) = found else {
        return Ok(None);
    };
    let points = property(scope, &row, "points")?;
    let Some(points) = array(&points) else {
        return Ok(None);
    };
    if points.len() != 8 {
        return Ok(None);
    }
    Ok(Some(points))
}

/// The eight corner `Point` objects of a box, or `None` when a corner has no `x` or `y`.
fn box_corner_points<'js>(
    scope: &Scope<'js>,
    points: &Arr<'js>,
) -> JsResult<'js, Option<Arr<'js>>> {
    let output = scope.new_array()?;
    for at in 0..8 {
        let point = points.get(scope, at)?;
        let Some(x) = object_i32(scope, &point, "x")? else {
            return Ok(None);
        };
        let Some(y) = object_i32(scope, &point, "y")? else {
            return Ok(None);
        };
        output.set(scope, at, point_object(scope, x, y)?)?;
    }
    Ok(Some(output))
}

pub(super) fn self_face_entity<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let kind = object_i32(scope, snapshot, "self_target_kind")?.unwrap_or(0);
    let index = object_i32(scope, snapshot, "self_target_index")?.unwrap_or(-1);
    let face = match kind {
        1 => index,
        2 => index.saturating_add(32_768),
        _ => -1,
    };
    Ok(scope.int(face))
}

pub(super) fn camera_yaw<'js>(scope: &Scope<'js>, snapshot: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let yaw = object_i32(scope, snapshot, "camera_yaw")?.unwrap_or(0) & 0x7ff;
    Ok(scope.int(yaw))
}

pub(super) fn bank_snapshot_ready<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    facts: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let open = bool_property(scope, snapshot, "bank_loaded")?;
    let component = object_i32(scope, facts, "bank_com_id")?.unwrap_or(-1);
    Ok(scope.bool(open && component >= 0))
}

pub(super) fn bank_side_snapshot_ready<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let ready = bool_property(scope, snapshot, "bank_side_ready")?;
    let side = object_i32(scope, snapshot, "side_modal_id")?.unwrap_or(-1);
    Ok(scope.bool(ready && side >= 0))
}

pub(super) fn bank_snapshot_generation<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    facts: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let component = object_i32(scope, facts, "bank_com_id")?.unwrap_or(-1);
    let open = bool_property(scope, snapshot, "bank_open")?;
    let generation = object_i32(scope, snapshot, "bank_snapshot_generation")?.unwrap_or(-1);
    Ok(scope.int(if component >= 0 && open {
        generation
    } else {
        -1
    }))
}

pub(super) fn run_controls<'js>(scope: &Scope<'js>, facts: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let on = object_i32(scope, facts, "run_on_com_id")?.unwrap_or(-1);
    let off = object_i32(scope, facts, "run_off_com_id")?.unwrap_or(-1);
    if on < 0 || off < 0 {
        return Ok(scope.null());
    }
    let result = new_object(scope, ClientAdapterObjectShape::RunControls)?;
    set_i32(scope, &result, "onComId", on)?;
    set_i32(scope, &result, "offComId", off)?;
    Ok(result.into_val())
}

pub(super) fn map_build_base<'js>(scope: &Scope<'js>, facts: &Val<'js>) -> JsResult<'js, Val<'js>> {
    if !bool_property(scope, facts, "attached")? {
        return Ok(scope.null());
    }
    let base = property(scope, facts, "map_build_base")?;
    let Some(x) = object_i32(scope, &base, "x")? else {
        return Ok(scope.null());
    };
    let Some(z) = object_i32(scope, &base, "z")? else {
        return Ok(scope.null());
    };
    let result = new_object(scope, ClientAdapterObjectShape::MapBuildBase)?;
    set_i32(scope, &result, "x", x)?;
    set_i32(scope, &result, "z", z)?;
    Ok(result.into_val())
}

pub(super) fn to_world<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    facts: &Val<'js>,
    x: &Val<'js>,
    z: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some((x, z, base_x, base_z)) = attached_offset_inputs(scope, facts, x, z)? else {
        return Ok(scope.null());
    };
    let here = property(scope, snapshot, "here")?;
    let level = object_i32(scope, &here, "level")?.unwrap_or(0);
    tile_object(
        scope,
        base_x.saturating_add(x),
        base_z.saturating_add(z),
        level,
    )
}

pub(super) fn to_local<'js>(
    scope: &Scope<'js>,
    _snapshot: &Val<'js>,
    facts: &Val<'js>,
    x: &Val<'js>,
    z: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some((x, z, base_x, base_z)) = attached_offset_inputs(scope, facts, x, z)? else {
        return Ok(scope.null());
    };
    let lx = x - base_x;
    let lz = z - base_z;
    if !(0..104).contains(&lx) || !(0..104).contains(&lz) {
        return Ok(scope.null());
    }
    let result = new_object(scope, ClientAdapterObjectShape::LocalTile)?;
    set_i32(scope, &result, "lx", lx)?;
    set_i32(scope, &result, "lz", lz)?;
    Ok(result.into_val())
}

/// The attached client's tile inputs and its build base: `(x, z, base_x, base_z)`, or `None`
/// when detached or a value is not a number.
fn attached_offset_inputs<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    x: &Val<'js>,
    z: &Val<'js>,
) -> JsResult<'js, Option<(i32, i32, i32, i32)>> {
    if !bool_property(scope, facts, "attached")? {
        return Ok(None);
    }
    let (Some(x), Some(z)) = (js_i32(x), js_i32(z)) else {
        return Ok(None);
    };
    let base = property(scope, facts, "map_build_base")?;
    let Some(base_x) = object_i32(scope, &base, "x")? else {
        return Ok(None);
    };
    let Some(base_z) = object_i32(scope, &base, "z")? else {
        return Ok(None);
    };
    Ok(Some((x, z, base_x, base_z)))
}

/// Reference `ClientAdapter.reader.locReachable(x, z, size = 2)`: tests whether
/// the local player's tile can operate a `size x size` footprint at `(x, z)`
/// against the scene collision flags. Returns `true` when detached or when the
/// player/target/collision grid is unavailable (matching upstream).
pub(super) fn loc_reachable<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    facts: &Val<'js>,
    x: &Val<'js>,
    z: &Val<'js>,
    size: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some((to_x, to_z, base_x, base_z)) = attached_offset_inputs(scope, facts, x, z)? else {
        return Ok(scope.bool(true));
    };
    let here = property(scope, snapshot, "here")?;
    let (Some(me_x), Some(me_z)) = (
        object_i32(scope, &here, "x")?,
        object_i32(scope, &here, "z")?,
    ) else {
        return Ok(scope.bool(true));
    };
    let level = object_i32(scope, &here, "level")?.unwrap_or(0);
    let (from_lx, from_lz) = (me_x - base_x, me_z - base_z);
    let (to_lx, to_lz) = (to_x - base_x, to_z - base_z);
    if !(0..104).contains(&from_lx)
        || !(0..104).contains(&from_lz)
        || !(0..104).contains(&to_lx)
        || !(0..104).contains(&to_lz)
    {
        return Ok(scope.bool(true));
    }
    let Some((collision, width, height)) = available_collision(scope, snapshot)? else {
        return Ok(scope.bool(true));
    };
    let flag_val = collision_value(scope, &collision, width, height, (from_lx, from_lz))?;
    let Some(flags) = js_i32(&flag_val) else {
        return Ok(scope.bool(true));
    };
    let size = if size.is_undefined() {
        2
    } else {
        js_i32(size).unwrap_or(0)
    };
    let Ok(side) = u8::try_from(size) else {
        return Ok(scope.bool(false));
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
    Ok(scope.bool(reachable))
}

/// Validate `actions.woodcutBatchRaw(knife, carrier, loc, op, makeOne = 8889)`
/// and return the 11 integer packet fields `[knife_id, knife_slot, knife_com_id,
/// carrier_id, carrier_slot, carrier_com_id, loc_id, loc_x, loc_z, loc_op, make_one]`,
/// or `null` when detached or any input is invalid.
pub(super) fn woodcut_batch_raw<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    args: &[Val<'js>; 5],
) -> JsResult<'js, Val<'js>> {
    if !bool_property(scope, facts, "attached")? {
        return Ok(scope.null());
    }
    let [knife, carrier, loc, op_val, make_one_val] = args;
    let Some((knife_id, knife_slot, knife_com_id)) = read_item_triplet(scope, knife)? else {
        return Ok(scope.null());
    };
    let Some((carrier_id, carrier_slot, carrier_com_id)) = read_item_triplet(scope, carrier)?
    else {
        return Ok(scope.null());
    };
    let Some((loc_id, loc_x, loc_z, loc_op)) = read_loc_op_tuple(scope, loc, op_val)? else {
        return Ok(scope.null());
    };
    let make_one = if make_one_val.is_undefined() {
        8889
    } else {
        let Some(value) = js_i32(make_one_val) else {
            return Ok(scope.null());
        };
        value
    };
    if !(0..=65535).contains(&make_one) {
        return Ok(scope.null());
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
    .map(|value| scope.int(value));
    Ok(scope.new_array_from(&fields)?.into_val())
}

fn read_item_triplet<'js>(
    scope: &Scope<'js>,
    item: &Val<'js>,
) -> JsResult<'js, Option<(i32, i32, i32)>> {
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

fn read_loc_op_tuple<'js>(
    scope: &Scope<'js>,
    loc: &Val<'js>,
    op_val: &Val<'js>,
) -> JsResult<'js, Option<(i32, i32, i32, i32)>> {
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
    let op_str = js_to_string(scope, op_val)?;
    let ops = property(scope, loc, "ops")?;
    let Some(ops) = array(&ops) else {
        return Ok(None);
    };
    for idx in 0..ops.len().min(5) {
        let entry = ops.get(scope, idx)?;
        if entry.is_null_or_undefined() {
            continue;
        }
        if js_to_string(scope, &entry)?.eq_ignore_ascii_case(&op_str) {
            return Ok(Some((id, x, z, idx as i32 + 1)));
        }
    }
    Ok(None)
}

pub(super) fn collision_flags<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    facts: &Val<'js>,
    lx: &Val<'js>,
    lz: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    if !bool_property(scope, facts, "attached")? {
        return Ok(scope.null());
    }
    let (Some(lx), Some(lz)) = (js_i32(lx), js_i32(lz)) else {
        return Ok(scope.null());
    };
    let Some((collision, width, height)) = available_collision(scope, snapshot)? else {
        return Ok(scope.null());
    };
    collision_value(scope, &collision, width, height, (lx, lz))
}

/// The collision grid of the snapshot as `(collision, width, height)`, when it is available.
fn available_collision<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
) -> JsResult<'js, Option<(Val<'js>, i32, i32)>> {
    let collision = property(scope, snapshot, "collision")?;
    if !bool_property(scope, &collision, "available")? {
        return Ok(None);
    }
    let width = object_i32(scope, &collision, "width")?.unwrap_or(0);
    let height = object_i32(scope, &collision, "height")?.unwrap_or(0);
    Ok(Some((collision, width, height)))
}

/// The collision flag at `(lx, lz)` of an in-range grid cell, or `null`.
fn collision_value<'js>(
    scope: &Scope<'js>,
    collision: &Val<'js>,
    width: i32,
    height: i32,
    (lx, lz): (i32, i32),
) -> JsResult<'js, Val<'js>> {
    if lx < 0 || lz < 0 || lx >= width || lz >= height {
        return Ok(scope.null());
    }
    let flags = property(scope, collision, "flags")?;
    if flags.is_null_or_undefined() {
        return Ok(scope.null());
    }
    let Some(index) = u32::try_from(i64::from(lx) * i64::from(height) + i64::from(lz)).ok() else {
        return Ok(scope.null());
    };
    flag_at(scope, &flags, index)
}

/// Calls the grid's `at(index)` and returns its value when it is a number, else `null`.
fn flag_at<'js>(scope: &Scope<'js>, flags: &Val<'js>, index: u32) -> JsResult<'js, Val<'js>> {
    let at = property(scope, flags, "at")?;
    let Some(at) = at.as_fn() else {
        return Ok(scope.null());
    };
    let value = at.call(scope, flags.clone(), &[scope.num(f64::from(index))])?;
    if value.is_number() {
        Ok(value)
    } else {
        Ok(scope.null())
    }
}

pub(super) fn last_walk_path_world<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    snapshot: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    if !bool_property(scope, facts, "attached")? {
        return Ok(empty_array(scope)?.into_val());
    }
    let path = property(scope, facts, "last_walk_path_local")?;
    let Some(path) = array(&path) else {
        return Ok(empty_array(scope)?.into_val());
    };
    if path.len() == 0 {
        return Ok(empty_array(scope)?.into_val());
    }
    let (base_x, base_z, level) = walk_path_frame(scope, facts, snapshot)?;
    Ok(walk_path_tiles(scope, &path, base_x, base_z, level)?.into_val())
}

/// The walk path's build base and level: the server tile's level, else the here level, else 0.
fn walk_path_frame<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    snapshot: &Val<'js>,
) -> JsResult<'js, (i32, i32, i32)> {
    let base = property(scope, facts, "map_build_base")?;
    let base_x = object_i32(scope, &base, "x")?.unwrap_or(0);
    let base_z = object_i32(scope, &base, "z")?.unwrap_or(0);
    let server_tile = property(scope, facts, "server_tile")?;
    let here = property(scope, snapshot, "here")?;
    let here_level = object_i32(scope, &here, "level")?;
    let level = object_i32(scope, &server_tile, "level")?
        .or(here_level)
        .unwrap_or(0);
    Ok((base_x, base_z, level))
}

/// The world tiles of a flat local path of `x, z` pairs, from the build base.
fn walk_path_tiles<'js>(
    scope: &Scope<'js>,
    path: &Arr<'js>,
    base_x: i32,
    base_z: i32,
    level: i32,
) -> JsResult<'js, Arr<'js>> {
    let output = scope.new_array()?;
    let mut at = 0;
    let mut index = 0;
    while index + 1 < path.len() {
        let x = js_i32(&path.get(scope, index)?).unwrap_or(0);
        let z = js_i32(&path.get(scope, index + 1)?).unwrap_or(0);
        let tile = tile_object(
            scope,
            base_x.saturating_add(x),
            base_z.saturating_add(z),
            level,
        )?;
        output.set(scope, at, tile)?;
        at += 1;
        index += 2;
    }
    Ok(output)
}

pub(super) struct ProjectionContext<'js> {
    level: i32,
    camera_x: i32,
    camera_y: i32,
    camera_z: i32,
    sin_pitch: i32,
    cos_pitch: i32,
    sin_yaw: i32,
    cos_yaw: i32,
    heights: Val<'js>,
    heights_above: Val<'js>,
    link_below: Val<'js>,
    locs: Val<'js>,
}

pub(super) fn projection_context<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
) -> JsResult<'js, Option<ProjectionContext<'js>>> {
    if !bool_property(scope, facts, "attached")? {
        return Ok(None);
    }
    let scene = property(scope, facts, "projection_scene")?;
    if !scene.is_object() {
        return Ok(None);
    }
    Ok(Some(ProjectionContext {
        level: object_i32(scope, &scene, "level")?.unwrap_or(0),
        camera_x: object_i32(scope, &scene, "camera_x")?.unwrap_or(0),
        camera_y: object_i32(scope, &scene, "camera_y")?.unwrap_or(0),
        camera_z: object_i32(scope, &scene, "camera_z")?.unwrap_or(0),
        sin_pitch: object_i32(scope, &scene, "sin_pitch")?.unwrap_or(0),
        cos_pitch: object_i32(scope, &scene, "cos_pitch")?.unwrap_or(0),
        sin_yaw: object_i32(scope, &scene, "sin_yaw")?.unwrap_or(0),
        cos_yaw: object_i32(scope, &scene, "cos_yaw")?.unwrap_or(0),
        heights: property(scope, &scene, "heights")?,
        heights_above: property(scope, &scene, "heights_above")?,
        link_below: property(scope, &scene, "link_below")?,
        locs: property(scope, &scene, "locs")?,
    }))
}

pub(super) fn world_tile_to_scene<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    x: &Val<'js>,
    z: &Val<'js>,
    u: &Val<'js>,
    v: &Val<'js>,
) -> JsResult<'js, Option<(i32, i32)>> {
    let base = property(scope, facts, "map_build_base")?;
    let Some(base_x) = object_i32(scope, &base, "x")? else {
        return Ok(None);
    };
    let Some(base_z) = object_i32(scope, &base, "z")? else {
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

pub(super) fn overlay_pos_world<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    arguments: &[Val<'js>; 5],
    area_game: bool,
) -> JsResult<'js, Val<'js>> {
    let [x, z, height, u, v] = arguments;
    let Some(context) = projection_context(scope, facts)? else {
        return Ok(scope.null());
    };
    let Some((scene_x, scene_z)) = world_tile_to_scene(scope, facts, x, z, u, v)? else {
        return Ok(scope.null());
    };
    let height = js_i32(height).unwrap_or(0);
    let Some((x, y)) = project_scene_point(scope, &context, scene_x, scene_z, height, area_game)?
    else {
        return Ok(scope.null());
    };
    point_object(scope, x, y)
}

pub(super) fn project_scene_point<'js>(
    scope: &Scope<'js>,
    context: &ProjectionContext<'js>,
    x: i32,
    z: i32,
    height: i32,
    area_game: bool,
) -> JsResult<'js, Option<(i32, i32)>> {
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

pub(super) fn projection_height_at<'js>(
    scope: &Scope<'js>,
    context: &ProjectionContext<'js>,
    x: i32,
    z: i32,
) -> JsResult<'js, Option<i32>> {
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
        && integer_at(scope, &context.link_below, link_index)?.unwrap_or(0) & 1 != 0;
    let heights = if linked {
        &context.heights_above
    } else {
        &context.heights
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
fn corner_heights<'js>(
    scope: &Scope<'js>,
    heights: &Val<'js>,
    base: u32,
) -> JsResult<'js, Option<(i32, i32, i32, i32)>> {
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

pub(super) fn item_icon_pixels<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    id: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(id) = attached_icon_id(scope, facts, id)? else {
        return Ok(scope.null());
    };
    let Some(pixels) = api::snapshot::item_icon_pixels(id) else {
        return Ok(scope.null());
    };
    let data = pixel_array(scope, pixels.data())?;
    icon_pixels_object(scope, pixels.width(), pixels.height(), data)
}

/// The icon id when the client is attached and the id is a number.
fn attached_icon_id<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    id: &Val<'js>,
) -> JsResult<'js, Option<i32>> {
    if !bool_property(scope, facts, "attached")? {
        return Ok(None);
    }
    Ok(js_i32(id))
}

/// The `{ width, height, data }` object of an item icon.
fn icon_pixels_object<'js>(
    scope: &Scope<'js>,
    width: i32,
    height: i32,
    data: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let result = new_object(scope, ClientAdapterObjectShape::ItemIconPixels)?;
    set_i32(scope, &result, "width", width)?;
    set_i32(scope, &result, "height", height)?;
    set_key(scope, &result, "data", data)?;
    Ok(result.into_val())
}

/// A fresh `Int32Array` holding the native-endian icon pixels.
fn pixel_array<'js>(scope: &Scope<'js>, values: &[i32]) -> JsResult<'js, Val<'js>> {
    let bytes: Vec<u8> = values
        .iter()
        .flat_map(|value| value.to_ne_bytes())
        .collect();
    let bytes = scope.new_uint8_array(&bytes)?;
    let buffer = property(scope, &bytes, "buffer")?;
    let ctor = scope.global().get(scope, "Int32Array")?;
    cb::construct(scope, &ctor, &[buffer], "Int32Array")
}
