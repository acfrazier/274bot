//! Burn-lane ranking inside the posted fire plot: native walkability and
//! step masks, excluding Fire locs and refused tiles.

use super::fire_tiles;
use crate::economy::scene::{Pages, ReachRef};
use crate::hunt::scene::Tile;
use api::query::ReachQueryView;
use api::snapshot::WorldTile;
use serde_json::{json, Value};
use std::collections::HashSet;

/// Frozen burn directions: west, east, south, north.
pub(super) const BURN_DIRS: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];
/// The frozen westward lane direction.
const WEST: (i32, i32) = (-1, 0);

/// No posted reach view: nothing is walkable.
const NO_REACH: ReachRef<'static> = ReachRef {
    available: false,
    base_x: 0,
    base_z: 0,
    level: 0,
    width: 0,
    height: 0,
    walkable: &[],
    step: &[],
    canlight: &[],
};

/// A fire plot: the burn area and its bank level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plot {
    pub x0: i32,
    pub x1: i32,
    pub z0: i32,
    pub z1: i32,
    pub level: i32,
}

impl Plot {
    pub(super) fn contains(self, tile: Tile) -> bool {
        tile.level == self.level
            && tile.x >= self.x0
            && tile.x <= self.x1
            && tile.z >= self.z0
            && tile.z <= self.z1
    }
}

/// The posted reach view, or [`NO_REACH`] when none was posted.
pub(super) fn reach_of(pages: &dyn Pages) -> ReachRef<'_> {
    pages.reach_bits().unwrap_or(NO_REACH)
}

impl ReachRef<'_> {
    fn bit(&self, bits: &[u32], tile: Tile) -> bool {
        ReachQueryView::bit_at(bits, self.window(), tile.world())
    }

    fn window(&self) -> api::query::ReachWindow {
        api::query::ReachWindow {
            base_x: self.base_x,
            base_z: self.base_z,
            level: self.level,
            width: self.width,
            height: self.height,
        }
    }

    fn walkable_at(&self, tile: Tile) -> bool {
        self.available && self.bit(self.walkable, tile)
    }

    fn canlight_available(&self) -> bool {
        !self.canlight.is_empty()
    }

    fn canlight_at(&self, tile: Tile) -> bool {
        self.available && self.canlight_available() && self.bit(self.canlight, tile)
    }

    fn can_step(&self, from: Tile, to: Tile) -> bool {
        if !self.available || from.level != self.level || to.level != self.level {
            return false;
        }
        let Some(bit) = step_bit(to.x - from.x, to.z - from.z) else {
            return false;
        };
        let lx = from.x - self.base_x;
        let lz = from.z - self.base_z;
        if lx < 0 || lz < 0 || lx >= self.width || lz >= self.height {
            return false;
        }
        let i = (lx as usize) * (self.height as usize) + lz as usize;
        self.step.get(i).is_some_and(|mask| mask & (1 << bit) != 0)
    }

    /// Why the view cannot rank a lane, if it cannot.
    fn missing(&self) -> Option<&'static str> {
        if !self.available {
            Some("missing walkable")
        } else if !self.canlight_available() {
            Some("missing canlight")
        } else {
            None
        }
    }
}

/// The step-mask bit of a one-tile move.
fn step_bit(dx: i32, dz: i32) -> Option<u32> {
    const MOVES: [(i32, i32); 8] = [
        (-1, 0),
        (1, 0),
        (0, -1),
        (0, 1),
        (-1, -1),
        (1, -1),
        (-1, 1),
        (1, 1),
    ];
    MOVES
        .iter()
        .position(|&step| step == (dx, dz))
        .map(|bit| bit as u32)
}

/// One lane search: the plot, its exclusions and the reach view.
struct Lanes<'a> {
    plot: Plot,
    refused: &'a HashSet<(i32, i32)>,
    fires: &'a [Tile],
    reach: ReachRef<'a>,
}

/// Ranked burn-lane candidate used only while scanning the posted plot.
#[derive(Clone, Copy)]
struct BurnRank {
    tile: Tile,
    direction: (i32, i32),
    run: i32,
    full: bool,
    west: bool,
    distance: i32,
}

impl BurnRank {
    /// Full, then west, then longer, then nearer; equals by `(x, z)`.
    fn beats(&self, cur: &Self) -> bool {
        let mine = (self.full, self.west, self.run, -self.distance);
        let theirs = (cur.full, cur.west, cur.run, -cur.distance);
        mine > theirs || (mine == theirs && (self.tile.x, self.tile.z) < (cur.tile.x, cur.tile.z))
    }
}

impl Lanes<'_> {
    /// A tile a fire can start on: in no refused set, not burning,
    /// walkable and lightable.
    fn open(&self, tile: Tile) -> bool {
        !self.refused.contains(&(tile.x, tile.z))
            && !self.fires.contains(&tile)
            && self.reach.walkable_at(tile)
            && self.reach.canlight_at(tile)
    }

    fn run_length(&self, start: Tile, direction: (i32, i32), cap: i32) -> i32 {
        if cap <= 0 || !self.plot.contains(start) || !self.open(start) {
            return 0;
        }
        let mut current = start;
        let mut run = 1;
        while run < cap {
            let next = Tile {
                x: current.x + direction.0,
                z: current.z + direction.1,
                level: current.level,
            };
            if !self.plot.contains(next) || !self.open(next) || !self.reach.can_step(current, next)
            {
                break;
            }
            run += 1;
            current = next;
        }
        run
    }

    /// The best of `best` and every lane from `tile`.
    fn rank_tile(
        &self,
        tile: Tile,
        here: Tile,
        want: i32,
        directions: &[(i32, i32)],
        mut best: Option<BurnRank>,
    ) -> Option<BurnRank> {
        if !self.open(tile) {
            return best;
        }
        for &direction in directions {
            let west = direction == WEST;
            let run = self.run_length(tile, direction, if west { want } else { 1 });
            let rank = BurnRank {
                tile,
                direction,
                run,
                full: run >= want,
                west,
                distance: (tile.x - here.x).abs().max((tile.z - here.z).abs()),
            };
            if best.is_none_or(|cur| rank.beats(&cur)) {
                best = Some(rank);
            }
        }
        best
    }

    fn select(&self, here: Option<Tile>, want: i32, directions: &[(i32, i32)]) -> Option<BurnRank> {
        let plot = self.plot;
        if plot.x1 < plot.x0 || plot.z1 < plot.z0 {
            return None;
        }
        let here = here.unwrap_or(Tile {
            x: plot.x0,
            z: plot.z0,
            level: plot.level,
        });
        let mut best = None;
        for z in plot.z0..=plot.z1 {
            for x in plot.x0..=plot.x1 {
                let tile = Tile {
                    x,
                    z,
                    level: plot.level,
                };
                best = self.rank_tile(tile, here, want, directions, best);
            }
        }
        best
    }
}

/// One burn-lane search request.
pub struct LaneQuery<'a> {
    pub plot: Plot,
    pub here: Option<WorldTile>,
    pub refused: &'a HashSet<(i32, i32)>,
    pub want: i32,
    pub directions: &'a [(i32, i32)],
}

/// A selected burn lane.
pub struct BurnLaneCandidate {
    pub start: WorldTile,
    pub direction: (i32, i32),
    pub run: i32,
}

/// Selects a burn lane from the posted walkability/canlight view. `Err`
/// names the missing view.
pub fn find_burn_lane(
    pages: &dyn Pages,
    query: &LaneQuery<'_>,
) -> Result<Option<BurnLaneCandidate>, &'static str> {
    let reach = reach_of(pages);
    if let Some(missing) = reach.missing() {
        return Err(missing);
    }
    let fires = fire_tiles(pages);
    let lanes = Lanes {
        plot: query.plot,
        refused: query.refused,
        fires: &fires,
        reach,
    };
    let here = query.here.map(|tile| Tile {
        x: tile.x,
        z: tile.z,
        level: tile.level,
    });
    let best = lanes.select(here, query.want, query.directions);
    Ok(best.map(|rank| BurnLaneCandidate {
        start: rank.tile.world(),
        direction: rank.direction,
        run: rank.run,
    }))
}

/// `dispatch("next-tile")`: the lane as the shim's tagged answer.
pub(super) fn next_tile(pages: &dyn Pages, query: &LaneQuery<'_>) -> Value {
    match find_burn_lane(pages, query) {
        Err(reason) => json!({ "kind": "notImpl", "reason": reason }),
        Ok(None) => json!({ "kind": "none" }),
        Ok(Some(lane)) => json!({
            "kind": "tile",
            "x": lane.start.x,
            "z": lane.start.z,
            "level": lane.start.level,
            "run": lane.run,
            "dir": { "dx": lane.direction.0, "dz": lane.direction.1 },
        }),
    }
}
