//! Resolves staged script rules against concrete placed locs and emits edges.
use super::super::*;
use super::model::*;

/// A producer's landing edge: the fields the vertical families choose. Every
/// requirement list stays empty.
#[derive(Clone, Copy)]
pub(super) struct LandingEdge {
    pub(super) kind: TransportKind,
    pub(super) loc_id: i32,
    pub(super) option: i32,
    pub(super) ticks: i32,
    pub(super) open_loc_id: Option<i32>,
}

/// Append one edge from `at` to `to`, carrying the landing's player delta.
pub(super) fn push_edge(
    graph: &mut TransportGraph,
    edge: LandingEdge,
    landing: &Landing,
    at: WorldTile,
    to: WorldTile,
) {
    graph.edges.push(TransportEdge {
        extra: None,
        takeoff: None,
        worn_all_req: Vec::new(),
        forbidden_held: Vec::new(),
        forbidden_worn: Vec::new(),
        kind: edge.kind,
        player_delta: landing.player_delta(),
        at,
        to,
        loc_id: edge.loc_id,
        option: edge.option,
        ticks: edge.ticks,
        dir: None,
        open_loc_id: edge.open_loc_id,
        skill_req: vec![],
        item_req: vec![],
        consumed_req: vec![],
        item_returns: vec![],
        quest_req: vec![],
        varp_req: vec![],
        worn_req: vec![],
        members_req: false,
        wildy_cap: None,
        quest_gates: None,
    });
}

/// A rule being resolved for one loc name and option.
#[derive(Clone, Copy)]
struct Hop<'a> {
    kind: TransportKind,
    loc_id: i32,
    option: i32,
    ticks: i32,
    rule: &'a ScriptRule,
}

/// Resolve each staged rule against its placed locs and push the edges.
pub(super) fn resolve_ladder_stair_rules(
    rules: &ScriptRules,
    scripted_extras: &HashMap<(String, i32), i32>,
    world: ClimbWorld<'_>,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
) {
    let mut keys: Vec<_> = rules.keys().cloned().collect();
    keys.sort();
    for (loc_name, option) in keys {
        let Some(&id) = world.ids.get(&loc_name) else {
            continue;
        };
        let Some(_def) = world.loc_defs.loc(id) else {
            continue;
        };
        let extra = scripted_extras
            .get(&(loc_name.clone(), option))
            .copied()
            .or_else(|| extra_ticks(&loc_name));
        let Some(ticks) = extra.and_then(edge_ticks) else {
            bump(
                skipped,
                SKIP_UNPRICED,
                world.positions.get(&id).map_or(0, Vec::len),
            );
            continue;
        };
        let (kind, rule) = &rules[&(loc_name, option)];
        let Some(placements) = world.positions.get(&id) else {
            continue;
        };
        let hop = Hop {
            kind: *kind,
            loc_id: id,
            option,
            ticks,
            rule,
        };
        for loc in placements {
            resolve_placement(hop, loc, world.collision, graph, skipped);
        }
    }
}

/// One placed loc: its rule outcome under the loc's coord, angle or fallback.
fn resolve_placement(
    hop: Hop<'_>,
    loc: &Placement,
    collision: &WorldCollision,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
) {
    let packed = pack_coord(loc.level, loc.x, loc.z);
    let outcome = hop
        .rule
        .by_loc_coord
        .get(&packed)
        .or_else(|| hop.rule.by_angle.get(&loc.angle))
        .or(hop.rule.fallback.as_ref());
    let Some(outcome) = outcome else {
        bump(skipped, SKIP_NO_RULE, 1);
        return;
    };
    match outcome {
        Outcome::Skipped(reason) => bump(skipped, reason, 1),
        Outcome::Landing(landing) => {
            let at = WorldTile {
                x: loc.x,
                z: loc.z,
                level: loc.level,
            };
            let Some(to) = landing_tile(landing, loc, &at, collision) else {
                bump(skipped, SKIP_SCATTER_NO_TILE, 1);
                return;
            };
            if !in_world_box(&to) {
                bump(skipped, SKIP_DEST_OUTSIDE, 1);
                return;
            }
            let edge = LandingEdge {
                kind: hop.kind,
                loc_id: hop.loc_id,
                option: hop.option,
                ticks: hop.ticks,
                open_loc_id: hop.rule.open_loc_id,
            };
            push_edge(graph, edge, landing, at, to);
        }
    }
}

/// The landing tile per placement. `None` only when a scattered search has
/// no walkable tile in its requested ring.
pub(super) fn landing_tile(
    landing: &Landing,
    loc: &Placement,
    at: &WorldTile,
    collision: &WorldCollision,
) -> Option<WorldTile> {
    Some(match *landing {
        Landing::Abs { level, x, z } => WorldTile { level, x, z },
        Landing::LocDelta { dx, d_level, dz } => WorldTile {
            level: loc.level + d_level,
            x: loc.x + dx,
            z: loc.z + dz,
        },
        Landing::FromLevel { d } => WorldTile {
            level: at.level + d,
            x: at.x,
            z: at.z,
        },
        Landing::FromZ { d } => WorldTile {
            level: at.level,
            x: at.x,
            z: at.z + d,
        },
        Landing::PlayerDelta { dx, d_level, dz } => WorldTile {
            level: at.level + d_level,
            x: at.x + dx,
            z: at.z + dz,
        },
        Landing::Scatter {
            level,
            x,
            z,
            min_radius,
            max_radius,
        } => scatter_tile(level, x, z, min_radius, max_radius, collision)?,
    })
}

fn scatter_tile(
    level: i32,
    x: i32,
    z: i32,
    min_radius: i32,
    max_radius: i32,
    collision: &WorldCollision,
) -> Option<WorldTile> {
    let mut best: Option<((i32, i32, i32, i32), WorldTile)> = None;
    for dx in -max_radius..=max_radius {
        for dz in -max_radius..=max_radius {
            let ring = dx.abs().max(dz.abs());
            let tile = WorldTile {
                x: x + dx,
                z: z + dz,
                level,
            };
            if ring < min_radius || !collision.walkable(tile) {
                continue;
            }
            let key = (ring, dx.abs() + dz.abs(), tile.x, tile.z);
            if best.as_ref().is_none_or(|(held, _)| key < *held) {
                best = Some((key, tile));
            }
        }
    }
    best.map(|(_, tile)| tile)
}
