//! Mobile hunter reach: the engine step rule, the collision flood-fill of
//! reachable NPC positions, the acquisition/threat envelope they produce, and
//! the carves subtracting the unreachable cells.

use api::query::loc_approach::LocApproach;
use api::snapshot::WorldTile;
use nav_planner::collision::WorldCollision;
use nav_planner::zones::{ThreatEnvelope, Zone};

use crate::services::StepStrategy;

/// Engine facts that bound where a moving hunter can acquire a player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct MobileReach {
    /// NPC footprint side (`npc.size`).
    pub size: i32,
    /// Chebyshev bound on the NPC's south-west tile from its spawn: the larger
    /// of its wander box and the farthest a valid chase can carry it.
    pub move_radius: i32,
    /// `huntrange`, measured from the NPC's south-west tile.
    pub hunt_range: i32,
    /// Attack distance beyond the NPC footprint for AP attacks.
    pub attack_range: i32,
    /// The engine's spawn-to-target tether, before collision clipping.
    pub target_radius: i32,
    /// A reachable script mode uses melee attacks.
    pub melee: bool,
    /// Reachable script modes use the player-to-NPC projectile ray.
    pub ap: bool,
    /// The hunt mode requires `check_vis=lineofsight`.
    pub line_of_sight: bool,
    /// The collision rule the engine steps this NPC under.
    pub strategy: StepStrategy,
}

/// Engine `routefinder/flags.ts` movement masks. The baked raw flags share the
/// engine's wall (`0xff`), loc (`0x100`), projectile-blocker (`0x3fe00`),
/// ground-decor (`0x40000`) and ground (`0x200000`) bits; dynamic NPC/player
/// occupancy is never baked, so it is treated as open.
mod npc_block {
    pub const SOUTH: u32 = 0x24_0102;
    pub const NORTH: u32 = 0x24_0120;
    pub const WEST: u32 = 0x24_0108;
    pub const EAST: u32 = 0x24_0180;
    pub const SOUTH_WEST: u32 = 0x24_010e;
    pub const SOUTH_EAST: u32 = 0x24_0183;
    pub const NORTH_WEST: u32 = 0x24_0138;
    pub const NORTH_EAST: u32 = 0x24_01e0;
    pub const NORTH_AND_SOUTH_EAST: u32 = 0x24_013e;
    pub const NORTH_AND_SOUTH_WEST: u32 = 0x24_01e3;
    pub const NORTH_EAST_AND_WEST: u32 = 0x24_018f;
    pub const SOUTH_EAST_AND_WEST: u32 = 0x24_01f8;
}

/// Whether the engine moves a `size`×`size` NPC whose south-west tile is
/// `(x, z)` one step by `(dx, dz)`: `PathingEntity.takeStep` takes a diagonal
/// only for width-1 NPCs and otherwise tries the E/W then the N/S component,
/// each through `StepValidator.canTravel` under the NPC's own collision
/// `strategy` with no dynamic extra flag.
fn npc_step_ok(
    flag: &impl Fn(i32, i32) -> u32,
    x: i32,
    z: i32,
    (dx, dz): (i32, i32),
    size: i32,
    strategy: StepStrategy,
) -> bool {
    use npc_block::*;
    let open = |x: i32, z: i32, mask: u32| strategy.can_move(flag(x, z), mask);
    if size == 1 {
        return single_step_open(flag, x, z, dx, dz, strategy);
    }
    // Sizes 2 and up: the engine's size-2 cases equal this general form.
    match (dx, dz) {
        (0, -1) => {
            open(x, z - 1, SOUTH_WEST)
                && open(x + size - 1, z - 1, SOUTH_EAST)
                && (x + 1..x + size - 1).all(|mid| open(mid, z - 1, NORTH_EAST_AND_WEST))
        }
        (0, 1) => {
            open(x, z + size, NORTH_WEST)
                && open(x + size - 1, z + size, NORTH_EAST)
                && (x + 1..x + size - 1).all(|mid| open(mid, z + size, SOUTH_EAST_AND_WEST))
        }
        (-1, 0) => {
            open(x - 1, z, SOUTH_WEST)
                && open(x - 1, z + size - 1, NORTH_WEST)
                && (z + 1..z + size - 1).all(|mid| open(x - 1, mid, NORTH_AND_SOUTH_EAST))
        }
        (1, 0) => {
            open(x + size, z, SOUTH_EAST)
                && open(x + size, z + size - 1, NORTH_EAST)
                && (z + 1..z + size - 1).all(|mid| open(x + size, mid, NORTH_AND_SOUTH_WEST))
        }
        _ => false,
    }
}

/// The width-1 step rule: a cardinal step checks one tile, a diagonal checks
/// the corner plus both orthogonal components.
fn single_step_open(
    flag: &impl Fn(i32, i32) -> u32,
    x: i32,
    z: i32,
    dx: i32,
    dz: i32,
    strategy: StepStrategy,
) -> bool {
    use npc_block::*;
    let open = |x: i32, z: i32, mask: u32| strategy.can_move(flag(x, z), mask);
    match (dx, dz) {
        (0, -1) => open(x, z - 1, SOUTH),
        (0, 1) => open(x, z + 1, NORTH),
        (-1, 0) => open(x - 1, z, WEST),
        (1, 0) => open(x + 1, z, EAST),
        (-1, -1) => open(x - 1, z - 1, SOUTH_WEST) && open(x - 1, z, WEST) && open(x, z - 1, SOUTH),
        (-1, 1) => open(x - 1, z + 1, NORTH_WEST) && open(x - 1, z, WEST) && open(x, z + 1, NORTH),
        (1, -1) => open(x + 1, z - 1, SOUTH_EAST) && open(x + 1, z, EAST) && open(x, z - 1, SOUTH),
        (1, 1) => open(x + 1, z + 1, NORTH_EAST) && open(x + 1, z, EAST) && open(x, z + 1, NORTH),
        _ => false,
    }
}

/// The shared state of one mobile hunter's reach scan: the flag source, the
/// flood-filled occupancy grid, and the spawn-centred coordinates that index it.
struct ReachScan<'a> {
    flag: &'a (dyn Fn(i32, i32) -> u32 + 'a),
    occupied: &'a [bool],
    side: usize,
    spawn_x: i32,
    spawn_z: i32,
    radius: i32,
    level: i32,
}

impl<'a> ReachScan<'a> {
    /// Whether an NPC south-west tile is a reachable, occupied flood cell.
    fn occupied_at(&self, x: i32, z: i32) -> bool {
        let (dx, dz) = (
            x - self.spawn_x + self.radius,
            z - self.spawn_z + self.radius,
        );
        (dx >= 0 && dz >= 0 && dx < self.side as i32 && dz < self.side as i32)
            .then(|| dz as usize * self.side + dx as usize)
            .is_some_and(|index| self.occupied[index])
    }

    /// Whether a player tile sees an NPC footprint through clear flags.
    fn visible(&self, x: i32, z: i32, npc_x: i32, npc_z: i32, size: i32) -> bool {
        api::line_of_sight::has_line_of_sight_local(
            &|x, z| Some((self.flag)(x, z) as i32),
            api::line_of_sight::Footprint {
                lx: x,
                lz: z,
                size: 1,
            },
            api::line_of_sight::Footprint {
                lx: npc_x,
                lz: npc_z,
                size,
            },
        )
    }
}

/// Bake acquisition and pursuit from the same collision-reachable NPC positions.
/// `Npc.ts:652-701` bounds the target by its spawn tether. Movement follows
/// `PathingEntity.takeStep`; attacks follow `inOperableDistance` (melee) or
/// `inApproachDistance` (footprint range and the reverse projectile ray).
pub(super) fn mobile_acquisition(
    collision: &WorldCollision,
    flag: &impl Fn(i32, i32) -> u32,
    zone: &Zone,
    reach: MobileReach,
    index: usize,
) -> Result<(Vec<bool>, ThreatEnvelope), crate::GenerationError> {
    if collision.flags.is_none() {
        return Err(crate::GenerationError::MobileReachNeedsRawFlags);
    }
    let occupied = flood_reach(flag, zone, reach);
    let radius = reach.move_radius;
    let scan = ReachScan {
        flag,
        occupied: &occupied,
        side: (2 * radius + 1) as usize,
        spawn_x: zone.spawn_x,
        spawn_z: zone.spawn_z,
        radius,
        level: i32::from(zone.level),
    };
    let (mut threat, mut words) = threat_envelope(zone, reach, index)?;
    let attack_box = mark_attacked(&scan, reach, index, &threat, &mut words)?;
    let member = member_mask(&scan, zone, reach);
    compact_threat(&mut threat, &mut words, attack_box);
    threat.words = words.into_boxed_slice();
    Ok((member, threat))
}

/// The collision flood-fill of NPC south-west positions reachable from the
/// spawn within the move radius, as a `side`×`side` occupancy grid.
fn flood_reach(flag: &impl Fn(i32, i32) -> u32, zone: &Zone, reach: MobileReach) -> Vec<bool> {
    let radius = reach.move_radius;
    let side = (2 * radius + 1) as usize;
    let (spawn_x, spawn_z) = (zone.spawn_x, zone.spawn_z);
    let cell = |x: i32, z: i32| -> Option<usize> {
        let (dx, dz) = (x - spawn_x + radius, z - spawn_z + radius);
        if dx >= 0 && dz >= 0 && dx < side as i32 && dz < side as i32 {
            Some(dz as usize * side + dx as usize)
        } else {
            None
        }
    };
    let mut occupied = vec![false; side * side];
    let mut queue = std::collections::VecDeque::from([(spawn_x, spawn_z)]);
    occupied[cell(spawn_x, spawn_z).expect("spawn is the flood centre")] = true;
    while let Some((x, z)) = queue.pop_front() {
        for dir @ (dx, dz) in [
            (0, -1),
            (0, 1),
            (-1, 0),
            (1, 0),
            (-1, -1),
            (-1, 1),
            (1, -1),
            (1, 1),
        ] {
            let Some(next) = cell(x + dx, z + dz) else {
                continue;
            };
            if occupied[next] || !npc_step_ok(flag, x, z, dir, reach.size, reach.strategy) {
                continue;
            }
            occupied[next] = true;
            queue.push_back((x + dx, z + dz));
        }
    }
    occupied
}

/// The spawn-tethered threat envelope and its zeroed attack bit words.
fn threat_envelope(
    zone: &Zone,
    reach: MobileReach,
    index: usize,
) -> Result<(ThreatEnvelope, Vec<u64>), crate::GenerationError> {
    let (spawn_x, spawn_z) = (zone.spawn_x, zone.spawn_z);
    let threat = ThreatEnvelope {
        zone: u16::try_from(index)
            .map_err(|_| crate::GenerationError::ZoneCarveIndexOverflow { index })?,
        min_x: spawn_x - reach.target_radius,
        min_z: spawn_z - reach.target_radius,
        max_x: spawn_x + reach.target_radius,
        max_z: spawn_z + reach.target_radius,
        words: Box::new([]),
    };
    let threat_width = (threat.max_x - threat.min_x + 1) as usize;
    let words = vec![0u64; (threat_width * threat_width).div_ceil(64)];
    Ok((threat, words))
}

/// The min/max corner pair of an attacked bounding box, used for compaction.
type AttackCorners = ((i32, i32), (i32, i32));

/// Mark every attacked cell in the threat envelope, returning the bounding box
/// of the attacked cells (min/max corners) used for compaction.
fn mark_attacked(
    scan: &ReachScan<'_>,
    reach: MobileReach,
    index: usize,
    threat: &ThreatEnvelope,
    words: &mut [u64],
) -> Result<AttackCorners, crate::GenerationError> {
    let melee = LocApproach {
        width: u8::try_from(reach.size).map_err(|_| crate::GenerationError::HunterSizeInvalid {
            npc_id: format!("zone {index}"),
            size: reach.size,
        })?,
        length: reach.size as u8,
        blocked_sides: 0,
    };
    let mut attack_min = (i32::MAX, i32::MAX);
    let mut attack_max = (i32::MIN, i32::MIN);
    let melee_radius = reach.target_radius - reach.attack_range.max(1) + 1;
    let threat_width = (threat.max_x - threat.min_x + 1) as usize;
    for z in threat.min_z..=threat.max_z {
        for x in threat.min_x..=threat.max_x {
            if cell_attacked(scan, reach, x, z, melee_radius, &melee) {
                let bit = (z - threat.min_z) as usize * threat_width + (x - threat.min_x) as usize;
                words[bit / 64] |= 1u64 << (bit % 64);
                attack_min.0 = attack_min.0.min(x);
                attack_min.1 = attack_min.1.min(z);
                attack_max.0 = attack_max.0.max(x);
                attack_max.1 = attack_max.1.max(z);
            }
        }
    }
    Ok((attack_min, attack_max))
}

/// Whether a player tile is attacked: an AP ray to a reachable footprint, or a
/// melee contact that is not an OpTrigger target-tether corner.
/// `Npc.ts:665-670` excludes the tether corners from melee reach only.
fn cell_attacked(
    scan: &ReachScan<'_>,
    reach: MobileReach,
    x: i32,
    z: i32,
    melee_radius: i32,
    melee: &LocApproach,
) -> bool {
    let melee_corner = reach.melee
        && (x - scan.spawn_x).abs() == melee_radius
        && (z - scan.spawn_z).abs() == melee_radius;
    let ap_attacked = reach.ap
        && (z - reach.size + 1 - reach.attack_range..=z + reach.attack_range)
            .any(|npc_z| ap_row_attacked(scan, reach, x, z, npc_z));
    let melee_attacked = reach.melee
        && !melee_corner
        && (z - reach.size..=z + 1)
            .any(|npc_z| melee_row_attacked(scan, reach, x, z, melee, npc_z));
    ap_attacked || melee_attacked
}

/// Whether any reachable footprint cell in the AP band around `(x, z)` has a
/// clear projectile ray to the player tile.
fn ap_row_attacked(scan: &ReachScan<'_>, reach: MobileReach, x: i32, z: i32, npc_z: i32) -> bool {
    let lo_x = x - reach.size + 1 - reach.attack_range;
    let hi_x = x + reach.attack_range;
    (lo_x..=hi_x)
        .any(|npc_x| scan.occupied_at(npc_x, npc_z) && scan.visible(x, z, npc_x, npc_z, reach.size))
}

/// Whether any reachable footprint cell in the melee band around `(x, z)` can
/// operate on the player tile under the engine's melee rule.
fn melee_row_attacked(
    scan: &ReachScan<'_>,
    reach: MobileReach,
    x: i32,
    z: i32,
    melee: &LocApproach,
    npc_z: i32,
) -> bool {
    let lo_x = x - reach.size;
    let hi_x = x + 1;
    (lo_x..=hi_x).any(|npc_x| {
        scan.occupied_at(npc_x, npc_z)
            && melee.can_operate(
                WorldTile {
                    x: npc_x,
                    z: npc_z,
                    level: scan.level,
                },
                WorldTile {
                    x,
                    z,
                    level: scan.level,
                },
                (scan.flag)(x, z) as i32,
            )
    })
}

/// The zone rectangle's hunt-acquisition membership: a cell is acquired when a
/// reachable NPC position within `hunt_range` has a clear hunt ray (when the
/// mode requires line of sight).
fn member_mask(scan: &ReachScan<'_>, zone: &Zone, reach: MobileReach) -> Vec<bool> {
    let width = (zone.max_x - zone.min_x + 1) as usize;
    let hunt = reach.hunt_range;
    let mut member = vec![false; width * (zone.max_z - zone.min_z + 1) as usize];
    for z in zone.min_z..=zone.max_z {
        for x in zone.min_x..=zone.max_x {
            // HuntIterator acquires through a clear hunt ray even where no
            // attack is possible. Pursuit can reach attack tiles later.
            let acquired = (z - hunt..=z + hunt)
                .any(|npc_z| hunt_row_acquires(scan, reach, x, z, hunt, npc_z));
            member[(z - zone.min_z) as usize * width + (x - zone.min_x) as usize] = acquired;
        }
    }
    member
}

/// Whether any reachable NPC position in the row `npc_z` within `hunt` of the
/// player tile `(x, z)` acquires it through a clear hunt ray.
fn hunt_row_acquires(
    scan: &ReachScan<'_>,
    reach: MobileReach,
    x: i32,
    z: i32,
    hunt: i32,
    npc_z: i32,
) -> bool {
    (x - hunt..=x + hunt).any(|npc_x| {
        scan.occupied_at(npc_x, npc_z)
            && (!reach.line_of_sight || scan.visible(x, z, npc_x, npc_z, 1))
    })
}

/// Store only the nonzero attack bounding box. This changes the bit layout, not
/// attack membership, and costs nothing in the runtime lookup.
fn compact_threat(
    threat: &mut ThreatEnvelope,
    words: &mut Vec<u64>,
    attack_box: ((i32, i32), (i32, i32)),
) {
    let (attack_min, attack_max) = attack_box;
    if attack_min.0 > attack_max.0
        || (attack_min == (threat.min_x, threat.min_z)
            && attack_max == (threat.max_x, threat.max_z))
    {
        return;
    }
    let threat_width = (threat.max_x - threat.min_x + 1) as usize;
    let compact_width = (attack_max.0 - attack_min.0 + 1) as usize;
    let compact_height = (attack_max.1 - attack_min.1 + 1) as usize;
    let mut compact = vec![0u64; (compact_width * compact_height).div_ceil(64)];
    for z in attack_min.1..=attack_max.1 {
        for x in attack_min.0..=attack_max.0 {
            let source = (z - threat.min_z) as usize * threat_width + (x - threat.min_x) as usize;
            if words[source / 64] & (1u64 << (source % 64)) != 0 {
                let target =
                    (z - attack_min.1) as usize * compact_width + (x - attack_min.0) as usize;
                compact[target / 64] |= 1u64 << (target % 64);
            }
        }
    }
    (threat.min_x, threat.min_z) = attack_min;
    (threat.max_x, threat.max_z) = attack_max;
    *words = compact;
}

/// Subtract every cell of a moving hunter's rectangle that
/// [`mobile_acquisition`] rules out. Identical horizontal runs on consecutive
/// rows merge into one rectangle to keep the packed carve list compact.
pub(super) fn append_mobile_reach_carves(
    zone: &Zone,
    member: &[bool],
    index: usize,
    carves: &mut Vec<(u16, nav_planner::router::AvoidRect)>,
) -> Result<(), crate::GenerationError> {
    let index = u16::try_from(index)
        .map_err(|_| crate::GenerationError::ZoneCarveIndexOverflow { index })?;
    let level = i32::from(zone.level);
    let width = (zone.max_x - zone.min_x + 1) as usize;
    // (min_x, max_x, carve position) of the runs that end on the previous row.
    let mut open_runs: Vec<(i32, i32, usize)> = Vec::new();
    for z in zone.min_z..=zone.max_z {
        let row = &member[(z - zone.min_z) as usize * width..][..width];
        let mut next_runs = Vec::new();
        let mut x = zone.min_x;
        while x <= zone.max_x {
            if row[(x - zone.min_x) as usize] {
                x += 1;
                continue;
            }
            let run_min = x;
            while x < zone.max_x && !row[(x + 1 - zone.min_x) as usize] {
                x += 1;
            }
            let position = merge_or_push_run(
                open_runs.iter(),
                carves,
                index,
                level,
                CarveRun {
                    min_x: run_min,
                    max_x: x,
                    z,
                },
            );
            next_runs.push((run_min, x, position));
            x += 1;
        }
        open_runs = next_runs;
    }
    Ok(())
}

/// Extend a previous-row carve when this run matches it, otherwise push a new
/// one; returns the carve position either way.
fn merge_or_push_run<'a>(
    mut open_runs: impl Iterator<Item = &'a (i32, i32, usize)>,
    carves: &mut Vec<(u16, nav_planner::router::AvoidRect)>,
    index: u16,
    level: i32,
    run: CarveRun,
) -> usize {
    if let Some(&(_, _, position)) =
        open_runs.find(|(min_x, max_x, _)| *min_x == run.min_x && *max_x == run.max_x)
    {
        carves[position].1.max_z = run.z;
        return position;
    }
    carves.push((
        index,
        nav_planner::router::AvoidRect {
            min_x: run.min_x,
            max_x: run.max_x,
            min_z: run.z,
            max_z: run.z,
            level: Some(level),
        },
    ));
    carves.len() - 1
}

/// A horizontal carve run: its x extent on the row `z`.
#[derive(Clone, Copy)]
struct CarveRun {
    min_x: i32,
    max_x: i32,
    z: i32,
}
