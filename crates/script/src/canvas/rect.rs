//! Applet-space rectangle arithmetic: pixel rounding, clipping to the applet,
//! normalising negative sizes and mapping the applet onto the Game Image.

use super::{APPLET_H, APPLET_W};

pub(super) fn round_px(v: f64) -> Option<i32> {
    if !v.is_finite() {
        return None;
    }
    let r = v.round();
    if r > i32::MAX as f64 {
        Some(i32::MAX)
    } else if r < i32::MIN as f64 {
        Some(i32::MIN)
    } else {
        Some(r as i32)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[cfg(feature = "canvas-raster")]
pub fn clip_to_applet(x: i64, y: i64, w: i64, h: i64) -> Option<DirtyRect> {
    let x1 = x.max(0);
    let y1 = y.max(0);
    let x2 = x.saturating_add(w).min(i64::from(APPLET_W));
    let y2 = y.saturating_add(h).min(i64::from(APPLET_H));
    if x2 <= x1 || y2 <= y1 {
        None
    } else {
        Some(DirtyRect {
            x: x1 as i32,
            y: y1 as i32,
            w: (x2 - x1) as i32,
            h: (y2 - y1) as i32,
        })
    }
}

#[cfg(feature = "canvas-raster")]
pub fn normalize_rect(x: i32, y: i32, w: i32, h: i32) -> Option<(i64, i64, i64, i64)> {
    let mut x = i64::from(x);
    let mut y = i64::from(y);
    let mut w = i64::from(w);
    let mut h = i64::from(h);
    if w < 0 {
        x += w;
        w = -w;
    }
    if h < 0 {
        y += h;
        h = -h;
    }
    if w == 0 || h == 0 {
        None
    } else {
        Some((x, y, w, h))
    }
}

/// Map an applet-space rect through the Game Image blit (`min`,`size`).
pub fn map_applet_rect(min: [f32; 2], size: [f32; 2], x: i32, y: i32, w: i32, h: i32) -> [f32; 4] {
    let sx = size[0] / APPLET_W as f32;
    let sy = size[1] / APPLET_H as f32;
    [
        min[0] + x as f32 * sx,
        min[1] + y as f32 * sy,
        w as f32 * sx,
        h as f32 * sy,
    ]
}
