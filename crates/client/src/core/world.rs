//! The **sim half** of the scene world (Task 3 split of
//! `dash3d/world.rs`): per-tile typecodes, `Square` placement, collision
//! adjacency, ground heights and the pick-arm state. `Client.world` is this
//! struct; `tryMove`/`doAction`/`interact_with_loc` and the scene build
//! (`ClientBuild.add_loc`/`finish_build`) only ever touch this half, so a
//! headless bot runs the full sim with no renderer and no decoded models.
//!
//! The render half (`render::world::RenderWorld`) owns the 3D pass
//! machinery (`render_all`/`fill`, the visibility backing, occluders,
//! minimap ground pass) and reads `Client.world` for the per-tile data.
//! The per-tile structs (`Wall`/`Decor`/`Sprite`/`GroundObject`/
//! `GroundDecor`) keep only typecodes, placement and the small decode
//! ints (heights, LOC_ANIM state); the **models themselves are resolved
//! lazily by the render side** (Task 3b), so a client that never draws
//! never decodes a model. Per-frame render stamps (`Square.draw_front`,
//! `Sprite.cycle`, ...) still ride on the sim tiles like they did in the
//! Task 3 split.
//!
//! `share_light` moved to the render half with the models. `finish_build`
//! sets `share_light_pending`; the renderer runs the pass on its first
//! frame after a build (a headless client leaves it pending forever).

use crate::config::CornerHeights;
use crate::core::build::{DecorGeometry, Placement, SceneryFootprint};
use crate::dash3d::{
    Decor, GroundDecor, GroundObject, GroundObjectSpec, GroundStamp, LocLayer, ObjStack, Occlude,
    OccludeBounds, Sprite, SpriteSpec, Square, TileSpan, Wall,
};

pub const OCCLUDER_LEVELS: usize = 4;
pub const MAX_OCCLUDERS: usize = 500;
pub const MAX_DYNAMIC_SPRITES: usize = 5000;
pub const MAX_ACTIVE_OCCLUDERS: usize = 500;

/// All-zero corner heights: a dynamic sprite decodes no loc model, so its
/// decode heights stay zero.
const ZERO_HEIGHTS: CornerHeights = CornerHeights {
    sw: 0,
    se: 0,
    ne: 0,
    nw: 0,
};

/// `levelHeightmaps[level][x][z]` ground heights, sized
/// `[maxLevel][maxTileX + 1][maxTileZ + 1]` (one extra row/column of corners).
pub type LevelHeightmaps = Vec<Vec<Vec<i32>>>;

/// Flat 3D tile grid `[level][x][z]` backed by a single contiguous allocation.
pub(crate) struct FlatSquares {
    levels: usize,
    width: usize,
    depth: usize,
    data: Box<[Option<Box<Square>>]>,
}

impl FlatSquares {
    fn new(levels: usize, width: usize, depth: usize) -> Self {
        let len = levels * width * depth;
        let mut data = Vec::with_capacity(len);
        data.resize_with(len, || None);
        Self {
            levels,
            width,
            depth,
            data: data.into_boxed_slice(),
        }
    }

    #[inline]
    fn idx(&self, level: usize, x: usize, z: usize) -> usize {
        assert!(
            level < self.levels && x < self.width && z < self.depth,
            "FlatSquares index out of bounds: ({level}, {x}, {z}) not in ({}, {}, {})",
            self.levels,
            self.width,
            self.depth
        );
        (level * self.width + x) * self.depth + z
    }

    #[inline]
    pub(crate) fn slot(&self, level: usize, x: usize, z: usize) -> &Option<Box<Square>> {
        &self.data[self.idx(level, x, z)]
    }

    #[inline]
    pub(crate) fn slot_mut(
        &mut self,
        level: usize,
        x: usize,
        z: usize,
    ) -> &mut Option<Box<Square>> {
        let idx = self.idx(level, x, z);
        &mut self.data[idx]
    }

    fn signed_idx(&self, level: i32, x: i32, z: i32) -> Option<usize> {
        if level < 0 || x < 0 || z < 0 {
            return None;
        }
        let (l, ux, uz) = (level as usize, x as usize, z as usize);
        if l >= self.levels || ux >= self.width || uz >= self.depth {
            return None;
        }
        Some((l * self.width + ux) * self.depth + uz)
    }

    #[inline]
    pub(crate) fn get(&self, level: i32, x: i32, z: i32) -> Option<&Square> {
        self.data[self.signed_idx(level, x, z)?].as_deref()
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, level: i32, x: i32, z: i32) -> Option<&mut Square> {
        let idx = self.signed_idx(level, x, z)?;
        self.data[idx].as_deref_mut()
    }

    #[inline]
    fn clear(&mut self) {
        for slot in &mut self.data {
            *slot = None;
        }
    }

    #[inline]
    fn iter(&self) -> std::slice::Iter<'_, Option<Box<Square>>> {
        self.data.iter()
    }

    #[inline]
    fn iter_mut(&mut self) -> std::slice::IterMut<'_, Option<Box<Square>>> {
        self.data.iter_mut()
    }

    #[cfg(test)]
    fn level_slice(&self, level: usize) -> &[Option<Box<Square>>] {
        let plane = self.width * self.depth;
        &self.data[level * plane..(level + 1) * plane]
    }
}

/// The sim half of the scene world. See the module docs for what stays
/// here versus `render::world::RenderWorld`.
pub struct World {
    pub(crate) min_level: i32,
    pub(crate) max_tile_level: i32,
    pub(crate) max_tile_x: i32,
    pub(crate) max_tile_z: i32,
    /// Read by the render pass (`render_quick_ground`, the `render_all`
    /// visibility gate) and mirrored by `Client::map_build` after the
    /// load/fade pass (Java shares the one array between Client and World).
    pub(crate) groundh: LevelHeightmaps,
    /// Boxed so an empty tile is 8 bytes, not a 680-byte `Square`. Fifty
    /// skip-paint clients otherwise keep ~29 MB of unused tile structs each.
    pub(crate) squares: FlatSquares,
    /// The sprite arena: tiles hold arena indices, matching the TS sharing
    /// of one sprite object across every tile it spans. The render pass
    /// (`fill`) reads the same arena for the scene sprites.
    pub(crate) sprites: Vec<Option<Sprite>>,
    pub(crate) free_dynamic_sprites: Vec<usize>,
    last_sprite: Option<usize>,
    pub(crate) dynamic_count: i32,
    /// Temporary render entity indices. Materialized on first draw use,
    /// retained across frames, and released by `dematerialize_overlay`.
    pub(crate) dynamic_sprites: Vec<Option<usize>>,
    /// Occluder table. Written by the sim build (`ClientBuild::finish_build`
    /// `set_occlude`), consumed by the render pass (`calc_occlude`). Per-
    /// scene mutable state (the TS `World.occluders`/`numOccluders`
    /// statics). Heap-backed because a by-value `[[Option<Occlude>; 500]; 4]`
    /// overflows small test-thread stacks in debug builds.
    pub(crate) num_occluders: [i32; OCCLUDER_LEVELS],
    pub(crate) occluders: Vec<Option<Occlude>>,
    /// Pick-arm state: `doAction` (sim) arms a ground click, the render
    /// pass raycasts it and writes `ground_x`/`ground_z`, and `game_loop`
    /// (sim) consumes the answer into a `MOVE_GAMECLICK` walk. The state is
    /// genuinely shared across the boundary, so it stays on the sim half.
    pub click: bool,
    pub click_x: i32,
    pub click_y: i32,
    pub ground_x: i32,
    pub ground_z: i32,
    /// Bumped by `reset_map`; the render side clears its lazy model cache
    /// when it changes (Task 3b).
    pub(crate) build_generation: u64,
    /// Bumped when static scenery is actually added or removed, and when
    /// the map is reset. Snapshot loc rebuilds consume this so a queued
    /// LOC_DEL/add that does not bump tile `model_stamp` still dirties the
    /// API loc cache after the packet's scene gen was already consumed.
    /// Dynamic sprites never touch it.
    static_loc_generation: u64,
    /// Set by `ClientBuild::finish_build` in place of the old sim-side
    /// `share_light` call; the render side runs the share-light pass over
    /// its lazily-resolved models on the first frame after a build
    /// (`render_all` consumes it via `take_share_light_pending`). A
    /// headless client never consumes it and never decodes a model.
    pub share_light_pending: bool,
    /// `set_ground` mesh gate (rule 6 of the head design): when false, the
    /// overlay `Ground`/`QuickGround` meshes are not built — unheaded slots
    /// keep only the compact `Square.overlay_stamp` typecodes.
    /// `Client::map_build` mirrors `Client.draw` here before `finish_build`.
    /// Defaults true so direct `set_ground` callers (tests) build the mesh
    /// as before.
    pub overlay_mesh: bool,
    /// Set by `ClientBuild::finish_build` next to `share_light_pending`;
    /// the render side materializes the overlay meshes from the tile stamps
    /// on its first frame after a build (`prepare_scene` consumes it via
    /// `take_overlay_pending`). A headless client leaves it pending forever.
    pub overlay_pending: bool,
}

/// Guarded tile lookup; the free function keeps the borrow scoped to the
/// `squares` field so the fill loop can touch other `World` fields between
/// tile accesses (a `&mut self` helper would hold the whole struct).
#[inline]
pub(crate) fn tile_at(squares: &FlatSquares, level: i32, x: i32, z: i32) -> Option<&Square> {
    squares.get(level, x, z)
}

#[inline]
pub(crate) fn tile_at_mut(
    squares: &mut FlatSquares,
    level: i32,
    x: i32,
    z: i32,
) -> Option<&mut Square> {
    squares.get_mut(level, x, z)
}

/// `groundh[level][x][z]` read (guarded; TS typed-array OOB is undefined).
pub(crate) fn ground_h(world: &World, level: i32, x: i32, z: i32) -> i32 {
    if level < 0 || x < 0 || z < 0 {
        return 0;
    }
    world
        .groundh
        .get(level as usize)
        .and_then(|l| l.get(x as usize))
        .and_then(|r| r.get(z as usize))
        .copied()
        .unwrap_or(0)
}

mod placement;
mod queries;
mod sprites;
