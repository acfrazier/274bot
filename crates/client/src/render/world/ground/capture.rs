//! Face UV computation, near-plane clipping, winding tests, and model capture.

use crate::core::world::World;
use crate::dash3d::wrapping_cross;
use crate::graphics::Pix3DDraw;
use crate::render::budget::RenderLimit;

use super::super::types::ClipVertex;
use super::super::RenderWorld;
use super::vertex::SceneMesh;

pub(crate) struct CaptureWorldScope<'a> {
    pub render: &'a mut RenderWorld,
    pub world: &'a mut World,
}

impl Drop for CaptureWorldScope<'_> {
    fn drop(&mut self) {
        self.render.remove_sprites(self.world);
    }
}

/// Bind a caller-owned mesh only for this capture invocation.
pub(crate) struct SceneCaptureScope<'a> {
    pix: &'a mut Pix3DDraw,
    target: &'a mut SceneMesh,
    previous: Option<SceneMesh>,
}

impl<'a> SceneCaptureScope<'a> {
    pub fn new(pix: &'a mut Pix3DDraw, target: &'a mut SceneMesh) -> Self {
        let previous = pix.capture.replace(std::mem::take(target));
        Self {
            pix,
            target,
            previous,
        }
    }

    pub fn pix(&mut self) -> &mut Pix3DDraw {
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
pub(crate) struct TakenCapture<'a> {
    pix: &'a mut Pix3DDraw,
    mesh: Option<SceneMesh>,
}

impl<'a> TakenCapture<'a> {
    pub fn new(pix: &'a mut Pix3DDraw) -> Self {
        let mesh = pix.capture.take();
        Self { pix, mesh }
    }

    pub fn parts(&mut self) -> (&mut Pix3DDraw, &mut SceneMesh) {
        (self.pix, self.mesh.as_mut().expect("capture was bound"))
    }
}

impl Drop for TakenCapture<'_> {
    fn drop(&mut self) {
        self.pix.capture = self.mesh.take();
    }
}

// Helper functions for ground rendering

/// `World.insideTriangle(x, y, y0, y1, y2, x0, x1, x2)` from client-ts
/// 2443-2461, with the vertex coordinates grouped as `[y0, y1, y2]` and
/// `[x0, x1, x2]`. i64 cross products (screen coordinates can reach ±335k,
/// so the products overflow i32).
pub(super) fn inside_triangle(x: i32, y: i32, ys: [i32; 3], xs: [i32; 3]) -> bool {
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
pub(super) fn get_table(hsl: i32, lightness: i32) -> i32 {
    let inv_lightness = 127 - lightness;
    let lightness = ((inv_lightness * (hsl & 0x7f)) / 160).clamp(2, 126);
    (hsl & 0xff80) + lightness
}

// Near-plane clipping for GPU capture

/// Clip a triangle against the near plane `z = 50` exactly like the CPU's
/// `render3_z_clip`: process A, then B, then C; for each vertex keep it when
/// in front, otherwise push the intersections with the *other* in-front
/// vertices (for A: C then B; for B: A then C; for C: B then A). The output
/// order matters — the winding test and the triangle fan consume it — so a
/// Sutherland–Hodgman traversal with a different order would flip the
/// winding and intermittently drop the face as the camera pans.
pub(crate) fn clip_near_plane(verts: [ClipVertex; 3], out: &mut [ClipVertex; 4]) -> usize {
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
pub(crate) fn clip_near_intersection(inside: ClipVertex, outside: ClipVertex) -> ClipVertex {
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
pub(super) fn face_winding_passes(pix: &Pix3DDraw, clipped: &[ClipVertex]) -> bool {
    let sx = |v: &ClipVertex| pix.origin_x + v.x.wrapping_shl(9).wrapping_div(v.z);
    let sy = |v: &ClipVertex| pix.origin_y + v.y.wrapping_shl(9).wrapping_div(v.z);
    let (x0, y0) = (sx(&clipped[0]), sy(&clipped[0]));
    let (x1, y1) = (sx(&clipped[1]), sy(&clipped[1]));
    let (x2, y2) = (sx(&clipped[2]), sy(&clipped[2]));
    wrapping_cross(x0 - x1, y2 - y1, y0 - y1, x2 - x1) > 0
}

/// RuneLite `computeFaceUvs` (model space): project the face's three actual
/// vertices (`face` = `[a, b, c]`) onto the texture triangle's plane
/// (`texture` = `[t_a, t_b, t_c]`) and return each vertex's texture
/// coordinate as signed fixed-point (texture units × 256; 0..256 spans the
/// texture once). `point_x/y/z` are the model's local vertex positions,
/// before any camera or entity transform.
struct UvBasis {
    v2: (f32, f32, f32),
    v3: (f32, f32, f32),
    v4: (f32, f32, f32),
    v5: (f32, f32, f32),
    v6: (f32, f32, f32),
    v7: (f32, f32, f32),
}

impl UvBasis {
    fn new(
        point_x: &[i32],
        point_y: &[i32],
        point_z: &[i32],
        face: [usize; 3],
        texture: [usize; 3],
    ) -> Self {
        let [a, b, c] = face;
        let [t_a, t_b, t_c] = texture;
        let v1 = (
            point_x[t_a] as f32,
            point_y[t_a] as f32,
            point_z[t_a] as f32,
        );
        let sub = |idx: usize| {
            (
                point_x[idx] as f32 - v1.0,
                point_y[idx] as f32 - v1.1,
                point_z[idx] as f32 - v1.2,
            )
        };
        let v2 = sub(t_b);
        let v3 = sub(t_c);
        let v4 = sub(a);
        let v5 = sub(b);
        let v6 = sub(c);
        let v7 = (
            v2.1 * v3.2 - v2.2 * v3.1,
            v2.2 * v3.0 - v2.0 * v3.2,
            v2.0 * v3.1 - v2.1 * v3.0,
        );
        Self {
            v2,
            v3,
            v4,
            v5,
            v6,
            v7,
        }
    }

    fn cross(a: (f32, f32, f32), b: (f32, f32, f32)) -> (f32, f32, f32) {
        (
            a.1 * b.2 - a.2 * b.1,
            a.2 * b.0 - a.0 * b.2,
            a.0 * b.1 - a.1 * b.0,
        )
    }

    fn dot(a: (f32, f32, f32), b: (f32, f32, f32)) -> f32 {
        a.0 * b.0 + a.1 * b.1 + a.2 * b.2
    }

    fn project_all(&self, normal: (f32, f32, f32), denom_target: (f32, f32, f32)) -> [f32; 3] {
        let f = 1.0 / Self::dot(normal, denom_target);
        [
            Self::dot(normal, self.v4) * f,
            Self::dot(normal, self.v5) * f,
            Self::dot(normal, self.v6) * f,
        ]
    }
}

pub(super) fn compute_face_uvs(
    point_x: &[i32],
    point_y: &[i32],
    point_z: &[i32],
    face: [usize; 3],
    texture: [usize; 3],
) -> ([u32; 3], [u32; 3]) {
    let basis = UvBasis::new(point_x, point_y, point_z, face, texture);
    let u_normal = UvBasis::cross(basis.v3, basis.v7);
    let u = basis.project_all(u_normal, basis.v2);
    let v_normal = UvBasis::cross(basis.v2, basis.v7);
    let v = basis.project_all(v_normal, basis.v3);

    // RuneLite `computeFaceUvs` stores `(int)(u * 256)` unclamped; the
    // sampler clamps U and wraps V per fragment. Keep the sign: faces often
    // start a hair below zero, and the vertex format carries 16 bits.
    let pack = |x: f32| ((x * 256.0) as i32).clamp(i16::MIN as i32, i16::MAX as i32) as u32;
    (
        [pack(u[0]), pack(u[1]), pack(u[2])],
        [pack(v[0]), pack(v[1]), pack(v[2])],
    )
}

/// `render3` for the wgpu capture: one model face at its place in the
/// painter order. The implementation lives in `face` to keep clipping and
/// vertex emission separate from model UV decoding.
pub(crate) fn capture_model_face(
    model: &crate::dash3d::Model,
    face: usize,
    abc: [i32; 3],
    view: [(i32, i32, i32); 3],
    pix: &mut Pix3DDraw,
) -> Result<(), RenderLimit> {
    super::face::capture_model_face_impl(model, face, abc, view, pix)
}
