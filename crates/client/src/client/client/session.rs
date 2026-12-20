// Focused Client implementation slice.
use super::*;

impl Client {
    pub fn revision(&self) -> ClientRevision {
        self.revision
    }

    pub fn fullscreen_interface_id(&self) -> i32 {
        self.fullscreen_interface_id_0
    }

    pub(crate) fn interface_layer_size(&self, id: i32, width: i32, height: i32) -> (i32, i32) {
        if self.revision.is_377()
            && (id == self.fullscreen_interface_id_0 || id == self.fullscreen_interface_id_1)
            && width == 512
            && height == 334
        {
            (APPLET_W, APPLET_H)
        } else {
            (width, height)
        }
    }

    pub fn session_start_gens(&self) -> ClientGens {
        self.session_start_gens
    }

    pub fn zone_replay_complete_zones(&self) -> [u64; REPLAY_ZONE_WORDS] {
        if self.revision.is_289() {
            self.zone_replay_marks.complete
        } else {
            [0; REPLAY_ZONE_WORDS]
        }
    }

    pub(super) fn record_zone_replay_reset(&mut self, tile_x: i32, tile_z: i32) {
        if self.revision.is_289() {
            self.zone_replay_marks.reset(tile_x, tile_z);
        }
    }

    pub(super) fn complete_zone_replay_after_player_info(&mut self) {
        if self.revision.is_289() {
            let player_tile = self
                .local_player
                .as_ref()
                .map(|player| (player.route_x[0], player.route_z[0]));
            self.zone_replay_marks.player_info(player_tile);
        }
    }

    pub(super) fn clear_zone_replay_marks(&mut self) {
        self.zone_replay_marks.clear();
    }

    pub fn inventory_packet_state(&self, component: i32) -> Option<InventoryPacketState> {
        self.inventory_packet_states.get(&component).copied()
    }

    pub fn inventory_packet_states(&self) -> &HashMap<i32, InventoryPacketState> {
        &self.inventory_packet_states
    }

    pub fn main_modal_packet_state(&self) -> MainModalPacketState {
        self.main_modal_packet_state
    }

    pub fn local_animation_update(&self) -> Option<LocalAnimationUpdate> {
        self.local_animation_update
    }

    pub(crate) fn next_packet_observation(&mut self) -> u64 {
        self.packet_observation = self.packet_observation.wrapping_add(1);
        self.packet_observation
    }

    pub(crate) fn observe_inventory_full(&mut self, component: i32) {
        let observation = self.next_packet_observation();
        let state = self.inventory_packet_states.entry(component).or_default();
        state.generation = state.generation.wrapping_add(1);
        state.full_generation = state.full_generation.wrapping_add(1);
        state.transmitting = true;
        state.full_observation = observation;
        #[cfg(feature = "scenario-observe")]
        self.observe_decoded_inventory_full(component);
    }

    pub(crate) fn observe_inventory_partial(&mut self, component: i32) {
        self.next_packet_observation();
        let state = self.inventory_packet_states.entry(component).or_default();
        state.generation = state.generation.wrapping_add(1);
        state.transmitting = true;
    }

    pub(crate) fn observe_inventory_stop(&mut self, component: i32) {
        self.next_packet_observation();
        let state = self.inventory_packet_states.entry(component).or_default();
        state.generation = state.generation.wrapping_add(1);
        state.transmitting = false;
        #[cfg(feature = "scenario-observe")]
        self.observe_decoded_inventory_stop(component);
    }

    pub(crate) fn observe_main_modal_open(&mut self) {
        let observation = self.next_packet_observation();
        if self.main_modal_id != -1 {
            self.main_modal_packet_state.closed_observation = observation;
        }
        self.main_modal_packet_state.generation =
            self.main_modal_packet_state.generation.wrapping_add(1);
        self.main_modal_packet_state.opened_observation = observation;
    }

    pub(crate) fn observe_main_modal_close(&mut self) {
        if self.main_modal_id == -1 {
            return;
        }
        let observation = self.next_packet_observation();
        self.main_modal_packet_state.generation =
            self.main_modal_packet_state.generation.wrapping_add(1);
        self.main_modal_packet_state.opened_observation = 0;
        self.main_modal_packet_state.closed_observation = observation;
    }

    pub(crate) fn reset_packet_observations(&mut self) {
        self.inventory_packet_states.clear();
        self.main_modal_packet_state = MainModalPacketState::default();
        self.local_animation_update = None;
        self.packet_observation = 0;
    }

    pub fn take_session_exit_reason(&mut self) -> Option<SessionExitReason> {
        self.session_exit_reason.take()
    }

    pub fn session_resumable(&self) -> bool {
        self.session_resumable
    }

    pub(crate) fn protocol_error(&self, class: &'static str, opcode: i32) -> SessionExitReason {
        SessionExitReason::ProtocolError {
            class,
            last_opcode: opcode,
            size: self.psize,
            session: self.gens.session,
            sequence: self.session_frames,
            previous: self.recent_frames,
        }
    }

    pub(crate) fn begin_session_frames(&mut self) {
        self.session_resumable = false;
        self.session_frames = 0;
        self.recent_frames = RecentFrames::default();
        self.zone_replay_marks.clear();
    }

    pub fn set_public_world(
        &mut self,
        host: &str,
        port: u16,
        node_id: i32,
        modulus: &str,
    ) -> Result<(), String> {
        let profile = self
            .session_profile
            .as_ref()
            .ok_or("world switching requires a bound public session")?;
        let next = profile.for_public_world(host, port, modulus)?;
        self.config.host = host.into();
        self.config.port = port;
        self.node_id = node_id;
        self.stream = None;
        self.session_profile = Some(Arc::new(next));
        Ok(())
    }

    pub fn session_profile(&self) -> Option<&Arc<ClientSessionProfile>> {
        self.session_profile.as_ref()
    }

    pub fn set_transport(&mut self, transport: crate::Transport) {
        self.transport = transport;
    }

    pub fn set_cheat_admission(&mut self, admission: CheatAdmission) {
        self.cheat_admission = admission;
    }

    pub fn cheat_admission(&self) -> CheatAdmission {
        self.cheat_admission
    }

    pub fn cheat_packets_sent(&self) -> u64 {
        self.cheat_packets_sent
    }

    pub fn send_cheat(&mut self, command: &str) -> CheatSend {
        match self.cheat_admission {
            CheatAdmission::Denied => return CheatSend::Refused(CheatRefusal::NotAuthorized),
            CheatAdmission::Remote(transport) => {
                return CheatSend::Refused(CheatRefusal::RemoteProfile { transport });
            }
            CheatAdmission::Granted => {}
        }
        if !self.ingame {
            return CheatSend::Refused(CheatRefusal::NotIngame);
        }
        if self.revision.is_377() {
            super::super::outbound_377::client_cheat_377(&mut self.out, command);
        } else {
            let opcode = self.client_opcode(ClientProt::CLIENT_CHEAT);
            self.out.p1_enc(opcode);
            self.out.p1((command.len() + 1) as i32);
            self.out.pjstr(command);
        }
        self.cheat_packets_sent = self.cheat_packets_sent.saturating_add(1);
        CheatSend::Sent
    }

    pub(crate) fn session_cache_dir(&self) -> String {
        self.resource_cache_dir().to_string()
    }

    pub(crate) fn resource_cache_dir(&self) -> &str {
        self.session_profile
            .as_ref()
            .map_or(&self.config.cache_dir, |profile| {
                profile
                    .cache_dir()
                    .to_str()
                    .expect("ClientSessionProfile validates UTF-8 cache_dir")
            })
    }

    pub(crate) fn session_unpack_dir(&self) -> String {
        self.session_profile
            .as_ref()
            .map(|profile| profile.unpack_dir().to_string_lossy().into_owned())
            .unwrap_or_else(|| crate::unpack_dir().display().to_string())
    }

    pub(crate) fn session_asset_endpoint(&self) -> (crate::Transport, String, u16) {
        match &self.session_profile {
            Some(profile) => (
                profile.transport(),
                profile.asset_host().to_string(),
                profile.asset_port(),
            ),
            None => (self.transport, self.config.host.clone(), self.http_port),
        }
    }

    pub(crate) fn session_game_endpoint(&self) -> (crate::Transport, String, u16) {
        match &self.session_profile {
            Some(profile) => (
                profile.transport(),
                profile.game_host().to_string(),
                profile.game_port(),
            ),
            None => (self.transport, self.config.host.clone(), self.config.port),
        }
    }
}
