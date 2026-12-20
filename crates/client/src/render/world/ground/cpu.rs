//! CPU ground and quick-ground raster paths.

use crate::core::world::{ground_h, World};
use crate::dash3d::{wrapping_cross, Ground, QuickGround};
use crate::graphics::{Pix2D, Pix3DDraw, TextureSpace};
use crate::render::budget::RenderLimit;

use super::super::constants::TEXTURE_AVERAGE;
use super::super::types::{GroundPick, SceneCam};
use super::super::RenderWorld;
use super::capture::{get_table, inside_triangle, TakenCapture};
use super::emit::{emit_ground, emit_quick_ground};
use super::projection::project_point;

struct QuickVertices {
    x: [i32; 4],
    y: [i32; 4],
    z: [i32; 4],
    sx: [i32; 4],
    sy: [i32; 4],
}

impl QuickVertices {
    fn project(
        world: &World,
        render: &RenderWorld,
        origin_x: i32,
        origin_y: i32,
        tile: (i32, i32, i32),
    ) -> Option<Self> {
        let cam = render.scene_cam();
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
            let (x, y, z) = project_point(point, &cam)?;
            vertices.x[i] = x;
            vertices.y[i] = y;
            vertices.z[i] = z;
        }
        for i in 0..4 {
            vertices.sx[i] = origin_x
                + vertices.x[i]
                    .wrapping_shl(9)
                    .checked_div(vertices.z[i])
                    .unwrap_or(0);
            vertices.sy[i] = origin_y
                + vertices.y[i]
                    .wrapping_shl(9)
                    .checked_div(vertices.z[i])
                    .unwrap_or(0);
        }
        Some(vertices)
    }

    fn texture_space(&self, corners: [usize; 3]) -> TextureSpace {
        TextureSpace {
            x: [self.x[corners[0]], self.x[corners[1]], self.x[corners[2]]],
            y: [self.y[corners[0]], self.y[corners[1]], self.y[corners[2]]],
            z: [self.z[corners[0]], self.z[corners[1]], self.z[corners[2]]],
        }
    }
}

struct QuickTile {
    ground: QuickGround,
    vertices: QuickVertices,
    tile: (i32, i32, i32),
}

impl QuickTile {
    fn new(
        world: &World,
        render: &RenderWorld,
        origin_x: i32,
        origin_y: i32,
        tile: (i32, i32, i32),
        ground: QuickGround,
    ) -> Option<Self> {
        Some(Self {
            ground,
            vertices: QuickVertices::project(world, render, origin_x, origin_y, tile)?,
            tile,
        })
    }

    fn face(&self, corners: [usize; 3], texture_corners: [usize; 3]) -> QuickFace {
        let shades = if corners == [2, 3, 1] {
            [
                self.ground.colour_ne,
                self.ground.colour_nw,
                self.ground.colour_se,
            ]
        } else {
            [
                self.ground.colour_sw,
                self.ground.colour_se,
                self.ground.colour_nw,
            ]
        };
        QuickFace {
            xs: face_coordinates(&self.vertices.sx, corners),
            ys: face_coordinates(&self.vertices.sy, corners),
            shades,
            texture_corners,
        }
    }
}

struct QuickFace {
    xs: [i32; 3],
    ys: [i32; 3],
    shades: [i32; 3],
    texture_corners: [usize; 3],
}

struct GroundFaceData {
    xs: [i32; 3],
    ys: [i32; 3],
    corners: [usize; 3],
    shades: [i32; 3],
    texture: Option<i32>,
}

impl RenderWorld {
    /// `renderQuickGround(...)` from client-ts 1923-2088 for the
    /// `(level, tile_x, tile_z)` tile, projected with the camera trig
    /// `prepare_scene` bound.
    pub(crate) fn render_quick_ground(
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
        let Some(tile) = QuickTile::new(world, self, pix.origin_x, pix.origin_y, tile, ground)
        else {
            return Ok(());
        };
        pix.trans = 0;
        let first_texture = if tile.ground.flat {
            [0, 1, 3]
        } else {
            [2, 3, 1]
        };
        draw_quick_triangle(world, pix, surface, &tile, [2, 3, 1], first_texture);
        draw_quick_triangle(world, pix, surface, &tile, [0, 1, 3], [0, 1, 3]);
        Ok(())
    }

    /// `renderGround(tileX, tileZ, ground, ...)` from client-ts 2089-2188,
    /// projected with the camera trig `prepare_scene` bound.
    pub(crate) fn render_ground(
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
            return emit_ground(pick, pix, mesh, &cam, ground, (tile_x, tile_z));
        }
        let cam = self.scene_cam();
        if !self.project_ground_vertices(&cam, ground, pix.origin_x, pix.origin_y) {
            return Ok(());
        }
        pix.trans = 0;
        self.draw_ground_faces(pick, pix, surface, ground, (tile_x, tile_z));
        Ok(())
    }

    fn project_ground_vertices(
        &mut self,
        cam: &SceneCam,
        ground: &Ground,
        origin_x: i32,
        origin_y: i32,
    ) -> bool {
        for i in 0..ground.vertices() {
            let point = (
                ground.vertex_x[i] - cam.eye_x,
                ground.vertex_y[i] - cam.eye_y,
                ground.vertex_z[i] - cam.eye_z,
            );
            let Some((x, y, z)) = project_point(point, cam) else {
                return false;
            };
            self.store_ground_vertex(ground, i, (x, y, z), origin_x, origin_y);
        }
        true
    }

    fn store_ground_vertex(
        &mut self,
        ground: &Ground,
        i: usize,
        point: (i32, i32, i32),
        origin_x: i32,
        origin_y: i32,
    ) {
        let (x, y, z) = point;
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
            *slot = origin_x + x.wrapping_shl(9).checked_div(z).unwrap_or(0);
        }
        if let Some(slot) = self.ground_draw_vertex_y.get_mut(i) {
            *slot = origin_y + y.wrapping_shl(9).checked_div(z).unwrap_or(0);
        }
    }

    fn draw_ground_faces(
        &self,
        pick: &mut GroundPick<'_>,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        ground: &Ground,
        tile: (i32, i32),
    ) {
        for face in 0..ground.faces() {
            self.draw_ground_face(pick, pix, surface, ground, tile, face);
        }
    }

    fn draw_ground_face(
        &self,
        pick: &mut GroundPick<'_>,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        ground: &Ground,
        tile: (i32, i32),
        face: usize,
    ) {
        let Some(data) = self.ground_face_data(ground, face) else {
            return;
        };
        if !visible(data.xs, data.ys) {
            return;
        }
        pix.hclip = outside_surface(data.xs, surface.size_x);
        if pick.click && inside_triangle(pick.click_x, pick.click_y, data.ys, data.xs) {
            *pick.ground_x = tile.0;
            *pick.ground_z = tile.1;
        }
        self.draw_ground_raster(pix, surface, ground, &data);
    }

    fn ground_face_data(&self, ground: &Ground, face: usize) -> Option<GroundFaceData> {
        let a = ground.face_vertex_a[face] as usize;
        let b = ground.face_vertex_b[face] as usize;
        let c = ground.face_vertex_c[face] as usize;
        let (Some(&x0), Some(&x1), Some(&x2)) = (
            self.ground_draw_vertex_x.get(a),
            self.ground_draw_vertex_x.get(b),
            self.ground_draw_vertex_x.get(c),
        ) else {
            return None;
        };
        let (Some(&y0), Some(&y1), Some(&y2)) = (
            self.ground_draw_vertex_y.get(a),
            self.ground_draw_vertex_y.get(b),
            self.ground_draw_vertex_y.get(c),
        ) else {
            return None;
        };
        Some(GroundFaceData {
            xs: [x0, x1, x2],
            ys: [y0, y1, y2],
            corners: [a, b, c],
            shades: [
                ground.face_colour_a.get(face).copied().unwrap_or(0),
                ground.face_colour_b.get(face).copied().unwrap_or(0),
                ground.face_colour_c.get(face).copied().unwrap_or(0),
            ],
            texture: ground
                .face_texture
                .as_ref()
                .and_then(|textures| textures.get(face))
                .copied(),
        })
    }

    fn draw_ground_raster(
        &self,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        ground: &Ground,
        data: &GroundFaceData,
    ) {
        match data.texture {
            Some(texture) if texture != -1 => {
                self.draw_textured_ground(pix, surface, ground, data, texture)
            }
            _ if data.shades[0] != 12345678 => {
                pix.gouraud_triangle(surface, data.xs, data.ys, data.shades)
            }
            _ => {}
        }
    }

    fn draw_textured_ground(
        &self,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        ground: &Ground,
        data: &GroundFaceData,
        texture: i32,
    ) {
        if !pix.low_mem {
            let space = self.ground_texture_space(ground, data.corners);
            pix.texture_triangle(surface, data.xs, data.ys, data.shades, space, texture);
        } else {
            let average = TEXTURE_AVERAGE.get(texture as usize).copied().unwrap_or(41);
            pix.gouraud_triangle(
                surface,
                data.xs,
                data.ys,
                average_shades(average, data.shades),
            );
        }
    }

    fn ground_texture_space(&self, ground: &Ground, corners: [usize; 3]) -> TextureSpace {
        let corners = if ground.flat { [0, 1, 3] } else { corners };
        TextureSpace {
            x: [
                self.ground_draw_texture_vertex_x[corners[0]],
                self.ground_draw_texture_vertex_x[corners[1]],
                self.ground_draw_texture_vertex_x[corners[2]],
            ],
            y: [
                self.ground_draw_texture_vertex_y[corners[0]],
                self.ground_draw_texture_vertex_y[corners[1]],
                self.ground_draw_texture_vertex_y[corners[2]],
            ],
            z: [
                self.ground_draw_texture_vertex_z[corners[0]],
                self.ground_draw_texture_vertex_z[corners[1]],
                self.ground_draw_texture_vertex_z[corners[2]],
            ],
        }
    }
}

fn face_coordinates(coordinates: &[i32; 4], corners: [usize; 3]) -> [i32; 3] {
    [
        coordinates[corners[0]],
        coordinates[corners[1]],
        coordinates[corners[2]],
    ]
}

fn draw_quick_triangle(
    world: &mut World,
    pix: &mut Pix3DDraw,
    surface: &mut Pix2D,
    tile: &QuickTile,
    corners: [usize; 3],
    texture_corners: [usize; 3],
) {
    let face = tile.face(corners, texture_corners);
    if !visible(face.xs, face.ys) {
        return;
    }
    pix.hclip = outside_surface(face.xs, surface.size_x);
    if world.click && inside_triangle(world.click_x, world.click_y, face.ys, face.xs) {
        world.ground_x = tile.tile.1;
        world.ground_z = tile.tile.2;
    }
    draw_quick_face(pix, surface, &tile.vertices, &tile.ground, &face);
}

fn draw_quick_face(
    pix: &mut Pix3DDraw,
    surface: &mut Pix2D,
    vertices: &QuickVertices,
    ground: &QuickGround,
    face: &QuickFace,
) {
    if ground.texture != -1 {
        if !pix.low_mem {
            pix.texture_triangle(
                surface,
                face.xs,
                face.ys,
                face.shades,
                vertices.texture_space(face.texture_corners),
                ground.texture,
            );
        } else {
            let average = TEXTURE_AVERAGE
                .get(ground.texture as usize)
                .copied()
                .unwrap_or(41);
            pix.gouraud_triangle(
                surface,
                face.xs,
                face.ys,
                average_shades(average, face.shades),
            );
        }
    } else if face.shades[0] != 12345678 {
        pix.gouraud_triangle(surface, face.xs, face.ys, face.shades);
    }
}

fn average_shades(average: i32, shades: [i32; 3]) -> [i32; 3] {
    [
        get_table(average, shades[0]),
        get_table(average, shades[1]),
        get_table(average, shades[2]),
    ]
}

fn visible(xs: [i32; 3], ys: [i32; 3]) -> bool {
    wrapping_cross(
        xs[0].wrapping_sub(xs[1]),
        ys[2].wrapping_sub(ys[1]),
        ys[0].wrapping_sub(ys[1]),
        xs[2].wrapping_sub(xs[1]),
    ) > 0
}

fn outside_surface(xs: [i32; 3], width: i32) -> bool {
    xs[0] < 0 || xs[1] < 0 || xs[2] < 0 || xs[0] > width || xs[1] > width || xs[2] > width
}
