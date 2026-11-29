//! Shared access geometry and air/routed selection for service footprints.

#[cfg(test)]
use api::service_pick::{ServiceCandidate, ServicePick};
use api::snapshot::WorldTile;

use crate::collision::{WorldCollision, WALL_EAST, WALL_NORTH, WALL_SOUTH, WALL_WEST};
use crate::named_banks::{AccessReach, Footprint};
#[cfg(test)]
use crate::router::{find_first_with_avoid_budgets, FirstRouteSearch};
use crate::router::{AvoidRect, FindOptions};
#[cfg(test)]
use crate::transport::TransportGraph;
#[cfg(test)]
use crate::world_state::WorldState;

/// World sides permitted for a service access tile. Bits run north, east,
/// south, west from least significant to most significant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sides(u8);

impl Sides {
    pub(crate) const ALL: Self = Self(0x0f);

    /// Decode forceapproach's blocked-side mask, rotating clockwise by angle,
    /// then invert it to the open-side representation used by access geometry.
    pub(crate) const fn from_approach(packed: u8, angle: u8) -> Self {
        let turn = angle & 3;
        let mask = packed & 0x0f;
        let rotated = ((mask << turn) | (mask >> (4 - turn))) & 0x0f;
        Self(!rotated & 0x0f)
    }

    const fn allows(self, side: usize) -> bool {
        self.0 & (1 << side) != 0
    }
}

/// Standable access tiles outside `footprint`, filtered to allowed sides and
/// excluding a wall on the shared edge to the footprint tile touched.
pub(crate) fn service_access_tiles<'a>(
    collision: &'a WorldCollision,
    footprint: Footprint,
    reach: AccessReach,
    sides: Sides,
) -> impl Iterator<Item = WorldTile> + 'a {
    footprint
        .access_tiles(reach, |tile| collision.standable(tile))
        .filter(move |&tile| {
            let side = footprint_side(footprint, tile);
            sides.allows(side) && !wall_between(collision, tile, touched_tile(footprint, tile))
        })
}

fn footprint_side(footprint: Footprint, tile: WorldTile) -> usize {
    let west = tile.x < footprint.x;
    let east = tile.x >= footprint.x + footprint.width;
    let south = tile.z < footprint.z;
    let north = tile.z >= footprint.z + footprint.length;
    if north {
        0
    } else if east {
        1
    } else if south {
        2
    } else if west {
        3
    } else {
        0
    }
}

fn touched_tile(footprint: Footprint, tile: WorldTile) -> WorldTile {
    WorldTile {
        x: tile.x.clamp(footprint.x, footprint.x + footprint.width - 1),
        z: tile
            .z
            .clamp(footprint.z, footprint.z + footprint.length - 1),
        level: footprint.level,
    }
}

fn wall_between(collision: &WorldCollision, a: WorldTile, b: WorldTile) -> bool {
    if a.level != b.level {
        return false;
    }
    let (a_face, b_face) = match (b.x - a.x, b.z - a.z) {
        (0, 1) => (WALL_NORTH, WALL_SOUTH),
        (0, -1) => (WALL_SOUTH, WALL_NORTH),
        (1, 0) => (WALL_EAST, WALL_WEST),
        (-1, 0) => (WALL_WEST, WALL_EAST),
        _ => return false,
    };
    collision.walkable_word(a.x, a.z, a.level) & a_face != 0
        || collision.walkable_word(b.x, b.z, b.level) & b_face != 0
}

pub(crate) fn resolve_shop_keepers(
    data: &api::game_data::SelectedGameData,
    collision: &WorldCollision,
) -> api::service_pick::ShopKeeperFacts {
    api::service_pick::ShopKeeperFacts::resolve(data, |tile| {
        service_access_tiles(
            collision,
            Footprint {
                x: tile.x,
                z: tile.z,
                level: tile.level,
                width: 1,
                length: 1,
            },
            AccessReach::InLine,
            Sides::from_approach(0, 0),
        )
    })
}

/// Whether the collision bake holds every tile that a row's stand test read,
/// and no stand was dropped. A row that is `Unknown` may have a stand that the
/// retained list lacks, so no search over it proves an absence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandCoverage {
    /// Every tile read is in the bake and every stand is kept: an empty list
    /// is proof that the content gives the row no stand.
    Complete,
    /// A tile read lies outside the bake, or the row has more stands than the
    /// cap keeps: a stand may be missing from the list.
    Unknown,
}

/// The largest count of stand tiles that one site row keeps.
pub const SITE_ROW_STANDS: usize = 8;

/// A ground row has the spawn tile, or at most its four in-line neighbours.
pub const GROUND_ROW_STANDS: usize = 4;

#[derive(Debug, Clone, Copy)]
struct StandSpan {
    start: u32,
    len: u8,
    unknown: bool,
}

/// Stand tiles of every row of one kind: one pool, one span for each row.
///
/// A row's pick index is its position. The owner is built once for each
/// loaded world and shared by every bot; a pick borrows the slices.
#[derive(Debug)]
pub struct RowStands {
    spans: Box<[StandSpan]>,
    pool: Box<[WorldTile]>,
}

impl RowStands {
    /// The stand tiles kept for `row`; empty for a row that the owner lacks.
    pub fn access(&self, row: u16) -> &[WorldTile] {
        self.spans.get(usize::from(row)).map_or(&[][..], |span| {
            let start = span.start as usize;
            &self.pool[start..start + usize::from(span.len)]
        })
    }

    /// Whether `access(row)` holds every stand of the row. A row that the owner
    /// lacks is `Unknown`, never proof of absence.
    pub fn coverage(&self, row: u16) -> StandCoverage {
        match self.spans.get(usize::from(row)) {
            Some(span) if !span.unknown => StandCoverage::Complete,
            _ => StandCoverage::Unknown,
        }
    }

    /// The count of rows.
    pub fn rows(&self) -> usize {
        self.spans.len()
    }

    /// The count of stand tiles in the pool.
    pub fn stands(&self) -> usize {
        self.pool.len()
    }

    /// Heap bytes that this owner holds.
    pub fn heap_bytes(&self) -> usize {
        std::mem::size_of_val(&*self.spans) + std::mem::size_of_val(&*self.pool)
    }
}

/// Builds a [`RowStands`] one row at a time.
pub struct RowStandsBuilder {
    cap: usize,
    spans: Vec<StandSpan>,
    pool: Vec<WorldTile>,
}

impl RowStandsBuilder {
    /// A builder for `rows` rows that keeps at most `cap` stands for each row.
    pub fn new(rows: usize, cap: usize) -> Self {
        let mut spans = Vec::new();
        let mut pool = Vec::new();
        spans.reserve_exact(rows);
        pool.reserve(rows);
        Self {
            cap: cap.min(usize::from(u8::MAX)),
            spans,
            pool,
        }
    }

    /// Add the next row. The row keeps its first `cap` stands. Another stand
    /// beyond the cap, or `unknown`, makes the row `Unknown`: the dropped stands
    /// are unjudged coverage, never a proven absence.
    pub fn push_row(&mut self, stands: impl IntoIterator<Item = WorldTile>, unknown: bool) {
        let start = self.pool.len();
        let mut stands = stands.into_iter();
        self.pool.extend(stands.by_ref().take(self.cap));
        let capped = stands.next().is_some();
        self.spans.push(StandSpan {
            start: u32::try_from(start).expect("stand pool fits the u32 span start"),
            len: u8::try_from(self.pool.len() - start).expect("a row keeps at most the u8 cap"),
            unknown: unknown || capped,
        });
    }

    /// The owner. Shrinks the pool to its exact size.
    pub fn finish(self) -> RowStands {
        RowStands {
            spans: self.spans.into_boxed_slice(),
            pool: self.pool.into_boxed_slice(),
        }
    }
}

/// Stand tiles of every ground spawn. A row's stand is the spawn tile when it
/// is standable. Otherwise the stands are the in-line neighbours with no wall
/// on the shared edge ([`service_access_tiles`] with a one-tile footprint).
/// The row is `Unknown` when the spawn tile, or a neighbour that the second
/// test read, lies outside the bake.
pub(crate) fn resolve_ground_stands(
    spawns: &[api::game_data::ObjSpawn],
    collision: &WorldCollision,
) -> RowStands {
    let mut builder = RowStandsBuilder::new(spawns.len(), GROUND_ROW_STANDS);
    for spawn in spawns {
        let tile = WorldTile {
            x: spawn.x,
            z: spawn.z,
            level: spawn.plane,
        };
        if !collision.covered(tile) {
            builder.push_row([], true);
        } else if collision.standable(tile) {
            builder.push_row([tile], false);
        } else {
            let unknown = [(0, 1), (1, 0), (0, -1), (-1, 0)]
                .into_iter()
                .any(|(dx, dz)| {
                    !collision.covered(WorldTile {
                        x: tile.x + dx,
                        z: tile.z + dz,
                        level: tile.level,
                    })
                });
            builder.push_row(
                service_access_tiles(
                    collision,
                    Footprint::tile(tile),
                    AccessReach::InLine,
                    Sides::ALL,
                ),
                unknown,
            );
        }
    }
    builder.finish()
}

pub(crate) fn air_rank(
    from: WorldTile,
    tile: WorldTile,
    width: u8,
    length: u8,
    access: WorldTile,
) -> (i32, i32, i32, i32, i32) {
    let dx = (tile.x - from.x)
        .max(from.x - (tile.x + i32::from(width) - 1))
        .max(0);
    let dz = (tile.z - from.z)
        .max(from.z - (tile.z + i32::from(length) - 1))
        .max(0);
    (
        i32::from(tile.level != from.level),
        dx.max(dz),
        (access.x - from.x).abs().max((access.z - from.z).abs()),
        access.x,
        access.z,
    )
}

/// Select the air-nearest access over borrowed, prevalidated candidates.
/// Ties preserve the bank rule: same level, footprint Chebyshev distance,
/// access Chebyshev distance, then access x and z.
///
/// Test-only ordering oracle: the host always routes the complete domain.
#[cfg(test)]
pub(crate) fn nearest_service_air<'a>(
    candidates: impl Iterator<Item = ServiceCandidate<'a>>,
    from: WorldTile,
) -> Option<ServicePick> {
    let mut best = None;
    let mut best_key = None;
    for candidate in candidates {
        let tile = candidate.tile;
        for &access_tile in candidate.access {
            let key = air_rank(from, tile, candidate.width, candidate.length, access_tile);
            if best_key.is_none_or(|current| key < current) {
                best_key = Some(key);
                best = Some(ServicePick {
                    index: candidate.index,
                    access_tile,
                });
            }
        }
    }
    best
}

/// Run one first-goal search over the complete target set, with teleports and
/// bank fetching disabled. The owner decides candidate eligibility before
/// constructing `targets`.
///
/// Test-only: the host submits [`routed_request`] to the cooperative job.
#[cfg(test)]
#[expect(
    clippy::too_many_arguments,
    reason = "Complete routed service-search inputs."
)]
pub(crate) fn nearest_service_routed(
    collision: &WorldCollision,
    graph: &TransportGraph,
    from: WorldTile,
    targets: &[WorldTile],
    mut opts: FindOptions,
    state: &WorldState,
    avoid: &[AvoidRect],
    budgets: (usize, usize),
) -> FirstRouteSearch {
    opts.allow_teleports = false;
    opts.allow_bank_fetch = false;
    opts.prefer_target_order = true;
    find_first_with_avoid_budgets(
        collision, graph, from, targets, opts, state, avoid, budgets.0, budgets.1,
    )
}

/// Build the cooperative request used by the host route job. Targets are
/// supplied as one complete owned set; this helper never pages or copies it.
pub fn routed_request(
    from: WorldTile,
    targets: Box<[WorldTile]>,
    mut options: FindOptions,
    avoid: Box<[AvoidRect]>,
    max_settles: usize,
) -> crate::router::SearchRequest {
    options.allow_teleports = false;
    options.allow_bank_fetch = false;
    options.prefer_target_order = true;
    crate::router::SearchRequest::First {
        from,
        targets,
        fallback: Box::default(),
        options,
        avoid,
        max_settles,
    }
}
