//! Cache-model wireframes in the scene: which near NPCs and scenery draw
//! from their models, and how a wireframe is stood on the ground.
//!
//! Resolving is done once per fresh frame, before the stroke: the nearest
//! NPCs and scenery are looked up in the shared [`WireCache`] (which builds at
//! most a couple of wireframes a frame) and their wireframes held for the
//! stroke. Anything the cache cannot give yet is drawn as the stage 1 pawn or
//! hull box, so a missing model costs nothing but detail.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use client_adapter::snapshot::ConfigModels;

use crate::vector::model::{wireframe_of_models, Wireframe};
use crate::vector::phosphor::{Beam, Hidden};
use crate::vector::wire_cache::WireCache;

use super::draw::Painter;
use super::input::{PawnKind, SceneInput};
use super::project::{Pt, TILE};

/// Tiles from the player within which NPCs and scenery draw from their
/// models.
pub const NEAR_TILES: i32 = 12;
/// How many NPCs and how many scenery locs (nearest first) a frame draws
/// from models.
pub const MAX_NPC_MODELS: usize = 16;
pub const MAX_LOC_MODELS: usize = 24;
/// A model smaller than this many dots tall is drawn as its stage 1 stand-in.
pub const MIN_MODEL_DOTS: f32 = 10.0;
/// Edges that project shorter than this many dots are not stroked.
const MIN_EDGE_DOTS: f32 = 1.5;
/// Strokes a frame's models may spend between them, and one model.
pub const MODEL_BUDGET: usize = 2400;
const MODEL_EDGE_CAP: usize = 500;
/// The client's yaw circle.
const YAW_FULL: f32 = 2048.0;

/// Where wireframes come from: the model ids a thing uses, and the building
/// of a wireframe from model ids.
pub trait WireSource {
    /// The model ids of NPC type `id`.
    fn npc(&self, id: usize) -> Vec<i32>;
    /// The model ids loc type `id` shows in `shape`.
    fn loc(&self, id: usize, shape: i32) -> Vec<i32>;
    /// The model item `id` shows at stack size `count`.
    fn obj(&self, id: usize, count: i32) -> Option<i32>;
    /// The wireframe of `models`; `None` while it is not available.
    fn build(&self, models: &[i32]) -> Option<Wireframe>;
}

/// The process-wide config cache as a [`WireSource`].
pub struct ConfigSource(ConfigModels);

impl ConfigSource {
    /// The published cache, `None` until a client has loaded one.
    pub fn current() -> Option<Self> {
        client_adapter::snapshot::config_models().map(Self)
    }
}

impl WireSource for ConfigSource {
    fn npc(&self, id: usize) -> Vec<i32> {
        self.0.npc_models(id)
    }

    fn loc(&self, id: usize, shape: i32) -> Vec<i32> {
        self.0.loc_models(id, shape)
    }

    fn obj(&self, id: usize, count: i32) -> Option<i32> {
        self.0.obj_model(id, count)
    }

    fn build(&self, models: &[i32]) -> Option<Wireframe> {
        wireframe_of_models(models)
    }
}

/// What a paint needs to draw from models.
pub struct ModelFeed<'a> {
    pub cache: &'a mut WireCache,
    pub source: &'a dyn WireSource,
}

/// A wireframe stood on the ground at a scene position.
#[derive(Clone)]
pub struct Placed {
    pub wire: Arc<Wireframe>,
    pub x: f32,
    pub z: f32,
    /// The client's 2048-circle angle the model is turned by.
    pub yaw: i32,
}

/// The wireframes one frame draws from, by the index of the pawn or hull
/// they stand for (ascending).
#[derive(Default)]
pub struct ModelSet {
    npcs: Vec<(usize, Placed)>,
    locs: Vec<(usize, Placed)>,
    order: Vec<(f32, usize)>,
    /// The model ids of each NPC type and loc shape asked for while this
    /// scene shows, so a frame does not ask the source again.
    ids: HashMap<Uses, Box<[i32]>>,
}

/// What a list of model ids is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Uses {
    Npc(usize),
    Loc(usize, i32),
}

impl ModelSet {
    pub fn is_empty(&self) -> bool {
        self.npcs.is_empty() && self.locs.is_empty()
    }

    pub fn npc(&self, pawn: usize) -> Option<&Placed> {
        find(&self.npcs, pawn)
    }

    pub fn loc(&self, hull: usize) -> Option<&Placed> {
        find(&self.locs, hull)
    }

    /// Drop everything, keeping the buffers.
    pub fn clear(&mut self) {
        self.npcs.clear();
        self.locs.clear();
        self.order.clear();
    }

    /// Forget the model ids asked for: the next scene may come from another
    /// cache.
    pub fn forget_ids(&mut self) {
        self.ids.clear();
    }

    /// Choose and fetch this frame's models around `focus`.
    pub fn resolve(
        &mut self,
        input: &SceneInput,
        focus: Pt,
        feed: &mut ModelFeed<'_>,
        now: Instant,
    ) {
        self.clear();
        feed.cache.begin_frame();
        self.resolve_npcs(input, focus, feed, now);
        self.resolve_locs(input, focus, feed, now);
    }

    fn resolve_npcs(
        &mut self,
        input: &SceneInput,
        focus: Pt,
        feed: &mut ModelFeed<'_>,
        now: Instant,
    ) {
        let near = (NEAR_TILES as f32 * TILE).powi(2);
        self.order
            .extend(input.pawns.iter().enumerate().filter_map(|(index, pawn)| {
                let distance = (pawn.x - focus.x).powi(2) + (pawn.z - focus.z).powi(2);
                (pawn.kind == PawnKind::Npc && pawn.npc_type.is_some() && distance <= near)
                    .then_some((distance, index))
            }));
        nearest(&mut self.order, MAX_NPC_MODELS);
        for &(_, index) in &self.order {
            let pawn = &input.pawns[index];
            let npc = pawn.npc_type.unwrap_or_default();
            let models = self
                .ids
                .entry(Uses::Npc(npc))
                .or_insert_with(|| feed.source.npc(npc).into());
            let wire = feed.cache.get(models, now, |m| feed.source.build(m));
            if let Some(wire) = wire {
                self.npcs.push((
                    index,
                    Placed {
                        wire,
                        x: pawn.x,
                        z: pawn.z,
                        yaw: pawn.yaw,
                    },
                ));
            }
        }
        self.npcs.sort_by_key(|(index, _)| *index);
        self.order.clear();
    }

    fn resolve_locs(
        &mut self,
        input: &SceneInput,
        focus: Pt,
        feed: &mut ModelFeed<'_>,
        now: Instant,
    ) {
        let near = (NEAR_TILES as f32 * TILE).powi(2);
        self.order.extend(
            input
                .shapes
                .hulls
                .iter()
                .enumerate()
                .filter_map(|(index, hull)| {
                    let distance = (hull.x - focus.x).powi(2) + (hull.z - focus.z).powi(2);
                    (!hull.upper && distance <= near).then_some((distance, index))
                }),
        );
        nearest(&mut self.order, MAX_LOC_MODELS);
        for &(_, index) in &self.order {
            let hull = &input.shapes.hulls[index];
            let (id, shape) = (hull.loc.id.max(0) as usize, hull.loc.shape);
            let models = self
                .ids
                .entry(Uses::Loc(id, shape))
                .or_insert_with(|| feed.source.loc(id, shape).into());
            let wire = feed.cache.get(models, now, |m| feed.source.build(m));
            if let Some(wire) = wire {
                self.locs.push((
                    index,
                    Placed {
                        wire,
                        x: hull.x,
                        z: hull.z,
                        yaw: hull.loc.angle * 512,
                    },
                ));
            }
        }
        self.locs.sort_by_key(|(index, _)| *index);
        self.order.clear();
    }
}

fn find(list: &[(usize, Placed)], index: usize) -> Option<&Placed> {
    list.binary_search_by_key(&index, |(i, _)| *i)
        .ok()
        .map(|at| &list[at].1)
}

/// Keep the `count` smallest distances of `order`.
fn nearest(order: &mut Vec<(f32, usize)>, count: usize) {
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    order.truncate(count);
}

/// A frame's working buffers for placing wireframes (the vertices in the
/// scene, their projections and the faces' facing) and for the pick list.
#[derive(Default)]
pub struct WireScratch {
    points: Vec<Pt>,
    projected: Vec<[f32; 2]>,
    front: Vec<u8>,
    /// The frame's pick shapes, recorded as the scene strokes.
    pub(super) picks: super::pick::PickList,
}

impl<B: Beam> Painter<'_, B> {
    /// Stroke `placed` standing on the ground, if it is tall enough on screen
    /// to read. Returns whether it was drawn (the stand-in is not then).
    pub(super) fn wire(&mut self, placed: &Placed, energy: f32) -> bool {
        let wire = &*placed.wire;
        let foot = self.on_ground(placed.x, placed.z);
        if self.budget_models == 0 || self.dots_tall(foot, wire.height()) < MIN_MODEL_DOTS {
            return false;
        }
        let mut scratch = std::mem::take(self.scratch);
        self.place(wire, placed, foot, &mut scratch);
        wire.mark_front(&scratch.projected, &mut scratch.front);
        let mut spent = 0;
        for (a, b) in wire.visible_edges(&scratch.front) {
            let (pa, pb) = (scratch.projected[a as usize], scratch.projected[b as usize]);
            if pa[0].is_nan() || pb[0].is_nan() || self.too_short(pa, pb) {
                continue;
            }
            if spent == MODEL_EDGE_CAP || self.budget_models == 0 {
                break;
            }
            spent += 1;
            self.budget_models -= 1;
            self.line(
                scratch.points[a as usize],
                scratch.points[b as usize],
                energy,
            );
        }
        *self.scratch = scratch;
        true
    }

    /// The model's vertices in the scene and in NDC (NaN where behind the
    /// camera).
    fn place(&self, wire: &Wireframe, placed: &Placed, foot: Pt, scratch: &mut WireScratch) {
        let radius = wire.radius();
        let (sin, cos) = (placed.yaw as f32 * std::f32::consts::TAU / YAW_FULL).sin_cos();
        scratch.points.clear();
        scratch.projected.clear();
        for v in wire.vertices() {
            let (x, z) = (v[0] * radius, v[2] * radius);
            let point = Pt::new(
                placed.x + z * sin + x * cos,
                foot.y - (v[1] - wire.foot()) * radius,
                placed.z + z * cos - x * sin,
            );
            scratch.points.push(point);
            scratch.projected.push(
                self.proj
                    .project(point)
                    .map_or([f32::NAN; 2], |p| [p.x, p.y]),
            );
        }
    }

    fn too_short(&self, a: [f32; 2], b: [f32; 2]) -> bool {
        (a[0] - b[0]).hypot(a[1] - b[1]) * self.scale < MIN_EDGE_DOTS
    }

    /// Run `f` with strokes that a nearer surface covers drawn dotted
    /// instead of dropped: what must stay findable (the local player, the
    /// route) shows through walls.
    pub(super) fn dotted<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let was = std::mem::replace(&mut self.hidden, Hidden::Dotted);
        let result = f(self);
        self.hidden = was;
        result
    }
}

#[cfg(test)]
#[path = "models_tests.rs"]
mod tests;
