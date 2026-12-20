use super::*;
use crate::client::outbound_377;

// TS 2043-2048: the reboot countdown holds at 1 during logout countdown.
impl Client {
    pub(super) fn game_loop_input_phase(&mut self) {
        if self.ingame {
            if let Some(t) = &mut self.shell.ground_trace {
                t.tick(
                    self.shell.mouse_click_button,
                    self.shell.mouse_click_x,
                    self.shell.mouse_click_y,
                );
                if t.input_pending {
                    t.event(
                        "input_state",
                        &[
                            ("pending_message", self.tut_com_message.is_some() as i64),
                            ("menu_open", self.is_menu_open as i64),
                            ("scene", self.scene_state as i64),
                        ],
                    );
                }
            }
        }
        self.game_loop_timers();
        let observed_tick = self.out.has_observer().then_some(self.gens.player_info);
        for _ in 0..5 {
            if !self.tcp_in() {
                break;
            }
        }
        if observed_tick.is_some_and(|tick| tick != self.gens.player_info) {
            self.out
                .observe_tick(self.gens.player_info, self.gens.session);
        }
    }

    fn game_loop_timers(&mut self) {
        if self.reboot_timer > 1 {
            self.reboot_timer -= 1;
        }
        if self.logout_timer > 0 {
            self.logout_timer -= 1;
        }
    }

    // TS 2191-2192: the scene/minimap pass follows inbound reads.
    pub(super) fn game_loop_world_phase(&mut self) {
        if self.ingame && self.logout_timer == 0 {
            self.pending_local_idle_request = false;
        }
        if !self.ingame {
            return;
        }
        if !self.revision.is_377() {
            self.input_packets_289();
        } else {
            self.input_packets_377();
        }
        self.check_minimap();
        self.loc_change_do_queue();
        self.sounds_do_queue();
        self.world_update_num += 1;
        if !self.draw {
            self.world_update_num = 0;
        }
        self.game_loop_interface_timeouts();
        self.handle_obj_drag();
        self.game_loop_dispatch_state();
        self.game_loop_anticheat();
    }

    // TS 2206-2226: crosshair fade and OP_HELD outline timeout.
    fn game_loop_interface_timeouts(&mut self) {
        if self.cross_mode != 0 {
            self.cross_cycle += 20;
            if self.cross_cycle >= 400 {
                self.cross_mode = 0;
            }
        }
        if self.selected_area != 0 {
            self.selected_cycle += 1;
            if self.selected_cycle >= 15 {
                if self.selected_area == 2 {
                    self.redraw_side = true;
                }
                if self.selected_area == 3 {
                    self.redraw_chat = true;
                }
                self.selected_area = 0;
            }
        }
    }

    fn game_loop_dispatch_state(&mut self) {
        if let Some(t) = self
            .shell
            .ground_trace
            .as_mut()
            .filter(|t| t.active() && t.input_pending)
        {
            t.event(
                "dispatch_state",
                &[
                    ("pending_message", self.tut_com_message.is_some() as i64),
                    ("menu_open", self.is_menu_open as i64),
                    ("button", self.shell.mouse_click_button as i64),
                ],
            );
        }
    }

    // J274 Client.java:9550-9554 and J289:6023-6027 share this cadence.
    fn game_loop_anticheat(&mut self) {
        if !self.revision.is_377() {
            self.cyclelogic7_legacy += 1;
            if self.cyclelogic7_legacy > 62 {
                self.cyclelogic7_legacy = 0;
                self.out
                    .p1_enc(self.client_opcode(ClientProt::ANTICHEAT_CYCLELOGIC7));
            }
        }
    }

    // TS 2229-2300: object dragging precedes click handlers.
    pub(super) fn game_loop_click_phase(&mut self) -> bool {
        let fullscreen_input = self.fullscreen_interface_id_0 != -1;
        if fullscreen_input {
            if let Some(world) = self.world.as_deref_mut() {
                world.ground_x = -1;
                world.ground_z = -1;
            }
            if !self.is_menu_open {
                self.build_minimenu();
            }
        }
        self.handle_tab_clicks();
        self.handle_side_if_clicks();
        self.handle_main_if_clicks();
        self.handle_chat_if_clicks();
        self.chat_mode_loop();
        if self.revision.is_377() {
            self.chat_mode_packet_377();
        }
        self.handle_chat_input();
        self.game_loop_ground_pick();
        self.mouse_loop();
        self.game_loop_menu_trace();
        if !fullscreen_input {
            self.minimap_loop();
        }
        fullscreen_input
    }

    fn game_loop_ground_pick(&mut self) {
        let ground_pick = self
            .world
            .as_deref_mut()
            .filter(|world| world.ground_x != -1)
            .map(|world| {
                let pick = (world.ground_x, world.ground_z);
                world.ground_x = -1;
                pick
            });
        if let Some((ground_x, ground_z)) = ground_pick {
            self.game_loop_route_ground(ground_x, ground_z);
        }
    }

    fn game_loop_route_ground(&mut self, ground_x: i32, ground_z: i32) {
        let src = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]));
        if let Some(t) = self
            .shell
            .ground_trace
            .as_mut()
            .filter(|t| t.active() && t.armed && t.rendered)
        {
            t.routing = true;
            t.event(
                "source",
                &[
                    ("present", src.is_some() as i64),
                    ("x", src.map_or(-1, |s| s.0) as i64),
                    ("z", src.map_or(-1, |s| s.1) as i64),
                    ("base_x", self.map_build_base_x as i64),
                    ("base_z", self.map_build_base_z as i64),
                    ("plane", self.minusedlevel as i64),
                    ("target_x", ground_x as i64),
                    ("target_z", ground_z as i64),
                ],
            );
            if src.is_none() {
                t.complete("no_local_source");
            }
        }
        if let Some((src_x, src_z)) = src {
            self.game_loop_route_move(src_x, src_z, ground_x, ground_z);
        }
    }

    // TS 2317-2322: a successful walk re-arms the crosshair.
    fn game_loop_route_move(&mut self, src_x: i32, src_z: i32, ground_x: i32, ground_z: i32) {
        let moved = self.tryMove(TryMoveArgs {
            src_x,
            src_z,
            dx: ground_x,
            dz: ground_z,
            try_nearest: true,
            ..TryMoveArgs::default()
        });
        if let Some(t) = self
            .shell
            .ground_trace
            .as_mut()
            .filter(|t| t.active() && t.routing)
        {
            t.event(
                "route",
                &[
                    ("result", moved as i64),
                    ("nearest", self.try_move_nearest as i64),
                    (
                        "endpoint_x",
                        if moved {
                            self.minimap_flag_x as i64
                        } else {
                            -1
                        },
                    ),
                    (
                        "endpoint_z",
                        if moved {
                            self.minimap_flag_z as i64
                        } else {
                            -1
                        },
                    ),
                ],
            );
            t.routing = false;
            if !moved {
                t.complete("route_failed");
            }
        }
        if moved {
            self.cross_x = self.shell.mouse_click_x;
            self.cross_y = self.shell.mouse_click_y;
            self.cross_mode = 1;
            self.cross_cycle = 0;
        }
    }

    fn game_loop_menu_trace(&mut self) {
        if let Some(t) = self
            .shell
            .ground_trace
            .as_mut()
            .filter(|t| t.active() && t.input_pending)
        {
            t.event(
                "menu_after",
                &[
                    ("open", self.is_menu_open as i64),
                    ("armed", t.armed as i64),
                    ("button", self.shell.mouse_click_button as i64),
                ],
            );
            t.input_pending = false;
        }
        if let Some(t) = self
            .shell
            .ground_trace
            .as_mut()
            .filter(|t| t.active() && !t.armed && !self.is_menu_open)
        {
            t.complete("no_walk_selected");
        }
    }

    // Java 9466-9467 then 9580: movement precedes the camera pass.
    pub(super) fn game_loop_entity_phase(&mut self) {
        self.move_players();
        self.move_npcs();
        self.timeout_chat();
        if self.scene_state == 2 && self.cinema_cam {
            self.cinema_camera();
        }
        for i in 0..5 {
            self.cam_shake_cycle[i] += 1;
        }
    }

    // Host-owned sessions are unattended unless explicitly configured.
    pub(super) fn game_loop_idle_phase(&mut self) -> bool {
        let mut queued_local_idle_request = false;
        if self.idle_timer_suppressed() {
            self.shell.idle_cycles = 0;
        } else {
            self.shell.idle_cycles += 1;
            if self.shell.idle_cycles > 4500 {
                self.shell.idle_cycles -= 500;
                self.logout_timer = 250;
                if self.revision.is_377() {
                    outbound_377::idle_timer_377(&mut self.out);
                } else {
                    self.out.p1_enc(self.client_opcode(ClientProt::IDLE_TIMER));
                }
                queued_local_idle_request = true;
            }
        }
        self.game_loop_dead_server();
        queued_local_idle_request
    }

    // Wall-clock deadline remains bounded when the host parks the slot.
    fn game_loop_dead_server(&mut self) {
        if let Some(elapsed) = self
            .last_response
            .map(|last| last.elapsed())
            .filter(|elapsed| *elapsed > SERVER_TIMEOUT)
        {
            self.record_session_exit(SessionExitReason::DeadServerDeadline { elapsed });
            self.lost_con();
        }
    }

    // A successful combined flush starts the next keepalive interval.
    pub(super) fn game_loop_network_phase(&mut self, queued_local_idle_request: bool) -> bool {
        if self.last_outbound.elapsed() >= KEEPALIVE_INTERVAL {
            if self.revision.is_377() {
                outbound_377::no_timeout(&mut self.out);
            } else {
                self.out.p1_enc(self.client_opcode(ClientProt::NO_TIMEOUT));
            }
        }
        if self.revision.is_377() {
            if let Some(opcode) = self.outbound.r377().unmapped.take() {
                self.out.pos = 0;
                self.record_session_exit(self.protocol_error("unsupported_outbound_377", opcode));
                self.logout();
                return false;
            }
        }
        let write_result = self.game_loop_write();
        self.game_loop_write_trace(&write_result);
        self.game_loop_write_result(write_result, queued_local_idle_request);
        true
    }

    fn game_loop_write(&mut self) -> Option<Result<(), std::io::Error>> {
        if let Some(stream) = self.stream.as_mut() {
            if self.out.pos > 0 {
                self.out.finish_packet();
                return Some(stream.write(self.out.data(), self.out.pos));
            }
        }
        None
    }

    fn game_loop_write_trace(&mut self, write_result: &Option<Result<(), std::io::Error>>) {
        if let Some(t) = self
            .shell
            .ground_trace
            .as_mut()
            .filter(|t| t.active() && t.pending_write)
        {
            t.event(
                "write",
                &[
                    ("stream", self.stream.is_some() as i64),
                    (
                        "result",
                        match write_result {
                            Some(Ok(())) => 1,
                            Some(Err(_)) => -1,
                            None => 0,
                        },
                    ),
                ],
            );
            t.complete(match write_result {
                Some(Ok(())) => "stream_write_ok",
                Some(Err(_)) => "stream_write_error",
                None => "no_stream_write",
            });
        }
    }

    fn game_loop_write_result(
        &mut self,
        write_result: Option<Result<(), std::io::Error>>,
        queued_local_idle_request: bool,
    ) {
        match write_result {
            Some(Ok(())) => {
                if queued_local_idle_request {
                    self.pending_local_idle_request = true;
                }
                self.out.pos = 0;
                self.last_outbound = Instant::now();
            }
            Some(Err(error)) => {
                self.record_write_exit(&error);
                self.lost_con();
            }
            None => {}
        }
    }

    pub(super) fn split_facing_target(
        &self,
        e: &ClientEntity,
        detached_target: Option<DetachedMovementTarget>,
    ) -> Option<(i32, i32)> {
        if e.face_entity != -1 && e.face_entity < 32768 {
            let target = match detached_target {
                Some(DetachedMovementTarget::Npc { index, x, z })
                    if index == e.face_entity as usize =>
                {
                    Some((x, z))
                }
                _ => self
                    .npc
                    .get(e.face_entity as usize)
                    .and_then(|n| n.as_ref())
                    .map(|npc| (npc.x, npc.z)),
            };
            return target;
        }
        None
    }

    // Java reads `players[LOCAL_PLAYER_INDEX]`, the moving entity.
    pub(super) fn split_player_facing_target(
        &self,
        e: &ClientEntity,
        is_local: bool,
        detached_target: Option<DetachedMovementTarget>,
    ) -> Option<(i32, i32)> {
        let mut index = e.face_entity - 32768;
        if index == self.self_slot {
            index = LOCAL_PLAYER_INDEX;
        }
        if index == LOCAL_PLAYER_INDEX {
            if is_local {
                return Some((e.x, e.z));
            }
            return self.local_player.as_ref().map(|local| (local.x, local.z));
        }
        match detached_target {
            Some(DetachedMovementTarget::Player {
                index: detached_index,
                x,
                z,
            }) if detached_index == index as usize => Some((x, z)),
            _ => self
                .players
                .get(index as usize)
                .and_then(|p| p.as_ref())
                .map(|player| (player.x, player.z)),
        }
    }

    pub(super) fn face_entity_toward(e: &mut ClientEntity, target: (i32, i32)) {
        let dx = e.x - target.0;
        let dz = e.z - target.1;
        if dx != 0 || dz != 0 {
            e.dst_yaw = ((dx as f64).atan2(dz as f64) * 325.949) as i32 & 0x7ff;
        }
    }

    pub(super) fn face_square_target(&self, e: &mut ClientEntity) {
        if (e.face_square_x == 0 && e.face_square_z == 0)
            || (e.route_length != 0 && e.anim_delay_move == 0)
        {
            return;
        }
        let dx = e.x - (e.face_square_x - self.map_build_base_x - self.map_build_base_x) * 64;
        let dz = e.z - (e.face_square_z - self.map_build_base_z - self.map_build_base_z) * 64;
        if dx != 0 || dz != 0 {
            e.dst_yaw = ((dx as f64).atan2(dz as f64) * 325.949) as i32 & 0x7ff;
        }
        e.face_square_x = 0;
        e.face_square_z = 0;
    }

    pub(super) fn update_entity_yaw(e: &mut ClientEntity) {
        let remaining = (e.dst_yaw - e.yaw) & 0x7ff;
        if remaining == 0 {
            return;
        }
        if remaining < e.turnspeed || remaining > 2048 - e.turnspeed {
            e.yaw = e.dst_yaw;
        } else if remaining > 1024 {
            e.yaw -= e.turnspeed;
        } else {
            e.yaw += e.turnspeed;
        }
        e.yaw &= 0x7ff;
        if e.secondary_anim != e.readyanim || e.yaw == e.dst_yaw {
            return;
        }
        if e.turnanim != -1 {
            e.secondary_anim = e.turnanim;
            return;
        }
        e.secondary_anim = e.walkanim;
    }
}
