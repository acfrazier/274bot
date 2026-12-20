use crate::client::client::Client;
use crate::dash3d::model::RenderModel;
use crate::graphics::Pix3D;
use crate::render::budget::RenderLimit;
use crate::render::draw::get_av_h;
use crate::render::world::ModelContext;
use crate::render::Renderer;

use super::mesh::{NavBuffer, NavVertex};
use super::primitives::append_line;
use super::{NavDebugHull, HOP_STROKE_ALPHA};

const HULL_EDGES: [(usize, usize); 12] = [
    (0, 1),
    (1, 2),
    (2, 3),
    (3, 0),
    (4, 5),
    (5, 6),
    (6, 7),
    (7, 4),
    (0, 4),
    (1, 5),
    (2, 6),
    (3, 7),
];

struct AabbBounds {
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
    min_z: i32,
    max_z: i32,
}

impl AabbBounds {
    fn include(&mut self, x: i32, y: i32, z: i32) {
        self.min_x = self.min_x.min(x);
        self.max_x = self.max_x.max(x);
        self.min_y = self.min_y.min(y);
        self.max_y = self.max_y.max(y);
        self.min_z = self.min_z.min(z);
        self.max_z = self.max_z.max(z);
    }

    fn corners(self) -> [(i32, i32, i32); 8] {
        [
            (self.min_x, self.min_y, self.min_z),
            (self.max_x, self.min_y, self.min_z),
            (self.max_x, self.min_y, self.max_z),
            (self.min_x, self.min_y, self.max_z),
            (self.min_x, self.max_y, self.min_z),
            (self.max_x, self.max_y, self.min_z),
            (self.max_x, self.max_y, self.max_z),
            (self.min_x, self.max_y, self.max_z),
        ]
    }
}

struct HullTransform {
    pos_x: i32,
    pos_y: i32,
    pos_z: i32,
    yaw: i32,
}

fn model_aabb_bounds(model: &RenderModel) -> Option<AabbBounds> {
    let (Some(point_x), Some(point_y), Some(point_z)) =
        (&model.point_x, &model.point_y, &model.point_z)
    else {
        return None;
    };
    let mut bounds = AabbBounds {
        min_x: i32::MAX,
        max_x: i32::MIN,
        min_y: i32::MAX,
        max_y: i32::MIN,
        min_z: i32::MAX,
        max_z: i32::MIN,
    };
    for i in 0..model.num_points as usize {
        let (Some(&x), Some(&y), Some(&z)) = (point_x.get(i), point_y.get(i), point_z.get(i))
        else {
            continue;
        };
        bounds.include(x, y, z);
    }
    (bounds.min_x != i32::MAX).then_some(bounds)
}

fn rotate_corner(mx: i32, my: i32, mz: i32, sin_yaw: i32, cos_yaw: i32) -> (i32, i32, i32) {
    let x = (mz
        .wrapping_mul(sin_yaw)
        .wrapping_add(mx.wrapping_mul(cos_yaw)))
        >> 16;
    let z = (mz
        .wrapping_mul(cos_yaw)
        .wrapping_sub(mx.wrapping_mul(sin_yaw)))
        >> 16;
    (x, my, z)
}

fn project_hull_corners(
    client: &Client,
    r: &Renderer,
    corners: [(i32, i32, i32); 8],
    transform: HullTransform,
) -> Option<[(i32, i32); 8]> {
    let (sin_yaw, cos_yaw) = if transform.yaw != 0 {
        (
            Pix3D::sin_table()[(transform.yaw & 0x7ff) as usize],
            Pix3D::cos_table()[(transform.yaw & 0x7ff) as usize],
        )
    } else {
        (0, 0)
    };
    let mut screen = [(-1, -1); 8];
    for (slot, (mx, my, mz)) in screen.iter_mut().zip(corners) {
        let (x, y, z) = if transform.yaw != 0 {
            rotate_corner(mx, my, mz, sin_yaw, cos_yaw)
        } else {
            (mx, my, mz)
        };
        let sx = x.wrapping_add(transform.pos_x);
        let sy = y.wrapping_add(transform.pos_y);
        let sz = z.wrapping_add(transform.pos_z);
        let avh = get_av_h(&client.groundh, &client.mapl, sx, sz, client.minusedlevel);
        *slot = r.project_overlay(client, sx, sz, avh - sy);
    }
    if screen.iter().any(|&(px, _)| px == -1) {
        return None;
    }
    Some(screen)
}

fn append_hull_edges(
    out: &mut NavBuffer<'_, NavVertex>,
    screen: [(i32, i32); 8],
    colour: i32,
) -> Result<(), RenderLimit> {
    for (a, b) in HULL_EDGES {
        append_line(out, screen[a], screen[b], colour, HOP_STROKE_ALPHA)?;
    }
    Ok(())
}

pub(super) fn append_hull(
    client: &mut Client,
    r: &mut Renderer,
    out: &mut NavBuffer<'_, NavVertex>,
    hull: &NavDebugHull,
    colour: i32,
) -> Result<(), RenderLimit> {
    let Some((pos_x, pos_y, pos_z, yaw, model)) = r.world.loc_model_at(
        client.world.as_deref().expect(crate::render::RENDER_WORLD),
        ModelContext {
            cache: &client.cache,
            loop_cycle: client.loop_cycle,
            varps: &client.var,
        },
        client.minusedlevel,
        hull.scene_x,
        hull.scene_z,
        hull.loc_id,
    )?
    else {
        return Ok(());
    };
    let Some(bounds) = model_aabb_bounds(&model) else {
        return Ok(());
    };
    let transform = HullTransform {
        pos_x,
        pos_y,
        pos_z,
        yaw,
    };
    let Some(screen) = project_hull_corners(client, r, bounds.corners(), transform) else {
        return Ok(());
    };
    append_hull_edges(out, screen, colour)
}
