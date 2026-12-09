//! The client's projection in `f32`, with the viewport as a parameter.
//!
//! Scene units are the client's: 128 to a tile, `y` growing downwards (a
//! point above the ground has a smaller `y`). The eye follows the client's
//! own camera rule: the orbit target 50 units above the local player's
//! ground, `pitch * 3 + 600` units away along the inverse pitch and yaw.
//! The projection is the client's: yaw, then pitch, then a divide by depth
//! with a vertical focal of `512 / 167` in NDC (a 512x334 viewport).

use std::f32::consts::TAU;

use crate::vector::phosphor::{Beam, Deep, Hidden};

/// Scene units to a tile.
pub const TILE: f32 = 128.0;
/// Vertical focal length in NDC: the client's 512 over its 167 half-height.
const FOCAL: f32 = 512.0 / 167.0;
/// The client's width over height; a narrower pane widens the vertical
/// field instead of cropping the sides.
const CLIENT_ASPECT: f32 = 512.0 / 334.0;
/// Nearest drawn depth (the client's near plane is 50).
const NEAR: f32 = 40.0;
/// Depth at which a stroke has faded to its floor.
const FADE_FAR: f32 = 58.0 * TILE;
/// Share of its energy a far stroke keeps.
const FADE_FLOOR: f32 = 0.3;
/// The client's yaw circle: 11 bits.
pub const YAW_FULL: i32 = 2048;

/// A scene-space point.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Pt {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Pt {
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    pub fn with_y(self, y: f32) -> Self {
        Self { y, ..self }
    }

    /// This point lifted `height` units above where it is.
    pub fn up(self, height: f32) -> Self {
        self.with_y(self.y - height)
    }
}

/// A projected point: NDC and the depth it was divided by.
pub type Ndc = Deep;

/// Corners a polygon clipped to the near plane can have, at most (a quad
/// gains one).
pub const MAX_CORNERS: usize = 8;

/// `sin` and `cos` of a client angle (2048 to the circle).
fn trig(angle: i32) -> (f32, f32) {
    let radians = (angle & 0x7ff) as f32 * (TAU / YAW_FULL as f32);
    radians.sin_cos()
}

/// The eye the client's camera rule puts `distance` away from `target`.
pub fn orbit_eye(target: Pt, yaw: i32, pitch: i32, zoom: f32) -> Pt {
    let distance = (pitch * 3 + 600) as f32 / zoom.max(0.1);
    let (sin_p, cos_p) = trig(YAW_FULL - pitch);
    let (sin_y, cos_y) = trig(YAW_FULL - yaw);
    let lift = -distance * sin_p;
    let back = distance * cos_p;
    Pt::new(
        target.x - back * sin_y,
        target.y - lift,
        target.z - back * cos_y,
    )
}

/// One frame's camera.
#[derive(Clone, Copy, Debug)]
pub struct Projector {
    eye: Pt,
    sin_pitch: f32,
    cos_pitch: f32,
    sin_yaw: f32,
    cos_yaw: f32,
    focal: f32,
}

impl Projector {
    /// A camera at `eye` with the client's `yaw` and `pitch`, for a pane
    /// whose dot grid is `aspect` (width over height) wide.
    pub fn new(eye: Pt, yaw: i32, pitch: i32, aspect: f32) -> Self {
        let (sin_pitch, cos_pitch) = trig(pitch);
        let (sin_yaw, cos_yaw) = trig(yaw);
        Self {
            eye,
            sin_pitch,
            cos_pitch,
            sin_yaw,
            cos_yaw,
            focal: FOCAL * (aspect / CLIENT_ASPECT).min(1.0),
        }
    }

    /// `(right, down, depth)` of `p` in camera space.
    fn camera_space(&self, p: Pt) -> (f32, f32, f32) {
        let (dx, dy, dz) = (p.x - self.eye.x, p.y - self.eye.y, p.z - self.eye.z);
        let right = dz * self.sin_yaw + dx * self.cos_yaw;
        let ahead = dz * self.cos_yaw - dx * self.sin_yaw;
        let down = dy * self.cos_pitch - ahead * self.sin_pitch;
        let depth = dy * self.sin_pitch + ahead * self.cos_pitch;
        (right, down, depth)
    }

    fn ndc(&self, (right, down, depth): (f32, f32, f32)) -> Ndc {
        let k = self.focal / depth;
        Ndc {
            x: right * k,
            y: -down * k,
            depth,
        }
    }

    /// `p` in NDC; `None` behind the near plane.
    pub fn project(&self, p: Pt) -> Option<Ndc> {
        let camera = self.camera_space(p);
        (camera.2 >= NEAR).then(|| self.ndc(camera))
    }

    /// The ray through NDC point `(x, y)`: the eye and a direction (not
    /// unit length) in scene units, `y` down.
    pub fn ray(&self, x: f32, y: f32) -> (Pt, (f32, f32, f32)) {
        let right = x / self.focal;
        let down = -y / self.focal;
        let dy = self.cos_pitch * down + self.sin_pitch;
        let ahead = self.cos_pitch - self.sin_pitch * down;
        let dx = right * self.cos_yaw - ahead * self.sin_yaw;
        let dz = right * self.sin_yaw + ahead * self.cos_yaw;
        (self.eye, (dx, dy, dz))
    }

    /// Where the ground direction `(dx, dz)` points on a top-down compass:
    /// NDC-like `(right, up)` of its unit vector.
    pub fn compass(&self, dx: f32, dz: f32) -> (f32, f32) {
        let right = dz * self.sin_yaw + dx * self.cos_yaw;
        let ahead = dz * self.cos_yaw - dx * self.sin_yaw;
        (right, ahead)
    }

    /// The convex polygon `corners` (at most four) clipped to the near
    /// plane, projected. The result holds `count` corners in `out`.
    pub fn polygon(&self, corners: &[Pt], out: &mut [Ndc; MAX_CORNERS]) -> usize {
        let mut count = 0;
        let mut last = corners.last().map(|&p| self.camera_space(p));
        for &p in corners {
            let here = self.camera_space(p);
            let Some(before) = last.replace(here) else {
                continue;
            };
            let (before_in, here_in) = (before.2 >= NEAR, here.2 >= NEAR);
            if before_in != here_in && count < MAX_CORNERS {
                out[count] = self.ndc(cut_between(before, here));
                count += 1;
            }
            if here_in && count < MAX_CORNERS {
                out[count] = self.ndc(here);
                count += 1;
            }
        }
        count
    }

    /// The segment `a`-`b` clipped to the near plane, in NDC with the
    /// nearer end's depth first.
    pub fn clip(&self, a: Pt, b: Pt) -> Option<(Ndc, Ndc)> {
        let (mut ca, mut cb) = (self.camera_space(a), self.camera_space(b));
        if ca.2 < NEAR && cb.2 < NEAR {
            return None;
        }
        if ca.2 < NEAR {
            ca = cut(ca, cb);
        } else if cb.2 < NEAR {
            cb = cut(cb, ca);
        }
        Some((self.ndc(ca), self.ndc(cb)))
    }
}

/// `behind` moved along its segment to `ahead` onto the near plane.
fn cut(behind: (f32, f32, f32), ahead: (f32, f32, f32)) -> (f32, f32, f32) {
    let t = (NEAR - behind.2) / (ahead.2 - behind.2);
    (
        behind.0 + (ahead.0 - behind.0) * t,
        behind.1 + (ahead.1 - behind.1) * t,
        NEAR,
    )
}

/// The point where the segment `a`-`b` crosses the near plane.
fn cut_between(a: (f32, f32, f32), b: (f32, f32, f32)) -> (f32, f32, f32) {
    if a.2 < NEAR {
        cut(a, b)
    } else {
        cut(b, a)
    }
}

/// The share of its energy a stroke at `depth` keeps.
pub fn fade(depth: f32) -> f32 {
    (1.32 - depth / FADE_FAR).clamp(FADE_FLOOR, 1.0)
}

/// Strokes with the near plane clipped and the depth cue applied; `hidden`
/// is what a depth-testing beam does where a nearer surface covers it.
pub fn stroke(
    beam: &mut impl Beam,
    projector: &Projector,
    (a, b): (Pt, Pt),
    energy: f32,
    hidden: Hidden,
) {
    if let Some((from, to)) = projector.clip(a, b) {
        let energy = energy * fade((from.depth + to.depth) * 0.5);
        beam.trace_deep(from, to, energy, hidden);
    }
}
