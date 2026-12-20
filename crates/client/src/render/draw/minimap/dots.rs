use crate::graphics::{Pix2D, Pix32, Pix3D, Pix8, RotateBlit};
use crate::render::media::Media;

#[derive(Clone, Copy)]
pub(super) struct MapRotation {
    angle: i32,
    zoom: i32,
}

impl MapRotation {
    pub(super) fn new(angle: i32, zoom: i32) -> Self {
        Self { angle, zoom }
    }

    fn project(self, dx: i32, dy: i32) -> (i32, i32) {
        let mut sin_angle = Pix3D::sin_table()[self.angle as usize];
        let mut cos_angle = Pix3D::cos_table()[self.angle as usize];
        sin_angle = (sin_angle * 256) / self.zoom;
        cos_angle = (cos_angle * 256) / self.zoom;
        let x = (dy * sin_angle + dx * cos_angle) >> 16;
        let y = (dy * cos_angle - dx * sin_angle) >> 16;
        (x, y)
    }
}

pub(super) fn minimap_draw_dot(
    surface: &mut Pix2D,
    point: (i32, i32),
    image: Option<&Pix32>,
    mapback: Option<&Pix8>,
    rotation: MapRotation,
) {
    let Some(image) = image else {
        return;
    };
    let (dx, dy) = point;
    let distance = dx * dx + dy * dy;
    if distance > 6400 {
        return;
    }
    let (x, y) = rotation.project(dx, dy);
    let plot_x = x + 94 - (image.owi / 2) + 4;
    let plot_y = 83 - y - (image.ohi / 2) - 4;
    if distance > 2500 {
        if let Some(mapback) = mapback {
            image.scanline_plot_sprite(surface, mapback, plot_x, plot_y);
            return;
        }
    }
    image.plot_sprite(surface, plot_x, plot_y);
}

pub(super) fn minimap_draw_arrow(
    surface: &mut Pix2D,
    media: &Media,
    point: (i32, i32),
    image: Option<&Pix32>,
    rotation: MapRotation,
) {
    let Some(image) = image else {
        return;
    };
    let (dx, dy) = point;
    let distance = dx * dx + dy * dy;
    if distance <= 4225 || distance >= 90000 {
        minimap_draw_dot(
            surface,
            point,
            Some(image),
            media.mapback.as_ref(),
            rotation,
        );
        return;
    }
    let (x, y) = rotation.project(dx, dy);
    let theta = f64::atan2(x as f64, y as f64);
    let offset_x = (f64::sin(theta) * 63.0) as i32;
    let offset_y = (f64::cos(theta) * 57.0) as i32;
    if let Some(mapedge) = media.mapedge.as_ref() {
        mapedge.rotate_plot_sprite(
            surface,
            RotateBlit {
                x: offset_x + 94 + 4 - 10,
                y: 83 - offset_y - 20,
                w: 20,
                h: 20,
                anchor_x: 15,
                anchor_y: 15,
                theta,
                zoom: 256,
            },
        );
    }
}
