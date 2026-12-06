use super::super::{js_i32, object_i32, PENDING};
use super::interfaces::make_products;
use super::rows::{item_icon_pixels, point_object};
use super::values::{array, bool_property, bool_property_value, empty_array, js_number, property};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

struct ProjectionContext<'s> {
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

fn projection_context<'s>(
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

fn world_tile_to_scene<'s>(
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

fn scene_fraction(value: f64) -> i32 {
    let clamped = if value.is_nan() {
        f64::NAN
    } else {
        value.clamp(0.0, 1.0)
    };
    (clamped * 128.0).floor().min(127.0) as i32
}

fn overlay_pos_world<'s>(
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

fn project_scene_point<'s>(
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

fn integer_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Value>,
    index: u32,
) -> Result<Option<i32>, String> {
    let value = indexed_value(scope, source, index)?;
    js_i32(scope, value)
}

fn indexed_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Value>,
    index: u32,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if let Some(source) = array(source) {
        return source
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string());
    }
    if source.is_array_buffer_view() {
        let source = source.to_object(scope).ok_or_else(|| PENDING.to_string())?;
        return source
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string());
    }
    Ok(v8::undefined(scope).into())
}

#[derive(Clone, Copy)]
struct LocBoxCandidate {
    rank: i32,
    dist: i32,
    scene_x: i32,
    scene_z: i32,
    half_width: i32,
    half_length: i32,
    top_height: i32,
}

fn loc_box_points<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: &ProjectionContext<'s>,
    loc: LocBoxCandidate,
    area_game: bool,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let half_width = loc.half_width.max(32);
    let half_length = loc.half_length.max(32);
    let corners = [
        (-half_width, -half_length),
        (half_width, -half_length),
        (half_width, half_length),
        (-half_width, half_length),
    ];
    let top_height = loc.top_height;
    let try_heights = [top_height.max(16), top_height.clamp(16, 96), 48];
    for top in try_heights {
        let output = v8::Array::new(scope, 8);
        let mut output_index = 0;
        let mut complete = true;
        for height in [4, top] {
            for (dx, dz) in corners {
                let x = loc.scene_x.saturating_add(dx);
                let z = loc.scene_z.saturating_add(dz);
                let Some((x, y)) = project_scene_point(scope, context, x, z, height, area_game)?
                else {
                    complete = false;
                    break;
                };
                let point = point_object(scope, x, y)?;
                output
                    .set_index(scope, output_index, point)
                    .ok_or_else(|| PENDING.to_string())?;
                output_index += 1;
            }
            if !complete {
                break;
            }
        }
        if complete {
            return Ok(output.into());
        }
    }
    Ok(v8::null(scope).into())
}

fn projection_height_at<'s>(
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
    let heights = tile_heights(scope, context, x, z)?;
    let Some(quad) = height_quad(scope, heights, x, z)? else {
        return Ok(None);
    };
    Ok(Some(quad))
}

/// The height grid for a tile: the above grid when the tile is linked from
/// below, else the base grid.
fn tile_heights<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: &ProjectionContext<'s>,
    x: i32,
    z: i32,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let tile_x = x >> 7;
    let tile_z = z >> 7;
    let link_index = (tile_x * 104 + tile_z) as u32;
    let linked = context.level < 3
        && integer_at(scope, context.link_below, link_index)?.unwrap_or(0) & 1 != 0;
    Ok(if linked {
        context.heights_above
    } else {
        context.heights
    })
}

/// The bilinear-interpolated height at the scene point, from the tile's four
/// corner heights, when all four are present.
fn height_quad<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    heights: v8::Local<'s, v8::Value>,
    x: i32,
    z: i32,
) -> Result<Option<i32>, String> {
    let tile_x = x >> 7;
    let tile_z = z >> 7;
    let tile_local_x = x & 0x7f;
    let tile_local_z = z & 0x7f;
    let base = (tile_x * 105 + tile_z) as u32;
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

fn loc_box<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    options: v8::Local<'s, v8::Value>,
    area_game: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some((context, lx, lz)) = loc_box_origin(scope, facts, options)? else {
        return Ok(v8::null(scope).into());
    };
    let (wanted_name, has_id, wanted_id, level) = loc_box_selectors(scope, options, context.level)?;
    let search = loc_box_search(has_id || wanted_name.is_some());
    let locs = array(context.locs).unwrap_or_else(|| empty_array(scope));
    let mut best = None;
    for index in 0..locs.length() {
        let loc = locs
            .get_index(scope, index)
            .ok_or_else(|| PENDING.to_string())?;
        if !loc_box_match(scope, loc, level, has_id, wanted_id, wanted_name.as_deref())? {
            continue;
        }
        let Some(candidate) = loc_box_candidate(scope, loc, lx, lz, search)? else {
            continue;
        };
        if better_candidate(candidate, best.as_ref()) {
            best = Some(candidate);
        }
    }
    let Some(best) = best else {
        return Ok(v8::null(scope).into());
    };
    let area_game = area_game.boolean_value(scope);
    loc_box_points(scope, &context, best, area_game)
}

/// The projection context and the options tile's local `(lx, lz)` relative to
/// the map build base, or `None` when the scene, options object, coordinates
/// or map bounds do not allow a box.
fn loc_box_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    options: v8::Local<'s, v8::Value>,
) -> Result<Option<(ProjectionContext<'s>, i32, i32)>, String> {
    let Some(context) = projection_context(scope, facts)? else {
        return Ok(None);
    };
    let Some((x, z)) = loc_box_scene_tile(scope, options)? else {
        return Ok(None);
    };
    let base = property(scope, facts, "map_build_base")?;
    let Some(base_x) = object_i32(scope, base, "x")? else {
        return Ok(None);
    };
    let Some(base_z) = object_i32(scope, base, "z")? else {
        return Ok(None);
    };
    let lx = x.saturating_sub(base_x);
    let lz = z.saturating_sub(base_z);
    if !(0..104).contains(&lx) || !(0..104).contains(&lz) {
        return Ok(None);
    }
    Ok(Some((context, lx, lz)))
}

/// The options object's tile `(x, z)`, when the options object carries both.
fn loc_box_scene_tile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    options: v8::Local<'s, v8::Value>,
) -> Result<Option<(i32, i32)>, String> {
    if !options.is_object() || options.is_null() {
        return Ok(None);
    }
    let Some(x) = object_i32(scope, options, "x")? else {
        return Ok(None);
    };
    let Some(z) = object_i32(scope, options, "z")? else {
        return Ok(None);
    };
    Ok(Some((x, z)))
}

/// The `(wanted_name, has_id, wanted_id, level)` selectors from the options
/// object; the level defaults to the projection context's level.
fn loc_box_selectors<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    options: v8::Local<'s, v8::Value>,
    context_level: i32,
) -> Result<(Option<String>, bool, Option<i32>, i32), String> {
    let name = property(scope, options, "name")?;
    let wanted_name = if name.is_string() {
        let name = name.to_rust_string_lossy(scope);
        let name = name.trim().to_lowercase();
        (!name.is_empty()).then_some(name)
    } else {
        None
    };
    let id_value = property(scope, options, "id")?;
    let has_id = !id_value.is_undefined();
    let wanted_id = js_i32(scope, id_value)?;
    let level_value = property(scope, options, "level")?;
    let level = if level_value.is_null() || level_value.is_undefined() {
        context_level
    } else {
        js_i32(scope, level_value)?.unwrap_or(context_level)
    };
    Ok((wanted_name, has_id, wanted_id, level))
}

/// The search radius: 2 when a name or id selector is present, else 0.
fn loc_box_search(has_selector: bool) -> i32 {
    if has_selector {
        2
    } else {
        0
    }
}

/// Whether a loc matches the level and the name/id selectors.
fn loc_box_match<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    loc: v8::Local<'s, v8::Value>,
    level: i32,
    has_id: bool,
    wanted_id: Option<i32>,
    wanted_name: Option<&str>,
) -> Result<bool, String> {
    if object_i32(scope, loc, "level")? != Some(level) {
        return Ok(false);
    }
    if has_id {
        let id = object_i32(scope, loc, "id")?.unwrap_or(-1);
        return Ok(wanted_id == Some(id));
    }
    if let Some(wanted) = wanted_name {
        let name = property(scope, loc, "name")?;
        return Ok(
            name.is_string() && name.to_rust_string_lossy(scope).to_lowercase().as_str() == wanted
        );
    }
    Ok(true)
}

/// The candidate for a matching loc: its bounds relative to `(lx, lz)` and
/// whether the loc is inside the radius and (for rank 1) the tile box.
fn loc_box_candidate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    loc: v8::Local<'s, v8::Value>,
    lx: i32,
    lz: i32,
    search: i32,
) -> Result<Option<LocBoxCandidate>, String> {
    let min_x = object_i32(scope, loc, "min_tile_x")?.unwrap_or(-1);
    let min_z = object_i32(scope, loc, "min_tile_z")?.unwrap_or(-1);
    let max_x = object_i32(scope, loc, "max_tile_x")?.unwrap_or(-1);
    let max_z = object_i32(scope, loc, "max_tile_z")?.unwrap_or(-1);
    let rank = object_i32(scope, loc, "rank")?.unwrap_or(i32::MAX);
    if (min_x - lx).abs() > search || (min_z - lz).abs() > search {
        return Ok(None);
    }
    if rank == 1 && (lx < min_x || lx > max_x || lz < min_z || lz > max_z) {
        return Ok(None);
    }
    let dist = (min_x - lx).abs().saturating_add((min_z - lz).abs());
    Ok(Some(LocBoxCandidate {
        rank,
        dist,
        scene_x: object_i32(scope, loc, "scene_x")?.unwrap_or(0),
        scene_z: object_i32(scope, loc, "scene_z")?.unwrap_or(0),
        half_width: object_i32(scope, loc, "half_width")?.unwrap_or(64),
        half_length: object_i32(scope, loc, "half_length")?.unwrap_or(64),
        top_height: object_i32(scope, loc, "top_height")?.unwrap_or(128),
    }))
}

/// Whether `candidate` beats the current `best` (lower rank, then lower
/// distance).
fn better_candidate(candidate: LocBoxCandidate, best: Option<&LocBoxCandidate>) -> bool {
    best.is_none_or(|best: &LocBoxCandidate| {
        candidate.rank < best.rank || (candidate.rank == best.rank && candidate.dist < best.dist)
    })
}

/// Raise this isolate's projection demand (read by the slot publisher).
pub(super) fn request_projection(scope: &mut v8::PinScope<'_, '_>) -> Result<(), String> {
    scope
        .get_slot::<Arc<AtomicBool>>()
        .ok_or_else(|| "loc projection interest is not installed".to_string())?
        .store(true, Ordering::Release);
    Ok(())
}

/// The projection and item-icon readers.
pub(super) fn read_projection_scene<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    args: [v8::Local<'s, v8::Value>; 5],
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let result = match method {
        "countDialogOpen" => Some(bool_property_value(scope, snapshot, "count_dialog_open")?),
        "makeProducts" => Some(make_products(scope, snapshot)?),
        // The host builds the projection scene (height and link grids, loc
        // list) only for a run that asked for it: building it for every bot
        // cost about 0.3 MiB of Rust memory per bot and, for the loc list, a
        // full-scene model walk per loc rebuild. The first call of a run
        // raises the demand; until the next host snapshot posts the scene,
        // these readers return null, as they do for a point off the scene.
        "overlayPosWorld" => Some({
            request_projection(scope)?;
            overlay_pos_world(scope, facts, args, false)
        }?),
        "projectAreaGameWorld" => Some({
            request_projection(scope)?;
            overlay_pos_world(scope, facts, args, true)
        }?),
        "locBox" => Some({
            request_projection(scope)?;
            loc_box(scope, snapshot, facts, args[0], args[1])
        }?),
        "itemIconPixels" => Some(item_icon_pixels(scope, facts, args[0])?),
        _ => None,
    };
    Ok(result)
}
