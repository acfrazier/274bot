//! Shared types for scene residency: ground objects, derived slots, try-move
//! scratch, loc slots, and scene build data.
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::*;
use crate::core::region_cache::LocWord;

#[derive(Clone, Copy)]
pub(super) enum SceneBuildMode {
    HeadlessDiscard,
    Retain { overlay_mesh: bool },
}

/// The object stacks lying on scene tiles (`groundObj` in client-ts),
/// stored only for occupied tiles.
#[derive(Default)]
pub struct GroundObjects {
    cells: HashMap<(u8, u8, u8), LinkList<ClientObj>>,
}

fn ground_key(level: i32, x: i32, z: i32) -> Option<(u8, u8, u8)> {
    ((0..BuildArea::LEVELS).contains(&level)
        && (0..BuildArea::SIZE).contains(&x)
        && (0..BuildArea::SIZE).contains(&z))
    .then_some((level as u8, x as u8, z as u8))
}

impl GroundObjects {
    pub fn get(&self, level: i32, x: i32, z: i32) -> Option<&LinkList<ClientObj>> {
        self.cells.get(&ground_key(level, x, z)?)
    }

    pub fn get_mut(&mut self, level: i32, x: i32, z: i32) -> Option<&mut LinkList<ClientObj>> {
        self.cells.get_mut(&ground_key(level, x, z)?)
    }

    /// The stack on a tile, created empty when absent. Panics outside the
    /// build area, like the grid it replaces.
    pub fn get_or_insert(&mut self, level: i32, x: i32, z: i32) -> &mut LinkList<ClientObj> {
        let key = ground_key(level, x, z).expect("ground object tile is in the build area");
        self.cells.entry(key).or_default()
    }

    pub fn take(&mut self, level: i32, x: i32, z: i32) -> Option<LinkList<ClientObj>> {
        self.cells.remove(&ground_key(level, x, z)?)
    }

    /// Replace a tile's stack; `None` clears it.
    pub fn set(&mut self, level: i32, x: i32, z: i32, cell: Option<LinkList<ClientObj>>) {
        let Some(key) = ground_key(level, x, z) else {
            return;
        };
        match cell {
            Some(list) => {
                self.cells.insert(key, list);
            }
            None => {
                self.cells.remove(&key);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    pub fn len(&self) -> usize {
        self.cells.len()
    }

    pub fn clear(&mut self) {
        self.cells = HashMap::new();
    }

    /// Occupied tiles as `((level, x, z), stack)`, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = ((i32, i32, i32), &LinkList<ClientObj>)> {
        self.cells
            .iter()
            .map(|(&(l, x, z), list)| ((i32::from(l), i32::from(x), i32::from(z)), list))
    }

    /// Occupied `(x, z)` tiles of one level, sorted.
    pub fn tiles_on_level(&self, level: i32) -> Vec<(i32, i32)> {
        let mut tiles: Vec<(i32, i32)> = self
            .cells
            .keys()
            .filter(|(l, _, _)| i32::from(*l) == level)
            .map(|&(_, x, z)| (i32::from(x), i32::from(z)))
            .collect();
        tiles.sort_unstable();
        tiles
    }
}

/// One value a host derives from a client (for example the loc rows every
/// snapshot of one bot publishes) and shares between all readers of that
/// client, so several views of one client hold one copy. The client never
/// reads it; it drops with the client.
#[derive(Default)]
pub struct DerivedSlot(Mutex<Option<Arc<dyn std::any::Any + Send + Sync>>>);

impl DerivedSlot {
    /// The stored value, when it has type `T`.
    pub fn get<T: std::any::Any + Send + Sync>(&self) -> Option<Arc<T>> {
        let value = self.0.lock().unwrap_or_else(|p| p.into_inner()).clone()?;
        value.downcast().ok()
    }

    /// Replace the stored value.
    pub fn set<T: std::any::Any + Send + Sync>(&self, value: Arc<T>) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = Some(value);
    }
}

/// Synchronous `tryMove` BFS scratch (`dirMap`, `distMap`, `routeX`,
/// `routeZ`), lent from a small process-wide pool so idle bots own none.
const TRY_MOVE_DIR_MASK: i32 = 0xFF;
const TRY_MOVE_STAMP_STEP: i32 = 1 << 8;
const TRY_MOVE_STAMP_MASK: i32 = !TRY_MOVE_DIR_MASK;

/// Scratch buffers for `tryMove` BFS. The upper 24 bits of each `dir_map`
/// cell carry the active search's `stamp_hi` while the low 8 bits carry
/// the direction (`1/2/4/8/99`), so a new search advances `stamp_hi` in
/// O(1) without clearing `dir_map` or keeping a separate visited array.
pub(in crate::client::client) struct TryMoveScratch {
    pub(in crate::client::client) dir_map: Vec<i32>,
    pub(in crate::client::client) dist_map: Vec<i32>,
    pub(in crate::client::client) route_x: Vec<i32>,
    pub(in crate::client::client) route_z: Vec<i32>,
    stamp_hi: i32,
}

/// Scratch buffers kept for reuse; more concurrent callers allocate and
/// free their own.
const TRY_MOVE_POOL: usize = 8;
static TRY_MOVE_SCRATCH: Mutex<Vec<TryMoveScratch>> = Mutex::new(Vec::new());

pub(in crate::client::client) struct TryMoveLease(Option<TryMoveScratch>);

impl TryMoveScratch {
    pub(in crate::client::client) fn acquire() -> TryMoveLease {
        let pooled = TRY_MOVE_SCRATCH
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop();
        TryMoveLease(Some(pooled.unwrap_or_else(|| TryMoveScratch {
            dir_map: vec![0; BUILD_AREA_TILES],
            dist_map: vec![0; BUILD_AREA_TILES],
            route_x: vec![0; ROUTE_BUFFER],
            route_z: vec![0; ROUTE_BUFFER],
            stamp_hi: 0,
        })))
    }

    /// Starts a new BFS generation. Tiles whose upper 24 `dir_map` bits
    /// equal `stamp_hi` were visited this search; every other tile reads as
    /// unvisited (`dir == 0`, `dist == 99_999_999`).
    pub(in crate::client::client) fn begin_search(&mut self) {
        self.stamp_hi = self.stamp_hi.wrapping_add(TRY_MOVE_STAMP_STEP);
        if self.stamp_hi == 0 {
            self.dir_map.fill(0);
            self.stamp_hi = TRY_MOVE_STAMP_STEP;
        }
    }

    #[inline]
    pub(in crate::client::client) fn is_visited(&self, index: usize) -> bool {
        (self.dir_map[index] & TRY_MOVE_STAMP_MASK) == self.stamp_hi
    }

    #[inline]
    pub(in crate::client::client) fn set_dir(&mut self, index: usize, dir: i32) {
        self.dir_map[index] = self.stamp_hi | (dir & TRY_MOVE_DIR_MASK);
    }

    #[inline]
    pub(in crate::client::client) fn dir_at(&self, index: usize) -> i32 {
        self.dir_map[index] & TRY_MOVE_DIR_MASK
    }
}

impl std::ops::Deref for TryMoveLease {
    type Target = TryMoveScratch;
    fn deref(&self) -> &TryMoveScratch {
        self.0.as_ref().expect("lease holds scratch until drop")
    }
}

impl std::ops::DerefMut for TryMoveLease {
    fn deref_mut(&mut self) -> &mut TryMoveScratch {
        self.0.as_mut().expect("lease holds scratch until drop")
    }
}

impl Drop for TryMoveLease {
    fn drop(&mut self) {
        let Some(scratch) = self.0.take() else {
            return;
        };
        let mut pool = TRY_MOVE_SCRATCH.lock().unwrap_or_else(|p| p.into_inner());
        if pool.len() < TRY_MOVE_POOL {
            pool.push(scratch);
        }
    }
}

/// The tile and layer a loc change addresses: the `level`/`layer`/`x`/`z`
/// arguments of client-ts `locChangeCreate` and `locChangeUnchecked`.
#[derive(Clone, Copy)]
pub(in crate::client::client) struct LocSlot {
    pub(in crate::client::client) level: i32,
    pub(in crate::client::client) layer: i32,
    pub(in crate::client::client) x: i32,
    pub(in crate::client::client) z: i32,
}

impl LocSlot {
    /// The slot a queued loc change addresses.
    pub(in crate::client::client) fn of(loc: &LocChange) -> Self {
        Self {
            level: loc.level,
            layer: loc.layer,
            x: loc.x,
            z: loc.z,
        }
    }
}

/// The owned output of one scene build.
pub(super) struct SceneBuild {
    pub(super) world: Box<World>,
    pub(super) collision: [Arc<CollisionMap>; 4],
    pub(super) groundh: LevelHeightmaps,
    pub(super) mapl: MapFlags,
}

/// The map squares one build reads.
pub(super) struct SquareData<'a> {
    pub(super) ground: Cow<'a, [Option<Vec<u8>>]>,
    pub(super) location: Cow<'a, [Option<Vec<u8>>]>,
}

/// The `(id, shape, angle)` a placed loc word encodes.
pub(super) fn loc_parts(word: LocWord) -> (i32, i32, i32) {
    let info = i32::from(word.info);
    ((word.typecode >> 14) & 0x7fff, info & 0x1f, info >> 6)
}
