//! GPU ground mesh emission: camera-space projection and vertex packing.

use crate::core::world::{ground_h, World};
use crate::dash3d::{wrapping_cross, Ground, QuickGround};
use crate::graphics::Pix3DDraw;
use crate::render::budget::RenderLimit;

use super::super::constants::TEXTURE_AVERAGE;
use super::super::types::{GroundPick, SceneCam};
use super::capture::{get_table, inside_triangle};
use super::projection::project_point as project_camera_point;
use super::uv::{Point, UvPlane};
use super::vertex::{GpuVertex, SceneMesh};

type CameraPoint = (i32, i32, i32);

fn screen_point(point: CameraPoint, origin_x: i32, origin_y: i32) -> (i32, i32) {
    let (x, y, z) = point;
    (
        origin_x + x.wrapping_shl(9).wrapping_div(z),
        origin_y + y.wrapping_shl(9).wrapping_div(z),
    )
}

fn float_point(point: CameraPoint) -> Point {
    (point.0 as f32, point.1 as f32, point.2 as f32)
}

fn position(point: CameraPoint) -> [i32; 3] {
    [point.0, point.1, point.2]
}

fn average_shade(colour: i32, average: Option<i32>) -> i32 {
    match average {
        Some(average) => get_table(average, colour),
        None => colour,
    }
}

fn visible(xs: [i32; 3], ys: [i32; 3]) -> bool {
    wrapping_cross(xs[0] - xs[1], ys[2] - ys[1], ys[0] - ys[1], xs[2] - xs[1]) > 0
}

struct CameraVertices {
    x: [i32; 6],
    y: [i32; 6],
    z: [i32; 6],
}

impl CameraVertices {
    fn new(ground: &Ground, cam: &SceneCam) -> Option<Self> {
        let mut vertices = Self {
            x: [0; 6],
            y: [0; 6],
            z: [0; 6],
        };
        for i in 0..ground.vertices() {
            let point = (
                ground.vertex_x[i] - cam.eye_x,
                ground.vertex_y[i] - cam.eye_y,
                ground.vertex_z[i] - cam.eye_z,
            );
            let (x, y, z) = project_camera_point(point, cam)?;
            vertices.x[i] = x;
            vertices.y[i] = y;
            vertices.z[i] = z;
        }
        Some(vertices)
    }

    fn point(&self, index: usize) -> CameraPoint {
        (self.x[index], self.y[index], self.z[index])
    }
}

#[derive(Clone, Copy)]
struct CameraTriangle {
    indices: [usize; 3],
    points: [CameraPoint; 3],
}

impl CameraTriangle {
    fn new(vertices: &CameraVertices, indices: [usize; 3]) -> Self {
        Self {
            indices,
            points: [
                vertices.point(indices[0]),
                vertices.point(indices[1]),
                vertices.point(indices[2]),
            ],
        }
    }
}

struct ScreenTriangle {
    xs: [i32; 3],
    ys: [i32; 3],
}

impl ScreenTriangle {
    fn new(triangle: &CameraTriangle, origin_x: i32, origin_y: i32) -> Self {
        let mut xs = [0; 3];
        let mut ys = [0; 3];
        for i in 0..3 {
            let (sx, sy) = screen_point(triangle.points[i], origin_x, origin_y);
            xs[i] = sx;
            ys[i] = sy;
        }
        Self { xs, ys }
    }

    fn visible(&self) -> bool {
        visible(self.xs, self.ys)
    }
}

struct FaceStyle {
    texture: Option<u32>,
    average: Option<i32>,
}

impl FaceStyle {
    fn new(ground: &Ground, face: usize, low_mem: bool) -> Self {
        let face_texture = ground
            .face_texture
            .as_ref()
            .and_then(|textures| textures.get(face))
            .copied();
        let average = if low_mem {
            match face_texture {
                Some(texture) if texture != -1 => {
                    Some(TEXTURE_AVERAGE.get(texture as usize).copied().unwrap_or(41))
                }
                _ => None,
            }
        } else {
            None
        };
        let texture = match face_texture {
            Some(texture) if texture != -1 && texture < 50 && average.is_none() => {
                Some(texture as u32)
            }
            _ => None,
        };
        Self { texture, average }
    }
}

struct GroundEmission<'a> {
    mesh: &'a mut SceneMesh,
    ground: &'a Ground,
    vertices: CameraVertices,
    low_mem: bool,
    origin_x: i32,
    origin_y: i32,
    tile: (i32, i32),
}

impl<'a> GroundEmission<'a> {
    fn new(
        pix: &Pix3DDraw,
        mesh: &'a mut SceneMesh,
        cam: &SceneCam,
        ground: &'a Ground,
        tile: (i32, i32),
    ) -> Option<Self> {
        Some(Self {
            mesh,
            ground,
            vertices: CameraVertices::new(ground, cam)?,
            low_mem: pix.low_mem,
            origin_x: pix.origin_x,
            origin_y: pix.origin_y,
            tile,
        })
    }

    fn emit_face(&mut self, face: usize, pick: &mut GroundPick<'_>) -> Result<(), RenderLimit> {
        let indices = [
            self.ground.face_vertex_a[face] as usize,
            self.ground.face_vertex_b[face] as usize,
            self.ground.face_vertex_c[face] as usize,
        ];
        let triangle = CameraTriangle::new(&self.vertices, indices);
        let screen = ScreenTriangle::new(&triangle, self.origin_x, self.origin_y);
        if !screen.visible() {
            return Ok(());
        }
        if pick.click && inside_triangle(pick.click_x, pick.click_y, screen.ys, screen.xs) {
            *pick.ground_x = self.tile.0;
            *pick.ground_z = self.tile.1;
        }
        let colour_a = self.ground.face_colour_a.get(face).copied().unwrap_or(0);
        if colour_a == 12345678 {
            return Ok(());
        }
        let colours = [
            colour_a,
            self.ground.face_colour_b.get(face).copied().unwrap_or(0),
            self.ground.face_colour_c.get(face).copied().unwrap_or(0),
        ];
        let style = FaceStyle::new(self.ground, face, self.low_mem);
        if let Some(texture) = style.texture {
            self.emit_textured(triangle, colours, texture)
        } else {
            self.emit_shaded(triangle, colours, style.average)
        }
    }

    fn emit_textured(
        &mut self,
        triangle: CameraTriangle,
        colours: [i32; 3],
        texture: u32,
    ) -> Result<(), RenderLimit> {
        let basis = if self.ground.flat {
            [0, 1, 3]
        } else {
            triangle.indices
        };
        let plane = UvPlane::new(
            float_point(self.vertices.point(basis[0])),
            float_point(self.vertices.point(basis[1])),
            float_point(self.vertices.point(basis[2])),
        );
        let uv0 = plane.project_packed(float_point(triangle.points[0]));
        let uv1 = plane.project_packed(float_point(triangle.points[1]));
        let uv2 = plane.project_packed(float_point(triangle.points[2]));
        let v0 = GpuVertex::textured(
            position(triangle.points[0]),
            [uv0.0, uv0.1],
            colours[0],
            255,
            texture + 1,
        )?;
        let v1 = GpuVertex::textured(
            position(triangle.points[1]),
            [uv1.0, uv1.1],
            colours[1],
            255,
            texture + 1,
        )?;
        let v2 = GpuVertex::textured(
            position(triangle.points[2]),
            [uv2.0, uv2.1],
            colours[2],
            255,
            texture + 1,
        )?;
        self.mesh.push(v0, v1, v2)
    }

    fn emit_shaded(
        &mut self,
        triangle: CameraTriangle,
        colours: [i32; 3],
        average: Option<i32>,
    ) -> Result<(), RenderLimit> {
        let v0 = GpuVertex::new(
            triangle.points[0].0,
            triangle.points[0].1,
            triangle.points[0].2,
            average_shade(colours[0], average),
            255,
        )?;
        let v1 = GpuVertex::new(
            triangle.points[1].0,
            triangle.points[1].1,
            triangle.points[1].2,
            average_shade(colours[1], average),
            255,
        )?;
        let v2 = GpuVertex::new(
            triangle.points[2].0,
            triangle.points[2].1,
            triangle.points[2].2,
            average_shade(colours[2], average),
            255,
        )?;
        self.mesh.push(v0, v1, v2)
    }
}

/// `renderGround` for the wgpu capture: transform the ground's vertices
/// to camera space, then mesh every face with its per-vertex colour-table
/// shades (textured ground samples the model atlas with the quad-corner
/// projective UV). Like the CPU pass, a ground with any vertex behind the
/// near plane is skipped whole. The ground click raycast is kept: the
/// sim's walk-dest pick reads `world.ground_x/z`.
pub(crate) fn emit_ground(
    pick: &mut GroundPick<'_>,
    pix: &mut Pix3DDraw,
    mesh: &mut SceneMesh,
    cam: &SceneCam,
    ground: &Ground,
    tile: (i32, i32),
) -> Result<(), RenderLimit> {
    let Some(mut emission) = GroundEmission::new(pix, mesh, cam, ground, tile) else {
        return Ok(());
    };
    let face_count = emission.ground.faces();
    for face in 0..face_count {
        emission.emit_face(face, pick)?;
    }
    Ok(())
}

struct QuickVertices {
    x: [i32; 4],
    y: [i32; 4],
    z: [i32; 4],
    sx: [i32; 4],
    sy: [i32; 4],
}

impl QuickVertices {
    fn new(
        world: &World,
        cam: &SceneCam,
        origin_x: i32,
        origin_y: i32,
        tile: (i32, i32, i32),
    ) -> Option<Self> {
        let (level, tile_x, tile_z) = tile;
        let x0 = (tile_x << 7) - cam.eye_x;
        let z0 = (tile_z << 7) - cam.eye_z;
        let mut vertices = Self {
            x: [x0, x0 + 128, x0 + 128, x0],
            y: [
                ground_h(world, level, tile_x, tile_z) - cam.eye_y,
                ground_h(world, level, tile_x + 1, tile_z) - cam.eye_y,
                ground_h(world, level, tile_x + 1, tile_z + 1) - cam.eye_y,
                ground_h(world, level, tile_x, tile_z + 1) - cam.eye_y,
            ],
            z: [z0, z0, z0 + 128, z0 + 128],
            sx: [0; 4],
            sy: [0; 4],
        };
        for i in 0..4 {
            let point = (vertices.x[i], vertices.y[i], vertices.z[i]);
            let (x, y, z) = project_camera_point(point, cam)?;
            vertices.x[i] = x;
            vertices.y[i] = y;
            vertices.z[i] = z;
            vertices.sx[i] = origin_x + x.wrapping_shl(9).wrapping_div(z);
            vertices.sy[i] = origin_y + y.wrapping_shl(9).wrapping_div(z);
        }
        Some(vertices)
    }

    fn point(&self, index: usize) -> CameraPoint {
        (self.x[index], self.y[index], self.z[index])
    }
}

struct QuickFace {
    corners: [usize; 3],
    texture_corners: [usize; 3],
    xs: [i32; 3],
    ys: [i32; 3],
    shades: [i32; 3],
}

impl QuickFace {
    fn new(
        vertices: &QuickVertices,
        corners: [usize; 3],
        texture_corners: [usize; 3],
        shades: [i32; 3],
    ) -> Self {
        Self {
            corners,
            texture_corners,
            xs: [
                vertices.sx[corners[0]],
                vertices.sx[corners[1]],
                vertices.sx[corners[2]],
            ],
            ys: [
                vertices.sy[corners[0]],
                vertices.sy[corners[1]],
                vertices.sy[corners[2]],
            ],
            shades,
        }
    }

    fn visible(&self) -> bool {
        visible(self.xs, self.ys)
    }
}

struct QuickEmission<'a> {
    mesh: &'a mut SceneMesh,
    vertices: QuickVertices,
    tile: (i32, i32, i32),
    lowmem_average: Option<i32>,
    highmem_texture: Option<u32>,
}

impl<'a> QuickEmission<'a> {
    fn new(
        world: &World,
        pix: &Pix3DDraw,
        mesh: &'a mut SceneMesh,
        cam: &SceneCam,
        ground: QuickGround,
        tile: (i32, i32, i32),
    ) -> Option<Self> {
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
        Some(Self {
            mesh,
            vertices: QuickVertices::new(world, cam, pix.origin_x, pix.origin_y, tile)?,
            tile,
            lowmem_average,
            highmem_texture,
        })
    }

    fn emit_triangle(&mut self, world: &mut World, face: QuickFace) -> Result<(), RenderLimit> {
        if !face.visible() {
            return Ok(());
        }
        if world.click && inside_triangle(world.click_x, world.click_y, face.ys, face.xs) {
            world.ground_x = self.tile.1;
            world.ground_z = self.tile.2;
        }
        if face.shades[0] == 12345678 {
            return Ok(());
        }
        if let Some(texture) = self.highmem_texture {
            self.emit_textured(face, texture)
        } else {
            self.emit_shaded(face)
        }
    }

    fn emit_textured(&mut self, face: QuickFace, texture: u32) -> Result<(), RenderLimit> {
        let plane = UvPlane::new(
            float_point(self.vertices.point(face.texture_corners[0])),
            float_point(self.vertices.point(face.texture_corners[1])),
            float_point(self.vertices.point(face.texture_corners[2])),
        );
        let uv0 = plane.project_packed(float_point(self.vertices.point(face.corners[0])));
        let uv1 = plane.project_packed(float_point(self.vertices.point(face.corners[1])));
        let uv2 = plane.project_packed(float_point(self.vertices.point(face.corners[2])));
        let v0 = GpuVertex::textured(
            position(self.vertices.point(face.corners[0])),
            [uv0.0, uv0.1],
            face.shades[0],
            255,
            texture + 1,
        )?;
        let v1 = GpuVertex::textured(
            position(self.vertices.point(face.corners[1])),
            [uv1.0, uv1.1],
            face.shades[1],
            255,
            texture + 1,
        )?;
        let v2 = GpuVertex::textured(
            position(self.vertices.point(face.corners[2])),
            [uv2.0, uv2.1],
            face.shades[2],
            255,
            texture + 1,
        )?;
        self.mesh.push(v0, v1, v2)
    }

    fn emit_shaded(&mut self, face: QuickFace) -> Result<(), RenderLimit> {
        let v0 = GpuVertex::new(
            self.vertices.x[face.corners[0]],
            self.vertices.y[face.corners[0]],
            self.vertices.z[face.corners[0]],
            average_shade(face.shades[0], self.lowmem_average),
            255,
        )?;
        let v1 = GpuVertex::new(
            self.vertices.x[face.corners[1]],
            self.vertices.y[face.corners[1]],
            self.vertices.z[face.corners[1]],
            average_shade(face.shades[1], self.lowmem_average),
            255,
        )?;
        let v2 = GpuVertex::new(
            self.vertices.x[face.corners[2]],
            self.vertices.y[face.corners[2]],
            self.vertices.z[face.corners[2]],
            average_shade(face.shades[2], self.lowmem_average),
            255,
        )?;
        self.mesh.push(v0, v1, v2)
    }
}

/// `renderQuickGround` for the GPU path: the `(level, tile_x, tile_z)`
/// tile's 4-corner quad (two triangles) with the corner shade indices.
pub(crate) fn emit_quick_ground(
    world: &mut World,
    pix: &mut Pix3DDraw,
    mesh: &mut SceneMesh,
    cam: &SceneCam,
    ground: QuickGround,
    tile: (i32, i32, i32),
) -> Result<(), RenderLimit> {
    let Some(mut emission) = QuickEmission::new(world, pix, mesh, cam, ground, tile) else {
        return Ok(());
    };
    let first_texture = if ground.flat { [0, 1, 3] } else { [2, 3, 1] };
    let first = QuickFace::new(
        &emission.vertices,
        [2, 3, 1],
        first_texture,
        [ground.colour_ne, ground.colour_nw, ground.colour_se],
    );
    emission.emit_triangle(world, first)?;
    let second = QuickFace::new(
        &emission.vertices,
        [0, 1, 3],
        [0, 1, 3],
        [ground.colour_sw, ground.colour_se, ground.colour_nw],
    );
    emission.emit_triangle(world, second)?;
    Ok(())
}
