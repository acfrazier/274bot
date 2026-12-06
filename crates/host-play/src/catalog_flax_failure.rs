use super::*;

/// Chebyshev distance on one level; a different level is pushed far away.
fn flax_distance(a: WorldTile, b: WorldTile) -> i32 {
    let xz = (a.x - b.x).abs().max((a.z - b.z).abs());
    if a.level == b.level {
        xz
    } else {
        1_000_000 + xz
    }
}

/// Whether a loc is a flax patch with a Pick action.
fn is_flax_pick_loc(loc: &LocView) -> bool {
    loc.name
        .as_deref()
        .is_some_and(|name| name.trim().eq_ignore_ascii_case("Flax"))
        && has_pick_action(loc)
}

fn has_pick_action(loc: &LocView) -> bool {
    loc.actions
        .iter()
        .flatten()
        .any(|action| action.eq_ignore_ascii_case("Pick"))
}

/// One flax loc's failure facts: its distances, its action list, and whether
/// the flood reach from the player can stand next to it.
fn flax_loc_failure_fact(
    loc: &LocView,
    flood: Option<&api::query::ReachFlood>,
    player_world: Option<WorldTile>,
    field_world: WorldTile,
) -> FlaxLocFailureFact {
    let (reachable, reachable_adj) = match flood {
        Some(flood) => flood.at(&loc.tile),
        None => (false, false),
    };
    FlaxLocFailureFact {
        id: loc.id,
        tile: (loc.tile.x, loc.tile.z, loc.tile.level),
        name: loc.name.clone(),
        actions: loc.actions.iter().flatten().cloned().collect(),
        field_distance: flax_distance(loc.tile, field_world),
        player_distance: match player_world {
            Some(player) => flax_distance(loc.tile, player),
            None => 1_000_000,
        },
        reachable,
        reachable_adj,
    }
}

pub fn flax_aio_pick_failure_facts(
    case: CoreCase,
    observation: &Observation,
    scene: &SceneView,
    locs: &[LocView],
) -> Option<FlaxAioPickFailureFacts> {
    if case != CoreCase::FlaxAioPick {
        return None;
    }
    let player_tile = observation.tile;
    let player_world = player_tile.map(|(x, z, level)| WorldTile { x, z, level });
    let flood = api::query::SceneQuery::new(scene, player_world).flood_reach();
    let field_world = WorldTile {
        x: FLAX_FIELD.0,
        z: FLAX_FIELD.1,
        level: FLAX_FIELD.2,
    };
    let mut relevant_locs = locs
        .iter()
        .filter(|loc| {
            is_flax_pick_loc(loc) && flax_distance(loc.tile, field_world) <= FLAX_FIELD_SCOPE
        })
        .map(|loc| flax_loc_failure_fact(loc, flood.as_ref(), player_world, field_world))
        .collect::<Vec<_>>();
    relevant_locs.sort_by_key(|loc| loc.player_distance);
    let nearest_reachable = relevant_locs
        .iter()
        .find(|loc| loc.reachable_adj)
        .map(|loc| loc.tile);

    Some(FlaxAioPickFailureFacts {
        player_tile,
        field_center: FLAX_FIELD,
        field_scope: FLAX_FIELD_SCOPE,
        at_field: player_world
            .is_some_and(|player| flax_distance(player, field_world) <= FLAX_FIELD_SCOPE),
        bank_open: observation.bank_open,
        bank_loaded: observation.bank_loaded,
        bank_generation: observation.bank_generation,
        reachability_source: "api::query::SceneQuery::flood_reach().at(tile)",
        adapter_query: "Reachability.canReach(tile,{adjacentOk:true,maxSteps:400})",
        reachability_available: flood.is_some(),
        relevant_locs,
        nearest_reachable,
    })
}
