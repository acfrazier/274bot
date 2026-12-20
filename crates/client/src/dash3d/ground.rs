// Port of `~/experiments/Server/webclient/src/dash3d/Ground.ts`. The render
// draw buffers are static in the TS and only used by the render pass (the
// `World` instance carries them in this port).
//
// `GroundStamp` is the sim-side record of one `set_ground` call (rule 6 of
// the head design): the raw overlay inputs a headed build turns into a
// render-only `Ground`/`QuickGround` mesh. Unheaded builds store only this
// compact stamp (17 i32s, no heap); the renderer materializes the mesh from
// it on first paint after a build.
use crate::dash3d::quick_ground::QuickGroundColours;
use crate::dash3d::{QuickGround, Square, TerrainOverlayShape};
//
// `Clone` is for the render pass: `World::fill` hands the tile's ground to
// `render_ground` by value because the scene borrow would otherwise
// outlive the `&mut self` raster call (the TS passes the shared object).
// A tile's ground is at most 6 vertices / 6 faces, so the copy is trivial.
const FULL_SQUARE: i32 = 128;
const HALF_SQUARE: i32 = FULL_SQUARE / 2;
const CORNER_SMALL: i32 = FULL_SQUARE / 4;
const CORNER_BIG: i32 = (FULL_SQUARE * 3) / 4;

// shape points
const DEF_SHAPE_P: [&[i8]; 13] = [
    &[1, 3, 5, 7],
    &[1, 3, 5, 7],
    &[1, 3, 5, 7],
    &[1, 3, 5, 7, 6],
    &[1, 3, 5, 7, 6],
    &[1, 3, 5, 7, 6],
    &[1, 3, 5, 7, 6],
    &[1, 3, 5, 7, 2, 6],
    &[1, 3, 5, 7, 2, 8],
    &[1, 3, 5, 7, 2, 8],
    &[1, 3, 5, 7, 11, 12],
    &[1, 3, 5, 7, 11, 12],
    &[1, 3, 5, 7, 13, 14],
];

// shape faces
const DEF_SHAPE_F: [&[i8]; 13] = [
    &[0, 1, 2, 3, 0, 0, 1, 3],
    &[1, 1, 2, 3, 1, 0, 1, 3],
    &[0, 1, 2, 3, 1, 0, 1, 3],
    &[0, 0, 1, 2, 0, 0, 2, 4, 1, 0, 4, 3],
    &[0, 0, 1, 4, 0, 0, 4, 3, 1, 1, 2, 4],
    &[0, 0, 4, 3, 1, 0, 1, 2, 1, 0, 2, 4],
    &[0, 1, 2, 4, 1, 0, 1, 4, 1, 0, 4, 3],
    &[0, 4, 1, 2, 0, 4, 2, 5, 1, 0, 4, 5, 1, 0, 5, 3],
    &[0, 4, 1, 2, 0, 4, 2, 3, 0, 4, 3, 5, 1, 0, 4, 5],
    &[0, 0, 4, 5, 1, 4, 1, 2, 1, 4, 2, 3, 1, 4, 3, 5],
    &[
        0, 0, 1, 5, 0, 1, 4, 5, 0, 1, 2, 4, 1, 0, 5, 3, 1, 5, 4, 3, 1, 4, 2, 3,
    ],
    &[
        1, 0, 1, 5, 1, 1, 4, 5, 1, 1, 2, 4, 0, 0, 5, 3, 0, 5, 4, 3, 0, 4, 2, 3,
    ],
    &[
        1, 0, 5, 4, 1, 0, 1, 5, 0, 0, 4, 3, 0, 4, 5, 3, 0, 5, 2, 3, 0, 1, 2, 5,
    ],
];

/// Overlay ground is at most 6 vertices / 6 faces (`DEF_SHAPE_*`). Inline
/// arrays avoid 9 heap Vecs per overlay tile (tens of thousands per scene
/// × N clients — macOS malloc does not return those pages).
const GROUND_MAX: usize = 6;

#[derive(Clone)]
pub struct Ground {
    pub vertex_x: [i32; GROUND_MAX],
    pub vertex_y: [i32; GROUND_MAX],
    pub vertex_z: [i32; GROUND_MAX],
    pub vertex_count: u8,
    pub face_colour_a: [i32; GROUND_MAX],
    pub face_colour_b: [i32; GROUND_MAX],
    pub face_colour_c: [i32; GROUND_MAX],
    pub face_vertex_a: [i32; GROUND_MAX],
    pub face_vertex_b: [i32; GROUND_MAX],
    pub face_vertex_c: [i32; GROUND_MAX],
    pub face_count: u8,
    pub face_texture: Option<[i32; GROUND_MAX]>,
    pub flat: bool,
    pub minimap_underlay: i32,
    pub minimap_overlay: i32,
    pub overlay_shape: i32,
    pub overlay_rotation: i32,
}

#[derive(Default)]
struct GroundVertices {
    vertex_x: [i32; GROUND_MAX],
    vertex_y: [i32; GROUND_MAX],
    vertex_z: [i32; GROUND_MAX],
    vertex_count: u8,
    primary_colours: [i32; GROUND_MAX],
    secondary_colours: [i32; GROUND_MAX],
    flat: bool,
}

#[derive(Default)]
struct GroundFaces {
    face_colour_a: [i32; GROUND_MAX],
    face_colour_b: [i32; GROUND_MAX],
    face_colour_c: [i32; GROUND_MAX],
    face_vertex_a: [i32; GROUND_MAX],
    face_vertex_b: [i32; GROUND_MAX],
    face_vertex_c: [i32; GROUND_MAX],
    face_count: u8,
    face_texture: Option<[i32; GROUND_MAX]>,
}

struct GroundFaceInput {
    colour: i32,
    a: i32,
    b: i32,
    c: i32,
}

impl GroundVertices {
    fn new(x: i32, z: i32, stamp: &GroundStamp) -> Self {
        let points = DEF_SHAPE_P[stamp.shape as usize];
        let mut vertices = Self::default();
        debug_assert!(points.len() <= GROUND_MAX);
        let scene_x = x * FULL_SQUARE;
        let scene_z = z * FULL_SQUARE;
        for (v, &point) in points.iter().enumerate() {
            let point_type = rotate_point_type(point, stamp.rotation);
            let vertex = vertex_for_point(point_type, scene_x, scene_z, stamp);
            vertices.vertex_x[v] = vertex[0];
            vertices.vertex_y[v] = vertex[2];
            vertices.vertex_z[v] = vertex[1];
            vertices.primary_colours[v] = vertex[3];
            vertices.secondary_colours[v] = vertex[4];
        }
        vertices.vertex_count = points.len() as u8;
        vertices.flat = !(stamp.height_sw != stamp.height_se
            || stamp.height_sw != stamp.height_ne
            || stamp.height_sw != stamp.height_nw);
        vertices
    }
}

impl GroundFaces {
    fn new(stamp: &GroundStamp, vertices: &GroundVertices) -> Self {
        let paths = DEF_SHAPE_F[stamp.shape as usize];
        let face_count = paths.len() / 4;
        let mut faces = Self::default();
        debug_assert!(face_count <= GROUND_MAX);
        faces.face_count = face_count as u8;
        faces.face_texture = if stamp.texture != -1 {
            Some([0i32; GROUND_MAX])
        } else {
            None
        };
        for (t, path) in paths.as_chunks::<4>().0.iter().enumerate() {
            faces.build_face(
                t,
                GroundFaceInput {
                    colour: path[0] as i32,
                    a: rotate_face_vertex(path[1], stamp.rotation),
                    b: rotate_face_vertex(path[2], stamp.rotation),
                    c: rotate_face_vertex(path[3], stamp.rotation),
                },
                stamp,
                vertices,
            );
        }
        faces
    }

    fn build_face(
        &mut self,
        t: usize,
        input: GroundFaceInput,
        stamp: &GroundStamp,
        vertices: &GroundVertices,
    ) {
        self.face_vertex_a[t] = input.a;
        self.face_vertex_b[t] = input.b;
        self.face_vertex_c[t] = input.c;
        if input.colour == 0 {
            self.face_colour_a[t] = vertices.primary_colours[input.a as usize];
            self.face_colour_b[t] = vertices.primary_colours[input.b as usize];
            self.face_colour_c[t] = vertices.primary_colours[input.c as usize];
            if let Some(texture) = self.face_texture.as_mut() {
                texture[t] = -1;
            }
        } else {
            self.face_colour_a[t] = vertices.secondary_colours[input.a as usize];
            self.face_colour_b[t] = vertices.secondary_colours[input.b as usize];
            self.face_colour_c[t] = vertices.secondary_colours[input.c as usize];
            if let Some(texture) = self.face_texture.as_mut() {
                texture[t] = stamp.texture;
            }
        }
    }
}

fn rotate_face_vertex(vertex: i8, rotation: i32) -> i32 {
    let vertex = vertex as i32;
    if vertex < 4 {
        (vertex - rotation) & 0x3
    } else {
        vertex
    }
}

fn rotate_point_type(point: i8, rotation: i32) -> i32 {
    let mut point_type = point as i32;
    if point_type & 0x1 == 0 && point_type <= 8 {
        point_type = ((point_type - rotation - rotation - 1) & 0x7) + 1;
    }
    if point_type > 8 && point_type <= 12 {
        point_type = ((point_type - rotation - 9) & 0x3) + 9;
    }
    if point_type > 12 && point_type <= 16 {
        point_type = ((point_type - rotation - 13) & 0x3) + 13;
    }
    point_type
}

fn vertex_for_point(point_type: i32, scene_x: i32, scene_z: i32, stamp: &GroundStamp) -> [i32; 5] {
    if matches!(point_type, 2 | 4 | 6 | 8 | 9 | 10 | 11 | 12) {
        edge_vertex(point_type, scene_x, scene_z, stamp)
    } else {
        corner_vertex(point_type, scene_x, scene_z, stamp)
    }
}

fn corner_vertex(point_type: i32, scene_x: i32, scene_z: i32, stamp: &GroundStamp) -> [i32; 5] {
    match point_type {
        1 => [
            scene_x,
            scene_z,
            stamp.height_sw,
            stamp.colour_sw,
            stamp.colour2_sw,
        ],
        3 => [
            scene_x + FULL_SQUARE,
            scene_z,
            stamp.height_se,
            stamp.colour_se,
            stamp.colour2_se,
        ],
        5 => [
            scene_x + FULL_SQUARE,
            scene_z + FULL_SQUARE,
            stamp.height_ne,
            stamp.colour_ne,
            stamp.colour2_ne,
        ],
        7 => [
            scene_x,
            scene_z + FULL_SQUARE,
            stamp.height_nw,
            stamp.colour_nw,
            stamp.colour2_nw,
        ],
        13 => [
            scene_x + CORNER_SMALL,
            scene_z + CORNER_SMALL,
            stamp.height_sw,
            stamp.colour_sw,
            stamp.colour2_sw,
        ],
        14 => [
            scene_x + CORNER_BIG,
            scene_z + CORNER_SMALL,
            stamp.height_se,
            stamp.colour_se,
            stamp.colour2_se,
        ],
        15 => [
            scene_x + CORNER_BIG,
            scene_z + CORNER_BIG,
            stamp.height_ne,
            stamp.colour_ne,
            stamp.colour2_ne,
        ],
        _ => [
            scene_x + CORNER_SMALL,
            scene_z + CORNER_BIG,
            stamp.height_nw,
            stamp.colour_nw,
            stamp.colour2_nw,
        ],
    }
}

fn edge_vertex(point_type: i32, scene_x: i32, scene_z: i32, stamp: &GroundStamp) -> [i32; 5] {
    match point_type {
        2 => [
            scene_x + HALF_SQUARE,
            scene_z,
            (stamp.height_sw + stamp.height_se) >> 1,
            (stamp.colour_sw + stamp.colour_se) >> 1,
            (stamp.colour2_sw + stamp.colour2_se) >> 1,
        ],
        4 => [
            scene_x + FULL_SQUARE,
            scene_z + HALF_SQUARE,
            (stamp.height_se + stamp.height_ne) >> 1,
            (stamp.colour_se + stamp.colour_ne) >> 1,
            (stamp.colour2_se + stamp.colour2_ne) >> 1,
        ],
        6 => [
            scene_x + HALF_SQUARE,
            scene_z + FULL_SQUARE,
            (stamp.height_ne + stamp.height_nw) >> 1,
            (stamp.colour_ne + stamp.colour_nw) >> 1,
            (stamp.colour2_ne + stamp.colour2_nw) >> 1,
        ],
        8 => [
            scene_x,
            scene_z + HALF_SQUARE,
            (stamp.height_nw + stamp.height_sw) >> 1,
            (stamp.colour_nw + stamp.colour_sw) >> 1,
            (stamp.colour2_nw + stamp.colour2_sw) >> 1,
        ],
        9 => [
            scene_x + HALF_SQUARE,
            scene_z + CORNER_SMALL,
            (stamp.height_sw + stamp.height_se) >> 1,
            (stamp.colour_sw + stamp.colour_se) >> 1,
            (stamp.colour2_sw + stamp.colour2_se) >> 1,
        ],
        10 => [
            scene_x + CORNER_BIG,
            scene_z + HALF_SQUARE,
            (stamp.height_se + stamp.height_ne) >> 1,
            (stamp.colour_se + stamp.colour_ne) >> 1,
            (stamp.colour2_se + stamp.colour2_ne) >> 1,
        ],
        11 => [
            scene_x + HALF_SQUARE,
            scene_z + CORNER_BIG,
            (stamp.height_ne + stamp.height_nw) >> 1,
            (stamp.colour_ne + stamp.colour_nw) >> 1,
            (stamp.colour2_ne + stamp.colour2_nw) >> 1,
        ],
        12 => [
            scene_x + CORNER_SMALL,
            scene_z + HALF_SQUARE,
            (stamp.height_nw + stamp.height_sw) >> 1,
            (stamp.colour_nw + stamp.colour_sw) >> 1,
            (stamp.colour2_nw + stamp.colour2_sw) >> 1,
        ],
        _ => [
            scene_x + CORNER_SMALL,
            scene_z + HALF_SQUARE,
            (stamp.height_nw + stamp.height_sw) >> 1,
            (stamp.colour_nw + stamp.colour_sw) >> 1,
            (stamp.colour2_nw + stamp.colour2_sw) >> 1,
        ],
    }
}

impl Ground {
    pub fn vertices(&self) -> usize {
        self.vertex_count as usize
    }

    pub fn faces(&self) -> usize {
        self.face_count as usize
    }

    /// The TS `Ground` constructor for tile `x`, `z`; `stamp` carries the
    /// overlay shape, rotation, texture, corner heights and colours.
    pub fn new(x: i32, z: i32, stamp: GroundStamp) -> Self {
        let vertices = GroundVertices::new(x, z, &stamp);
        let faces = GroundFaces::new(&stamp, &vertices);
        Ground {
            vertex_x: vertices.vertex_x,
            vertex_y: vertices.vertex_y,
            vertex_z: vertices.vertex_z,
            vertex_count: vertices.vertex_count,
            face_colour_a: faces.face_colour_a,
            face_colour_b: faces.face_colour_b,
            face_colour_c: faces.face_colour_c,
            face_vertex_a: faces.face_vertex_a,
            face_vertex_b: faces.face_vertex_b,
            face_vertex_c: faces.face_vertex_c,
            face_count: faces.face_count,
            face_texture: faces.face_texture,
            flat: vertices.flat,
            minimap_underlay: stamp.underlay,
            minimap_overlay: stamp.overlay,
            overlay_shape: stamp.shape,
            overlay_rotation: stamp.rotation,
        }
    }
}

/// The sim-side record of one `set_ground` call: the raw overlay inputs
/// `Ground::new`/`QuickGround::new` need to build the render-only mesh
/// (`World::set_ground` takes it whole; the tile's `x`/`z` are omitted
/// because the owning `Square` already carries them).
/// Unheaded `map_build` (rule 6 of the head design) writes only this stamp
/// per overlay tile — no `Ground` verts, no heap — and the first headed
/// paint calls `apply_to` to materialize the mesh from it. Heights are
/// kept here (not re-read from `groundh`) because a `push_down` moves the
/// tile to a level whose `groundh` row holds different values.
#[derive(Clone, Copy)]
pub struct GroundStamp {
    pub shape: i32,
    pub rotation: i32,
    pub texture: i32,
    pub height_sw: i32,
    pub height_se: i32,
    pub height_ne: i32,
    pub height_nw: i32,
    pub colour_sw: i32,
    pub colour_se: i32,
    pub colour_ne: i32,
    pub colour_nw: i32,
    pub colour2_sw: i32,
    pub colour2_se: i32,
    pub colour2_ne: i32,
    pub colour2_nw: i32,
    pub overlay: i32,
    pub underlay: i32,
}

impl GroundStamp {
    /// Build the render-only overlay mesh for `tile` from this stamp — the
    /// exact branch headed `set_ground` runs. Idempotent: a tile that
    /// already carries a mesh is left alone (a headed build wrote it
    /// directly, or an earlier attach materialized it).
    pub fn apply_to(&self, tile: &mut Square) {
        if tile.quick_ground.is_some() || tile.ground.is_some() {
            return;
        }
        let Self {
            shape,
            texture,
            height_sw,
            height_se,
            height_ne,
            height_nw,
            colour_sw,
            colour_se,
            colour_ne,
            colour_nw,
            colour2_sw,
            colour2_se,
            colour2_ne,
            colour2_nw,
            overlay,
            underlay,
            ..
        } = *self;
        if shape == TerrainOverlayShape::PLAIN {
            tile.quick_ground = Some(QuickGround::new(
                QuickGroundColours {
                    sw: colour_sw,
                    se: colour_se,
                    ne: colour_ne,
                    nw: colour_nw,
                },
                -1,
                overlay,
                false,
            ));
        } else if shape == TerrainOverlayShape::DIAGONAL {
            tile.quick_ground = Some(QuickGround::new(
                QuickGroundColours {
                    sw: colour2_sw,
                    se: colour2_se,
                    ne: colour2_ne,
                    nw: colour2_nw,
                },
                texture,
                underlay,
                height_sw == height_se && height_sw == height_ne && height_sw == height_nw,
            ));
        } else {
            tile.ground = Some(Box::new(Ground::new(tile.x, tile.z, *self)));
        }
    }
}
