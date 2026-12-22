//! The keyframe materializer: builds the posted snapshot object from one decoded
//! snapshot. The field order here is the order the object's keys are written.

use super::entities::scene_entity_array;
use super::fields::*;
use super::panels::{
    fill_camera, fill_main_make, fill_reach_collision, fill_shop, fill_teleports_slot, fill_trade,
    fill_trade_tail,
};
use super::player;
use super::rows::{
    bank_approach_array, bank_stand_array, nearest_booth_object, row_array, stat_array, tile_array,
    tile_object,
};
use super::walk::{fill_bank_results, fill_bank_selection, fill_route_inspect, fill_walk_outcome};
use crate::js_engine::{Obj, Scope};
use crate::materialize::entity_pages::StagedEntityPages;
use crate::materialize::js_values::js_string;
use crate::runtime::js_runtime::Runtime;
use crate::scene::scene_query::EntityCategory;

/// Materialise one decoded snapshot, merging the delta onto the last posted object.
pub(crate) fn materialize_snapshot(
    runtime: &mut Runtime,
    snap: &crate::wire::Snapshot<'_>,
    host_hold: bool,
) -> Result<(), String> {
    crate::materialize::entity_pages::ensure(runtime)?;
    runtime.with_scope(|scope| {
        let pages_state = crate::materialize::entity_pages::state(scope).ok_or_else(|| {
            "entity page mapping missing before snapshot materialization".to_string()
        })?;
        let mut staged_entity_pages = staged_pages(snap);
        let (host, obj, had) = snapshot_target(scope)?;
        let fill = Fill {
            obj,
            had,
            falsy: scope.bool(false),
            none: scope.null(),
            empty_rows: scope
                .new_array()
                .map_err(|_| "js array allocation failed".to_string())?
                .into_val(),
        };
        set_num(scope, &fill.obj, "tick", snap.tick() as f64)?;
        fill_view(scope, &fill, &host, snap)?;
        fill_panels(scope, &fill, snap)?;
        fill_host_scene(scope, &fill, &host, snap, host_hold)?;
        fill_entities(scope, &fill, snap, &mut staged_entity_pages)?;
        player::fill_player_tail(scope, &fill, snap)?;
        set(scope, &host, "snapshot", fill.obj.as_val())?;
        staged_entity_pages.commit(&pages_state);
        Ok(())
    })
}

fn fill_view<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    host: &Obj<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    fill_here(scope, fill, host, snap)?;
    fill_inventory(scope, fill, host, snap)?;
    fill_booths(scope, fill, snap)?;
    fill_bank_tables(scope, fill, snap)?;
    fill_ready_flags(scope, fill, snap)?;
    fill_guardian_event(scope, fill, snap)?;
    fill_generations(scope, fill, snap)?;
    fill_approaches(scope, fill, snap)?;
    fill_walk_outcome(scope, fill, snap)?;
    fill_route_inspect(scope, fill, snap)?;
    fill_bank_selection(scope, fill, snap)?;
    fill_bank_results(scope, fill, snap)
}

fn fill_panels<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    fill_camera(scope, fill, snap)?;
    fill_teleports_slot(scope, fill, snap)?;
    fill_trade(scope, fill, snap)?;
    fill_trade_tail(scope, fill, snap)?;
    fill_shop(scope, fill, snap)?;
    fill_main_make(scope, fill, snap)?;
    fill_reach_collision(scope, fill, snap)?;
    player::fill_self_target_widgets(scope, fill, snap)?;
    player::fill_quest_statuses(scope, fill, snap)?;
    player::fill_npc_boxes(scope, fill, snap)?;
    player::fill_chat_hint(scope, fill, snap)?;
    player::fill_retaliate_hold(scope, fill, snap)
}

fn fill_host_scene<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    host: &Obj<'js>,
    snap: &crate::wire::Snapshot<'_>,
    host_hold: bool,
) -> Result<(), String> {
    fill_hold_mirror(scope, host, host_hold)?;
    fill_canvas_rect(scope, host, snap)?;
    fill_ours(scope, fill, host, snap)
}

fn snapshot_target<'js>(scope: &Scope<'js>) -> Result<(Obj<'js>, Obj<'js>, bool), String> {
    let global = scope.global();
    let host_value = global
        .get(scope, "__rs2b0t_host")
        .map_err(|_| "no __rs2b0t_host global".to_string())?;
    let host = host_value
        .as_obj()
        .ok_or_else(|| "__rs2b0t_host is not an object".to_string())?;
    let existing = host.get(scope, "snapshot").ok();
    let obj = if let Some(value) = existing {
        if let Some(obj) = value.as_obj() {
            return Ok((host, obj, true));
        }
        scope
            .new_object()
            .map_err(|_| "snapshot object allocation failed".to_string())?
    } else {
        scope
            .new_object()
            .map_err(|_| "snapshot object allocation failed".to_string())?
    };
    Ok((host, obj, false))
}

fn staged_pages(snap: &crate::wire::Snapshot<'_>) -> StagedEntityPages {
    let generation = if snap.has_npcs()
        || snap.has_locs()
        || snap.has_players()
        || snap.has_ground()
        || snap.has_self_slot()
        || snap.has_here()
    {
        let mut generation = crate::scene::scene_query::entity_generation();
        if !snap.has_npcs() {
            generation.npcs = None;
        }
        if !snap.has_locs() {
            generation.locs = None;
        }
        if !snap.has_players() {
            generation.players = None;
        }
        if !snap.has_ground() {
            generation.ground = None;
        }
        Some(generation)
    } else {
        None
    };
    let self_slot = if snap.has_self_slot() {
        generation.as_ref().map(|generation| generation.self_slot)
    } else {
        None
    };
    StagedEntityPages {
        generation,
        self_slot,
        ..StagedEntityPages::default()
    }
}

fn fill_here<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    host: &Obj<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_here() {
        let here = match snap.here() {
            Some(tile) => tile_object(scope, &tile)?,
            None => scope.null(),
        };
        set(scope, &fill.obj, "here", here.clone())?;
        set(scope, host, "tile", here)?;
    } else if !fill.had {
        set(scope, &fill.obj, "here", fill.none.clone())?;
    }
    Ok(())
}

fn fill_inventory<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    host: &Obj<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_inv_size() {
        set_num(scope, host, "invSize", snap.inv_size() as f64)?;
        set_num(scope, &fill.obj, "inv_size", snap.inv_size() as f64)?;
    }
    put(
        scope,
        fill,
        "ingame",
        snap.has_ingame(),
        Absent::Falsy,
        |s| Ok(s.bool(snap.ingame())),
    )?;
    put(scope, fill, "inv", snap.has_inv(), Absent::EmptyRows, |s| {
        row_array(s, snap.inv())
    })?;
    put(
        scope,
        fill,
        "stats",
        snap.has_stats(),
        Absent::EmptyRows,
        |s| stat_array(s, snap.stats()),
    )
}

fn fill_booths<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "booths",
        snap.has_booths(),
        Absent::EmptyRows,
        |s| tile_array(s, snap.booths()),
    )?;
    if snap.has_nearest_booth() {
        match snap.nearest_booth() {
            Some(booth) => set(
                scope,
                &fill.obj,
                "nearest_booth",
                nearest_booth_object(scope, &booth)?,
            )?,
            None => set(scope, &fill.obj, "nearest_booth", fill.none.clone())?,
        }
    } else if !fill.had {
        set(scope, &fill.obj, "nearest_booth", fill.none.clone())?;
    }
    put(
        scope,
        fill,
        "banks",
        snap.has_banks(),
        Absent::EmptyRows,
        |s| bank_stand_array(s, snap.banks()),
    )
}

fn fill_bank_tables<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "bank",
        snap.has_bank(),
        Absent::EmptyRows,
        |s| row_array(s, snap.bank()),
    )?;
    put(
        scope,
        fill,
        "bank_side",
        snap.has_bank_side(),
        Absent::EmptyRows,
        |s| row_array(s, snap.bank_side()),
    )?;
    put(
        scope,
        fill,
        "bank_open",
        snap.has_bank_open(),
        Absent::Falsy,
        |s| Ok(s.bool(snap.bank_open())),
    )?;
    put(
        scope,
        fill,
        "bank_loaded",
        snap.has_bank_loaded(),
        Absent::Falsy,
        |s| Ok(s.bool(snap.bank_loaded())),
    )?;
    put(
        scope,
        fill,
        "inv_ready",
        snap.has_inv_ready(),
        Absent::Falsy,
        |s| Ok(s.bool(snap.inv_ready())),
    )
}

fn fill_ready_flags<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "stats_ready",
        snap.has_stats_ready(),
        Absent::Falsy,
        |s| Ok(s.bool(snap.stats_ready())),
    )?;
    put(
        scope,
        fill,
        "bank_side_ready",
        snap.has_bank_side_ready(),
        Absent::Falsy,
        |s| Ok(s.bool(snap.bank_side_ready())),
    )
}

fn fill_guardian_event<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "guardian_active_event",
        snap.has_guardian_active_event(),
        Absent::Null,
        |s| {
            let event = snap.guardian_active_event().unwrap_or("");
            if event.is_empty() {
                Ok(fill.none.clone())
            } else {
                js_string(s, event)
            }
        },
    )
}

fn fill_generations<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "bank_generation",
        snap.has_bank_generation(),
        Absent::Num(0.0),
        |s| Ok(num(s, snap.bank_generation() as f64)),
    )?;
    put(
        scope,
        fill,
        "bank_snapshot_generation",
        snap.has_bank_snapshot_generation(),
        Absent::Num(-1.0),
        |s| Ok(num(s, snap.bank_snapshot_generation() as f64)),
    )
}

fn fill_approaches<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "bank_approaches",
        snap.has_bank_approaches(),
        Absent::EmptyRows,
        |s| bank_approach_array(s, snap.bank_approaches()),
    )?;
    put(
        scope,
        fill,
        "user_move_intent_seq",
        snap.has_user_move_intent_seq(),
        Absent::Num(0.0),
        |s| Ok(num(s, snap.user_move_intent_seq() as f64)),
    )
}

fn fill_hold_mirror<'js>(
    scope: &Scope<'js>,
    host: &Obj<'js>,
    host_hold: bool,
) -> Result<(), String> {
    set_readonly(scope, host, "hold", scope.bool(host_hold))
}

fn fill_canvas_rect<'js>(
    scope: &Scope<'js>,
    host: &Obj<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_canvas_width() && snap.canvas_width() > 0 && snap.canvas_height() > 0 {
        let w = snap.canvas_width();
        let h = snap.canvas_height();
        let rect = scope
            .new_object()
            .map_err(|_| "js object allocation failed".to_string())?;
        for key in ["left", "top", "x", "y"] {
            set_num(scope, &rect, key, 0.0)?;
        }
        let width = num(scope, w as f64);
        let height = num(scope, h as f64);
        set(scope, &rect, "width", width.clone())?;
        set(scope, &rect, "height", height.clone())?;
        set(scope, &rect, "right", width)?;
        set(scope, &rect, "bottom", height)?;
        set_readonly(scope, host, "canvasRect", rect.into_val())?;
    } else {
        delete_key(scope, host, "canvasRect")?;
    }
    Ok(())
}

fn fill_ours<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    host: &Obj<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_ours() {
        let ours = scope.bool(snap.ours());
        set(scope, &fill.obj, "ours", ours.clone())?;
        set_readonly(scope, host, "ours", ours)?;
    } else if !fill.had {
        set(scope, &fill.obj, "ours", fill.falsy.clone())?;
        set_readonly(scope, host, "ours", fill.falsy.clone())?;
    }
    Ok(())
}

fn fill_entities<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
    staged: &mut StagedEntityPages,
) -> Result<(), String> {
    if snap.has_npcs() {
        let (npcs, rows) = scene_entity_array(scope, snap.npcs(), EntityCategory::Npcs)?;
        staged.npcs = Some(rows);
        set(scope, &fill.obj, "npcs", npcs)?;
    } else if !fill.had {
        set(scope, &fill.obj, "npcs", fill.empty_rows.clone())?;
    }
    if snap.has_locs() {
        let (locs, rows) = scene_entity_array(scope, snap.locs(), EntityCategory::Locs)?;
        staged.locs = Some(rows);
        set(scope, &fill.obj, "locs", locs)?;
    } else if !fill.had {
        set(scope, &fill.obj, "locs", fill.empty_rows.clone())?;
    }
    if snap.has_players() {
        let (players, rows) = scene_entity_array(scope, snap.players(), EntityCategory::Players)?;
        staged.players = Some(rows);
        set(scope, &fill.obj, "players", players)?;
    } else if !fill.had {
        set(scope, &fill.obj, "players", fill.empty_rows.clone())?;
    }
    if snap.has_ground() {
        let (ground, rows) = scene_entity_array(scope, snap.ground(), EntityCategory::Ground)?;
        staged.ground = Some(rows);
        set(scope, &fill.obj, "ground", ground)?;
    } else if !fill.had {
        set(scope, &fill.obj, "ground", fill.empty_rows.clone())?;
    }
    Ok(())
}
