use super::super::*;
use super::{LocExtent, LocWord, ScenePos};
use client::config::LocType;
use client::dash3d::LocShape;
use std::collections::HashMap;
use std::sync::Arc;

/// Definition-derived projection facts: the published name per loc id and
/// the model extent per model variant. The rows of a loc rebuild then read
/// each model once per scene instead of rebuilding (and hill-skewing) it for
/// every placed loc. Entries depend only on the loaded config tables; the
/// scene base only bounds how long they are kept.
#[derive(Default)]
pub(in crate::snapshot) struct ProjectionDefCache {
    base: Option<(usize, i32, i32)>,
    names: HashMap<i32, Option<Arc<str>>>,
    models: HashMap<ModelKey, Option<ModelExtent>>,
}

impl ProjectionDefCache {
    /// Keep the entries while the scene base is unchanged; drop them when
    /// the scene moves.
    pub(super) fn enter_scene(&mut self, base: (usize, i32, i32)) {
        if self.base != Some(base) {
            self.base = Some(base);
            self.names.clear();
            self.models.clear();
        }
    }

    fn name(&mut self, id: i32, def: Option<&LocType>) -> Option<Arc<str>> {
        self.names
            .entry(id)
            .or_insert_with(|| projected_loc_name(def))
            .clone()
    }

    /// `projected_model`'s extent for `def`. Corner heights only reach the
    /// model through hill skew, so other models share one entry.
    fn model(&mut self, source: &ProjectionLocSource<'_>, def: &LocType) -> Option<ModelExtent> {
        let key = ModelKey {
            id: (source.word.typecode >> 14) & 0x7fff,
            rank: loc_layer_rank(source.layer),
            info: source.word.info & 0xdf,
            heights: if def.hillskew {
                source.extent.heights
            } else {
                [0; 4]
            },
        };
        *self
            .models
            .entry(key)
            .or_insert_with(|| model_extent(source, def))
    }
}

/// The bounds of `projected_model`'s render model.
fn model_extent(source: &ProjectionLocSource<'_>, def: &LocType) -> Option<ModelExtent> {
    let model = projected_model(source, def)?;
    Some(ModelExtent {
        min_y: model.min_y,
        max_y: model.max_y,
        radius: model.radius,
    })
}

/// Every input of `projected_model`: the loc id, its layer, the shape and
/// angle bits of the info byte, and the corner heights when they apply.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ModelKey {
    id: i32,
    rank: i32,
    info: i32,
    heights: [i32; 4],
}

/// The render-model bounds a projected loc reads.
#[derive(Clone, Copy)]
struct ModelExtent {
    min_y: i32,
    max_y: i32,
    radius: i32,
}

/// Borrowed decode context for one projected loc layer.
#[derive(Clone, Copy)]
pub(super) struct ProjectionLocSource<'a> {
    pub(super) cache: &'a Cache,
    pub(super) word: LocWord,
    pub(super) layer: LocLayer,
    pub(super) level: i32,
    pub(super) pos: ScenePos,
    pub(super) extent: LocExtent,
}

pub(super) fn projection_loc_view(
    defs: &mut ProjectionDefCache,
    source: ProjectionLocSource<'_>,
) -> ProjectionLocView {
    let id = (source.word.typecode >> 14) & 0x7fff;
    let def = source.cache.locs.get(id as usize);
    let name = defs.name(id, def);
    let used_scene_footprint = source.layer == LocLayer::Ground;
    let (mut half_width, mut half_length) = projected_half_extents(
        source.extent.tiles,
        def.map_or(1, |loc| loc.width),
        def.map_or(1, |loc| loc.length),
        used_scene_footprint,
    );
    let mut top_height = 128;
    if let Some(def) = def {
        if let Some(wall_angle) = source.extent.wall_angle {
            let thin = wall_thin(def.wallwidth);
            if wall_thins_length(wall_angle) {
                half_length = thin;
            } else {
                half_width = thin;
            }
        }
        let model = defs.model(&source, def);
        if let Some(model) = model {
            top_height = if model.min_y > 0 {
                model.min_y
            } else if model.max_y > 0 {
                model.max_y
            } else {
                128
            };
            if !used_scene_footprint
                && model.radius > 0
                && def.width <= 1
                && def.length <= 1
                && source.extent.wall_angle.is_none()
            {
                let radius = model.radius.min(192);
                half_width = half_width.max(radius);
                half_length = half_length.max(radius);
            }
        }
    }
    ProjectionLocView {
        id,
        name,
        level: source.level,
        rank: loc_layer_rank(source.layer),
        scene_x: source.pos.scene_x,
        scene_z: source.pos.scene_z,
        min_tile_x: source.extent.tiles.0,
        max_tile_x: source.extent.tiles.1,
        min_tile_z: source.extent.tiles.2,
        max_tile_z: source.extent.tiles.3,
        half_width,
        half_length,
        top_height,
        shape: source.word.info & 0x1f,
        angle: (source.word.info >> 6) & 0x3,
        blocks: def.is_some_and(|loc| loc.blockwalk || loc.blockrange),
    }
}

fn projected_loc_name(def: Option<&LocType>) -> Option<Arc<str>> {
    match def {
        Some(def) if !def.name.is_empty() => Some(Arc::<str>::from(def.name.as_str())),
        _ => None,
    }
}

/// The half-extents a projected loc spans: the scene-tile footprint for
/// ground locs, the definition footprint otherwise (both floored at half
/// a tile).
fn projected_half_extents(
    tiles: (i32, i32, i32, i32),
    width: i32,
    length: i32,
    used_scene_footprint: bool,
) -> (i32, i32) {
    let (min_tile_x, max_tile_x, min_tile_z, max_tile_z) = tiles;
    if used_scene_footprint {
        (
            max_tile_x
                .saturating_sub(min_tile_x)
                .saturating_add(1)
                .saturating_mul(64)
                .max(32),
            max_tile_z
                .saturating_sub(min_tile_z)
                .saturating_add(1)
                .saturating_mul(64)
                .max(32),
        )
    } else {
        (
            width.saturating_mul(64).max(32),
            length.saturating_mul(64).max(32),
        )
    }
}

/// A wall's thin dimension: `wallwidth` clamped into the engine's band.
fn wall_thin(wallwidth: i32) -> i32 {
    if wallwidth == 0 { 16 } else { wallwidth }.clamp(8, 40)
}

/// Whether a wall's thin dimension applies to its length axis.
fn wall_thins_length(wall_angle: i32) -> bool {
    let normalised = wall_angle.rem_euclid(2048);
    normalised < 256 || (896..1152).contains(&normalised) || normalised >= 1792
}

fn projected_model_shape(layer: LocLayer, shape: i32) -> i32 {
    match layer {
        LocLayer::Wall => shape,
        LocLayer::Ground if shape == LocShape::CENTREPIECE_DIAGONAL => {
            LocShape::CENTREPIECE_STRAIGHT
        }
        LocLayer::Ground => shape,
        LocLayer::GroundDecoration => LocShape::GROUND_DECOR,
        LocLayer::WallDecoration => LocShape::WALLDECOR_STRAIGHT_NOOFFSET,
    }
}

fn projected_model_angle(layer: LocLayer, shape: i32, angle: i32) -> i32 {
    match layer {
        LocLayer::Wall if shape == LocShape::WALL_L => angle + 4,
        LocLayer::Wall | LocLayer::Ground | LocLayer::GroundDecoration => angle,
        LocLayer::WallDecoration => 0,
    }
}

/// The loc's render model, with the WALL_L fallback of the native renderer.
fn projected_model(
    source: &ProjectionLocSource<'_>,
    def: &LocType,
) -> Option<std::sync::Arc<client::dash3d::model::RenderModel>> {
    let shape = source.word.info & 0x1f;
    let angle = (source.word.info >> 6) & 0x3;
    let model = def.get_model_shared(
        source.cache,
        projected_model_shape(source.layer, shape),
        projected_model_angle(source.layer, shape, angle),
        source.extent.heights[0],
        source.extent.heights[1],
        source.extent.heights[2],
        source.extent.heights[3],
        -1,
    );
    if model.is_some() || !(source.layer == LocLayer::Wall && shape == LocShape::WALL_L) {
        return model;
    }
    def.get_model_shared(
        source.cache,
        LocShape::WALL_L,
        (angle + 1) & 0x3,
        source.extent.heights[0],
        source.extent.heights[1],
        source.extent.heights[2],
        source.extent.heights[3],
        -1,
    )
}

fn loc_layer_rank(layer: LocLayer) -> i32 {
    match layer {
        LocLayer::Wall => 0,
        LocLayer::Ground => 1,
        LocLayer::WallDecoration => 2,
        LocLayer::GroundDecoration => 3,
    }
}
