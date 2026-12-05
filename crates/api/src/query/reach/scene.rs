use super::*;

/// Options for `SceneQuery::can_reach` (the m8aq `SceneReachOptions`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SceneReachOptions {
    /// Max BFS expansions; the m8aq default is 400 when `None`.
    pub max_steps: Option<u32>,
    /// Allow stopping one tile away from a blocked destination.
    pub adjacent_ok: bool,
}

fn local_in_bounds(scene: &SceneView, tile: LocalTile) -> bool {
    tile.lx >= 0 && tile.lz >= 0 && tile.lx < scene.width && tile.lz < scene.height
}

/// The built scene's collision surface plus the local player's tile
/// (the m8aq `SceneQuery`): tile mapping, flag reads, walkability and
/// reach.
pub struct SceneQuery<'a>(&'a SceneView, Option<WorldTile>);

impl<'a> SceneQuery<'a> {
    pub fn new(scene: &'a SceneView, player_tile: Option<WorldTile>) -> Self {
        SceneQuery(scene, player_tile)
    }

    /// Whether `tile` lies inside the built scene on its level.
    pub fn contains(&self, tile: WorldTile) -> bool {
        let scene = self.0;
        if !scene.available || tile.level != scene.level {
            return false;
        }
        let lx = tile.x - scene.base_x;
        let lz = tile.z - scene.base_z;
        lx >= 0 && lz >= 0 && lx < scene.width && lz < scene.height
    }

    /// The scene's build origin (m8aq `base()`).
    pub fn base(&self) -> WorldTile {
        WorldTile {
            x: self.0.base_x,
            z: self.0.base_z,
            level: self.0.level,
        }
    }

    /// The scene-local tile, `None` when the world tile is outside the
    /// scene (or on another level).
    pub fn to_local(&self, tile: WorldTile) -> Option<LocalTile> {
        if !self.contains(tile) {
            return None;
        }
        Some(LocalTile {
            lx: tile.x - self.0.base_x,
            lz: tile.z - self.0.base_z,
        })
    }

    /// The world tile of a scene-local tile, `None` when out of bounds
    /// (or the scene is unavailable).
    pub fn to_world(&self, tile: LocalTile) -> Option<WorldTile> {
        let scene = self.0;
        if !scene.available || !local_in_bounds(scene, tile) {
            return None;
        }
        Some(WorldTile {
            x: scene.base_x + tile.lx,
            z: scene.base_z + tile.lz,
            level: scene.level,
        })
    }

    /// The packed collision flags of a world tile, `None` when it is
    /// outside the scene.
    pub fn collision_at(&self, tile: WorldTile) -> Option<i32> {
        let local = self.to_local(tile)?;
        self.collision_at_local(local)
    }

    /// The packed collision flags of a scene-local tile, `None` when it
    /// is outside the scene.
    pub fn collision_at_local(&self, tile: LocalTile) -> Option<i32> {
        let scene = self.0;
        if !scene.available || !local_in_bounds(scene, tile) {
            return None;
        }
        scene
            .collision_flags
            .get((tile.lx * scene.height + tile.lz) as usize)
            .copied()
    }

    /// Whether the tile's flags are known (in-scene).
    pub fn probeable(&self, tile: WorldTile) -> bool {
        self.collision_at(tile).is_some()
    }

    /// Whether no walk-blocking flag bit is set on the tile. The client
    /// has no single `WALK_BLOCKED` const; the m8aq reference reads the
    /// packed `SQ_BLOCKED` mask (walk scenery + blocked ground/npcs).
    pub fn walkable(&self, tile: WorldTile) -> bool {
        self.collision_at(tile)
            .is_some_and(|flags| flags & CollisionFlag::SQ_BLOCKED == 0)
    }

    /// Walkable orthogonal stands whose edge into `destination` is not
    /// closed by the destination's wall mask. This is the same stop rule
    /// as an `adjacent_ok` reach probe, exposed as a zero-allocation
    /// iterator for route-goal selection.
    pub fn arrival_stands(&self, destination: WorldTile) -> impl Iterator<Item = WorldTile> + '_ {
        arrival_stands(
            destination,
            |stand| self.walkable(stand),
            |tile| self.collision_at(tile),
        )
    }

    /// Whether one adjacent step from `from` to `to` is clear (level and
    /// adjacency checked; diagonal steps need both orthogonal legs).
    pub fn can_step(&self, from: WorldTile, to: WorldTile) -> bool {
        if from.level != to.level {
            return false;
        }
        let dx = to.x - from.x;
        let dz = to.z - from.z;
        if dx.abs().max(dz.abs()) != 1 {
            return false;
        }
        let (Some(from_local), Some(_)) = (self.to_local(from), self.to_local(to)) else {
            return false;
        };
        let flags = |lx: i32, lz: i32| self.collision_at_local(LocalTile { lx, lz });
        can_step_local(&flags, from_local.lx, from_local.lz, dx, dz)
    }

    /// Whether the player can interact with `loc` from `from`; `None`
    /// when the loc's shape has no known approach model.
    pub fn can_operate_from(&self, loc: &LocView, from: WorldTile) -> Option<bool> {
        loc_approach::can_operate_from(loc, self.0, from)
    }

    /// The world tiles the player can operate `loc` from; `None` when
    /// the loc's shape has no known approach model.
    pub fn operable_tiles(&self, loc: &LocView) -> Option<Vec<WorldTile>> {
        loc_approach::operable_tiles(loc, self.0)
    }

    /// Compact bank-booth dest + readiness from `loc_approach` and an
    /// already-built flood. `None` when this loc has no footprint model.
    pub fn booth_approach(
        &self,
        loc: &LocView,
        flood: &ReachFlood,
    ) -> Option<loc_approach::BoothApproach> {
        let from = self.1?;
        loc_approach::booth_approach(loc, self.0, from, flood)
    }

    /// Whether the local player can walk to `destination` (BFS with a
    /// step budget; `adjacent_ok` stops one tile short).
    pub fn can_reach(&self, destination: WorldTile, options: &SceneReachOptions) -> bool {
        let Some(player) = self.1 else {
            return false;
        };
        if player.level != destination.level {
            return false;
        }
        let (Some(from), Some(to)) = (self.to_local(player), self.to_local(destination)) else {
            return false;
        };
        let flags = |lx: i32, lz: i32| self.collision_at_local(LocalTile { lx, lz });
        let reach: LocalReach<'_, dyn Fn(i32, i32) -> Option<i32>> = LocalReach {
            flags: &flags,
            from: (from.lx, from.lz),
            to: (to.lx, to.lz),
            max_steps: options.max_steps.unwrap_or(400),
            adjacent_ok: options.adjacent_ok,
        };
        can_reach_local(&reach, &mut ReachScratch::default())
    }

    /// One scene-bounded flood from the local player. Posted isolate
    /// `reachable` / `reachable_adj` bits use this — not N× [`Self::can_reach`].
    /// No 400-step cap: the build (typically 104×104) is the bound.
    pub fn flood_reach(&self) -> Option<ReachFlood> {
        let scene = self.0;
        if !scene.available {
            return None;
        }
        let player = self.1?;
        if player.level != scene.level {
            return None;
        }
        let from = self.to_local(player)?;
        let flags = |lx: i32, lz: i32| self.collision_at_local(LocalTile { lx, lz });
        flags(from.lx, from.lz)?;
        let grid = FloodGrid::new(scene.width, scene.height)?;
        let words = grid.n.div_ceil(64);
        let mut reachable = vec![0u64; words];
        let mut reachable_adj = vec![0u64; words];
        let mut exact_rank = vec![u16::MAX; grid.n];
        let queue = flood_exact(
            &grid,
            &flags,
            (from.lx, from.lz),
            &mut reachable,
            &mut exact_rank,
        );
        reachable_adj.copy_from_slice(&reachable);
        let mut adjacent_rank = exact_rank.clone();
        flood_adjacent(
            &grid,
            &flags,
            &queue,
            &mut reachable_adj,
            &mut adjacent_rank,
        );
        Some(ReachFlood {
            base_x: scene.base_x,
            base_z: scene.base_z,
            level: scene.level,
            width: scene.width,
            height: scene.height,
            reachable,
            reachable_adj,
            exact_rank,
            adjacent_rank,
        })
    }
}

/// Bitsets from [`SceneQuery::flood_reach`]: O(1) per entity after one BFS.
#[derive(Debug, Clone)]
pub struct ReachFlood {
    pub(super) base_x: i32,
    pub(super) base_z: i32,
    pub(super) level: i32,
    pub(super) width: i32,
    pub(super) height: i32,
    reachable: Vec<u64>,
    reachable_adj: Vec<u64>,
    exact_rank: Vec<u16>,
    adjacent_rank: Vec<u16>,
}

impl ReachFlood {
    /// `(reachable, reachable_adj)` for a world tile; both false if off-scene.
    pub fn at(&self, tile: &WorldTile) -> (bool, bool) {
        if tile.level != self.level {
            return (false, false);
        }
        let lx = tile.x - self.base_x;
        let lz = tile.z - self.base_z;
        if lx < 0 || lz < 0 || lx >= self.width || lz >= self.height {
            return (false, false);
        }
        let i = (lx as usize) * (self.height as usize) + (lz as usize);
        let bit = |bits: &[u64]| bits[i / 64] & (1u64 << (i % 64)) != 0;
        (bit(&self.reachable), bit(&self.reachable_adj))
    }

    /// JS-safe u32 words for the posted isolate view. `ReachFlood` keeps
    /// u64 internally; a u64 through JS `number` would drop bits above 2^53.
    pub fn pack_u32(&self) -> (Vec<u32>, Vec<u32>) {
        let n = (self.width as usize).saturating_mul(self.height as usize);
        (
            pack_u64_bitset_to_u32(&self.reachable, n),
            pack_u64_bitset_to_u32(&self.reachable_adj, n),
        )
    }

    /// Earliest dequeue ranks for exact and exact-or-adjacent reach.
    /// `u16::MAX` marks a tile that the corresponding flood cannot reach.
    pub fn ranks(&self) -> (&[u16], &[u16]) {
        (&self.exact_rank, &self.adjacent_rank)
    }
}

/// Scene-local tile grid for the flood bitsets.
struct FloodGrid {
    width: i32,
    height: i32,
    height_usize: usize,
    n: usize,
}

impl FloodGrid {
    fn new(width: i32, height: i32) -> Option<Self> {
        let (Ok(width_usize), Ok(height_usize)) = (usize::try_from(width), usize::try_from(height))
        else {
            return None;
        };
        let n = width_usize.checked_mul(height_usize)?;
        if n == 0 || n > usize::from(u16::MAX) {
            return None;
        }
        Some(Self {
            width,
            height,
            height_usize,
            n,
        })
    }

    fn index(&self, lx: i32, lz: i32) -> usize {
        (lx as usize) * self.height_usize + (lz as usize)
    }

    fn in_bounds(&self, lx: i32, lz: i32) -> bool {
        lx >= 0 && lz >= 0 && lx < self.width && lz < self.height
    }
}

fn flood_bit(bits: &[u64], i: usize) -> bool {
    bits[i / 64] & (1u64 << (i % 64)) != 0
}

fn flood_set(bits: &mut [u64], i: usize) {
    bits[i / 64] |= 1u64 << (i % 64);
}

/// Exact-reach BFS: fills `reachable` and `exact_rank`, returning every
/// dequeued tile in dequeue order.
fn flood_exact<F: Fn(i32, i32) -> Option<i32> + ?Sized>(
    grid: &FloodGrid,
    flags: &F,
    from: (i32, i32),
    reachable: &mut [u64],
    exact_rank: &mut [u16],
) -> Vec<(i32, i32)> {
    let mut queue = Vec::new();
    let from_idx = grid.index(from.0, from.1);
    flood_set(reachable, from_idx);
    exact_rank[from_idx] = 0;
    queue.push(from);
    let mut head = 0usize;
    while head < queue.len() {
        let (lx, lz) = queue[head];
        head += 1;
        for (dx, dz) in DIRS {
            let (nx, nz) = (lx + dx, lz + dz);
            if !grid.in_bounds(nx, nz) {
                continue;
            }
            let i = grid.index(nx, nz);
            if flood_bit(reachable, i) {
                continue;
            }
            if can_step_local(flags, lx, lz, dx, dz) {
                flood_set(reachable, i);
                exact_rank[i] = queue.len() as u16;
                queue.push((nx, nz));
            }
        }
    }
    queue
}

/// Adjacent-reach pass: marks each orthogonal neighbour of a reached tile
/// whose wall edge is open, keeping the earliest dequeue rank.
fn flood_adjacent<F: Fn(i32, i32) -> Option<i32> + ?Sized>(
    grid: &FloodGrid,
    flags: &F,
    queue: &[(i32, i32)],
    reachable_adj: &mut [u64],
    adjacent_rank: &mut [u16],
) {
    for (rank, &(lx, lz)) in queue.iter().enumerate() {
        for (dx, dz) in ORTHO {
            let (nx, nz) = (lx + dx, lz + dz);
            if !grid.in_bounds(nx, nz) {
                continue;
            }
            if can_reach_adjacent_tile(flags, nx, nz, dx, dz) {
                let i = grid.index(nx, nz);
                flood_set(reachable_adj, i);
                adjacent_rank[i] = adjacent_rank[i].min(rank as u16);
            }
        }
    }
}
