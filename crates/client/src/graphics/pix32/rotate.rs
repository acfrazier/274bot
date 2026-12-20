use super::RotateBlit;
use crate::graphics::pix2d::Pix2D;

pub(super) struct Rotation {
    pub left_x: i32,
    pub left_y: i32,
    pub left_off: i32,
    pub sin_zoom: i32,
    pub cos_zoom: i32,
}

fn scaled_trig(angle: f64, zoom: i32) -> (i32, i32) {
    let sin = (f64::sin(angle) * 65536.0) as i32;
    let cos = (f64::cos(angle) * 65536.0) as i32;
    (sin.wrapping_mul(zoom) >> 8, cos.wrapping_mul(zoom) >> 8)
}

impl Rotation {
    pub fn new(surface: &Pix2D, blit: RotateBlit, theta_divisor: f64) -> Self {
        let RotateBlit {
            x,
            y,
            w,
            h,
            anchor_x,
            anchor_y,
            theta,
            zoom,
        } = blit;
        let center_x = -w / 2;
        let center_y = -h / 2;
        let (sin_zoom, cos_zoom) = scaled_trig(theta / theta_divisor, zoom);
        let left_x = anchor_x.wrapping_shl(16).wrapping_add(
            center_y
                .wrapping_mul(sin_zoom)
                .wrapping_add(center_x.wrapping_mul(cos_zoom)),
        );
        let left_y = anchor_y.wrapping_shl(16).wrapping_add(
            center_y
                .wrapping_mul(cos_zoom)
                .wrapping_sub(center_x.wrapping_mul(sin_zoom)),
        );
        Self {
            left_x,
            left_y,
            left_off: x + y * surface.width,
            sin_zoom,
            cos_zoom,
        }
    }

    pub fn advance_row(&mut self, surface: &Pix2D) {
        self.left_x = self.left_x.wrapping_add(self.sin_zoom);
        self.left_y = self.left_y.wrapping_add(self.cos_zoom);
        self.left_off += surface.width;
    }
}
