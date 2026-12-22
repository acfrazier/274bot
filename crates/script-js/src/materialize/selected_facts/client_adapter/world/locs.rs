//! Loc boxes: the loc query selector, the candidate loc rows nearest the tile, and
//! the eight projected corners of the chosen loc's box.

use super::*;

pub(crate) fn loc_box<'js>(
    scope: &Scope<'js>,
    _snapshot: &Val<'js>,
    facts: &Val<'js>,
    options: &Val<'js>,
    area_game: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(context) = projection_context(scope, facts)? else {
        return Ok(scope.null());
    };
    let Some((lx, lz)) = loc_local_tile(scope, facts, options)? else {
        return Ok(scope.null());
    };
    if !(0..104).contains(&lx) || !(0..104).contains(&lz) {
        return Ok(scope.null());
    }
    let selector = LocSelector::read(scope, options, context.level)?;
    let Some(best) = best_loc_box(scope, &context, &selector, lx, lz)? else {
        return Ok(scope.null());
    };
    loc_box_points(scope, &context, best, cb::truthy(area_game))
}

/// The options' tile relative to the build base, or `None` when the options are not an object
/// or a coordinate is missing.
pub(super) fn loc_local_tile<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    options: &Val<'js>,
) -> JsResult<'js, Option<(i32, i32)>> {
    if !options.is_object() {
        return Ok(None);
    }
    let Some(x) = object_i32(scope, options, "x")? else {
        return Ok(None);
    };
    let Some(z) = object_i32(scope, options, "z")? else {
        return Ok(None);
    };
    let base = property(scope, facts, "map_build_base")?;
    let Some(base_x) = object_i32(scope, &base, "x")? else {
        return Ok(None);
    };
    let Some(base_z) = object_i32(scope, &base, "z")? else {
        return Ok(None);
    };
    Ok(Some((x.saturating_sub(base_x), z.saturating_sub(base_z))))
}

/// The loc query: the name or id selector, the level, and the search radius around the tile.
pub(super) struct LocSelector {
    has_id: bool,
    wanted_id: Option<i32>,
    wanted_name: Option<String>,
    level: i32,
    search: i32,
}

impl LocSelector {
    fn read<'js>(
        scope: &Scope<'js>,
        options: &Val<'js>,
        context_level: i32,
    ) -> JsResult<'js, Self> {
        let name = property(scope, options, "name")?;
        let wanted_name = name.as_rust_string().and_then(|name| {
            let name = name.trim().to_lowercase();
            (!name.is_empty()).then_some(name)
        });
        let id_value = property(scope, options, "id")?;
        let has_id = !id_value.is_undefined();
        let wanted_id = js_i32(&id_value);
        let level_value = property(scope, options, "level")?;
        let level = if level_value.is_null_or_undefined() {
            context_level
        } else {
            js_i32(&level_value).unwrap_or(context_level)
        };
        let search = if has_id || wanted_name.is_some() {
            2
        } else {
            0
        };
        Ok(Self {
            has_id,
            wanted_id,
            wanted_name,
            level,
            search,
        })
    }
}

/// The loc with the best rank, then the nearest distance, among the loc rows that match.
pub(super) fn best_loc_box<'js>(
    scope: &Scope<'js>,
    context: &ProjectionContext<'js>,
    selector: &LocSelector,
    lx: i32,
    lz: i32,
) -> JsResult<'js, Option<LocBoxCandidate>> {
    let Some(locs) = array(&context.locs) else {
        return Ok(None);
    };
    let mut best: Option<LocBoxCandidate> = None;
    for index in 0..locs.len() {
        let loc = locs.get(scope, index)?;
        let Some(candidate) = loc_candidate(scope, &loc, selector, lx, lz)? else {
            continue;
        };
        if best.as_ref().is_none_or(|best: &LocBoxCandidate| {
            candidate.rank < best.rank
                || (candidate.rank == best.rank && candidate.dist < best.dist)
        }) {
            best = Some(candidate);
        }
    }
    Ok(best)
}

/// One loc row as a candidate, or `None` when the row is on another level, fails the selector,
/// or is out of reach of the tile.
pub(super) fn loc_candidate<'js>(
    scope: &Scope<'js>,
    loc: &Val<'js>,
    selector: &LocSelector,
    lx: i32,
    lz: i32,
) -> JsResult<'js, Option<LocBoxCandidate>> {
    if object_i32(scope, loc, "level")? != Some(selector.level) {
        return Ok(None);
    }
    let id = object_i32(scope, loc, "id")?.unwrap_or(-1);
    if !selector_matches(scope, loc, selector, id)? {
        return Ok(None);
    }
    let min_x = object_i32(scope, loc, "min_tile_x")?.unwrap_or(-1);
    let min_z = object_i32(scope, loc, "min_tile_z")?.unwrap_or(-1);
    let max_x = object_i32(scope, loc, "max_tile_x")?.unwrap_or(-1);
    let max_z = object_i32(scope, loc, "max_tile_z")?.unwrap_or(-1);
    let rank = object_i32(scope, loc, "rank")?.unwrap_or(i32::MAX);
    if (min_x - lx).abs() > selector.search || (min_z - lz).abs() > selector.search {
        return Ok(None);
    }
    if rank == 1 && (lx < min_x || lx > max_x || lz < min_z || lz > max_z) {
        return Ok(None);
    }
    let dist = (min_x - lx).abs().saturating_add((min_z - lz).abs());
    Ok(Some(candidate_box(scope, loc, rank, dist)?))
}

/// The box extent of a loc row, with the scene position and the defaults the frozen loc boxes use.
fn candidate_box<'js>(
    scope: &Scope<'js>,
    loc: &Val<'js>,
    rank: i32,
    dist: i32,
) -> JsResult<'js, LocBoxCandidate> {
    let scene_x = object_i32(scope, loc, "scene_x")?.unwrap_or(0);
    let scene_z = object_i32(scope, loc, "scene_z")?.unwrap_or(0);
    let half_width = object_i32(scope, loc, "half_width")?.unwrap_or(64);
    let half_length = object_i32(scope, loc, "half_length")?.unwrap_or(64);
    let top_height = object_i32(scope, loc, "top_height")?.unwrap_or(128);
    Ok(LocBoxCandidate {
        rank,
        dist,
        scene_x,
        scene_z,
        half_width,
        half_length,
        top_height,
    })
}

/// Whether a loc row matches the selector: its id when one is given, else its name when one is given.
pub(super) fn selector_matches<'js>(
    scope: &Scope<'js>,
    loc: &Val<'js>,
    selector: &LocSelector,
    id: i32,
) -> JsResult<'js, bool> {
    if selector.has_id {
        return Ok(selector.wanted_id == Some(id));
    }
    let Some(wanted) = selector.wanted_name.as_deref() else {
        return Ok(true);
    };
    let name = property(scope, loc, "name")?;
    Ok(name
        .as_rust_string()
        .is_some_and(|name| name.to_lowercase() == wanted))
}

#[derive(Clone, Copy)]
pub(super) struct LocBoxCandidate {
    rank: i32,
    dist: i32,
    scene_x: i32,
    scene_z: i32,
    half_width: i32,
    half_length: i32,
    top_height: i32,
}

pub(super) fn loc_box_points<'js>(
    scope: &Scope<'js>,
    context: &ProjectionContext<'js>,
    loc: LocBoxCandidate,
    area_game: bool,
) -> JsResult<'js, Val<'js>> {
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
        let output = scope.new_array()?;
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
                output.set(scope, output_index, point_object(scope, x, y)?)?;
                output_index += 1;
            }
            if !complete {
                break;
            }
        }
        if complete {
            return Ok(output.into_val());
        }
    }
    Ok(scope.null())
}
