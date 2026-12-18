//! Simulation pump, network poll, and input-shell operations on the adapted `Client`.

use client::client::GameShell;

use super::Client;

impl Client {
    /// Run one client `mainloop` pass.
    pub fn mainloop(&mut self) {
        self.0.mainloop();
    }

    /// Advance host-driven animations; `recovered_cycle` marks a catch-up cycle.
    pub fn advance_hosted_animations(&mut self, recovered_cycle: bool) {
        self.0.advance_hosted_animations(recovered_cycle);
    }

    /// Replay one missed 20 ms client cycle: entity motion, chat timeout, and camera shake.
    pub fn recover_entity_cycle(&mut self) {
        let raw = &mut self.0;
        raw.loop_cycle = raw.loop_cycle.wrapping_add(1);
        raw.move_players();
        raw.move_npcs();
        raw.timeout_chat();
        raw.advance_hosted_animations(true);
        for cycle in &mut raw.cam_shake_cycle {
            *cycle = cycle.wrapping_add(1);
        }
    }

    /// Advance queued sounds and entity motion by one lockstep tick.
    pub fn advance_lockstep_tick(&mut self) {
        let raw = &mut self.0;
        raw.sounds_do_queue();
        raw.move_players();
        raw.move_npcs();
        raw.timeout_chat();
    }

    /// Forget the client's pending walk path.
    pub fn clear_try_move_path(&mut self) {
        self.0.try_move_path.clear();
    }

    /// Set the client cycle counter driven by an external clock.
    pub fn set_loop_cycle(&mut self, cycle: i32) {
        self.0.loop_cycle = cycle;
    }

    /// Drain inbound game packets, OnDemand chunks, and a pending scene build once.
    pub fn pump_network(&mut self) {
        let raw = &mut self.0;
        while raw.tcp_in() {}
        let _ = raw.on_demand_loop();
        if raw.scene_state == 1 {
            let _ = raw.check_scene();
        }
    }

    /// The key and mouse queues fed by the host input bridge.
    pub fn input_shell_mut(&mut self) -> &mut GameShell {
        &mut self.0.shell
    }

    /// The key and mouse queues read by the client loop.
    pub fn input_shell(&self) -> &GameShell {
        &self.0.shell
    }

    /// Scene-local tiles of the pending walk path.
    pub fn try_move_path(&self) -> &[(i32, i32)] {
        &self.0.try_move_path
    }

    /// Whether the run toggle is on.
    pub fn run_enabled(&self) -> bool {
        self.0.run_enabled()
    }

    /// The client cycle counter.
    pub fn loop_cycle(&self) -> i32 {
        self.0.loop_cycle
    }

    /// Scene build state; `2` is a built, playable scene.
    pub fn scene_state(&self) -> i32 {
        self.0.scene_state
    }
}
