use super::*;

#[derive(Clone, Copy)]
struct ScreenTriangle {
    x: [i32; 3],
    y: [i32; 3],
    shade: [i32; 3],
}

struct ClipVertex {
    index: usize,
    depth: i32,
    view: (i32, i32, i32),
    colour: i32,
}

struct ClipState {
    elements: usize,
    center_x: i32,
    center_y: i32,
}

fn face_vertices(model: &Model, face: usize) -> Option<[usize; 3]> {
    let (Some(face_vertex_a), Some(face_vertex_b), Some(face_vertex_c)) = (
        &model.face_vertex_a,
        &model.face_vertex_b,
        &model.face_vertex_c,
    ) else {
        return None;
    };
    let (Some(&a), Some(&b), Some(&c)) = (
        face_vertex_a.get(face),
        face_vertex_b.get(face),
        face_vertex_c.get(face),
    ) else {
        return None;
    };
    Some([a as usize, b as usize, c as usize])
}

fn face_shade(model: &Model, face: usize, render_type: i32) -> Option<[i32; 3]> {
    if render_type & 0x3 == 1 {
        return Some([0; 3]);
    }
    let (Some(face_colour_a), Some(face_colour_b), Some(face_colour_c)) = (
        &model.face_colour_a,
        &model.face_colour_b,
        &model.face_colour_c,
    ) else {
        return None;
    };
    let (Some(&shade_a), Some(&shade_b), Some(&shade_c)) = (
        face_colour_a.get(face),
        face_colour_b.get(face),
        face_colour_c.get(face),
    ) else {
        return None;
    };
    Some([shade_a, shade_b, shade_c])
}

fn clip_scalar(origin_depth: i32, next_depth: i32) -> i32 {
    (50 - origin_depth).wrapping_mul(
        Pix3D::div_table2()
            .get((next_depth - origin_depth) as usize)
            .copied()
            .unwrap_or(0),
    )
}

fn clip_intersection(
    pix: &mut Pix3DDraw,
    state: &mut ClipState,
    origin: &ClipVertex,
    next: &ClipVertex,
) {
    let scalar = clip_scalar(origin.depth, next.depth);
    let (origin_x, origin_y, _) = origin.view;
    let (next_x, next_y, _) = next.view;
    let x = state.center_x
        + origin_x
            .wrapping_add((next_x - origin_x).wrapping_mul(scalar) >> 16)
            .wrapping_shl(9)
            .wrapping_div(50);
    let y = state.center_y
        + origin_y
            .wrapping_add((next_y - origin_y).wrapping_mul(scalar) >> 16)
            .wrapping_shl(9)
            .wrapping_div(50);
    let colour = origin
        .colour
        .wrapping_add((next.colour - origin.colour).wrapping_mul(scalar) >> 16);
    Model::clipped_push(pix, &mut state.elements, x, y, colour);
}

fn clipped_vertex(pix: &Pix3DDraw, face: usize, index: usize, colour_values: &[i32]) -> ClipVertex {
    let view = Model::vertex_view_space(pix, index);
    ClipVertex {
        index,
        depth: view.2,
        view,
        colour: colour_values.get(face).copied().unwrap_or(0),
    }
}

fn clipped_polygon(pix: &mut Pix3DDraw, vertices: [ClipVertex; 3]) -> ClipState {
    let mut state = ClipState {
        elements: 0,
        center_x: pix.origin_x,
        center_y: pix.origin_y,
    };
    for origin_index in 0..3 {
        let origin = &vertices[origin_index];
        if origin.depth >= 50 {
            let (x, y, _) = Model::vertex_screen(pix, origin.index);
            Model::clipped_push(pix, &mut state.elements, x, y, origin.colour);
            continue;
        }
        for next_index in [(origin_index + 2) % 3, (origin_index + 1) % 3] {
            let next = &vertices[next_index];
            if next.depth >= 50 {
                clip_intersection(pix, &mut state, origin, next);
            }
        }
    }
    state
}

fn clipped_triangle(pix: &Pix3DDraw) -> ScreenTriangle {
    let x = [
        pix.model_scratch.clipped_x.first().copied().unwrap_or(0),
        pix.model_scratch.clipped_x.get(1).copied().unwrap_or(0),
        pix.model_scratch.clipped_x.get(2).copied().unwrap_or(0),
    ];
    let y = [
        pix.model_scratch.clipped_y.first().copied().unwrap_or(0),
        pix.model_scratch.clipped_y.get(1).copied().unwrap_or(0),
        pix.model_scratch.clipped_y.get(2).copied().unwrap_or(0),
    ];
    let shade = [
        pix.model_scratch
            .clipped_colour
            .first()
            .copied()
            .unwrap_or(0),
        pix.model_scratch
            .clipped_colour
            .get(1)
            .copied()
            .unwrap_or(0),
        pix.model_scratch
            .clipped_colour
            .get(2)
            .copied()
            .unwrap_or(0),
    ];
    ScreenTriangle { x, y, shade }
}

fn clipped_quad(pix: &Pix3DDraw) -> [ScreenTriangle; 2] {
    let first = clipped_triangle(pix);
    let x3 = pix.model_scratch.clipped_x.get(3).copied().unwrap_or(0);
    let y3 = pix.model_scratch.clipped_y.get(3).copied().unwrap_or(0);
    let c3 = pix
        .model_scratch
        .clipped_colour
        .get(3)
        .copied()
        .unwrap_or(0);
    let second = ScreenTriangle {
        x: [first.x[0], first.x[2], x3],
        y: [first.y[0], first.y[2], y3],
        shade: [first.shade[0], first.shade[2], c3],
    };
    [first, second]
}

fn clipped_winding(pix: &Pix3DDraw) -> bool {
    let x0 = pix.model_scratch.clipped_x.first().copied().unwrap_or(0);
    let x1 = pix.model_scratch.clipped_x.get(1).copied().unwrap_or(0);
    let x2 = pix.model_scratch.clipped_x.get(2).copied().unwrap_or(0);
    let y0 = pix.model_scratch.clipped_y.first().copied().unwrap_or(0);
    let y1 = pix.model_scratch.clipped_y.get(1).copied().unwrap_or(0);
    let y2 = pix.model_scratch.clipped_y.get(2).copied().unwrap_or(0);
    crate::dash3d::wrapping_cross(
        x0.wrapping_sub(x1),
        y2.wrapping_sub(y1),
        y0.wrapping_sub(y1),
        x2.wrapping_sub(x1),
    ) > 0
}

fn clipped_offscreen(pix: &Pix3DDraw, surface: &Pix2D, elements: usize) -> bool {
    let x0 = pix.model_scratch.clipped_x.first().copied().unwrap_or(0);
    let x1 = pix.model_scratch.clipped_x.get(1).copied().unwrap_or(0);
    let x2 = pix.model_scratch.clipped_x.get(2).copied().unwrap_or(0);
    let mut offscreen = x0 < 0
        || x1 < 0
        || x2 < 0
        || x0 > surface.size_x
        || x1 > surface.size_x
        || x2 > surface.size_x;
    if elements == 4 {
        let x3 = pix.model_scratch.clipped_x.get(3).copied().unwrap_or(0);
        offscreen |= x3 < 0 || x3 > surface.size_x;
    }
    offscreen
}

fn render_flat_triangle(
    model: &Model,
    pix: &mut Pix3DDraw,
    surface: &mut Pix2D,
    triangle: ScreenTriangle,
    face: usize,
) {
    let Some(face_colour_a) = &model.face_colour_a else {
        return;
    };
    let Some(&shade) = face_colour_a.get(face) else {
        return;
    };
    let colour = Pix3D::colour_table()
        .get(shade as usize)
        .copied()
        .unwrap_or(0);
    pix.flat_triangle(surface, triangle.x, triangle.y, colour);
}

struct TexturedTriangle {
    render_type: i32,
    face: usize,
    triangle: ScreenTriangle,
    shade: [i32; 3],
}

fn texture_space(
    model: &Model,
    pix: &Pix3DDraw,
    render_type: i32,
    face: usize,
) -> Option<(TextureSpace, i32)> {
    let textured_face = (render_type >> 2) as usize;
    let (Some(texture_p), Some(texture_m), Some(texture_n)) = (
        &model.face_texture_p,
        &model.face_texture_m,
        &model.face_texture_n,
    ) else {
        return None;
    };
    let (Some(&t_a), Some(&t_b), Some(&t_c)) = (
        texture_p.get(textured_face),
        texture_m.get(textured_face),
        texture_n.get(textured_face),
    ) else {
        return None;
    };
    let Some(face_colour) = &model.face_colour else {
        return None;
    };
    let &texture = face_colour.get(face)?;
    let (origin_x, origin_y, origin_z) = Model::vertex_view_space(pix, t_a as usize);
    let (tx_b, ty_b, tz_b) = Model::vertex_view_space(pix, t_b as usize);
    let (tx_c, ty_c, tz_c) = Model::vertex_view_space(pix, t_c as usize);
    Some((
        TextureSpace {
            x: [origin_x, tx_b, tx_c],
            y: [origin_y, ty_b, ty_c],
            z: [origin_z, tz_b, tz_c],
        },
        texture,
    ))
}

fn render_textured_triangle(
    model: &Model,
    pix: &mut Pix3DDraw,
    surface: &mut Pix2D,
    args: TexturedTriangle,
) {
    let TexturedTriangle {
        render_type,
        face,
        triangle,
        shade,
    } = args;
    let Some((space, texture)) = texture_space(model, pix, render_type, face) else {
        return;
    };
    let shade = if render_type & 0x3 == 3 {
        let Some(face_colour_a) = &model.face_colour_a else {
            return;
        };
        let Some(&shade) = face_colour_a.get(face) else {
            return;
        };
        [shade; 3]
    } else {
        shade
    };
    pix.texture_triangle(surface, triangle.x, triangle.y, shade, space, texture);
}

impl Model {
    /// `Model.render3(face)` from client-ts: draw one bucketed face, setting
    /// `hclip`/`trans` from the per-face flags and alpha, then dispatch on
    /// `faceRenderType & 0x3` to gouraud/flat/texture. Missing colour or
    /// texture arrays skip the face (the TS `!` asserts would throw and be
    /// swallowed by `render2`'s try/catch).
    pub(super) fn render3(
        &self,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        face: usize,
    ) -> Result<(), RenderLimit> {
        if pix.capture.is_some() {
            self.capture_face(pix, face)?;
            return Ok(());
        }
        if pix
            .model_scratch
            .face_near_clipped
            .get(face)
            .copied()
            .unwrap_or(false)
        {
            self.render3_z_clip(pix, surface, face);
            return Ok(());
        }
        let Some([a, b, c]) = face_vertices(self, face) else {
            return Ok(());
        };
        pix.hclip = pix
            .model_scratch
            .face_clipped_x
            .get(face)
            .copied()
            .unwrap_or(false);
        pix.trans = match &self.face_alpha {
            Some(alpha) => alpha.get(face).copied().unwrap_or(0),
            None => 0,
        };
        let render_type = self
            .face_render_type
            .as_ref()
            .and_then(|rt| rt.get(face))
            .copied()
            .unwrap_or(0);
        let r#type = render_type & 0x3;
        let (x_a, y_a, _) = Self::vertex_screen(pix, a);
        let (x_b, y_b, _) = Self::vertex_screen(pix, b);
        let (x_c, y_c, _) = Self::vertex_screen(pix, c);
        // Type 1 (flat) re-reads `faceColourA` in `render_triangle`; every
        // other type shades from the face's per-vertex colours.
        let Some(shade) = face_shade(self, face, r#type) else {
            return Ok(());
        };
        let triangle = ScreenTriangle {
            x: [x_a, x_b, x_c],
            y: [y_a, y_b, y_c],
            shade,
        };
        self.render_triangle(pix, surface, r#type, render_type, face, triangle);
        Ok(())
    }

    /// The wgpu capture of one `render3` face: the face's view-space
    /// vertices (written by `world_render` whenever a capture is bound)
    /// go to the scene mesh at this point of the painter order. The
    /// near-plane clip and its winding test happen in the capture, the
    /// way `render3ZClip` does them for the rasterizer.
    fn capture_face(&self, pix: &mut Pix3DDraw, face: usize) -> Result<(), RenderLimit> {
        let (Some(face_vertex_a), Some(face_vertex_b), Some(face_vertex_c)) = (
            &self.face_vertex_a,
            &self.face_vertex_b,
            &self.face_vertex_c,
        ) else {
            return Ok(());
        };
        let (Some(&a), Some(&b), Some(&c)) = (
            face_vertex_a.get(face),
            face_vertex_b.get(face),
            face_vertex_c.get(face),
        ) else {
            return Ok(());
        };
        let view = [
            Self::vertex_view_space(pix, a as usize),
            Self::vertex_view_space(pix, b as usize),
            Self::vertex_view_space(pix, c as usize),
        ];
        crate::render::world::capture_model_face(self, face, [a, b, c], view, pix)?;
        Ok(())
    }

    /// Shared face raster used by `render3` and `render3ZClip`: dispatch on
    /// `faceRenderType & 0x3` to gouraud/flat/texture. Type 0 and 2 use the
    /// given per-vertex shades; type 1 and 3 re-read `faceColourA[face]`
    /// exactly as TS does in both call sites.
    fn render_triangle(
        &self,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        r#type: i32,
        render_type: i32,
        face: usize,
        triangle: ScreenTriangle,
    ) {
        if r#type == 0 {
            pix.gouraud_triangle(surface, triangle.x, triangle.y, triangle.shade);
        } else if r#type == 1 {
            render_flat_triangle(self, pix, surface, triangle, face);
        } else {
            render_textured_triangle(
                self,
                pix,
                surface,
                TexturedTriangle {
                    render_type,
                    face,
                    triangle,
                    shade: triangle.shade,
                },
            );
        }
    }

    /// `Model.render3ZClip(face)` from client-ts: near-plane clip of a face
    /// with an off-screen (`-5000`) vertex into a 3- or 4-vertex polygon,
    /// then the same type dispatch as `render3`. The view-space scratch is
    /// written by `worldRender` whenever the frame `clipped` (or the model
    /// is textured).
    fn render3_z_clip(&self, pix: &mut Pix3DDraw, surface: &mut Pix2D, face: usize) {
        let Some([a, b, c]) = face_vertices(self, face) else {
            return;
        };
        let (Some(face_colour_a), Some(face_colour_b), Some(face_colour_c)) = (
            &self.face_colour_a,
            &self.face_colour_b,
            &self.face_colour_c,
        ) else {
            return;
        };
        let vertices = [
            clipped_vertex(pix, face, a, face_colour_a),
            clipped_vertex(pix, face, b, face_colour_b),
            clipped_vertex(pix, face, c, face_colour_c),
        ];
        let state = clipped_polygon(pix, vertices);
        if !clipped_winding(pix) {
            return;
        }
        pix.hclip = false;
        let render_type = self
            .face_render_type
            .as_ref()
            .and_then(|rt| rt.get(face))
            .copied()
            .unwrap_or(0);
        let r#type = render_type & 0x3;
        if state.elements == 3 {
            if clipped_offscreen(pix, surface, state.elements) {
                pix.hclip = true;
            }
            let triangle = clipped_triangle(pix);
            self.render_triangle(pix, surface, r#type, render_type, face, triangle);
        } else if state.elements == 4 {
            if clipped_offscreen(pix, surface, state.elements) {
                pix.hclip = true;
            }
            for triangle in clipped_quad(pix) {
                self.render_triangle(pix, surface, r#type, render_type, face, triangle);
            }
        }
    }

    /// TS `Model.clippedX[elements] = x` etc. appends (10-slot typed arrays;
    /// the near clip never produces more than 4 vertices).
    fn clipped_push(pix: &mut Pix3DDraw, elements: &mut usize, x: i32, y: i32, colour: i32) {
        if let Some(slot) = pix.model_scratch.clipped_x.get_mut(*elements) {
            *slot = x;
        }
        if let Some(slot) = pix.model_scratch.clipped_y.get_mut(*elements) {
            *slot = y;
        }
        if let Some(slot) = pix.model_scratch.clipped_colour.get_mut(*elements) {
            *slot = colour;
        }
        *elements += 1;
    }

    /// `Model.isMouseRoughlyInsideTriangle(...)` from client-ts: the mouse in
    /// the projected triangle's axis-aligned bounding box (the cheap
    /// pre-test `render2` runs per picking face). Each disjunct is one of
    /// the TS early `return false` branches.
    pub(crate) fn is_mouse_roughly_inside_triangle(
        x: i32,
        y: i32,
        [y_a, y_b, y_c]: [i32; 3],
        [x_a, x_b, x_c]: [i32; 3],
    ) -> bool {
        !((y < y_a && y < y_b && y < y_c)
            || (y > y_a && y > y_b && y > y_c)
            || (x < x_a && x < x_b && x < x_c)
            || (x > x_a && x > x_b && x > x_c))
    }
}
