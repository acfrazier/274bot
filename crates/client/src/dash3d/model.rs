// Port of `~/experiments/Server/webclient/src/dash3d/Model.ts` — the model
// decode, transforms, lighting and animation machinery needed to build scene
// models (`REBUILD_NORMAL` loc placement, entities), plus the render half
// (`objRender`, `worldRender`, `render2`/`render3`, mouse picking). The
// render statics that TS keeps process-wide (`vertexScreenX/Y/Z`, the depth
// and priority buckets, `mouseCheck`/`pickedCount`) live on the per-client
// `Pix3DDraw.model_scratch` and pick fields; the TS `Pix2D` statics become
// the bound `Pix2D` surface.
//
// TS statics (`meta`, `provider`, `tempModel`, the scratch buffers, the
// oX/oY/oZ anim origin) live on a process-wide store. The TS `tempModel`
// singleton and shared-array `copyForAnim`/`set` aliasing are replaced with
// owned copies: single-threaded behaviour is identical and the port stays
// `Send`.
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use crate::render::budget::{BudgetCharge, ByteBudget, RenderBudget, RenderLimit, RenderResource};

use crate::dash3d::store::ModelStore as GeometryStore;
use crate::dash3d::{AnimFrame, PointNormal};
use crate::datastruct::linkable::{LinkableTrait, Links};
use crate::graphics::{Pix2D, Pix3D, Pix3DDraw, TextureSpace};
use crate::io::Packet;

/// OnDemand hook the loader calls when a model id has no unpacked metadata.
pub trait ModelProvider: Send {
    fn request_model(&mut self, id: i32);
}

/// Sharing flags passed to [`Model::copy_for_anim`] and
/// [`Model::try_copy_for_anim`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnimCopyFlags {
    pub share_colours: bool,
    pub share_alpha: bool,
    pub share_vertices: bool,
}

/// Copy flags passed to [`Model::hill_skew_copy`] and
/// [`Model::try_hill_skew_copy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HillSkewCopyFlags {
    pub copy_vertex_y: bool,
    pub copy_faces: bool,
}

pub struct ModelMeta {
    src: Option<Vec<u8>>,
    num_points: i32,
    num_faces: i32,
    num_t: i32,
    vertex_order_offset: i32,
    vertex_x_offset: i32,
    vertex_y_offset: i32,
    vertex_z_offset: i32,
    vertex_label_offset: i32,
    face_index_offset: i32,
    face_index_order_offset: i32,
    face_colour_offset: i32,
    face_render_type_offset: i32,
    face_priority_offset: i32,
    face_alpha_offset: i32,
    face_label_offset: i32,
    face_texture_axis_offset: i32,
}
struct ModelCursor<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> ModelCursor<'a> {
    fn at(data: &'a [u8], position: usize) -> Self {
        Self { data, position }
    }

    fn g1(&mut self) -> i32 {
        assert!(self.position < self.data.len());
        let value = self.data[self.position] as i32;
        self.position += 1;
        value
    }

    fn g2(&mut self) -> i32 {
        assert!(self
            .position
            .checked_add(2)
            .is_some_and(|end| end <= self.data.len()));
        let value = u16::from_be_bytes([self.data[self.position], self.data[self.position + 1]]);
        self.position += 2;
        i32::from(value)
    }

    fn gsmarts(&mut self) -> i32 {
        if self.data[self.position] < 0x80 {
            self.g1() - 0x40
        } else {
            self.g2() - 0xc000
        }
    }
}

pub struct ModelStore {
    pub meta: Vec<Option<ModelMeta>>,
    pub provider: Option<Box<dyn ModelProvider + Send>>,
    pub loaded: i32,
}

// Process-wide by design: the unpacked model metadata + provider are the TS
// `Model.meta`/`provider` statics, which all clients share. The metadata is
// immutable once `unpack`ed (the design rule "mutable statics live on
// Client" is about per-client draw/type state), so a `Mutex` around the
// store only serialises concurrent decode requests. The `provider` is the
// OnDemand hook (a shared client resource), set once at startup.
static STORE: OnceLock<Mutex<ModelStore>> = OnceLock::new();

fn store() -> &'static Mutex<ModelStore> {
    STORE.get_or_init(|| {
        Mutex::new(ModelStore {
            meta: Vec::new(),
            provider: None,
            loaded: 0,
        })
    })
}

/// The metadata store for callers that treat a poisoned lock as fatal.
fn lock_store() -> MutexGuard<'static, ModelStore> {
    store().lock().expect("model metadata store lock poisoned")
}

// `expect` messages for the TS non-null geometry reads: every constructor
// allocates these arrays alongside the count that indexes them.
const VERTICES: &str = "model has vertex arrays for num_points";
const FACES: &str = "model has face vertex arrays for num_faces";
const TEXTURES: &str = "model has texture axes for num_t";
const UNLIT_COLOURS: &str = "unlit model keeps its face colours";
const LIT_COLOURS: &str = "lit model has per-vertex face colours";
const NORMALS: &str = "calculate_normals allocated point normals and face colours";

pub struct Model {
    pub links: Links,

    pub num_points: i32,
    pub point_x: Option<Vec<i32>>,
    pub point_y: Option<Vec<i32>>,
    pub point_z: Option<Vec<i32>>,

    pub num_faces: i32,
    pub face_vertex_a: Option<Vec<i32>>,
    pub face_vertex_b: Option<Vec<i32>>,
    pub face_vertex_c: Option<Vec<i32>>,
    pub face_render_type: Option<Vec<i32>>,
    pub face_priority: Option<Vec<i32>>,
    pub face_alpha: Option<Vec<i32>>,
    pub face_colour: Option<Vec<i32>>,
    pub priority: i32,

    pub num_t: i32,
    pub face_texture_p: Option<Vec<i32>>,
    pub face_texture_m: Option<Vec<i32>>,
    pub face_texture_n: Option<Vec<i32>>,

    pub vertex_label: Option<Vec<i32>>,
    pub face_label: Option<Vec<i32>>,
    pub label_vertices: Option<Vec<Option<Vec<i32>>>>,
    pub label_faces: Option<Vec<Option<Vec<i32>>>>,

    pub point_normal: Option<Vec<Option<PointNormal>>>,
    pub shared_point_normal: Option<Vec<Option<PointNormal>>>,

    pub max_y: i32,
    pub min_x: i32,
    pub max_x: i32,
    pub min_z: i32,
    pub max_z: i32,
    pub min_y: i32,

    pub obj_raise: i32,

    pub face_colour_a: Option<Vec<i32>>,
    pub face_colour_b: Option<Vec<i32>>,
    pub face_colour_c: Option<Vec<i32>>,

    pub use_aabb_mouse_check: bool,
    pub radius: i32,
    pub max_depth: i32,
    pub min_depth: i32,
}

impl Default for Model {
    fn default() -> Self {
        Model {
            links: Links::new(0),
            num_points: 0,
            point_x: None,
            point_y: None,
            point_z: None,
            num_faces: 0,
            face_vertex_a: None,
            face_vertex_b: None,
            face_vertex_c: None,
            face_render_type: None,
            face_priority: None,
            face_alpha: None,
            face_colour: None,
            priority: 0,
            num_t: 0,
            face_texture_p: None,
            face_texture_m: None,
            face_texture_n: None,
            vertex_label: None,
            face_label: None,
            label_vertices: None,
            label_faces: None,
            point_normal: None,
            shared_point_normal: None,
            max_y: 0,
            min_x: 0,
            max_x: 0,
            min_z: 0,
            max_z: 0,
            min_y: 0,
            obj_raise: 0,
            face_colour_a: None,
            face_colour_b: None,
            face_colour_c: None,
            use_aabb_mouse_check: false,
            radius: 0,
            max_depth: 0,
            min_depth: 0,
        }
    }
}

impl Clone for Model {
    fn clone(&self) -> Self {
        Self {
            links: self.links.clone(),
            num_points: self.num_points,
            point_x: self.point_x.clone(),
            point_y: self.point_y.clone(),
            point_z: self.point_z.clone(),
            num_faces: self.num_faces,
            face_vertex_a: self.face_vertex_a.clone(),
            face_vertex_b: self.face_vertex_b.clone(),
            face_vertex_c: self.face_vertex_c.clone(),
            face_render_type: self.face_render_type.clone(),
            face_priority: self.face_priority.clone(),
            face_alpha: self.face_alpha.clone(),
            face_colour: self.face_colour.clone(),
            priority: self.priority,
            num_t: self.num_t,
            face_texture_p: self.face_texture_p.clone(),
            face_texture_m: self.face_texture_m.clone(),
            face_texture_n: self.face_texture_n.clone(),
            vertex_label: self.vertex_label.clone(),
            face_label: self.face_label.clone(),
            label_vertices: self.label_vertices.clone(),
            label_faces: self.label_faces.clone(),
            point_normal: self.point_normal.clone(),
            shared_point_normal: self.shared_point_normal.clone(),
            max_y: self.max_y,
            min_x: self.min_x,
            max_x: self.max_x,
            min_z: self.min_z,
            max_z: self.max_z,
            min_y: self.min_y,
            obj_raise: self.obj_raise,
            face_colour_a: self.face_colour_a.clone(),
            face_colour_b: self.face_colour_b.clone(),
            face_colour_c: self.face_colour_c.clone(),
            use_aabb_mouse_check: self.use_aabb_mouse_check,
            radius: self.radius,
            max_depth: self.max_depth,
            min_depth: self.min_depth,
        }
    }
}

/// The eye orientation one frame projects with: the sine and cosine of the
/// eye pitch and yaw (TS `sinEyePitch`, `cosEyePitch`, `sinEyeYaw`,
/// `cosEyeYaw`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EyeTrig {
    pub sin_pitch: i32,
    pub cos_pitch: i32,
    pub sin_yaw: i32,
    pub cos_yaw: i32,
}

/// One TS `worldRender(yaw, sinEyePitch, cosEyePitch, sinEyeYaw, cosEyeYaw,
/// relativeX, relativeY, relativeZ, typecode)` call: the model's own `yaw`,
/// the frame's `eye`, the model origin `relative` to the eye as `[x, y, z]`
/// and the pick `typecode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldRenderArgs {
    pub yaw: i32,
    pub eye: EyeTrig,
    pub relative: [i32; 3],
    pub typecode: i32,
}

/// A model container that allocates budget metadata only for charged geometry.
/// The uncharged variant keeps the legacy inline layout in caches and scenes.
#[expect(
    clippy::large_enum_variant,
    reason = "uncharged models stay inline in caches and scenes; the const assert below pins RenderModel to Model's size"
)]
pub enum RenderModel {
    Uncharged(Model),
    Charged {
        model: Box<Model>,
        charge: BudgetCharge,
    },
}

const _: [(); std::mem::size_of::<Model>()] = [(); std::mem::size_of::<RenderModel>()];

impl From<Model> for RenderModel {
    fn from(model: Model) -> Self {
        Self::Uncharged(model)
    }
}

impl Default for RenderModel {
    fn default() -> Self {
        Model::default().into()
    }
}

impl Clone for RenderModel {
    fn clone(&self) -> Self {
        self.as_ref().clone().into()
    }
}

impl AsRef<Model> for Model {
    fn as_ref(&self) -> &Model {
        self
    }
}

impl AsRef<Model> for RenderModel {
    fn as_ref(&self) -> &Model {
        match self {
            Self::Uncharged(model) => model,
            Self::Charged { model, .. } => model,
        }
    }
}

impl std::ops::Deref for RenderModel {
    type Target = Model;

    fn deref(&self) -> &Model {
        self.as_ref()
    }
}

impl std::ops::DerefMut for RenderModel {
    fn deref_mut(&mut self) -> &mut Model {
        match self {
            Self::Uncharged(model) => model,
            Self::Charged { model, .. } => model,
        }
    }
}

impl LinkableTrait for RenderModel {
    fn links(&self) -> &Links {
        &self.links
    }

    fn links_mut(&mut self) -> &mut Links {
        &mut self.links
    }

    fn sentinel() -> Self {
        Self::default()
    }
}

impl RenderModel {
    fn charged(model: Model, charge: BudgetCharge) -> Self {
        Self::Charged {
            model: Box::new(model),
            charge,
        }
    }

    fn charged_bytes(bytes: usize) -> Option<usize> {
        bytes.checked_add(std::mem::size_of::<Model>())
    }

    pub fn retained_bytes(&self) -> usize {
        let bytes = self.as_ref().retained_bytes();
        match self {
            Self::Uncharged(_) => bytes,
            Self::Charged { .. } => Self::charged_bytes(bytes).unwrap_or(usize::MAX),
        }
    }

    pub(crate) fn has_render_charge_for(&self, budget: &ByteBudget) -> bool {
        matches!(self, Self::Charged { charge, .. } if charge.belongs_to(budget))
    }

    fn resize_render_charge(
        &mut self,
        budget: &ByteBudget,
        bytes: usize,
    ) -> Result<(), RenderLimit> {
        // Cache and sentinel models remain uncharged; only render-owned models may resize.
        debug_assert!(
            matches!(self, Self::Charged { .. }),
            "render charge resizing requires a charged model"
        );
        match self {
            Self::Charged { charge, .. } if charge.belongs_to(budget) => charge.resize(
                Self::charged_bytes(bytes)
                    .ok_or_else(|| Model::render_error_for_overflow(budget))?,
            ),
            _ => Err(Model::render_error_for_overflow(budget)),
        }
    }

    pub fn try_into_arc_for_render(
        mut self,
        budget: &ByteBudget,
    ) -> Result<Arc<Self>, RenderLimit> {
        let bytes = self
            .as_ref()
            .retained_bytes()
            .checked_add(2 * std::mem::size_of::<usize>())
            .ok_or_else(|| Model::render_error_for_overflow(budget))?;
        self.resize_render_charge(budget, bytes)?;
        Ok(Arc::new(self))
    }

    pub fn try_set_for_render(
        &mut self,
        src: &Model,
        share_alpha: bool,
        budget: &ByteBudget,
    ) -> Result<(), RenderLimit> {
        let new_bytes = Model::checked_set_bytes(src)
            .ok_or_else(|| Model::render_error_for_overflow(budget))?;
        let old_payload = self.as_ref().retained_bytes() - std::mem::size_of::<Model>();
        let peak = new_bytes
            .checked_add(old_payload)
            .ok_or_else(|| Model::render_error_for_overflow(budget))?;
        self.resize_render_charge(budget, peak)?;
        self.set(src, share_alpha);
        self.resize_render_charge(budget, self.as_ref().retained_bytes())
    }

    pub fn try_prepare_owned_for_anim(&mut self, budget: &ByteBudget) -> Result<(), RenderLimit> {
        if self.face_alpha.is_none() {
            let alpha_bytes = (self.num_faces as usize)
                .checked_mul(std::mem::size_of::<i32>())
                .ok_or_else(|| Model::render_error_for_overflow(budget))?;
            let peak = self
                .as_ref()
                .retained_bytes()
                .checked_add(alpha_bytes)
                .ok_or_else(|| Model::render_error_for_overflow(budget))?;
            self.resize_render_charge(budget, peak)?;
        }
        self.prepare_owned_for_anim();
        self.resize_render_charge(budget, self.as_ref().retained_bytes())
    }

    pub fn try_prepare_anim_for_render(&mut self, budget: &ByteBudget) -> Result<(), RenderLimit> {
        let vertex_bytes = Model::checked_label_table_bytes(self.vertex_label.as_ref())
            .ok_or_else(|| Model::render_error_for_overflow(budget))?;
        let face_bytes = Model::checked_label_table_bytes(self.face_label.as_ref())
            .ok_or_else(|| Model::render_error_for_overflow(budget))?;
        let peak = self
            .as_ref()
            .retained_bytes()
            .checked_add(vertex_bytes)
            .and_then(|bytes| bytes.checked_add(face_bytes))
            .ok_or_else(|| Model::render_error_for_overflow(budget))?;
        self.resize_render_charge(budget, peak)?;
        self.prepare_anim();
        self.resize_render_charge(budget, self.as_ref().retained_bytes())
    }

    /// Budgeted `calculate_normals`; `light` is the `[x, y, z]` light
    /// direction.
    pub fn try_calculate_normals_for_render(
        &mut self,
        ambient: i32,
        contrast: i32,
        light: [i32; 3],
        do_not_share_light: bool,
        budget: &ByteBudget,
    ) -> Result<(), RenderLimit> {
        let [x, y, z] = light;
        let peak = self
            .checked_calculate_normals_peak_bytes(do_not_share_light)
            .ok_or_else(|| Model::render_error_for_overflow(budget))?;
        self.resize_render_charge(budget, peak)?;
        self.calculate_normals(ambient, contrast, x, y, z, do_not_share_light);
        self.resize_render_charge(budget, self.as_ref().retained_bytes())
    }
}

impl LinkableTrait for Model {
    fn links(&self) -> &Links {
        &self.links
    }
    fn links_mut(&mut self) -> &mut Links {
        &mut self.links
    }
    fn sentinel() -> Self {
        Model::default()
    }
}

mod anim;
mod budget;
mod combine;
mod decode;
mod geometry;
mod lifecycle;
mod normals;
mod project;
mod raster;
mod render2;

#[cfg(test)]
mod render_budget_tests {
    use super::*;
    use crate::dash3d::store::tests::CACHE_LOCK;
    use crate::render::budget::{ByteBudget, RenderResource};
    use std::panic::{catch_unwind, AssertUnwindSafe};

    const MODEL_BYTES: &[u8] = &[
        7, 7, 7, 1, 0x40, 0x41, 0x41, 0x00, 0xFF, 0x40, 0x68, 0x18, 0x68, 0x40, 0x18, 0x40, 0x40,
        0x40, 0, 3, 0, 1, 0, 0, 0, 0, 0, 0, 0, 3, 0, 3, 0, 3, 0, 3,
    ];

    fn expect_limit<T>(result: Result<T, RenderLimit>) -> RenderLimit {
        match result {
            Err(error) => error,
            Ok(_) => panic!("expected the render byte budget to reject the operation"),
        }
    }

    #[test]
    fn render_budget_rejects_before_model_decode_clone_or_merge_allocation() {
        let _guard = CACHE_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        Model::reset_for_tests();
        Model::unpack(0, Some(MODEL_BYTES));

        let measurement_budget = ByteBudget::new(RenderResource::SharedModels, usize::MAX);
        let measured = Model::try_load_shared_for_render(0, &measurement_budget)
            .unwrap()
            .unwrap();
        let shared_bytes = measured
            .retained_bytes()
            .checked_add(2 * std::mem::size_of::<usize>())
            .unwrap();
        let index_bytes = measurement_budget
            .live()
            .checked_sub(shared_bytes)
            .expect("shared model and LRU index are both charged");
        assert!(index_bytes > 0);
        drop(measured);
        Model::reset_for_tests();
        assert_eq!(measurement_budget.live(), 0);

        Model::unpack(0, Some(MODEL_BYTES));
        let limit = index_bytes.checked_add(shared_bytes).unwrap() - 1;
        let decode_budget = ByteBudget::new(RenderResource::SharedModels, limit);
        let error = expect_limit(Model::try_load_shared_for_render(0, &decode_budget));
        assert_eq!(error.resource(), RenderResource::SharedModels);
        assert_eq!(decode_budget.live(), index_bytes);
        assert_eq!(store().lock().unwrap().loaded, 0);
        assert_eq!(
            GeometryStore::instance()
                .lock()
                .unwrap()
                .model_load_count(0),
            0
        );
        Model::reset_for_tests();
        assert_eq!(decode_budget.live(), 0);

        Model::unpack(1, Some(MODEL_BYTES));
        let source = Model::load(1).unwrap();
        let loaded_before = store().lock().unwrap().loaded;
        let clone_budget = ByteBudget::new(RenderResource::TempModels, 0);
        let error = expect_limit(source.try_clone_for_render(&clone_budget));
        assert_eq!(error.resource(), RenderResource::TempModels);
        assert_eq!(clone_budget.live(), 0);

        let models = [Some(source)];
        let merge_budget = ByteBudget::new(RenderResource::TempModels, 0);
        let error = expect_limit(Model::try_combine_for_anim(&models, 1, &merge_budget));
        assert_eq!(error.resource(), RenderResource::TempModels);
        assert_eq!(merge_budget.live(), 0);
        assert_eq!(store().lock().unwrap().loaded, loaded_before);
        Model::reset_for_tests();
    }
    #[test]
    fn shared_cache_promotion_charges_arc_without_redecoding_and_eviction_releases_it() {
        let _guard = CACHE_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        Model::reset_for_tests();
        Model::unpack(0, Some(MODEL_BYTES));

        let uncharged = Model::load_shared(0).unwrap();
        assert!(matches!(uncharged.as_ref(), RenderModel::Uncharged(_)));
        let uncharged_bytes = uncharged.retained_bytes();
        let load_count = GeometryStore::instance()
            .lock()
            .unwrap()
            .model_load_count(0);

        let budget = ByteBudget::new(RenderResource::SharedModels, usize::MAX);
        let promoted = Model::try_load_shared_for_render(0, &budget)
            .unwrap()
            .unwrap();
        assert!(matches!(promoted.as_ref(), RenderModel::Charged { .. }));
        assert!(promoted.has_render_charge_for(&budget));
        assert!(!std::sync::Arc::ptr_eq(&uncharged, &promoted));
        assert_eq!(uncharged.retained_bytes(), uncharged_bytes);

        let cached = Model::load_shared(0).unwrap();
        assert!(std::sync::Arc::ptr_eq(&cached, &promoted));
        assert!(cached.has_render_charge_for(&budget));
        drop(cached);
        assert_eq!(
            GeometryStore::instance()
                .lock()
                .unwrap()
                .model_load_count(0),
            load_count
        );

        let charged_bytes = Model::shared_bytes_for_model(&promoted).unwrap();
        let index_bytes = budget
            .live()
            .checked_sub(charged_bytes)
            .expect("shared model index is charged with the model");
        assert!(index_bytes > 0);
        assert_eq!(budget.live(), charged_bytes + index_bytes);

        drop(promoted);
        let mut store = GeometryStore::instance().lock().unwrap();
        assert!(
            crate::render::store::reserve_shared_bytes(&mut store, &budget, usize::MAX).is_err()
        );
        assert!(store.find_model(0).is_none());
        assert_eq!(budget.live(), index_bytes);
        drop(store);

        assert!(matches!(uncharged.as_ref(), RenderModel::Uncharged(_)));
        assert_eq!(uncharged.retained_bytes(), uncharged_bytes);
        drop(uncharged);
        Model::reset_for_tests();
        assert_eq!(budget.live(), 0);
    }

    #[test]
    fn model_render_charge_recovers_on_drop_and_unwind() {
        let _guard = CACHE_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        Model::reset_for_tests();
        Model::unpack(0, Some(MODEL_BYTES));
        let source = Model::load(0).unwrap();
        let limit = source.retained_bytes().checked_mul(2).unwrap();
        let budget = ByteBudget::new(RenderResource::TempModels, limit);

        let cloned = source.try_clone_for_render(&budget).unwrap();
        assert!(budget.live() > 0);
        drop(cloned);
        assert_eq!(budget.live(), 0);

        let unwind = catch_unwind(AssertUnwindSafe(|| {
            let _cloned = source.try_clone_for_render(&budget).unwrap();
            panic!("release the model charge during unwind");
        }));
        assert!(unwind.is_err());
        assert_eq!(budget.live(), 0);
        Model::reset_for_tests();
    }

    #[test]
    fn model_retained_bytes_include_nested_label_capacities() {
        let mut vertices = Vec::with_capacity(3);
        vertices.push(Some(Vec::with_capacity(5)));
        vertices.push(None);
        vertices[0].as_mut().unwrap().extend([1, 2, 3]);

        let mut faces = Vec::with_capacity(2);
        faces.push(Some(Vec::with_capacity(4)));
        faces[0].as_mut().unwrap().extend([4, 5]);

        let vertex_bytes = vertices.capacity() * std::mem::size_of::<Option<Vec<i32>>>()
            + vertices
                .iter()
                .flatten()
                .map(|label| label.capacity() * std::mem::size_of::<i32>())
                .sum::<usize>();
        let face_bytes = faces.capacity() * std::mem::size_of::<Option<Vec<i32>>>()
            + faces
                .iter()
                .flatten()
                .map(|label| label.capacity() * std::mem::size_of::<i32>())
                .sum::<usize>();
        let model = Model {
            label_vertices: Some(vertices),
            label_faces: Some(faces),
            ..Model::default()
        };

        let expected = std::mem::size_of::<Model>() + vertex_bytes + face_bytes;
        assert_eq!(model.retained_bytes(), expected);
    }
}
