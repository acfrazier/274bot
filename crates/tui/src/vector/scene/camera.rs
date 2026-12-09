//! The viewport camera, synced with the client's.
//!
//! The client owns the camera: it steers it from the arrow keys, a script
//! can write its yaw, and it reports yaw and pitch to the server. So the
//! viewport has no camera of its own. It mirrors the orbit yaw and pitch of
//! the snapshot; when the operator orbits, the new angles are written to the
//! client (the caller sends them) and shown at once, and a write the client
//! does not take up (a script steering the camera wins) times out and the
//! view follows the client again. Only the zoom is the viewport's own: it is
//! how close the view sits, not where the client looks.

use std::time::{Duration, Instant};

use super::project::YAW_FULL;

/// The client's orbit pitch limits.
pub const PITCH_MIN: i32 = 128;
pub const PITCH_MAX: i32 = 383;
/// The client's initial camera (`0` returns to it).
pub const HOME: Angles = Angles {
    yaw: 0,
    pitch: PITCH_MIN,
};
/// One arrow press, in client angle units (2048 to the circle).
pub const YAW_STEP: i32 = 32;
pub const PITCH_STEP: i32 = 16;
/// How long a written camera is shown before the client's own is trusted
/// again.
pub const WRITE_TTL: Duration = Duration::from_millis(750);
/// Zoom limits and the factor of one `+` or `-`.
pub const ZOOM_MIN: f32 = 0.5;
pub const ZOOM_MAX: f32 = 2.5;
const ZOOM_STEP: f32 = 1.15;

/// A camera orientation in the client's units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Angles {
    /// 0-2047, turning one circle.
    pub yaw: i32,
    /// 128-383.
    pub pitch: i32,
}

impl Angles {
    /// The angles for a yaw and pitch, brought into the client's ranges.
    pub fn new(yaw: i32, pitch: i32) -> Self {
        Self {
            yaw: yaw.rem_euclid(YAW_FULL),
            pitch: pitch.clamp(PITCH_MIN, PITCH_MAX),
        }
    }

    fn turned(self, yaw: i32, pitch: i32) -> Self {
        Self::new(self.yaw + yaw, self.pitch + pitch)
    }
}

/// The viewport's camera: the client's angles, the operator's pending
/// write and the zoom.
#[derive(Debug)]
pub struct CameraSync {
    client: Angles,
    written: Option<(Angles, Instant)>,
    zoom: f32,
}

impl Default for CameraSync {
    fn default() -> Self {
        Self {
            client: HOME,
            written: None,
            zoom: 1.0,
        }
    }
}

impl CameraSync {
    /// The client's camera as the latest snapshot reports it. A write the
    /// client has taken up, or that has waited [`WRITE_TTL`], is dropped, so
    /// with no operator input the view only mirrors the client.
    pub fn observe(&mut self, client: Angles, now: Instant) {
        self.client = client;
        if let Some((written, at)) = self.written {
            if written == client || now.saturating_duration_since(at) >= WRITE_TTL {
                self.written = None;
            }
        }
    }

    /// The angles to draw: the operator's write until the client takes it
    /// up, else the client's.
    pub fn angles(&self) -> Angles {
        self.written.map_or(self.client, |(angles, _)| angles)
    }

    /// Whether the view is only mirroring the client.
    pub fn follows(&self) -> bool {
        self.written.is_none()
    }

    /// The operator turned the camera by `yaw` and `pitch` units. Returns
    /// the angles to write to the client.
    pub fn orbit(&mut self, yaw: i32, pitch: i32, now: Instant) -> Angles {
        let target = self.angles().turned(yaw, pitch);
        self.written = Some((target, now));
        target
    }

    /// `0`: the client's initial camera and the default zoom. Returns the
    /// angles to write to the client.
    pub fn reset(&mut self, now: Instant) -> Angles {
        self.zoom = 1.0;
        self.written = Some((HOME, now));
        HOME
    }

    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// `+` (`steps > 0`) or `-`: move closer or further, within limits.
    pub fn zoom_by(&mut self, steps: i32) {
        self.zoom = (self.zoom * ZOOM_STEP.powi(steps)).clamp(ZOOM_MIN, ZOOM_MAX);
    }
}

#[cfg(test)]
#[path = "camera_tests.rs"]
mod tests;
