//! Shared camera-space projection for CPU and GPU ground paths.

use super::super::types::SceneCam;

pub(super) fn project_point(point: (i32, i32, i32), cam: &SceneCam) -> Option<(i32, i32, i32)> {
    let (mut x, mut y, mut z) = point;
    let tmp = (z
        .wrapping_mul(cam.sin_yaw)
        .wrapping_add(x.wrapping_mul(cam.cos_yaw)))
        >> 16;
    z = (z
        .wrapping_mul(cam.cos_yaw)
        .wrapping_sub(x.wrapping_mul(cam.sin_yaw)))
        >> 16;
    x = tmp;
    let tmp = (y
        .wrapping_mul(cam.cos_pitch)
        .wrapping_sub(z.wrapping_mul(cam.sin_pitch)))
        >> 16;
    z = (y
        .wrapping_mul(cam.sin_pitch)
        .wrapping_add(z.wrapping_mul(cam.cos_pitch)))
        >> 16;
    y = tmp;
    if z < 50 {
        None
    } else {
        Some((x, y, z))
    }
}
