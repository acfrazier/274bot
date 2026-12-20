use super::super::pix8::Pix8;

pub struct ModelScratch {
    pub vertex_screen_x: Vec<i32>,
    pub vertex_screen_y: Vec<i32>,
    pub vertex_screen_z: Vec<i32>,
    pub vertex_view_space_x: Vec<i32>,
    pub vertex_view_space_y: Vec<i32>,
    pub vertex_view_space_z: Vec<i32>,
    pub face_near_clipped: Vec<bool>,
    pub face_clipped_x: Vec<bool>,
    pub tmp_depth_face_count: Vec<i32>,
    pub tmp_depth_faces: Vec<i32>,
    pub tmp_priority_face_count: Vec<i32>,
    pub tmp_priority_faces: Vec<i32>,
    pub tmp_priority10_face_depth: Vec<i32>,
    pub tmp_priority11_face_depth: Vec<i32>,
    pub tmp_priority_depth_sum: Vec<i32>,
    pub clipped_x: Vec<i32>,
    pub clipped_y: Vec<i32>,
    pub clipped_colour: Vec<i32>,
    pub(crate) last_depth_range: (usize, usize),
}

impl Default for ModelScratch {
    fn default() -> Self {
        ModelScratch {
            vertex_screen_x: vec![0; 4096],
            vertex_screen_y: vec![0; 4096],
            vertex_screen_z: vec![0; 4096],
            vertex_view_space_x: vec![0; 4096],
            vertex_view_space_y: vec![0; 4096],
            vertex_view_space_z: vec![0; 4096],
            face_near_clipped: vec![false; 4096],
            face_clipped_x: vec![false; 4096],
            tmp_depth_face_count: vec![0; 1500],
            tmp_depth_faces: vec![0; 1500 * 512],
            tmp_priority_face_count: vec![0; 12],
            tmp_priority_faces: vec![0; 12 * 2000],
            tmp_priority10_face_depth: vec![0; 2000],
            tmp_priority11_face_depth: vec![0; 2000],
            tmp_priority_depth_sum: vec![0; 12],
            clipped_x: vec![0; 10],
            clipped_y: vec![0; 10],
            clipped_colour: vec![0; 10],
            last_depth_range: (usize::MAX, 0),
        }
    }
}

/// Per-client raster state, the mutable half of the TS Pix3D statics
/// (`scanline`, `originX/Y`, `trans`, `cycle`, `hclip`, `lowMem`/
/// `lowDetail`, and the texture pool) plus the TS `Model` render statics
/// (the `ModelScratch` projection buffers and the `mouseCheck` pick state),
/// which the 3D pass reads and fills. One instance per `Client`; a raster
/// pass binds a target surface (`Pix2D`) and calls `set_clipping` (or
/// `set_render_clipping`) before drawing into it, exactly as TS binds
/// `Pix2D.setPixels` then `setClipping`/`setRenderClipping`.
pub struct Pix3DDraw {
    /// Row offset of each scanline, `scanline[y] = width * y` (TS `scanline`).
    pub scanline: Vec<i32>,
    /// Screen origin, `(width / 2, height / 2)` of the current target.
    pub origin_x: i32,
    pub origin_y: i32,
    /// `trans` from TS: 0 opaque, otherwise 256 - alpha for the raster spans.
    pub trans: i32,
    /// Texture-use counter (`cycle`); `get_texels` stamps `tex_cycle` with it.
    pub cycle: i32,
    /// `hclip`: when true the raster spans clip x to the surface `size_x`
    /// instead of using the div-table gradient (set per face by Model/World).
    pub hclip: bool,
    /// `lowMem` from TS (client config): 128×128 textures halved, 4096-texel
    /// pool rows, coarser texture interpolation.
    pub low_mem: bool,
    /// `lowDetail` from TS (default true; ObjType turns it off while drawing
    /// 3D model sprites): gouraud raster packs 4 pixels per step.
    pub low_detail: bool,
    /// `textures` from TS: the 50 depacked `Pix8` textures.
    pub textures: Vec<Option<Pix8>>,
    /// `texTrans` from TS (private): whether each texture has a transparent
    /// (0) texel; drives the non-opaque texture raster.
    pub(super) tex_trans: [bool; 50],
    /// `texAverage` from TS (private): cached `getTextureAverage` results.
    /// `pub` so the renderer can mirror it onto `Client` for the sim's
    /// `finish_build` overlay read.
    pub tex_average: [i32; 50],
    /// `activeTexels` from TS: the current unpacked texel rows per texture.
    pub active_texels: Vec<Option<Vec<i32>>>,
    /// `texCycle` from TS: last `cycle` stamp per texture (LRU eviction).
    pub tex_cycle: [i32; 50],
    /// `texPal` from TS: the gamma-corrected texture palettes.
    pub tex_pal: Vec<Option<Vec<i32>>>,
    /// `numTextures` from TS: count of successfully depacked textures.
    pub num_textures: i32,
    /// `texelPool` from TS: pooled texel rows (16384 long in lowMem,
    /// 65536 otherwise), used as a stack of free rows.
    pub texel_pool: Option<Vec<Vec<i32>>>,
    /// `poolSize` from TS: number of free rows left in `texel_pool`.
    pub pool_size: i32,
    /// `opaque` from TS (private): whether the current texture raster writes
    /// every pixel (vs. skipping transparent ones).
    pub(super) opaque: bool,
    /// TS `Model.mouseCheck`/`mouseX`/`mouseY`/`pickedCount`/
    /// `pickedEntityTypecode`: the mouse-picking state `world_render` reads
    /// and fills. `gameDrawMain` sets `mouse_check=true`, zeroes
    /// `picked_count` and stores the viewport mouse before `render_all`.
    pub mouse_check: bool,
    pub mouse_x: i32,
    pub mouse_y: i32,
    pub picked_count: i32,
    pub picked_entity_typecode: Vec<i32>,
    /// TS `Model` render statics: the per-frame projection/depth scratch
    /// shared by `Model.worldRender`/`objRender`.
    pub model_scratch: ModelScratch,
    /// The wgpu scene capture: while `Some` (only inside
    /// `RenderWorld::capture_scene`), `Model.render3` and the ground passes
    /// append their triangles here in the painter's draw order instead of
    /// rasterizing into the bound surface.
    pub capture: Option<crate::render::world::SceneMesh>,
}

impl Default for Pix3DDraw {
    fn default() -> Self {
        Pix3DDraw {
            scanline: Vec::new(),
            origin_x: 0,
            origin_y: 0,
            trans: 0,
            cycle: 0,
            hclip: false,
            low_mem: false,
            low_detail: true,
            textures: vec![None; 50],
            tex_trans: [false; 50],
            tex_average: [0; 50],
            active_texels: vec![None; 50],
            tex_cycle: [0; 50],
            tex_pal: vec![None; 50],
            num_textures: 0,
            texel_pool: None,
            pool_size: 0,
            opaque: false,
            mouse_check: false,
            mouse_x: 0,
            mouse_y: 0,
            picked_count: 0,
            picked_entity_typecode: vec![0; 1000],
            model_scratch: ModelScratch::default(),
            capture: None,
        }
    }
}

/// One `texture_triangle`'s perspective texture mapping, shared by its
/// `texture_raster` spans: the texel row, and how far `u`, `v` and `w` move
/// per 8 screen pixels.
pub(super) struct TextureMap<'a> {
    pub(super) texels: &'a [i32],
    pub(super) u_stride: i32,
    pub(super) v_stride: i32,
    pub(super) w_stride: i32,
}

/// One `texture_raster` span: screen columns `x_a..x_b` of the row that
/// starts at `off`, shaded from `shade_a` to `shade_b`, with the texture
/// coordinates `u`, `v` and depth `w` at the row's screen origin.
pub(super) struct TextureSpan {
    pub(super) x_a: i32,
    pub(super) x_b: i32,
    pub(super) off: i32,
    pub(super) u: i32,
    pub(super) v: i32,
    pub(super) w: i32,
    pub(super) shade_a: i32,
    pub(super) shade_b: i32,
}

/// The texture-space triangle [`Pix3DDraw::texture_triangle`] maps onto a
/// face: the view-space positions of its texture vertices, per axis. Index 0
/// is the origin (TS `originX`/`originY`/`originZ`), index 1 the TS
/// `txB`/`tyB`/`tzB` vertex and index 2 the `txC`/`tyC`/`tzC` vertex.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureSpace {
    pub x: [i32; 3],
    pub y: [i32; 3],
    pub z: [i32; 3],
}
