use super::render2::Render2Options;
use super::*;

struct ObjProjection {
    pitch: i32,
    yaw: i32,
    roll: i32,
    sin_pitch: i32,
    cos_pitch: i32,
    sin_yaw: i32,
    cos_yaw: i32,
    sin_roll: i32,
    cos_roll: i32,
    sin_eye_pitch: i32,
    cos_eye_pitch: i32,
    eye: [i32; 3],
    mid_z: i32,
}

struct WorldFrustum {
    mid_z: i32,
    max_z: i32,
    mid_x: i32,
    mid_y: i32,
    left_x: i32,
    right_x: i32,
    bottom_y: i32,
    top_y: i32,
    radius_cos_eye_pitch: i32,
    radius_z: i32,
}

struct WorldVertexState {
    clipped: bool,
    textured: bool,
    capture: bool,
}

struct WorldProjection {
    args: WorldRenderArgs,
    sin_yaw: i32,
    cos_yaw: i32,
}

fn table_pair(angle: i32) -> (i32, i32) {
    (
        Pix3D::sin_table().get(angle as usize).copied().unwrap_or(0),
        Pix3D::cos_table().get(angle as usize).copied().unwrap_or(0),
    )
}

fn obj_projection(rotation: [i32; 3], eye_pitch: i32, eye: [i32; 3]) -> ObjProjection {
    let [pitch, yaw, roll] = rotation;
    let (sin_pitch, cos_pitch) = table_pair(pitch);
    let (sin_yaw, cos_yaw) = table_pair(yaw);
    let (sin_roll, cos_roll) = table_pair(roll);
    let (sin_eye_pitch, cos_eye_pitch) = table_pair(eye_pitch);
    let mid_z = (eye[1]
        .wrapping_mul(sin_eye_pitch)
        .wrapping_add(eye[2].wrapping_mul(cos_eye_pitch)))
        >> 16;
    ObjProjection {
        pitch,
        yaw,
        roll,
        sin_pitch,
        cos_pitch,
        sin_yaw,
        cos_yaw,
        sin_roll,
        cos_roll,
        sin_eye_pitch,
        cos_eye_pitch,
        eye,
        mid_z,
    }
}

fn project_obj_vertex(point: [i32; 3], projection: &ObjProjection) -> [i32; 3] {
    let (mut x, mut y, mut z) = (point[0], point[1], point[2]);
    if projection.roll != 0 {
        let tmp = (y
            .wrapping_mul(projection.sin_roll)
            .wrapping_add(x.wrapping_mul(projection.cos_roll)))
            >> 16;
        y = (y
            .wrapping_mul(projection.cos_roll)
            .wrapping_sub(x.wrapping_mul(projection.sin_roll)))
            >> 16;
        x = tmp;
    }
    if projection.pitch != 0 {
        let tmp = (y
            .wrapping_mul(projection.cos_pitch)
            .wrapping_sub(z.wrapping_mul(projection.sin_pitch)))
            >> 16;
        z = (y
            .wrapping_mul(projection.sin_pitch)
            .wrapping_add(z.wrapping_mul(projection.cos_pitch)))
            >> 16;
        y = tmp;
    }
    if projection.yaw != 0 {
        let tmp = (z
            .wrapping_mul(projection.sin_yaw)
            .wrapping_add(x.wrapping_mul(projection.cos_yaw)))
            >> 16;
        z = (z
            .wrapping_mul(projection.cos_yaw)
            .wrapping_sub(x.wrapping_mul(projection.sin_yaw)))
            >> 16;
        x = tmp;
    }
    x = x.wrapping_add(projection.eye[0]);
    y = y.wrapping_add(projection.eye[1]);
    z = z.wrapping_add(projection.eye[2]);
    let tmp = (y
        .wrapping_mul(projection.cos_eye_pitch)
        .wrapping_sub(z.wrapping_mul(projection.sin_eye_pitch)))
        >> 16;
    z = (y
        .wrapping_mul(projection.sin_eye_pitch)
        .wrapping_add(z.wrapping_mul(projection.cos_eye_pitch)))
        >> 16;
    [x, tmp, z]
}

fn store_obj_vertex(pix: &mut Pix3DDraw, v: usize, point: [i32; 3], mid_z: i32, textured: bool) {
    let (x, y, z) = (point[0], point[1], point[2]);
    if let Some(slot) = pix.model_scratch.vertex_screen_z.get_mut(v) {
        *slot = z.wrapping_sub(mid_z);
    }
    if let Some(slot) = pix.model_scratch.vertex_screen_x.get_mut(v) {
        // TS `((x << 9) / z) | 0` is 0 for a vertex exactly on the
        // camera plane (z == 0 → Infinity → 0); `checked_div` keeps
        // that from panicking where TS silently writes 0.
        *slot = pix.origin_x + x.wrapping_shl(9).checked_div(z).unwrap_or(0);
    }
    if let Some(slot) = pix.model_scratch.vertex_screen_y.get_mut(v) {
        *slot = pix.origin_y + y.wrapping_shl(9).checked_div(z).unwrap_or(0);
    }
    if textured {
        if let Some(slot) = pix.model_scratch.vertex_view_space_x.get_mut(v) {
            *slot = x;
        }
        if let Some(slot) = pix.model_scratch.vertex_view_space_y.get_mut(v) {
            *slot = y;
        }
        if let Some(slot) = pix.model_scratch.vertex_view_space_z.get_mut(v) {
            *slot = z;
        }
    }
}

fn reject_world_near_plane(_args: WorldRenderArgs, mid_z: i32, max_z: i32) -> Option<()> {
    if max_z <= 50 || mid_z >= 3500 {
        #[cfg(feature = "render-diagnostics")]
        crate::render::diagnostics::paint(_args.typecode, "near-plane", mid_z, max_z);
        return None;
    }
    Some(())
}

fn world_frustum(model: &Model, surface: &Pix2D, args: WorldRenderArgs) -> Option<WorldFrustum> {
    let eye = args.eye;
    let [relative_x, relative_y, relative_z] = args.relative;
    let z_prime = (relative_z
        .wrapping_mul(eye.cos_yaw)
        .wrapping_sub(relative_x.wrapping_mul(eye.sin_yaw)))
        >> 16;
    let mid_z = (relative_y
        .wrapping_mul(eye.sin_pitch)
        .wrapping_add(z_prime.wrapping_mul(eye.cos_pitch)))
        >> 16;
    let radius_cos_eye_pitch = (model.radius.wrapping_mul(eye.cos_pitch)) >> 16;
    let max_z = mid_z + radius_cos_eye_pitch;
    reject_world_near_plane(args, mid_z, max_z)?;
    let mid_x = (relative_z
        .wrapping_mul(eye.sin_yaw)
        .wrapping_add(relative_x.wrapping_mul(eye.cos_yaw)))
        >> 16;
    let left_x = (mid_x - model.radius) << 9;
    if left_x.wrapping_div(max_z) >= surface.max_x {
        #[cfg(feature = "render-diagnostics")]
        crate::render::diagnostics::paint(args.typecode, "frustum-left", mid_z, max_z);
        return None;
    }
    let right_x = (mid_x + model.radius) << 9;
    if right_x.wrapping_div(max_z) <= -surface.max_x {
        #[cfg(feature = "render-diagnostics")]
        crate::render::diagnostics::paint(args.typecode, "frustum-right", mid_z, max_z);
        return None;
    }
    let mid_y = (relative_y
        .wrapping_mul(eye.cos_pitch)
        .wrapping_sub(z_prime.wrapping_mul(eye.sin_pitch)))
        >> 16;
    let radius_sin_eye_pitch = (model.radius.wrapping_mul(eye.sin_pitch)) >> 16;
    let bottom_y = (mid_y + radius_sin_eye_pitch) << 9;
    if bottom_y.wrapping_div(max_z) <= -surface.max_y {
        #[cfg(feature = "render-diagnostics")]
        crate::render::diagnostics::paint(args.typecode, "frustum-bottom", mid_z, max_z);
        return None;
    }
    let y_prime = radius_sin_eye_pitch + ((model.min_y.wrapping_mul(eye.cos_pitch)) >> 16);
    let top_y = (mid_y - y_prime) << 9;
    if top_y.wrapping_div(max_z) >= surface.max_y {
        #[cfg(feature = "render-diagnostics")]
        crate::render::diagnostics::paint(args.typecode, "frustum-top", mid_z, max_z);
        return None;
    }
    let radius_z = radius_cos_eye_pitch + ((model.min_y.wrapping_mul(eye.sin_pitch)) >> 16);
    #[cfg(feature = "render-diagnostics")]
    crate::render::diagnostics::paint(args.typecode, "accepted", mid_z, max_z);
    Some(WorldFrustum {
        mid_z,
        max_z,
        mid_x,
        mid_y,
        left_x,
        right_x,
        bottom_y,
        top_y,
        radius_cos_eye_pitch,
        radius_z,
    })
}

fn world_pick(
    model: &Model,
    pix: &mut Pix3DDraw,
    args: WorldRenderArgs,
    frustum: &mut WorldFrustum,
) -> bool {
    if args.typecode <= 0 || !pix.mouse_check {
        return false;
    }
    let mut z = frustum.mid_z - frustum.radius_cos_eye_pitch;
    if z <= 50 {
        z = 50;
    }
    if frustum.mid_x > 0 {
        frustum.left_x = frustum.left_x.wrapping_div(frustum.max_z);
        frustum.right_x = frustum.right_x.wrapping_div(z);
    } else {
        frustum.right_x = frustum.right_x.wrapping_div(frustum.max_z);
        frustum.left_x = frustum.left_x.wrapping_div(z);
    }
    if frustum.mid_y > 0 {
        frustum.top_y = frustum.top_y.wrapping_div(frustum.max_z);
        frustum.bottom_y = frustum.bottom_y.wrapping_div(z);
    } else {
        frustum.bottom_y = frustum.bottom_y.wrapping_div(frustum.max_z);
        frustum.top_y = frustum.top_y.wrapping_div(z);
    }
    let mouse_x = pix.mouse_x - pix.origin_x;
    let mouse_y = pix.mouse_y - pix.origin_y;
    if mouse_x > frustum.left_x
        && mouse_x < frustum.right_x
        && mouse_y > frustum.top_y
        && mouse_y < frustum.bottom_y
    {
        if model.use_aabb_mouse_check {
            Model::pick(pix, args.typecode);
        } else {
            return true;
        }
    }
    false
}

fn project_world_vertex(point: [i32; 3], projection: &WorldProjection) -> [i32; 3] {
    let args = projection.args;
    let (mut x, mut y, mut z) = (point[0], point[1], point[2]);
    let (sin_yaw, cos_yaw) = (projection.sin_yaw, projection.cos_yaw);
    if args.yaw != 0 {
        let temp = (z
            .wrapping_mul(sin_yaw)
            .wrapping_add(x.wrapping_mul(cos_yaw)))
            >> 16;
        z = (z
            .wrapping_mul(cos_yaw)
            .wrapping_sub(x.wrapping_mul(sin_yaw)))
            >> 16;
        x = temp;
    }
    x = x.wrapping_add(args.relative[0]);
    y = y.wrapping_add(args.relative[1]);
    z = z.wrapping_add(args.relative[2]);
    let temp = (z
        .wrapping_mul(args.eye.sin_yaw)
        .wrapping_add(x.wrapping_mul(args.eye.cos_yaw)))
        >> 16;
    z = (z
        .wrapping_mul(args.eye.cos_yaw)
        .wrapping_sub(x.wrapping_mul(args.eye.sin_yaw)))
        >> 16;
    x = temp;
    let temp = (y
        .wrapping_mul(args.eye.cos_pitch)
        .wrapping_sub(z.wrapping_mul(args.eye.sin_pitch)))
        >> 16;
    z = (y
        .wrapping_mul(args.eye.sin_pitch)
        .wrapping_add(z.wrapping_mul(args.eye.cos_pitch)))
        >> 16;
    [x, temp, z]
}

fn store_world_vertex(
    pix: &mut Pix3DDraw,
    v: usize,
    point: [i32; 3],
    mid_z: i32,
    state: &mut WorldVertexState,
) {
    let (x, y, z) = (point[0], point[1], point[2]);
    if let Some(slot) = pix.model_scratch.vertex_screen_z.get_mut(v) {
        *slot = z.wrapping_sub(mid_z);
    }
    if z >= 50 {
        if let Some(slot) = pix.model_scratch.vertex_screen_x.get_mut(v) {
            *slot = pix.origin_x + x.wrapping_shl(9).wrapping_div(z);
        }
        if let Some(slot) = pix.model_scratch.vertex_screen_y.get_mut(v) {
            *slot = pix.origin_y + y.wrapping_shl(9).wrapping_div(z);
        }
    } else {
        if let Some(slot) = pix.model_scratch.vertex_screen_x.get_mut(v) {
            *slot = -5000;
        }
        state.clipped = true;
    }
    if state.clipped || state.textured || state.capture {
        if let Some(slot) = pix.model_scratch.vertex_view_space_x.get_mut(v) {
            *slot = x;
        }
        if let Some(slot) = pix.model_scratch.vertex_view_space_y.get_mut(v) {
            *slot = y;
        }
        if let Some(slot) = pix.model_scratch.vertex_view_space_z.get_mut(v) {
            *slot = z;
        }
    }
}

fn project_world_vertices(
    model: &Model,
    pix: &mut Pix3DDraw,
    args: WorldRenderArgs,
    frustum: &WorldFrustum,
) -> Option<bool> {
    let (Some(point_x), Some(point_y), Some(point_z)) =
        (&model.point_x, &model.point_y, &model.point_z)
    else {
        return None;
    };
    let (sin_yaw, cos_yaw) = if args.yaw != 0 {
        table_pair(args.yaw)
    } else {
        (0, 0)
    };
    let projection = WorldProjection {
        args,
        sin_yaw,
        cos_yaw,
    };
    let mut state = WorldVertexState {
        clipped: frustum.mid_z - frustum.radius_z <= 50,
        textured: model.num_t > 0,
        capture: pix.capture.is_some(),
    };
    for v in 0..model.num_points as usize {
        let (Some(&x), Some(&y), Some(&z)) = (point_x.get(v), point_y.get(v), point_z.get(v))
        else {
            continue;
        };
        let point = project_world_vertex([x, y, z], &projection);
        store_world_vertex(pix, v, point, frustum.mid_z, &mut state);
    }
    Some(state.clipped)
}

impl Model {
    /// TS `Model.pickedEntityTypecode[Model.pickedCount++] = typecode`, the
    /// single pick-append site (the worldRender AABB and the render2
    /// triangle test both funnel here). The 1000-slot array guards the write
    /// like a TS typed array; the counter always advances. `pub(crate)` so
    /// the GPU mesh emitter can share it (locs are per-face, not AABB).
    pub(crate) fn pick(pix: &mut Pix3DDraw, typecode: i32) {
        if let Some(slot) = pix
            .picked_entity_typecode
            .get_mut(pix.picked_count as usize)
        {
            *slot = typecode;
        }
        pix.picked_count += 1;
    }

    /// TS typed-array reads of `Model.vertexScreenX/Y/Z[v]`; an out-of-range
    /// vertex (a model bigger than the 4096-slot arrays) reads 0 like a TS
    /// `Int32Array` miss.
    pub(super) fn vertex_screen(pix: &Pix3DDraw, v: usize) -> (i32, i32, i32) {
        (
            pix.model_scratch
                .vertex_screen_x
                .get(v)
                .copied()
                .unwrap_or(0),
            pix.model_scratch
                .vertex_screen_y
                .get(v)
                .copied()
                .unwrap_or(0),
            pix.model_scratch
                .vertex_screen_z
                .get(v)
                .copied()
                .unwrap_or(0),
        )
    }

    /// TS typed-array reads of `Model.vertexViewSpaceX/Y/Z[v]` (same OOB
    /// semantics as `vertex_screen`).
    pub(super) fn vertex_view_space(pix: &Pix3DDraw, v: usize) -> (i32, i32, i32) {
        (
            pix.model_scratch
                .vertex_view_space_x
                .get(v)
                .copied()
                .unwrap_or(0),
            pix.model_scratch
                .vertex_view_space_y
                .get(v)
                .copied()
                .unwrap_or(0),
            pix.model_scratch
                .vertex_view_space_z
                .get(v)
                .copied()
                .unwrap_or(0),
        )
    }

    /// `Model.objRender(pitch, yaw, roll, eyePitch, eyeX, eyeY, eyeZ)` from
    /// client-ts: draws the model from eye-space offsets (mapview sprite
    /// overlays, entity decorations). `rotation` is the model's
    /// `[pitch, yaw, roll]` and `eye` the `[x, y, z]` eye offset.
    /// Projection statics live on `pix`; the near plane is not guarded — TS
    /// relies on `render2`'s winding test dropping the garbage triangles.
    pub fn obj_render(
        &self,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        rotation: [i32; 3],
        eye_pitch: i32,
        eye: [i32; 3],
    ) -> Result<(), RenderLimit> {
        let projection = obj_projection(rotation, eye_pitch, eye);
        let (Some(point_x), Some(point_y), Some(point_z)) =
            (&self.point_x, &self.point_y, &self.point_z)
        else {
            return Ok(());
        };
        for v in 0..self.num_points as usize {
            let (Some(&x), Some(&y), Some(&z)) = (point_x.get(v), point_y.get(v), point_z.get(v))
            else {
                continue;
            };
            let point = project_obj_vertex([x, y, z], &projection);
            store_obj_vertex(pix, v, point, projection.mid_z, self.num_t > 0);
        }
        self.render2(
            pix,
            surface,
            Render2Options {
                clipped: false,
                picking: false,
                typecode: 0,
            },
        )
    }

    /// `Model.worldRender(yaw, sinEyePitch, cosEyePitch, sinEyeYaw,
    /// cosEyeYaw, relativeX, relativeY, relativeZ, typecode)` from client-ts
    /// (the arguments travel as one [`WorldRenderArgs`]), 1:1 including the
    /// `typecode > 0 && mouseCheck` pick append. The TS `Pix3D`/`Model`
    /// statics (origin, `hclip`, `trans`, the projection scratch, the mouse
    /// pick state) live on `pix`; the TS `Pix2D` statics
    /// (`maxX`/`maxY`/`sizeX`) become the bound `surface`. The viewport
    /// frustum tests use TS wrap semantics (relative coordinates and the trig
    /// values overflow i32 in the products).
    pub fn world_render(
        &self,
        pix: &mut Pix3DDraw,
        surface: &mut Pix2D,
        args: WorldRenderArgs,
    ) -> Result<(), RenderLimit> {
        let Some(mut frustum) = world_frustum(self, surface, args) else {
            return Ok(());
        };
        let picking = world_pick(self, pix, args, &mut frustum);
        let Some(clipped) = project_world_vertices(self, pix, args, &frustum) else {
            return Ok(());
        };
        self.render2(
            pix,
            surface,
            Render2Options {
                clipped,
                picking,
                typecode: args.typecode,
            },
        )
    }
}
