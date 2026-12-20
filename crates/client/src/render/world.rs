//! The **render half** of the scene world (Task 3 split of
//! `dash3d/world.rs`), owned by `Renderer`. It holds the 3D-pass machinery
//! the TS `World` statics describe: the visibility backing
//! (`resetVisCalc`), the fill queue and camera, the occluder selection,
//! the sprite draw buffer, the ground draw vertex scratch, the ground
//! minimap pass (`render2DGround`) and the share-light merge scratch is
//! *not* here (see below). The per-tile data — typecodes, models, the
//! sprite arena, occluders and `groundh` — lives in the
//! sim half (`core::world::World`); every render method takes that world
//! and reads the tiles through it, exactly as the brief's "the renderer
//! reads `Client.world` for types".
//!
//! `share_light`, `update_mouse_picking` and the pick state
//! (`click`/`ground_x/z`) stay on the sim half: `ClientBuild::finish_build`
//! runs `share_light` inside the renderer-free sim loop, and `doAction`/
//! `game_loop` arm and consume the ground pick across the render pass.

mod constants;
mod diagnostics;
pub(crate) mod fill;
mod ground;
mod models;
mod occlude;
mod share_light;
mod types;
mod visibility;

pub use types::{ModelContext, SceneEye};

use std::collections::VecDeque;

#[cfg(feature = "render-test-hooks")]
use crate::core::world::{MAX_ACTIVE_OCCLUDERS, OCCLUDER_LEVELS};
use crate::dash3d::SceneModel;
use crate::render::budget::{BudgetCharge, ByteBudget};

#[cfg(feature = "render-test-hooks")]
use constants::MAX_SPRITE_BUFFER;
#[cfg(feature = "render-test-hooks")]
use types::VIS_ROW_SIZE;
use types::{TileModels, WorldStorageCharges};

/// The render-pass half of the scene world: per-frame camera/fill state,
/// the visibility backing and the occlusion/picking scratch. Owned by
/// `Renderer`; every method takes the sim `World` for the per-tile data.
pub struct RenderWorld {
    pub(crate) camera_sin_x: i32,
    pub(crate) camera_cos_x: i32,
    pub(crate) camera_sin_y: i32,
    pub(crate) camera_cos_y: i32,
    pub(crate) fill_left: i32,
    /// TS `World.fillQueue` (`LinkList<Square>`): `(level, x, z, stamp)`.
    /// `LinkList.push` unlinks a Square already in the list and appends it
    /// at the tail; `fill_stamp` plus this deque stamp drop older copies.
    pub(crate) fill_queue: VecDeque<(i32, i32, i32, i32)>,
    pub(crate) fill_gen: i32,
    pub(crate) max_level: i32,
    /// Frames rendered: increments once per `render_all` (the TS
    /// `World.cycleNo` static). The draw tests use it to prove the 3D pass
    /// ran.
    pub(crate) cycle_no: i32,
    pub(crate) min_x: i32,
    pub(crate) max_x: i32,
    pub(crate) min_z: i32,
    pub(crate) max_z: i32,
    pub(crate) gx: i32,
    pub(crate) gz: i32,
    pub(crate) cx: i32,
    pub(crate) cy: i32,
    pub(crate) cz: i32,
    /// TS `World.visBacking`, flat `[8][32][51][51]`; written by the
    /// deferred `resetVisCalc` port, read here via `vis_backing_dirty`.
    pub(crate) vis_backing: Vec<bool>,
    /// Flat row offset (into `vis_backing`) of the current pitch/yaw, or
    /// `None` for the TS `null` (every visibility test reads false).
    pub(crate) vis_backing_dirty: Option<usize>,
    /// TS `World.xClip/yClip/xClip2/yClip2/xOrig/yOrig`: the viewport
    /// `resetVisCalc`'s `testPoint` projects against.
    pub(crate) x_clip: i32,
    pub(crate) y_clip: i32,
    pub(crate) x_clip2: i32,
    pub(crate) y_clip2: i32,
    pub(crate) x_orig: i32,
    pub(crate) y_orig: i32,
    pub(crate) num_active_occluders: i32,
    /// TS `World.activeOccluders`, as indices into the sim world's
    /// `occluders` arena.
    pub(crate) active_occluders: Vec<Option<usize>>,
    /// Per-frame occlusion stamps, sized for the current world's corner
    /// grid at first scene preparation. A fresh head starts with no cache.
    pub(crate) occlusion_cycle: Vec<i32>,
    /// TS `World.spriteBuffer`, as indices into the sim world's `sprites`.
    pub(crate) sprite_buffer: Vec<Option<usize>>,
    /// TS `Ground.drawVertexX/Y` and `drawTextureVertexX/Y/Z` statics.
    pub(crate) ground_draw_vertex_x: [i32; 6],
    pub(crate) ground_draw_vertex_y: [i32; 6],
    pub(crate) ground_draw_texture_vertex_x: [i32; 6],
    pub(crate) ground_draw_texture_vertex_y: [i32; 6],
    pub(crate) ground_draw_texture_vertex_z: [i32; 6],
    /// Task 3b lazy model cache. The sim world keeps only typecodes and
    /// placement; the meshes/sprites are decoded from the config `Cache`
    /// on first draw, keyed by tile (walls/decor/ground-decor/objects) or
    /// by sprite-arena index, and re-decoded when that layer's generation
    /// (or a scene sprite's `model_stamp`) changes. Cleared whenever the
    /// sim world's `build_generation` changes, so a headless client that
    /// never draws never decodes a model.
    pub(crate) tile_models: Vec<Option<Box<TileModels>>>,
    /// The same cache for `Square.linked_square` walls (pushed-down
    /// level-0 content); never mutated after the build, so each slot
    /// resolves once.
    pub(crate) linked_models: Vec<Option<Box<TileModels>>>,
    /// One admission charge covers every boxed tile-model cache entry.
    pub(crate) tile_model_charge: Option<BudgetCharge>,
    /// Parallel to the sim `World.sprites` arena: each sprite's resolved
    /// `SceneModel`. Scene sprites decode from their typecode; dynamic
    /// sprites (players/npcs/projectiles/spot-anims) get their model
    /// attached by the entity passes in `render/draw.rs`.
    pub(crate) sprite_models: Vec<Option<SceneModel>>,
    /// Parallel to the sim arena: the `Sprite.model_stamp` each
    /// `sprite_models` entry was resolved for (`i32::MIN` = unresolved).
    pub(crate) sprite_stamps: Vec<i32>,
    /// TS `World.shareTic`/`shareMap`/`shareMap2` (World.ts 145-147):
    /// the share-light merge scratch (moved here with the pass).
    pub(crate) share_tic: i32,
    pub(crate) share_map: Vec<i32>,
    pub(crate) share_map2: Vec<i32>,
    /// The sim `World.build_generation` the caches were last cleared for.
    pub(crate) last_build_generation: u64,
    pub(crate) head_misc: Option<ByteBudget>,
    pub(crate) storage_charges: WorldStorageCharges,
}

impl Default for RenderWorld {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) use ground::capture_model_face;
pub use ground::{GpuVertex, SceneMesh};
#[cfg(test)]
pub(crate) use ground::{SceneCaptureScope, TakenCapture};

#[cfg(test)]
pub(crate) use fill::{fill_trace, FillEvent, FillKind};
#[cfg(test)]
pub(crate) use ground::{clip_near_intersection, clip_near_plane};
#[cfg(test)]
pub(crate) use types::{sprite_farther_than, ClipVertex, SpriteRank};

#[cfg(test)]
mod tests;

/// Fixed render-world capacities and element layouts used by the ignored
/// full-content census. This is diagnostic-only and does not allocate.
#[cfg(feature = "render-test-hooks")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderTestContentLayout {
    pub scene_tiles_per_axis: usize,
    pub scene_planes: usize,
    pub max_tile_cache_slots: usize,
    pub max_dynamic_sprites: usize,
    pub max_active_occluders: usize,
    pub max_sprite_buffer: usize,
    pub visibility_backing_bytes: usize,
    pub visibility_build_scratch_bytes: usize,
    pub ground_payload_bytes: usize,
    pub occlusion_cycle_entries: usize,
    pub tile_cache_slot_bytes: usize,
    pub tile_cache_payload_bytes: usize,
    pub fill_queue_entry_bytes: usize,
    pub scene_model_entry_bytes: usize,
    pub sprite_stamp_bytes: usize,
    pub dynamic_sprite_index_bytes: usize,
    pub dynamic_sprite_element_bytes: usize,
    pub dynamic_free_element_bytes: usize,
    pub world_sprite_element_bytes: usize,
    pub capture_vertex_bytes: usize,
    pub max_model_triangles_per_face: usize,
}

/// Return source-defined fixed render storage limits and exact element sizes.
#[cfg(feature = "render-test-hooks")]
pub fn render_test_content_layout() -> RenderTestContentLayout {
    let scene_tiles_per_axis = crate::dash3d::BuildArea::SIZE as usize;
    let scene_planes = OCCLUDER_LEVELS;
    RenderTestContentLayout {
        scene_tiles_per_axis,
        scene_planes,
        max_tile_cache_slots: scene_tiles_per_axis * scene_tiles_per_axis * scene_planes,
        max_dynamic_sprites: crate::core::world::MAX_DYNAMIC_SPRITES,
        max_active_occluders: MAX_ACTIVE_OCCLUDERS,
        max_sprite_buffer: MAX_SPRITE_BUFFER,
        visibility_backing_bytes: 8 * 32 * VIS_ROW_SIZE * std::mem::size_of::<bool>(),
        visibility_build_scratch_bytes: 9 * 32 * 53 * 53,
        ground_payload_bytes: std::mem::size_of::<crate::dash3d::Ground>(),
        occlusion_cycle_entries: scene_planes
            * (scene_tiles_per_axis + 1)
            * (scene_tiles_per_axis + 1),
        fill_queue_entry_bytes: std::mem::size_of::<(i32, i32, i32, i32)>(),
        tile_cache_slot_bytes: std::mem::size_of::<Option<Box<TileModels>>>(),
        tile_cache_payload_bytes: std::mem::size_of::<TileModels>(),
        scene_model_entry_bytes: std::mem::size_of::<Option<SceneModel>>(),
        sprite_stamp_bytes: std::mem::size_of::<i32>(),
        dynamic_sprite_index_bytes: std::mem::size_of::<Option<usize>>(),
        dynamic_sprite_element_bytes: std::mem::size_of::<Option<usize>>(),
        dynamic_free_element_bytes: std::mem::size_of::<usize>(),
        world_sprite_element_bytes: std::mem::size_of::<Option<crate::dash3d::Sprite>>(),
        capture_vertex_bytes: std::mem::size_of::<GpuVertex>(),
        max_model_triangles_per_face: 4 - 2,
    }
}
