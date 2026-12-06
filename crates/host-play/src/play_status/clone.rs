//! `SlotStatus` copies: the full clone, and a field-by-field `clone_from`
//! that reuses each String buffer.

use super::SlotStatus;

impl Clone for SlotStatus {
    fn clone(&self) -> Self {
        Self {
            username: self.username.clone(),
            world: self.world,
            startup_phase: self.startup_phase,
            startup_phase_started: self.startup_phase_started,
            startup_progress_percent: self.startup_progress_percent,
            startup_progress_message: self.startup_progress_message.clone(),
            login_started: self.login_started,
            connected: self.connected,
            ingame: self.ingame,
            scene_state: self.scene_state,
            login_lowmem: self.login_lowmem,
            error: self.error.clone(),
            login_refusal: self.login_refusal,
            worker_terminal: self.worker_terminal,
            runenergy: self.runenergy,
            run_sends: self.run_sends,
            tile_x: self.tile_x,
            tile_z: self.tile_z,
            tile_level: self.tile_level,
            player: self.player.clone(),
            main_modal_id: self.main_modal_id,
            welcome_hold: self.welcome_hold,
            welcome_failure: self.welcome_failure.clone(),
            welcome_notice: self.welcome_notice.clone(),
            walk_x: self.walk_x,
            walk_z: self.walk_z,
            walk_level: self.walk_level,
            queue_position: self.queue_position,
            queue_total: self.queue_total,
            queue_blocker: self.queue_blocker,
            login_latched: self.login_latched,
            login_latch_reason: self.login_latch_reason,
            bytes_in: self.bytes_in,
            bytes_out: self.bytes_out,
            stream_epoch: self.stream_epoch,
            chat_head: self.chat_head.clone(),
            chat_seq: self.chat_seq,
            tutorial_pending: self.tutorial_pending,
            random: self.random.clone(),
            condition: self.condition,
            survival: self.survival,
            script_paint: self.script_paint.clone(),
        }
    }

    fn clone_from(&mut self, source: &Self) {
        self.clone_startup_from(source);
        self.clone_runtime_from(source);
        self.clone_random_from(source);
    }
}

impl SlotStatus {
    /// Startup, login and connection fields.
    fn clone_startup_from(&mut self, source: &Self) {
        self.username.clone_from(&source.username);
        self.world.clone_from(&source.world);
        self.startup_phase.clone_from(&source.startup_phase);
        self.startup_phase_started
            .clone_from(&source.startup_phase_started);
        self.startup_progress_percent
            .clone_from(&source.startup_progress_percent);
        self.startup_progress_message
            .clone_from(&source.startup_progress_message);
        self.login_started.clone_from(&source.login_started);
        self.connected.clone_from(&source.connected);
        self.ingame.clone_from(&source.ingame);
        self.scene_state.clone_from(&source.scene_state);
        self.login_lowmem = source.login_lowmem;
        self.error.clone_from(&source.error);
        self.login_refusal = source.login_refusal;
        self.worker_terminal.clone_from(&source.worker_terminal);
    }

    /// Scene, queue, walk, stream, chat and script fields.
    fn clone_runtime_from(&mut self, source: &Self) {
        self.runenergy.clone_from(&source.runenergy);
        self.run_sends.clone_from(&source.run_sends);
        self.tile_x.clone_from(&source.tile_x);
        self.tile_z.clone_from(&source.tile_z);
        self.tile_level.clone_from(&source.tile_level);
        self.player.clone_from(&source.player);
        self.main_modal_id.clone_from(&source.main_modal_id);
        self.welcome_hold.clone_from(&source.welcome_hold);
        self.welcome_failure.clone_from(&source.welcome_failure);
        self.welcome_notice.clone_from(&source.welcome_notice);
        self.walk_x.clone_from(&source.walk_x);
        self.walk_z.clone_from(&source.walk_z);
        self.walk_level.clone_from(&source.walk_level);
        self.queue_position.clone_from(&source.queue_position);
        self.queue_total.clone_from(&source.queue_total);
        self.queue_blocker = source.queue_blocker;
        self.login_latched.clone_from(&source.login_latched);
        self.login_latch_reason
            .clone_from(&source.login_latch_reason);
        self.bytes_in.clone_from(&source.bytes_in);
        self.bytes_out.clone_from(&source.bytes_out);
        self.stream_epoch = source.stream_epoch;
        self.chat_head.clone_from(&source.chat_head);
        self.chat_seq = source.chat_seq;
        self.tutorial_pending = source.tutorial_pending;
        self.script_paint.clone_from(&source.script_paint);
        self.condition = source.condition;
        self.survival = source.survival;
    }

    /// The random-event status, field by field.
    fn clone_random_from(&mut self, source: &Self) {
        // Keep the copy field-by-field to reuse String buffers; the equality
        // test below also checks that a newly added field is not left behind.
        let source_random = &source.random;
        let random = &mut self.random;
        random.kind.clone_from(&source_random.kind);
        random.name.clone_from(&source_random.name);
        random.ours = source_random.ours;
        random.handling = source_random.handling;
        random.hold = source_random.hold;
        random.toggle = source_random.toggle;
        random.claim.clone_from(&source_random.claim);
        random.cooldown = source_random.cooldown;
        random.response = source_random.response;
        random.fight = source_random.fight;
        #[cfg(feature = "live-probe")]
        {
            random.fight_outcome = source_random.fight_outcome;
            random.no_progress_ticks = source_random.no_progress_ticks;
        }
    }
}
