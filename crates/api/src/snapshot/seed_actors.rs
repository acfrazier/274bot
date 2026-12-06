use super::*;

impl GameSnapshot {
    pub fn seed_npcs(&mut self, rows: Vec<NpcView>) {
        self.npc = rows;
    }

    pub fn seed_ground_items(&mut self, rows: Vec<GroundItemView>) {
        self.ground_item = rows;
    }

    pub fn seed_runenergy(&mut self, energy: i32) {
        self.runenergy = energy;
    }

    pub fn seed_local_player(&mut self, player: LocalPlayerView) {
        self.player = Some(player);
        self.players_available = true;
    }

    /// Offline fixture seed for the raw local hitmark observation.
    pub fn seed_hitmarks(&mut self, marks: HitmarksView) {
        self.taking_damage = marks
            .marks
            .iter()
            .any(|mark| mark.kind == 1 && mark.value > 0 && mark.cycle > marks.loop_cycle);
        self.hitmarks = Some(marks);
    }

    /// Offline fixture seed for the current projectile family.
    pub fn seed_projectiles(&mut self, rows: Vec<ProjectileView>) {
        self.projectiles = rows;
    }

    /// Offline fixture seed for an observed remote-player family.
    pub fn seed_players(&mut self, rows: Vec<PlayerView>) {
        self.players = rows;
        self.players_available = true;
    }
}
