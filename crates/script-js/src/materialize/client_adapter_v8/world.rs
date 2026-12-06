use super::super::{js_i32, js_to_string, object_i32, set_key, v8_str, PENDING};
use super::objects::{new_object, ClientAdapterObjectShape};
use super::rows::{chat_options, item_rows_property, modal_texts, modals, tile_object};
use super::values::{
    array, array_value, bool_property, bool_property_value, empty_array, json_null,
    number_property, property, set_i32,
};

/// A modal id as the shim read it: a number, else `-1`.
pub(super) fn modal_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    key: &str,
) -> Result<f64, String> {
    let value = property(scope, snapshot, key)?;
    if value.is_number() {
        value.number_value(scope).ok_or_else(|| PENDING.to_string())
    } else {
        Ok(-1.0)
    }
}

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

pub(super) fn snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let context = scope.get_current_context();
    let global: v8::Local<v8::Value> = context.global(scope).into();
    let host = property(scope, global, "__rs2b0t_host")?;
    property(scope, host, "snapshot")
}

pub(super) fn world_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let context = scope.get_current_context();
    let global: v8::Local<v8::Value> = context.global(scope).into();
    let host = property(scope, global, "__rs2b0t_host")?;
    let tile = property(scope, host, "tile")?;
    if !tile.is_null() && !tile.is_undefined() {
        return Ok(tile);
    }
    let tile = property(scope, snapshot, "here")?;
    if tile.is_null() || tile.is_undefined() {
        Ok(v8::null(scope).into())
    } else {
        Ok(tile)
    }
}

pub(super) fn hint_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let tile = property(scope, snapshot, "hint_tile")?;
    if tile.is_null() || tile.is_undefined() {
        return Ok(v8::null(scope).into());
    }
    let Some(x) = object_i32(scope, tile, "x")? else {
        return Ok(v8::null(scope).into());
    };
    let Some(z) = object_i32(scope, tile, "z")? else {
        return Ok(v8::null(scope).into());
    };
    let here = property(scope, snapshot, "here")?;
    let here_level = object_i32(scope, here, "level")?;
    let facts_level = if facts.is_null() || facts.is_undefined() {
        None
    } else {
        object_i32(scope, facts, "hint_tile_level")?
    };
    let level = facts_level.or(here_level).unwrap_or(0);
    tile_object(scope, x, z, level)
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

pub(super) fn varp<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    index: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(index) = js_i32(scope, index)? else {
        return Ok(v8::Integer::new(scope, 0).into());
    };
    let rows = property(scope, snapshot, "varps")?;
    let Some(rows) = array(rows) else {
        return Ok(v8::Integer::new(scope, 0).into());
    };
    for at in 0..rows.length() {
        let row = rows
            .get_index(scope, at)
            .ok_or_else(|| PENDING.to_string())?;
        if object_i32(scope, row, "index")? == Some(index) {
            let value = object_i32(scope, row, "value")?.unwrap_or(0);
            return Ok(v8::Integer::new(scope, value).into());
        }
    }
    Ok(v8::Integer::new(scope, 0).into())
}

pub(super) fn stat<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    index: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let index_text = js_to_string(scope, index)?;
    let index = js_i32(scope, index)?;
    let rows = property(scope, snapshot, "stats")?;
    let row = match index {
        Some(index) if index >= 0 => array_value(scope, rows, index as u32)?,
        _ => v8::undefined(scope).into(),
    };
    let stat_name = index
        .and_then(|index| usize::try_from(index).ok())
        .map(api::snapshot::stat_name)
        .filter(|name| !name.is_empty());
    let name = match stat_name {
        Some(name) => v8_str(scope, name)?,
        None => v8_str(scope, &format!("#{index_text}"))?,
    };
    let (effective, base, xp) = if !row.is_null() && !row.is_undefined() && row.is_object() {
        (
            object_i32(scope, row, "effective")?.unwrap_or(0),
            object_i32(scope, row, "base")?.unwrap_or(0),
            object_i32(scope, row, "xp")?.unwrap_or(0),
        )
    } else {
        (0, 0, 0)
    };
    let result = new_object(scope, ClientAdapterObjectShape::Stat)?;
    set_key(scope, result, "name", name);
    set_i32(scope, result, "effective", effective);
    set_i32(scope, result, "base", base);
    set_i32(scope, result, "xp", xp);
    Ok(result.into())
}

pub(super) fn skill_used<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let used = js_i32(scope, index)?
        .and_then(|index| usize::try_from(index).ok())
        .is_some_and(api::snapshot::stat_used);
    Ok(v8::Boolean::new(scope, used).into())
}
pub(super) fn skill_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let count = api::snapshot::stat_count();
    let length =
        i32::try_from(count).map_err(|_| "skill count exceeds V8 array limit".to_string())?;
    let output = v8::Array::new(scope, length);
    for index in 0..count {
        let name = v8_str(scope, api::snapshot::stat_name(index))?;
        let index =
            u32::try_from(index).map_err(|_| "skill index exceeds V8 array limit".to_string())?;
        output
            .set_index(scope, index, name)
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(output.into())
}

pub(super) fn skill_used_mask<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let count = api::snapshot::stat_count();
    let length =
        i32::try_from(count).map_err(|_| "skill count exceeds V8 array limit".to_string())?;
    let output = v8::Array::new(scope, length);
    for index in 0..count {
        let used = v8::Boolean::new(scope, api::snapshot::stat_used(index));
        let index =
            u32::try_from(index).map_err(|_| "skill index exceeds V8 array limit".to_string())?;
        output
            .set_index(scope, index, used.into())
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(output.into())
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

/// The quest-tab rows the host posted, for the v1 `Quests` shim. rs2b0t's `reader.questStatuses()`
/// is `[]` while the quest tab is not loaded (`ClientAdapter.ts:1615-1620`), so a snapshot that
/// posted no rows reads as an empty list here. The v2 page keeps its `null` for that state.
pub fn posted_quest_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let snapshot = snapshot(scope)?;
    let rows = property(scope, snapshot, "quest_statuses")?;
    Ok(if array(rows).is_some() {
        rows
    } else {
        empty_array(scope).into()
    })
}

pub(super) fn npc_box<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    index: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(index) = js_i32(scope, index)? else {
        return Ok(v8::null(scope).into());
    };
    if index < 0 {
        return Ok(v8::null(scope).into());
    }
    let rows = property(scope, snapshot, "npc_boxes")?;
    let Some(rows) = array(rows) else {
        return Ok(v8::null(scope).into());
    };
    let Some(row) = find_box_row(scope, rows, index)? else {
        return Ok(v8::null(scope).into());
    };
    let Some(points) = box_points(scope, row)? else {
        return Ok(v8::null(scope).into());
    };
    box_point_array(scope, points)
}

/// The eight point objects of a box's `points` array; `null` when any point
/// is missing its `x` or `y` i32.
pub(super) fn box_point_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    points: v8::Local<'s, v8::Array>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let output = v8::Array::new(scope, 8);
    for at in 0..8 {
        let point = points
            .get_index(scope, at)
            .ok_or_else(|| PENDING.to_string())?;
        let Some(x) = object_i32(scope, point, "x")? else {
            return Ok(v8::null(scope).into());
        };
        let Some(y) = object_i32(scope, point, "y")? else {
            return Ok(v8::null(scope).into());
        };
        let p = new_object(scope, ClientAdapterObjectShape::Point)?;
        set_i32(scope, p, "x", x);
        set_i32(scope, p, "y", y);
        output
            .set_index(scope, at, p.into())
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(output.into())
}

/// The posted `npc_boxes` row whose `index` matches, when there is one.
pub(super) fn find_box_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: v8::Local<'s, v8::Array>,
    index: i32,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    for at in 0..rows.length() {
        let row = rows
            .get_index(scope, at)
            .ok_or_else(|| PENDING.to_string())?;
        if object_i32(scope, row, "index")? == Some(index) {
            return Ok(Some(row));
        }
    }
    Ok(None)
}

/// The box's `points` array when it is an array of exactly 8 points.
pub(super) fn box_points<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: v8::Local<'s, v8::Value>,
) -> Result<Option<v8::Local<'s, v8::Array>>, String> {
    let points = property(scope, row, "points")?;
    let Some(points) = array(points) else {
        return Ok(None);
    };
    if points.length() != 8 {
        return Ok(None);
    }
    Ok(Some(points))
}

pub(super) fn chat<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    count: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let limit = chat_line_count(count.number_value(scope).unwrap_or(f64::NAN));
    let lines = property(scope, snapshot, "chat_lines")?;
    let Some(lines) = array(lines) else {
        return Ok(empty_array(scope).into());
    };
    let output = v8::Array::new(scope, 0);
    for (out_index, index) in (0..limit.min(lines.length())).enumerate() {
        let line = lines
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        let Some(result) = chat_line(scope, line)? else {
            break;
        };
        output
            .set_index(scope, out_index as u32, result.into())
            .ok_or_else(|| PENDING.to_string())?;
    }
    Ok(output.into())
}

/// The requested chat-line limit: NaN/non-positive reads as 0, an infinite or
/// >= 100 count as 100, otherwise the ceiling.
pub(super) fn chat_line_count(count: f64) -> u32 {
    if count.is_nan() || count <= 0.0 {
        0
    } else if count.is_infinite() || count >= 100.0 {
        100
    } else {
        count.ceil() as u32
    }
}

/// One posted chat line as the adapter object, or `None` when its text is null
/// (the reader stops at the first such line).
pub(super) fn chat_line<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    line: v8::Local<'s, v8::Value>,
) -> Result<Option<v8::Local<'s, v8::Object>>, String> {
    let text = property(scope, line, "text")?;
    if text.is_null() {
        return Ok(None);
    }
    let type_ = property(scope, line, "type")?;
    let username = property(scope, line, "username")?;
    let username = if username.is_null() || username.is_undefined() {
        v8::null(scope).into()
    } else {
        username
    };
    let result = new_object(scope, ClientAdapterObjectShape::ChatLine)?;
    set_key(scope, result, "type", type_);
    set_key(scope, result, "username", username);
    set_key(scope, result, "text", text);
    Ok(Some(result))
}

pub(super) fn to_local<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _snapshot: v8::Local<'s, v8::Value>,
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
    local_tile_from_base(scope, x, z, base_x, base_z)
}

/// The local tile for a world tile relative to the map build base, or `null`
/// when the local coordinates fall outside the 104x104 map.
pub(super) fn local_tile_from_base<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    x: i32,
    z: i32,
    base_x: i32,
    base_z: i32,
) -> Result<v8::Local<'s, v8::Value>, String> {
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
    let (Some(lx), Some(lz)) = (js_i32(scope, lx)?, js_i32(scope, lz)?) else {
        return Ok(v8::null(scope).into());
    };
    let collision = property(scope, snapshot, "collision")?;
    if !bool_property(scope, collision, "available")? {
        return Ok(v8::null(scope).into());
    }
    let width = object_i32(scope, collision, "width")?.unwrap_or(0);
    let height = object_i32(scope, collision, "height")?.unwrap_or(0);
    if lx < 0 || lz < 0 || lx >= width || lz >= height {
        return Ok(v8::null(scope).into());
    }
    let Some(index) = collision_index(lx, height, lz) else {
        return Ok(v8::null(scope).into());
    };
    let flags = property(scope, collision, "flags")?;
    collision_at(scope, flags, index)
}

/// The flags-array index for a local tile, or `None` when it does not fit a
/// u32.
pub(super) fn collision_index(lx: i32, height: i32, lz: i32) -> Option<u32> {
    u32::try_from(i64::from(lx) * i64::from(height) + i64::from(lz)).ok()
}

/// The collision flag at `index`: the `at` function's number result, `null`
/// when the flag is absent or the result is not a number.
pub(super) fn collision_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    flags: v8::Local<'s, v8::Value>,
    index: u32,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if flags.is_null() || flags.is_undefined() {
        return Ok(v8::null(scope).into());
    }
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
    let (base_x, base_z) = walk_path_origin(scope, facts)?;
    let level = walk_path_level(scope, facts, snapshot)?;
    let output = v8::Array::new(scope, (path.length() / 2) as i32);
    walk_path_tiles(scope, &path, base_x, base_z, level, output)?;
    Ok(output.into())
}

/// The map build base as `(x, z)`, defaulting missing fields to 0.
pub(super) fn walk_path_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<(i32, i32), String> {
    let base = property(scope, facts, "map_build_base")?;
    let base_x = object_i32(scope, base, "x")?.unwrap_or(0);
    let base_z = object_i32(scope, base, "z")?.unwrap_or(0);
    Ok((base_x, base_z))
}

/// The walk path's level: the server tile's level, else the current tile's,
/// else 0.
pub(super) fn walk_path_level<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<i32, String> {
    let server_tile = property(scope, facts, "server_tile")?;
    let here = property(scope, snapshot, "here")?;
    let here_level = object_i32(scope, here, "level")?;
    Ok(object_i32(scope, server_tile, "level")?
        .or(here_level)
        .unwrap_or(0))
}

/// Fills `output` with the world tiles of the path's `(x, z)` pairs.
pub(super) fn walk_path_tiles<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    path: &v8::Local<'s, v8::Array>,
    base_x: i32,
    base_z: i32,
    level: i32,
    output: v8::Local<'s, v8::Array>,
) -> Result<(), String> {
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
    Ok(())
}

/// The posted world facts: tile, slot, inventory and bank rows, scene state.
pub(super) fn read_world_core<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    _args: [v8::Local<'s, v8::Value>; 5],
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let result = match method {
        "worldTile" => Some(world_tile(scope, snapshot)?),
        "serverTile" => Some(property(scope, facts, "server_tile")?),
        "selfSlot" => Some(number_property(scope, snapshot, "self_slot", -1)?),
        "inventorySize" => Some(number_property(scope, snapshot, "inv_size", 0)?),
        "inventory" => Some(item_rows_property(scope, snapshot, "inv")?),
        "bankSideItems" => Some(item_rows_property(scope, snapshot, "bank_side")?),
        "bankItems" => Some(bank_items(scope, snapshot, facts)?),
        "sceneState" => Some(number_property(scope, snapshot, "scene_state", 0)?),
        "ingame" => Some(bool_property_value(scope, snapshot, "ingame")?),
        _ => None,
    };
    Ok(result)
}

/// The posted bank rows: the bank component's rows when a bank component is
/// posted, else an empty array.
pub(super) fn bank_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let component = object_i32(scope, facts, "bank_com_id")?.unwrap_or(-1);
    if component >= 0 {
        item_rows_property(scope, snapshot, "bank")
    } else {
        Ok(empty_array(scope).into())
    }
}

/// The posted world rows: npc/local/player/ground lists, modals and chat
/// options/texts.
pub(super) fn read_world_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    _args: [v8::Local<'s, v8::Value>; 5],
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let result = match method {
        "npcs" => Some(property(scope, snapshot, "npcs")?),
        "locs" => Some(property(scope, snapshot, "locs")?),
        "players" => Some(property(scope, snapshot, "players")?),
        "groundItems" => Some(property(scope, snapshot, "ground")?),
        "equipment" => Some(item_rows_property(scope, snapshot, "equipment")?),
        "modals" => Some(modals(scope, snapshot)?),
        "chatContinueComId" => Some(number_property(
            scope,
            facts,
            "chat_continue_component_id",
            -1,
        )?),
        "chatOptions" => Some(chat_options(scope, snapshot)?),
        "chatModalTexts" => Some(modal_texts(
            scope,
            facts,
            "chat_modal_texts",
            Some((snapshot, "chat_modal_id")),
        )?),
        _ => None,
    };
    Ok(result)
}

/// The posted camera facts and bank state: camera angles, damage, bank
/// component id and bank snapshot flags.
pub(super) fn read_bank_camera<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    _args: [v8::Local<'s, v8::Value>; 5],
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let result = match method {
        "cameraYaw" => Some(camera_yaw(scope, snapshot)?),
        "cameraPitch" => Some(number_property(scope, snapshot, "camera_pitch", 128)?),
        "takingDamage" => Some(bool_property_value(scope, snapshot, "taking_damage")?),
        "inventorySnapshotReady" => Some(bool_property_value(scope, snapshot, "inv_ready")?),
        "bankComId" => Some(number_property(scope, facts, "bank_com_id", -1)?),
        "bankSnapshotReady" => Some(bank_snapshot_ready(scope, snapshot, facts)?),
        "bankSideSnapshotReady" => Some(bank_side_snapshot_ready(scope, snapshot)?),
        "bankSnapshotGeneration" => Some(bank_snapshot_generation(scope, snapshot, facts)?),
        "runControls" => Some(run_controls(scope, facts)?),
        _ => None,
    };
    Ok(result)
}
