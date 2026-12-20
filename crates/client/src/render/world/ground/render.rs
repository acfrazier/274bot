//! Shared ground rendering camera state.

use super::super::types::SceneCam;
use super::super::RenderWorld;

impl RenderWorld {
    /// The captured camera (the `prepare_scene` fixed-point trig + eye) the
    /// ground passes project with.
    pub(crate) fn scene_cam(&self) -> SceneCam {
        SceneCam {
            eye_x: self.cx,
            eye_y: self.cy,
            eye_z: self.cz,
            sin_pitch: self.camera_sin_x,
            cos_pitch: self.camera_cos_x,
            sin_yaw: self.camera_sin_y,
            cos_yaw: self.camera_cos_y,
        }
    }
}
