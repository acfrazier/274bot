use super::ext_entity::WorldQueryExt;
use super::view_actor::{ActorQueryView, NpcQueryView, PlayerQueryView};
use super::Query;

/// Actor filters: animation/combat/interaction/movement/health
/// (the m8aq `ActorQuery`).
pub trait ActorQueryExt<'a, T>: WorldQueryExt<'a, T> {
    fn with_animation(&mut self, animations: &[i32]) -> &mut Self;
    fn with_pose_animation(&mut self, animations: &[i32]) -> &mut Self;
    fn in_combat(&mut self) -> &mut Self;
    fn not_in_combat(&mut self) -> &mut Self;
    fn interacting(&mut self) -> &mut Self;
    fn not_interacting(&mut self) -> &mut Self;
    fn targeting_npc(&mut self, indexes: &[usize]) -> &mut Self;
    fn targeting_player(&mut self, indexes: &[usize]) -> &mut Self;
    fn moving(&mut self) -> &mut Self;
    fn stationary(&mut self) -> &mut Self;
    fn running(&mut self) -> &mut Self;
    fn walking(&mut self) -> &mut Self;
    fn alive(&mut self) -> &mut Self;
    fn dead(&mut self) -> &mut Self;
    fn health_at_least(&mut self, percent: i32) -> &mut Self;
    fn health_at_most(&mut self, percent: i32) -> &mut Self;
}

impl<'a, T: ActorQueryView> ActorQueryExt<'a, T> for Query<'a, T> {
    fn with_animation(&mut self, animations: &[i32]) -> &mut Self {
        let animations: Vec<i32> = animations.to_vec();
        self.where_(move |v: &T| animations.contains(&v.view_animation()))
    }

    fn with_pose_animation(&mut self, animations: &[i32]) -> &mut Self {
        let animations: Vec<i32> = animations.to_vec();
        self.where_(move |v: &T| animations.contains(&v.view_pose_animation()))
    }

    fn in_combat(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_in_combat())
    }

    fn not_in_combat(&mut self) -> &mut Self {
        self.where_(|v: &T| !v.view_in_combat())
    }

    fn interacting(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_target().is_some())
    }

    fn not_interacting(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_target().is_none())
    }

    fn targeting_npc(&mut self, indexes: &[usize]) -> &mut Self {
        let indexes: Vec<usize> = indexes.to_vec();
        self.where_(move |v: &T| match v.view_target() {
            Some(t) => t.kind == crate::snapshot::ActorKind::Npc && indexes.contains(&t.index),
            None => false,
        })
    }

    fn targeting_player(&mut self, indexes: &[usize]) -> &mut Self {
        let indexes: Vec<usize> = indexes.to_vec();
        self.where_(move |v: &T| match v.view_target() {
            Some(t) => t.kind == crate::snapshot::ActorKind::Player && indexes.contains(&t.index),
            None => false,
        })
    }

    fn moving(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_moving())
    }

    fn stationary(&mut self) -> &mut Self {
        self.where_(|v: &T| !v.view_moving())
    }

    fn running(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_moving() && v.view_running())
    }

    fn walking(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_moving() && !v.view_running())
    }

    fn alive(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_total_health() == 0 || v.view_health() > 0)
    }

    fn dead(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_total_health() > 0 && v.view_health() == 0)
    }

    fn health_at_least(&mut self, percent: i32) -> &mut Self {
        self.where_(move |v: &T| {
            v.view_total_health() > 0
                && (v.view_health() as i64) * 100 >= (v.view_total_health() as i64) * percent as i64
        })
    }

    fn health_at_most(&mut self, percent: i32) -> &mut Self {
        self.where_(move |v: &T| {
            v.view_total_health() > 0
                && (v.view_health() as i64) * 100 <= (v.view_total_health() as i64) * percent as i64
        })
    }
}

/// NPC filters (the m8aq `NpcQuery`).
pub trait NpcQueryExt<'a, T>: ActorQueryExt<'a, T> {
    fn with_level(&mut self, levels: &[i32]) -> &mut Self;
    fn level_at_least(&mut self, level: i32) -> &mut Self;
    fn level_at_most(&mut self, level: i32) -> &mut Self;
    fn with_size(&mut self, sizes: &[i32]) -> &mut Self;
    fn interacting_with_local(&mut self, self_slot: usize) -> &mut Self;
}

impl<'a, T: NpcQueryView> NpcQueryExt<'a, T> for Query<'a, T> {
    fn with_level(&mut self, levels: &[i32]) -> &mut Self {
        let levels: Vec<i32> = levels.to_vec();
        self.where_(move |v: &T| levels.contains(&v.view_level()))
    }

    fn level_at_least(&mut self, level: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_level() >= level)
    }

    fn level_at_most(&mut self, level: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_level() <= level)
    }

    fn with_size(&mut self, sizes: &[i32]) -> &mut Self {
        let sizes: Vec<i32> = sizes.to_vec();
        self.where_(move |v: &T| sizes.contains(&v.view_size()))
    }

    fn interacting_with_local(&mut self, self_slot: usize) -> &mut Self {
        self.targeting_player(&[self_slot])
    }
}

/// Player filters (the m8aq `PlayerQuery`).
pub trait PlayerQueryExt<'a, T>: ActorQueryExt<'a, T> {
    fn with_combat_level(&mut self, levels: &[i32]) -> &mut Self;
    fn combat_level_at_least(&mut self, level: i32) -> &mut Self;
    fn combat_level_at_most(&mut self, level: i32) -> &mut Self;
    fn with_skill_level(&mut self, levels: &[i32]) -> &mut Self;
}

impl<'a, T: PlayerQueryView> PlayerQueryExt<'a, T> for Query<'a, T> {
    fn with_combat_level(&mut self, levels: &[i32]) -> &mut Self {
        let levels: Vec<i32> = levels.to_vec();
        self.where_(move |v: &T| levels.contains(&v.view_combat_level()))
    }

    fn combat_level_at_least(&mut self, level: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_combat_level() >= level)
    }

    fn combat_level_at_most(&mut self, level: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_combat_level() <= level)
    }

    fn with_skill_level(&mut self, levels: &[i32]) -> &mut Self {
        let levels: Vec<i32> = levels.to_vec();
        self.where_(move |v: &T| levels.contains(&v.view_skill_level()))
    }
}
