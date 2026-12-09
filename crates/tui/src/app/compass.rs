//! The camera-relative `w a s d` step: a key's direction relative to the
//! camera, snapped to the eight compass directions.

use crossterm::event::KeyCode;

/// The eight compass steps, east first, counter-clockwise.
const COMPASS: [(i32, i32); 8] = [
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
    (0, -1),
    (1, -1),
];
const COMPASS_NAMES: [&str; 8] = [
    "east",
    "north-east",
    "north",
    "north-west",
    "west",
    "south-west",
    "south",
    "south-east",
];
/// The client's yaw circle.
const YAW_FULL: f32 = 2048.0;

/// The tile one `w a s d` press steps to from `here`, for a camera at `yaw`:
/// the key's direction relative to the camera, snapped to the eight compass
/// directions (at yaw 0 `w` is north, +z, as the Map's north-up is).
pub fn wasd_step(here: (i32, i32, i32), code: KeyCode, yaw: i32) -> Option<(i32, i32, i32)> {
    let (dx, dz) = compass_step(code, yaw)?;
    Some((here.0 + dx, here.1 + dz, here.2))
}

pub(super) fn compass_step(code: KeyCode, yaw: i32) -> Option<(i32, i32)> {
    let turn = yaw as f32 * std::f32::consts::TAU / YAW_FULL;
    let (sin, cos) = turn.sin_cos();
    let (forward, right) = ((-sin, cos), (cos, sin));
    let wanted = match code {
        KeyCode::Char('w' | 'W') => forward,
        KeyCode::Char('s' | 'S') => (-forward.0, -forward.1),
        KeyCode::Char('a' | 'A') => (-right.0, -right.1),
        KeyCode::Char('d' | 'D') => right,
        _ => return None,
    };
    let octant = (wanted.1.atan2(wanted.0) / std::f32::consts::FRAC_PI_4).round() as i32;
    Some(COMPASS[octant.rem_euclid(8) as usize])
}

pub(super) fn compass_name(delta: (i32, i32)) -> &'static str {
    COMPASS
        .iter()
        .position(|step| *step == delta)
        .map_or("", |index| COMPASS_NAMES[index])
}
