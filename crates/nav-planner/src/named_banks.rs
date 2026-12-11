//! Resolve the frozen roster against selected-content access placements and the
//! bound walk surface. Unsupported geometry stays visible for air fallback, but
//! never becomes a route target merely because the old catalog had a tile.

use crate::collision::WorldCollision;
use crate::movement::step_ok;
use crate::service_pick::{counter_npc_access_tiles, touched_tile, wall_between};
use api_read::named_banks::{BankDefinition, BankPlacement, NamedBank, NamedBankFacts};
use api_read::snapshot::WorldTile;
use std::cmp::Reverse;
use std::collections::{HashSet, VecDeque};

/// The map footprint of one bank access: a placed booth or chest loc, or a
/// teller NPC (one tile).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Footprint {
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub width: i32,
    pub length: i32,
}

/// Which neighbours of a footprint use its access.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessReach {
    /// Any tile next to the footprint, diagonals included: the C1 named-bank
    /// stands, whose script walk then clicks a booth or chest and lets the
    /// server walk the last step.
    Adjacent,
    /// Only the tiles in line with the footprint's edges (frozen
    /// `bankStand`'s east/west/north/south): a teller across a booth
    /// answers only a player in line with the counter — live at Varrock
    /// West, the Bank op from the booth's diagonal never opened the bank.
    /// BankBudget, whose Open tries the teller first, arrives in line.
    InLine,
}

impl Footprint {
    /// A one-tile access at `tile` (a packed booth or teller stand).
    pub fn tile(tile: WorldTile) -> Self {
        Footprint {
            x: tile.x,
            z: tile.z,
            level: tile.level,
            width: 1,
            length: 1,
        }
    }

    /// The per-axis gap from `tile` to this footprint; `(0, 0)` inside it.
    fn gap(&self, tile: WorldTile) -> (i32, i32) {
        let dx = (self.x - tile.x)
            .max(tile.x - (self.x + self.width - 1))
            .max(0);
        let dz = (self.z - tile.z)
            .max(tile.z - (self.z + self.length - 1))
            .max(0);
        (dx, dz)
    }

    /// Chebyshev distance from `tile` to this footprint; 0 inside it.
    fn distance(&self, tile: WorldTile) -> i32 {
        let (dx, dz) = self.gap(tile);
        dx.max(dz)
    }

    /// Whether `tile` is next to this footprint under `reach`.
    fn touches(&self, tile: WorldTile, reach: AccessReach) -> bool {
        let (dx, dz) = self.gap(tile);
        match reach {
            AccessReach::Adjacent => dx.max(dz) == 1,
            AccessReach::InLine => dx + dz == 1,
        }
    }

    /// This footprint's bounding box grown by one tile, row by row.
    fn around(self) -> impl Iterator<Item = WorldTile> {
        (self.x - 1..=self.x + self.width).flat_map(move |x| self.row_at(x))
    }

    /// One row of the bounding box at column `x`, grown by one tile.
    fn row_at(self, x: i32) -> impl Iterator<Item = WorldTile> {
        (self.z - 1..=self.z + self.length).map(move |z| WorldTile {
            x,
            z,
            level: self.level,
        })
    }

    /// Every access tile ([`is_access_tile`]) of this footprint alone.
    pub fn access_tiles(
        self,
        reach: AccessReach,
        walkable: impl Fn(WorldTile) -> bool,
    ) -> impl Iterator<Item = WorldTile> {
        self.around().filter(move |&tile| {
            is_access_tile(tile, std::slice::from_ref(&self), reach, &walkable)
        })
    }
}

impl From<&BankPlacement> for Footprint {
    fn from(placement: &BankPlacement) -> Self {
        Footprint {
            x: placement.x,
            z: placement.z,
            level: placement.level,
            width: placement.width,
            length: placement.length,
        }
    }
}

/// Whether a bank access is used from `tile`: walkable, inside no footprint,
/// and next to at least one under `reach`. The one rule for "where a bank is
/// used from": the C1 named-bank stands ([`resolve`], [`AccessReach::Adjacent`])
/// and BankBudget's packed-stand access tiles
/// ([`crate::bank_fetch::bank_access_tiles`], [`AccessReach::InLine`]).
pub fn is_access_tile(
    tile: WorldTile,
    footprints: &[Footprint],
    reach: AccessReach,
    walkable: &impl Fn(WorldTile) -> bool,
) -> bool {
    walkable(tile)
        && footprints
            .iter()
            .all(|footprint| footprint.distance(tile) != 0)
        && footprints
            .iter()
            .any(|footprint| footprint.touches(tile, reach))
}

const STAND_REACH_CAP: usize = 64;

fn reachable_floor_area(collision: &WorldCollision, start: WorldTile) -> usize {
    if !collision.standable(start) {
        return 0;
    }
    let mut seen = HashSet::with_capacity(STAND_REACH_CAP);
    let mut queue = VecDeque::with_capacity(STAND_REACH_CAP);
    seen.insert(start);
    queue.push_back(start);
    const CARDINALS: [(i32, i32); 4] = [(0, 1), (1, 0), (0, -1), (-1, 0)];
    while let Some(cur) = queue.pop_front() {
        if seen.len() >= STAND_REACH_CAP {
            break;
        }
        for d in CARDINALS {
            let next = WorldTile {
                x: cur.x + d.0,
                z: cur.z + d.1,
                level: cur.level,
            };
            if !seen.contains(&next) && step_ok(collision, cur, d) && collision.standable(next) {
                seen.insert(next);
                if seen.len() >= STAND_REACH_CAP {
                    break;
                }
                queue.push_back(next);
            }
        }
    }
    seen.len()
}

fn unobstructed_access(
    collision: &WorldCollision,
    tile: WorldTile,
    footprints: &[Footprint],
    reach: AccessReach,
) -> bool {
    collision.standable(tile)
        && footprints
            .iter()
            .all(|footprint| footprint.distance(tile) != 0)
        && footprints.iter().any(|&footprint| {
            footprint.touches(tile, reach)
                && !wall_between(collision, tile, touched_tile(footprint, tile))
        })
}

fn outside_footprints(tile: WorldTile, footprints: &[Footprint]) -> bool {
    footprints.iter().all(|fp| fp.distance(tile) != 0)
}

fn npc_stand_candidates(footprints: &[Footprint], collision: &WorldCollision) -> Vec<WorldTile> {
    let direct: Vec<WorldTile> = footprints
        .iter()
        .flat_map(|footprint| footprint.around())
        .filter(|&tile| unobstructed_access(collision, tile, footprints, AccessReach::InLine))
        .collect();
    if !direct.is_empty() {
        return direct;
    }
    let mut counter = Vec::new();
    for fp in footprints {
        if fp.width != 1 || fp.length != 1 {
            continue;
        }
        let stand = WorldTile {
            x: fp.x,
            z: fp.z,
            level: fp.level,
        };
        for tile in counter_npc_access_tiles(collision, stand)
            .into_iter()
            .flatten()
        {
            if outside_footprints(tile, footprints) {
                counter.push(tile);
            }
        }
    }
    counter
}

fn stand_for_collision(
    definition: &BankDefinition,
    footprints: &[Footprint],
    collision: &WorldCollision,
) -> Option<WorldTile> {
    if footprints.is_empty() {
        return None;
    }
    let mut candidates: Vec<WorldTile> = if definition.npc.is_some() {
        npc_stand_candidates(footprints, collision)
    } else {
        footprints
            .iter()
            .flat_map(|footprint| footprint.around())
            .filter(|&tile| unobstructed_access(collision, tile, footprints, AccessReach::Adjacent))
            .collect()
    };
    candidates.sort_unstable_by_key(|t| (t.x, t.z, t.level));
    candidates.dedup();
    candidates.into_iter().min_by_key(|&tile| {
        let area = reachable_floor_area(collision, tile);
        let in_line = definition.npc.is_some()
            || unobstructed_access(collision, tile, footprints, AccessReach::InLine);
        let dx = i64::from(tile.x) - i64::from(definition.tile.x);
        let dz = i64::from(tile.z) - i64::from(definition.tile.z);
        (Reverse(area), !in_line, dx * dx + dz * dz, tile.x, tile.z)
    })
}

fn stand_for(
    definition: &BankDefinition,
    footprints: &[Footprint],
    walkable: &impl Fn(WorldTile) -> bool,
) -> Option<WorldTile> {
    let reach = AccessReach::Adjacent;
    if !footprints.is_empty() && is_access_tile(definition.tile, footprints, reach, walkable) {
        return Some(definition.tile);
    }
    footprints
        .iter()
        .flat_map(|footprint| footprint.around())
        .filter(|&tile| is_access_tile(tile, footprints, reach, walkable))
        .min_by_key(|tile| {
            let dx = i64::from(tile.x) - i64::from(definition.tile.x);
            let dz = i64::from(tile.z) - i64::from(definition.tile.z);
            (dx * dx + dz * dz, tile.x, tile.z)
        })
}

pub fn resolve_in_world(
    catalog: &'static [BankDefinition],
    placements: &[BankPlacement],
    collision: &WorldCollision,
) -> NamedBankFacts {
    NamedBankFacts::from_banks(
        catalog
            .iter()
            .map(|definition| {
                let matched = matched_footprints(definition, placements);
                let stand = stand_for_collision(definition, &matched, collision);
                NamedBank {
                    name: definition.name,
                    tile: stand.unwrap_or(definition.tile),
                    definition: Some(definition),
                    routable: stand.is_some(),
                }
            })
            .collect(),
    )
}

pub fn resolve(
    catalog: &'static [BankDefinition],
    placements: &[BankPlacement],
    walkable: impl Fn(WorldTile) -> bool,
) -> NamedBankFacts {
    NamedBankFacts::from_banks(
        catalog
            .iter()
            .map(|definition| {
                let matched = matched_footprints(definition, placements);
                let stand = stand_for(definition, &matched, &walkable);
                NamedBank {
                    name: definition.name,
                    tile: stand.unwrap_or(definition.tile),
                    definition: Some(definition),
                    routable: stand.is_some(),
                }
            })
            .collect(),
    )
}

/// The placements that name this definition, with a positive footprint and
/// a matching NPC/kind pairing.
fn matched_footprints(definition: &BankDefinition, placements: &[BankPlacement]) -> Vec<Footprint> {
    placements
        .iter()
        .filter(|placement| {
            placement.name == definition.name
                && placement.level == definition.tile.level
                && placement.width > 0
                && placement.length > 0
                && (definition.npc.is_some()
                    == matches!(
                        placement.kind,
                        api_read::named_banks::BankPlacementKind::Npc
                    ))
        })
        .map(Footprint::from)
        .collect()
}
