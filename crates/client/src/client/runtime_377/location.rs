//! Location animation for revision 377: `animate_location_377` dispatches
//! by loc layer, and `animate_wall` handles the wall-model-2 state machine.
use super::*;

impl Client {
    /// Java Client.java:8668-8716 needs all four corners strictly inside 104.
    pub(super) fn animate_location_377(
        &mut self,
        x: i32,
        z: i32,
        shape: i32,
        angle: i32,
        sequence: i32,
    ) {
        if !(0..103).contains(&x) || !(0..103).contains(&z) {
            return;
        }
        let heights = &self.groundh[self.minusedlevel as usize];
        let (x_index, z_index) = (x as usize, z as usize);
        let corners = (
            heights[x_index][z_index],
            heights[x_index + 1][z_index],
            heights[x_index + 1][z_index + 1],
            heights[x_index][z_index + 1],
        );
        let layer = LOC_SHAPE_TO_LAYER[shape as usize];
        // The shared renderer materialises each existing scene slot after its
        // stamp changes. Record only decoded animation state, never legacy bytes.
        match layer {
            LocLayer::WALL => {
                self.animate_wall(x, z, shape, angle, sequence, corners);
            }
            LocLayer::WALL_DECOR => {
                self.animate_wall_decor(x, z, sequence, corners);
            }
            LocLayer::GROUND => {
                self.animate_ground_loc(x, z, shape, angle, sequence, corners);
            }
            LocLayer::GROUND_DECOR => {
                self.animate_ground_decor(x, z, angle, sequence, corners);
            }
            _ => unreachable!("validated location shape"),
        }
    }

    /// Animate a wall decoration: set its anim fields and bump the stamp.
    fn animate_wall_decor(
        &mut self,
        x: i32,
        z: i32,
        sequence: i32,
        (sw, se, ne, nw): (i32, i32, i32, i32),
    ) {
        if let Some(decor) = self
            .world
            .as_deref_mut()
            .and_then(|w| w.get_decor_mut(self.minusedlevel, x, z))
        {
            decor.anim_seq = sequence;
            decor.anim_shape = 4;
            decor.anim_angle = 0;
            decor.h_sw = sw;
            decor.h_se = se;
            decor.h_ne = ne;
            decor.h_nw = nw;
            if let Some(w) = self.world.as_deref_mut() {
                w.bump_loc_stamp(self.minusedlevel, x, z, LocLayer::WALL_DECOR);
            }
        }
    }

    /// Animate a ground scenery loc: set its anim fields and bump the model
    /// stamp.
    fn animate_ground_loc(
        &mut self,
        x: i32,
        z: i32,
        shape: i32,
        angle: i32,
        sequence: i32,
        (sw, se, ne, nw): (i32, i32, i32, i32),
    ) {
        if let Some(scene) = self
            .world
            .as_deref_mut()
            .and_then(|w| w.get_scene_mut(self.minusedlevel, x, z))
        {
            scene.anim_seq = sequence;
            scene.anim_shape = shape;
            scene.anim_angle = angle;
            scene.h_sw = sw;
            scene.h_se = se;
            scene.h_ne = ne;
            scene.h_nw = nw;
            scene.model_stamp = scene.model_stamp.wrapping_add(1);
        }
    }

    /// Animate a ground decoration: set its anim fields and bump the stamp.
    fn animate_ground_decor(
        &mut self,
        x: i32,
        z: i32,
        angle: i32,
        sequence: i32,
        (sw, se, ne, nw): (i32, i32, i32, i32),
    ) {
        if let Some(decor) = self
            .world
            .as_deref_mut()
            .and_then(|w| w.get_gd_mut(self.minusedlevel, x, z))
        {
            decor.anim_seq = sequence;
            decor.anim_shape = 22;
            decor.anim_angle = angle;
            decor.h_sw = sw;
            decor.h_se = se;
            decor.h_ne = ne;
            decor.h_nw = nw;
            if let Some(w) = self.world.as_deref_mut() {
                w.bump_loc_stamp(self.minusedlevel, x, z, LocLayer::GROUND_DECOR);
            }
        }
    }

    /// Java wall-model-2 state machine for `animate_location_377`.
    pub(in crate::client::client) fn animate_wall(
        &mut self,
        x: i32,
        z: i32,
        shape: i32,
        angle: i32,
        sequence: i32,
        heights: (i32, i32, i32, i32),
    ) {
        let level = self.minusedlevel;
        let loop_cycle = self.loop_cycle;
        let (sw, se, ne, nw) = heights;
        let Some(wall) = self
            .world
            .as_deref_mut()
            .and_then(|w| w.get_wall_mut(level, x, z))
        else {
            return;
        };

        apply_wall_model2_state(wall, shape, angle, sequence, loop_cycle, heights);

        wall.anim_seq = sequence;
        wall.anim_shape = shape;
        wall.anim_angle = angle;
        wall.h_sw = sw;
        wall.h_se = se;
        wall.h_ne = ne;
        wall.h_nw = nw;
        if let Some(w) = self.world.as_deref_mut() {
            w.bump_loc_stamp(level, x, z, LocLayer::WALL);
        }
    }
}

/// Apply the wall-model-2 state: either a fresh L-shape state, or
/// preserve the original model2 when the wall has no prior animation.
fn apply_wall_model2_state(
    wall: &mut crate::dash3d::Wall,
    shape: i32,
    angle: i32,
    sequence: i32,
    loop_cycle: i32,
    (sw, se, ne, nw): (i32, i32, i32, i32),
) {
    if shape == crate::dash3d::LocShape::WALL_L {
        wall.wall_model2_state = Some(crate::dash3d::wall::WallModel2State {
            sequence: Some(sequence),
            angle: (angle + 1) & 0x3,
            h_sw: sw,
            h_se: se,
            h_ne: ne,
            h_nw: nw,
            start_cycle: loop_cycle,
        });
    } else if wall.anim_seq == -1
        && wall.wall_model2_state.is_none()
        && (wall.typecode2 & 0x1f) == crate::dash3d::LocShape::WALL_L
    {
        // Preserve the original model2, including placement-time heights.
        let info = wall.typecode2 & 0xff;
        wall.wall_model2_state = Some(crate::dash3d::wall::WallModel2State {
            sequence: None,
            angle: (((info >> 6) + 1) & 0x3),
            h_sw: wall.h_sw,
            h_se: wall.h_se,
            h_ne: wall.h_ne,
            h_nw: wall.h_nw,
            start_cycle: 0,
        });
    }
}
