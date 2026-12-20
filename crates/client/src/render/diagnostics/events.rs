use crate::dash3d::Square;

use super::state::{
    accept_tile, accept_tile_id, armed, filter_ref, frame_no, kind_name, late_arm, loc_id,
    loc_kind, next_seq, tracing, world_tile, TraceFilter, PREFIX,
};

pub struct HandoffState<'a> {
    pub occluded: bool,
    pub submitted: bool,
    pub model: &'a str,
}

/// Fill-level action: `submitted` means a model was handed to `world_render`.
/// That is not a pixel promise; `paint reason=accepted` is the raster gate.
pub fn handoff_action(state: HandoffState<'_>) -> &'static str {
    handoff_action_impl(state)
}

fn handoff_action_impl(state: HandoffState<'_>) -> &'static str {
    if state.occluded {
        "occluded"
    } else if state.submitted {
        "submitted"
    } else if state.model == "n/a" {
        "skipped"
    } else {
        "missing"
    }
}

/// Tile entered the fill queue / RING walk. `tile` is the visited square;
/// a missing square traces as neither drawn nor cornered.
pub fn visit(local_x: i32, local_z: i32, level: i32, tile: Option<&Square>, check_adjacent: bool) {
    let Some((wx, wz)) = accept_tile(local_x, local_z) else {
        return;
    };
    let (draw_front, draw_back, corner_sides, sides_before, sides_after) = tile
        .map(|t| {
            (
                t.draw_front,
                t.draw_back,
                i32::from(t.corner_sides),
                i32::from(t.sides_before_corner),
                i32::from(t.sides_after_corner),
            )
        })
        .unwrap_or((false, false, 0, 0, 0));
    let seq = next_seq();
    eprintln!(
        "{PREFIX} f={} seq={seq} visit tile={wx},{wz} local={local_x},{local_z} lvl={level} drawFront={} drawBack={} corner={corner_sides} sidesBefore={sides_before} sidesAfter={sides_after} adjacent={}",
        frame_no(),
        u8::from(draw_front),
        u8::from(draw_back),
        u8::from(check_adjacent)
    );
}

/// One wall front/back decision.
#[derive(Debug, Clone, Copy)]
pub struct WallEvent {
    pub local_x: i32,
    pub local_z: i32,
    pub typecode: i32,
    pub pass: &'static str,
    pub occluded: bool,
    pub submitted: bool,
}

/// Wall front/back decision.
pub fn wall(event: WallEvent) {
    let Some((wx, wz, id, kind)) = accept_tile_id(event.local_x, event.local_z, event.typecode)
    else {
        return;
    };
    let seq = next_seq();
    let action = handoff_action_impl(HandoffState {
        occluded: event.occluded,
        submitted: event.submitted,
        model: "",
    });
    eprintln!(
        "{PREFIX} f={} seq={seq} wall tile={wx},{wz} id={id} kind={} tc={} pass={} occluded={} action={action}",
        frame_no(),
        kind_name(kind),
        event.typecode,
        event.pass,
        u8::from(event.occluded)
    );
}

/// One wall-decoration front/back / offset-corner decision.
pub struct DecorTrace {
    pub local_x: i32,
    pub local_z: i32,
    pub typecode: i32,
    pub wshape: i32,
    pub angle: i32,
    pub pass: &'static str,
    pub occluded: bool,
    pub branch: &'static str,
    pub model: &'static str,
    pub submitted: bool,
}

/// Wall-decoration front/back / offset-corner decision.
pub fn decor(trace: DecorTrace) {
    let Some((wx, wz, id, kind)) = accept_tile_id(trace.local_x, trace.local_z, trace.typecode)
    else {
        return;
    };
    let seq = next_seq();
    let action = handoff_action_impl(HandoffState {
        occluded: trace.occluded,
        submitted: trace.submitted,
        model: trace.model,
    });
    eprintln!(
        "{PREFIX} f={} seq={seq} decor tile={wx},{wz} id={id} kind={} tc={} wshape={} angle={} pass={} branch={} model={} occluded={} action={action}",
        frame_no(),
        kind_name(kind),
        trace.typecode,
        trace.wshape,
        trace.angle,
        trace.pass,
        trace.branch,
        trace.model,
        u8::from(trace.occluded)
    );
}

/// One sprite buffer / occlusion / paint decision (locs, NPCs, players):
/// the sprite's inclusive scene-tile bounds and what the fill did with it.
pub struct SpriteTrace {
    pub min_x: i32,
    pub min_z: i32,
    pub max_x: i32,
    pub max_z: i32,
    pub typecode: i32,
    pub distance: i32,
    pub action: &'static str,
    pub occluded: bool,
}

fn tile_box_overlaps(filter: &TraceFilter, wmin: (i32, i32), wmax: (i32, i32)) -> bool {
    for x in wmin.0..=wmax.0 {
        for z in wmin.1..=wmax.1 {
            if filter.tile_in_region(x, z) {
                return true;
            }
        }
    }
    false
}

/// Sprite buffer / occlusion / paint (locs, NPCs, players).
pub fn sprite(trace: SpriteTrace) {
    if !tracing() {
        return;
    }
    let Some(filter) = filter_ref() else {
        return;
    };
    let wmin = world_tile(trace.min_x, trace.min_z);
    let wmax = world_tile(trace.max_x, trace.max_z);
    let id = loc_id(trace.typecode);
    let kind = loc_kind(trace.typecode);
    if !tile_box_overlaps(&filter, wmin, wmax) {
        return;
    }
    if kind == 2 && !filter.id_listed(id) {
        return;
    }
    if !armed() && !late_arm() {
        return;
    }
    let seq = next_seq();
    eprintln!(
        "{PREFIX} f={} seq={seq} sprite tiles={},{}..{},{} id={id} kind={} tc={} dist={} occluded={} action={}",
        frame_no(),
        wmin.0,
        wmin.1,
        wmax.0,
        wmax.1,
        kind_name(kind),
        trace.typecode,
        trace.distance,
        u8::from(trace.occluded),
        trace.action
    );
}

/// GPU mesh emit (or skip) for a matching loc.
pub fn mesh(local_x: i32, local_z: i32, typecode: i32, action: &'static str) {
    let Some((wx, wz, id, kind)) = accept_tile_id(local_x, local_z, typecode) else {
        return;
    };
    let seq = next_seq();
    eprintln!(
        "{PREFIX} f={} seq={seq} mesh tile={wx},{wz} id={id} kind={} tc={typecode} action={action}",
        frame_no(),
        kind_name(kind)
    );
}

/// `Model.world_render` near-plane / frustum reject or accepted paint.
pub fn paint(typecode: i32, reason: &'static str, mid_z: i32, max_z: i32) {
    if !tracing() || !armed() {
        return;
    }
    let Some(filter) = filter_ref() else {
        return;
    };
    let id = loc_id(typecode);
    let kind = loc_kind(typecode);
    if filter.ids.is_empty() || !filter.id_listed(id) {
        return;
    }
    let seq = next_seq();
    eprintln!(
        "{PREFIX} f={} seq={seq} paint id={id} kind={} tc={typecode} reason={reason} midz={mid_z} maxz={max_z}",
        frame_no(),
        kind_name(kind)
    );
}
