//! Core types for the render world: scene eye, model context, tile model
//! cache, and storage charge tracking.

use crate::config::Cache;
use crate::dash3d::SceneModel;
use crate::render::budget::BudgetCharge;

/// `calculateNormals` derives point normals from the vertex positions, so a
/// model carrying normals keeps them.
pub(super) const NORMALS_HAVE_POINTS: &str =
    "a model with point normals keeps its vertex positions";
/// Face render types index the face vertex arrays one-to-one.
pub(super) const FACES_HAVE_VERTICES: &str =
    "a model with face render types keeps its face vertices";

/// The 3D viewport (`area_game`) the scene is projected into.
pub(super) const SCENE_VIEW_W: i32 = 512;
pub(super) const SCENE_VIEW_H: i32 = 334;

/// A buffered sprite's `World.fill` draw rank: its tile-manhattan
/// `distance` from the eye tile and its scene position (the tie-break).
#[derive(Clone, Copy)]
pub(crate) struct SpriteRank {
    pub distance: i32,
    pub x: i32,
    pub z: i32,
}

/// Java `World.fill` sprite-buffer tie-break (`32f30626` World.java:1481-1488):
/// equal tile-manhattan distance prefers the larger wrapping `dx*dx+dz*dz`
/// from the camera (`cx`, `cz`), matching Java 32-bit `int` overflow.
pub(crate) fn sprite_farther_than(
    candidate: SpriteRank,
    best: SpriteRank,
    cx: i32,
    cz: i32,
) -> bool {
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

/// `World.visBacking[8][32][51][51]` flat row offset of the pitch/yaw pair
/// that `render_all` binds as `visBackingDirty`.
pub(super) const VIS_ROW_SIZE: usize = 51 * 51;

#[derive(Default)]
pub(crate) struct WorldStorageCharges {
    pub visibility: Option<BudgetCharge>,
    pub occluders: Option<BudgetCharge>,
    pub occlusion: Option<BudgetCharge>,
    pub sprite_buffer: Option<BudgetCharge>,
    pub tiles: Option<BudgetCharge>,
    pub linked: Option<BudgetCharge>,
    pub sprite_models: Option<BudgetCharge>,
    pub sprite_stamps: Option<BudgetCharge>,
    pub share_map: Option<BudgetCharge>,
    pub share_map2: Option<BudgetCharge>,
    pub fill_queue: Option<BudgetCharge>,
    pub overlays: Option<BudgetCharge>,
    pub dynamic_indices: Option<BudgetCharge>,
    pub dynamic_free: Option<BudgetCharge>,
    pub sprite_arena: Option<BudgetCharge>,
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

/// The lazily-resolved per-tile models (Task 3b), held by `RenderWorld`
/// keyed by the sim tile grid coordinates. Loc and ground-item stamps are
/// independent: item-stack changes must retain the locs' baked shared light.
#[derive(Default)]
pub(crate) struct TileModels {
    pub wall_model_stamp: i32,
    pub decor_model_stamp: i32,
    pub gd_model_stamp: i32,
    pub obj_model_stamp: i32,
    pub wall_model1: Option<SceneModel>,
    pub wall_model2: Option<SceneModel>,
    /// Placement identity for `wall_model2`. A non-2 LOC_ANIM may retain
    /// the cached Java `field1538` only while the wall itself remains.
    pub wall_model_key: Option<(i32, i32, Option<crate::dash3d::wall::WallModel2State>)>,
    pub decor_model: Option<SceneModel>,
    pub gd_model: Option<SceneModel>,
    pub obj_bottom: Option<SceneModel>,
    pub obj_middle: Option<SceneModel>,
    pub obj_top: Option<SceneModel>,
}

pub(crate) struct DetachedTileModels {
    // Keep the box first so its allocation drops before its detached charge.
    pub tile: Option<Box<TileModels>>,
    pub charge: Option<BudgetCharge>,
}

impl DetachedTileModels {
    pub fn empty() -> Self {
        Self {
            tile: None,
            charge: None,
        }
    }

    pub fn as_mut(&mut self) -> Option<&mut TileModels> {
        self.tile.as_deref_mut()
    }
}

pub(super) type PlacedLocModel = (i32, i32, i32, i32, crate::dash3d::model::RenderModel);
pub(super) type ObjModelSlots<'a> = (
    &'a mut Option<SceneModel>,
    &'a mut Option<SceneModel>,
    &'a mut Option<SceneModel>,
);

/// The per-frame camera the captured ground passes project with (the
/// `prepare_scene` fixed-point trig + eye).
#[derive(Clone, Copy)]
pub(crate) struct SceneCam {
    pub eye_x: i32,
    pub eye_y: i32,
    pub eye_z: i32,
    pub sin_pitch: i32,
    pub cos_pitch: i32,
    pub sin_yaw: i32,
    pub cos_yaw: i32,
}

/// Mutable split-borrow of [`World`]'s ground-pick outputs so `render_ground`
/// and `emit_ground` can borrow `&Ground` directly from `world.squares` without
/// cloning the 260-byte `Ground` struct per visible tile every frame.
pub(crate) struct GroundPick<'a> {
    pub click: bool,
    pub click_x: i32,
    pub click_y: i32,
    pub ground_x: &'a mut i32,
    pub ground_z: &'a mut i32,
}

/// One camera-space face vertex plus the per-vertex attributes that must be
/// interpolated when a face is clipped against the near plane (z = 50).
#[derive(Clone, Copy)]
pub(crate) struct ClipVertex {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub shade: i32,
    pub u: u32,
    pub v: u32,
}
