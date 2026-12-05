use super::view_entity::WorldQueryView;
use crate::snapshot::{ActorTargetView, LocLayer, LocView, NpcView, PlayerView};

pub(crate) trait ActorQueryView: WorldQueryView {
    fn view_animation(&self) -> i32;
    fn view_pose_animation(&self) -> i32;
    fn view_in_combat(&self) -> bool;
    fn view_health(&self) -> i32;
    fn view_total_health(&self) -> i32;
    fn view_target(&self) -> Option<ActorTargetView>;
    fn view_moving(&self) -> bool;
    fn view_running(&self) -> bool;
}

pub(crate) trait NpcQueryView: ActorQueryView {
    fn view_level(&self) -> i32;
    fn view_size(&self) -> i32;
}

pub(crate) trait PlayerQueryView: ActorQueryView {
    fn view_combat_level(&self) -> i32;
    fn view_skill_level(&self) -> i32;
}

pub(crate) trait LocalQueryView: WorldQueryView {
    fn view_layer(&self) -> LocLayer;
    fn view_shape(&self) -> i32;
    fn view_angle(&self) -> i32;
    fn view_footprint_width(&self) -> i32;
    fn view_footprint_length(&self) -> i32;
    fn view_block_walk(&self) -> bool;
    fn view_block_range(&self) -> bool;
    fn view_active(&self) -> bool;
    fn view_animation(&self) -> i32;
}
impl ActorQueryView for NpcView {
    fn view_animation(&self) -> i32 {
        self.animation
    }
    fn view_pose_animation(&self) -> i32 {
        self.pose_animation
    }
    fn view_in_combat(&self) -> bool {
        self.in_combat
    }
    fn view_health(&self) -> i32 {
        self.health
    }
    fn view_total_health(&self) -> i32 {
        self.total_health
    }
    fn view_target(&self) -> Option<ActorTargetView> {
        self.target
    }
    fn view_moving(&self) -> bool {
        self.moving
    }
    fn view_running(&self) -> bool {
        self.running
    }
}

impl NpcQueryView for NpcView {
    fn view_level(&self) -> i32 {
        self.level
    }
    fn view_size(&self) -> i32 {
        self.size
    }
}
impl ActorQueryView for PlayerView {
    fn view_animation(&self) -> i32 {
        self.actor.animation
    }
    fn view_pose_animation(&self) -> i32 {
        self.actor.pose_animation
    }
    fn view_in_combat(&self) -> bool {
        self.actor.in_combat
    }
    fn view_health(&self) -> i32 {
        self.actor.health
    }
    fn view_total_health(&self) -> i32 {
        self.actor.total_health
    }
    fn view_target(&self) -> Option<ActorTargetView> {
        self.actor.target
    }
    fn view_moving(&self) -> bool {
        self.actor.moving
    }
    fn view_running(&self) -> bool {
        self.actor.running
    }
}

impl PlayerQueryView for PlayerView {
    fn view_combat_level(&self) -> i32 {
        self.combat_level
    }
    fn view_skill_level(&self) -> i32 {
        self.skill_level
    }
}
impl LocalQueryView for LocView {
    fn view_layer(&self) -> LocLayer {
        self.layer
    }
    fn view_shape(&self) -> i32 {
        self.shape
    }
    fn view_angle(&self) -> i32 {
        self.angle
    }
    fn view_footprint_width(&self) -> i32 {
        self.footprint_width
    }
    fn view_footprint_length(&self) -> i32 {
        self.footprint_length
    }
    fn view_block_walk(&self) -> bool {
        self.block_walk
    }
    fn view_block_range(&self) -> bool {
        self.block_range
    }
    fn view_active(&self) -> bool {
        self.active
    }
    fn view_animation(&self) -> i32 {
        self.animation
    }
}
