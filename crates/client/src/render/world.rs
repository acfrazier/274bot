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
//! reads `Client.world` for typecodes".
//!
//! `share_light`, `update_mouse_picking` and the pick state
//! (`click`/`ground_x/z`) stay on the sim half: `ClientBuild::finish_build`
//! runs `share_light` inside the renderer-free sim loop, and `doAction`/
//! `game_loop` arm and consume the ground pick across the render pass.

use std::collections::VecDeque;

use crate::config::{Cache, CornerHeights};
use crate::core::world::{
    ground_h, tile_at, tile_at_mut, World, MAX_ACTIVE_OCCLUDERS, MAX_OCCLUDERS, OCCLUDER_LEVELS,
};
use crate::dash3d::{
    model::RenderModel, wrapping_cross, ClientLocAnim, ClientObj, EyeTrig, Ground, LocAngle,
    LocAnimStart, LocLayer, LocShape, Model, QuickGround, SceneModel, WorldRenderArgs,
};
use crate::graphics::{Pix2D, Pix3D, Pix3DDraw, TextureSpace};
use crate::render::budget::{
    reserve_deque, reserve_vec, BudgetCharge, ByteBudget, RenderBudget, RenderLimit, RenderResource,
};

struct DebugList<I>(I);

impl<I> std::fmt::Debug for DebugList<I>
where
    I: Iterator + Clone,
    I::Item: std::fmt::Debug,
{
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_list().entries(self.0.clone()).finish()
    }
}

/// Forward one fill decision to `render-diagnostics`. Wide events take a
/// named-field record from that module: `decor(DecorTrace { .. })`.
#[cfg(feature = "render-diagnostics")]
macro_rules! render_trace {
    ($event:ident($record:ident { $($field:ident $(: $value:expr)?),* $(,)? })) => {
        crate::render::diagnostics::$event(crate::render::diagnostics::$record {
            $($field $(: $value)?),*
        })
    };
    ($event:ident($($arg:expr),* $(,)?)) => {
        crate::render::diagnostics::$event($($arg),*)
    };
}

/// Without `render-diagnostics` a trace compiles to nothing: the closure is
/// never called; it only marks the traced values as read.
#[cfg(not(feature = "render-diagnostics"))]
macro_rules! render_trace {
    ($event:ident($record:ident { $($field:ident $(: $value:expr)?),* $(,)? })) => {
        let _ = || ($(render_trace!(@value $field $(: $value)?),)*);
    };
    ($event:ident($($arg:expr),* $(,)?)) => {
        let _ = || ($($arg,)*);
    };
    (@value $field:ident) => {
        $field
    };
    (@value $field:ident: $value:expr) => {
        $value
    };
}

#[cfg(not(feature = "render-diagnostics"))]
fn dump_loc_shades(
    _local_x: i32,
    _local_z: i32,
    _typecode: i32,
    _layer: &'static str,
    _model: &SceneModel,
) {
}

#[cfg(feature = "render-diagnostics")]
fn dump_loc_shades(
    local_x: i32,
    local_z: i32,
    typecode: i32,
    layer: &'static str,
    model: &SceneModel,
) {
    if let Some(m) = model.as_model() {
        crate::render::diagnostics::loc_shades(local_x, local_z, typecode, layer, m);
    }
}

#[cfg(feature = "render-diagnostics")]
fn dump_ground_shades(world: &World, level: i32, tile_x: i32, tile_z: i32) {
    use crate::render::diagnostics::{ground_shades, GroundShades};

    let Some(tile) = tile_at(&world.squares, level, tile_x, tile_z) else {
        ground_shades(tile_x, tile_z, GroundShades::NONE);
        return;
    };
    if let Some(ground) = tile.ground.as_deref() {
        let stamp = tile.overlay_stamp.as_deref();
        let n = ground.faces();
        ground_shades(
            tile_x,
            tile_z,
            GroundShades {
                src: "overlay",
                shape: stamp.map(|s| s.shape).unwrap_or(ground.overlay_shape),
                rotation: stamp.map(|s| s.rotation).unwrap_or(ground.overlay_rotation),
                texture: stamp.map(|s| s.texture).unwrap_or(-1),
                overlay: stamp.map(|s| s.overlay).unwrap_or(ground.minimap_overlay),
                underlay: stamp.map(|s| s.underlay).unwrap_or(ground.minimap_underlay),
                face_colour_a: &ground.face_colour_a[..n],
                colours: [
                    stamp.map(|s| s.colour_sw).unwrap_or(0),
                    stamp.map(|s| s.colour_se).unwrap_or(0),
                    stamp.map(|s| s.colour_ne).unwrap_or(0),
                    stamp.map(|s| s.colour_nw).unwrap_or(0),
                ],
                colour2: [
                    stamp.map(|s| s.colour2_sw).unwrap_or(0),
                    stamp.map(|s| s.colour2_se).unwrap_or(0),
                    stamp.map(|s| s.colour2_ne).unwrap_or(0),
                    stamp.map(|s| s.colour2_nw).unwrap_or(0),
                ],
            },
        );
        return;
    }
    if let Some(quick) = tile.quick_ground {
        let stamp = tile.overlay_stamp.as_deref();
        let colours = [
            quick.colour_sw,
            quick.colour_se,
            quick.colour_ne,
            quick.colour_nw,
        ];
        ground_shades(
            tile_x,
            tile_z,
            GroundShades {
                src: "quick",
                shape: stamp.map(|s| s.shape).unwrap_or(0),
                rotation: stamp.map(|s| s.rotation).unwrap_or(0),
                texture: if quick.texture != -1 {
                    quick.texture
                } else {
                    stamp.map(|s| s.texture).unwrap_or(-1)
                },
                overlay: stamp.map(|s| s.overlay).unwrap_or(quick.minimap_rgb),
                underlay: stamp.map(|s| s.underlay).unwrap_or(0),
                face_colour_a: &colours,
                colours,
                colour2: stamp
                    .map(|s| [s.colour2_sw, s.colour2_se, s.colour2_ne, s.colour2_nw])
                    .unwrap_or([0; 4]),
            },
        );
        return;
    }
    if let Some(stamp) = tile.overlay_stamp.as_deref() {
        let colours = [
            stamp.colour_sw,
            stamp.colour_se,
            stamp.colour_ne,
            stamp.colour_nw,
        ];
        ground_shades(
            tile_x,
            tile_z,
            GroundShades {
                src: "stamp",
                shape: stamp.shape,
                rotation: stamp.rotation,
                texture: stamp.texture,
                overlay: stamp.overlay,
                underlay: stamp.underlay,
                face_colour_a: &colours,
                colours,
                colour2: [
                    stamp.colour2_sw,
                    stamp.colour2_se,
                    stamp.colour2_ne,
                    stamp.colour2_nw,
                ],
            },
        );
        return;
    }
    ground_shades(tile_x, tile_z, GroundShades::NONE);
}

const MAX_SPRITE_BUFFER: usize = 100;

/// `calculateNormals` derives point normals from the vertex positions, so a
/// model carrying normals keeps them.
const NORMALS_HAVE_POINTS: &str = "a model with point normals keeps its vertex positions";
/// Face render types index the face vertex arrays one-to-one.
const FACES_HAVE_VERTICES: &str = "a model with face render types keeps its face vertices";

/// The 3D viewport (`area_game`) the scene is projected into.
const SCENE_VIEW_W: i32 = 512;
const SCENE_VIEW_H: i32 = 334;

/// A buffered sprite's `World.fill` draw rank: its tile-manhattan
/// `distance` from the eye tile and its scene position (the tie-break).
#[derive(Clone, Copy)]
struct SpriteRank {
    distance: i32,
    x: i32,
    z: i32,
}

/// Java `World.fill` sprite-buffer tie-break (`32f30626` World.java:1481-1488):
/// equal tile-manhattan distance prefers the larger wrapping `dx*dx+dz*dz`
/// from the camera (`cx`, `cz`), matching Java 32-bit `int` overflow.
fn sprite_farther_than(candidate: SpriteRank, best: SpriteRank, cx: i32, cz: i32) -> bool {
    if candidate.distance > best.distance {
        return true;
    }
    if candidate.distance != best.distance {
        return false;
    }
    let dx = candidate.x.wrapping_sub(cx);
    let dz = candidate.z.wrapping_sub(cz);
    let bx = best.x.wrapping_sub(cx);
    let bz = best.z.wrapping_sub(cz);
    dx.wrapping_mul(dx).wrapping_add(dz.wrapping_mul(dz))
        > bx.wrapping_mul(bx).wrapping_add(bz.wrapping_mul(bz))
}

/// Unit-test fill trace. Entire module is `cfg(test)` so integration
/// crates and release/normal lib builds do not compile any recorder,
/// TLS, or per-draw calls.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FillKind {
    Visit,
    Wall,
    Buffered,
    Sprite,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug)]
struct FillEvent {
    visit: u32,
    tile_x: i32,
    tile_z: i32,
    kind: FillKind,
    typecode: i32,
}

#[cfg(test)]
mod fill_trace {
    use super::{FillEvent, FillKind};
    use std::cell::{Cell, RefCell};

    thread_local! {
        static ON: Cell<bool> = const { Cell::new(false) };
        static VISIT: Cell<u32> = const { Cell::new(0) };
        static EVENTS: RefCell<Vec<FillEvent>> = const { RefCell::new(Vec::new()) };
    }

    pub fn start() {
        VISIT.set(0);
        EVENTS.with(|e| e.borrow_mut().clear());
        ON.set(true);
    }

    pub fn take() -> Vec<FillEvent> {
        ON.set(false);
        EVENTS.with(|e| std::mem::take(&mut *e.borrow_mut()))
    }

    pub fn begin_tile(tile_x: i32, tile_z: i32) {
        if !ON.get() {
            return;
        }
        VISIT.set(VISIT.get().saturating_add(1));
        let visit = VISIT.get();
        EVENTS.with(|e| {
            e.borrow_mut().push(FillEvent {
                visit,
                tile_x,
                tile_z,
                kind: FillKind::Visit,
                typecode: 0,
            });
        });
    }

    pub fn record(tile_x: i32, tile_z: i32, kind: FillKind, typecode: i32) {
        if !ON.get() || typecode == 0 {
            return;
        }
        let visit = VISIT.get();
        EVENTS.with(|e| {
            e.borrow_mut().push(FillEvent {
                visit,
                tile_x,
                tile_z,
                kind,
                typecode,
            });
        });
    }
}

/// `World.visBacking[8][32][51][51]` flat row offset of the pitch/yaw pair
/// that `render_all` binds as `visBackingDirty`.
const VIS_ROW_SIZE: usize = 51 * 51;

// prettier-ignore
const PRETAB: [i32; 9] = [19, 55, 38, 155, 255, 110, 137, 205, 76];
// prettier-ignore
const MIDTAB: [i32; 9] = [160, 192, 80, 96, 0, 144, 80, 48, 160];
// prettier-ignore
const POSTTAB: [i32; 9] = [76, 8, 137, 4, 0, 1, 38, 2, 19];

// prettier-ignore
const MIDDEP_16: [i32; 9] = [0, 0, 2, 0, 0, 2, 1, 1, 0];
// prettier-ignore
const MIDDEP_32: [i32; 9] = [2, 0, 0, 2, 0, 0, 0, 4, 4];
// prettier-ignore
const MIDDEP_64: [i32; 9] = [0, 4, 4, 8, 0, 0, 8, 0, 0];
// prettier-ignore
const MIDDEP_128: [i32; 9] = [1, 1, 0, 0, 0, 8, 0, 0, 8];

// prettier-ignore
const DECORXOF: [i32; 4] = [53, -53, -53, 53];
// prettier-ignore
const DECORZOF: [i32; 4] = [-53, -53, 53, 53];
// prettier-ignore
const DECORXOF2: [i32; 4] = [-45, 45, 45, -45];
// prettier-ignore
const DECORZOF2: [i32; 4] = [45, 45, -45, -45];

// prettier-ignore
const TEXTURE_AVERAGE: [i32; 50] = [
    41, 39248, // water
    41, 4643, // planks
    41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 43086, // marble
    41, 41, 41, 41, 41, 41, 41, 8602, // mossybricks
    41, 28992, // gungywater
    41, 41, 41, 41, 41, 5056, // lava
    41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 3131, // pebblefloor
    41, 41, 41,
];

// prettier-ignore
/// `MINIMAP_SHAPE` from World.ts 39-51: the minimap overlay masks, indexed
/// by `Ground.overlay_shape` (TerrainOverlayShape).
const MINIMAP_SHAPE: [[i32; 16]; 13] = [
    [0; 16],
    [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1], // PLAIN_SHAPE
    [1, 0, 0, 0, 1, 1, 0, 0, 1, 1, 1, 0, 1, 1, 1, 1], // DIAGONAL_SHAPE
    [1, 1, 0, 0, 1, 1, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0], // LEFT_SEMI_DIAGONAL_SMALL_SHAPE
    [0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 0, 1, 0, 0, 0, 1], // RIGHT_SEMI_DIAGONAL_SMALL_SHAPE
    [0, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1], // LEFT_SEMI_DIAGONAL_BIG_SHAPE
    [1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1], // RIGHT_SEMI_DIAGONAL_BIG_SHAPE
    [1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 0], // HALF_SQUARE_SHAPE
    [0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 1, 0, 0], // CORNER_SMALL_SHAPE
    [1, 1, 1, 1, 1, 1, 1, 1, 0, 1, 1, 1, 0, 0, 1, 1], // CORNER_BIG_SHAPE
    [1, 1, 1, 1, 1, 1, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0], // FAN_SMALL_SHAPE
    [0, 0, 0, 0, 0, 0, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1], // FAN_BIG_SHAPE
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 0, 1, 1, 1, 1], // TRAPEZIUM_SHAPE
];

// prettier-ignore
/// `MINIMAP_ROTATE` from World.ts 53-61: the minimap overlay rotations,
/// indexed by `Ground.overlay_rotation`.
const MINIMAP_ROTATE: [[usize; 16]; 4] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [12, 8, 4, 0, 13, 9, 5, 1, 14, 10, 6, 2, 15, 11, 7, 3],
    [15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0],
    [3, 7, 11, 15, 2, 6, 10, 14, 1, 5, 9, 13, 0, 4, 8, 12],
];

/// Width of the 512×512 minimap buffer: the row stride `render_2d_ground`
/// plots with (`minimapBuildBuffer` passes it as the TS `step`).
const MINIMAP_BUFFER_WIDTH: i32 = 512;

#[derive(Default)]
struct WorldStorageCharges {
    visibility: Option<BudgetCharge>,
    occluders: Option<BudgetCharge>,
    occlusion: Option<BudgetCharge>,
    sprite_buffer: Option<BudgetCharge>,
    tiles: Option<BudgetCharge>,
    linked: Option<BudgetCharge>,
    sprite_models: Option<BudgetCharge>,
    sprite_stamps: Option<BudgetCharge>,
    share_map: Option<BudgetCharge>,
    share_map2: Option<BudgetCharge>,
    fill_queue: Option<BudgetCharge>,
    overlays: Option<BudgetCharge>,
    dynamic_indices: Option<BudgetCharge>,
    dynamic_free: Option<BudgetCharge>,
    sprite_arena: Option<BudgetCharge>,
}

/// One frame's scene view: the eye position, the top level drawn and the
/// camera angles (`renderAll(eyeX, eyeY, eyeZ, maxLevel, eyeYaw, eyePitch)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneEye {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub max_level: i32,
    pub yaw: i32,
    pub pitch: i32,
}

/// What lazy model decode and temp-model rendering read besides the sim
/// world: the config cache, the client `loopCycle` (the animation phase)
/// and the live varps that select multi-loc forms.
#[derive(Clone, Copy)]
pub struct ModelContext<'a> {
    pub cache: &'a Cache,
    pub loop_cycle: i32,
    pub varps: &'a [i32],
}

/// The render-pass half of the scene world: per-frame camera/fill state,
/// the visibility backing and the occlusion/picking scratch. Owned by
/// `Renderer`; every method takes the sim `World` for the per-tile data.
pub struct RenderWorld {
    camera_sin_x: i32,
    camera_cos_x: i32,
    camera_sin_y: i32,
    camera_cos_y: i32,
    fill_left: i32,
    /// TS `World.fillQueue` (`LinkList<Square>`): `(level, x, z, stamp)`.
    /// `LinkList.push` unlinks a Square already in the list and appends it
    /// at the tail; `fill_stamp` plus this deque stamp drop older copies.
    fill_queue: VecDeque<(i32, i32, i32, i32)>,
    fill_gen: i32,
    max_level: i32,
    /// Frames rendered: increments once per `render_all` (the TS
    /// `World.cycleNo` static). The draw tests use it to prove the 3D pass
    /// ran.
    cycle_no: i32,
    min_x: i32,
    max_x: i32,
    min_z: i32,
    max_z: i32,
    gx: i32,
    gz: i32,
    cx: i32,
    cy: i32,
    cz: i32,
    /// TS `World.visBacking`, flat `[8][32][51][51]`; written by the
    /// deferred `resetVisCalc` port, read here via `vis_backing_dirty`.
    vis_backing: Vec<bool>,
    /// Flat row offset (into `vis_backing`) of the current pitch/yaw, or
    /// `None` for the TS `null` (every visibility test reads false).
    vis_backing_dirty: Option<usize>,
    /// TS `World.xClip/yClip/xClip2/yClip2/xOrig/yOrig`: the viewport
    /// `resetVisCalc`'s `testPoint` projects against.
    x_clip: i32,
    y_clip: i32,
    x_clip2: i32,
    y_clip2: i32,
    x_orig: i32,
    y_orig: i32,
    num_active_occluders: i32,
    /// TS `World.activeOccluders`, as indices into the sim world's
    /// `occluders` arena.
    active_occluders: Vec<Option<usize>>,
    /// Per-frame occlusion stamps, sized for the current world's corner
    /// grid at first scene preparation. A fresh head starts with no cache.
    occlusion_cycle: Vec<i32>,
    /// TS `World.spriteBuffer`, as indices into the sim world's `sprites`.
    sprite_buffer: Vec<Option<usize>>,
    /// TS `Ground.drawVertexX/Y` and `drawTextureVertexX/Y/Z` statics.
    ground_draw_vertex_x: [i32; 6],
    ground_draw_vertex_y: [i32; 6],
    ground_draw_texture_vertex_x: [i32; 6],
    ground_draw_texture_vertex_y: [i32; 6],
    ground_draw_texture_vertex_z: [i32; 6],
    /// Task 3b lazy model cache. The sim world keeps only typecodes and
    /// placement; the meshes/sprites are decoded from the config `Cache`
    /// on first draw, keyed by tile (walls/decor/ground-decor/objects) or
    /// by sprite-arena index, and re-decoded when that layer's generation
    /// (or a scene sprite's `model_stamp`) changes. Cleared whenever the
    /// sim world's `build_generation` changes, so a headless client that
    /// never draws never decodes a model.
    tile_models: Vec<Option<Box<TileModels>>>,
    /// The same cache for `Square.linked_square` walls (pushed-down
    /// level-0 content); never mutated after the build, so each slot
    /// resolves once.
    linked_models: Vec<Option<Box<TileModels>>>,
    /// One admission charge covers every boxed tile-model cache entry.
    tile_model_charge: Option<BudgetCharge>,
    /// Parallel to the sim `World.sprites` arena: each sprite's resolved
    /// `SceneModel`. Scene sprites decode from their typecode; dynamic
    /// sprites (players/npcs/projectiles/spot-anims) get their model
    /// attached by the entity passes in `render/draw.rs`.
    sprite_models: Vec<Option<SceneModel>>,
    /// Parallel to the sim arena: the `Sprite.model_stamp` each
    /// `sprite_models` entry was resolved for (`i32::MIN` = unresolved).
    sprite_stamps: Vec<i32>,
    /// TS `World.shareTic`/`shareMap`/`shareMap2` (World.ts 145-147):
    /// the share-light merge scratch (moved here with the pass).
    share_tic: i32,
    share_map: Vec<i32>,
    share_map2: Vec<i32>,
    /// The sim `World.build_generation` the caches were last cleared for.
    last_build_generation: u64,
    head_misc: Option<ByteBudget>,
    storage_charges: WorldStorageCharges,
}

/// The lazily-resolved per-tile models (Task 3b), held by `RenderWorld`
/// keyed by the sim tile grid coordinates. Loc and ground-item stamps are
/// independent: item-stack changes must retain the locs' baked shared light.
#[derive(Default)]
struct TileModels {
    wall_model_stamp: i32,
    decor_model_stamp: i32,
    gd_model_stamp: i32,
    obj_model_stamp: i32,
    wall_model1: Option<SceneModel>,
    wall_model2: Option<SceneModel>,
    /// Placement identity for `wall_model2`. A non-2 LOC_ANIM may retain
    /// the cached Java `field1538` only while the wall itself remains.
    wall_model_key: Option<(i32, i32, Option<crate::dash3d::wall::WallModel2State>)>,
    decor_model: Option<SceneModel>,
    gd_model: Option<SceneModel>,
    obj_bottom: Option<SceneModel>,
    obj_middle: Option<SceneModel>,
    obj_top: Option<SceneModel>,
}

struct DetachedTileModels {
    // Keep the box first so its allocation drops before its detached charge.
    tile: Option<Box<TileModels>>,
    charge: Option<BudgetCharge>,
}

impl DetachedTileModels {
    fn empty() -> Self {
        Self {
            tile: None,
            charge: None,
        }
    }

    fn as_mut(&mut self) -> Option<&mut TileModels> {
        self.tile.as_deref_mut()
    }
}

type PlacedLocModel = (i32, i32, i32, i32, RenderModel);
type ObjModelSlots<'a> = (
    &'a mut Option<SceneModel>,
    &'a mut Option<SceneModel>,
    &'a mut Option<SceneModel>,
);

impl RenderWorld {
    fn retained_scene_models(&self) -> impl Iterator<Item = &SceneModel> {
        self.tile_models
            .iter()
            .chain(&self.linked_models)
            .flatten()
            .flat_map(|tile| {
                [
                    &tile.wall_model1,
                    &tile.wall_model2,
                    &tile.decor_model,
                    &tile.gd_model,
                    &tile.obj_bottom,
                    &tile.obj_middle,
                    &tile.obj_top,
                ]
                .into_iter()
                .flatten()
            })
            .chain(self.sprite_models.iter().flatten())
    }

    /// Actual retained capacities, independent of budget reservations. Inline
    /// model storage belongs to its container; only nested owned geometry is
    /// added again. Shared process geometry is excluded; head-owned Arcs are
    /// counted once by exact identity without allocating census scratch.
    pub(crate) fn retained_render_bytes(&self) -> (usize, usize) {
        use crate::render::budget::vec_capacity_bytes as bytes;
        let mut models = 0;
        let mut misc = bytes(&self.vis_backing)
            + bytes(&self.active_occluders)
            + bytes(&self.occlusion_cycle)
            + bytes(&self.sprite_buffer)
            + bytes(&self.tile_models)
            + bytes(&self.linked_models)
            + bytes(&self.sprite_models)
            + bytes(&self.sprite_stamps)
            + bytes(&self.share_map)
            + bytes(&self.share_map2)
            + self.fill_queue.capacity() * std::mem::size_of::<(i32, i32, i32, i32)>();
        for (index, model) in self.retained_scene_models().enumerate() {
            models += model.retained_bytes() - std::mem::size_of::<SceneModel>();
            if let SceneModel::Shared(shared) = model {
                if !crate::render::store::model_is_shared_process_owner(shared)
                    && !self.retained_scene_models().take(index).any(|previous| {
                        matches!(previous, SceneModel::Shared(previous) if std::sync::Arc::ptr_eq(previous, shared))
                    })
                {
                    models += shared.retained_bytes() + 2 * std::mem::size_of::<usize>();
                }
            }
        }
        misc += self
            .tile_models
            .iter()
            .chain(&self.linked_models)
            .flatten()
            .count()
            * std::mem::size_of::<TileModels>();
        (models, misc)
    }

    pub fn new() -> Self {
        let head_misc = RenderBudget::current_resource(RenderResource::HeadMisc);
        let scoped = head_misc.is_some();
        RenderWorld {
            camera_sin_x: 0,
            camera_cos_x: 0,
            camera_sin_y: 0,
            camera_cos_y: 0,
            fill_left: 0,
            fill_queue: VecDeque::new(),
            fill_gen: 0,
            max_level: 0,
            cycle_no: 0,
            min_x: 0,
            max_x: 0,
            min_z: 0,
            max_z: 0,
            gx: 0,
            gz: 0,
            cx: 0,
            cy: 0,
            cz: 0,
            vis_backing: if scoped {
                Vec::new()
            } else {
                vec![false; 8 * 32 * VIS_ROW_SIZE]
            },
            vis_backing_dirty: None,
            x_clip: 0,
            y_clip: 0,
            x_clip2: 0,
            y_clip2: 0,
            x_orig: 0,
            y_orig: 0,
            num_active_occluders: 0,
            active_occluders: if scoped {
                Vec::new()
            } else {
                vec![None; MAX_ACTIVE_OCCLUDERS]
            },
            occlusion_cycle: Vec::new(),
            sprite_buffer: if scoped {
                Vec::new()
            } else {
                vec![None; MAX_SPRITE_BUFFER]
            },
            ground_draw_vertex_x: [0; 6],
            ground_draw_vertex_y: [0; 6],
            ground_draw_texture_vertex_x: [0; 6],
            ground_draw_texture_vertex_y: [0; 6],
            ground_draw_texture_vertex_z: [0; 6],
            tile_models: Vec::new(),
            linked_models: Vec::new(),
            tile_model_charge: None,
            sprite_models: Vec::new(),
            sprite_stamps: Vec::new(),
            share_tic: 0,
            share_map: Vec::new(),
            share_map2: Vec::new(),
            last_build_generation: 0,
            head_misc,
            storage_charges: WorldStorageCharges::default(),
        }
    }

    fn prepare_fixed_buffers(&mut self) -> Result<(), RenderLimit> {
        self.bind_head_budget()?;
        let visibility = 8 * 32 * VIS_ROW_SIZE;
        let additional = visibility.saturating_sub(self.vis_backing.len());
        reserve_vec(
            &mut self.vis_backing,
            additional,
            &mut self.storage_charges.visibility,
            self.head_misc.as_ref(),
        )?;
        self.vis_backing.resize(visibility, false);
        let additional = MAX_ACTIVE_OCCLUDERS.saturating_sub(self.active_occluders.len());
        reserve_vec(
            &mut self.active_occluders,
            additional,
            &mut self.storage_charges.occluders,
            self.head_misc.as_ref(),
        )?;
        self.active_occluders.resize(MAX_ACTIVE_OCCLUDERS, None);
        let additional = MAX_SPRITE_BUFFER.saturating_sub(self.sprite_buffer.len());
        reserve_vec(
            &mut self.sprite_buffer,
            additional,
            &mut self.storage_charges.sprite_buffer,
            self.head_misc.as_ref(),
        )?;
        self.sprite_buffer.resize(MAX_SPRITE_BUFFER, None);
        Ok(())
    }

    pub(crate) fn materialize_overlay(&mut self, world: &mut World) -> Result<(), RenderLimit> {
        self.bind_head_budget()?;
        if let Some(budget) = self.head_misc.as_ref() {
            let bytes = world
                .overlay_heap_allocations(true)
                .checked_mul(std::mem::size_of::<crate::dash3d::Ground>())
                .ok_or_else(|| {
                    RenderLimit::new(RenderResource::HeadMisc, usize::MAX, budget.maximum())
                })?;
            match self.storage_charges.overlays.as_mut() {
                Some(charge) => charge.resize(bytes)?,
                None => self.storage_charges.overlays = Some(budget.reserve(bytes)?),
            }
        }
        world.materialize_overlay();
        world.overlay_pending = false;
        Ok(())
    }

    pub(crate) fn prepare_dynamic_storage(&mut self, world: &mut World) -> Result<(), RenderLimit> {
        self.bind_head_budget()?;
        let Some(budget) = self.head_misc.as_ref() else {
            return Ok(());
        };
        if world.dynamic_count as usize >= crate::core::world::MAX_DYNAMIC_SPRITES {
            return Err(RenderLimit::new(
                RenderResource::HeadMisc,
                (world.dynamic_count as usize + 1) * std::mem::size_of::<Option<usize>>(),
                crate::core::world::MAX_DYNAMIC_SPRITES * std::mem::size_of::<Option<usize>>(),
            ));
        }
        let additional =
            crate::core::world::MAX_DYNAMIC_SPRITES.saturating_sub(world.dynamic_sprites.len());
        reserve_vec(
            &mut world.dynamic_sprites,
            additional,
            &mut self.storage_charges.dynamic_indices,
            Some(budget),
        )?;
        world
            .dynamic_sprites
            .resize(crate::core::world::MAX_DYNAMIC_SPRITES, None);
        // Cleanup of every admitted sprite must be allocation-free, including
        // the typed-error path that removes an interrupted frame's sprites.
        reserve_vec(
            &mut world.free_dynamic_sprites,
            world.dynamic_count as usize + 1,
            &mut self.storage_charges.dynamic_free,
            Some(budget),
        )?;
        if world.free_dynamic_sprites.is_empty() {
            reserve_vec(
                &mut world.sprites,
                1,
                &mut self.storage_charges.sprite_arena,
                Some(budget),
            )?;
        }
        Ok(())
    }

    /// `render2DGround(level, x, z, dst, offset, step)` from World.ts
    /// 798-856: plot one tile's minimap colours into `dst` (the 512×512
    /// minimap buffer). A `QuickGround` tile fills a solid 4×4 block with
    /// `minimap_rgb`; a `Ground` tile plots the overlay/underlay through
    /// the `MINIMAP_SHAPE`/`MINIMAP_ROTATE` masks. `offset` is the first
    /// pixel; rows advance by the buffer width (the TS `step`, which every
    /// `minimapBuildBuffer` call passes as 512).
    pub fn render_2d_ground(
        &self,
        world: &World,
        level: i32,
        x: i32,
        z: i32,
        dst: &mut [i32],
        mut offset: i32,
    ) {
        let step = MINIMAP_BUFFER_WIDTH;
        let Some(tile) = world
            .squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()
        else {
            return;
        };

        if let Some(quick_ground) = &tile.quick_ground {
            let rgb = quick_ground.minimap_rgb;
            if rgb != 0 {
                for _ in 0..4 {
                    dst[offset as usize] = rgb;
                    dst[offset as usize + 1] = rgb;
                    dst[offset as usize + 2] = rgb;
                    dst[offset as usize + 3] = rgb;
                    offset += step;
                }
            }
            return;
        }

        if let Some(ground) = &tile.ground {
            let shape = ground.overlay_shape;
            let rotation = ground.overlay_rotation;
            let overlay = ground.minimap_overlay;
            let underlay = ground.minimap_underlay;
            let minimap_shape = MINIMAP_SHAPE[shape as usize];
            let minimap_rotation = MINIMAP_ROTATE[rotation as usize];

            let mut off = 0usize;
            if overlay != 0 {
                for _ in 0..4 {
                    dst[offset as usize] = if minimap_shape[minimap_rotation[off]] == 0 {
                        overlay
                    } else {
                        underlay
                    };
                    off += 1;
                    dst[offset as usize + 1] = if minimap_shape[minimap_rotation[off]] == 0 {
                        overlay
                    } else {
                        underlay
                    };
                    off += 1;
                    dst[offset as usize + 2] = if minimap_shape[minimap_rotation[off]] == 0 {
                        overlay
                    } else {
                        underlay
                    };
                    off += 1;
                    dst[offset as usize + 3] = if minimap_shape[minimap_rotation[off]] == 0 {
                        overlay
                    } else {
                        underlay
                    };
                    off += 1;
                    offset += step;
                }
                return;
            }

            for _ in 0..4 {
                if minimap_shape[minimap_rotation[off]] != 0 {
                    dst[offset as usize] = underlay;
                }
                off += 1;
                if minimap_shape[minimap_rotation[off]] != 0 {
                    dst[offset as usize + 1] = underlay;
                }
                off += 1;
                if minimap_shape[minimap_rotation[off]] != 0 {
                    dst[offset as usize + 2] = underlay;
                }
                off += 1;
                if minimap_shape[minimap_rotation[off]] != 0 {
                    dst[offset as usize + 3] = underlay;
                }
                off += 1;
                offset += step;
            }
        }
    }

    /// `resetVisCalc(pitchDistance, frustumStart, frustumEnd, viewportWidth,
    /// viewportHeight)` from client-ts (World.ts 858): precompute
    /// `vis_backing` for every pitch/yaw pair by projecting a ±26-tile grid
    /// into the viewport and eroding with the 3×3 pitch/yaw-neighbourhood
    /// merge pass. TS calls it once per game load (`Client.ts` loadGame);
    /// `render_all` binds the current pitch/yaw row via `vis_backing_dirty`.
    /// The `pitch_distance[pitchLevel]` argument is the camera distance for
    /// that pitch level (the TS `distance` table at Client.ts 1225).
    pub fn reset_vis_calc(
        &mut self,
        pitch_distance: &[i32],
        frustum_start: i32,
        frustum_end: i32,
        viewport_width: i32,
        viewport_height: i32,
    ) -> Result<(), RenderLimit> {
        self.prepare_fixed_buffers()?;
        self.x_clip = 0;
        self.y_clip = 0;
        self.x_clip2 = viewport_width;
        self.y_clip2 = viewport_height;
        self.x_orig = viewport_width / 2;
        self.y_orig = viewport_height / 2;

        // scratch[9][32][53][53]: the ±26-tile sample grid with a 1-tile
        // margin so the merge pass can read its 3×3 neighbourhood.
        let _scratch_charge = self
            .head_misc
            .as_ref()
            .map(|budget| budget.reserve(9 * 32 * 53 * 53))
            .transpose()?;
        let mut scratch = vec![false; 9 * 32 * 53 * 53];
        for pitch in (128..=384).step_by(32) {
            self.camera_sin_x = Pix3D::sin_table()[pitch as usize];
            self.camera_cos_x = Pix3D::cos_table()[pitch as usize];
            for yaw in (0..2048).step_by(64) {
                self.camera_sin_y = Pix3D::sin_table()[yaw as usize];
                self.camera_cos_y = Pix3D::cos_table()[yaw as usize];

                let pitch_level = ((pitch - 128) / 32) as usize;
                let yaw_level = (yaw / 64) as usize;
                let distance = pitch_distance[pitch_level];
                for dx in -26..=26 {
                    for dz in -26..=26 {
                        let x = dx * 128;
                        let z = dz * 128;
                        let mut visible = false;
                        let mut y = -frustum_start;
                        while y <= frustum_end {
                            if self.test_point(x, z, distance + y) {
                                visible = true;
                                break;
                            }
                            y += 128;
                        }
                        scratch[(pitch_level * 32 + yaw_level) * 53 * 53
                            + (dx + 26) as usize * 53
                            + (dz + 26) as usize] = visible;
                    }
                }
            }
        }

        // TS 894-929: a backing cell is visible if any sampled cell in its
        // 3×3 neighbourhood is visible from this or the adjacent pitch/yaw
        // (`(yawLevel + 1) % 31` — the modulo is 31 in the TS, kept as-is).
        for pitch_level in 0..8 {
            for yaw_level in 0..32 {
                for x in -25..25 {
                    for z in -25..25 {
                        let mut visible = false;
                        'check: for dx in -1..=1 {
                            for dz in -1..=1 {
                                let xi = (x + dx + 26) as usize;
                                let zi = (z + dz + 26) as usize;
                                for (pl, yl) in [
                                    (pitch_level, yaw_level),
                                    (pitch_level, (yaw_level + 1) % 31),
                                    (pitch_level + 1, yaw_level),
                                    (pitch_level + 1, (yaw_level + 1) % 31),
                                ] {
                                    if scratch[(pl * 32 + yl) * 53 * 53 + xi * 53 + zi] {
                                        visible = true;
                                        break 'check;
                                    }
                                }
                            }
                        }
                        let idx = (pitch_level * 32 + yaw_level) * VIS_ROW_SIZE
                            + (x + 25) as usize * 51
                            + (z + 25) as usize;
                        self.vis_backing[idx] = visible;
                    }
                }
            }
        }
        Ok(())
    }

    /// `World.testPoint` from client-ts (931): project a scene point into
    /// the `resetVisCalc` viewport and answer whether it lands inside it.
    fn test_point(&self, x: i32, z: i32, y: i32) -> bool {
        let px = (z * self.camera_sin_y + x * self.camera_cos_y) >> 16;
        let tmp = (z * self.camera_cos_y - x * self.camera_sin_y) >> 16;
        let pz = (y * self.camera_sin_x + tmp * self.camera_cos_x) >> 16;
        let py = (y * self.camera_cos_x - tmp * self.camera_sin_x) >> 16;

        if !(50..=3500).contains(&pz) {
            return false;
        }

        let viewport_x = self.x_orig + ((px << 9) / pz);
        let viewport_y = self.y_orig + ((py << 9) / pz);
        viewport_x >= self.x_clip
            && viewport_x <= self.x_clip2
            && viewport_y >= self.y_clip
            && viewport_y <= self.y_clip2
    }

    /// Frames rendered: `cycle_no` increments once per `render_all` (the TS
    /// `World.cycleNo` static). The draw tests use it to prove the 3D pass
    /// ran.
    pub fn render_count(&self) -> i32 {
        self.cycle_no
    }

    /// `removeSprites` from client-ts: delete every dynamic sprite and
    /// clear the dynamic arena (run once per frame by the render pass, the
    /// TS `gameDrawMain`).
    pub fn remove_sprites(&mut self, world: &mut World) {
        for i in 0..world.dynamic_count as usize {
            let Some(index) = world.dynamic_sprites[i].take() else {
                continue;
            };
            world.release_dynamic_sprite(index);
            if let Some(stamp) = self.sprite_stamps.get_mut(index) {
                *stamp = i32::MIN;
            }
            if let Some(slot) = self.sprite_models.get_mut(index) {
                *slot = None;
            }
        }
        world.dynamic_count = 0;
    }

    // --- Task 3b: lazy per-tile model resolution ---
    //
    // The sim world stores only typecodes, placement and the small decode
    // ints; every mesh/sprite is decoded here from the config `Cache` on
    // first draw and cached for the life of the build. `resolve_*` mirrors
    // the `ClientBuild.addLoc` model branches exactly (shape/angle decode
    // mapping, the animated-loc `ClientLocAnim` construction and the
    // packet-time heights the sim recorded). The draw tests inject models
    // with `set_wall_model`/`set_sprite_model`; those slots carry the
    // layer's current generation, so resolution skips them.

    /// Flat index into `tile_models`/`linked_models` for a tile.
    fn tile_index(&self, world: &World, level: i32, x: i32, z: i32) -> usize {
        ((level * world.max_tile_x + x) * world.max_tile_z + z) as usize
    }

    /// Read already-resolved loc models without refreshing any layer.
    #[cfg(feature = "render-diagnostics")]
    fn dump_resolved_loc_shades(&self, world: &World, level: i32, tile_x: i32, tile_z: i32) {
        let index = self.tile_index(world, level, tile_x, tile_z);
        let Some(slot) = self.tile_models.get(index).and_then(|t| t.as_ref()) else {
            return;
        };
        if let Some(tile) = tile_at(&world.squares, level, tile_x, tile_z) {
            if let Some(wall) = tile.wall.as_deref() {
                let typecode =
                    crate::render::diagnostics::wall_shade_typecode(wall.typecode, wall.typecode2);
                if let Some(model) = slot.wall_model1.as_ref() {
                    dump_loc_shades(tile_x, tile_z, typecode, "wall", model);
                }
                if let Some(model) = slot.wall_model2.as_ref() {
                    dump_loc_shades(tile_x, tile_z, typecode, "wall2", model);
                }
            }
            if let Some(decor) = tile.decor.as_deref() {
                if let Some(model) = slot.decor_model.as_ref() {
                    dump_loc_shades(tile_x, tile_z, decor.typecode, "decor", model);
                }
            }
        }
    }

    fn grow_tile_models(&mut self, index: usize) -> Result<(), RenderLimit> {
        self.bind_head_budget()?;
        let additional = index
            .saturating_add(1)
            .saturating_sub(self.tile_models.len());
        reserve_vec(
            &mut self.tile_models,
            additional,
            &mut self.storage_charges.tiles,
            self.head_misc.as_ref(),
        )?;
        self.tile_models
            .resize_with(self.tile_models.len().max(index + 1), || None);
        Ok(())
    }

    fn grow_linked_models(&mut self, index: usize) -> Result<(), RenderLimit> {
        self.bind_head_budget()?;
        let additional = index
            .saturating_add(1)
            .saturating_sub(self.linked_models.len());
        reserve_vec(
            &mut self.linked_models,
            additional,
            &mut self.storage_charges.linked,
            self.head_misc.as_ref(),
        )?;
        self.linked_models
            .resize_with(self.linked_models.len().max(index + 1), || None);
        Ok(())
    }

    fn grow_sprite_arrays(&mut self, index: usize) -> Result<(), RenderLimit> {
        self.bind_head_budget()?;
        let additional = index
            .saturating_add(1)
            .saturating_sub(self.sprite_models.len());
        reserve_vec(
            &mut self.sprite_models,
            additional,
            &mut self.storage_charges.sprite_models,
            self.head_misc.as_ref(),
        )?;
        let additional = index
            .saturating_add(1)
            .saturating_sub(self.sprite_stamps.len());
        reserve_vec(
            &mut self.sprite_stamps,
            additional,
            &mut self.storage_charges.sprite_stamps,
            self.head_misc.as_ref(),
        )?;
        self.sprite_models
            .resize_with(self.sprite_models.len().max(index + 1), || None);
        self.sprite_stamps
            .resize(self.sprite_stamps.len().max(index + 1), i32::MIN);
        Ok(())
    }

    fn slot(
        &mut self,
        world: &World,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<&mut TileModels, RenderLimit> {
        let index = self.tile_index(world, level, x, z);
        self.grow_tile_models(index)?;
        if self.tile_models[index].is_none() {
            let tile = self.new_tile_model_box()?;
            self.tile_models[index] = Some(tile);
        }
        Ok(self.tile_models[index]
            .as_deref_mut()
            .expect("initialized tile slot"))
    }

    fn new_tile_model_box(&mut self) -> Result<Box<TileModels>, RenderLimit> {
        let charge = self
            .head_misc
            .as_ref()
            .map(|budget| budget.reserve(std::mem::size_of::<TileModels>()))
            .transpose()?;
        let tile = Box::new(TileModels::default());
        if let Some(charge) = charge {
            self.merge_tile_model_charge(charge);
        }
        Ok(tile)
    }

    fn merge_tile_model_charge(&mut self, charge: BudgetCharge) {
        if let Some(existing) = self.tile_model_charge.as_mut() {
            existing.absorb(charge);
        } else {
            self.tile_model_charge = Some(charge);
        }
    }

    fn bind_head_budget(&mut self) -> Result<(), RenderLimit> {
        if self.head_misc.is_some() {
            return Ok(());
        }
        let Some(budget) = RenderBudget::current_resource(RenderResource::HeadMisc) else {
            return Ok(());
        };
        let boxes = self
            .tile_models
            .iter()
            .chain(&self.linked_models)
            .flatten()
            .count();
        if boxes != 0 {
            let bytes = boxes
                .checked_mul(std::mem::size_of::<TileModels>())
                .ok_or_else(|| {
                    RenderLimit::new(RenderResource::HeadMisc, usize::MAX, budget.maximum())
                })?;
            match self.tile_model_charge.as_mut() {
                Some(charge) => charge.resize(bytes)?,
                None => self.tile_model_charge = Some(budget.reserve(bytes)?),
            }
        }
        self.head_misc = Some(budget);
        Ok(())
    }

    fn clear_tile_models(&mut self) {
        self.tile_models.clear();
        self.linked_models.clear();
        self.tile_model_charge = None;
    }

    fn take_tile_model_box(&mut self, index: usize, linked: bool) -> DetachedTileModels {
        let present = if linked {
            self.linked_models
                .get(index)
                .is_some_and(|slot| slot.is_some())
        } else {
            self.tile_models
                .get(index)
                .is_some_and(|slot| slot.is_some())
        };
        if !present {
            return DetachedTileModels::empty();
        }
        let charge = self
            .tile_model_charge
            .as_mut()
            .map(|charge| charge.split(std::mem::size_of::<TileModels>()));
        let tile = if linked {
            self.linked_models.get_mut(index).and_then(Option::take)
        } else {
            self.tile_models.get_mut(index).and_then(Option::take)
        };
        match tile {
            Some(tile) => DetachedTileModels {
                tile: Some(tile),
                charge,
            },
            None => {
                if let Some(charge) = charge {
                    self.merge_tile_model_charge(charge);
                }
                DetachedTileModels::empty()
            }
        }
    }

    fn restore_tile_model_box(
        &mut self,
        index: usize,
        linked: bool,
        mut detached: DetachedTileModels,
    ) {
        let Some(tile) = detached.tile.take() else {
            return;
        };
        if let Some(charge) = detached.charge.take() {
            self.merge_tile_model_charge(charge);
        }
        let slot = if linked {
            &mut self.linked_models[index]
        } else {
            &mut self.tile_models[index]
        };
        debug_assert!(slot.is_none());
        *slot = Some(tile);
    }

    fn linked_slot(&mut self, index: usize) -> Result<&mut TileModels, RenderLimit> {
        self.grow_linked_models(index)?;
        if self.linked_models[index].is_none() {
            let tile = self.new_tile_model_box()?;
            self.linked_models[index] = Some(tile);
        }
        Ok(self.linked_models[index]
            .as_deref_mut()
            .expect("initialized linked tile slot"))
    }

    fn loc_at(cache: &Cache, id: i32) -> Option<&crate::config::LocType> {
        if id < 0 || id as usize >= cache.locs.len() {
            return None;
        }
        Some(&cache.locs[id as usize])
    }

    /// Mirror of the `addLoc` model branches for one wall/decor/scenery
    /// slot: the base model, or a `ClientLocAnim` when the loc is
    /// animated. `heights` are the `[sw, se, ne, nw]` corner heights. An id
    /// outside the cache decodes nothing.
    fn decode_loc_model(
        loc_id: i32,
        cache: &Cache,
        shape: i32,
        angle: i32,
        heights: [i32; 4],
        loop_cycle: i32,
    ) -> Result<Option<SceneModel>, RenderLimit> {
        let [sw, se, ne, nw] = heights;
        let corners = CornerHeights { sw, se, ne, nw };
        Ok({
            let Some(loc) = Self::loc_at(cache, loc_id) else {
                return Ok(None);
            };
            if loc.anim == -1 && !cache.loc_has_morph(loc_id as usize) {
                let model = if let Some(budget) =
                    RenderBudget::current_resource(RenderResource::HeadModels)
                {
                    loc.try_get_model_shared_for_render(cache, shape, angle, corners, -1, &budget)?
                } else {
                    loc.get_model_shared(cache, shape, angle, corners, -1)
                };
                if crate::render_debug_enabled() {
                    if let Some(m) = &model {
                        if let (Some(rt), Some(fc)) = (&m.face_render_type, &m.face_colour) {
                            let textured = DebugList(
                                rt.iter()
                                    .enumerate()
                                    .filter(|&(_, &t)| (t & 0x3 == 2) || (t & 0x3 == 3))
                                    .map(|(f, &t)| (t & 0x3, fc.get(f).copied().unwrap_or(-1))),
                            );
                            eprintln!(
                                "[render] loc {loc_id} ({}) sharelight={} model textured={:?}",
                                loc.name, loc.sharelight, textured
                            );
                        }
                    }
                }
                model.map(SceneModel::Shared)
            } else {
                Some(SceneModel::LocAnim(ClientLocAnim::new(
                    cache,
                    loc_id,
                    shape,
                    angle,
                    corners,
                    LocAnimStart {
                        seq: loc.anim,
                        random_frame: true,
                        loop_cycle,
                    },
                )))
            }
        })
    }

    /// Resolve (and cache) every model the sim tile's typecodes decode to.
    /// The tests drive this to inspect the lazily-materialised models.
    pub fn resolve_tile(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(), RenderLimit> {
        self.wall_models_mut(world, cache, loop_cycle, level, x, z)?;
        self.decor_model_mut(world, cache, loop_cycle, level, x, z)?;
        self.gd_model_mut(world, cache, loop_cycle, level, x, z)?;
        self.ensure_objs_resolved(world, level, x, z)?;
        Ok(())
    }

    fn resolve_wall_models(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(), RenderLimit> {
        let Some(wall) = tile_at(&world.squares, level, x, z).and_then(|t| t.wall.as_deref())
        else {
            let slot = self.slot(world, level, x, z)?;
            slot.wall_model1 = None;
            slot.wall_model2 = None;
            slot.wall_model_key = None;
            return Ok(());
        };
        let loc_id = (wall.typecode >> 14) & 0x7fff;
        let info = wall.typecode2 & 0xff;
        let angle = info >> 6;
        let shape = info & 0x1f;
        let (h_sw, h_se, h_ne, h_nw) = (wall.h_sw, wall.h_se, wall.h_ne, wall.h_nw);
        let corners = CornerHeights {
            sw: h_sw,
            se: h_se,
            ne: h_ne,
            nw: h_nw,
        };
        let wall_key = (wall.typecode, wall.typecode2, wall.model2_state());
        let cached_model2 = if wall.anim_seq != -1 && wall.anim_shape != LocShape::WALL_L {
            let slot = self.slot(world, level, x, z)?;
            if slot.wall_model_key == Some(wall_key) {
                slot.wall_model2.take()
            } else {
                None
            }
        } else {
            None
        };

        let (model1, model2) = if wall.anim_seq != -1 {
            // The number of models uses the packet shape, not placement shape.
            if wall.anim_shape == LocShape::WALL_L {
                let model2 = wall.wall_model2_state.and_then(|state| {
                    state.sequence.map(|sequence| {
                        SceneModel::LocAnim(ClientLocAnim::new(
                            cache,
                            loc_id,
                            2,
                            state.angle,
                            CornerHeights {
                                sw: state.h_sw,
                                se: state.h_se,
                                ne: state.h_ne,
                                nw: state.h_nw,
                            },
                            LocAnimStart {
                                seq: sequence,
                                random_frame: false,
                                loop_cycle: state.start_cycle,
                            },
                        ))
                    })
                });
                (
                    Some(SceneModel::LocAnim(ClientLocAnim::new(
                        cache,
                        loc_id,
                        2,
                        wall.anim_angle + 4,
                        corners,
                        LocAnimStart {
                            seq: wall.anim_seq,
                            random_frame: false,
                            loop_cycle,
                        },
                    ))),
                    Some(model2.unwrap_or_else(|| {
                        SceneModel::LocAnim(ClientLocAnim::new(
                            cache,
                            loc_id,
                            2,
                            (wall.anim_angle + 1) & 0x3,
                            corners,
                            LocAnimStart {
                                seq: wall.anim_seq,
                                random_frame: false,
                                loop_cycle,
                            },
                        ))
                    })),
                )
            } else {
                let model2 = match cached_model2 {
                    Some(model) => Some(model),
                    None => match wall.wall_model2_state {
                        Some(state) => match state.sequence {
                            Some(sequence) => Some(SceneModel::LocAnim(ClientLocAnim::new(
                                cache,
                                loc_id,
                                2,
                                state.angle,
                                CornerHeights {
                                    sw: state.h_sw,
                                    se: state.h_se,
                                    ne: state.h_ne,
                                    nw: state.h_nw,
                                },
                                LocAnimStart {
                                    seq: sequence,
                                    random_frame: false,
                                    loop_cycle: state.start_cycle,
                                },
                            ))),
                            None => Self::decode_loc_model(
                                loc_id,
                                cache,
                                2,
                                state.angle,
                                [state.h_sw, state.h_se, state.h_ne, state.h_nw],
                                loop_cycle,
                            )?,
                        },
                        None if shape == LocShape::WALL_L => Self::decode_loc_model(
                            loc_id,
                            cache,
                            2,
                            (angle + 1) & 0x3,
                            [h_sw, h_se, h_ne, h_nw],
                            loop_cycle,
                        )?,
                        None => None,
                    },
                };
                (
                    Some(SceneModel::LocAnim(ClientLocAnim::new(
                        cache,
                        loc_id,
                        wall.anim_shape,
                        wall.anim_angle,
                        corners,
                        LocAnimStart {
                            seq: wall.anim_seq,
                            random_frame: false,
                            loop_cycle,
                        },
                    ))),
                    model2,
                )
            }
        } else {
            let heights = [h_sw, h_se, h_ne, h_nw];
            match shape {
                LocShape::WALL_L => {
                    let offset = (angle + 1) & 0x3;
                    (
                        Self::decode_loc_model(loc_id, cache, 2, angle + 4, heights, loop_cycle)?,
                        Self::decode_loc_model(loc_id, cache, 2, offset, heights, loop_cycle)?,
                    )
                }
                LocShape::WALL_STRAIGHT
                | LocShape::WALL_DIAGONAL_CORNER
                | LocShape::WALL_SQUARE_CORNER => (
                    Self::decode_loc_model(loc_id, cache, shape, angle, heights, loop_cycle)?,
                    None,
                ),
                _ => (None, None),
            }
        };

        let slot = self.slot(world, level, x, z)?;
        slot.wall_model1 = model1;
        slot.wall_model2 = model2;
        slot.wall_model_key = Some(wall_key);
        Ok(())
    }

    fn resolve_decor_model(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(), RenderLimit> {
        let Some(decor) = tile_at(&world.squares, level, x, z).and_then(|t| t.decor.as_deref())
        else {
            self.slot(world, level, x, z)?.decor_model = None;
            return Ok(());
        };
        let loc_id = (decor.typecode >> 14) & 0x7fff;
        let model = if decor.anim_seq != -1 {
            // LOC_ANIM: shape 4, angle 0; the [sic] NE-in-SE height
            // transpose was applied when the sim recorded the heights.
            Some(SceneModel::LocAnim(ClientLocAnim::new(
                cache,
                loc_id,
                4,
                0,
                CornerHeights {
                    sw: decor.h_sw,
                    se: decor.h_se,
                    ne: decor.h_ne,
                    nw: decor.h_nw,
                },
                LocAnimStart {
                    seq: decor.anim_seq,
                    random_frame: false,
                    loop_cycle,
                },
            )))
        } else {
            Self::decode_loc_model(
                loc_id,
                cache,
                4,
                0,
                [decor.h_sw, decor.h_se, decor.h_ne, decor.h_nw],
                loop_cycle,
            )?
        };
        self.slot(world, level, x, z)?.decor_model = model;
        Ok(())
    }

    fn resolve_gd_model(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(), RenderLimit> {
        let Some(gd) = tile_at(&world.squares, level, x, z).and_then(|t| t.ground_decor.as_deref())
        else {
            self.slot(world, level, x, z)?.gd_model = None;
            return Ok(());
        };
        let loc_id = (gd.typecode >> 14) & 0x7fff;
        let info = gd.typecode2 & 0xff;
        let angle = info >> 6;
        let model = if gd.anim_seq != -1 {
            Some(SceneModel::LocAnim(ClientLocAnim::new(
                cache,
                loc_id,
                LocShape::GROUND_DECOR,
                gd.anim_angle,
                CornerHeights {
                    sw: gd.h_sw,
                    se: gd.h_se,
                    ne: gd.h_ne,
                    nw: gd.h_nw,
                },
                LocAnimStart {
                    seq: gd.anim_seq,
                    random_frame: false,
                    loop_cycle,
                },
            )))
        } else if let Some(loc) = Self::loc_at(cache, loc_id) {
            if loc.anim == -1 && !cache.loc_has_morph(loc_id as usize) {
                Self::decode_loc_model(
                    loc_id,
                    cache,
                    LocShape::GROUND_DECOR,
                    angle,
                    [gd.h_sw, gd.h_se, gd.h_ne, gd.h_nw],
                    loop_cycle,
                )?
            } else {
                // Java passes the placement angle for animated ground decor.
                Some(SceneModel::LocAnim(ClientLocAnim::new(
                    cache,
                    loc_id,
                    LocShape::GROUND_DECOR,
                    angle,
                    CornerHeights {
                        sw: gd.h_sw,
                        se: gd.h_se,
                        ne: gd.h_ne,
                        nw: gd.h_nw,
                    },
                    LocAnimStart {
                        seq: loc.anim,
                        random_frame: true,
                        loop_cycle,
                    },
                )))
            }
        } else {
            None
        };
        self.slot(world, level, x, z)?.gd_model = model;
        Ok(())
    }

    /// Materialise the ground-object stack's `ClientObj` models from the
    /// `(id, count)` descriptors `showObject` stored on the sim tile.
    fn ensure_objs_resolved(
        &mut self,
        world: &World,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(), RenderLimit> {
        let tile = tile_at(&world.squares, level, x, z);
        let stamp = tile.map_or(0, |t| t.obj_model_stamp);
        if self.slot(world, level, x, z)?.obj_model_stamp == stamp {
            return Ok(());
        }
        let go = tile.and_then(|t| t.ground_object.as_deref());
        let bottom = go
            .and_then(|go| go.bottom)
            .map(|(id, count)| SceneModel::Obj(ClientObj::new(id, count)));
        let middle = go
            .and_then(|go| go.middle)
            .map(|(id, count)| SceneModel::Obj(ClientObj::new(id, count)));
        let top = go
            .and_then(|go| go.top)
            .map(|(id, count)| SceneModel::Obj(ClientObj::new(id, count)));
        let slot = self.slot(world, level, x, z)?;
        slot.obj_bottom = bottom;
        slot.obj_middle = middle;
        slot.obj_top = top;
        slot.obj_model_stamp = stamp;
        Ok(())
    }

    fn resolve_sprite(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        index: usize,
    ) -> Result<(), RenderLimit> {
        // Only scene sprites (bit 30) decode from a loc typecode; dynamic
        // sprites (players/npcs/projectiles/spot-anims) get their models
        // attached by the entity passes in `render/draw.rs`.
        let Some(sprite) = world.sprites.get(index).and_then(|s| s.as_ref()) else {
            return Ok(());
        };
        if (sprite.typecode >> 29) & 0x3 != 2 {
            return Ok(());
        }
        let loc_id = (sprite.typecode >> 14) & 0x7fff;
        if crate::render_debug_enabled() {
            let name = Self::loc_at(cache, loc_id)
                .map(|l| l.name.as_str())
                .unwrap_or("");
            eprintln!(
                "[sprite] loc {loc_id} ({name}) tiles ({},{})..({},{})",
                sprite.min_tile_x, sprite.min_tile_z, sprite.max_tile_x, sprite.max_tile_z
            );
        }
        let info = sprite.typecode2 & 0xff;
        let mut shape = info & 0x1f;
        if shape == LocShape::CENTREPIECE_DIAGONAL {
            shape = LocShape::CENTREPIECE_STRAIGHT;
        }
        let angle = info >> 6;
        let model = if sprite.anim_seq != -1 {
            Some(SceneModel::LocAnim(ClientLocAnim::new(
                cache,
                loc_id,
                sprite.anim_shape,
                sprite.anim_angle,
                CornerHeights {
                    sw: sprite.h_sw,
                    se: sprite.h_se,
                    ne: sprite.h_ne,
                    nw: sprite.h_nw,
                },
                LocAnimStart {
                    seq: sprite.anim_seq,
                    random_frame: false,
                    loop_cycle,
                },
            )))
        } else {
            Self::decode_loc_model(
                loc_id,
                cache,
                shape,
                angle,
                [sprite.h_sw, sprite.h_se, sprite.h_ne, sprite.h_nw],
                loop_cycle,
            )?
        };
        self.grow_sprite_arrays(index)?;
        self.sprite_models[index] = model;
        if self.sprite_stamps.len() <= index {
            self.sprite_stamps.resize(index + 1, i32::MIN);
        }
        self.sprite_stamps[index] = sprite.model_stamp;
        Ok(())
    }

    fn resolve_linked_wall(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(), RenderLimit> {
        let Some(wall) = tile_at(&world.squares, level, x, z)
            .and_then(|t| t.linked_square.as_ref())
            .and_then(|ls| ls.wall.as_deref())
        else {
            return Ok(());
        };
        let loc_id = (wall.typecode >> 14) & 0x7fff;
        let info = wall.typecode2 & 0xff;
        let angle = info >> 6;
        let shape = info & 0x1f;
        let heights = [wall.h_sw, wall.h_se, wall.h_ne, wall.h_nw];
        let (model1, model2) = match shape {
            LocShape::WALL_L => {
                let offset = (angle + 1) & 0x3;
                (
                    Self::decode_loc_model(loc_id, cache, 2, angle + 4, heights, loop_cycle)?,
                    Self::decode_loc_model(loc_id, cache, 2, offset, heights, loop_cycle)?,
                )
            }
            LocShape::WALL_STRAIGHT
            | LocShape::WALL_DIAGONAL_CORNER
            | LocShape::WALL_SQUARE_CORNER => (
                Self::decode_loc_model(loc_id, cache, shape, angle, heights, loop_cycle)?,
                None,
            ),
            _ => (None, None),
        };
        let index = self.tile_index(world, level, x, z);
        self.grow_linked_models(index)?;
        let slot = self.linked_slot(index)?;
        slot.wall_model_stamp = 0;
        slot.wall_model1 = model1;
        slot.wall_model2 = model2;
        Ok(())
    }

    /// The resolved wall models of a tile (resolving from the sim typecodes
    /// on first draw, re-resolving when the wall layer's stamp changes).
    /// Each loc layer refreshes alone, retaining its neighbours' light.
    fn wall_models_mut(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(&mut Option<SceneModel>, &mut Option<SceneModel>), RenderLimit> {
        let stamp = world.loc_model_stamp(level, x, z, LocLayer::WALL);
        if self.slot(world, level, x, z)?.wall_model_stamp != stamp {
            self.resolve_wall_models(world, cache, loop_cycle, level, x, z)?;
            self.slot(world, level, x, z)?.wall_model_stamp = stamp;
        }
        let slot = self.slot(world, level, x, z)?;
        Ok((&mut slot.wall_model1, &mut slot.wall_model2))
    }

    fn decor_model_mut(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<&mut Option<SceneModel>, RenderLimit> {
        let stamp = world.loc_model_stamp(level, x, z, LocLayer::WALL_DECOR);
        if self.slot(world, level, x, z)?.decor_model_stamp != stamp {
            self.resolve_decor_model(world, cache, loop_cycle, level, x, z)?;
            self.slot(world, level, x, z)?.decor_model_stamp = stamp;
        }
        Ok(&mut self.slot(world, level, x, z)?.decor_model)
    }

    fn gd_model_mut(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<&mut Option<SceneModel>, RenderLimit> {
        let stamp = world.loc_model_stamp(level, x, z, LocLayer::GROUND_DECOR);
        if self.slot(world, level, x, z)?.gd_model_stamp != stamp {
            self.resolve_gd_model(world, cache, loop_cycle, level, x, z)?;
            self.slot(world, level, x, z)?.gd_model_stamp = stamp;
        }
        Ok(&mut self.slot(world, level, x, z)?.gd_model)
    }

    /// The live loc model at scene tile (`tile_x`, `tile_z`) whose loc id
    /// is `loc_id` — the nav-debug hull target. Resolves the
    /// wall/decor/ground-decor slot *or* the tile's grounded scene loc
    /// (the entity-2 sprites `add_scenery` places, typical type-10
    /// scenery) exactly like the draw pass (Task 3b cache) and returns the
    /// placement scene position, the render yaw index and a copy of the
    /// current temp model. Reads the AABB only; the loc's
    /// `use_aabb_mouse_check` flag is never touched, so hull paint cannot
    /// change loc picking. `models.varps` are the live location selectors
    /// (empty for a client without varps).
    pub fn loc_model_at(
        &mut self,
        world: &World,
        models: ModelContext<'_>,
        level: i32,
        tile_x: i32,
        tile_z: i32,
        loc_id: i32,
    ) -> Result<Option<PlacedLocModel>, RenderLimit> {
        let ModelContext {
            cache,
            loop_cycle,
            varps,
        } = models;
        let Some(tile) = tile_at(&world.squares, level, tile_x, tile_z) else {
            return Ok(None);
        };
        if let Some(wall) = tile.wall.as_deref() {
            if (wall.typecode >> 14) & 0x7fff == loc_id {
                let (model1, model2) =
                    self.wall_models_mut(world, cache, loop_cycle, level, tile_x, tile_z)?;
                for model in [model1, model2].into_iter().flatten() {
                    if let Some(model) =
                        model.try_get_temp_model_for_render(cache, loop_cycle, varps)?
                    {
                        return Ok(Some((wall.x, wall.y, wall.z, 0, model)));
                    }
                }
            }
        }
        if let Some(decor) = tile.decor.as_deref() {
            if (decor.typecode >> 14) & 0x7fff == loc_id {
                if let Some(model) = self
                    .decor_model_mut(world, cache, loop_cycle, level, tile_x, tile_z)?
                    .as_mut()
                {
                    if let Some(model) =
                        model.try_get_temp_model_for_render(cache, loop_cycle, varps)?
                    {
                        return Ok(Some((decor.x, decor.y, decor.z, decor.angle, model)));
                    }
                }
            }
        }
        if let Some(gd) = tile.ground_decor.as_deref() {
            if (gd.typecode >> 14) & 0x7fff == loc_id {
                if let Some(model) = self
                    .gd_model_mut(world, cache, loop_cycle, level, tile_x, tile_z)?
                    .as_mut()
                {
                    if let Some(model) =
                        model.try_get_temp_model_for_render(cache, loop_cycle, varps)?
                    {
                        return Ok(Some((gd.x, gd.y, gd.z, 0, model)));
                    }
                }
            }
        }
        // Grounded tile locs: the tile's scene sprites (entity 2) carry
        // the loc id, resolved exactly like the draw pass.
        for i in 0..tile.sprite_count as usize {
            let Some(index) = tile.sprite(i) else {
                continue;
            };
            let Some(sprite) = world.sprites.get(index).and_then(|s| s.as_ref()) else {
                continue;
            };
            if (sprite.typecode >> 29) & 0x3 != 2 || (sprite.typecode >> 14) & 0x7fff != loc_id {
                continue;
            }
            let (sx, sy, sz, yaw) = (sprite.x, sprite.y, sprite.z, sprite.yaw);
            if let Some(model) = self
                .sprite_model_mut(world, cache, loop_cycle, index)?
                .as_mut()
            {
                if let Some(model) =
                    model.try_get_temp_model_for_render(cache, loop_cycle, varps)?
                {
                    return Ok(Some((sx, sy, sz, yaw, model)));
                }
            }
        }
        Ok(None)
    }

    fn obj_models_mut(
        &mut self,
        world: &World,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<ObjModelSlots<'_>, RenderLimit> {
        Ok({
            self.ensure_objs_resolved(world, level, x, z)?;
            let slot = self.slot(world, level, x, z)?;
            (
                &mut slot.obj_bottom,
                &mut slot.obj_middle,
                &mut slot.obj_top,
            )
        })
    }

    /// The linked square's wall models (resolved once — a linked square is
    /// never mutated after `push_down`).
    fn linked_wall_models_mut(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(&mut Option<SceneModel>, &mut Option<SceneModel>), RenderLimit> {
        Ok({
            let index = self.tile_index(world, level, x, z);
            self.grow_linked_models(index)?;
            let stale = self.linked_models[index]
                .as_ref()
                .is_none_or(|s| s.wall_model_stamp == i32::MIN);
            if stale {
                self.resolve_linked_wall(world, cache, loop_cycle, level, x, z)?;
            }
            let slot = self.linked_slot(index)?;
            (&mut slot.wall_model1, &mut slot.wall_model2)
        })
    }

    /// The resolved model of a sprite-arena slot (scene sprites decode on
    /// first draw; dynamic sprites were attached with `set_sprite_model`).
    fn sprite_model_mut(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        index: usize,
    ) -> Result<&mut Option<SceneModel>, RenderLimit> {
        Ok({
            self.grow_sprite_arrays(index)?;
            let stamp = world
                .sprites
                .get(index)
                .and_then(|s| s.as_ref())
                .map(|s| s.model_stamp)
                .unwrap_or(i32::MIN);
            if self.sprite_stamps[index] != stamp {
                self.resolve_sprite(world, cache, loop_cycle, index)?;
            }
            &mut self.sprite_models[index]
        })
    }

    /// The ground-object stack offset. The sim used to read it from the
    /// tile's sprite models at `setObj` time; now it is computed at draw
    /// time from the same lazily-resolved sprite models (`obj_raise` is
    /// non-zero only for locs with `raiseobject == 1`). The value is
    /// frozen per draw rather than per `setObj`; the common table-sprite
    /// case is identical.
    fn ground_object_height(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<i32, RenderLimit> {
        let mut stack_offset = 0;
        let Some(tile) = tile_at(&world.squares, level, x, z) else {
            return Ok(0);
        };
        for i in 0..tile.sprite_count as usize {
            let Some(index) = tile.sprite(i) else {
                continue;
            };
            if let Some(model) = self
                .sprite_model_mut(world, cache, loop_cycle, index)?
                .as_ref()
                .and_then(|s| s.as_model())
            {
                if model.obj_raise > stack_offset {
                    stack_offset = model.obj_raise;
                }
            }
        }
        Ok(stack_offset)
    }

    /// Attach a sprite model to the render-side arena (the entity passes
    /// and tests use this; scene sprites decode on first draw instead).
    pub fn set_sprite_model(
        &mut self,
        world: &World,
        index: usize,
        model: Option<SceneModel>,
    ) -> Result<(), RenderLimit> {
        self.grow_sprite_arrays(index)?;
        let stamp = world
            .sprites
            .get(index)
            .and_then(|s| s.as_ref())
            .map(|s| s.model_stamp)
            .unwrap_or(i32::MIN);
        self.sprite_stamps[index] = stamp;
        self.sprite_models[index] = model;
        Ok(())
    }

    /// Inject a wall's models on the render side (tests place synthetic
    /// models this way; production resolves from the sim typecodes).
    pub fn set_wall_model(
        &mut self,
        world: &World,
        level: i32,
        x: i32,
        z: i32,
        model1: Option<SceneModel>,
        model2: Option<SceneModel>,
    ) -> Result<(), RenderLimit> {
        let wall_model_key = tile_at(&world.squares, level, x, z)
            .and_then(|tile| tile.wall.as_deref())
            .map(|wall| (wall.typecode, wall.typecode2, wall.model2_state()));
        let slot = self.slot(world, level, x, z)?;
        slot.wall_model_stamp = world.loc_model_stamp(level, x, z, LocLayer::WALL);
        slot.wall_model1 = model1;
        slot.wall_model2 = model2;
        slot.wall_model_key = wall_model_key;
        Ok(())
    }

    /// Inject a decor's model on the render side (tests only).
    pub fn set_decor_model(
        &mut self,
        world: &World,
        level: i32,
        x: i32,
        z: i32,
        model: SceneModel,
    ) -> Result<(), RenderLimit> {
        let slot = self.slot(world, level, x, z)?;
        slot.decor_model_stamp = world.loc_model_stamp(level, x, z, LocLayer::WALL_DECOR);
        slot.decor_model = Some(model);
        Ok(())
    }

    /// Inject a ground-decor's model on the render side (tests only).
    pub fn set_gd_model(
        &mut self,
        world: &World,
        level: i32,
        x: i32,
        z: i32,
        model: Option<SceneModel>,
    ) -> Result<(), RenderLimit> {
        let slot = self.slot(world, level, x, z)?;
        slot.gd_model_stamp = world.loc_model_stamp(level, x, z, LocLayer::GROUND_DECOR);
        slot.gd_model = model;
        Ok(())
    }

    /// Read accessors (the draw tests assert on the resolved models after
    /// `share_light`).
    pub fn wall_model1(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<Option<&SceneModel>, RenderLimit> {
        let (model1, _) = self.wall_models_mut(world, cache, loop_cycle, level, x, z)?;
        Ok(model1.as_ref())
    }

    pub fn wall_model2(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<Option<&SceneModel>, RenderLimit> {
        let (_, model2) = self.wall_models_mut(world, cache, loop_cycle, level, x, z)?;
        Ok(model2.as_ref())
    }

    pub fn gd_model(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<Option<&SceneModel>, RenderLimit> {
        Ok(self
            .gd_model_mut(world, cache, loop_cycle, level, x, z)?
            .as_ref())
    }

    pub fn decor_model(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<Option<&SceneModel>, RenderLimit> {
        Ok(self
            .decor_model_mut(world, cache, loop_cycle, level, x, z)?
            .as_ref())
    }

    pub fn sprite_model(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        index: usize,
    ) -> Result<Option<&SceneModel>, RenderLimit> {
        Ok({
            self.sprite_model_mut(world, cache, loop_cycle, index)?
                .as_ref()
        })
    }

    /// Materialise a sprite's current frame model exactly as the draw path
    /// does (`SceneModel::worldRender` → `ClientLocAnim::get_temp_model`).
    /// The tests read the animated-loc frames back through this to assert
    /// the share-light pass lit them (the `LocAnim` descriptor itself holds
    /// no `Model` to inspect).
    pub fn sprite_frame_model(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
        index: usize,
    ) -> Result<Option<RenderModel>, RenderLimit> {
        match self
            .sprite_model_mut(world, cache, loop_cycle, index)?
            .as_mut()
        {
            Some(model @ SceneModel::LocAnim(_)) => {
                model.try_get_temp_model_for_render(cache, loop_cycle, &[])
            }
            _ => Ok(None),
        }
    }

    /// `shareLight(ambient, contrast, lightSrcX, lightSrcY, lightSrcZ)`
    /// from World.ts 589-628, moved here with the models (Task 3b): resolve
    /// every tile's models, merge touching vertices' normals across
    /// walls/sprites/ground-decor and then run `Model.light` over every
    /// placed model. The sim's `finishBuild` flags the pass and the first
    /// `render_all` after a build runs it; the draw tests call it directly
    /// with their injected models.
    pub fn share_light(
        &mut self,
        world: &mut World,
        ambient: i32,
        contrast: i32,
        light_src_x: i32,
        light_src_y: i32,
        light_src_z: i32,
    ) -> Result<(), RenderLimit> {
        self.run_share_light(world, &Cache::default(), 0)?;
        self.apply_share_light(
            world,
            ambient,
            contrast,
            light_src_x,
            light_src_y,
            light_src_z,
        )?;
        Ok(())
    }

    /// Resolve every tile's models and sprites (and the linked-square
    /// walls/sprites) ahead of the share-light merge. `render_all` runs
    /// this once per build; the tests' injected models are already current
    /// and are left untouched. Scene sprites must be resolved here: the
    /// merge pass below runs before the lazy per-draw resolution, and the
    /// original `finishBuild` shared light over every placed sprite.
    fn run_share_light(
        &mut self,
        world: &World,
        cache: &Cache,
        loop_cycle: i32,
    ) -> Result<(), RenderLimit> {
        for level in 0..world.max_tile_level {
            for x in 0..world.max_tile_x {
                for z in 0..world.max_tile_z {
                    if let Some(t) = tile_at(&world.squares, level, x, z) {
                        self.resolve_tile(world, cache, loop_cycle, level, x, z)?;
                        for i in 0..t.sprite_count as usize {
                            if let Some(index) = t.sprite(i) {
                                self.sprite_model_mut(world, cache, loop_cycle, index)?;
                            }
                        }
                    }
                }
            }
        }
        for x in 0..world.max_tile_x {
            for z in 0..world.max_tile_z {
                if let Some(linked) =
                    tile_at(&world.squares, 0, x, z).and_then(|t| t.linked_square.as_ref())
                {
                    let index = self.tile_index(world, 0, x, z);
                    self.grow_linked_models(index)?;
                    if self.linked_models[index]
                        .as_ref()
                        .is_none_or(|s| s.wall_model_stamp == i32::MIN)
                    {
                        self.resolve_linked_wall(world, cache, loop_cycle, 0, x, z)?;
                    }
                    for i in 0..linked.sprite_count as usize {
                        if let Some(sprite_index) = linked.sprite(i) {
                            self.sprite_model_mut(world, cache, loop_cycle, sprite_index)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// The merge + light pass over the resolved tile/sprite models. Each
    /// tile is taken out of the cache for the duration of its own pass
    /// because the helpers need `&mut self` (share scratch, other tiles)
    /// and `&mut Model` simultaneously; `share_light_loc` never revisits
    /// the current tile (its own tile is inside the `allowFaceRemoval`
    /// skip or on another level), so the hole is never observed.
    fn apply_share_light(
        &mut self,
        world: &World,
        ambient: i32,
        contrast: i32,
        light_src_x: i32,
        light_src_y: i32,
        light_src_z: i32,
    ) -> Result<(), RenderLimit> {
        let light_magnitude = ((light_src_x * light_src_x
            + light_src_y * light_src_y
            + light_src_z * light_src_z) as f64)
            .sqrt() as i32;
        let attenuation = (contrast * light_magnitude) >> 8;

        for level in 0..world.max_tile_level {
            for tile_x in 0..world.max_tile_x {
                for tile_z in 0..world.max_tile_z {
                    let index = self.tile_index(world, level, tile_x, tile_z);
                    let mut tile = self.take_tile_model_box(index, false);

                    if let Some(tile) = tile.as_mut() {
                        if let Some(model1) = tile
                            .wall_model1
                            .as_mut()
                            .map(SceneModel::try_as_model_mut_for_render)
                            .transpose()?
                            .flatten()
                        {
                            if model1.point_normal.is_some() {
                                self.share_light_loc(world, level, tile_x, tile_z, (1, 1), model1)?;
                                if let Some(model2) = tile
                                    .wall_model2
                                    .as_mut()
                                    .map(SceneModel::try_as_model_mut_for_render)
                                    .transpose()?
                                    .flatten()
                                {
                                    if model2.point_normal.is_some() {
                                        self.share_light_loc(
                                            world,
                                            level,
                                            tile_x,
                                            tile_z,
                                            (1, 1),
                                            model2,
                                        )?;
                                        self.model_share_light(model1, model2, 0, 0, 0, false)?;
                                        model2.light(
                                            ambient,
                                            attenuation,
                                            light_src_x,
                                            light_src_y,
                                            light_src_z,
                                        );
                                    }
                                }
                                model1.light(
                                    ambient,
                                    attenuation,
                                    light_src_x,
                                    light_src_y,
                                    light_src_z,
                                );
                            }
                        }

                        if let Some(model) = tile
                            .gd_model
                            .as_mut()
                            .map(SceneModel::try_as_model_mut_for_render)
                            .transpose()?
                            .flatten()
                        {
                            if model.point_normal.is_some() {
                                self.share_light_gd(world, level, tile_x, tile_z, model)?;
                                model.light(
                                    ambient,
                                    attenuation,
                                    light_src_x,
                                    light_src_y,
                                    light_src_z,
                                );
                            }
                        }

                        if crate::render_debug_enabled() {
                            let (lit, hidden, unlit) = tile
                                .wall_model1
                                .as_ref()
                                .and_then(SceneModel::as_model)
                                .map(|model| {
                                    let lit = model
                                        .face_colour_a
                                        .as_ref()
                                        .map(|f| f.iter().filter(|&&c| c != 0).count())
                                        .unwrap_or(0);
                                    let hidden = model
                                        .face_render_type
                                        .as_ref()
                                        .map(|rt| rt.iter().filter(|&&t| t == -1).count())
                                        .unwrap_or(0);
                                    let unlit = model
                                        .face_colour_a
                                        .as_ref()
                                        .map(|f| f.iter().filter(|&&c| c == 0).count())
                                        .unwrap_or(0);
                                    (lit, hidden, unlit)
                                })
                                .unwrap_or((0, 0, 0));
                            eprintln!(
                                "[share-light] tile ({tile_x},{tile_z}) wall faces={} lit={lit} hidden={hidden} unlit={unlit}",
                                lit + hidden + unlit
                            );
                        }
                    }
                    self.restore_tile_model_box(index, false, tile);

                    // The tile's scene sprites (shared across the tiles a
                    // multi-tile sprite spans, so a large loc merges from
                    // each of its footprint tiles as the TS does).
                    if let Some(t) = tile_at(&world.squares, level, tile_x, tile_z) {
                        for i in 0..t.sprite_count as usize {
                            let Some(sprite_index) = t.sprite(i) else {
                                continue;
                            };
                            let mut sprite = self
                                .sprite_models
                                .get_mut(sprite_index)
                                .and_then(|s| s.take());
                            if let Some(model) = sprite
                                .as_mut()
                                .map(SceneModel::try_as_model_mut_for_render)
                                .transpose()?
                                .flatten()
                            {
                                if model.point_normal.is_some() {
                                    if let Some(s) =
                                        world.sprites.get(sprite_index).and_then(|s| s.as_ref())
                                    {
                                        let size_x = s.max_tile_x + 1 - s.min_tile_x;
                                        let size_z = s.max_tile_z + 1 - s.min_tile_z;
                                        self.share_light_loc(
                                            world,
                                            level,
                                            tile_x,
                                            tile_z,
                                            (size_x, size_z),
                                            model,
                                        )?;
                                    }
                                    model.light(
                                        ambient,
                                        attenuation,
                                        light_src_x,
                                        light_src_y,
                                        light_src_z,
                                    );
                                }
                            }
                            self.grow_sprite_arrays(sprite_index)?;
                            self.sprite_models[sprite_index] = sprite;
                        }
                    }
                }
            }
        }

        // Linked squares (pushed-down level-0 content). The original ran
        // `shareLight` before `push_down`, so the wall and sprites that
        // later become a linked square were merged and lit as ordinary
        // level-0 tiles; merge + light them here too (their `tile_models`
        // counterparts cover the pushed-down content).
        for tile_x in 0..world.max_tile_x {
            for tile_z in 0..world.max_tile_z {
                let Some(linked) = tile_at(&world.squares, 0, tile_x, tile_z)
                    .and_then(|t| t.linked_square.as_ref())
                else {
                    continue;
                };

                let index = self.tile_index(world, 0, tile_x, tile_z);
                let mut tile = self.take_tile_model_box(index, true);
                if let Some(tile) = tile.as_mut() {
                    if let Some(model1) = tile
                        .wall_model1
                        .as_mut()
                        .map(SceneModel::try_as_model_mut_for_render)
                        .transpose()?
                        .flatten()
                    {
                        if model1.point_normal.is_some() {
                            self.share_light_loc(world, 0, tile_x, tile_z, (1, 1), model1)?;
                            if let Some(model2) = tile
                                .wall_model2
                                .as_mut()
                                .map(SceneModel::try_as_model_mut_for_render)
                                .transpose()?
                                .flatten()
                            {
                                if model2.point_normal.is_some() {
                                    self.share_light_loc(world, 0, tile_x, tile_z, (1, 1), model2)?;
                                    self.model_share_light(model1, model2, 0, 0, 0, false)?;
                                    model2.light(
                                        ambient,
                                        attenuation,
                                        light_src_x,
                                        light_src_y,
                                        light_src_z,
                                    );
                                }
                            }
                            model1.light(
                                ambient,
                                attenuation,
                                light_src_x,
                                light_src_y,
                                light_src_z,
                            );
                        }
                    }
                }
                self.restore_tile_model_box(index, true, tile);

                for i in 0..linked.sprite_count as usize {
                    let Some(sprite_index) = linked.sprite(i) else {
                        continue;
                    };
                    let mut sprite = self
                        .sprite_models
                        .get_mut(sprite_index)
                        .and_then(|s| s.take());
                    if let Some(model) = sprite
                        .as_mut()
                        .map(SceneModel::try_as_model_mut_for_render)
                        .transpose()?
                        .flatten()
                    {
                        if model.point_normal.is_some() {
                            if let Some(s) =
                                world.sprites.get(sprite_index).and_then(|s| s.as_ref())
                            {
                                let size_x = s.max_tile_x + 1 - s.min_tile_x;
                                let size_z = s.max_tile_z + 1 - s.min_tile_z;
                                self.share_light_loc(
                                    world,
                                    0,
                                    tile_x,
                                    tile_z,
                                    (size_x, size_z),
                                    model,
                                )?;
                            }
                            model.light(
                                ambient,
                                attenuation,
                                light_src_x,
                                light_src_y,
                                light_src_z,
                            );
                        }
                    }
                    self.grow_sprite_arrays(sprite_index)?;
                    self.sprite_models[sprite_index] = sprite;
                }
            }
        }
        Ok(())
    }

    /// `shareLightGd(level, tileX, tileZ, model)` from World.ts 630-658:
    /// merge the ground-decor model with the four diagonal/east/south
    /// neighbours' ground-decor models. The neighbour bounds checks are
    /// replicated verbatim (including the TS `tileZ < maxTileX` quirk at
    /// 638); the world is square so they coincide.
    fn share_light_gd(
        &mut self,
        world: &World,
        level: i32,
        tile_x: i32,
        tile_z: i32,
        model: &mut Model,
    ) -> Result<(), RenderLimit> {
        if tile_x < world.max_tile_x {
            let index = self.tile_index(world, level, tile_x + 1, tile_z);
            let mut tile = self.take_tile_model_box(index, false);
            if let Some(model_b) = tile
                .as_mut()
                .and_then(|t| t.gd_model.as_mut())
                .map(SceneModel::try_as_model_mut_for_render)
                .transpose()?
                .flatten()
            {
                if model_b.point_normal.is_some() {
                    self.model_share_light(model, model_b, 128, 0, 0, true)?;
                }
            }
            self.restore_tile_model_box(index, false, tile);
        }

        if tile_z < world.max_tile_x {
            let index = self.tile_index(world, level, tile_x, tile_z + 1);
            let mut tile = self.take_tile_model_box(index, false);
            if let Some(model_b) = tile
                .as_mut()
                .and_then(|t| t.gd_model.as_mut())
                .map(SceneModel::try_as_model_mut_for_render)
                .transpose()?
                .flatten()
            {
                if model_b.point_normal.is_some() {
                    self.model_share_light(model, model_b, 0, 0, 128, true)?;
                }
            }
            self.restore_tile_model_box(index, false, tile);
        }

        if tile_x < world.max_tile_x && tile_z < world.max_tile_z {
            let index = self.tile_index(world, level, tile_x + 1, tile_z + 1);
            let mut tile = self.take_tile_model_box(index, false);
            if let Some(model_b) = tile
                .as_mut()
                .and_then(|t| t.gd_model.as_mut())
                .map(SceneModel::try_as_model_mut_for_render)
                .transpose()?
                .flatten()
            {
                if model_b.point_normal.is_some() {
                    self.model_share_light(model, model_b, 128, 0, 128, true)?;
                }
            }
            self.restore_tile_model_box(index, false, tile);
        }

        if tile_x < world.max_tile_x && tile_z > 0 {
            let index = self.tile_index(world, level, tile_x + 1, tile_z - 1);
            let mut tile = self.take_tile_model_box(index, false);
            if let Some(model_b) = tile
                .as_mut()
                .and_then(|t| t.gd_model.as_mut())
                .map(SceneModel::try_as_model_mut_for_render)
                .transpose()?
                .flatten()
            {
                if model_b.point_normal.is_some() {
                    self.model_share_light(model, model_b, 128, 0, -128, true)?;
                }
            }
            self.restore_tile_model_box(index, false, tile);
        }
        Ok(())
    }

    /// `shareLightLoc(level, tileX, tileZ, tileSizeX, tileSizeZ, model)`
    /// from World.ts 660-719 (`tile_size` is the `(tileSizeX, tileSizeZ)`
    /// footprint): merge `model`'s normals with every wall and
    /// sprite model in the 3×3(+1) neighbourhood (the current tile itself
    /// is always skipped by the `allowFaceRemoval` gate, and the second
    /// pass runs on `level + 1`). Candidate tiles and arena sprites are
    /// taken out for the duration of their own merge, mirroring the TS
    /// object aliasing with disjoint borrows.
    fn share_light_loc(
        &mut self,
        world: &World,
        level: i32,
        tile_x: i32,
        tile_z: i32,
        tile_size: (i32, i32),
        model_a: &mut Model,
    ) -> Result<(), RenderLimit> {
        let (tile_size_x, tile_size_z) = tile_size;
        let mut allow_face_removal = true;

        let mut min_tile_x = tile_x;
        let max_tile_x = tile_x + tile_size_x;
        let min_tile_z = tile_z - 1;
        let max_tile_z = tile_z + tile_size_z;

        for l in level..=level + 1 {
            if l == world.max_tile_level {
                continue;
            }

            for x in min_tile_x..=max_tile_x {
                if x < 0 || x >= world.max_tile_x {
                    continue;
                }

                for z in min_tile_z..=max_tile_z {
                    if z < 0
                        || z >= world.max_tile_z
                        || (allow_face_removal
                            && x < max_tile_x
                            && z < max_tile_z
                            && (z >= tile_z || x == tile_x))
                    {
                        continue;
                    }

                    let offset_x = (x - tile_x) * 128 + (1 - tile_size_x) * 64;
                    let offset_z = (z - tile_z) * 128 + (1 - tile_size_z) * 64;
                    let offset_y = ((ground_h(world, l, x, z)
                        + ground_h(world, l, x + 1, z)
                        + ground_h(world, l, x, z + 1)
                        + ground_h(world, l, x + 1, z + 1))
                        / 4)
                        - ((ground_h(world, level, tile_x, tile_z)
                            + ground_h(world, level, tile_x + 1, tile_z)
                            + ground_h(world, level, tile_x, tile_z + 1)
                            + ground_h(world, level, tile_x + 1, tile_z + 1))
                            / 4);

                    let candidate_index = self.tile_index(world, l, x, z);
                    let mut candidate = self.take_tile_model_box(candidate_index, false);
                    if let Some(candidate) = candidate.as_mut() {
                        if let Some(model_b) = candidate
                            .wall_model1
                            .as_mut()
                            .map(SceneModel::try_as_model_mut_for_render)
                            .transpose()?
                            .flatten()
                        {
                            if model_b.point_normal.is_some() {
                                self.model_share_light(
                                    model_a,
                                    model_b,
                                    offset_x,
                                    offset_y,
                                    offset_z,
                                    allow_face_removal,
                                )?;
                            }
                        }
                        if let Some(model_b) = candidate
                            .wall_model2
                            .as_mut()
                            .map(SceneModel::try_as_model_mut_for_render)
                            .transpose()?
                            .flatten()
                        {
                            if model_b.point_normal.is_some() {
                                self.model_share_light(
                                    model_a,
                                    model_b,
                                    offset_x,
                                    offset_y,
                                    offset_z,
                                    allow_face_removal,
                                )?;
                            }
                        }
                    }
                    self.restore_tile_model_box(candidate_index, false, candidate);

                    if let Some(t) = tile_at(&world.squares, l, x, z) {
                        for i in 0..t.sprite_count as usize {
                            let Some(sprite_index) = t.sprite(i) else {
                                continue;
                            };
                            let mut sprite = self
                                .sprite_models
                                .get_mut(sprite_index)
                                .and_then(|s| s.take());
                            if let Some(model_b) = sprite
                                .as_mut()
                                .map(SceneModel::try_as_model_mut_for_render)
                                .transpose()?
                                .flatten()
                            {
                                if model_b.point_normal.is_some() {
                                    let (min_sx, min_sz, size_x, size_z) = if let Some(s) =
                                        world.sprites.get(sprite_index).and_then(|s| s.as_ref())
                                    {
                                        (
                                            s.min_tile_x,
                                            s.min_tile_z,
                                            s.max_tile_x + 1 - s.min_tile_x,
                                            s.max_tile_z + 1 - s.min_tile_z,
                                        )
                                    } else {
                                        (0, 0, 1, 1)
                                    };
                                    let sx = (min_sx - tile_x) * 128 + (size_x - tile_size_x) * 64;
                                    let sz = (min_sz - tile_z) * 128 + (size_z - tile_size_z) * 64;
                                    self.model_share_light(
                                        model_a,
                                        model_b,
                                        sx,
                                        offset_y,
                                        sz,
                                        allow_face_removal,
                                    )?;
                                }
                            }
                            self.grow_sprite_arrays(sprite_index)?;
                            self.sprite_models[sprite_index] = sprite;
                        }
                    }
                }
            }

            min_tile_x -= 1;
            allow_face_removal = false;
        }
        Ok(())
    }

    /// `modelShareLight(modelA, modelB, offsetX, offsetY, offsetZ,
    /// allowFaceRemoval)` from World.ts 722-794: merge the normals of
    /// coincident vertices of the two models, then hide the faces whose
    /// vertices all merged (3+ merges, unless face removal is disabled).
    fn model_share_light(
        &mut self,
        model_a: &mut Model,
        model_b: &mut Model,
        offset_x: i32,
        offset_y: i32,
        offset_z: i32,
        allow_face_removal: bool,
    ) -> Result<(), RenderLimit> {
        self.share_tic += 1;

        let mut merged = 0;
        let vertex_count_b = model_b.num_points;

        {
            let count = model_a.num_points as usize;
            let additional = count.saturating_sub(self.share_map.len());
            reserve_vec(
                &mut self.share_map,
                additional,
                &mut self.storage_charges.share_map,
                self.head_misc.as_ref(),
            )?;
            self.share_map.resize(self.share_map.len().max(count), 0);
        }
        {
            let count = vertex_count_b as usize;
            let additional = count.saturating_sub(self.share_map2.len());
            reserve_vec(
                &mut self.share_map2,
                additional,
                &mut self.storage_charges.share_map2,
                self.head_misc.as_ref(),
            )?;
            self.share_map2.resize(self.share_map2.len().max(count), 0);
        }

        if let (Some(point_normal_a), Some(shared_normal_a)) = (
            model_a.point_normal.as_mut(),
            model_a.shared_point_normal.as_ref(),
        ) {
            let point_x_a = model_a.point_x.as_ref().expect(NORMALS_HAVE_POINTS);
            let point_y_a = model_a.point_y.as_ref().expect(NORMALS_HAVE_POINTS);
            let point_z_a = model_a.point_z.as_ref().expect(NORMALS_HAVE_POINTS);
            let max_y_b = model_b.max_y;
            let min_x_b = model_b.min_x;
            let max_x_b = model_b.max_x;
            let min_z_b = model_b.min_z;
            let max_z_b = model_b.max_z;

            for vertex_a in 0..model_a.num_points as usize {
                let mut normal_a = point_normal_a[vertex_a].as_mut();
                let Some(original_normal_a) = shared_normal_a[vertex_a].as_ref() else {
                    continue;
                };
                if original_normal_a.w != 0 {
                    let y = point_y_a[vertex_a] - offset_y;
                    if y > max_y_b {
                        continue;
                    }

                    let x = point_x_a[vertex_a] - offset_x;
                    if x < min_x_b || x > max_x_b {
                        continue;
                    }

                    let z = point_z_a[vertex_a] - offset_z;
                    if z < min_z_b || z > max_z_b {
                        continue;
                    }

                    if let (Some(point_normal_b), Some(shared_normal_b)) = (
                        model_b.point_normal.as_mut(),
                        model_b.shared_point_normal.as_ref(),
                    ) {
                        let point_x_b = model_b.point_x.as_ref().expect(NORMALS_HAVE_POINTS);
                        let point_y_b = model_b.point_y.as_ref().expect(NORMALS_HAVE_POINTS);
                        let point_z_b = model_b.point_z.as_ref().expect(NORMALS_HAVE_POINTS);

                        for vertex_b in 0..vertex_count_b as usize {
                            let normal_b = point_normal_b[vertex_b].as_mut();
                            let original_normal_b = shared_normal_b[vertex_b].as_ref();
                            if x != point_x_b[vertex_b]
                                || z != point_z_b[vertex_b]
                                || y != point_y_b[vertex_b]
                                || original_normal_b.is_some_and(|n| n.w == 0)
                            {
                                continue;
                            }

                            if let (Some(normal_a), Some(normal_b), Some(original_normal_b)) =
                                (normal_a.as_deref_mut(), normal_b, original_normal_b)
                            {
                                normal_a.x += original_normal_b.x;
                                normal_a.y += original_normal_b.y;
                                normal_a.z += original_normal_b.z;
                                normal_a.w += original_normal_b.w;
                                normal_b.x += original_normal_a.x;
                                normal_b.y += original_normal_a.y;
                                normal_b.z += original_normal_a.z;
                                normal_b.w += original_normal_a.w;
                                merged += 1;
                            }

                            self.share_map[vertex_a] = self.share_tic;
                            self.share_map2[vertex_b] = self.share_tic;
                        }
                    }
                }
            }
        }

        if merged < 3 || !allow_face_removal {
            return Ok(());
        }

        if let Some(face_render_type) = model_a.face_render_type.as_mut() {
            let face_vertex_a = model_a.face_vertex_a.as_ref().expect(FACES_HAVE_VERTICES);
            let face_vertex_b = model_a.face_vertex_b.as_ref().expect(FACES_HAVE_VERTICES);
            let face_vertex_c = model_a.face_vertex_c.as_ref().expect(FACES_HAVE_VERTICES);
            for i in 0..model_a.num_faces as usize {
                if self.share_map[face_vertex_a[i] as usize] == self.share_tic
                    && self.share_map[face_vertex_b[i] as usize] == self.share_tic
                    && self.share_map[face_vertex_c[i] as usize] == self.share_tic
                {
                    face_render_type[i] = -1;
                }
            }
        }

        if let Some(face_render_type) = model_b.face_render_type.as_mut() {
            let face_vertex_a = model_b.face_vertex_a.as_ref().expect(FACES_HAVE_VERTICES);
            let face_vertex_b = model_b.face_vertex_b.as_ref().expect(FACES_HAVE_VERTICES);
            let face_vertex_c = model_b.face_vertex_c.as_ref().expect(FACES_HAVE_VERTICES);
            for i in 0..model_b.num_faces as usize {
                if self.share_map2[face_vertex_a[i] as usize] == self.share_tic
                    && self.share_map2[face_vertex_b[i] as usize] == self.share_tic
                    && self.share_map2[face_vertex_c[i] as usize] == self.share_tic
                {
                    face_render_type[i] = -1;
                }
            }
        }
        Ok(())
    }

    /// The pre-fill half of `render_all`: drop the previous build's
    /// lazily-resolved models when the sim world was reset, run the
    /// `finishBuild` share-light pass (flagged by the sim) over the
    /// freshly-resolved models once — resolve every tile/wall/sprite model,
    /// then merge + light them (the TS 331 `shareLight(64, 768, -50, -10,
    /// -50)` constants) — clamp the eye, bind the camera trig/visibility
    /// backing, set the viewport bounds, run `calcOcclude`, and mark every
    /// tile in the camera's 51×51 window drawable this frame. `render_all`
    /// then runs the two fill passes over the marked tiles.
    fn prepare_scene(
        &mut self,
        world: &mut World,
        cache: &Cache,
        loop_cycle: i32,
        eye: SceneEye,
    ) -> Result<(), RenderLimit> {
        let SceneEye {
            x: mut eye_x,
            y: eye_y,
            z: mut eye_z,
            max_level,
            yaw: eye_yaw,
            pitch: eye_pitch,
        } = eye;
        self.prepare_fixed_buffers()?;
        let corners =
            (world.max_tile_level * (world.max_tile_x + 1) * (world.max_tile_z + 1)) as usize;
        {
            let additional = corners.saturating_sub(self.occlusion_cycle.len());
            reserve_vec(
                &mut self.occlusion_cycle,
                additional,
                &mut self.storage_charges.occlusion,
                self.head_misc.as_ref(),
            )?;
            if self.occlusion_cycle.len() != corners {
                self.occlusion_cycle.resize(corners, 0);
                self.occlusion_cycle.fill(0);
            }
        }
        if world.build_generation != self.last_build_generation {
            self.clear_tile_models();
            self.sprite_models.clear();
            self.sprite_stamps.clear();
            self.last_build_generation = world.build_generation;
        }
        if world.share_light_pending {
            self.clear_tile_models();
            self.sprite_models.clear();
            self.sprite_stamps.clear();
            self.run_share_light(world, cache, loop_cycle)?;
            self.apply_share_light(world, 64, 768, -50, -10, -50)?;
            world.share_light_pending = false;
        }
        // Task 5 rule 6: an unheaded build recorded only the tile stamps;
        // the first paint after the build materializes the overlay meshes.
        if world.overlay_pending {
            self.materialize_overlay(world)?;
        }

        if eye_x < 0 {
            eye_x = 0;
        } else if eye_x >= world.max_tile_x * 128 {
            eye_x = world.max_tile_x * 128 - 1;
        }

        if eye_z < 0 {
            eye_z = 0;
        } else if eye_z >= world.max_tile_z * 128 {
            eye_z = world.max_tile_z * 128 - 1;
        }

        self.cycle_no += 1;
        self.camera_sin_x = Pix3D::sin_table()
            .get(eye_pitch as usize)
            .copied()
            .unwrap_or(0);
        self.camera_cos_x = Pix3D::cos_table()
            .get(eye_pitch as usize)
            .copied()
            .unwrap_or(0);
        self.camera_sin_y = Pix3D::sin_table()
            .get(eye_yaw as usize)
            .copied()
            .unwrap_or(0);
        self.camera_cos_y = Pix3D::cos_table()
            .get(eye_yaw as usize)
            .copied()
            .unwrap_or(0);

        // TS `World.visBackingDirty = World.visBacking[pitchLevel][yawLevel]`
        // with `pitchLevel` 0..7 for the clamped 128..383 camera pitch; an
        // out-of-range pair binds `null` (all visibility reads false) rather
        // than the TS undefined-index throw.
        let pitch_level = ((eye_pitch - 128) / 32) as usize;
        let yaw_level = (eye_yaw / 64) as usize;
        self.vis_backing_dirty = if pitch_level < 8 && yaw_level < 32 {
            Some((pitch_level * 32 + yaw_level) * VIS_ROW_SIZE)
        } else {
            None
        };

        self.cx = eye_x;
        self.cy = eye_y;
        self.cz = eye_z;
        self.gx = eye_x / 128;
        self.gz = eye_z / 128;
        self.max_level = max_level;

        self.min_x = self.gx - 25;
        if self.min_x < 0 {
            self.min_x = 0;
        }

        self.min_z = self.gz - 25;
        if self.min_z < 0 {
            self.min_z = 0;
        }

        self.max_x = self.gx + 25;
        if self.max_x > world.max_tile_x {
            self.max_x = world.max_tile_x;
        }

        self.max_z = self.gz + 25;
        if self.max_z > world.max_tile_z {
            self.max_z = world.max_tile_z;
        }

        self.calc_occlude(world);
        self.fill_left = 0;

        for level in world.min_level..world.max_tile_level {
            for x in self.min_x..self.max_x {
                for z in self.min_z..self.max_z {
                    let tile = tile_at(&world.squares, level, x, z);
                    let Some(tile) = tile else {
                        continue;
                    };

                    let visible = tile.draw_level <= max_level
                        && (vis_backing_at(self, x + 25 - self.gx, z + 25 - self.gz)
                            || ground_h(world, level, x, z) - eye_y >= 2000);
                    if let Some(tile) = tile_at_mut(&mut world.squares, level, x, z) {
                        if visible {
                            tile.draw_front = true;
                            tile.draw_back = true;
                            tile.draw_sprites = tile.sprite_count > 0;
                        } else {
                            tile.draw_front = false;
                            tile.draw_back = false;
                            tile.corner_sides = 0;
                        }
                    }
                    if visible {
                        self.fill_left += 1;
                    }
                }
            }
        }
        Ok(())
    }

    /// `renderAll(eyeX, eyeY, eyeZ, maxLevel, eyeYaw, eyePitch)` from
    /// client-ts. The `cache` and `loop_cycle` parameters are required, not
    /// optional: the TS `sprite.model?.worldRender(...)` chain calls
    /// `ModelSource.worldRender` -> `getTempModel()`, which rebuilds
    /// player/npc/loc-anim models from the config `Cache` and
    /// `Client.loopCycle` during the pass. `pix.hclip` is set per face as
    /// TS does (the Task 2 raster contract).
    pub fn render_all(
        &mut self,
        world: &mut World,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        cache: &Cache,
        loop_cycle: i32,
        eye: SceneEye,
    ) -> Result<(), RenderLimit> {
        self.render_all_with_varps(
            world,
            pix,
            surface,
            ModelContext {
                cache,
                loop_cycle,
                varps: &[],
            },
            eye,
        )
    }

    /// The live-client pass borrows varps; immutable cache tables remain
    /// shared between heads, and no per-frame selector snapshot is copied.
    pub fn render_all_with_varps(
        &mut self,
        world: &mut World,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        models: ModelContext<'_>,
        eye: SceneEye,
    ) -> Result<(), RenderLimit> {
        // The pre-fill state (task 7): the build/share-light check, camera
        // fields, viewport bounds and the per-tile draw-front marking. The
        // wgpu backend runs this alone and rasterizes the marked tiles
        // itself; the CPU path runs it here ahead of the fill passes.
        self.prepare_scene(world, models.cache, models.loop_cycle, eye)?;

        // Two fill passes, nearest-to-farthest ring order (`true` then
        // `false` for `checkAdjacent`), aborting when every tile is drawn.
        for level in world.min_level..world.max_tile_level {
            for dx in -25..=0 {
                let right_tile_x = self.gx + dx;
                let left_tile_x = self.gx - dx;

                if right_tile_x < self.min_x && left_tile_x >= self.max_x {
                    continue;
                }

                for dz in -25..=0 {
                    let forward_tile_z = self.gz + dz;
                    let backward_tile_z = self.gz - dz;

                    if right_tile_x >= self.min_x {
                        if forward_tile_z >= self.min_z {
                            let tile = tile_at(&world.squares, level, right_tile_x, forward_tile_z);
                            if tile.is_some_and(|t| t.draw_front) {
                                self.fill(
                                    world,
                                    pix,
                                    surface,
                                    models,
                                    (level, right_tile_x, forward_tile_z),
                                    true,
                                )?;
                            }
                        }

                        if backward_tile_z < self.max_z {
                            let tile =
                                tile_at(&world.squares, level, right_tile_x, backward_tile_z);
                            if tile.is_some_and(|t| t.draw_front) {
                                self.fill(
                                    world,
                                    pix,
                                    surface,
                                    models,
                                    (level, right_tile_x, backward_tile_z),
                                    true,
                                )?;
                            }
                        }
                    }

                    if left_tile_x < self.max_x {
                        if forward_tile_z >= self.min_z {
                            let tile = tile_at(&world.squares, level, left_tile_x, forward_tile_z);
                            if tile.is_some_and(|t| t.draw_front) {
                                self.fill(
                                    world,
                                    pix,
                                    surface,
                                    models,
                                    (level, left_tile_x, forward_tile_z),
                                    true,
                                )?;
                            }
                        }

                        if backward_tile_z < self.max_z {
                            let tile = tile_at(&world.squares, level, left_tile_x, backward_tile_z);
                            if tile.is_some_and(|t| t.draw_front) {
                                self.fill(
                                    world,
                                    pix,
                                    surface,
                                    models,
                                    (level, left_tile_x, backward_tile_z),
                                    true,
                                )?;
                            }
                        }
                    }

                    if self.fill_left == 0 {
                        world.click = false;
                        return Ok(());
                    }
                }
            }
        }

        for level in world.min_level..world.max_tile_level {
            for dx in -25..=0 {
                let right_tile_x = self.gx + dx;
                let left_tile_x = self.gx - dx;

                if right_tile_x < self.min_x && left_tile_x >= self.max_x {
                    continue;
                }

                for dz in -25..=0 {
                    let forward_tile_z = self.gz + dz;
                    let backward_tile_z = self.gz - dz;

                    if right_tile_x >= self.min_x {
                        if forward_tile_z >= self.min_z {
                            let tile = tile_at(&world.squares, level, right_tile_x, forward_tile_z);
                            if tile.is_some_and(|t| t.draw_front) {
                                self.fill(
                                    world,
                                    pix,
                                    surface,
                                    models,
                                    (level, right_tile_x, forward_tile_z),
                                    false,
                                )?;
                            }
                        }

                        if backward_tile_z < self.max_z {
                            let tile =
                                tile_at(&world.squares, level, right_tile_x, backward_tile_z);
                            if tile.is_some_and(|t| t.draw_front) {
                                self.fill(
                                    world,
                                    pix,
                                    surface,
                                    models,
                                    (level, right_tile_x, backward_tile_z),
                                    false,
                                )?;
                            }
                        }
                    }

                    if left_tile_x < self.max_x {
                        if forward_tile_z >= self.min_z {
                            let tile = tile_at(&world.squares, level, left_tile_x, forward_tile_z);
                            if tile.is_some_and(|t| t.draw_front) {
                                self.fill(
                                    world,
                                    pix,
                                    surface,
                                    models,
                                    (level, left_tile_x, forward_tile_z),
                                    false,
                                )?;
                            }
                        }

                        if backward_tile_z < self.max_z {
                            let tile = tile_at(&world.squares, level, left_tile_x, backward_tile_z);
                            if tile.is_some_and(|t| t.draw_front) {
                                self.fill(
                                    world,
                                    pix,
                                    surface,
                                    models,
                                    (level, left_tile_x, backward_tile_z),
                                    false,
                                )?;
                            }
                        }
                    }

                    if self.fill_left == 0 {
                        world.click = false;
                        return Ok(());
                    }
                }
            }
        }

        // A successful pick this frame has already written `ground_x`.
        // Drop `click` so the next frame cannot re-raycast the same
        // screen coords as the camera follows the player (dest-flag hop).
        // Incomplete fills that never picked keep `click` so the next
        // frame retries, matching Java when `fillLeft` never hits 0.
        if world.ground_x != -1 {
            world.click = false;
        }
        Ok(())
    }

    /// The wgpu scene pass: `render_all`'s painter traversal (visibility,
    /// occluders, tile order, wall/decor/sprite passes, `render2`'s
    /// depth/priority face order, picking and the ground click) with every
    /// triangle appended to `mesh` in draw order instead of rasterized.
    /// The backend draws the mesh in that order without a depth test, so
    /// later faces overwrite earlier ones exactly as the CPU raster does:
    /// a wall decoration always lands on its wall, priority-layered model
    /// faces keep Java's order, and translucent faces blend in sequence.
    pub fn capture_scene(
        &mut self,
        world: &mut World,
        pix: &mut Pix3DDraw,
        cache: &Cache,
        loop_cycle: i32,
        eye: SceneEye,
        mesh: &mut SceneMesh,
    ) -> Result<(), RenderLimit> {
        self.capture_scene_with_varps(
            world,
            pix,
            ModelContext {
                cache,
                loop_cycle,
                varps: &[],
            },
            eye,
            mesh,
        )
    }

    /// The GPU capture uses the same current location forms as CPU paint.
    pub fn capture_scene_with_varps(
        &mut self,
        world: &mut World,
        pix: &mut Pix3DDraw,
        models: ModelContext<'_>,
        eye: SceneEye,
        mesh: &mut SceneMesh,
    ) -> Result<(), RenderLimit> {
        let cleanup = CaptureWorldScope {
            render: self,
            world,
        };
        mesh.prepare_budget()?;
        mesh.clear();
        let mut capture = SceneCaptureScope::new(pix, mesh);
        // The scene viewport bounds `world_render` culls against. Nothing
        // is written through it while the capture is bound.
        let mut surface = Pix2D::with_pixels(&mut [], SCENE_VIEW_W, SCENE_VIEW_H);
        cleanup.render.render_all_with_varps(
            cleanup.world,
            capture.pix(),
            &mut surface,
            models,
            eye,
        )
    }

    /// The captured camera (the `prepare_scene` fixed-point trig + eye) the
    /// ground passes project with.
    fn scene_cam(&self) -> SceneCam {
        SceneCam {
            eye_x: self.cx,
            eye_y: self.cy,
            eye_z: self.cz,
            sin_pitch: self.camera_sin_x,
            cos_pitch: self.camera_cos_x,
            sin_yaw: self.camera_sin_y,
            cos_yaw: self.camera_cos_y,
        }
    }

    /// `calcOcclude()` from client-ts: pick the occluders whose tiles are
    /// visible this frame and pre-compute their frustum-edge deltas. The TS
    /// `World.activeOccluders` holds object references; here they are arena
    /// indices into the sim world's `occluders`.
    fn calc_occlude(&mut self, world: &mut World) {
        let level = self.max_level;
        if level < 0 || level as usize >= OCCLUDER_LEVELS {
            return;
        }
        let count = world.num_occluders[level as usize];
        self.num_active_occluders = 0;

        'occluder: for i in 0..count as usize {
            let index = level as usize * MAX_OCCLUDERS + i;
            let Some(occluder) = world.occluders.get(index).and_then(|o| o.as_ref()) else {
                continue;
            };
            let (r#type, min_tile_x, max_tile_x, min_tile_z, max_tile_z) = (
                occluder.r#type,
                occluder.min_tile_x,
                occluder.max_tile_x,
                occluder.min_tile_z,
                occluder.max_tile_z,
            );
            let (min_x, max_x, min_z, max_z, min_y, max_y) = (
                occluder.min_x,
                occluder.max_x,
                occluder.min_z,
                occluder.max_z,
                occluder.min_y,
                occluder.max_y,
            );

            let mut mode = 0i32;
            let mut min_delta_x = 0i32;
            let mut max_delta_x = 0i32;
            let mut min_delta_z = 0i32;
            let mut max_delta_z = 0i32;
            let mut min_delta_y = 0i32;
            let mut max_delta_y = 0i32;
            let mut active = false;

            if r#type == 1 {
                let delta_max_y = min_tile_x + 25 - self.gx;
                if (0..=50).contains(&delta_max_y) {
                    let mut delta_min_tile_z = min_tile_z + 25 - self.gz;
                    if delta_min_tile_z < 0 {
                        delta_min_tile_z = 0;
                    }

                    let mut delta_max_tile_z = max_tile_z + 25 - self.gz;
                    if delta_max_tile_z > 50 {
                        delta_max_tile_z = 50;
                    }

                    let mut ok = false;
                    while delta_min_tile_z <= delta_max_tile_z {
                        if vis_backing_at(self, delta_max_y, delta_min_tile_z) {
                            ok = true;
                            break;
                        }
                        delta_min_tile_z += 1;
                    }

                    if ok {
                        let mut delta_max_tile_x = self.cx - min_x;
                        if delta_max_tile_x > 32 {
                            mode = 1;
                        } else {
                            if delta_max_tile_x >= -32 {
                                continue 'occluder;
                            }

                            mode = 2;
                            delta_max_tile_x = -delta_max_tile_x;
                        }

                        min_delta_z =
                            ((min_z - self.cz).wrapping_shl(8)).wrapping_div(delta_max_tile_x);
                        max_delta_z =
                            ((max_z - self.cz).wrapping_shl(8)).wrapping_div(delta_max_tile_x);
                        min_delta_y =
                            ((min_y - self.cy).wrapping_shl(8)).wrapping_div(delta_max_tile_x);
                        max_delta_y =
                            ((max_y - self.cy).wrapping_shl(8)).wrapping_div(delta_max_tile_x);
                        active = true;
                    }
                }
            } else if r#type == 2 {
                let delta_max_y = min_tile_z + 25 - self.gz;

                if (0..=50).contains(&delta_max_y) {
                    let mut delta_min_tile_z = min_tile_x + 25 - self.gx;
                    if delta_min_tile_z < 0 {
                        delta_min_tile_z = 0;
                    }

                    let mut delta_max_tile_z = max_tile_x + 25 - self.gx;
                    if delta_max_tile_z > 50 {
                        delta_max_tile_z = 50;
                    }

                    let mut ok = false;
                    while delta_min_tile_z <= delta_max_tile_z {
                        if vis_backing_at(self, delta_min_tile_z, delta_max_y) {
                            ok = true;
                            break;
                        }
                        delta_min_tile_z += 1;
                    }

                    if ok {
                        let mut delta_max_tile_x = self.cz - min_z;
                        if delta_max_tile_x > 32 {
                            mode = 3;
                        } else {
                            if delta_max_tile_x >= -32 {
                                continue 'occluder;
                            }

                            mode = 4;
                            delta_max_tile_x = -delta_max_tile_x;
                        }

                        min_delta_x =
                            ((min_x - self.cx).wrapping_shl(8)).wrapping_div(delta_max_tile_x);
                        max_delta_x =
                            ((max_x - self.cx).wrapping_shl(8)).wrapping_div(delta_max_tile_x);
                        min_delta_y =
                            ((min_y - self.cy).wrapping_shl(8)).wrapping_div(delta_max_tile_x);
                        max_delta_y =
                            ((max_y - self.cy).wrapping_shl(8)).wrapping_div(delta_max_tile_x);
                        active = true;
                    }
                }
            } else if r#type == 4 {
                let delta_max_y = min_y - self.cy;

                if delta_max_y > 128 {
                    let mut delta_min_tile_z = min_tile_z + 25 - self.gz;
                    if delta_min_tile_z < 0 {
                        delta_min_tile_z = 0;
                    }

                    let mut delta_max_tile_z = max_tile_z + 25 - self.gz;
                    if delta_max_tile_z > 50 {
                        delta_max_tile_z = 50;
                    }

                    if delta_min_tile_z <= delta_max_tile_z {
                        let mut delta_min_tile_x = min_tile_x + 25 - self.gx;
                        if delta_min_tile_x < 0 {
                            delta_min_tile_x = 0;
                        }

                        let mut delta_max_tile_x = max_tile_x + 25 - self.gx;
                        if delta_max_tile_x > 50 {
                            delta_max_tile_x = 50;
                        }

                        let mut ok = false;
                        'find_visible_tile: for x in delta_min_tile_x..=delta_max_tile_x {
                            for z in delta_min_tile_z..=delta_max_tile_z {
                                if vis_backing_at(self, x, z) {
                                    ok = true;
                                    break 'find_visible_tile;
                                }
                            }
                        }

                        if ok {
                            mode = 5;
                            min_delta_x =
                                ((min_x - self.cx).wrapping_shl(8)).wrapping_div(delta_max_y);
                            max_delta_x =
                                ((max_x - self.cx).wrapping_shl(8)).wrapping_div(delta_max_y);
                            min_delta_z =
                                ((min_z - self.cz).wrapping_shl(8)).wrapping_div(delta_max_y);
                            max_delta_z =
                                ((max_z - self.cz).wrapping_shl(8)).wrapping_div(delta_max_y);
                            active = true;
                        }
                    }
                }
            }

            if active {
                let occluder = world.occluders.get_mut(index).and_then(|o| o.as_mut());
                if let Some(occluder) = occluder {
                    occluder.mode = mode;
                    occluder.min_delta_x = min_delta_x;
                    occluder.max_delta_x = max_delta_x;
                    occluder.min_delta_z = min_delta_z;
                    occluder.max_delta_z = max_delta_z;
                    occluder.min_delta_y = min_delta_y;
                    occluder.max_delta_y = max_delta_y;
                }
                if let Some(slot) = self
                    .active_occluders
                    .get_mut(self.num_active_occluders as usize)
                {
                    *slot = Some(index);
                }
                self.num_active_occluders += 1;
            }
        }

        if crate::render_debug_enabled() {
            let tiles = DebugList(
                self.active_occluders[..self.num_active_occluders as usize]
                    .iter()
                    .flatten()
                    .filter_map(|&index| world.occluders.get(index)?.as_ref())
                    .map(|o| (o.min_tile_x, o.min_tile_z, o.max_tile_x, o.max_tile_z)),
            );
            eprintln!(
                "[occluder] active={} tiles={tiles:?}",
                self.num_active_occluders
            );
        }
    }

    /// Java/TS `LinkList.push`: if the square is already queued, unlink it
    /// and append at the tail. Stamping the square and the deque entry makes
    /// the older copy a no-op when popped.
    fn enqueue_fill(
        &mut self,
        world: &mut World,
        level: i32,
        x: i32,
        z: i32,
    ) -> Result<(), RenderLimit> {
        reserve_deque(
            &mut self.fill_queue,
            1,
            &mut self.storage_charges.fill_queue,
            self.head_misc.as_ref(),
        )?;
        self.fill_gen = self.fill_gen.wrapping_add(1);
        if self.fill_gen == 0 {
            self.fill_gen = 1;
        }
        let stamp = self.fill_gen;
        if let Some(tile) = tile_at_mut(&mut world.squares, level, x, z) {
            tile.fill_stamp = stamp;
        }
        self.fill_queue.push_back((level, x, z, stamp));
        Ok(())
    }

    /// `fill(next, checkAdjacent)` from client-ts 1389-1923. Queue entries
    /// are `(level, x, z, stamp)`; tiles are re-fetched by coordinate.
    /// Java/TS `LinkList.push` moves an already-queued Square to the tail.
    fn fill(
        &mut self,
        world: &mut World,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        models: ModelContext<'_>,
        next: (i32, i32, i32),
        mut check_adjacent: bool,
    ) -> Result<(), RenderLimit> {
        let ModelContext {
            cache,
            loop_cycle,
            varps,
        } = models;
        self.enqueue_fill(world, next.0, next.1, next.2)?;

        'fill: loop {
            // `do { tile = popFront(); if (!tile) return; } while (!tile.drawBack)`
            let (tile_x, tile_z, level) = loop {
                let Some((level, x, z, stamp)) = self.fill_queue.pop_front() else {
                    return Ok(());
                };
                let tile = tile_at(&world.squares, level, x, z);
                if !tile.is_some_and(|t| t.draw_back && t.fill_stamp == stamp) {
                    continue;
                }
                if let Some(tile) = tile_at_mut(&mut world.squares, level, x, z) {
                    tile.fill_stamp = 0;
                }
                break (x, z, level);
            };
            #[cfg(test)]
            fill_trace::begin_tile(tile_x, tile_z);

            // TS `World` statics that never change during a fill.
            let gx = self.gx;
            let gz = self.gz;
            let cx = self.cx;
            let cy = self.cy;
            let cz = self.cz;
            let cycle_no = self.cycle_no;
            let min_x = self.min_x;
            let max_x = self.max_x;
            let min_z = self.min_z;
            let max_z = self.max_z;
            let eye = EyeTrig {
                sin_pitch: self.camera_sin_x,
                cos_pitch: self.camera_cos_x,
                sin_yaw: self.camera_sin_y,
                cos_yaw: self.camera_cos_y,
            };
            let original_level = tile_at(&world.squares, level, tile_x, tile_z)
                .map(|t| t.original_level)
                .unwrap_or(level);

            let draw_front = tile_at(&world.squares, level, tile_x, tile_z)
                .map(|t| t.draw_front)
                .unwrap_or(false);
            #[cfg(feature = "render-diagnostics")]
            {
                crate::render::diagnostics::visit(
                    tile_x,
                    tile_z,
                    level,
                    tile_at(&world.squares, level, tile_x, tile_z),
                    check_adjacent,
                );
                dump_ground_shades(world, level, tile_x, tile_z);
                self.dump_resolved_loc_shades(world, level, tile_x, tile_z);
            }

            if draw_front {
                if check_adjacent {
                    if level > 0 {
                        let above = tile_at(&world.squares, level - 1, tile_x, tile_z);
                        if above.is_some_and(|t| t.draw_back) {
                            continue 'fill;
                        }
                    }

                    let sprite_spans = tile_at(&world.squares, level, tile_x, tile_z)
                        .map(|t| t.sprite_spans)
                        .unwrap_or(0);

                    if tile_x <= gx && tile_x > min_x {
                        let adjacent = tile_at(&world.squares, level, tile_x - 1, tile_z);
                        if adjacent.is_some_and(|t| {
                            t.draw_back && (t.draw_front || (sprite_spans & 0x1) == 0)
                        }) {
                            continue 'fill;
                        }
                    }

                    if tile_x >= gx && tile_x < max_x - 1 {
                        let adjacent = tile_at(&world.squares, level, tile_x + 1, tile_z);
                        if adjacent.is_some_and(|t| {
                            t.draw_back && (t.draw_front || (sprite_spans & 0x4) == 0)
                        }) {
                            continue 'fill;
                        }
                    }

                    if tile_z <= gz && tile_z > min_z {
                        let adjacent = tile_at(&world.squares, level, tile_x, tile_z - 1);
                        if adjacent.is_some_and(|t| {
                            t.draw_back && (t.draw_front || (sprite_spans & 0x8) == 0)
                        }) {
                            continue 'fill;
                        }
                    }

                    if tile_z >= gz && tile_z < max_z - 1 {
                        let adjacent = tile_at(&world.squares, level, tile_x, tile_z + 1);
                        if adjacent.is_some_and(|t| {
                            t.draw_back && (t.draw_front || (sprite_spans & 0x2) == 0)
                        }) {
                            continue 'fill;
                        }
                    }
                } else {
                    check_adjacent = true;
                }

                if let Some(tile) = tile_at_mut(&mut world.squares, level, tile_x, tile_z) {
                    tile.draw_front = false;
                }

                // Linked square (a level pushed down under this tile).
                let linked_quick = tile_at(&world.squares, level, tile_x, tile_z)
                    .and_then(|t| t.linked_square.as_ref())
                    .and_then(|ls| ls.quick_ground);
                if let Some(quick) = linked_quick {
                    if !self.ground_occluded(world, 0, tile_x, tile_z) {
                        self.render_quick_ground(world, pix, surface, quick, (0, tile_x, tile_z))?;
                    }
                } else {
                    let has_linked_ground = tile_at(&world.squares, level, tile_x, tile_z)
                        .and_then(|t| t.linked_square.as_ref())
                        .is_some_and(|ls| ls.ground.is_some());
                    if has_linked_ground && !self.ground_occluded(world, 0, tile_x, tile_z) {
                        let World {
                            squares,
                            click,
                            click_x,
                            click_y,
                            ground_x,
                            ground_z,
                            ..
                        } = &mut *world;
                        let mut pick = GroundPick {
                            click: *click,
                            click_x: *click_x,
                            click_y: *click_y,
                            ground_x,
                            ground_z,
                        };
                        if let Some(ground) = tile_at(squares, level, tile_x, tile_z)
                            .and_then(|t| t.linked_square.as_ref())
                            .and_then(|ls| ls.ground.as_deref())
                        {
                            self.render_ground(&mut pick, pix, surface, tile_x, tile_z, ground)?;
                        }
                    }
                }

                {
                    let linked = tile_at(&world.squares, level, tile_x, tile_z)
                        .and_then(|t| t.linked_square.as_ref())
                        .and_then(|ls| ls.wall.as_deref())
                        .map(|w| (w.typecode, w.x - cx, w.y - cy, w.z - cz));
                    if let Some((typecode, wall_x, wall_y, wall_z)) = linked {
                        if let Some(model) = self
                            .linked_wall_models_mut(
                                &*world, cache, loop_cycle, level, tile_x, tile_z,
                            )?
                            .0
                            .as_mut()
                        {
                            model.try_world_render(
                                cache,
                                loop_cycle,
                                varps,
                                pix,
                                surface,
                                WorldRenderArgs {
                                    yaw: 0,
                                    eye,
                                    relative: [wall_x, wall_y, wall_z],
                                    typecode,
                                },
                            )?;
                        }
                    }
                }

                let linked_sprites: Vec<usize> = tile_at(&world.squares, level, tile_x, tile_z)
                    .and_then(|t| t.linked_square.as_ref())
                    .map(|ls| {
                        (0..ls.sprite_count as usize)
                            .filter_map(|i| ls.sprite(i))
                            .collect()
                    })
                    .unwrap_or_default();
                for index in linked_sprites {
                    if let Some(sprite) = world.sprites.get(index).and_then(|s| s.as_ref()) {
                        let (yaw, typecode, x, y, z) =
                            (sprite.yaw, sprite.typecode, sprite.x, sprite.y, sprite.z);
                        if let Some(model) = self
                            .sprite_model_mut(&*world, cache, loop_cycle, index)?
                            .as_mut()
                        {
                            model.try_world_render(
                                cache,
                                loop_cycle,
                                varps,
                                pix,
                                surface,
                                WorldRenderArgs {
                                    yaw,
                                    eye,
                                    relative: [x - cx, y - cy, z - cz],
                                    typecode,
                                },
                            )?;
                        }
                    }
                }

                // The tile's own ground.
                let mut tile_drawn = false;
                let quick =
                    tile_at(&world.squares, level, tile_x, tile_z).and_then(|t| t.quick_ground);
                if let Some(quick) = quick {
                    if !self.ground_occluded(world, original_level, tile_x, tile_z) {
                        tile_drawn = true;
                        self.render_quick_ground(
                            world,
                            pix,
                            surface,
                            quick,
                            (original_level, tile_x, tile_z),
                        )?;
                    }
                } else {
                    let has_ground = tile_at(&world.squares, level, tile_x, tile_z)
                        .is_some_and(|t| t.ground.is_some());
                    if has_ground && !self.ground_occluded(world, original_level, tile_x, tile_z) {
                        tile_drawn = true;
                        let World {
                            squares,
                            click,
                            click_x,
                            click_y,
                            ground_x,
                            ground_z,
                            ..
                        } = &mut *world;
                        let mut pick = GroundPick {
                            click: *click,
                            click_x: *click_x,
                            click_y: *click_y,
                            ground_x,
                            ground_z,
                        };
                        if let Some(ground) = tile_at(squares, level, tile_x, tile_z)
                            .and_then(|t| t.ground.as_deref())
                        {
                            self.render_ground(&mut pick, pix, surface, tile_x, tile_z, ground)?;
                        }
                    }
                }

                // `direction`/`frontWallTypes`/`backWallTypes` from the
                // camera-relative tile position.
                let mut direction = 0i32;
                let mut front_wall_types = 0i32;
                let has_wall_or_decor = tile_at(&world.squares, level, tile_x, tile_z)
                    .is_some_and(|t| t.wall.is_some() || t.decor.is_some());
                if has_wall_or_decor {
                    if gx == tile_x {
                        direction += 1;
                    } else if gx < tile_x {
                        direction += 2;
                    }

                    if gz == tile_z {
                        direction += 3;
                    } else if gz > tile_z {
                        direction += 6;
                    }

                    front_wall_types = PRETAB.get(direction as usize).copied().unwrap_or(0);
                    if let Some(tile) = tile_at_mut(&mut world.squares, level, tile_x, tile_z) {
                        tile.back_wall_types =
                            u8::try_from(POSTTAB.get(direction as usize).copied().unwrap_or(0))
                                .expect("POSTTAB wall mask fits u8");
                    }
                }

                // Wall corner-sides bookkeeping and the front wall renders.
                let wall_data = tile_at(&world.squares, level, tile_x, tile_z)
                    .and_then(|t| t.wall.as_deref())
                    .map(|w| (w.angle1, w.angle2, w.typecode, w.x - cx, w.y - cy, w.z - cz));
                if let Some((angle1, angle2, typecode, wall_x, wall_y, wall_z)) = wall_data {
                    if let Some(tile) = tile_at_mut(&mut world.squares, level, tile_x, tile_z) {
                        if (angle1 & MIDTAB[direction as usize]) == 0 {
                            tile.corner_sides = 0;
                        } else if angle1 == 16 {
                            tile.corner_sides = 3;
                            tile.sides_before_corner = u8::try_from(MIDDEP_16[direction as usize])
                                .expect("MIDDEP_16 mask fits u8");
                            tile.sides_after_corner =
                                u8::try_from(3 - i32::from(tile.sides_before_corner))
                                    .expect("corner mask remainder fits u8");
                        } else if angle1 == 32 {
                            tile.corner_sides = 6;
                            tile.sides_before_corner = u8::try_from(MIDDEP_32[direction as usize])
                                .expect("MIDDEP_32 mask fits u8");
                            tile.sides_after_corner =
                                u8::try_from(6 - i32::from(tile.sides_before_corner))
                                    .expect("corner mask remainder fits u8");
                        } else if angle1 == 64 {
                            tile.corner_sides = 12;
                            tile.sides_before_corner = u8::try_from(MIDDEP_64[direction as usize])
                                .expect("MIDDEP_64 mask fits u8");
                            tile.sides_after_corner =
                                u8::try_from(12 - i32::from(tile.sides_before_corner))
                                    .expect("corner mask remainder fits u8");
                        } else {
                            tile.corner_sides = 9;
                            tile.sides_before_corner = u8::try_from(MIDDEP_128[direction as usize])
                                .expect("MIDDEP_128 mask fits u8");
                            tile.sides_after_corner =
                                u8::try_from(9 - i32::from(tile.sides_before_corner))
                                    .expect("corner mask remainder fits u8");
                        }
                    }

                    if (angle1 & front_wall_types) != 0 {
                        let occluded =
                            self.wall_occluded(world, original_level, tile_x, tile_z, angle1);
                        let mut submitted = false;
                        if !occluded {
                            if let Some(model) = self
                                .wall_models_mut(&*world, cache, loop_cycle, level, tile_x, tile_z)?
                                .0
                                .as_mut()
                            {
                                #[cfg(test)]
                                fill_trace::record(tile_x, tile_z, FillKind::Wall, typecode);
                                dump_loc_shades(tile_x, tile_z, typecode, "wall", model);
                                model.try_world_render(
                                    cache,
                                    loop_cycle,
                                    varps,
                                    pix,
                                    surface,
                                    WorldRenderArgs {
                                        yaw: 0,
                                        eye,
                                        relative: [wall_x, wall_y, wall_z],
                                        typecode,
                                    },
                                )?;
                                submitted = true;
                            }
                        }
                        render_trace!(wall(tile_x, tile_z, typecode, "front", occluded, submitted));
                    }

                    if (angle2 & front_wall_types) != 0 {
                        let occluded =
                            self.wall_occluded(world, original_level, tile_x, tile_z, angle2);
                        let mut submitted = false;
                        if !occluded {
                            if let Some(model) = self
                                .wall_models_mut(&*world, cache, loop_cycle, level, tile_x, tile_z)?
                                .1
                                .as_mut()
                            {
                                #[cfg(test)]
                                fill_trace::record(tile_x, tile_z, FillKind::Wall, typecode);
                                dump_loc_shades(tile_x, tile_z, typecode, "wall2", model);
                                model.try_world_render(
                                    cache,
                                    loop_cycle,
                                    varps,
                                    pix,
                                    surface,
                                    WorldRenderArgs {
                                        yaw: 0,
                                        eye,
                                        relative: [wall_x, wall_y, wall_z],
                                        typecode,
                                    },
                                )?;
                                submitted = true;
                            }
                        }
                        render_trace!(wall(tile_x, tile_z, typecode, "front", occluded, submitted));
                    }
                }

                // Decor on the near side of the tile.
                let decor_data = tile_at(&world.squares, level, tile_x, tile_z)
                    .and_then(|t| t.decor.as_deref())
                    .map(|d| (d.wshape, d.angle, d.typecode, d.x - cx, d.y - cy, d.z - cz));
                if let Some((wshape, angle, typecode, decor_x, decor_y, decor_z)) = decor_data {
                    let min_y = self
                        .decor_model_mut(&*world, cache, loop_cycle, level, tile_x, tile_z)?
                        .as_ref()
                        .map(|m| m.min_y())
                        .unwrap_or(1000);
                    let decor_occluded =
                        self.sprite_occluded(world, original_level, tile_x, tile_z, min_y);
                    if decor_occluded {
                        render_trace!(decor(DecorTrace {
                            local_x: tile_x,
                            local_z: tile_z,
                            typecode,
                            wshape,
                            angle,
                            pass: "front",
                            occluded: true,
                            branch: "occluded",
                            model: "n/a",
                            submitted: false,
                        }));
                    } else if (wshape & front_wall_types) != 0 {
                        let model = if let Some(decor) = self
                            .decor_model_mut(&*world, cache, loop_cycle, level, tile_x, tile_z)?
                            .as_mut()
                        {
                            dump_loc_shades(tile_x, tile_z, typecode, "decor", decor);
                            decor.try_world_render(
                                cache,
                                loop_cycle,
                                varps,
                                pix,
                                surface,
                                WorldRenderArgs {
                                    yaw: angle,
                                    eye,
                                    relative: [decor_x, decor_y, decor_z],
                                    typecode,
                                },
                            )?;
                            "resolved"
                        } else {
                            "missing"
                        };
                        render_trace!(decor(DecorTrace {
                            local_x: tile_x,
                            local_z: tile_z,
                            typecode,
                            wshape,
                            angle,
                            pass: "front",
                            occluded: false,
                            branch: "front-wall",
                            model,
                            submitted: model == "resolved",
                        }));
                    } else if (wshape & 0x300) != 0 {
                        let nearest_x = if angle == LocAngle::NORTH || angle == LocAngle::EAST {
                            -decor_x
                        } else {
                            decor_x
                        };

                        let nearest_z = if angle == LocAngle::EAST || angle == LocAngle::SOUTH {
                            -decor_z
                        } else {
                            decor_z
                        };

                        let offset_front = (wshape & 0x100) != 0 && nearest_z < nearest_x
                            || (wshape & 0x200) != 0 && nearest_z > nearest_x;
                        let mut offset_submitted = false;
                        if (wshape & 0x100) != 0 && nearest_z < nearest_x {
                            let draw_x =
                                decor_x + DECORXOF.get(angle as usize).copied().unwrap_or(0);
                            let draw_z =
                                decor_z + DECORZOF.get(angle as usize).copied().unwrap_or(0);
                            if let Some(decor) = self
                                .decor_model_mut(&*world, cache, loop_cycle, level, tile_x, tile_z)?
                                .as_mut()
                            {
                                dump_loc_shades(tile_x, tile_z, typecode, "decor", decor);
                                decor.try_world_render(
                                    cache,
                                    loop_cycle,
                                    varps,
                                    pix,
                                    surface,
                                    WorldRenderArgs {
                                        yaw: angle * 512 + 256,
                                        eye,
                                        relative: [draw_x, decor_y, draw_z],
                                        typecode,
                                    },
                                )?;
                                offset_submitted = true;
                            }
                        }

                        if (wshape & 0x200) != 0 && nearest_z > nearest_x {
                            let draw_x =
                                decor_x + DECORXOF2.get(angle as usize).copied().unwrap_or(0);
                            let draw_z =
                                decor_z + DECORZOF2.get(angle as usize).copied().unwrap_or(0);
                            if let Some(decor) = self
                                .decor_model_mut(&*world, cache, loop_cycle, level, tile_x, tile_z)?
                                .as_mut()
                            {
                                dump_loc_shades(tile_x, tile_z, typecode, "decor", decor);
                                decor.try_world_render(
                                    cache,
                                    loop_cycle,
                                    varps,
                                    pix,
                                    surface,
                                    WorldRenderArgs {
                                        yaw: (angle * 512 + 1280) & 0x7ff,
                                        eye,
                                        relative: [draw_x, decor_y, draw_z],
                                        typecode,
                                    },
                                )?;
                                offset_submitted = true;
                            }
                        }
                        render_trace!(decor(DecorTrace {
                            local_x: tile_x,
                            local_z: tile_z,
                            typecode,
                            wshape,
                            angle,
                            pass: "front",
                            occluded: false,
                            branch: "offset",
                            model: if offset_submitted {
                                "resolved"
                            } else if offset_front {
                                "missing"
                            } else {
                                "n/a"
                            },
                            submitted: offset_submitted,
                        }));
                    } else {
                        render_trace!(decor(DecorTrace {
                            local_x: tile_x,
                            local_z: tile_z,
                            typecode,
                            wshape,
                            angle,
                            pass: "front",
                            occluded: false,
                            branch: "wshape-miss",
                            model: "n/a",
                            submitted: false,
                        }));
                    }
                }

                // Ground decor + ground objects (stack height 0) on a drawn tile.
                if tile_drawn {
                    let ground_decor_data = tile_at(&world.squares, level, tile_x, tile_z)
                        .and_then(|t| t.ground_decor.as_deref())
                        .map(|gd| (gd.typecode, gd.x - cx, gd.y - cy, gd.z - cz));
                    if let Some((typecode, gd_x, gd_y, gd_z)) = ground_decor_data {
                        if let Some(model) = self
                            .gd_model_mut(&*world, cache, loop_cycle, level, tile_x, tile_z)?
                            .as_mut()
                        {
                            model.try_world_render(
                                cache,
                                loop_cycle,
                                varps,
                                pix,
                                surface,
                                WorldRenderArgs {
                                    yaw: 0,
                                    eye,
                                    relative: [gd_x, gd_y, gd_z],
                                    typecode,
                                },
                            )?;
                        }
                    }

                    let ground_object_data = tile_at(&world.squares, level, tile_x, tile_z)
                        .and_then(|t| t.ground_object.as_deref())
                        .map(|o| (o.typecode, o.x - cx, o.y - cy, o.z - cz));
                    if let Some((typecode, ox, oy, oz)) = ground_object_data {
                        let height = self.ground_object_height(
                            &*world, cache, loop_cycle, level, tile_x, tile_z,
                        )?;
                        if height == 0 {
                            let (bottom, middle, top) =
                                self.obj_models_mut(&*world, level, tile_x, tile_z)?;
                            if let Some(model) = bottom.as_mut() {
                                model.try_world_render(
                                    cache,
                                    loop_cycle,
                                    varps,
                                    pix,
                                    surface,
                                    WorldRenderArgs {
                                        yaw: 0,
                                        eye,
                                        relative: [ox, oy, oz],
                                        typecode,
                                    },
                                )?;
                            }

                            if let Some(model) = middle.as_mut() {
                                model.try_world_render(
                                    cache,
                                    loop_cycle,
                                    varps,
                                    pix,
                                    surface,
                                    WorldRenderArgs {
                                        yaw: 0,
                                        eye,
                                        relative: [ox, oy, oz],
                                        typecode,
                                    },
                                )?;
                            }

                            if let Some(model) = top.as_mut() {
                                model.try_world_render(
                                    cache,
                                    loop_cycle,
                                    varps,
                                    pix,
                                    surface,
                                    WorldRenderArgs {
                                        yaw: 0,
                                        eye,
                                        relative: [ox, oy, oz],
                                        typecode,
                                    },
                                )?;
                            }
                        }
                    }
                }

                // Sprite-span adjacency: queue tiles the sprite covers.
                let spans = tile_at(&world.squares, level, tile_x, tile_z)
                    .map(|t| t.sprite_spans)
                    .unwrap_or(0);
                if spans != 0 {
                    if tile_x < gx && (spans & 0x4) != 0 {
                        let adjacent = tile_at(&world.squares, level, tile_x + 1, tile_z);
                        if adjacent.is_some_and(|t| t.draw_back) {
                            self.enqueue_fill(world, level, tile_x + 1, tile_z)?;
                        }
                    }

                    if tile_z < gz && (spans & 0x2) != 0 {
                        let adjacent = tile_at(&world.squares, level, tile_x, tile_z + 1);
                        if adjacent.is_some_and(|t| t.draw_back) {
                            self.enqueue_fill(world, level, tile_x, tile_z + 1)?;
                        }
                    }

                    if tile_x > gx && (spans & 0x1) != 0 {
                        let adjacent = tile_at(&world.squares, level, tile_x - 1, tile_z);
                        if adjacent.is_some_and(|t| t.draw_back) {
                            self.enqueue_fill(world, level, tile_x - 1, tile_z)?;
                        }
                    }

                    if tile_z > gz && (spans & 0x8) != 0 {
                        let adjacent = tile_at(&world.squares, level, tile_x, tile_z - 1);
                        if adjacent.is_some_and(|t| t.draw_back) {
                            self.enqueue_fill(world, level, tile_x, tile_z - 1)?;
                        }
                    }
                }
            }

            // Corner-side walls draw after every sprite slot on the tile has
            // been considered.
            let (corner_sides, sprite_pairs, sides_before, sides_after) =
                tile_at(&world.squares, level, tile_x, tile_z)
                    .map(|t| {
                        let pairs: [(Option<usize>, i32); 5] = std::array::from_fn(|i| {
                            if i < t.sprite_count as usize {
                                (t.sprite(i), t.sprite_span[i])
                            } else {
                                (None, 0)
                            }
                        });
                        (
                            i32::from(t.corner_sides),
                            pairs,
                            i32::from(t.sides_before_corner),
                            i32::from(t.sides_after_corner),
                        )
                    })
                    .unwrap_or((0, [(None, 0); 5], 0, 0));
            if corner_sides != 0 {
                let mut draw = true;
                for (sprite_index, span) in &sprite_pairs {
                    let Some(sprite_index) = sprite_index else {
                        continue;
                    };
                    let Some(sprite) = world.sprites.get(*sprite_index).and_then(|s| s.as_ref())
                    else {
                        continue;
                    };

                    if sprite.cycle != cycle_no && (span & corner_sides) == sides_before {
                        draw = false;
                        break;
                    }
                }

                if draw {
                    let wall_data = tile_at(&world.squares, level, tile_x, tile_z)
                        .and_then(|t| t.wall.as_deref())
                        .map(|w| (w.angle1, w.typecode, w.x - cx, w.y - cy, w.z - cz));
                    if let Some((angle1, typecode, wall_x, wall_y, wall_z)) = wall_data {
                        if !self.wall_occluded(world, original_level, tile_x, tile_z, angle1) {
                            if let Some(model) = self
                                .wall_models_mut(&*world, cache, loop_cycle, level, tile_x, tile_z)?
                                .0
                                .as_mut()
                            {
                                #[cfg(test)]
                                fill_trace::record(tile_x, tile_z, FillKind::Wall, typecode);
                                model.try_world_render(
                                    cache,
                                    loop_cycle,
                                    varps,
                                    pix,
                                    surface,
                                    WorldRenderArgs {
                                        yaw: 0,
                                        eye,
                                        relative: [wall_x, wall_y, wall_z],
                                        typecode,
                                    },
                                )?;
                            }
                        }
                    }

                    if let Some(tile) = tile_at_mut(&mut world.squares, level, tile_x, tile_z) {
                        tile.corner_sides = 0;
                    }
                }
            }

            // Sprite drawing: buffer this tile's sprites (farthest first),
            // render each once per cycle, and requeue the tiles they cover.
            let draw_sprites = tile_at(&world.squares, level, tile_x, tile_z)
                .map(|t| t.draw_sprites)
                .unwrap_or(false);
            if draw_sprites {
                // Java clears drawSprites before scanning; only a deferred
                // sprite prevents the tile's back pass from completing.
                let mut draw_sprites = false;
                let sprite_count = tile_at(&world.squares, level, tile_x, tile_z)
                    .map(|t| t.sprite_count)
                    .unwrap_or(0);
                if let Some(tile) = tile_at_mut(&mut world.squares, level, tile_x, tile_z) {
                    tile.draw_sprites = false;
                }
                let mut sprite_buffer_size = 0i32;

                'iterate_sprites: for i in 0..sprite_count as usize {
                    let sprite_index =
                        tile_at(&world.squares, level, tile_x, tile_z).and_then(|t| t.sprite(i));
                    let Some(sprite_index) = sprite_index else {
                        continue;
                    };
                    let Some(sprite) = world.sprites.get(sprite_index).and_then(|s| s.as_ref())
                    else {
                        continue;
                    };

                    if sprite.cycle == cycle_no {
                        continue;
                    }

                    let min_x = sprite.min_tile_x;
                    let max_x = sprite.max_tile_x;
                    let min_z = sprite.min_tile_z;
                    let max_z = sprite.max_tile_z;
                    let sprite_typecode = sprite.typecode;

                    let mut skip = false;
                    'sprite_bounds: for x in min_x..=max_x {
                        for z in min_z..=max_z {
                            let Some(other) = tile_at(&world.squares, level, x, z) else {
                                continue;
                            };

                            if other.draw_front {
                                draw_sprites = true;
                                if let Some(tile) =
                                    tile_at_mut(&mut world.squares, level, tile_x, tile_z)
                                {
                                    tile.draw_sprites = true;
                                }
                                skip = true;
                                break 'sprite_bounds;
                            }

                            if other.corner_sides == 0 {
                                continue;
                            }

                            let mut spans = 0i32;
                            if x > min_x {
                                spans += 1;
                            }
                            if x < max_x {
                                spans += 4;
                            }
                            if z > min_z {
                                spans += 8;
                            }
                            if z < max_z {
                                spans += 2;
                            }

                            if (spans & i32::from(other.corner_sides)) != sides_after {
                                continue;
                            }
                            // Java World.fill (32f30626:1450-1453): matching
                            // sidesAfterCorner defers this sprite and keeps
                            // drawSprites so a later visit paints it after
                            // the leftover corner wall. Client-TS 274 dropped
                            // the body.
                            draw_sprites = true;
                            if let Some(tile) =
                                tile_at_mut(&mut world.squares, level, tile_x, tile_z)
                            {
                                tile.draw_sprites = true;
                            }
                            skip = true;
                            break 'sprite_bounds;
                        }
                    }

                    if skip {
                        render_trace!(sprite(SpriteTrace {
                            min_x,
                            min_z,
                            max_x,
                            max_z,
                            typecode: sprite_typecode,
                            distance: 0,
                            action: "deferred",
                            occluded: false,
                        }));
                        continue 'iterate_sprites;
                    }

                    if let Some(slot) = self.sprite_buffer.get_mut(sprite_buffer_size as usize) {
                        *slot = Some(sprite_index);
                    }
                    #[cfg(test)]
                    fill_trace::record(tile_x, tile_z, FillKind::Buffered, sprite.typecode);
                    sprite_buffer_size += 1;
                    render_trace!(sprite(SpriteTrace {
                        min_x,
                        min_z,
                        max_x,
                        max_z,
                        typecode: sprite_typecode,
                        distance: 0,
                        action: "buffered",
                        occluded: false,
                    }));

                    let mut min_tile_distance_x = gx - sprite.min_tile_x;
                    let max_tile_distance_x = sprite.max_tile_x - gx;
                    if max_tile_distance_x > min_tile_distance_x {
                        min_tile_distance_x = max_tile_distance_x;
                    }

                    let min_tile_distance_z = gz - sprite.min_tile_z;
                    let max_tile_distance_z = sprite.max_tile_z - gz;
                    if let Some(sprite) =
                        world.sprites.get_mut(sprite_index).and_then(|s| s.as_mut())
                    {
                        if max_tile_distance_z > min_tile_distance_z {
                            sprite.distance = min_tile_distance_x + max_tile_distance_z;
                        } else {
                            sprite.distance = min_tile_distance_x + min_tile_distance_z;
                        }
                    }
                }

                // TS `while (spriteBufferSize > 0)`: the size never changes
                // in the body, the loop exits when no farther sprite is
                // left, so `loop` with the same break is equivalent.
                loop {
                    let mut farthest_rank = SpriteRank {
                        distance: -50,
                        x: 0,
                        z: 0,
                    };
                    let mut farthest = None;

                    for index in 0..sprite_buffer_size as usize {
                        let Some(arena_index) = self.sprite_buffer.get(index).copied().flatten()
                        else {
                            continue;
                        };
                        let Some(sprite) = world.sprites.get(arena_index).and_then(|s| s.as_ref())
                        else {
                            continue;
                        };

                        if sprite.cycle == cycle_no {
                            continue;
                        }
                        let rank = SpriteRank {
                            distance: sprite.distance,
                            x: sprite.x,
                            z: sprite.z,
                        };
                        if sprite_farther_than(rank, farthest_rank, cx, cz) {
                            farthest_rank = rank;
                            farthest = Some(arena_index);
                        }
                    }

                    let Some(farthest) = farthest else {
                        break;
                    };
                    if let Some(sprite) = world.sprites.get_mut(farthest).and_then(|s| s.as_mut()) {
                        sprite.cycle = cycle_no;
                    }

                    let (min_x, max_x, min_z, max_z, yaw, typecode, sx, sy, sz, distance) = {
                        let Some(sprite) = world.sprites.get(farthest).and_then(|s| s.as_ref())
                        else {
                            continue;
                        };
                        (
                            sprite.min_tile_x,
                            sprite.max_tile_x,
                            sprite.min_tile_z,
                            sprite.max_tile_z,
                            sprite.yaw,
                            sprite.typecode,
                            sprite.x,
                            sprite.y,
                            sprite.z,
                            sprite.distance,
                        )
                    };
                    let model_min_y = self
                        .sprite_model_mut(&*world, cache, loop_cycle, farthest)?
                        .as_ref()
                        .map(|m| m.min_y())
                        .unwrap_or(0);

                    let sprite_occluded = self.sprite_occluded2(
                        world,
                        original_level,
                        (min_x, max_x, min_z, max_z),
                        model_min_y,
                    );
                    let mut sprite_submitted = false;
                    if !sprite_occluded {
                        if let Some(model) = self
                            .sprite_model_mut(&*world, cache, loop_cycle, farthest)?
                            .as_mut()
                        {
                            #[cfg(test)]
                            fill_trace::record(tile_x, tile_z, FillKind::Sprite, typecode);
                            model.try_world_render(
                                cache,
                                loop_cycle,
                                varps,
                                pix,
                                surface,
                                WorldRenderArgs {
                                    yaw,
                                    eye,
                                    relative: [sx - cx, sy - cy, sz - cz],
                                    typecode,
                                },
                            )?;
                            sprite_submitted = true;
                        }
                    }
                    render_trace!(sprite(SpriteTrace {
                        min_x,
                        min_z,
                        max_x,
                        max_z,
                        typecode,
                        distance,
                        action: if sprite_occluded {
                            "occluded"
                        } else if sprite_submitted {
                            "submitted"
                        } else {
                            "missing"
                        },
                        occluded: sprite_occluded,
                    }));

                    for x in min_x..=max_x {
                        for z in min_z..=max_z {
                            let Some(occupied) = tile_at(&world.squares, level, x, z) else {
                                continue;
                            };
                            let corner_sides = occupied.corner_sides;
                            let draw_back = occupied.draw_back;

                            if corner_sides != 0 || ((x != tile_x || z != tile_z) && draw_back) {
                                self.enqueue_fill(world, level, x, z)?;
                            }
                        }
                    }
                }

                if draw_sprites {
                    continue 'fill;
                }
            }

            // Complete the back pass only after farther neighbours finish.
            // Like Java, a blocked visit leaves the queue unchanged; normal
            // sprite-span and tile-completion traversal schedules revisits.
            let (draw_back, corner_sides) = tile_at(&world.squares, level, tile_x, tile_z)
                .map(|t| (t.draw_back, t.corner_sides))
                .unwrap_or((false, 0));
            if !draw_back || corner_sides != 0 {
                continue 'fill;
            }

            if tile_x <= gx && tile_x > min_x {
                if let Some(adjacent) = tile_at(&world.squares, level, tile_x - 1, tile_z) {
                    if adjacent.draw_back {
                        continue 'fill;
                    }
                }
            }

            if tile_x >= gx && tile_x < max_x - 1 {
                if let Some(adjacent) = tile_at(&world.squares, level, tile_x + 1, tile_z) {
                    if adjacent.draw_back {
                        continue 'fill;
                    }
                }
            }

            if tile_z <= gz && tile_z > min_z {
                if let Some(adjacent) = tile_at(&world.squares, level, tile_x, tile_z - 1) {
                    if adjacent.draw_back {
                        continue 'fill;
                    }
                }
            }

            if tile_z >= gz && tile_z < max_z - 1 {
                if let Some(adjacent) = tile_at(&world.squares, level, tile_x, tile_z + 1) {
                    if adjacent.draw_back {
                        continue 'fill;
                    }
                }
            }

            if let Some(tile) = tile_at_mut(&mut world.squares, level, tile_x, tile_z) {
                tile.draw_back = false;
            }
            self.fill_left -= 1;

            // Stacked ground objects (height != 0) render once the tile
            // behind them is done.
            let ground_object_data = tile_at(&world.squares, level, tile_x, tile_z)
                .and_then(|t| t.ground_object.as_deref())
                .map(|o| (o.typecode, o.x - cx, o.y - cy, o.z - cz));
            if let Some((typecode, ox, oy, oz)) = ground_object_data {
                let height =
                    self.ground_object_height(&*world, cache, loop_cycle, level, tile_x, tile_z)?;
                if height != 0 {
                    let (bottom, middle, top) =
                        self.obj_models_mut(&*world, level, tile_x, tile_z)?;
                    if let Some(model) = bottom.as_mut() {
                        model.try_world_render(
                            cache,
                            loop_cycle,
                            varps,
                            pix,
                            surface,
                            WorldRenderArgs {
                                yaw: 0,
                                eye,
                                relative: [ox, oy - height, oz],
                                typecode,
                            },
                        )?;
                    }

                    if let Some(model) = middle.as_mut() {
                        model.try_world_render(
                            cache,
                            loop_cycle,
                            varps,
                            pix,
                            surface,
                            WorldRenderArgs {
                                yaw: 0,
                                eye,
                                relative: [ox, oy - height, oz],
                                typecode,
                            },
                        )?;
                    }

                    if let Some(model) = top.as_mut() {
                        model.try_world_render(
                            cache,
                            loop_cycle,
                            varps,
                            pix,
                            surface,
                            WorldRenderArgs {
                                yaw: 0,
                                eye,
                                relative: [ox, oy - height, oz],
                                typecode,
                            },
                        )?;
                    }
                }
            }

            // Back-wall decor + walls, drawn after the tile drops.
            let back_wall_types = tile_at(&world.squares, level, tile_x, tile_z)
                .map(|t| i32::from(t.back_wall_types))
                .unwrap_or(0);
            if back_wall_types != 0 {
                let decor_data = tile_at(&world.squares, level, tile_x, tile_z)
                    .and_then(|t| t.decor.as_deref())
                    .map(|d| (d.wshape, d.angle, d.typecode, d.x - cx, d.y - cy, d.z - cz));
                if let Some((wshape, angle, typecode, decor_x, decor_y, decor_z)) = decor_data {
                    let min_y = self
                        .decor_model_mut(&*world, cache, loop_cycle, level, tile_x, tile_z)?
                        .as_ref()
                        .map(|m| m.min_y())
                        .unwrap_or(1000);
                    let decor_occluded =
                        self.sprite_occluded(world, original_level, tile_x, tile_z, min_y);
                    if decor_occluded {
                        render_trace!(decor(DecorTrace {
                            local_x: tile_x,
                            local_z: tile_z,
                            typecode,
                            wshape,
                            angle,
                            pass: "back",
                            occluded: true,
                            branch: "occluded",
                            model: "n/a",
                            submitted: false,
                        }));
                    } else if (wshape & back_wall_types) != 0 {
                        let model = if let Some(decor) = self
                            .decor_model_mut(&*world, cache, loop_cycle, level, tile_x, tile_z)?
                            .as_mut()
                        {
                            dump_loc_shades(tile_x, tile_z, typecode, "decor", decor);
                            decor.try_world_render(
                                cache,
                                loop_cycle,
                                varps,
                                pix,
                                surface,
                                WorldRenderArgs {
                                    yaw: angle,
                                    eye,
                                    relative: [decor_x, decor_y, decor_z],
                                    typecode,
                                },
                            )?;
                            "resolved"
                        } else {
                            "missing"
                        };
                        render_trace!(decor(DecorTrace {
                            local_x: tile_x,
                            local_z: tile_z,
                            typecode,
                            wshape,
                            angle,
                            pass: "back",
                            occluded: false,
                            branch: "back-wall",
                            model,
                            submitted: model == "resolved",
                        }));
                    } else if (wshape & 0x300) != 0 {
                        let nearest_x = if angle == LocAngle::NORTH || angle == LocAngle::EAST {
                            -decor_x
                        } else {
                            decor_x
                        };

                        let nearest_z = if angle == LocAngle::EAST || angle == LocAngle::SOUTH {
                            -decor_z
                        } else {
                            decor_z
                        };

                        let offset_back = (wshape & 0x100) != 0 && nearest_z >= nearest_x
                            || (wshape & 0x200) != 0 && nearest_z <= nearest_x;
                        let mut offset_submitted = false;
                        if (wshape & 0x100) != 0 && nearest_z >= nearest_x {
                            let draw_x =
                                decor_x + DECORXOF.get(angle as usize).copied().unwrap_or(0);
                            let draw_z =
                                decor_z + DECORZOF.get(angle as usize).copied().unwrap_or(0);
                            if let Some(decor) = self
                                .decor_model_mut(&*world, cache, loop_cycle, level, tile_x, tile_z)?
                                .as_mut()
                            {
                                dump_loc_shades(tile_x, tile_z, typecode, "decor", decor);
                                decor.try_world_render(
                                    cache,
                                    loop_cycle,
                                    varps,
                                    pix,
                                    surface,
                                    WorldRenderArgs {
                                        yaw: angle * 512 + 256,
                                        eye,
                                        relative: [draw_x, decor_y, draw_z],
                                        typecode,
                                    },
                                )?;
                                offset_submitted = true;
                            }
                        }

                        if (wshape & 0x200) != 0 && nearest_z <= nearest_x {
                            let draw_x =
                                decor_x + DECORXOF2.get(angle as usize).copied().unwrap_or(0);
                            let draw_z =
                                decor_z + DECORZOF2.get(angle as usize).copied().unwrap_or(0);
                            if let Some(decor) = self
                                .decor_model_mut(&*world, cache, loop_cycle, level, tile_x, tile_z)?
                                .as_mut()
                            {
                                dump_loc_shades(tile_x, tile_z, typecode, "decor", decor);
                                decor.try_world_render(
                                    cache,
                                    loop_cycle,
                                    varps,
                                    pix,
                                    surface,
                                    WorldRenderArgs {
                                        yaw: (angle * 512 + 1280) & 0x7ff,
                                        eye,
                                        relative: [draw_x, decor_y, draw_z],
                                        typecode,
                                    },
                                )?;
                                offset_submitted = true;
                            }
                        }
                        render_trace!(decor(DecorTrace {
                            local_x: tile_x,
                            local_z: tile_z,
                            typecode,
                            wshape,
                            angle,
                            pass: "back",
                            occluded: false,
                            branch: "offset",
                            model: if offset_submitted {
                                "resolved"
                            } else if offset_back {
                                "missing"
                            } else {
                                "n/a"
                            },
                            submitted: offset_submitted,
                        }));
                    } else {
                        render_trace!(decor(DecorTrace {
                            local_x: tile_x,
                            local_z: tile_z,
                            typecode,
                            wshape,
                            angle,
                            pass: "back",
                            occluded: false,
                            branch: "wshape-miss",
                            model: "n/a",
                            submitted: false,
                        }));
                    }
                }

                let wall_data = tile_at(&world.squares, level, tile_x, tile_z)
                    .and_then(|t| t.wall.as_deref())
                    .map(|w| (w.angle1, w.angle2, w.typecode, w.x - cx, w.y - cy, w.z - cz));
                if let Some((angle1, angle2, typecode, wall_x, wall_y, wall_z)) = wall_data {
                    if (angle2 & back_wall_types) != 0 {
                        let occluded =
                            self.wall_occluded(world, original_level, tile_x, tile_z, angle2);
                        let mut submitted = false;
                        if !occluded {
                            if let Some(model) = self
                                .wall_models_mut(&*world, cache, loop_cycle, level, tile_x, tile_z)?
                                .1
                                .as_mut()
                            {
                                #[cfg(test)]
                                fill_trace::record(tile_x, tile_z, FillKind::Wall, typecode);
                                dump_loc_shades(tile_x, tile_z, typecode, "wall2", model);
                                model.try_world_render(
                                    cache,
                                    loop_cycle,
                                    varps,
                                    pix,
                                    surface,
                                    WorldRenderArgs {
                                        yaw: 0,
                                        eye,
                                        relative: [wall_x, wall_y, wall_z],
                                        typecode,
                                    },
                                )?;
                                submitted = true;
                            }
                        }
                        render_trace!(wall(tile_x, tile_z, typecode, "back", occluded, submitted));
                    }

                    if (angle1 & back_wall_types) != 0 {
                        let occluded =
                            self.wall_occluded(world, original_level, tile_x, tile_z, angle1);
                        let mut submitted = false;
                        if !occluded {
                            if let Some(model) = self
                                .wall_models_mut(&*world, cache, loop_cycle, level, tile_x, tile_z)?
                                .0
                                .as_mut()
                            {
                                #[cfg(test)]
                                fill_trace::record(tile_x, tile_z, FillKind::Wall, typecode);
                                dump_loc_shades(tile_x, tile_z, typecode, "wall", model);
                                model.try_world_render(
                                    cache,
                                    loop_cycle,
                                    varps,
                                    pix,
                                    surface,
                                    WorldRenderArgs {
                                        yaw: 0,
                                        eye,
                                        relative: [wall_x, wall_y, wall_z],
                                        typecode,
                                    },
                                )?;
                                submitted = true;
                            }
                        }
                        render_trace!(wall(tile_x, tile_z, typecode, "back", occluded, submitted));
                    }
                }
            }

            // Queue the level above and the four neighbours.
            if level < world.max_tile_level - 1 {
                let above = tile_at(&world.squares, level + 1, tile_x, tile_z);
                if above.is_some_and(|t| t.draw_back) {
                    self.enqueue_fill(world, level + 1, tile_x, tile_z)?;
                }
            }

            if tile_x < gx {
                let adjacent = tile_at(&world.squares, level, tile_x + 1, tile_z);
                if adjacent.is_some_and(|t| t.draw_back) {
                    self.enqueue_fill(world, level, tile_x + 1, tile_z)?;
                }
            }

            if tile_z < gz {
                let adjacent = tile_at(&world.squares, level, tile_x, tile_z + 1);
                if adjacent.is_some_and(|t| t.draw_back) {
                    self.enqueue_fill(world, level, tile_x, tile_z + 1)?;
                }
            }

            if tile_x > gx {
                let adjacent = tile_at(&world.squares, level, tile_x - 1, tile_z);
                if adjacent.is_some_and(|t| t.draw_back) {
                    self.enqueue_fill(world, level, tile_x - 1, tile_z)?;
                }
            }

            if tile_z > gz {
                let adjacent = tile_at(&world.squares, level, tile_x, tile_z - 1);
                if adjacent.is_some_and(|t| t.draw_back) {
                    self.enqueue_fill(world, level, tile_x, tile_z - 1)?;
                }
            }
        }
    }

    /// `renderQuickGround(...)` from client-ts 1923-2088 for the
    /// `(level, tile_x, tile_z)` tile, projected with the camera trig
    /// `prepare_scene` bound. The TS projection names are scrambled (the
    /// `pz0`/`px1`/`py1`/`pz1` locals hold the south-east corner's screen
    /// x/y and so on); they are kept verbatim for 1:1 review.
    fn render_quick_ground(
        &mut self,
        world: &mut World,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        ground: QuickGround,
        tile: (i32, i32, i32),
    ) -> Result<(), RenderLimit> {
        if pix.capture.is_some() {
            let cam = self.scene_cam();
            let mut capture = TakenCapture::new(pix);
            let (pix, mesh) = capture.parts();
            return emit_quick_ground(world, pix, mesh, &cam, ground, tile);
        }
        let (level, tile_x, tile_z) = tile;
        let (sin_eye_pitch, cos_eye_pitch) = (self.camera_sin_x, self.camera_cos_x);
        let (sin_eye_yaw, cos_eye_yaw) = (self.camera_sin_y, self.camera_cos_y);
        let mut x0 = (tile_x << 7) - self.cx;
        let mut x1 = x0 + 128;
        let mut x2 = x1;
        let mut x3 = x0;
        let mut z0 = (tile_z << 7) - self.cz;
        let mut z1 = z0;
        let mut z2 = z0 + 128;
        let mut z3 = z2;

        let mut y0 = ground_h(world, level, tile_x, tile_z) - self.cy;
        let mut y1 = ground_h(world, level, tile_x + 1, tile_z) - self.cy;
        let mut y2 = ground_h(world, level, tile_x + 1, tile_z + 1) - self.cy;
        let mut y3 = ground_h(world, level, tile_x, tile_z + 1) - self.cy;

        let mut tmp = (z0
            .wrapping_mul(sin_eye_yaw)
            .wrapping_add(x0.wrapping_mul(cos_eye_yaw)))
            >> 16;
        z0 = (z0
            .wrapping_mul(cos_eye_yaw)
            .wrapping_sub(x0.wrapping_mul(sin_eye_yaw)))
            >> 16;
        x0 = tmp;

        tmp = (y0
            .wrapping_mul(cos_eye_pitch)
            .wrapping_sub(z0.wrapping_mul(sin_eye_pitch)))
            >> 16;
        z0 = (y0
            .wrapping_mul(sin_eye_pitch)
            .wrapping_add(z0.wrapping_mul(cos_eye_pitch)))
            >> 16;
        y0 = tmp;

        if z0 < 50 {
            return Ok(());
        }

        tmp = (z1
            .wrapping_mul(sin_eye_yaw)
            .wrapping_add(x1.wrapping_mul(cos_eye_yaw)))
            >> 16;
        z1 = (z1
            .wrapping_mul(cos_eye_yaw)
            .wrapping_sub(x1.wrapping_mul(sin_eye_yaw)))
            >> 16;
        x1 = tmp;

        tmp = (y1
            .wrapping_mul(cos_eye_pitch)
            .wrapping_sub(z1.wrapping_mul(sin_eye_pitch)))
            >> 16;
        z1 = (y1
            .wrapping_mul(sin_eye_pitch)
            .wrapping_add(z1.wrapping_mul(cos_eye_pitch)))
            >> 16;
        y1 = tmp;

        if z1 < 50 {
            return Ok(());
        }

        tmp = (z2
            .wrapping_mul(sin_eye_yaw)
            .wrapping_add(x2.wrapping_mul(cos_eye_yaw)))
            >> 16;
        z2 = (z2
            .wrapping_mul(cos_eye_yaw)
            .wrapping_sub(x2.wrapping_mul(sin_eye_yaw)))
            >> 16;
        x2 = tmp;

        tmp = (y2
            .wrapping_mul(cos_eye_pitch)
            .wrapping_sub(z2.wrapping_mul(sin_eye_pitch)))
            >> 16;
        z2 = (y2
            .wrapping_mul(sin_eye_pitch)
            .wrapping_add(z2.wrapping_mul(cos_eye_pitch)))
            >> 16;
        y2 = tmp;

        if z2 < 50 {
            return Ok(());
        }

        tmp = (z3
            .wrapping_mul(sin_eye_yaw)
            .wrapping_add(x3.wrapping_mul(cos_eye_yaw)))
            >> 16;
        z3 = (z3
            .wrapping_mul(cos_eye_yaw)
            .wrapping_sub(x3.wrapping_mul(sin_eye_yaw)))
            >> 16;
        x3 = tmp;

        tmp = (y3
            .wrapping_mul(cos_eye_pitch)
            .wrapping_sub(z3.wrapping_mul(sin_eye_pitch)))
            >> 16;
        z3 = (y3
            .wrapping_mul(sin_eye_pitch)
            .wrapping_add(z3.wrapping_mul(cos_eye_pitch)))
            >> 16;
        y3 = tmp;

        if z3 < 50 {
            return Ok(());
        }

        let px0 = pix.origin_x + x0.wrapping_shl(9).checked_div(z0).unwrap_or(0);
        let py0 = pix.origin_y + y0.wrapping_shl(9).checked_div(z0).unwrap_or(0);
        let pz0 = pix.origin_x + x1.wrapping_shl(9).checked_div(z1).unwrap_or(0);
        let px1 = pix.origin_y + y1.wrapping_shl(9).checked_div(z1).unwrap_or(0);
        let py1 = pix.origin_x + x2.wrapping_shl(9).checked_div(z2).unwrap_or(0);
        let pz1 = pix.origin_y + y2.wrapping_shl(9).checked_div(z2).unwrap_or(0);
        let px3 = pix.origin_x + x3.wrapping_shl(9).checked_div(z3).unwrap_or(0);
        let py3 = pix.origin_y + y3.wrapping_shl(9).checked_div(z3).unwrap_or(0);

        pix.trans = 0;

        if wrapping_cross(
            py1.wrapping_sub(px3),
            px1.wrapping_sub(py3),
            pz1.wrapping_sub(py3),
            pz0.wrapping_sub(px3),
        ) > 0
        {
            pix.hclip = py1 < 0
                || px3 < 0
                || pz0 < 0
                || py1 > surface.size_x
                || px3 > surface.size_x
                || pz0 > surface.size_x;

            if world.click
                && inside_triangle(
                    world.click_x,
                    world.click_y,
                    [pz1, py3, px1],
                    [py1, px3, pz0],
                )
            {
                world.ground_x = tile_x;
                world.ground_z = tile_z;
            }

            if ground.texture != -1 {
                if !pix.low_mem {
                    if ground.flat {
                        pix.texture_triangle(
                            surface,
                            [py1, px3, pz0],
                            [pz1, py3, px1],
                            [ground.colour_ne, ground.colour_nw, ground.colour_se],
                            TextureSpace {
                                x: [x0, x1, x3],
                                y: [y0, y1, y3],
                                z: [z0, z1, z3],
                            },
                            ground.texture,
                        );
                    } else {
                        pix.texture_triangle(
                            surface,
                            [py1, px3, pz0],
                            [pz1, py3, px1],
                            [ground.colour_ne, ground.colour_nw, ground.colour_se],
                            TextureSpace {
                                x: [x2, x3, x1],
                                y: [y2, y3, y1],
                                z: [z2, z3, z1],
                            },
                            ground.texture,
                        );
                    }
                } else {
                    let texture_average = TEXTURE_AVERAGE
                        .get(ground.texture as usize)
                        .copied()
                        .unwrap_or(41);
                    pix.gouraud_triangle(
                        surface,
                        [py1, px3, pz0],
                        [pz1, py3, px1],
                        [
                            get_table(texture_average, ground.colour_ne),
                            get_table(texture_average, ground.colour_nw),
                            get_table(texture_average, ground.colour_se),
                        ],
                    );
                }
            } else if ground.colour_ne != 12345678 {
                pix.gouraud_triangle(
                    surface,
                    [py1, px3, pz0],
                    [pz1, py3, px1],
                    [ground.colour_ne, ground.colour_nw, ground.colour_se],
                );
            }
        }

        if wrapping_cross(
            px0.wrapping_sub(pz0),
            py3.wrapping_sub(px1),
            py0.wrapping_sub(px1),
            px3.wrapping_sub(pz0),
        ) > 0
        {
            pix.hclip = px0 < 0
                || pz0 < 0
                || px3 < 0
                || px0 > surface.size_x
                || pz0 > surface.size_x
                || px3 > surface.size_x;

            if world.click
                && inside_triangle(
                    world.click_x,
                    world.click_y,
                    [py0, px1, py3],
                    [px0, pz0, px3],
                )
            {
                world.ground_x = tile_x;
                world.ground_z = tile_z;
            }

            if ground.texture != -1 {
                if !pix.low_mem {
                    pix.texture_triangle(
                        surface,
                        [px0, pz0, px3],
                        [py0, px1, py3],
                        [ground.colour_sw, ground.colour_se, ground.colour_nw],
                        TextureSpace {
                            x: [x0, x1, x3],
                            y: [y0, y1, y3],
                            z: [z0, z1, z3],
                        },
                        ground.texture,
                    );
                } else {
                    let texture_average = TEXTURE_AVERAGE
                        .get(ground.texture as usize)
                        .copied()
                        .unwrap_or(41);
                    pix.gouraud_triangle(
                        surface,
                        [px0, pz0, px3],
                        [py0, px1, py3],
                        [
                            get_table(texture_average, ground.colour_sw),
                            get_table(texture_average, ground.colour_se),
                            get_table(texture_average, ground.colour_nw),
                        ],
                    );
                }
            } else if ground.colour_sw != 12345678 {
                pix.gouraud_triangle(
                    surface,
                    [px0, pz0, px3],
                    [py0, px1, py3],
                    [ground.colour_sw, ground.colour_se, ground.colour_nw],
                );
            }
        }
        Ok(())
    }

    /// `renderGround(tileX, tileZ, ground, ...)` from client-ts 2089-2188,
    /// projected with the camera trig `prepare_scene` bound. The
    /// `Ground.drawVertex*` TS statics are the `ground_draw_*` fields.
    fn render_ground(
        &mut self,
        pick: &mut GroundPick<'_>,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        tile_x: i32,
        tile_z: i32,
        ground: &Ground,
    ) -> Result<(), RenderLimit> {
        if pix.capture.is_some() {
            let cam = self.scene_cam();
            let mut capture = TakenCapture::new(pix);
            let (pix, mesh) = capture.parts();
            return emit_ground(pick, pix, mesh, &cam, ground, tile_x, tile_z);
        }
        let (sin_eye_pitch, cos_eye_pitch) = (self.camera_sin_x, self.camera_cos_x);
        let (sin_eye_yaw, cos_eye_yaw) = (self.camera_sin_y, self.camera_cos_y);
        let mut vertex_count = ground.vertices();

        for i in 0..vertex_count {
            let mut x = ground.vertex_x[i] - self.cx;
            let mut y = ground.vertex_y[i] - self.cy;
            let mut z = ground.vertex_z[i] - self.cz;

            let mut tmp = (z
                .wrapping_mul(sin_eye_yaw)
                .wrapping_add(x.wrapping_mul(cos_eye_yaw)))
                >> 16;
            z = (z
                .wrapping_mul(cos_eye_yaw)
                .wrapping_sub(x.wrapping_mul(sin_eye_yaw)))
                >> 16;
            x = tmp;

            tmp = (y
                .wrapping_mul(cos_eye_pitch)
                .wrapping_sub(z.wrapping_mul(sin_eye_pitch)))
                >> 16;
            z = (y
                .wrapping_mul(sin_eye_pitch)
                .wrapping_add(z.wrapping_mul(cos_eye_pitch)))
                >> 16;
            y = tmp;

            if z < 50 {
                return Ok(());
            }

            if ground.face_texture.is_some() {
                if let Some(slot) = self.ground_draw_texture_vertex_x.get_mut(i) {
                    *slot = x;
                }
                if let Some(slot) = self.ground_draw_texture_vertex_y.get_mut(i) {
                    *slot = y;
                }
                if let Some(slot) = self.ground_draw_texture_vertex_z.get_mut(i) {
                    *slot = z;
                }
            }

            if let Some(slot) = self.ground_draw_vertex_x.get_mut(i) {
                *slot = pix.origin_x + x.wrapping_shl(9).checked_div(z).unwrap_or(0);
            }
            if let Some(slot) = self.ground_draw_vertex_y.get_mut(i) {
                *slot = pix.origin_y + y.wrapping_shl(9).checked_div(z).unwrap_or(0);
            }
        }

        pix.trans = 0;

        vertex_count = ground.faces();
        for v in 0..vertex_count {
            let a = ground.face_vertex_a[v] as usize;
            let b = ground.face_vertex_b[v] as usize;
            let c = ground.face_vertex_c[v] as usize;

            let (Some(&x0), Some(&x1), Some(&x2)) = (
                self.ground_draw_vertex_x.get(a),
                self.ground_draw_vertex_x.get(b),
                self.ground_draw_vertex_x.get(c),
            ) else {
                continue;
            };
            let (Some(&y0), Some(&y1), Some(&y2)) = (
                self.ground_draw_vertex_y.get(a),
                self.ground_draw_vertex_y.get(b),
                self.ground_draw_vertex_y.get(c),
            ) else {
                continue;
            };

            if wrapping_cross(
                x0.wrapping_sub(x1),
                y2.wrapping_sub(y1),
                y0.wrapping_sub(y1),
                x2.wrapping_sub(x1),
            ) > 0
            {
                pix.hclip = x0 < 0
                    || x1 < 0
                    || x2 < 0
                    || x0 > surface.size_x
                    || x1 > surface.size_x
                    || x2 > surface.size_x;

                if pick.click
                    && inside_triangle(pick.click_x, pick.click_y, [y0, y1, y2], [x0, x1, x2])
                {
                    *pick.ground_x = tile_x;
                    *pick.ground_z = tile_z;
                }

                let face_texture = ground.face_texture.as_ref().and_then(|t| t.get(v)).copied();
                let textured = match face_texture {
                    Some(t) if t != -1 => Some(t),
                    _ => None,
                };
                let colour_a = ground.face_colour_a.get(v).copied().unwrap_or(0);
                let colour_b = ground.face_colour_b.get(v).copied().unwrap_or(0);
                let colour_c = ground.face_colour_c.get(v).copied().unwrap_or(0);

                if let Some(tex) = textured {
                    if !pix.low_mem {
                        if ground.flat {
                            pix.texture_triangle(
                                surface,
                                [x0, x1, x2],
                                [y0, y1, y2],
                                [colour_a, colour_b, colour_c],
                                TextureSpace {
                                    x: [
                                        self.ground_draw_texture_vertex_x[0],
                                        self.ground_draw_texture_vertex_x[1],
                                        self.ground_draw_texture_vertex_x[3],
                                    ],
                                    y: [
                                        self.ground_draw_texture_vertex_y[0],
                                        self.ground_draw_texture_vertex_y[1],
                                        self.ground_draw_texture_vertex_y[3],
                                    ],
                                    z: [
                                        self.ground_draw_texture_vertex_z[0],
                                        self.ground_draw_texture_vertex_z[1],
                                        self.ground_draw_texture_vertex_z[3],
                                    ],
                                },
                                tex,
                            );
                        } else {
                            pix.texture_triangle(
                                surface,
                                [x0, x1, x2],
                                [y0, y1, y2],
                                [colour_a, colour_b, colour_c],
                                TextureSpace {
                                    x: [
                                        self.ground_draw_texture_vertex_x[a],
                                        self.ground_draw_texture_vertex_x[b],
                                        self.ground_draw_texture_vertex_x[c],
                                    ],
                                    y: [
                                        self.ground_draw_texture_vertex_y[a],
                                        self.ground_draw_texture_vertex_y[b],
                                        self.ground_draw_texture_vertex_y[c],
                                    ],
                                    z: [
                                        self.ground_draw_texture_vertex_z[a],
                                        self.ground_draw_texture_vertex_z[b],
                                        self.ground_draw_texture_vertex_z[c],
                                    ],
                                },
                                tex,
                            );
                        }
                    } else {
                        let texture_average =
                            TEXTURE_AVERAGE.get(tex as usize).copied().unwrap_or(41);
                        pix.gouraud_triangle(
                            surface,
                            [x0, x1, x2],
                            [y0, y1, y2],
                            [
                                get_table(texture_average, colour_a),
                                get_table(texture_average, colour_b),
                                get_table(texture_average, colour_c),
                            ],
                        );
                    }
                } else if colour_a != 12345678 {
                    pix.gouraud_triangle(
                        surface,
                        [x0, x1, x2],
                        [y0, y1, y2],
                        [colour_a, colour_b, colour_c],
                    );
                }
            }
        }
        Ok(())
    }

    /// `groundOccluded(level, x, z)` from client-ts 2189-2215.
    fn ground_occluded(&mut self, world: &mut World, level: i32, x: i32, z: i32) -> bool {
        let stride_z = world.max_tile_z + 1;
        let stride_x = world.max_tile_x + 1;
        let index = (level * stride_x + x) * stride_z + z;
        let cycle = self
            .occlusion_cycle
            .get(index as usize)
            .copied()
            .unwrap_or(0);
        if cycle == -self.cycle_no {
            false
        } else if cycle == self.cycle_no {
            true
        } else {
            let sx = x << 7;
            let sz = z << 7;
            if self.occluded(world, sx + 1, ground_h(world, level, x, z), sz + 1)
                && self.occluded(
                    world,
                    sx + 128 - 1,
                    ground_h(world, level, x + 1, z),
                    sz + 1,
                )
                && self.occluded(
                    world,
                    sx + 128 - 1,
                    ground_h(world, level, x + 1, z + 1),
                    sz + 128 - 1,
                )
                && self.occluded(
                    world,
                    sx + 1,
                    ground_h(world, level, x, z + 1),
                    sz + 128 - 1,
                )
            {
                if let Some(slot) = self.occlusion_cycle.get_mut(index as usize) {
                    *slot = self.cycle_no;
                }
                true
            } else {
                if let Some(slot) = self.occlusion_cycle.get_mut(index as usize) {
                    *slot = -self.cycle_no;
                }
                false
            }
        }
    }

    /// `wallOccluded(level, x, z, type)` from client-ts 2216-2310.
    fn wall_occluded(
        &mut self,
        world: &mut World,
        level: i32,
        x: i32,
        z: i32,
        r#type: i32,
    ) -> bool {
        if !self.ground_occluded(world, level, x, z) {
            return false;
        }

        let scene_x = x << 7;
        let scene_z = z << 7;
        let scene_y = ground_h(world, level, x, z) - 1;
        let y0 = scene_y - 120;
        let y1 = scene_y - 230;
        let y2 = scene_y - 238;
        if r#type < 16 {
            if r#type == 1 {
                if scene_x > self.cx {
                    if !self.occluded(world, scene_x, scene_y, scene_z) {
                        return false;
                    }
                    if !self.occluded(world, scene_x, scene_y, scene_z + 128) {
                        return false;
                    }
                }
                if level > 0 {
                    if !self.occluded(world, scene_x, y0, scene_z) {
                        return false;
                    }
                    if !self.occluded(world, scene_x, y0, scene_z + 128) {
                        return false;
                    }
                }
                if !self.occluded(world, scene_x, y1, scene_z) {
                    return false;
                }
                return self.occluded(world, scene_x, y1, scene_z + 128);
            }
            if r#type == 2 {
                if scene_z < self.cz {
                    if !self.occluded(world, scene_x, scene_y, scene_z + 128) {
                        return false;
                    }
                    if !self.occluded(world, scene_x + 128, scene_y, scene_z + 128) {
                        return false;
                    }
                }
                if level > 0 {
                    if !self.occluded(world, scene_x, y0, scene_z + 128) {
                        return false;
                    }
                    if !self.occluded(world, scene_x + 128, y0, scene_z + 128) {
                        return false;
                    }
                }
                if !self.occluded(world, scene_x, y1, scene_z + 128) {
                    return false;
                }
                return self.occluded(world, scene_x + 128, y1, scene_z + 128);
            }
            if r#type == 4 {
                if scene_x < self.cx {
                    if !self.occluded(world, scene_x + 128, scene_y, scene_z) {
                        return false;
                    }
                    if !self.occluded(world, scene_x + 128, scene_y, scene_z + 128) {
                        return false;
                    }
                }
                if level > 0 {
                    if !self.occluded(world, scene_x + 128, y0, scene_z) {
                        return false;
                    }
                    if !self.occluded(world, scene_x + 128, y0, scene_z + 128) {
                        return false;
                    }
                }
                if !self.occluded(world, scene_x + 128, y1, scene_z) {
                    return false;
                }
                return self.occluded(world, scene_x + 128, y1, scene_z + 128);
            }
            if r#type == 8 {
                if scene_z > self.cz {
                    if !self.occluded(world, scene_x, scene_y, scene_z) {
                        return false;
                    }
                    if !self.occluded(world, scene_x + 128, scene_y, scene_z) {
                        return false;
                    }
                }
                if level > 0 {
                    if !self.occluded(world, scene_x, y0, scene_z) {
                        return false;
                    }
                    if !self.occluded(world, scene_x + 128, y0, scene_z) {
                        return false;
                    }
                }
                if !self.occluded(world, scene_x, y1, scene_z) {
                    return false;
                }
                return self.occluded(world, scene_x + 128, y1, scene_z);
            }
        }

        if !self.occluded(world, scene_x + 64, y2, scene_z + 64) {
            return false;
        } else if r#type == 16 {
            return self.occluded(world, scene_x, y1, scene_z + 128);
        } else if r#type == 32 {
            return self.occluded(world, scene_x + 128, y1, scene_z + 128);
        } else if r#type == 64 {
            return self.occluded(world, scene_x + 128, y1, scene_z);
        } else if r#type == 128 {
            return self.occluded(world, scene_x, y1, scene_z);
        }

        // TS `console.warn('Warning unsupported wall type')`, then true.
        true
    }

    /// `spriteOccluded(level, tileX, tileZ, y)` from client-ts 2311-2328.
    fn sprite_occluded(
        &mut self,
        world: &mut World,
        level: i32,
        tile_x: i32,
        tile_z: i32,
        y: i32,
    ) -> bool {
        if self.ground_occluded(world, level, tile_x, tile_z) {
            let x = tile_x << 7;
            let z = tile_z << 7;
            return self.occluded(
                world,
                x + 1,
                ground_h(world, level, tile_x, tile_z) - y,
                z + 1,
            ) && self.occluded(
                world,
                x + 128 - 1,
                ground_h(world, level, tile_x + 1, tile_z) - y,
                z + 1,
            ) && self.occluded(
                world,
                x + 128 - 1,
                ground_h(world, level, tile_x + 1, tile_z + 1) - y,
                z + 128 - 1,
            ) && self.occluded(
                world,
                x + 1,
                ground_h(world, level, tile_x, tile_z + 1) - y,
                z + 128 - 1,
            );
        }
        false
    }

    /// `spriteOccluded2(level, minX, maxX, minZ, maxZ, y)` from client-ts
    /// 2329-2373; `bounds` is the sprite's inclusive `(minX, maxX, minZ,
    /// maxZ)` tile span. The TS `z` local holds the min-x scene coordinate;
    /// kept verbatim.
    fn sprite_occluded2(
        &mut self,
        world: &mut World,
        level: i32,
        bounds: (i32, i32, i32, i32),
        y: i32,
    ) -> bool {
        let (min_x, max_x, min_z, max_z) = bounds;
        let x: i32;
        let z: i32;
        if min_x != max_x || min_z != max_z {
            for x0 in min_x..=max_x {
                for z0 in min_z..=max_z {
                    if self.occ_cycle(world, level, x0, z0) == -self.cycle_no {
                        return false;
                    }
                }
            }

            z = (min_x << 7) + 1;
            let z0 = (min_z << 7) + 2;
            let y0 = ground_h(world, level, min_x, min_z) - y;
            if !self.occluded(world, z, y0, z0) {
                return false;
            }

            let x1 = (max_x << 7) - 1;
            if !self.occluded(world, x1, y0, z0) {
                return false;
            }

            let z1 = (max_z << 7) - 1;
            if !self.occluded(world, z, y0, z1) {
                return false;
            } else {
                return self.occluded(world, x1, y0, z1);
            }
        } else if self.ground_occluded(world, level, min_x, min_z) {
            x = min_x << 7;
            z = min_z << 7;
            return self.occluded(
                world,
                x + 1,
                ground_h(world, level, min_x, min_z) - y,
                z + 1,
            ) && self.occluded(
                world,
                x + 128 - 1,
                ground_h(world, level, min_x + 1, min_z) - y,
                z + 1,
            ) && self.occluded(
                world,
                x + 128 - 1,
                ground_h(world, level, min_x + 1, min_z + 1) - y,
                z + 128 - 1,
            ) && self.occluded(
                world,
                x + 1,
                ground_h(world, level, min_x, min_z + 1) - y,
                z + 128 - 1,
            );
        }
        false
    }

    /// `occlusionCycle[level][x][z]` read (guarded; TS typed-array OOB is 0).
    fn occ_cycle(&self, world: &World, level: i32, x: i32, z: i32) -> i32 {
        let stride_z = world.max_tile_z + 1;
        let stride_x = world.max_tile_x + 1;
        let index = (level * stride_x + x) * stride_z + z;
        self.occlusion_cycle
            .get(index as usize)
            .copied()
            .unwrap_or(0)
    }

    /// `occluded(x, y, z)` from client-ts 2374-2442: test a point against
    /// every active occluder frustum.
    fn occluded(&self, world: &World, x: i32, y: i32, z: i32) -> bool {
        for i in 0..self.num_active_occluders as usize {
            let Some(occluder_index) = self.active_occluders.get(i).copied().flatten() else {
                continue;
            };
            let Some(occluder) = world.occluders.get(occluder_index).and_then(|o| o.as_ref())
            else {
                continue;
            };

            if occluder.mode == 1 {
                let dx = occluder.min_x - x;
                if dx > 0 {
                    let min_z = occluder.min_z + ((occluder.min_delta_z.wrapping_mul(dx)) >> 8);
                    let max_z = occluder.max_z + ((occluder.max_delta_z.wrapping_mul(dx)) >> 8);
                    let min_y = occluder.min_y + ((occluder.min_delta_y.wrapping_mul(dx)) >> 8);
                    let max_y = occluder.max_y + ((occluder.max_delta_y.wrapping_mul(dx)) >> 8);
                    if z >= min_z && z <= max_z && y >= min_y && y <= max_y {
                        return true;
                    }
                }
            } else if occluder.mode == 2 {
                let dx = x - occluder.min_x;
                if dx > 0 {
                    let min_z = occluder.min_z + ((occluder.min_delta_z.wrapping_mul(dx)) >> 8);
                    let max_z = occluder.max_z + ((occluder.max_delta_z.wrapping_mul(dx)) >> 8);
                    let min_y = occluder.min_y + ((occluder.min_delta_y.wrapping_mul(dx)) >> 8);
                    let max_y = occluder.max_y + ((occluder.max_delta_y.wrapping_mul(dx)) >> 8);
                    if z >= min_z && z <= max_z && y >= min_y && y <= max_y {
                        return true;
                    }
                }
            } else if occluder.mode == 3 {
                let dz = occluder.min_z - z;
                if dz > 0 {
                    let min_x = occluder.min_x + ((occluder.min_delta_x.wrapping_mul(dz)) >> 8);
                    let max_x = occluder.max_x + ((occluder.max_delta_x.wrapping_mul(dz)) >> 8);
                    let min_y = occluder.min_y + ((occluder.min_delta_y.wrapping_mul(dz)) >> 8);
                    let max_y = occluder.max_y + ((occluder.max_delta_y.wrapping_mul(dz)) >> 8);
                    if x >= min_x && x <= max_x && y >= min_y && y <= max_y {
                        return true;
                    }
                }
            } else if occluder.mode == 4 {
                let dz = z - occluder.min_z;
                if dz > 0 {
                    let min_x = occluder.min_x + ((occluder.min_delta_x.wrapping_mul(dz)) >> 8);
                    let max_x = occluder.max_x + ((occluder.max_delta_x.wrapping_mul(dz)) >> 8);
                    let min_y = occluder.min_y + ((occluder.min_delta_y.wrapping_mul(dz)) >> 8);
                    let max_y = occluder.max_y + ((occluder.max_delta_y.wrapping_mul(dz)) >> 8);
                    if x >= min_x && x <= max_x && y >= min_y && y <= max_y {
                        return true;
                    }
                }
            } else if occluder.mode == 5 {
                let dy = y - occluder.min_y;
                if dy > 0 {
                    let min_x = occluder.min_x + ((occluder.min_delta_x.wrapping_mul(dy)) >> 8);
                    let max_x = occluder.max_x + ((occluder.max_delta_x.wrapping_mul(dy)) >> 8);
                    let min_z = occluder.min_z + ((occluder.min_delta_z.wrapping_mul(dy)) >> 8);
                    let max_z = occluder.max_z + ((occluder.max_delta_z.wrapping_mul(dy)) >> 8);
                    if x >= min_x && x <= max_x && z >= min_z && z <= max_z {
                        return true;
                    }
                }
            }
        }
        false
    }
}

impl Default for RenderWorld {
    fn default() -> Self {
        Self::new()
    }
}

/// `World.visBackingDirty[x][z]` read (TS `null` reads false everywhere).
fn vis_backing_at(world: &RenderWorld, dx: i32, dz: i32) -> bool {
    let Some(row) = world.vis_backing_dirty else {
        return false;
    };
    let index = row + dx as usize * 51 + dz as usize;
    world.vis_backing.get(index).copied().unwrap_or(false)
}

/// `World.insideTriangle(x, y, y0, y1, y2, x0, x1, x2)` from client-ts
/// 2443-2461, with the vertex coordinates grouped as `[y0, y1, y2]` and
/// `[x0, x1, x2]`. i64 cross products (screen coordinates can reach ±335k,
/// so the products overflow i32).
fn inside_triangle(x: i32, y: i32, ys: [i32; 3], xs: [i32; 3]) -> bool {
    let [y0, y1, y2] = ys;
    let [x0, x1, x2] = xs;
    if (y < y0 && y < y1 && y < y2)
        || (y > y0 && y > y1 && y > y2)
        || (x < x0 && x < x1 && x < x2)
        || (x > x0 && x > x1 && x > x2)
    {
        return false;
    }

    let cross_product_01 = (y as i64 - y0 as i64) * (x1 as i64 - x0 as i64)
        - (x as i64 - x0 as i64) * (y1 as i64 - y0 as i64);
    let cross_product_20 = (y as i64 - y2 as i64) * (x0 as i64 - x2 as i64)
        - (x as i64 - x2 as i64) * (y0 as i64 - y2 as i64);
    let cross_product_12 = (y as i64 - y1 as i64) * (x2 as i64 - x1 as i64)
        - (x as i64 - x1 as i64) * (y2 as i64 - y1 as i64);
    cross_product_01 * cross_product_12 > 0 && cross_product_12 * cross_product_20 > 0
}

/// `World.getTable(hsl, lightness)` from client-ts 2462-2474.
fn get_table(hsl: i32, lightness: i32) -> i32 {
    let inv_lightness = 127 - lightness;
    let lightness = ((inv_lightness * (hsl & 0x7f)) / 160).clamp(2, 126);
    (hsl & 0xff80) + lightness
}

/// The per-frame camera the captured ground passes project with (the
/// `prepare_scene` fixed-point trig + eye).
#[derive(Clone, Copy)]
struct SceneCam {
    eye_x: i32,
    eye_y: i32,
    eye_z: i32,
    sin_pitch: i32,
    cos_pitch: i32,
    sin_yaw: i32,
    cos_yaw: i32,
}

/// One lossless 16-byte scene vertex, in the capture's painter order.
///
/// Captured camera-space coordinates must fit `[-32768, 32767]`.
/// Construction checks that range in every build before narrowing. An
/// out-of-range coordinate returns a typed render fault, not a wrapped vertex.
/// Decoded model-space coordinates and texture coordinates have separate domains.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GpuVertex {
    xyz: [i16; 3],
    shade: u16,
    uv: [i16; 2],
    attributes: u32,
}

const _: [(); 16] = [(); std::mem::size_of::<GpuVertex>()];
const _: [(); 0] = [(); std::mem::offset_of!(GpuVertex, xyz)];
const _: [(); 6] = [(); std::mem::offset_of!(GpuVertex, shade)];
const _: [(); 8] = [(); std::mem::offset_of!(GpuVertex, uv)];
const _: [(); 12] = [(); std::mem::offset_of!(GpuVertex, attributes)];

impl GpuVertex {
    /// A near-clipped polygon shares hclip across both emitted triangles.
    const POLYGON_HCLIP: u32 = 1 << 14;

    /// Integral camera-space position, before the shader's exact f32 conversion.
    pub fn position(&self) -> [i32; 3] {
        [
            i32::from(self.xyz[0]),
            i32::from(self.xyz[1]),
            i32::from(self.xyz[2]),
        ]
    }

    /// Raw colour-table index or textured-face brightness.
    pub fn shade(&self) -> u16 {
        self.shade
    }

    /// Opacity: 255 is opaque.
    pub fn alpha(&self) -> u8 {
        self.attributes as u8
    }

    /// Signed texture coordinates in the capture's existing ×256 units.
    pub fn texture_uv(&self) -> [i16; 2] {
        self.uv
    }

    /// Texture layer plus one; zero denotes an untextured face.
    pub fn texture_id_plus_one(&self) -> u8 {
        ((self.attributes >> 8) & 0x3f) as u8
    }

    /// The CPU clipper's horizontal-clip decision for the entire polygon.
    pub fn polygon_hclip(&self) -> bool {
        self.attributes & Self::POLYGON_HCLIP != 0
    }

    /// A flat face keeps the same low 16 shade bits as the CPU colour table.
    pub(super) fn new(
        x: i32,
        y: i32,
        z: i32,
        shade: i32,
        alpha: u8,
    ) -> Result<GpuVertex, RenderLimit> {
        Self::textured([x, y, z], [0, 0], shade, alpha, 0)
    }

    /// A camera-space `[x, y, z]` position with its `[u, v]` texture
    /// coordinates. Texture coordinates retain their existing low-16-bit
    /// wrapping; positions must fit the compact signed-16-bit fields.
    fn textured(
        position: [i32; 3],
        uv: [u32; 2],
        shade: i32,
        alpha: u8,
        tex_id_plus_1: u32,
    ) -> Result<GpuVertex, RenderLimit> {
        let [x, y, z] = position;
        let [u, v] = uv;
        let xyz = [
            checked_vertex_coordinate(x)?,
            checked_vertex_coordinate(y)?,
            checked_vertex_coordinate(z)?,
        ];
        debug_assert!(tex_id_plus_1 <= 50);
        Ok(GpuVertex {
            xyz,
            shade: shade as u16,
            uv: [u as i16, v as i16],
            attributes: u32::from(alpha) | (tex_id_plus_1 << 8),
        })
    }
}

fn checked_vertex_coordinate(value: i32) -> Result<i16, RenderLimit> {
    i16::try_from(value).map_err(|_| {
        let maximum = if value < 0 {
            i16::MIN.unsigned_abs() as usize
        } else {
            i16::MAX as usize
        };
        RenderLimit::new(
            RenderResource::VertexCoordinates,
            value.unsigned_abs() as usize,
            maximum,
        )
    })
}

/// The GPU scene mesh: every captured triangle in the painter's draw order
/// (`RenderWorld::capture_scene`). Drawn front to back of the list with no
/// depth test, so it composes exactly like the CPU raster.
#[derive(Default)]
pub struct SceneMesh {
    vertices: Vec<GpuVertex>,
    budget: Option<ByteBudget>,
    charge: Option<BudgetCharge>,
}

impl SceneMesh {
    fn prepare_budget(&mut self) -> Result<(), RenderLimit> {
        let budget = RenderBudget::current_resource(RenderResource::Capture);
        let unchanged = match (&self.budget, &budget) {
            (Some(old), Some(new)) => old.same_budget(new),
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            self.vertices = Vec::new();
            self.charge = None;
        }
        self.budget = budget;
        if self.budget.is_some() {
            reserve_vec(
                &mut self.vertices,
                0,
                &mut self.charge,
                self.budget.as_ref(),
            )?;
        }
        Ok(())
    }

    /// Retained capture payload, distinct from GPU vertex storage.
    pub fn retained_bytes(&self) -> usize {
        self.vertices.capacity() * std::mem::size_of::<GpuVertex>()
    }

    /// Texture layers referenced by the mesh submitted for this paint.
    /// This is deliberately a fixed-size set: it neither consumes/copies
    /// the mesh nor materializes CPU texels. Presence establishes submitted
    /// textured geometry, not that rasterization produced a visible fragment.
    pub(crate) fn sampled_texture_ids(&self) -> [bool; 50] {
        let mut sampled = [false; 50];
        for vertex in &self.vertices {
            let id_plus_one = usize::from(vertex.texture_id_plus_one());
            if (1..=50).contains(&id_plus_one) {
                sampled[id_plus_one - 1] = true;
            }
        }
        sampled
    }

    /// The triangle list in draw order (three vertices per triangle).
    pub fn vertices(&self) -> &[GpuVertex] {
        &self.vertices
    }

    /// Empty the list, keeping its allocation for the next frame.
    pub fn clear(&mut self) {
        self.vertices.clear();
    }

    fn push(&mut self, v0: GpuVertex, v1: GpuVertex, v2: GpuVertex) -> Result<(), RenderLimit> {
        if self.budget.is_some() && self.vertices.capacity() - self.vertices.len() < 3 {
            reserve_vec(
                &mut self.vertices,
                3,
                &mut self.charge,
                self.budget.as_ref(),
            )?;
        }
        self.vertices.extend([v0, v1, v2]);
        Ok(())
    }
}

struct CaptureWorldScope<'a> {
    render: &'a mut RenderWorld,
    world: &'a mut World,
}

impl Drop for CaptureWorldScope<'_> {
    fn drop(&mut self) {
        self.render.remove_sprites(self.world);
    }
}

/// Bind a caller-owned mesh only for this capture invocation.
struct SceneCaptureScope<'a> {
    pix: &'a mut Pix3DDraw,
    target: &'a mut SceneMesh,
    previous: Option<SceneMesh>,
}

impl<'a> SceneCaptureScope<'a> {
    fn new(pix: &'a mut Pix3DDraw, target: &'a mut SceneMesh) -> Self {
        let previous = pix.capture.replace(std::mem::take(target));
        Self {
            pix,
            target,
            previous,
        }
    }

    fn pix(&mut self) -> &mut Pix3DDraw {
        self.pix
    }
}

impl Drop for SceneCaptureScope<'_> {
    fn drop(&mut self) {
        *self.target = self.pix.capture.take().expect("capture remains bound");
        self.pix.capture = self.previous.take();
    }
}

/// Temporarily separate capture storage from Pix3D's remaining draw state.
struct TakenCapture<'a> {
    pix: &'a mut Pix3DDraw,
    mesh: Option<SceneMesh>,
}

impl<'a> TakenCapture<'a> {
    fn new(pix: &'a mut Pix3DDraw) -> Self {
        let mesh = pix.capture.take();
        Self { pix, mesh }
    }

    fn parts(&mut self) -> (&mut Pix3DDraw, &mut SceneMesh) {
        (self.pix, self.mesh.as_mut().expect("capture was bound"))
    }
}

impl Drop for TakenCapture<'_> {
    fn drop(&mut self) {
        self.pix.capture = self.mesh.take();
    }
}

/// RuneLite `computeFaceUvs` (model space): project the face's three actual
/// vertices (`face` = `[a, b, c]`) onto the texture triangle's plane
/// (`texture` = `[t_a, t_b, t_c]`) and return each vertex's texture
/// coordinate as signed fixed-point (texture units × 256; 0..256 spans the
/// texture once). `point_x/y/z` are the model's local vertex positions,
/// before any camera or entity transform.
fn compute_face_uvs(
    point_x: &[i32],
    point_y: &[i32],
    point_z: &[i32],
    face: [usize; 3],
    texture: [usize; 3],
) -> ([u32; 3], [u32; 3]) {
    let [a, b, c] = face;
    let [t_a, t_b, t_c] = texture;
    let v1x = point_x[t_a] as f32;
    let v1y = point_y[t_a] as f32;
    let v1z = point_z[t_a] as f32;
    let v2x = point_x[t_b] as f32 - v1x;
    let v2y = point_y[t_b] as f32 - v1y;
    let v2z = point_z[t_b] as f32 - v1z;
    let v3x = point_x[t_c] as f32 - v1x;
    let v3y = point_y[t_c] as f32 - v1y;
    let v3z = point_z[t_c] as f32 - v1z;

    let v4x = point_x[a] as f32 - v1x;
    let v4y = point_y[a] as f32 - v1y;
    let v4z = point_z[a] as f32 - v1z;
    let v5x = point_x[b] as f32 - v1x;
    let v5y = point_y[b] as f32 - v1y;
    let v5z = point_z[b] as f32 - v1z;
    let v6x = point_x[c] as f32 - v1x;
    let v6y = point_y[c] as f32 - v1y;
    let v6z = point_z[c] as f32 - v1z;

    let v7x = v2y * v3z - v2z * v3y;
    let v7y = v2z * v3x - v2x * v3z;
    let v7z = v2x * v3y - v2y * v3x;

    let mut v8x = v3y * v7z - v3z * v7y;
    let mut v8y = v3z * v7x - v3x * v7z;
    let mut v8z = v3x * v7y - v3y * v7x;

    let f = 1.0 / (v8x * v2x + v8y * v2y + v8z * v2z);
    let u0 = (v8x * v4x + v8y * v4y + v8z * v4z) * f;
    let u1 = (v8x * v5x + v8y * v5y + v8z * v5z) * f;
    let u2 = (v8x * v6x + v8y * v6y + v8z * v6z) * f;

    v8x = v2y * v7z - v2z * v7y;
    v8y = v2z * v7x - v2x * v7z;
    v8z = v2x * v7y - v2y * v7x;

    let f = 1.0 / (v8x * v3x + v8y * v3y + v8z * v3z);
    let v0 = (v8x * v4x + v8y * v4y + v8z * v4z) * f;
    let v1 = (v8x * v5x + v8y * v5y + v8z * v5z) * f;
    let v2 = (v8x * v6x + v8y * v6y + v8z * v6z) * f;

    // RuneLite `computeFaceUvs` stores `(int)(u * 256)` unclamped; the
    // sampler clamps U and wraps V per fragment. Keep the sign: faces often
    // start a hair below zero, and the vertex format carries 16 bits.
    let pack = |x: f32| ((x * 256.0) as i32).clamp(i16::MIN as i32, i16::MAX as i32) as u32;
    (
        [pack(u0), pack(u1), pack(u2)],
        [pack(v0), pack(v1), pack(v2)],
    )
}

/// One camera-space face vertex plus the per-vertex attributes that must be
/// interpolated when a face is clipped against the near plane (z = 50).
#[derive(Clone, Copy)]
struct ClipVertex {
    x: i32,
    y: i32,
    z: i32,
    shade: i32,
    u: u32,
    v: u32,
}

/// Clip a triangle against the near plane `z = 50` exactly like the CPU's
/// `render3_z_clip`: process A, then B, then C; for each vertex keep it when
/// in front, otherwise push the intersections with the *other* in-front
/// vertices (for A: C then B; for B: A then C; for C: B then A). The output
/// order matters — the winding test and the triangle fan consume it — so a
/// Sutherland–Hodgman traversal with a different order would flip the
/// winding and intermittently drop the face as the camera pans.
fn clip_near_plane(verts: [ClipVertex; 3], out: &mut [ClipVertex; 4]) -> usize {
    let [a, b, c] = verts;
    let mut len = 0;
    let mut push = |vertex| {
        out[len] = vertex;
        len += 1;
    };
    if a.z >= 50 {
        push(a);
    } else {
        if c.z >= 50 {
            push(clip_near_intersection(c, a));
        }
        if b.z >= 50 {
            push(clip_near_intersection(b, a));
        }
    }
    if b.z >= 50 {
        push(b);
    } else {
        if a.z >= 50 {
            push(clip_near_intersection(a, b));
        }
        if c.z >= 50 {
            push(clip_near_intersection(c, b));
        }
    }
    if c.z >= 50 {
        push(c);
    } else {
        if b.z >= 50 {
            push(clip_near_intersection(b, c));
        }
        if a.z >= 50 {
            push(clip_near_intersection(a, c));
        }
    }
    len
}

/// The point where the `outside → inside` edge crosses `z = 50`, with all
/// interpolated attributes. `t = (50 - zOutside) * 65536 / (zInside - zOutside)`,
/// then each value is `outside + (inside - outside) * t >> 16`.
fn clip_near_intersection(inside: ClipVertex, outside: ClipVertex) -> ClipVertex {
    let dz = (inside.z - outside.z).max(1) as i64;
    let t = (50 - outside.z) as i64 * 65536 / dz;
    let lerp = |a: i32, b: i32| -> i32 {
        let a = a as i64;
        let b = b as i64;
        (a + (((b - a) * t) >> 16)) as i32
    };
    ClipVertex {
        x: lerp(outside.x, inside.x),
        y: lerp(outside.y, inside.y),
        z: 50,
        shade: lerp(outside.shade, inside.shade),
        u: lerp(outside.u as i32, inside.u as i32) as u32,
        v: lerp(outside.v as i32, inside.v as i32) as u32,
    }
}

/// `render2`/`render3_z_clip`'s winding test on the first three screen-space
/// vertices of a (possibly clipped) polygon: keep `cross > 0`.
fn face_winding_passes(pix: &Pix3DDraw, clipped: &[ClipVertex]) -> bool {
    let sx = |v: &ClipVertex| pix.origin_x + v.x.wrapping_shl(9).wrapping_div(v.z);
    let sy = |v: &ClipVertex| pix.origin_y + v.y.wrapping_shl(9).wrapping_div(v.z);
    let (x0, y0) = (sx(&clipped[0]), sy(&clipped[0]));
    let (x1, y1) = (sx(&clipped[1]), sy(&clipped[1]));
    let (x2, y2) = (sx(&clipped[2]), sy(&clipped[2]));
    wrapping_cross(x0 - x1, y2 - y1, y0 - y1, x2 - x1) > 0
}

/// `render3` for the wgpu capture: one model face at its place in the
/// painter order, from the view-space vertices `world_render` computed
/// (`abc` are the face's vertex indices, `view` their camera-space
/// positions). Shades follow `render3` (per-vertex for types 0/2, the
/// flat `faceColourA` for 1/3); translucency is the face alpha; textured
/// faces carry RuneLite's model-space UVs. A face crossing the near plane
/// is clipped and winding-tested like `render3ZClip`; the others already
/// passed `render2`'s winding test.
pub(crate) fn capture_model_face(
    model: &Model,
    face: usize,
    abc: [i32; 3],
    view: [(i32, i32, i32); 3],
    pix: &mut Pix3DDraw,
) -> Result<(), RenderLimit> {
    let (Some(fca), Some(fcb), Some(fcc)) = (
        &model.face_colour_a,
        &model.face_colour_b,
        &model.face_colour_c,
    ) else {
        return Ok(());
    };
    let render_type = model
        .face_render_type
        .as_ref()
        .and_then(|rt| rt.get(face))
        .copied()
        .unwrap_or(0);
    let r#type = render_type & 0x3;
    let (shade_a, shade_b, shade_c) = if r#type == 1 || r#type == 3 {
        let shade = fca.get(face).copied().unwrap_or(0);
        (shade, shade, shade)
    } else {
        (
            fca.get(face).copied().unwrap_or(0),
            fcb.get(face).copied().unwrap_or(0),
            fcc.get(face).copied().unwrap_or(0),
        )
    };
    let trans = model
        .face_alpha
        .as_ref()
        .and_then(|a| a.get(face))
        .copied()
        .unwrap_or(0);
    let alpha = if trans == 0 {
        255
    } else {
        (256 - trans).clamp(0, 255) as u8
    };

    // Textured faces (`renderType & 0x3 == 2` or `3`): the texture id is
    // `faceColour[face]`; the three texture-mapping vertices
    // `faceTextureP/M/N[renderType >> 2]` define the texture plane. The
    // per-vertex UV is RuneLite's `computeFaceUvs` in model space.
    let textured = if r#type == 2 || r#type == 3 {
        let Some(&tex_id) = model.face_colour.as_ref().and_then(|c| c.get(face)) else {
            return Ok(());
        };
        // RuneLite-faithful (`ModelUploader` stores `faceTexture + 1` and
        // the shader samples the texture array with a clamped id): an
        // out-of-range id is clamped into the valid range, never dropped.
        let tex_id = tex_id.clamp(0, 49) as u32;
        let textured_face = (render_type >> 2) as usize;
        let [a, b, c] = abc.map(|v| v as usize);
        let (uvs, vvs) = match (
            &model.point_x,
            &model.point_y,
            &model.point_z,
            &model.face_texture_p,
            &model.face_texture_m,
            &model.face_texture_n,
        ) {
            (Some(px), Some(py), Some(pz), Some(tex_p), Some(tex_m), Some(tex_n)) => match (
                tex_p.get(textured_face),
                tex_m.get(textured_face),
                tex_n.get(textured_face),
            ) {
                (Some(&t_a), Some(&t_b), Some(&t_c)) => compute_face_uvs(
                    px,
                    py,
                    pz,
                    [a, b, c],
                    [t_a as usize, t_b as usize, t_c as usize],
                ),
                // An out-of-range texture vertex falls back to RuneLite
                // `computeFaceUvs`'s no-texture-face basis rather than
                // dropping the face.
                _ => ([0, 255, 0], [0, 0, 255]),
            },
            _ => ([0, 255, 0], [0, 0, 255]),
        };
        Some((tex_id + 1, uvs, vvs))
    } else {
        None
    };

    let shades = [shade_a, shade_b, shade_c];
    let verts: [ClipVertex; 3] = std::array::from_fn(|i| ClipVertex {
        x: view[i].0,
        y: view[i].1,
        z: view[i].2,
        shade: shades[i],
        u: textured.map_or(0, |(_, u, _)| u[i]),
        v: textured.map_or(0, |(_, _, v)| v[i]),
    });

    let near_clipped = verts.iter().any(|v| v.z < 50);
    let mut clipped = [verts[0]; 4];
    let clipped_len = if near_clipped {
        clip_near_plane(verts, &mut clipped)
    } else {
        clipped[..3].copy_from_slice(&verts);
        3
    };
    let clipped = &clipped[..clipped_len];
    if clipped.len() < 3 || (near_clipped && !face_winding_passes(pix, clipped)) {
        return Ok(());
    }
    // render3ZClip decides hclip for the entire clipped polygon, not for
    // each fan triangle. Keep that decision even if only the fourth point
    // is off screen; otherwise the first triangle uses the wrong stride.
    let polygon_hclip = textured.is_some()
        && near_clipped
        && clipped.iter().any(|v| {
            let x = pix.origin_x + v.x.wrapping_shl(9) / v.z;
            !(0..SCENE_VIEW_W).contains(&x)
        });
    let Some(mesh) = pix.capture.as_mut() else {
        return Ok(());
    };
    let vertex = |v: &ClipVertex| -> Result<GpuVertex, RenderLimit> {
        let mut vertex = match textured {
            Some((tex_id_plus_1, _, _)) => {
                GpuVertex::textured([v.x, v.y, v.z], [v.u, v.v], v.shade, alpha, tex_id_plus_1)?
            }
            None => GpuVertex::new(v.x, v.y, v.z, v.shade, alpha)?,
        };
        if polygon_hclip {
            vertex.attributes |= GpuVertex::POLYGON_HCLIP;
        }
        Ok(vertex)
    };
    for i in 1..clipped.len() - 1 {
        let v0 = vertex(&clipped[0])?;
        let v1 = vertex(&clipped[i])?;
        let v2 = vertex(&clipped[i + 1])?;
        mesh.push(v0, v1, v2)?;
    }
    Ok(())
}

/// The RuneLite projective UV: a point `p`'s (u, v) in the texture plane
/// spanned by basis `origin`/`b`/`c`, packed 0..255 like the CPU's
/// fixed-point texture coordinates (the `abs` mirrors the CPU's masked
/// texel wrap outside the parallelogram).
fn projective_uv(
    origin: (f32, f32, f32),
    b: (f32, f32, f32),
    c: (f32, f32, f32),
    p: (f32, f32, f32),
) -> (u32, u32) {
    let (ax, ay, az) = origin;
    let (bx, by, bz) = b;
    let (cx, cy, cz) = c;
    let (px, py, pz) = p;
    let (hx, hy, hz) = (cx - ax, cy - ay, cz - az);
    let (vx, vy, vz) = (bx - ax, by - ay, bz - az);
    let (dx, dy, dz) = (hy * vz - hz * vy, hz * vx - hx * vz, hx * vy - hy * vx);
    let (nux, nuy, nuz) = (az * vy - ay * vz, ax * vz - az * vx, ay * vx - ax * vy);
    let (nvx, nvy, nvz) = (hz * ay - hy * az, hx * az - hz * ax, hy * ax - hx * ay);
    let den = (dx * px + dy * py + dz * pz).max(1e-6);
    let u = (nux * px + nuy * py + nuz * pz) / den;
    let v = (nvx * px + nvy * py + nvz * pz) / den;
    let pack = |t: f32| (t.abs() * 256.0).clamp(0.0, 255.0) as u32;
    (pack(u), pack(v))
}

/// Mutable split-borrow of [`World`]'s ground-pick outputs so `render_ground`
/// and `emit_ground` can borrow `&Ground` directly from `world.squares` without
/// cloning the 260-byte `Ground` struct per visible tile every frame.
struct GroundPick<'a> {
    click: bool,
    click_x: i32,
    click_y: i32,
    ground_x: &'a mut i32,
    ground_z: &'a mut i32,
}

/// `renderGround` for the wgpu capture: transform the ground's vertices
/// to camera space, then mesh every face with its per-vertex colour-table
/// shades (textured ground samples the model atlas with the quad-corner
/// projective UV). Like the CPU pass, a ground with any vertex behind the
/// near plane is skipped whole. The ground click raycast is kept: the
/// sim's walk-dest pick reads `world.ground_x/z`.
fn emit_ground(
    pick: &mut GroundPick<'_>,
    pix: &mut Pix3DDraw,
    mesh: &mut SceneMesh,
    cam: &SceneCam,
    ground: &Ground,
    tile_x: i32,
    tile_z: i32,
) -> Result<(), RenderLimit> {
    // Camera-space vertices; a ground has at most six.
    let mut cam_x = [0i32; 6];
    let mut cam_y = [0i32; 6];
    let mut cam_z = [0i32; 6];
    let vertex_count = ground.vertices();
    for i in 0..vertex_count {
        let mut x = ground.vertex_x[i] - cam.eye_x;
        let mut y = ground.vertex_y[i] - cam.eye_y;
        let mut z = ground.vertex_z[i] - cam.eye_z;
        let tmp = (z
            .wrapping_mul(cam.sin_yaw)
            .wrapping_add(x.wrapping_mul(cam.cos_yaw)))
            >> 16;
        z = (z
            .wrapping_mul(cam.cos_yaw)
            .wrapping_sub(x.wrapping_mul(cam.sin_yaw)))
            >> 16;
        x = tmp;
        let tmp = (y
            .wrapping_mul(cam.cos_pitch)
            .wrapping_sub(z.wrapping_mul(cam.sin_pitch)))
            >> 16;
        z = (y
            .wrapping_mul(cam.sin_pitch)
            .wrapping_add(z.wrapping_mul(cam.cos_pitch)))
            >> 16;
        y = tmp;
        if z < 50 {
            return Ok(());
        }
        cam_x[i] = x;
        cam_y[i] = y;
        cam_z[i] = z;
    }

    let face_count = ground.faces();
    for f in 0..face_count {
        let a = ground.face_vertex_a[f] as usize;
        let b = ground.face_vertex_b[f] as usize;
        let c = ground.face_vertex_c[f] as usize;
        let (x0, y0, z0) = (cam_x[a], cam_y[a], cam_z[a]);
        let (x1, y1, z1) = (cam_x[b], cam_y[b], cam_z[b]);
        let (x2, y2, z2) = (cam_x[c], cam_y[c], cam_z[c]);
        let sx0 = pix.origin_x + x0.wrapping_shl(9).wrapping_div(z0);
        let sy0 = pix.origin_y + y0.wrapping_shl(9).wrapping_div(z0);
        let sx1 = pix.origin_x + x1.wrapping_shl(9).wrapping_div(z1);
        let sy1 = pix.origin_y + y1.wrapping_shl(9).wrapping_div(z1);
        let sx2 = pix.origin_x + x2.wrapping_shl(9).wrapping_div(z2);
        let sy2 = pix.origin_y + y2.wrapping_shl(9).wrapping_div(z2);
        if wrapping_cross(sx0 - sx1, sy2 - sy1, sy0 - sy1, sx2 - sx1) <= 0 {
            continue;
        }

        if pick.click
            && inside_triangle(pick.click_x, pick.click_y, [sy0, sy1, sy2], [sx0, sx1, sx2])
        {
            *pick.ground_x = tile_x;
            *pick.ground_z = tile_z;
        }

        let colour_a = ground.face_colour_a.get(f).copied().unwrap_or(0);
        if colour_a == 12345678 {
            continue;
        }
        let colour_b = ground.face_colour_b.get(f).copied().unwrap_or(0);
        let colour_c = ground.face_colour_c.get(f).copied().unwrap_or(0);

        // Textured ground faces sample the model atlas with the same
        // projective UV the CPU ground raster uses. The texture plane is
        // the quad corners 0/1/3 for a flat ground (both triangles share
        // the basis, so the texture is continuous across the diagonal),
        // or the face's own corners for a non-flat ground, exactly like
        // the CPU `texture_triangle` calls.
        let face_texture = ground.face_texture.as_ref().and_then(|t| t.get(f)).copied();
        // Low-mem textured ground is flat-shaded from the texture's average
        // colour, exactly like the CPU `render_ground` (`get_table` over
        // `TEXTURE_AVERAGE[texture]`) — it does not sample the atlas. The
        // water/lava edge tiles are the visible case: CPU low-mem paints a
        // shade of blue where GPU was still sampling the texture.
        let tex_average = if pix.low_mem {
            match face_texture {
                Some(t) if t != -1 => Some(TEXTURE_AVERAGE.get(t as usize).copied().unwrap_or(41)),
                _ => None,
            }
        } else {
            None
        };
        let textured = match face_texture {
            Some(t) if t != -1 && t < 50 && tex_average.is_none() => Some(t as u32),
            _ => None,
        };
        if let Some(tex) = textured {
            let (ba, bb, bc) = if ground.flat {
                (0usize, 1usize, 3usize)
            } else {
                (a, b, c)
            };
            let (ax, ay, az) = (cam_x[ba] as f32, cam_y[ba] as f32, cam_z[ba] as f32);
            let (bx, by, bz) = (cam_x[bb] as f32, cam_y[bb] as f32, cam_z[bb] as f32);
            let (cx, cy, cz) = (cam_x[bc] as f32, cam_y[bc] as f32, cam_z[bc] as f32);
            let (hx, hy, hz) = (cx - ax, cy - ay, cz - az);
            let (vx, vy, vz) = (bx - ax, by - ay, bz - az);
            let (dx, dy, dz) = (hy * vz - hz * vy, hz * vx - hx * vz, hx * vy - hy * vx);
            let (nux, nuy, nuz) = (az * vy - ay * vz, ax * vz - az * vx, ay * vx - ax * vy);
            let (nvx, nvy, nvz) = (hz * ay - hy * az, hx * az - hz * ax, hy * ax - hx * ay);
            // The CPU `texture_triangle`'s projective UV, packed to the
            // fixed-point 0..255 form the shader samples. The `abs` mirrors
            // UV regions outside the texture's parallelogram (the second
            // triangle of a quad), matching the CPU's masked texel wrap.
            let uv = |x: f32, y: f32, z: f32| -> (u32, u32) {
                let den = (dx * x + dy * y + dz * z).max(1e-6);
                let u = (nux * x + nuy * y + nuz * z) / den;
                let v = (nvx * x + nvy * y + nvz * z) / den;
                let pack = |t: f32| (t.abs() * 256.0).clamp(0.0, 255.0) as u32;
                (pack(u), pack(v))
            };
            let (u0, v0) = uv(x0 as f32, y0 as f32, z0 as f32);
            let (u1, v1) = uv(x1 as f32, y1 as f32, z1 as f32);
            let (u2, v2) = uv(x2 as f32, y2 as f32, z2 as f32);
            mesh.push(
                GpuVertex::textured([x0, y0, z0], [u0, v0], colour_a, 255, tex + 1)?,
                GpuVertex::textured([x1, y1, z1], [u1, v1], colour_b, 255, tex + 1)?,
                GpuVertex::textured([x2, y2, z2], [u2, v2], colour_c, 255, tex + 1)?,
            )?;
        } else {
            let shade_of = |c: i32| match tex_average {
                Some(avg) => get_table(avg, c),
                None => c,
            };
            mesh.push(
                GpuVertex::new(x0, y0, z0, shade_of(colour_a), 255)?,
                GpuVertex::new(x1, y1, z1, shade_of(colour_b), 255)?,
                GpuVertex::new(x2, y2, z2, shade_of(colour_c), 255)?,
            )?;
        }
    }
    Ok(())
}

/// `renderQuickGround` for the GPU path: the `(level, tile_x, tile_z)`
/// tile's 4-corner quad (two triangles) with the corner shade indices.
fn emit_quick_ground(
    world: &mut World,
    pix: &mut Pix3DDraw,
    mesh: &mut SceneMesh,
    cam: &SceneCam,
    ground: QuickGround,
    tile: (i32, i32, i32),
) -> Result<(), RenderLimit> {
    let (level, tile_x, tile_z) = tile;
    let mut x = [0i32; 4];
    let mut y = [0i32; 4];
    let mut z = [0i32; 4];
    x[0] = (tile_x << 7) - cam.eye_x;
    x[1] = x[0] + 128;
    x[2] = x[1];
    x[3] = x[0];
    z[0] = (tile_z << 7) - cam.eye_z;
    z[1] = z[0];
    z[2] = z[0] + 128;
    z[3] = z[2];
    y[0] = ground_h(world, level, tile_x, tile_z) - cam.eye_y;
    y[1] = ground_h(world, level, tile_x + 1, tile_z) - cam.eye_y;
    y[2] = ground_h(world, level, tile_x + 1, tile_z + 1) - cam.eye_y;
    y[3] = ground_h(world, level, tile_x, tile_z + 1) - cam.eye_y;

    let mut sx = [0i32; 4];
    let mut sy = [0i32; 4];
    for i in 0..4 {
        let tmp = (z[i]
            .wrapping_mul(cam.sin_yaw)
            .wrapping_add(x[i].wrapping_mul(cam.cos_yaw)))
            >> 16;
        z[i] = (z[i]
            .wrapping_mul(cam.cos_yaw)
            .wrapping_sub(x[i].wrapping_mul(cam.sin_yaw)))
            >> 16;
        x[i] = tmp;
        let tmp = (y[i]
            .wrapping_mul(cam.cos_pitch)
            .wrapping_sub(z[i].wrapping_mul(cam.sin_pitch)))
            >> 16;
        z[i] = (y[i]
            .wrapping_mul(cam.sin_pitch)
            .wrapping_add(z[i].wrapping_mul(cam.cos_pitch)))
            >> 16;
        y[i] = tmp;
        if z[i] < 50 {
            return Ok(());
        }
        sx[i] = pix.origin_x + x[i].wrapping_shl(9).wrapping_div(z[i]);
        sy[i] = pix.origin_y + y[i].wrapping_shl(9).wrapping_div(z[i]);
    }

    // A textured quick ground (water, lava) is flat-shaded with the
    // texture's average colour in low-mem, mirroring the CPU
    // `render_quick_ground` (`get_table(TEXTURE_AVERAGE[texture], colour)`).
    // High-mem samples the atlas with the quad-corner projective UV.
    let lowmem_average = if ground.texture >= 0 && ground.texture < 50 && pix.low_mem {
        TEXTURE_AVERAGE.get(ground.texture as usize).copied()
    } else {
        None
    };
    let highmem_texture = if ground.texture >= 0 && ground.texture < 50 && !pix.low_mem {
        Some(ground.texture as u32)
    } else {
        None
    };
    let shade_of = |colour: i32| -> i32 {
        match lowmem_average {
            Some(avg) => get_table(avg, colour),
            None => colour,
        }
    };
    let corner = |k: usize| (x[k] as f32, y[k] as f32, z[k] as f32);

    // Triangle 1: corners (2, 3, 1), shades (ne, nw, se).
    if wrapping_cross(sx[2] - sx[3], sy[1] - sy[3], sy[2] - sy[3], sx[1] - sx[3]) > 0 {
        if world.click
            && inside_triangle(
                world.click_x,
                world.click_y,
                [sy[2], sy[3], sy[1]],
                [sx[2], sx[3], sx[1]],
            )
        {
            world.ground_x = tile_x;
            world.ground_z = tile_z;
        }
        if ground.colour_ne != 12345678 {
            if let Some(tex) = highmem_texture {
                let (ba, bb, bc) = if ground.flat { (0, 1, 3) } else { (2, 3, 1) };
                let (u2, v2) = projective_uv(corner(ba), corner(bb), corner(bc), corner(2));
                let (u3, v3) = projective_uv(corner(ba), corner(bb), corner(bc), corner(3));
                let (u1, v1) = projective_uv(corner(ba), corner(bb), corner(bc), corner(1));
                mesh.push(
                    GpuVertex::textured(
                        [x[2], y[2], z[2]],
                        [u2, v2],
                        ground.colour_ne,
                        255,
                        tex + 1,
                    )?,
                    GpuVertex::textured(
                        [x[3], y[3], z[3]],
                        [u3, v3],
                        ground.colour_nw,
                        255,
                        tex + 1,
                    )?,
                    GpuVertex::textured(
                        [x[1], y[1], z[1]],
                        [u1, v1],
                        ground.colour_se,
                        255,
                        tex + 1,
                    )?,
                )?;
            } else {
                mesh.push(
                    GpuVertex::new(x[2], y[2], z[2], shade_of(ground.colour_ne), 255)?,
                    GpuVertex::new(x[3], y[3], z[3], shade_of(ground.colour_nw), 255)?,
                    GpuVertex::new(x[1], y[1], z[1], shade_of(ground.colour_se), 255)?,
                )?;
            }
        }
    }

    // Triangle 2: corners (0, 1, 3), shades (sw, se, nw).
    if wrapping_cross(sx[0] - sx[1], sy[3] - sy[1], sy[0] - sy[1], sx[3] - sx[1]) > 0 {
        if world.click
            && inside_triangle(
                world.click_x,
                world.click_y,
                [sy[0], sy[1], sy[3]],
                [sx[0], sx[1], sx[3]],
            )
        {
            world.ground_x = tile_x;
            world.ground_z = tile_z;
        }
        if ground.colour_sw != 12345678 {
            if let Some(tex) = highmem_texture {
                let (u0, v0) = projective_uv(corner(0), corner(1), corner(3), corner(0));
                let (u1, v1) = projective_uv(corner(0), corner(1), corner(3), corner(1));
                let (u3, v3) = projective_uv(corner(0), corner(1), corner(3), corner(3));
                mesh.push(
                    GpuVertex::textured(
                        [x[0], y[0], z[0]],
                        [u0, v0],
                        ground.colour_sw,
                        255,
                        tex + 1,
                    )?,
                    GpuVertex::textured(
                        [x[1], y[1], z[1]],
                        [u1, v1],
                        ground.colour_se,
                        255,
                        tex + 1,
                    )?,
                    GpuVertex::textured(
                        [x[3], y[3], z[3]],
                        [u3, v3],
                        ground.colour_nw,
                        255,
                        tex + 1,
                    )?,
                )?;
            } else {
                mesh.push(
                    GpuVertex::new(x[0], y[0], z[0], shade_of(ground.colour_sw), 255)?,
                    GpuVertex::new(x[1], y[1], z[1], shade_of(ground.colour_se), 255)?,
                    GpuVertex::new(x[3], y[3], z[3], shade_of(ground.colour_nw), 255)?,
                )?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod compact_vertex_tests {
    use super::{capture_model_face, GpuVertex, SceneMesh};
    use crate::dash3d::Model;
    use crate::graphics::Pix3DDraw;
    use crate::render::budget::{RenderLimit, RenderResource};

    #[test]
    fn every_coordinate_uv_and_shade_halfword_round_trips_losslessly() {
        for bits in 0..=u16::MAX {
            let signed = i32::from(bits as i16);
            let opposite = i32::from(!bits as i16);
            let vertex = GpuVertex::textured(
                [signed, opposite, signed],
                [
                    u32::from(bits) | 0xabcd_0000,
                    u32::from(!bits) | 0x1234_0000,
                ],
                i32::from(bits) | 0x7654_0000,
                0x95,
                50,
            )
            .unwrap();
            assert_eq!(vertex.position(), [signed, opposite, signed]);
            assert_eq!(vertex.texture_uv(), [bits as i16, !bits as i16]);
            assert_eq!(vertex.shade(), bits);
            assert_eq!(vertex.alpha(), 0x95);
            assert_eq!(vertex.texture_id_plus_one(), 50);
            assert!(!vertex.polygon_hclip());
            // These are the four words and signed shifts used by WGSL.
            let words: &[u32] = bytemuck::cast_slice(std::slice::from_ref(&vertex));
            let low = |word: u32| (word << 16) as i32 >> 16;
            let high = |word: u32| word as i32 >> 16;
            assert_eq!(
                [low(words[0]), high(words[0]), low(words[1])],
                vertex.position()
            );
            assert_eq!(words[1] >> 16, u32::from(bits));
            assert_eq!([low(words[2]), high(words[2])], [signed, opposite]);
            assert_eq!(words[3], 0x3295);
        }
    }

    #[test]
    fn every_alpha_texture_and_polygon_flag_combination_is_independent() {
        for alpha in 0..=u8::MAX {
            for texture in 0..=50 {
                for hclip in [false, true] {
                    let mut vertex = GpuVertex::textured(
                        [-32768, 32767, -1],
                        [0x8000, 0x7fff],
                        0xbeef,
                        alpha,
                        texture,
                    )
                    .unwrap();
                    if hclip {
                        vertex.attributes |= GpuVertex::POLYGON_HCLIP;
                    }
                    assert_eq!(vertex.position(), [-32768, 32767, -1]);
                    assert_eq!(vertex.texture_uv(), [-32768, 32767]);
                    assert_eq!(vertex.shade(), 0xbeef);
                    assert_eq!(vertex.alpha(), alpha);
                    assert_eq!(u32::from(vertex.texture_id_plus_one()), texture);
                    assert_eq!(vertex.polygon_hclip(), hclip);
                    assert_eq!(vertex.attributes & !0x7fff, 0);
                }
            }
        }
    }

    #[test]
    fn flat_vertices_keep_shade_wrapping_without_texture_or_clip_bits() {
        for shade in [i32::MIN, -65537, -1, 0, 65535, 65536, i32::MAX] {
            let vertex = GpuVertex::new(-32768, 0, 32767, shade, 255).unwrap();
            assert_eq!(vertex.position(), [-32768, 0, 32767]);
            assert_eq!(vertex.shade(), shade as u16);
            assert_eq!(vertex.alpha(), 255);
            assert_eq!(vertex.texture_id_plus_one(), 0);
            assert_eq!(vertex.texture_uv(), [0, 0]);
            assert!(!vertex.polygon_hclip());
        }
    }

    #[test]
    fn out_of_range_coordinates_return_bounded_faults_on_every_axis() {
        let values = [i32::MIN, -32769, -32768, -1, 0, 32767, 32768, i32::MAX];
        for (axis, axis_name) in ["x", "y", "z"].into_iter().enumerate() {
            for value in values {
                let mut position = [0, 0, 50];
                position[axis] = value;
                let result = GpuVertex::textured(position, [0, 0], 0, 255, 0);
                if i16::try_from(value).is_ok() {
                    assert_eq!(
                        result.unwrap().position(),
                        position,
                        "{axis_name}={value} should fit"
                    );
                } else {
                    let error = match result {
                        Err(error) => error,
                        Ok(_) => panic!("{axis_name}={value} must not wrap into a vertex"),
                    };
                    let maximum = if value < 0 {
                        i16::MIN.unsigned_abs() as usize
                    } else {
                        i16::MAX as usize
                    };
                    assert_eq!(
                        error,
                        RenderLimit::new(
                            RenderResource::VertexCoordinates,
                            value.unsigned_abs() as usize,
                            maximum,
                        ),
                        "{axis_name}={value}"
                    );
                }
            }
        }
    }

    #[test]
    fn rejected_textured_face_does_not_append_a_partial_triangle() {
        let model = Model {
            num_faces: 1,
            face_colour_a: Some(vec![1]),
            face_colour_b: Some(vec![2]),
            face_colour_c: Some(vec![3]),
            face_render_type: Some(vec![2]),
            face_colour: Some(vec![7]),
            ..Model::default()
        };

        let original = [
            GpuVertex::new(1, 2, 100, 11, 255).unwrap(),
            GpuVertex::new(3, 4, 100, 12, 255).unwrap(),
            GpuVertex::new(5, 6, 100, 13, 255).unwrap(),
        ];
        let mut mesh = SceneMesh::default();
        mesh.push(original[0], original[1], original[2]).unwrap();
        let mut pix = Pix3DDraw::default();
        pix.capture = Some(mesh);

        let error = capture_model_face(
            &model,
            0,
            [0, 1, 2],
            [(32768, 0, 100), (0, 1, 100), (1, 0, 100)],
            &mut pix,
        )
        .expect_err("unrepresentable camera-space position must refuse the face");
        assert_eq!(
            error,
            RenderLimit::new(RenderResource::VertexCoordinates, 32768, 32767)
        );
        let fault = crate::render::backend::RenderFault::Budget(error);
        assert_eq!(
            fault.to_string(),
            "compact vertex coordinate magnitude 32768 exceeds signed 16-bit bound 32767"
        );

        let captured = pix.capture.as_ref().expect("capture mesh remains bound");
        assert_eq!(captured.vertices().len(), original.len());
        for (vertex, expected) in captured.vertices().iter().zip(original) {
            assert_eq!(vertex.position(), expected.position());
        }
    }

    #[test]
    #[cfg(debug_assertions)]
    fn out_of_range_texture_ids_keep_the_existing_debug_assertion() {
        assert!(
            std::panic::catch_unwind(|| GpuVertex::textured([0, 0, 50], [0, 0], 0, 255, 51))
                .is_err()
        );
    }
}

#[cfg(test)]
mod near_plane_tests {
    use super::{clip_near_intersection, clip_near_plane, ClipVertex};

    fn v(x: i32, y: i32, z: i32) -> ClipVertex {
        ClipVertex {
            x,
            y,
            z,
            shade: 0,
            u: 0,
            v: 0,
        }
    }

    fn clip(verts: [ClipVertex; 3]) -> ([ClipVertex; 4], usize) {
        let mut clipped = [verts[0]; 4];
        let len = clip_near_plane(verts, &mut clipped);
        (clipped, len)
    }

    /// A triangle with one vertex behind the near plane: the clipped output
    /// must match `render3_z_clip`'s A/B/C order — the winding test and the
    /// triangle fan consume it, so the order is load-bearing.
    #[test]
    fn a_behind_clips_in_abc_order() {
        // A behind, B and C in front.
        let (clipped, len) = clip([v(0, 0, 10), v(10, 0, 100), v(0, 10, 100)]);
        let clipped = &clipped[..len];
        assert_eq!(clipped.len(), 4, "one-behind clips to a quad");
        // render3_z_clip order: clip(A→C), clip(A→B), B, C.
        assert_eq!(clipped[0].z, 50);
        assert_eq!(clipped[1].z, 50);
        assert_eq!(clipped[2].z, 100);
        assert_eq!(clipped[3].z, 100);
        // The two intersections are distinct: on edge A→C and edge A→B.
        let (i_ac, i_ab) = (clipped[0], clipped[1]);
        assert!(
            i_ab.x > 0 && i_ab.y == 0,
            "A→B intersection lies on y=0, x>0"
        );
        assert!(
            i_ac.x == 0 && i_ac.y > 0,
            "A→C intersection lies on x=0, y>0"
        );
    }

    #[test]
    fn two_behind_clips_to_a_triangle() {
        let (clipped, len) = clip([v(0, 0, 10), v(10, 0, 10), v(0, 10, 100)]);
        let clipped = &clipped[..len];
        assert_eq!(clipped.len(), 3, "two-behind clips to a triangle");
        assert!(clipped.iter().all(|p| p.z >= 50));
    }

    #[test]
    fn all_behind_clips_to_nothing() {
        let (_, len) = clip([v(0, 0, 10), v(10, 0, 10), v(0, 10, 10)]);
        assert_eq!(len, 0, "a fully-behind triangle is invisible");
    }

    #[test]
    fn intersection_lands_on_the_near_plane_with_interpolated_xy() {
        let p = clip_near_intersection(v(100, 0, 100), v(0, 0, 0));
        assert_eq!(p.z, 50);
        assert_eq!(p.x, 50, "half-way between x=0 and x=100");
        assert_eq!(p.y, 0);
    }
}

#[cfg(test)]
mod fill_java_order_tests {
    use super::{
        fill_trace, sprite_farther_than, FillEvent, FillKind, ModelContext, RenderWorld, SceneEye,
        SpriteRank,
    };
    use crate::config::{Cache, CornerHeights};
    use crate::core::build::{Placement, SceneryFootprint};
    use crate::core::World;
    use crate::dash3d::{GroundStamp, Model, SceneModel, TerrainOverlayShape};
    use crate::graphics::{Pix2D, Pix3D, Pix3DDraw, PixMap};

    #[test]
    fn occlusion_cache_belongs_to_the_head_and_reuses_its_allocation() {
        let mut world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        let cache = Cache::default();
        let eye = SceneEye {
            x: 64,
            y: 0,
            z: 64,
            max_level: 0,
            yaw: 0,
            pitch: 128,
        };
        let mut head = RenderWorld::new();
        assert!(head.occlusion_cycle.is_empty());
        head.prepare_scene(&mut world, &cache, 0, eye).unwrap();
        assert_eq!(head.occlusion_cycle.len(), 25);
        let allocation = head.occlusion_cycle.as_ptr();
        let capacity = head.occlusion_cycle.capacity();
        assert!(!head.ground_occluded(&mut world, 0, 0, 0));
        assert_eq!(head.occ_cycle(&world, 0, 0, 0), -head.cycle_no);
        let mut fresh = RenderWorld::new();
        fresh.prepare_scene(&mut world, &cache, 0, eye).unwrap();
        assert_eq!(fresh.occ_cycle(&world, 0, 0, 0), 0);
        assert_ne!(fresh.occlusion_cycle.as_ptr(), allocation);
        world.reset_map();
        head.prepare_scene(&mut world, &cache, 0, eye).unwrap();
        assert_eq!(head.occlusion_cycle.as_ptr(), allocation);
        assert_eq!(head.occlusion_cycle.capacity(), capacity);
        assert!(!head.ground_occluded(&mut world, 0, 0, 0));
        assert_eq!(head.occ_cycle(&world, 0, 0, 0), -head.cycle_no);
        let mut larger = World::new(vec![vec![vec![0; 6]; 6]; 2], 5, 2, 5);
        head.prepare_scene(&mut larger, &cache, 0, eye).unwrap();
        assert_eq!(head.occlusion_cycle.len(), 72);
        assert!(head.occlusion_cycle.iter().all(|&stamp| stamp == 0));
    }
    const SHADE: i32 = 200 * 128 + 100;
    const SOUTH_SHADE: i32 = 40 * 128 + 80;
    const NORTH_SHADE: i32 = 90 * 128 + 40;
    const WALL_SHADE: i32 = 70 * 128 + 30;

    fn game_distance_table() -> [i32; 9] {
        let mut distance = [0i32; 9];
        for (x, slot) in distance.iter_mut().enumerate() {
            let angle = x as i32 * 32 + 128 + 15;
            let offset = angle * 3 + 600;
            let sin = Pix3D::sin_table()[angle as usize];
            *slot = (offset * sin) >> 16;
        }
        distance
    }

    fn ns_box_model() -> Model {
        let mut model = Model {
            num_points: 8,
            point_x: Some(vec![-128, 128, 128, -128, -128, 128, 128, -128]),
            point_y: Some(vec![0, 0, -200, -200, 0, 0, -200, -200]),
            point_z: Some(vec![-128, -128, -128, -128, 128, 128, 128, 128]),
            num_faces: 4,
            face_vertex_a: Some(vec![0, 0, 4, 4]),
            face_vertex_b: Some(vec![1, 2, 6, 7]),
            face_vertex_c: Some(vec![2, 3, 5, 6]),
            face_colour: Some(vec![SOUTH_SHADE, SOUTH_SHADE, NORTH_SHADE, NORTH_SHADE]),
            ..Model::default()
        };
        model.calculate_normals(64, 768, -50, -10, -50, false);
        model.face_colour_a = Some(vec![SOUTH_SHADE, SOUTH_SHADE, NORTH_SHADE, NORTH_SHADE]);
        model.face_colour_b = Some(vec![SOUTH_SHADE, SOUTH_SHADE, NORTH_SHADE, NORTH_SHADE]);
        model.face_colour_c = Some(vec![SOUTH_SHADE, SOUTH_SHADE, NORTH_SHADE, NORTH_SHADE]);
        model
    }

    fn corner_wall_model() -> Model {
        let mut model = Model {
            num_points: 4,
            point_x: Some(vec![-60, 60, 60, -60]),
            point_y: Some(vec![0, 0, -180, -180]),
            point_z: Some(vec![0, 0, 0, 0]),
            num_faces: 2,
            face_vertex_a: Some(vec![0, 0]),
            face_vertex_b: Some(vec![1, 2]),
            face_vertex_c: Some(vec![2, 3]),
            face_colour_a: Some(vec![WALL_SHADE, WALL_SHADE]),
            face_colour_b: Some(vec![WALL_SHADE, WALL_SHADE]),
            face_colour_c: Some(vec![WALL_SHADE, WALL_SHADE]),
            ..Model::default()
        };
        model.calc_bounding_cylinder();
        model
    }

    fn set_flat_ground(world: &mut World, x: i32, z: i32) {
        world.set_ground(
            0,
            x,
            z,
            GroundStamp {
                shape: TerrainOverlayShape::PLAIN,
                rotation: 0,
                texture: -1,
                height_sw: 0,
                height_se: 0,
                height_ne: 0,
                height_nw: 0,
                colour_sw: SHADE,
                colour_se: SHADE,
                colour_ne: SHADE,
                colour_nw: SHADE,
                colour2_sw: SHADE,
                colour2_se: SHADE,
                colour2_ne: SHADE,
                colour2_nw: SHADE,
                overlay: 0,
                underlay: 0,
            },
        );
    }

    fn flat_world(max_tile: i32) -> World {
        let groundh = vec![vec![vec![2000i32; max_tile as usize + 1]; max_tile as usize + 1]; 1];
        let mut world = World::new(groundh, max_tile, 1, max_tile);
        world.fill_base_level(0);
        for x in 0..max_tile {
            for z in 0..max_tile {
                set_flat_ground(&mut world, x, z);
            }
        }
        world
    }

    fn sparse_world(max_tile: i32, tiles: &[(i32, i32)]) -> World {
        // Height gate `groundh - eye_y >= 2000` marks these tiles visible
        // even when visBacking is empty around a sparse island.
        let groundh = vec![vec![vec![4000i32; max_tile as usize + 1]; max_tile as usize + 1]; 1];
        let mut world = World::new(groundh, max_tile, 1, max_tile);
        world.fill_base_level(0);
        for &(x, z) in tiles {
            set_flat_ground(&mut world, x, z);
        }
        world
    }

    /// Place `model` as a `(width, length)`-tile scenery sprite at (`x`, `z`).
    fn place_scenery(
        rw: &mut RenderWorld,
        world: &mut World,
        x: i32,
        z: i32,
        model: Model,
        typecode: i32,
        (width, length): (i32, i32),
    ) {
        world.add_scenery(
            0,
            x,
            z,
            SceneryFootprint {
                width,
                length,
                yaw: 0,
            },
            &Placement {
                y: 2000,
                typecode,
                typecode2: 0,
                heights: CornerHeights {
                    sw: 0,
                    se: 0,
                    ne: 0,
                    nw: 0,
                },
            },
        );
        let index = world.last_sprite_index().expect("sprite pushed");
        rw.set_sprite_model(world, index, Some(SceneModel::Model(model.into())))
            .unwrap();
    }

    fn place_wall(
        rw: &mut RenderWorld,
        world: &mut World,
        x: i32,
        z: i32,
        typecode: i32,
        angle1: i32,
    ) {
        world.set_wall(
            0,
            x,
            z,
            angle1,
            0,
            &Placement {
                y: 2000,
                typecode,
                typecode2: 0,
                heights: CornerHeights {
                    sw: 0,
                    se: 0,
                    ne: 0,
                    nw: 0,
                },
            },
        );
        rw.set_wall_model(
            world,
            0,
            x,
            z,
            Some(SceneModel::Model(corner_wall_model().into())),
            None,
        )
        .unwrap();
    }

    fn render_traced(
        world: &mut World,
        rw: &mut RenderWorld,
        eye_x: i32,
        eye_z: i32,
    ) -> Vec<FillEvent> {
        Pix3D::init_colour_table(0.6);
        rw.reset_vis_calc(&game_distance_table(), 500, 800, 512, 334)
            .unwrap();
        let mut pix = Pix3DDraw::default();
        let mut map = PixMap::new(512, 334);
        fill_trace::start();
        {
            let mut surface = Pix2D::with_pixels(&mut map.pixels, map.width, map.height);
            pix.set_render_clipping(&surface);
            pix.trans = 0;
            rw.render_all(
                world,
                &mut pix,
                &mut surface,
                &Cache::default(),
                0,
                SceneEye {
                    x: eye_x,
                    y: 1950,
                    z: eye_z,
                    max_level: 3,
                    yaw: 0,
                    pitch: 128,
                },
            )
            .unwrap();
        }
        fill_trace::take()
    }

    /// Drive the real `fill` visit of the leftover-corner wall after the
    /// closer handshake tile has already finished its RING front pass
    /// (`drawFront` cleared). Full `render_all` on a 3-tile island lets
    /// checkAdjacent keep that closer tile waiting, so the Java body and
    /// the `drawFront` skip hide each other; this is the mid-frame state
    /// fill actually reaches once the closer tile has been drawn. `eye` is
    /// the scene `(x, z)` eye; `closer` and `wall` are `(x, z)` tiles.
    fn leftover_corner_wall_visit(
        world: &mut World,
        rw: &mut RenderWorld,
        (eye_x, eye_z): (i32, i32),
        (closer_x, closer_z): (i32, i32),
        (wall_x, wall_z): (i32, i32),
    ) -> Vec<FillEvent> {
        Pix3D::init_colour_table(0.6);
        rw.reset_vis_calc(&game_distance_table(), 500, 800, 512, 334)
            .unwrap();
        let mut pix = Pix3DDraw::default();
        let mut map = PixMap::new(512, 334);
        fill_trace::start();
        {
            let mut surface = Pix2D::with_pixels(&mut map.pixels, map.width, map.height);
            pix.set_render_clipping(&surface);
            pix.trans = 0;
            let cache = Cache::default();
            rw.prepare_scene(
                world,
                &cache,
                0,
                SceneEye {
                    x: eye_x,
                    y: 1950,
                    z: eye_z,
                    max_level: 3,
                    yaw: 0,
                    pitch: 128,
                },
            )
            .unwrap();
            if let Some(tile) = world
                .squares
                .slot_mut(0, closer_x as usize, closer_z as usize)
                .as_deref_mut()
            {
                tile.draw_front = false;
            }
            rw.fill(
                world,
                &mut pix,
                &mut surface,
                ModelContext {
                    cache: &cache,
                    loop_cycle: 0,
                    varps: &[],
                },
                (0, wall_x, wall_z),
                false,
            )
            .expect("the leftover-corner fill stays within its render budget");
        }
        fill_trace::take()
    }

    #[test]
    fn equal_tile_distance_prefers_larger_wrapping_xz() {
        let rank = |distance, x, z| SpriteRank { distance, x, z };
        assert!(sprite_farther_than(
            rank(2, 896, 1088),
            rank(2, 960, 1024),
            1024,
            1024
        ));
        assert!(!sprite_farther_than(
            rank(2, 960, 1024),
            rank(2, 896, 1088),
            1024,
            1024
        ));
        assert!(sprite_farther_than(rank(3, 0, 0), rank(2, 0, 0), 0, 0));
        assert!(!sprite_farther_than(rank(1, 0, 0), rank(2, 0, 0), 0, 0));
        let wrapped = sprite_farther_than(rank(1, 46341, 0), rank(1, 20000, 0), 0, 0);
        let naive = (46341i64 * 46341) > (20000i64 * 20000);
        assert_ne!(
            wrapped, naive,
            "tie-break must use wrapping squares, not i64"
        );
    }

    /// Java World.java:1450-1453 on the real fill path.
    ///
    /// Camera (gx=7,gz=10) makes (7,8) direction=7. Angle 16 is in
    /// MIDTAB[7] (not PRETAB), so fill sets cornerSides=3,
    /// sidesBefore=MIDDEP_16[7]=1, sidesAfter=2 and does not front-paint
    /// the wall. The 2×1 at (6,8) has spriteSpan 1, so
    /// `(span & 3) == 1` delays the corner pass. The 1×2 at (7,8) occupies
    /// the wall with spans=2; after the closer north tile has already
    /// cleared drawFront, `(2 & 3) == 2` is the only skip. Without the
    /// 1450-1453 body fill buffers loc 200 on that visit; with it the loc
    /// is not buffered there. A separate full `render_all` still paints
    /// both the wall and the loc.
    #[test]
    fn java_sides_after_corner_defers_buffer_until_later_visit() {
        let mut world = sparse_world(16, &[(6, 8), (7, 8), (7, 9)]);
        let mut rw = RenderWorld::new();
        place_scenery(&mut rw, &mut world, 7, 8, ns_box_model(), 200, (1, 2));
        place_scenery(&mut rw, &mut world, 6, 8, ns_box_model(), 300, (2, 1));
        place_wall(&mut rw, &mut world, 7, 8, 100, 16);
        let leftover =
            leftover_corner_wall_visit(&mut world, &mut rw, (7 * 128, 10 * 128), (7, 9), (7, 8));
        let wall_visit = leftover
            .iter()
            .find(|e| e.kind == FillKind::Visit && e.tile_x == 7 && e.tile_z == 8)
            .map(|e| e.visit)
            .expect("fill must visit leftover-corner tile (7,8)");
        assert!(
            leftover.iter().all(|e| {
                !(e.visit == wall_visit
                    && e.typecode == 200
                    && matches!(e.kind, FillKind::Buffered | FillKind::Sprite))
            }),
            "Java sidesAfterCorner must not buffer or paint loc 200 on leftover-corner visit {wall_visit}; events={leftover:?}"
        );

        let mut world = sparse_world(16, &[(6, 8), (7, 8), (7, 9)]);
        let mut rw = RenderWorld::new();
        place_scenery(&mut rw, &mut world, 7, 8, ns_box_model(), 200, (1, 2));
        place_scenery(&mut rw, &mut world, 6, 8, ns_box_model(), 300, (2, 1));
        place_wall(&mut rw, &mut world, 7, 8, 100, 16);
        let full = render_traced(&mut world, &mut rw, 7 * 128, 10 * 128);
        assert!(
            full.iter()
                .any(|e| e.kind == FillKind::Wall && e.typecode == 100),
            "MIDTAB corner wall typecode 100 must still paint; events={full:?}"
        );
        assert!(
            full.iter()
                .any(|e| e.kind == FillKind::Sprite && e.typecode == 200),
            "handshake loc typecode 200 must still paint after the defer; events={full:?}"
        );
    }

    #[test]
    fn sprite_tile_finishes_and_paints_its_back_wall() {
        let mut world = sparse_world(16, &[(7, 8), (8, 8)]);
        let mut rw = RenderWorld::new();
        let index = world
            .add_dynamic(0, [7 * 128 + 120, 2000, 8 * 128 + 64], 200, 0, 60, false)
            .unwrap();
        rw.set_sprite_model(
            &world,
            index,
            Some(SceneModel::Model(ns_box_model().into())),
        )
        .unwrap();
        place_wall(&mut rw, &mut world, 7, 8, 100, 8);
        let events = render_traced(&mut world, &mut rw, 7 * 128, 6 * 128);
        assert!(
            !world.square(0, 7, 8).unwrap().draw_back,
            "a fully drawn sprite must not strand its tile's back pass: {events:?}"
        );
        let sprite = events
            .iter()
            .position(|e| e.kind == FillKind::Sprite && e.typecode == 200)
            .expect("spanning entity must paint");
        let wall = events
            .iter()
            .position(|e| e.kind == FillKind::Wall && e.typecode == 100)
            .expect("back wall must paint");
        assert!(
            sprite < wall,
            "the back wall must cover the entity: {events:?}"
        );
    }

    /// Two overlapping-footprint locs on shared tile (7,8), same tile-manhattan
    /// from camera (gx=8,gz=8). Java paints the farther camera-xz first.
    #[test]
    fn java_sprite_distance_tie_paints_farther_xz_first() {
        let mut world = flat_world(16);
        let mut rw = RenderWorld::new();
        place_scenery(&mut rw, &mut world, 7, 7, ns_box_model(), 10, (1, 2));
        place_scenery(&mut rw, &mut world, 6, 8, ns_box_model(), 20, (2, 1));
        let events = render_traced(&mut world, &mut rw, 8 * 128, 8 * 128);
        let order: Vec<i32> = events
            .iter()
            .filter(|e| e.kind == FillKind::Sprite)
            .map(|e| e.typecode)
            .collect();
        eprintln!("sprite distance tie sprite paints={order:?}");
        let near = order.iter().position(|&t| t == 10);
        let far = order.iter().position(|&t| t == 20);
        assert!(
            near.is_some() && far.is_some(),
            "both tie-break locs must paint ({order:?})"
        );
        assert!(
            far < near,
            "Java World.fill (32f30626:1481-1488) paints the farther camera-xz loc first on a tile-distance tie; got far@{:?} near@{:?} order={order:?}",
            far,
            near
        );
    }
}
#[cfg(test)]
mod wall_anim_377_tests {
    use super::*;
    use crate::config::{runtime_377::InterfaceFields377, CacheRevision377};
    use crate::core::build::Placement;
    use crate::dash3d::wall::WallModel2State;
    use std::sync::Arc;

    fn cache_377() -> Cache {
        let mut cache = Cache::default();
        cache.seqs.resize_with(8, Default::default);
        cache.revision_377 = Some(Box::new(CacheRevision377 {
            config: Default::default(),
            interfaces: InterfaceFields377 {
                client_code_layers: Default::default(),
                type1_fields: Vec::new(),
                null_string_masks: Vec::new(),
                initial_overlays: Vec::new(),
            },
        }));
        cache
    }

    fn wall_world(placement_shape: i32) -> World {
        let mut world = World::new(vec![vec![vec![0; 3]; 3]; 1], 2, 1, 2);
        world.fill_base_level(0);
        world.set_wall(
            0,
            0,
            0,
            0,
            0,
            &Placement {
                y: 0,
                typecode: 100 << 14,
                typecode2: placement_shape,
                heights: CornerHeights {
                    sw: 10,
                    se: 20,
                    ne: 30,
                    nw: 40,
                },
            },
        );
        world
    }

    fn animate_wall(world: &mut World, sequence: i32, shape: i32, angle: i32) {
        {
            let wall = world.get_wall_mut(0, 0, 0).expect("fixture wall");
            wall.anim_seq = sequence;
            wall.anim_shape = shape;
            wall.anim_angle = angle;
            wall.h_sw = 110;
            wall.h_se = 120;
            wall.h_ne = 130;
            wall.h_nw = 140;
        }
        world.bump_loc_stamp(0, 0, 0, LocLayer::WALL);
    }

    #[test]
    fn r377_non_l_loc_anim_preserves_static_second_wall_model() {
        let cache = cache_377();
        let mut world = wall_world(LocShape::WALL_L);
        let model2 = Arc::new(RenderModel::default());
        let mut renderer = RenderWorld::new();
        renderer
            .set_wall_model(
                &world,
                0,
                0,
                0,
                None,
                Some(SceneModel::Shared(Arc::clone(&model2))),
            )
            .expect("the render budget admits the fixture");
        world
            .get_wall_mut(0, 0, 0)
            .expect("fixture wall")
            .wall_model2_state = Some(WallModel2State {
            sequence: None,
            angle: 1,
            h_sw: 10,
            h_se: 20,
            h_ne: 30,
            h_nw: 40,
            start_cycle: 0,
        });

        animate_wall(&mut world, 4, LocShape::WALL_STRAIGHT, 1);
        match renderer.wall_model2(&world, &cache, 0, 0, 0, 0).unwrap() {
            Some(SceneModel::Shared(resolved)) => {
                assert!(Arc::ptr_eq(&model2, resolved));
            }
            _ => panic!("the static second wall model must survive LOC_ANIM"),
        }
    }

    #[test]
    fn r377_non_l_loc_anim_preserves_materialized_second_animation() {
        let cache = cache_377();
        let mut world = wall_world(LocShape::WALL_STRAIGHT);
        let state = WallModel2State {
            sequence: Some(7),
            angle: 2,
            h_sw: 11,
            h_se: 12,
            h_ne: 13,
            h_nw: 14,
            start_cycle: 100,
        };
        {
            let wall = world.get_wall_mut(0, 0, 0).expect("fixture wall");
            wall.anim_seq = 7;
            wall.anim_shape = LocShape::WALL_L;
            wall.anim_angle = 1;
            wall.wall_model2_state = Some(state);
        }
        let prior_model2 = SceneModel::LocAnim(ClientLocAnim::new(
            &cache,
            100,
            2,
            state.angle,
            CornerHeights {
                sw: state.h_sw,
                se: state.h_se,
                ne: state.h_ne,
                nw: state.h_nw,
            },
            LocAnimStart {
                seq: state.sequence.expect("animated fixture"),
                random_frame: false,
                loop_cycle: state.start_cycle,
            },
        ));
        let mut renderer = RenderWorld::new();
        renderer
            .set_wall_model(&world, 0, 0, 0, None, Some(prior_model2))
            .expect("the render budget admits the fixture");

        animate_wall(&mut world, 6, LocShape::WALL_STRAIGHT, 3);
        match renderer.wall_model2(&world, &cache, 120, 0, 0, 0).unwrap() {
            Some(SceneModel::LocAnim(anim)) => {
                assert_eq!(anim.anim, Some(7));
                assert_eq!((anim.shape, anim.angle), (2, 2));
                assert_eq!(
                    (
                        anim.height_sw,
                        anim.height_se,
                        anim.height_ne,
                        anim.height_nw
                    ),
                    (11, 12, 13, 14)
                );
                assert_eq!(anim.anim_cycle, 99);
            }
            _ => panic!("the previous second wall animation must remain materialized"),
        }
    }

    #[test]
    fn r289_non_l_loc_anim_preserves_static_second_wall_model() {
        let mut cache = Cache::default();
        cache.seqs.resize_with(8, Default::default);
        let mut world = wall_world(LocShape::WALL_L);
        let mut renderer = RenderWorld::new();
        renderer
            .set_wall_model(
                &world,
                0,
                0,
                0,
                None,
                Some(SceneModel::Model(RenderModel::default())),
            )
            .expect("the render budget admits the fixture");
        world
            .get_wall_mut(0, 0, 0)
            .expect("fixture wall")
            .wall_model2_state = Some(WallModel2State {
            sequence: None,
            angle: 1,
            h_sw: 10,
            h_se: 20,
            h_ne: 30,
            h_nw: 40,
            start_cycle: 0,
        });

        animate_wall(&mut world, 4, LocShape::WALL_STRAIGHT, 1);
        assert!(
            matches!(
                renderer.wall_model2(&world, &cache, 0, 0, 0, 0).unwrap(),
                Some(SceneModel::Model(_))
            ),
            "a non-2 LOC_ANIM must not clear the static second wall model"
        );
    }
}
#[cfg(test)]
mod ground_decor_anim_tests {
    use super::{RenderWorld, SceneModel};
    use crate::config::{
        runtime_377::InterfaceFields377, Cache, CacheRevision377, CornerHeights, LocType,
    };
    use crate::core::build::Placement;
    use crate::core::world::World;

    fn cache(revision_377: bool) -> Cache {
        let mut cache = Cache::default();
        cache.locs.push(LocType {
            anim: 0,
            ..LocType::default()
        });
        cache.seqs.resize_with(1, Default::default);
        if revision_377 {
            cache.revision_377 = Some(Box::new(CacheRevision377 {
                config: Default::default(),
                interfaces: InterfaceFields377 {
                    client_code_layers: Default::default(),
                    type1_fields: Vec::new(),
                    null_string_masks: Vec::new(),
                    initial_overlays: Vec::new(),
                },
            }));
        }
        cache
    }

    #[test]
    fn animated_ground_decoration_uses_placement_angle_for_every_revision() {
        let placement_angle = 3;
        for revision_377 in [false, true] {
            let cache = cache(revision_377);
            let mut world = World::new(vec![vec![vec![0; 2]; 2]; 1], 1, 1, 1);
            world.fill_base_level(0);
            world.set_ground_decor(
                0,
                0,
                0,
                &Placement {
                    y: 0,
                    typecode: 0,
                    typecode2: (placement_angle << 6) | 22,
                    heights: CornerHeights {
                        sw: 10,
                        se: 20,
                        ne: 30,
                        nw: 40,
                    },
                },
            );
            let mut renderer = RenderWorld::new();

            match renderer
                .gd_model(&world, &cache, 0, 0, 0, 0)
                .expect("ground decoration fits the render budget")
                .expect("animated ground decoration resolves")
            {
                SceneModel::LocAnim(anim) => {
                    assert_eq!(
                        anim.angle, placement_angle,
                        "placement angle must not depend on revision_377={revision_377}"
                    );
                    assert_eq!(anim.shape, 22);
                }
                _ => panic!("animated ground decoration must use ClientLocAnim"),
            }
        }
    }
}

#[cfg(test)]
mod budget_capture_tests {
    use super::*;
    use crate::dash3d::GroundStamp;
    use crate::graphics::PixMap;
    use crate::render::budget::RenderBudgetLimits;
    use crate::test_allocator::ALLOCATION_CALLS;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    fn fixture(capture: usize, misc: usize) -> RenderBudget {
        RenderBudget::new(RenderBudgetLimits {
            capture,
            head_misc: misc,
            ..RenderBudgetLimits::uniform(0)
        })
    }

    fn triangle(mesh: &mut SceneMesh) -> Result<(), RenderLimit> {
        let vertex = GpuVertex::new(64, 64, 128, 100, 255)?;
        mesh.push(vertex, vertex, vertex)
    }

    fn stamp_ground(world: &mut World, shape: i32) {
        world.set_ground(
            0,
            1,
            1,
            GroundStamp {
                shape,
                rotation: 0,
                texture: -1,
                height_sw: 0,
                height_se: 0,
                height_ne: 0,
                height_nw: 0,
                colour_sw: 100,
                colour_se: 100,
                colour_ne: 100,
                colour_nw: 100,
                colour2_sw: 100,
                colour2_se: 100,
                colour2_ne: 100,
                colour2_nw: 100,
                overlay: 0,
                underlay: 0,
            },
        );
    }

    #[test]
    fn render_budget_rejects_before_triangle_or_model_allocation() {
        let budget = fixture(0, 0);
        let _scope = budget.scope();
        let mut mesh = SceneMesh::default();
        mesh.prepare_budget().unwrap();
        let source = Model {
            num_points: 3,
            point_x: Some(vec![0, 64, 0]),
            point_y: Some(vec![0, 0, 64]),
            point_z: Some(vec![128, 128, 128]),
            ..Model::default()
        };
        let source_storage = source.point_x.as_ref().unwrap().as_ptr();
        let mesh_storage = mesh.vertices.as_ptr();
        let model_budget = budget
            .for_resource(RenderResource::TempModels)
            .expect("TempModels is a byte-budget resource");
        ALLOCATION_CALLS.with(|count| count.set(Some(0)));
        let triangle_error = triangle(&mut mesh).unwrap_err();
        let model_error = match source.try_clone_for_render(model_budget) {
            Err(error) => error,
            Ok(_) => panic!("the zero model budget must reject before copying"),
        };
        let allocations = ALLOCATION_CALLS.with(|count| count.replace(None).unwrap());
        assert_eq!(
            allocations, 0,
            "both typed refusals precede allocator calls"
        );
        assert_eq!(triangle_error.resource(), RenderResource::Capture);
        assert_eq!(model_error.resource(), RenderResource::TempModels);
        assert_eq!(mesh.vertices.capacity(), 0);
        assert_eq!(mesh.vertices.as_ptr(), mesh_storage);
        assert_eq!(source.point_x.as_ref().unwrap().as_ptr(), source_storage);
        assert_eq!(
            budget
                .for_resource(RenderResource::Capture)
                .expect("Capture is a byte-budget resource")
                .live(),
            0
        );
        assert_eq!(model_budget.live(), 0);
    }

    #[test]
    fn budget_error_and_unwind_restore_capture_storage() {
        let triangle_bytes = 3 * std::mem::size_of::<GpuVertex>();
        let budget = fixture(triangle_bytes, 0);
        let _scope = budget.scope();
        let mut target = SceneMesh::default();
        target.prepare_budget().unwrap();
        triangle(&mut target).unwrap();
        let target_storage = target.vertices.as_ptr();
        let mut previous = SceneMesh::default();
        triangle(&mut previous).unwrap();
        let previous_storage = previous.vertices.as_ptr();
        let mut pix = Pix3DDraw::default();
        pix.capture = Some(previous);
        {
            let mut capture = SceneCaptureScope::new(&mut pix, &mut target);
            let error = triangle(capture.pix().capture.as_mut().unwrap()).unwrap_err();
            assert_eq!(error.resource(), RenderResource::Capture);
        }
        assert_eq!(target.vertices.len(), 3, "no partial triangle");
        assert_eq!(target.vertices.as_ptr(), target_storage);
        assert_eq!(
            pix.capture.as_ref().unwrap().vertices.as_ptr(),
            previous_storage
        );
        assert_eq!(
            budget
                .for_resource(RenderResource::Capture)
                .expect("Capture is a byte-budget resource")
                .live(),
            triangle_bytes
        );
        let unwind = catch_unwind(AssertUnwindSafe(|| {
            let mut capture = SceneCaptureScope::new(&mut pix, &mut target);
            let mut separated = TakenCapture::new(capture.pix());
            let (_, mesh) = separated.parts();
            mesh.clear();
            triangle(mesh).unwrap();
            panic!("exercise both capture storage guards");
        }));
        assert!(unwind.is_err());
        assert_eq!(target.vertices.as_ptr(), target_storage);
        assert_eq!(
            pix.capture.as_ref().unwrap().vertices.as_ptr(),
            previous_storage
        );

        let mut world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        let mut render = RenderWorld::new();
        let index = world.add_dynamic(0, [192, 0, 192], 1, 0, 0, false).unwrap();
        render.remove_sprites(&mut world);
        assert_eq!(
            world.add_dynamic(0, [192, 0, 192], 1, 0, 0, false),
            Some(index)
        );
        let error = render
            .capture_scene(
                &mut world,
                &mut pix,
                &Cache::default(),
                0,
                SceneEye {
                    x: 64,
                    y: 0,
                    z: 64,
                    max_level: 0,
                    yaw: 0,
                    pitch: 128,
                },
                &mut target,
            )
            .unwrap_err();
        assert_eq!(error.resource(), RenderResource::HeadMisc);
        assert_eq!(target.vertices.as_ptr(), target_storage);
        assert_eq!(
            pix.capture.as_ref().unwrap().vertices.as_ptr(),
            previous_storage
        );
        assert_eq!(world.dynamic_count(), 0);
        assert_eq!(world.square(0, 1, 1).unwrap().sprite_count, 0);
    }

    #[test]
    fn capture_unwind_cleans_sprites_and_leaves_materialization_pending() {
        let triangle_bytes = 3 * std::mem::size_of::<GpuVertex>();
        let budget = fixture(triangle_bytes, usize::MAX);
        let _scope = budget.scope();
        let mut world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        // Invalid internal shape intentionally panics inside the real ground
        // materializer, after capture storage and transient sprites are bound.
        stamp_ground(&mut world, 13);
        let mut render = RenderWorld::new();
        render.prepare_dynamic_storage(&mut world).unwrap();
        world.add_dynamic(0, [192, 0, 192], 1, 0, 0, false).unwrap();
        let mut target = SceneMesh::default();
        target.prepare_budget().unwrap();
        triangle(&mut target).unwrap();
        let storage = target.vertices.as_ptr();
        let mut pix = Pix3DDraw::default();
        let unwind = catch_unwind(AssertUnwindSafe(|| {
            render
                .capture_scene(
                    &mut world,
                    &mut pix,
                    &Cache::default(),
                    0,
                    SceneEye {
                        x: 64,
                        y: 0,
                        z: 64,
                        max_level: 0,
                        yaw: 0,
                        pitch: 128,
                    },
                    &mut target,
                )
                .unwrap();
        }));
        assert!(unwind.is_err());
        assert!(pix.capture.is_none());
        assert_eq!(target.vertices.as_ptr(), storage);
        assert_eq!(world.dynamic_count(), 0);
        assert_eq!(world.square(0, 1, 1).unwrap().sprite_count, 0);
        assert!(world.overlay_pending);
        assert!(world.square(0, 1, 1).unwrap().ground.is_none());
    }

    #[test]
    fn overlay_and_dynamic_payloads_are_admitted_before_allocation() {
        let budget = fixture(0, std::mem::size_of::<crate::dash3d::Ground>() - 1);
        let _scope = budget.scope();
        let mut world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        stamp_ground(&mut world, 4);
        let mut render = RenderWorld::new();
        let error = render.materialize_overlay(&mut world).unwrap_err();
        assert_eq!(error.resource(), RenderResource::HeadMisc);
        assert!(world.overlay_pending);
        assert!(world.square(0, 1, 1).unwrap().ground.is_none());
        assert_eq!(world.render_storage_bytes(), 0);
        let error = render.prepare_dynamic_storage(&mut world).unwrap_err();
        assert_eq!(error.resource(), RenderResource::HeadMisc);
        assert!(world.dynamic_sprites.is_empty());
        assert_eq!(world.render_storage_bytes(), 0);
        assert_eq!(
            budget
                .for_resource(RenderResource::HeadMisc)
                .expect("HeadMisc is a byte-budget resource")
                .live(),
            0
        );
    }

    #[test]
    fn obj_render_capture_budget_zero_rejects_and_retains_nothing() {
        const SHADE: i32 = 200 * 128 + 100;
        Pix3D::init_colour_table(0.6);
        let budget = fixture(0, 0);
        let _scope = budget.scope();
        let mut mesh = SceneMesh::default();
        mesh.prepare_budget().unwrap();
        let mut pix = Pix3DDraw::default();
        pix.trans = 0;
        pix.capture = Some(mesh);
        // Front-facing one-face model (a=0, b=2, c=1) on the ground plane;
        // num_t writes the view-space coordinates the capture reads.
        let mut model = Model {
            num_points: 3,
            point_x: Some(vec![-50, 50, 50]),
            point_y: Some(vec![-50, -50, 50]),
            point_z: Some(vec![0, 0, 0]),
            num_faces: 1,
            num_t: 1,
            face_vertex_a: Some(vec![0]),
            face_vertex_b: Some(vec![2]),
            face_vertex_c: Some(vec![1]),
            face_colour_a: Some(vec![SHADE]),
            face_colour_b: Some(vec![SHADE]),
            face_colour_c: Some(vec![SHADE]),
            ..Model::default()
        };
        model.calc_bounding_cylinder();
        let mut map = PixMap::new(512, 334);
        let mut surface = Pix2D::with_pixels(&mut map.pixels, map.width, map.height);
        pix.set_render_clipping(&surface);
        let error = model
            .obj_render(&mut pix, &mut surface, [0, 0, 0], 0, [0, 0, 512])
            .expect_err("zero capture budget must reject the obj_render face");
        assert_eq!(error.resource(), RenderResource::Capture);
        assert_eq!(
            budget
                .for_resource(RenderResource::Capture)
                .expect("Capture is a byte-budget resource")
                .live(),
            0,
            "the rejected capture must retain no bytes"
        );
        assert!(
            pix.capture.as_ref().unwrap().vertices().is_empty(),
            "the rejected capture must retain no vertices"
        );
    }

    #[test]
    fn tile_model_boxes_share_one_budget_charge_and_release_on_clear_and_drop() {
        let tile_bytes = std::mem::size_of::<TileModels>();
        #[cfg(target_pointer_width = "64")]
        assert_eq!(tile_bytes, 4704);

        let world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        let mut render = RenderWorld::new();
        render.slot(&world, 0, 1, 1).unwrap();
        let index = render.tile_index(&world, 0, 1, 1);
        render.linked_slot(index).unwrap();
        assert!(render.tile_model_charge.is_none());

        let expected = 2 * tile_bytes;
        let refused = fixture(0, expected - 1);
        let refused_head = refused
            .for_resource(RenderResource::HeadMisc)
            .expect("HeadMisc is a byte-budget resource");
        {
            let _scope = refused.scope();
            let error = render.bind_head_budget().unwrap_err();
            assert_eq!(error.resource(), RenderResource::HeadMisc);
        }
        assert!(render.head_misc.is_none());
        assert!(render.tile_model_charge.is_none());
        assert_eq!(refused_head.live(), 0);

        let budget = fixture(0, expected);
        let head = budget
            .for_resource(RenderResource::HeadMisc)
            .expect("HeadMisc is a byte-budget resource");
        {
            let _scope = budget.scope();
            render.bind_head_budget().unwrap();
        }
        assert_eq!(render.tile_model_charge.as_ref().unwrap().bytes(), expected);
        assert_eq!(head.live(), expected);

        let retained_before = render.retained_render_bytes().1;
        render.clear_tile_models();
        assert_eq!(retained_before - render.retained_render_bytes().1, expected);
        assert_eq!(head.live(), 0);

        {
            let _scope = budget.scope();
            render.slot(&world, 0, 1, 1).unwrap();
        }
        assert_eq!(
            render.tile_model_charge.as_ref().unwrap().bytes(),
            tile_bytes
        );
        drop(render);
        assert_eq!(head.live(), 0);
    }

    #[test]
    fn tile_model_box_budget_refusal_precedes_box_allocation() {
        let world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        let mut render = RenderWorld::new();
        let index = render.tile_index(&world, 0, 1, 1);
        render.grow_tile_models(index).unwrap();
        let vector_bytes =
            render.tile_models.capacity() * std::mem::size_of::<Option<Box<TileModels>>>();
        let tile_bytes = std::mem::size_of::<TileModels>();
        let budget = fixture(0, vector_bytes + tile_bytes - 1);
        let head = budget
            .for_resource(RenderResource::HeadMisc)
            .expect("HeadMisc is a byte-budget resource");
        let _scope = budget.scope();

        ALLOCATION_CALLS.with(|count| count.set(Some(0)));
        let error = match render.slot(&world, 0, 1, 1) {
            Err(error) => error,
            Ok(_) => panic!("tile model must be refused before Box allocation"),
        };
        let allocations = ALLOCATION_CALLS.with(|count| count.replace(None).unwrap());

        assert_eq!(error.resource(), RenderResource::HeadMisc);
        assert_eq!(allocations, 0, "tile admission precedes Box allocation");
        assert!(render.tile_models[index].is_none());
        assert!(render.tile_model_charge.is_none());
        assert_eq!(head.live(), vector_bytes);
    }

    #[test]
    fn detached_tile_model_charge_releases_on_unwind() {
        let world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        let mut render = RenderWorld::new();
        let budget = fixture(0, usize::MAX);
        let head = budget
            .for_resource(RenderResource::HeadMisc)
            .expect("HeadMisc is a byte-budget resource");
        let _scope = budget.scope();
        render.slot(&world, 0, 1, 1).unwrap();
        let index = render.tile_index(&world, 0, 1, 1);
        let tile_bytes = std::mem::size_of::<TileModels>();
        let before = head.live();

        let unwind = catch_unwind(AssertUnwindSafe(|| {
            let detached = render.take_tile_model_box(index, false);
            assert!(detached.tile.is_some());
            assert!(detached.charge.is_some());
            panic!("exercise detached tile model cleanup");
        }));

        assert!(unwind.is_err());
        assert!(render.tile_models[index].is_none());
        assert_eq!(render.tile_model_charge.as_ref().unwrap().bytes(), 0);
        assert_eq!(head.live(), before - tile_bytes);
    }
}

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
