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
use crate::materialize::entity_pages::StagedEntityPages;
use crate::materialize::js_values::js_string;
use crate::runtime::v8_runtime::Runtime;
use crate::scene::scene_query::EntityCategory;

/// Materialise the decoded FlatBuffer snapshot as the JS object the
/// shim reads (`__rs2b0t_host.snapshot`), merging it onto the last
/// posted object. A post is a delta: `tick` is always carried, other
/// fields only when they changed — so an omitted vector must NOT clear
/// the previous JS rows. Only the fields the buffer carries are
/// overwritten; the first post (keyframe on Start / isolate spawn)
/// builds the object and fail-closes the fields the keyframe also
/// lacks (absent `here`, empty rows, false flags), exactly like the
/// old JSON blob. The object is built on the isolate thread directly
/// from the buffer (v8 object construction — not `JSON.parse`): a wall
/// of 50+ isolates never parses a JSON document per tick.
pub(crate) fn materialize_snapshot(
    runtime: &mut Runtime,
    snap: &crate::wire::Snapshot<'_>,
    host_hold: bool,
) -> Result<(), String> {
    crate::materialize::entity_pages::ensure(runtime)?;
    crate::runtime::v8_runtime::scope!(scope, runtime);
    let pages_state = crate::materialize::entity_pages::state(scope)
        .expect("entity page mapping installed before snapshot materialization");
    // Open the cached templates briefly; rows are instantiated from them
    // while no state borrow is held.
    let (common_row, npc_network_row, ground_row) = {
        let pages = pages_state.borrow();
        let shapes = pages
            .shapes
            .as_ref()
            .expect("entity row templates installed before snapshot materialization");
        (
            v8::Local::new(scope, &shapes.common),
            v8::Local::new(scope, &shapes.npc_network),
            v8::Local::new(scope, &shapes.ground),
        )
    };
    let mut staged_entity_pages = staged_pages(snap);
    let (host, obj, had) = snapshot_target(scope)?;
    // The fail-closed defaults a keyframe's absent fields materialise
    // to (the same values the shim's `snap()` reads with no snapshot).
    let fill = Fill {
        obj,
        had,
        falsy: v8::Boolean::new(scope, false).into(),
        none: v8::null(scope).into(),
        empty_rows: v8::Array::new(scope, 0).into(),
    };
    // `tick` is always carried. A field the buffer carries overwrites
    // the object; a field a delta omits keeps its last value. On the
    // keyframe (`had` is false) an absent field fail-closes to the
    // same value the shim's `snap()` reads without a snapshot.
    set_num(scope, obj, "tick", snap.tick() as f64)?;
    fill_view(scope, fill, host, snap)?;
    fill_panels(scope, fill, snap)?;
    fill_host_scene(scope, fill, host, snap, host_hold)?;
    fill_entities(
        scope,
        fill,
        snap,
        &mut staged_entity_pages,
        (common_row, npc_network_row, ground_row),
    )?;
    player::fill_player_tail(scope, fill, snap)?;
    set(scope, host, "snapshot", obj.into())?;
    staged_entity_pages.commit(&pages_state);
    Ok(())
}

/// The view head: the here tile, the inventory, booths, banks and their flags, and the walk,
/// route, bank selection and bank result records.
fn fill_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    host: v8::Local<'s, v8::Object>,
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

/// The panels and the self-side fields: the camera, trade, shop, make, reach and collision, the
/// self target, the quest and NPC boxes, the chat hint and the retaliate controls.
fn fill_panels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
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

/// The host-side mirrors: the hold gate, the canvas rect and the own flag.
fn fill_host_scene<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    host: v8::Local<'s, v8::Object>,
    snap: &crate::wire::Snapshot<'_>,
    host_hold: bool,
) -> Result<(), String> {
    fill_hold_mirror(scope, host, host_hold)?;
    fill_canvas_rect(scope, host, snap)?;
    fill_ours(scope, fill, host, snap)
}

/// The host global's `__rs2b0t_host` object, the snapshot object a post fills (created on the
/// first post), and whether that object already held a post.
fn snapshot_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Object>, bool), String> {
    let global = scope.get_current_context().global(scope);
    let host_key = js_string(scope, "__rs2b0t_host")?;
    let host = global
        .get(scope, host_key)
        .ok_or_else(|| "no __rs2b0t_host global".to_string())?
        .to_object(scope)
        .ok_or_else(|| "__rs2b0t_host is not an object".to_string())?;
    let snap_key = js_string(scope, "snapshot")?;
    let existing = host.get(scope, snap_key);
    let had = existing.is_some_and(|v| v.is_object());
    let obj = if had {
        existing
            .expect("checked above")
            .to_object(scope)
            .ok_or_else(|| "snapshot is not an object".to_string())?
    } else {
        v8::Object::new(scope)
    };
    Ok((host, obj, had))
}

/// The entity pages this post stages: the generation gates and the self slot a delta carries.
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
    let self_slot = snap.has_self_slot().then(|| {
        generation
            .as_ref()
            .expect("self slot captures generation")
            .self_slot
    });
    StagedEntityPages {
        generation,
        self_slot,
        ..StagedEntityPages::default()
    }
}

/// The here tile, mirrored onto the host handle the reader adapter reads.
fn fill_here<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    host: v8::Local<'s, v8::Object>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_here() {
        let here = match snap.here() {
            Some(tile) => tile_object(scope, &tile)?,
            None => v8::null(scope).into(),
        };
        set(scope, fill.obj, "here", here)?;
        // The reader adapter's `worldTile` reads the host handle
        // directly (not the snapshot blob): mirror `here` there.
        set(scope, host, "tile", here)?;
    } else if !fill.had {
        set(scope, fill.obj, "here", fill.none)?;
    }
    Ok(())
}

/// The inventory head: the inventory slot count (mirrored onto the host handle the reader
/// adapter reads, 0 while the inv tab is tutorial-locked — the gate an onStart waits on), the
/// in-game flag, the inventory rows and the stat rows.
fn fill_inventory<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    host: v8::Local<'s, v8::Object>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    // The reader adapter's `inventorySize` reads the host handle too:
    // mirror the inv tab slot count (0 while the inv tab is
    // tutorial-locked — the gate an onStart waits on).
    if snap.has_inv_size() {
        set_num(scope, host, "invSize", snap.inv_size() as f64)?;
        set_num(scope, fill.obj, "inv_size", snap.inv_size() as f64)?;
    }
    put(
        scope,
        fill,
        "ingame",
        snap.has_ingame(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.ingame()).into()),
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

/// The booth tiles, the nearest booth and the bank stands.
fn fill_booths<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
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
    put(
        scope,
        fill,
        "nearest_booth",
        snap.has_nearest_booth(),
        Absent::Null,
        |s| nearest_booth_object(s, &snap.nearest_booth().expect("has flag")),
    )?;
    put(
        scope,
        fill,
        "banks",
        snap.has_banks(),
        Absent::EmptyRows,
        |s| bank_stand_array(s, snap.banks()),
    )
}

/// The bank rows and the bank panel's open and loaded flags, and the inventory-ready flag.
fn fill_bank_tables<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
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
        |s| Ok(v8::Boolean::new(s, snap.bank_open()).into()),
    )?;
    put(
        scope,
        fill,
        "bank_loaded",
        snap.has_bank_loaded(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.bank_loaded()).into()),
    )?;
    put(
        scope,
        fill,
        "inv_ready",
        snap.has_inv_ready(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.inv_ready()).into()),
    )
}

/// The stats and bank-side ready flags.
fn fill_ready_flags<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "stats_ready",
        snap.has_stats_ready(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.stats_ready()).into()),
    )?;
    put(
        scope,
        fill,
        "bank_side_ready",
        snap.has_bank_side_ready(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.bank_side_ready()).into()),
    )
}

/// The guardian's active event name; an empty name posts as null.
fn fill_guardian_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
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
                Ok(fill.none)
            } else {
                js_string(s, event)
            }
        },
    )
}

/// The bank and bank-snapshot generations.
fn fill_generations<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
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

/// The bank approach rows and the user's move-intent sequence.
fn fill_approaches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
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

/// Mirror the host-owned gate onto `__rs2b0t_host.hold` every post
/// (hold is re-posted every tick — SEC-004). READ_ONLY so JS cannot
/// overwrite the posted value; tick_loop also gates on `host_hold`.
fn fill_hold_mirror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: v8::Local<'s, v8::Object>,
    host_hold: bool,
) -> Result<(), String> {
    let hold_host = v8::Boolean::new(scope, host_hold);
    set_readonly(scope, host, "hold", hold_host.into())
}

/// The canvas rect the host reads: a canvas with both sides posted, else cleared.
fn fill_canvas_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: v8::Local<'s, v8::Object>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_canvas_width() && snap.canvas_width() > 0 && snap.canvas_height() > 0 {
        let w = snap.canvas_width();
        let h = snap.canvas_height();
        let rect = v8::Object::new(scope);
        set_num(scope, rect, "left", 0.0)?;
        set_num(scope, rect, "top", 0.0)?;
        set_num(scope, rect, "x", 0.0)?;
        set_num(scope, rect, "y", 0.0)?;
        let width = num(scope, w as f64);
        let height = num(scope, h as f64);
        set(scope, rect, "width", width)?;
        set(scope, rect, "height", height)?;
        set(scope, rect, "right", width)?;
        set(scope, rect, "bottom", height)?;
        set_readonly(scope, host, "canvasRect", rect.into())?;
    } else {
        delete_key(scope, host, "canvasRect")?;
    }
    Ok(())
}

/// The local player's own-flag, mirrored onto the host handle read-only.
fn fill_ours<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    host: v8::Local<'s, v8::Object>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_ours() {
        let ours = v8::Boolean::new(scope, snap.ours());
        set(scope, fill.obj, "ours", ours.into())?;
        set_readonly(scope, host, "ours", ours.into())?;
    } else if !fill.had {
        set(scope, fill.obj, "ours", fill.falsy)?;
        set_readonly(scope, host, "ours", fill.falsy)?;
    }
    Ok(())
}

/// The four entity lists, each with its staged rows for the entity pages.
fn fill_entities<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
    staged: &mut StagedEntityPages,
    (common_row, npc_network_row, ground_row): (
        v8::Local<'s, v8::ObjectTemplate>,
        v8::Local<'s, v8::ObjectTemplate>,
        v8::Local<'s, v8::ObjectTemplate>,
    ),
) -> Result<(), String> {
    if snap.has_npcs() {
        let (npcs, rows) = scene_entity_array(
            scope,
            snap.npcs(),
            EntityCategory::Npcs,
            common_row,
            npc_network_row,
        )?;
        staged.npcs = Some(rows);
        set(scope, fill.obj, "npcs", npcs)?;
    } else if !fill.had {
        set(scope, fill.obj, "npcs", fill.empty_rows)?;
    }
    if snap.has_locs() {
        let (locs, rows) = scene_entity_array(
            scope,
            snap.locs(),
            EntityCategory::Locs,
            common_row,
            npc_network_row,
        )?;
        staged.locs = Some(rows);
        set(scope, fill.obj, "locs", locs)?;
    } else if !fill.had {
        set(scope, fill.obj, "locs", fill.empty_rows)?;
    }
    if snap.has_players() {
        let (players, rows) = scene_entity_array(
            scope,
            snap.players(),
            EntityCategory::Players,
            common_row,
            npc_network_row,
        )?;
        staged.players = Some(rows);
        set(scope, fill.obj, "players", players)?;
    } else if !fill.had {
        set(scope, fill.obj, "players", fill.empty_rows)?;
    }
    if snap.has_ground() {
        let (ground, rows) = scene_entity_array(
            scope,
            snap.ground(),
            EntityCategory::Ground,
            ground_row,
            npc_network_row,
        )?;
        staged.ground = Some(rows);
        set(scope, fill.obj, "ground", ground)?;
    } else if !fill.had {
        set(scope, fill.obj, "ground", fill.empty_rows)?;
    }
    Ok(())
}
