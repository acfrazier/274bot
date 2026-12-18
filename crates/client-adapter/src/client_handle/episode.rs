//! Episode-transient state scrub for a persistent lockstep `Client`.

use client::client::Client as RawClient;
use client::dash3d::client_entity::ClientEntity;

use super::Client;

impl Client {
    /// Zero episode-transient interaction counters and every entity's combat and motion state.
    pub fn scrub_episode_state(&mut self) {
        scrub_interaction(&mut self.0);
        scrub_oplogic(&mut self.0);
        let raw = &mut self.0;
        raw.projectiles.clear();
        raw.spotanims.clear();
        if let Some(local) = raw.local_player.as_mut() {
            scrub_entity(&mut local.entity);
        }
        for player in raw.players.iter_mut().flatten() {
            scrub_entity(&mut player.entity);
        }
        for npc in raw.npc.iter_mut().flatten() {
            scrub_entity(&mut npc.entity);
        }
    }
}

fn scrub_interaction(raw: &mut RawClient) {
    raw.loop_cycle = 0;
    raw.minimap_flag_x = 0;
    raw.minimap_flag_z = 0;
    raw.try_move_path.clear();
    raw.is_menu_open = false;
    raw.use_mode = 0;
    raw.target_mode = 0;
    raw.selected_area = 0;
    raw.selected_cycle = 0;
    raw.cross_mode = 0;
    raw.cross_cycle = 0;
    raw.dialog_input_open = false;
}

fn scrub_oplogic(raw: &mut RawClient) {
    raw.oplogic1 = 0;
    raw.oplogic2 = 0;
    raw.oplogic3 = 0;
    raw.oplogic4 = 0;
    raw.oplogic5 = 0;
    raw.oplogic6 = 0;
    raw.oplogic7 = 0;
    raw.oplogic8 = 0;
    raw.oplogic9 = 0;
    raw.cyclelogic2 = 0;
    raw.cyclelogic6 = 0;
}

fn scrub_entity(entity: &mut ClientEntity) {
    scrub_entity_combat(entity);
    scrub_entity_motion(entity);
}

fn scrub_entity_combat(entity: &mut ClientEntity) {
    entity.combat_cycle = -1000;
    entity.damage_values = [0; 4];
    entity.damage_types = [0; 4];
    entity.damage_cycles = [0; 4];
    entity.health = 0;
    entity.total_health = 0;
    entity.face_entity = -1;
    entity.face_square_x = 0;
    entity.face_square_z = 0;
    entity.chat_message = None;
    entity.chat_timer = 0;
    entity.cycle = 0;
}

fn scrub_entity_motion(entity: &mut ClientEntity) {
    entity.secondary_anim = -1;
    entity.secondary_anim_frame = 0;
    entity.secondary_anim_cycle = 0;
    entity.primary_anim = -1;
    entity.primary_anim_frame = 0;
    entity.primary_anim_cycle = 0;
    entity.primary_anim_delay = 0;
    entity.primary_anim_loop = 0;
    entity.spotanim_id = -1;
    entity.spotanim_frame = 0;
    entity.spotanim_cycle = 0;
    entity.spotanim_last_cycle = 0;
    entity.exact_move_start = 0;
    entity.exact_move_end = 0;
    entity.route_length = 0;
    entity.anim_delay_move = 0;
    entity.preanim_route_length = 0;
}
