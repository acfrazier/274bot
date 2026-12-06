//! Snapshot probes and frame tracing for the duel-teardown state machine.

use super::*;

pub(super) fn duel_action_label(action: DuelAction) -> &'static str {
    match action {
        DuelAction::Walk(_) => "walk-to-inner-approach",
        DuelAction::Forfeit(_) => "loc-forfeit",
        DuelAction::ConfirmYes => "confirm-yes",
    }
}

pub(super) fn snapshot_has_forfeit_prompt(snapshot: &api::snapshot::GameSnapshot) -> bool {
    snapshot.modals().chat != -1
        && snapshot
            .chat_modal_texts()
            .iter()
            .any(|text| text.trim().eq_ignore_ascii_case(DUEL_FORFEIT_PROMPT))
        && snapshot.chat_options().len() == 2
        && snapshot.chat_options()[0]
            .text
            .trim()
            .eq_ignore_ascii_case("Yes")
        && snapshot.chat_options()[1]
            .text
            .trim()
            .eq_ignore_ascii_case("No")
}

pub(super) fn duel_outcome_flags(snapshot: &api::snapshot::GameSnapshot) -> (bool, bool) {
    let texts = snapshot.main_modal_texts();
    let forfeit = texts
        .iter()
        .any(|text| text.trim().eq_ignore_ascii_case(DUEL_FORFEIT_WINNER_TEXT));
    let natural = !forfeit
        && texts
            .iter()
            .any(|text| text.trim().eq_ignore_ascii_case(DUEL_NATURAL_WINNER_TEXT));
    (forfeit, natural)
}

pub(super) fn duel_modal_contains(snapshot: &api::snapshot::GameSnapshot, target: &str) -> bool {
    snapshot
        .main_modal_texts()
        .iter()
        .chain(snapshot.chat_modal_texts())
        .chain(snapshot.chat_lines().iter().map(|line| &line.text))
        .any(|text| text.trim().eq_ignore_ascii_case(target))
}

fn duel_loc_has_forfeit(loc: &api::snapshot::LocView) -> bool {
    loc.actions
        .iter()
        .flatten()
        .any(|action| action.trim().eq_ignore_ascii_case("Forfeit"))
}

fn duel_loc_for_target(
    snapshot: &api::snapshot::GameSnapshot,
    target: DuelLoc,
) -> Option<&api::snapshot::LocView> {
    snapshot.locs().iter().find(|loc| target.matches(loc))
}

fn duel_forfeit_loc(
    snapshot: &api::snapshot::GameSnapshot,
    target: DuelLoc,
) -> Option<&api::snapshot::LocView> {
    duel_loc_for_target(snapshot, target).filter(|loc| duel_loc_has_forfeit(loc))
}

pub(super) fn dispatch_duel_forfeit<'a>(
    snapshot: &'a api::snapshot::GameSnapshot,
    target: DuelLoc,
    actor_tile: api::snapshot::WorldTile,
    approach: api::snapshot::WorldTile,
    driver: &mut dyn api::interact::Driver,
) -> Result<Option<api::interact::SendResult<'a>>, &'static str> {
    let Some(loc) = duel_forfeit_loc(snapshot, target) else {
        return Err("live Trapdoor/Forfeit target disappeared");
    };
    if duel_loc_operable_from(snapshot, target, actor_tile, approach) != Some(true) {
        return Ok(None);
    }
    let mut interactions = api::interact::Interactions::new(snapshot, driver);
    Ok(Some(interactions.interact(
        api::interact::OpTarget::Loc(loc),
        api::interact::ActionSpec::Label("Forfeit".into()),
    )))
}

pub(super) struct FrameTrace<'a> {
    pub(super) frame: &'a str,
    pub(super) snapshot: &'a api::snapshot::GameSnapshot,
    pub(super) client: &'a client::client::Client,
    pub(super) pen: DuelArea,
    pub(super) actor_tile: api::snapshot::WorldTile,
    pub(super) target: Option<DuelLoc>,
    pub(super) approach: Option<api::snapshot::WorldTile>,
}

pub(super) fn duel_frame_trace(trace: FrameTrace<'_>) -> serde_json::Value {
    let FrameTrace {
        frame,
        snapshot,
        client,
        pen,
        actor_tile,
        target,
        approach,
    } = trace;
    let scene = snapshot.scene();
    let (west_tile, _) = pen.inner_approach(true);
    let west_loc_rows = snapshot
        .locs()
        .iter()
        .filter(|loc| loc.tile == west_tile)
        .map(|loc| duel_trace_loc_row(loc, scene))
        .collect::<Vec<_>>();
    let candidate = target.and_then(|target| duel_loc_for_target(snapshot, target));
    let can_operate_from_candidate = candidate.and_then(|loc| {
        approach?;
        api::query::loc_approach::can_operate_from(loc, scene, actor_tile)
    });
    let local_x = west_tile.x - client.map_build_base_x;
    let local_z = west_tile.z - client.map_build_base_z;
    let raw_client_layers = if west_loc_rows.is_empty() {
        duel_trace_client_layers(client, west_tile, local_x, local_z)
    } else {
        None
    };
    serde_json::json!({
        "frame": frame,
        "actor_tile": duel_tile_json(actor_tile),
        "tick": snapshot.tick(),
        "scene": {
            "state": snapshot.scene_state(),
            "generation": snapshot.scene_generation(),
            "client_generation": client.gens.scene,
            "available": scene.available,
            "base_x": scene.base_x,
            "base_z": scene.base_z,
            "level": scene.level,
        },
        "client_scene_base": {
            "x": client.map_build_base_x,
            "z": client.map_build_base_z,
        },
        "retained_target": target.map(|target| serde_json::json!({
            "tile": duel_tile_json(target.tile),
            "layer": duel_trace_layer(target.layer),
            "id": DUEL_TRAPDOOR_ID,
            "name": "Trapdoor",
            "operation": "Forfeit",
        })),
        "approach": approach.map(duel_tile_json),
        "approach_collision_flags": approach.and_then(|tile| duel_scene_collision_flag(scene, tile)),
        "candidate": candidate.map(|loc| serde_json::json!({
            "tile": duel_tile_json(loc.tile),
            "typecode": loc.typecode,
            "has_forfeit": duel_loc_has_forfeit(loc),
        })),
        "can_operate_from_candidate": can_operate_from_candidate,
        "west_world_tile": duel_tile_json(west_tile),
        "west_loc_rows": west_loc_rows,
        "raw_client_layers": raw_client_layers,
    })
}

fn duel_tile_json(tile: api::snapshot::WorldTile) -> serde_json::Value {
    serde_json::json!({"x": tile.x, "z": tile.z, "level": tile.level})
}

fn duel_trace_loc_row(
    loc: &api::snapshot::LocView,
    scene: &api::snapshot::SceneView,
) -> serde_json::Value {
    serde_json::json!({
        "world_tile": duel_tile_json(loc.tile),
        "scene_local_x": loc.tile.x - scene.base_x,
        "scene_local_z": loc.tile.z - scene.base_z,
        "typecode": loc.typecode,
        "typecode_hex": format!("0x{:08x}", loc.typecode as u32),
        "info": loc.info,
        "id": loc.id,
        "name": loc.name.as_deref(),
        "operations": &loc.actions,
        "layer": duel_trace_layer(loc.layer),
        "shape": loc.shape,
        "angle": loc.angle,
        "width": loc.width,
        "length": loc.length,
        "footprint_width": loc.footprint_width,
        "footprint_length": loc.footprint_length,
        "force_approach": loc.force_approach,
        "active": loc.active,
    })
}

fn duel_trace_client_layers(
    client: &client::client::Client,
    west_tile: api::snapshot::WorldTile,
    local_x: i32,
    local_z: i32,
) -> Option<Vec<serde_json::Value>> {
    let mut rows = Vec::new();
    for level in 0..=1 {
        let in_scene = (0..104).contains(&local_x) && (0..104).contains(&local_z);
        let layers = in_scene.then(|| {
            serde_json::json!({
                "wall_typecode": client.world.wall_type(level, local_x, local_z),
                "ground_typecode": client.world.scene_type(level, local_x, local_z),
                "wall_decoration_typecode": client.world.decor_type(level, local_x, local_z),
                "ground_decoration_typecode": client.world.gd_type(level, local_x, local_z),
            })
        });
        rows.push(serde_json::json!({
            "level": level,
            "world_tile": duel_tile_json(west_tile),
            "scene_local_x": local_x,
            "scene_local_z": local_z,
            "in_scene": in_scene,
            "layers": layers,
        }));
    }
    Some(rows)
}

fn duel_trace_layer(layer: api::snapshot::LocLayer) -> &'static str {
    match layer {
        api::snapshot::LocLayer::Wall => "wall",
        api::snapshot::LocLayer::WallDecoration => "wall_decoration",
        api::snapshot::LocLayer::Ground => "ground",
        api::snapshot::LocLayer::GroundDecoration => "ground_decoration",
    }
}

fn duel_scene_collision_flag(
    scene: &api::snapshot::SceneView,
    tile: api::snapshot::WorldTile,
) -> Option<i32> {
    if !scene.available || tile.level != scene.level {
        return None;
    }
    let local_x = tile.x - scene.base_x;
    let local_z = tile.z - scene.base_z;
    if local_x < 0 || local_z < 0 || local_x >= scene.width || local_z >= scene.height {
        return None;
    }
    let index = usize::try_from(local_x)
        .ok()?
        .checked_mul(usize::try_from(scene.height).ok()?)?
        .checked_add(usize::try_from(local_z).ok()?)?;
    scene.collision_flags.get(index).copied()
}

fn duel_loc_operable(
    snapshot: &api::snapshot::GameSnapshot,
    target: DuelLoc,
    from: api::snapshot::WorldTile,
) -> Option<bool> {
    let loc = duel_forfeit_loc(snapshot, target)?;
    api::query::loc_approach::can_operate_from(loc, snapshot.scene(), from)
}

pub(super) fn duel_loc_operable_from(
    snapshot: &api::snapshot::GameSnapshot,
    target: DuelLoc,
    from: api::snapshot::WorldTile,
    approach: api::snapshot::WorldTile,
) -> Option<bool> {
    if from == approach {
        Some(true)
    } else {
        duel_loc_operable(snapshot, target, from)
    }
}

#[derive(Default)]
struct TrapdoorScan {
    saw_trapdoor: bool,
    saw_expected_tile: bool,
    saw_forfeit: bool,
    best: Option<(DuelLoc, api::snapshot::WorldTile, u16, bool)>,
}

pub(super) fn select_duel_trapdoor(
    snapshot: &api::snapshot::GameSnapshot,
    world: &nav_planner::world::NavWorld,
    pen: DuelArea,
    from: api::snapshot::WorldTile,
) -> Result<(DuelLoc, api::snapshot::WorldTile), String> {
    let (west_tile, west_approach) = pen.inner_approach(true);
    let (east_tile, east_approach) = pen.inner_approach(false);
    let mut scan = TrapdoorScan::default();
    for loc in snapshot
        .locs()
        .iter()
        .filter(|loc| duel_trapdoor_candidate(loc, pen))
    {
        scan.saw_trapdoor = true;
        let Some((approach, is_west)) =
            duel_trapdoor_approach(loc.tile, west_tile, west_approach, east_tile, east_approach)
        else {
            continue;
        };
        scan.saw_expected_tile = true;
        if !duel_loc_has_forfeit(loc) {
            continue;
        }
        scan.saw_forfeit = true;
        let Some(distance) = duel_pen_distance(&world.collision, pen, from, approach) else {
            continue;
        };
        let target = DuelLoc {
            tile: loc.tile,
            layer: loc.layer,
        };
        if scan.best.is_none_or(|(_, _, current, current_west)| {
            distance < current || (distance == current && is_west && !current_west)
        }) {
            scan.best = Some((target, approach, distance, is_west));
        }
    }
    if let Some((target, approach, _, _)) = scan.best {
        return Ok((target, approach));
    }
    Err(duel_trapdoor_error(&scan))
}

fn duel_trapdoor_candidate(loc: &api::snapshot::LocView, pen: DuelArea) -> bool {
    loc.id == DUEL_TRAPDOOR_ID
        && loc
            .name
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case("Trapdoor"))
        && pen.contains(loc.tile)
}

fn duel_trapdoor_approach(
    loc_tile: api::snapshot::WorldTile,
    west_tile: api::snapshot::WorldTile,
    west_approach: api::snapshot::WorldTile,
    east_tile: api::snapshot::WorldTile,
    east_approach: api::snapshot::WorldTile,
) -> Option<(api::snapshot::WorldTile, bool)> {
    if loc_tile == west_tile {
        Some((west_approach, true))
    } else if loc_tile == east_tile {
        Some((east_approach, false))
    } else {
        None
    }
}

fn duel_trapdoor_error(scan: &TrapdoorScan) -> String {
    if scan.saw_trapdoor && !scan.saw_expected_tile {
        "live Trapdoor is not at a configured pen endpoint".into()
    } else if scan.saw_expected_tile && !scan.saw_forfeit {
        "no_forfeit: live Trapdoor has no Forfeit action".into()
    } else if scan.saw_forfeit {
        "no reachable inner approach to a live Trapdoor".into()
    } else {
        "live duel-arena Trapdoor is unavailable".into()
    }
}

fn duel_pen_distance(
    collision: &nav_planner::collision::WorldCollision,
    pen: DuelArea,
    from: api::snapshot::WorldTile,
    target: api::snapshot::WorldTile,
) -> Option<u16> {
    if !pen.contains(from) || !pen.contains(target) {
        return None;
    }
    let width = usize::try_from(pen.max_x - pen.min_x + 1).ok()?;
    let height = usize::try_from(pen.max_z - pen.min_z + 1).ok()?;
    let cells = width.checked_mul(height)?;
    if cells > MAX_DUEL_PEN_CELLS {
        return None;
    }
    let goal = duel_pen_index(pen, width, target)?;
    duel_pen_bfs(collision, pen, width, from, goal)
}

fn duel_pen_index(pen: DuelArea, width: usize, tile: api::snapshot::WorldTile) -> Option<usize> {
    let row = usize::try_from(tile.z - pen.min_z).ok()?;
    let column = usize::try_from(tile.x - pen.min_x).ok()?;
    Some(row * width + column)
}

fn duel_pen_bfs(
    collision: &nav_planner::collision::WorldCollision,
    pen: DuelArea,
    width: usize,
    from: api::snapshot::WorldTile,
    goal: usize,
) -> Option<u16> {
    let start = duel_pen_index(pen, width, from)?;
    let mut distances = [u16::MAX; MAX_DUEL_PEN_CELLS];
    let mut queue = [from; MAX_DUEL_PEN_CELLS];
    let mut head = 0;
    let mut tail = 1;
    distances[start] = 0;
    while head < tail {
        let current = queue[head];
        head += 1;
        let current_index = duel_pen_index(pen, width, current)?;
        let distance = distances[current_index];
        if current_index == goal {
            return Some(distance);
        }
        for direction in [(0, -1), (-1, 0), (1, 0), (0, 1)] {
            let next = api::snapshot::WorldTile {
                x: current.x + direction.0,
                z: current.z + direction.1,
                level: current.level,
            };
            if !pen.contains(next) || !nav_planner::movement::step_ok(collision, current, direction)
            {
                continue;
            }
            let next_index = duel_pen_index(pen, width, next)?;
            if distances[next_index] != u16::MAX {
                continue;
            }
            distances[next_index] = distance.saturating_add(1);
            queue[tail] = next;
            tail += 1;
        }
    }
    None
}

fn duel_timeout_message(pair: DuelPairObservation, stage: &str) -> String {
    format!(
        "duel teardown timed out at stage={stage} {}",
        pair.diagnostic()
    )
}

pub(super) fn duel_deadline_error(
    now: Instant,
    deadline: Instant,
    pair: DuelPairObservation,
    stage: &str,
) -> Option<String> {
    (now >= deadline).then(|| duel_timeout_message(pair, stage))
}

fn duel_test_outcome(pair: DuelPairObservation) -> Option<DuelOutcome> {
    if pair.primary.forfeit_outcome || pair.peer.forfeit_outcome {
        Some(DuelOutcome::Forfeit)
    } else if pair.primary.natural_outcome || pair.peer.natural_outcome || pair.both_in_lobby() {
        Some(DuelOutcome::NaturalFinish)
    } else {
        None
    }
}

pub(super) fn duel_return_receipt(
    actor: &str,
    peer: &str,
    pair: DuelPairObservation,
) -> Option<DuelTeardownReceipt> {
    pair.both_in_lobby().then_some(DuelTeardownReceipt {
        actor: actor.to_owned(),
        peer: peer.to_owned(),
        outcome: duel_test_outcome(pair)?,
        loc: None,
        prompt: None,
        primary_return: pair.primary.tile?,
        primary_tick: pair.primary.tick,
        peer_return: pair.peer.tile?,
        peer_tick: pair.peer.tick,
        forfeit_action_sent: false,
        confirmation_sent: false,
        primary_disconnected: false,
        peer_disconnected: false,
    })
}
