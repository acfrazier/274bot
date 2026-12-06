use super::*;
use api::snapshot::WorldTile;

/// Nearest stand within [`HAZARD_RETREAT_RADIUS`] of `here` that the
/// router can actually step to from `here` inside that bound.
///
/// Prefers a tile strictly outside adjacency to `hazard` (`distance > max(1, start_dist)`)
/// so the player moves off adjacent tiles while `MOVE_GAMECLICK` clears the server's
/// queued `p_oploc(1)` / `p_opnpc(1)` (`macro_event_gas.rs2:15-19`,
/// `macro_event_ent.rs2:7,17-19`, `MoveClickHandler.ts:30-32`, `Player.ts:970-973`),
/// then minimizes BFS steps and breaks ties toward the away-from-hazard direction.
/// Missing collision treats every in-bound tile as reachable.
pub(super) fn hazard_retreat_stand(
    here: WorldTile,
    hazard: WorldTile,
    collision: Option<nav_planner::contract::CollisionView<'_>>,
) -> Option<WorldTile> {
    let known = collision.is_some();
    let steps = hazard_steps(here, collision);
    best_hazard_stand(here, hazard, &steps, known)
}

const HAZARD_SPAN: usize = (HAZARD_RETREAT_RADIUS as usize) * 2 + 1;
const HAZARD_UNREACHABLE: u8 = u8::MAX;
/// The 8-neighbour steps of the retreat flood, in the order it expands them.
const HAZARD_STEP_OFFSETS: [(i32, i32); 8] = [
    (0, 1),
    (0, -1),
    (1, 0),
    (-1, 0),
    (-1, -1),
    (1, -1),
    (-1, 1),
    (1, 1),
];

/// Walk steps from `here` to each tile of the retreat square, or unreachable.
type HazardSteps = [[u8; HAZARD_SPAN]; HAZARD_SPAN];

/// Ordering key of a retreat candidate; the smallest key wins.
type HazardKey = (
    std::cmp::Reverse<bool>,
    std::cmp::Reverse<bool>,
    u8,
    std::cmp::Reverse<i64>,
    std::cmp::Reverse<i32>,
    i32,
    i32,
);

/// What one retreat search reads: the stand, the hazard, the flood and the
/// direction away from the hazard.
struct HazardSearch<'a> {
    here: WorldTile,
    hazard: WorldTile,
    steps: &'a HazardSteps,
    known: bool,
    away: (i32, i32),
    start_dist: i32,
}

fn hazard_steps(
    here: WorldTile,
    collision: Option<nav_planner::contract::CollisionView<'_>>,
) -> HazardSteps {
    let mut steps = [[HAZARD_UNREACHABLE; HAZARD_SPAN]; HAZARD_SPAN];
    if let Some(collision) = collision {
        flood_hazard_steps(here, collision, &mut steps);
    }
    steps
}

fn flood_hazard_steps(
    here: WorldTile,
    collision: nav_planner::contract::CollisionView<'_>,
    steps: &mut HazardSteps,
) {
    let mut queue = [(0i32, 0i32); HAZARD_SPAN * HAZARD_SPAN];
    let mut head = 0usize;
    let mut tail = 1usize;
    let origin = HAZARD_RETREAT_RADIUS as usize;
    steps[origin][origin] = 0;
    queue[0] = (0, 0);
    while head < tail {
        let (ox, oz) = queue[head];
        head += 1;
        let next_steps = steps[(ox + HAZARD_RETREAT_RADIUS) as usize]
            [(oz + HAZARD_RETREAT_RADIUS) as usize]
            .saturating_add(1);
        let cur = WorldTile {
            x: here.x.saturating_add(ox),
            z: here.z.saturating_add(oz),
            level: here.level,
        };
        for (step_x, step_z) in HAZARD_STEP_OFFSETS {
            let next_x = ox + step_x;
            let next_z = oz + step_z;
            if next_x.abs() > HAZARD_RETREAT_RADIUS || next_z.abs() > HAZARD_RETREAT_RADIUS {
                continue;
            }
            let index_x = (next_x + HAZARD_RETREAT_RADIUS) as usize;
            let index_z = (next_z + HAZARD_RETREAT_RADIUS) as usize;
            if steps[index_x][index_z] != HAZARD_UNREACHABLE {
                continue;
            }
            if !collision.step_ok(
                cur,
                WorldTile {
                    x: cur.x + step_x,
                    z: cur.z + step_z,
                    level: cur.level,
                },
            ) {
                continue;
            }
            steps[index_x][index_z] = next_steps;
            queue[tail] = (next_x, next_z);
            tail += 1;
        }
    }
}

/// Picks the best candidate of the retreat square. Missing collision (`known`
/// false) steps by Chebyshev distance instead of the flood.
fn best_hazard_stand(
    here: WorldTile,
    hazard: WorldTile,
    steps: &HazardSteps,
    known: bool,
) -> Option<WorldTile> {
    let mut dx = here.x.saturating_sub(hazard.x).signum();
    let dz = here.z.saturating_sub(hazard.z).signum();
    if dx == 0 && dz == 0 {
        dx = 1;
    }
    let search = HazardSearch {
        here,
        hazard,
        steps,
        known,
        away: (dx, dz),
        start_dist: (here.x - hazard.x).abs().max((here.z - hazard.z).abs()),
    };
    let mut best: Option<(WorldTile, HazardKey)> = None;
    for ox in -HAZARD_RETREAT_RADIUS..=HAZARD_RETREAT_RADIUS {
        for oz in -HAZARD_RETREAT_RADIUS..=HAZARD_RETREAT_RADIUS {
            let Some((tile, key)) = hazard_candidate(&search, ox, oz) else {
                continue;
            };
            if best.as_ref().is_none_or(|(_, current)| key < *current) {
                best = Some((tile, key));
            }
        }
    }
    best.map(|(tile, _)| tile)
}

fn hazard_candidate(search: &HazardSearch<'_>, ox: i32, oz: i32) -> Option<(WorldTile, HazardKey)> {
    if ox == 0 && oz == 0 {
        return None;
    }
    let here = search.here;
    let tile = WorldTile {
        x: here.x.saturating_add(ox),
        z: here.z.saturating_add(oz),
        level: here.level,
    };
    let index_x = (ox + HAZARD_RETREAT_RADIUS) as usize;
    let index_z = (oz + HAZARD_RETREAT_RADIUS) as usize;
    let step_cost = if search.known {
        search.steps[index_x][index_z]
    } else {
        ox.abs().max(oz.abs()) as u8
    };
    if tile == search.hazard || step_cost == HAZARD_UNREACHABLE {
        return None;
    }
    let tile_dist = (tile.x - search.hazard.x)
        .abs()
        .max((tile.z - search.hazard.z).abs());
    let safe_escape = tile_dist > search.start_dist.max(1);
    let farther = tile_dist > search.start_dist;
    let away = i64::from(ox.signum() == search.away.0) + i64::from(oz.signum() == search.away.1);
    let key = (
        std::cmp::Reverse(safe_escape),
        std::cmp::Reverse(farther),
        step_cost,
        std::cmp::Reverse(away),
        std::cmp::Reverse(tile_dist),
        ox.abs(),
        oz.abs(),
    );
    Some((tile, key))
}
