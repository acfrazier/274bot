use super::*;

/// Compact derived reach query posted on the isolate snapshot. Not a
/// scene retain and not a second flood: walkable bits come from the same
/// borrowed [`SceneView`] the flood already used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReachQueryView {
    pub available: bool,
    pub base_x: i32,
    pub base_z: i32,
    pub level: i32,
    pub width: i32,
    pub height: i32,
    pub walkable: Vec<u32>,
    pub reachable: Vec<u32>,
    pub reachable_adj: Vec<u32>,
    /// Earliest native flood dequeue rank for exact reach; `u16::MAX`
    /// means unreachable. Index is `lx * height + lz`.
    pub exact_rank: Vec<u16>,
    /// Earliest exact or wall-valid orthogonal-adjacent dequeue rank;
    /// `u16::MAX` means unreachable by either rule.
    pub adjacent_rank: Vec<u16>,
    /// One byte per in-scene tile (`lx * height + lz`); bit `i` is
    /// DIRS[i] from that tile. Empty when unavailable.
    pub step: Vec<u8>,
    /// Scene-window crop of the shared static canlight plane, packed as
    /// JS-safe u32 words at `lx * height + lz`. Empty means unavailable
    /// (distinct from a present all-zero mask of the window length).
    pub canlight: Vec<u32>,
}

/// The scene window a posted reach view covers: its origin, level and size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReachWindow {
    pub base_x: i32,
    pub base_z: i32,
    pub level: i32,
    pub width: i32,
    pub height: i32,
}

impl ReachQueryView {
    /// Posted when `here` is missing or `scene.available` is false.
    /// Explicit unavailable, not an omitted table: omission would keep a
    /// previous course flood on the isolate.
    pub fn unavailable() -> Self {
        Self {
            available: false,
            base_x: 0,
            base_z: 0,
            level: 0,
            width: 0,
            height: 0,
            walkable: Vec::new(),
            reachable: Vec::new(),
            reachable_adj: Vec::new(),
            exact_rank: Vec::new(),
            adjacent_rank: Vec::new(),
            step: Vec::new(),
            canlight: Vec::new(),
        }
    }

    /// Bitset bytes for one posted view (walkable + reachable + adj + canlight).
    pub fn bitset_bytes(&self) -> usize {
        self.walkable
            .len()
            .saturating_add(self.reachable.len())
            .saturating_add(self.reachable_adj.len())
            .saturating_add(self.canlight.len())
            .saturating_mul(4)
    }

    /// Adjacent-step mask bytes (one per in-scene tile).
    pub fn step_bytes(&self) -> usize {
        self.step.len()
    }

    /// Exact plus adjacent dequeue-rank bytes (two u16 values per tile).
    pub fn rank_bytes(&self) -> usize {
        self.exact_rank
            .len()
            .saturating_add(self.adjacent_rank.len())
            .saturating_mul(2)
    }

    /// Bitsets plus step masks. Design bound, not a measured win.
    pub fn view_bytes(&self) -> usize {
        self.bitset_bytes()
            .saturating_add(self.step_bytes())
            .saturating_add(self.rank_bytes())
    }

    /// The scene window this view covers.
    pub fn window(&self) -> ReachWindow {
        ReachWindow {
            base_x: self.base_x,
            base_z: self.base_z,
            level: self.level,
            width: self.width,
            height: self.height,
        }
    }

    pub fn bit_at(words: &[u32], window: ReachWindow, tile: WorldTile) -> bool {
        let ReachWindow {
            base_x,
            base_z,
            level,
            width,
            height,
        } = window;
        if tile.level != level {
            return false;
        }
        let lx = tile.x - base_x;
        let lz = tile.z - base_z;
        if lx < 0 || lz < 0 || lx >= width || lz >= height {
            return false;
        }
        let i = (lx as usize) * (height as usize) + (lz as usize);
        let word = i / 32;
        let bit = i % 32;
        words.get(word).is_some_and(|w| w & (1u32 << bit) != 0)
    }

    /// Posted `canStep` lookup: same level, Chebyshev 1, then the native
    /// adjacent-step bit. Unavailable, zero-distance, off-scene `from`,
    /// and missing masks are false.
    pub fn can_step(&self, from: WorldTile, to: WorldTile) -> bool {
        if !self.available {
            return false;
        }
        if from.level != to.level || from.level != self.level {
            return false;
        }
        let Some(bit) = step_dir_bit(to.x - from.x, to.z - from.z) else {
            return false;
        };
        let lx = from.x - self.base_x;
        let lz = from.z - self.base_z;
        if lx < 0 || lz < 0 || lx >= self.width || lz >= self.height {
            return false;
        }
        let i = (lx as usize) * (self.height as usize) + (lz as usize);
        self.step.get(i).is_some_and(|m| m & (1u8 << bit) != 0)
    }

    /// Bounded O(1) coordinate reach using the native flood's dequeue
    /// order. This matches [`SceneQuery::can_reach`] without running a
    /// second BFS: exact targets and valid adjacency are checked before
    /// incrementing the expansion budget, so rank `k` succeeds at `k`.
    pub fn can_reach(&self, destination: WorldTile, options: &SceneReachOptions) -> bool {
        if self.width <= 0 || self.height <= 0 {
            return false;
        }
        let Some(tile_count) = (self.width as usize).checked_mul(self.height as usize) else {
            return false;
        };
        if !self.available
            || self.exact_rank.len() != tile_count
            || self.adjacent_rank.len() != tile_count
            || destination.level != self.level
        {
            return false;
        }
        let Some(i) = self.local_index(destination) else {
            return false;
        };
        let (bits, ranks) = if options.adjacent_ok {
            (&self.reachable_adj, &self.adjacent_rank)
        } else {
            (&self.reachable, &self.exact_rank)
        };
        let bit = bits
            .get(i / 32)
            .is_some_and(|word| word & (1u32 << (i % 32)) != 0);
        let rank = ranks.get(i).copied().unwrap_or(u16::MAX);
        bit && rank != u16::MAX && u32::from(rank) <= options.max_steps.unwrap_or(400)
    }

    /// Snapshot the exact tiles at or before `max_steps` in the dequeue
    /// order of a route probe (`localReach.ts:83–106`).
    pub fn route_probe(&self, from: WorldTile, max_steps: usize) -> Vec<u8> {
        if !self.probeable(from) {
            return Vec::new();
        }
        let height = self.height as usize;
        let len = self.width as usize * height;
        let mut reached = vec![0_u8; len.div_ceil(8)];
        if self.flooded_from(from) {
            for (i, &rank) in self.exact_rank.iter().enumerate() {
                if rank != u16::MAX && usize::from(rank) <= max_steps {
                    reached[i / 8] |= 1 << (i % 8);
                }
            }
            return reached;
        }
        self.flood_alternate_origins(&mut reached, from, len, max_steps, height);
        reached
    }

    fn flood_alternate_origins(
        &self,
        reached: &mut [u8],
        from: WorldTile,
        len: usize,
        max_steps: usize,
        height: usize,
    ) {
        let limit = len.min(max_steps.saturating_add(1));
        let mut queue = Vec::with_capacity(limit);
        let start = self.local_index(from).expect("probeable route origin");
        reached[start / 8] |= 1 << (start % 8);
        queue.push(start);
        let mut head = 0;
        while head < queue.len() && queue.len() < limit {
            let i = queue[head];
            head += 1;
            let (lx, lz) = ((i / height) as i32, (i % height) as i32);
            let mask = self.step.get(i).copied().unwrap_or_default();
            for (dir, (dx, dz)) in DIRS.into_iter().enumerate() {
                if mask & (1 << dir) == 0 {
                    continue;
                }
                let next = (lx + dx) as usize * height + (lz + dz) as usize;
                let word = &mut reached[next / 8];
                let bit = 1 << (next % 8);
                if *word & bit == 0 {
                    *word |= bit;
                    queue.push(next);
                    if queue.len() == limit {
                        break;
                    }
                }
            }
        }
    }

    /// Posted `walkable`: the tile is in the window on this level and its
    /// flags carry no `SQ_BLOCKED` bit (frozen `Reachability.walkable`).
    pub fn walkable(&self, tile: WorldTile) -> bool {
        self.available && Self::bit_at(&self.walkable, self.window(), tile)
    }

    /// Posted `probeable`: the tile lies in the flooded window on this
    /// level, so its collision flags were read (frozen
    /// `Reachability.probeable`, `collisionFlags !== null`).
    pub fn probeable(&self, tile: WorldTile) -> bool {
        self.available && tile.level == self.level && self.local_index(tile).is_some()
    }

    /// Whether the posted flood started at `tile`: the flood gives its
    /// origin, and only its origin, dequeue rank 0.
    pub(super) fn flooded_from(&self, tile: WorldTile) -> bool {
        self.available
            && tile.level == self.level
            && self.local_index(tile).and_then(|i| self.exact_rank.get(i)) == Some(&0)
    }

    fn local_index(&self, tile: WorldTile) -> Option<usize> {
        let lx = tile.x - self.base_x;
        let lz = tile.z - self.base_z;
        (lx >= 0 && lz >= 0 && lx < self.width && lz < self.height)
            .then(|| (lx as usize) * (self.height as usize) + (lz as usize))
    }
}
