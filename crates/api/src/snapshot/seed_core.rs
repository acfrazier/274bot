use super::*;

impl GameSnapshot {
    pub fn new() -> Self {
        Self::default()
    }

    /// Request or release the expensive loc list used by the client-adapter
    /// projection reader. The next loc-family rebuild reflects this setting.
    pub fn set_loc_projection_wanted(&mut self, wanted: bool) {
        self.projection_locs_wanted = wanted;
    }

    /// Whether the projection scene and loc list are requested.
    pub fn loc_projection_wanted(&self) -> bool {
        self.projection_locs_wanted
    }

    /// Offline fixture seed: an in-game frame. Production rebuilds never
    /// call this; readiness getters then observe empty families instead of
    /// treating a disconnected default as an empty world.
    pub fn seed_ingame(&mut self, scene_state: i32) {
        self.ingame = true;
        self.scene_state = scene_state;
    }

    /// Offline fixture seed: the slot is attached to a server connection.
    /// Production rebuilds read this from the client's socket.
    pub fn seed_attached(&mut self, attached: bool) {
        self.attached = attached;
    }

    /// Offline fixture seed for the session-relative snapshot tick.
    /// This does not set the raw `PLAYER_INFO` generation used by ordered input.
    pub fn seed_tick(&mut self, tick: u32) {
        self.tick = tick;
    }

    /// Offline fixture seed for the raw Client `PLAYER_INFO` generation.
    ///
    /// This is the ordered-dispatch clock, not the session-relative
    /// [`Self::tick`] or the host's native completion-evidence tick.
    pub fn seed_player_info_generation(&mut self, generation: u64) {
        self.gens.player_info = generation;
    }

    /// Offline fixture seed for a completed world build and its map origin.
    pub fn seed_world(&mut self, world: WorldStateView) {
        self.base = Some((world.map_base_x, world.map_base_z));
        self.world = world;
    }

    /// Offline fixture seed for an observed collision scene.
    pub fn seed_scene(&mut self, scene: SceneView) {
        self.scene = scene;
    }

    /// Offline fixture observation of the decoded player's absolute world tile.
    pub fn seed_tile(&mut self, tile: WorldTile) {
        self.tile = Some((tile.x, tile.z, tile.level));
    }

    /// Offline fixture seed for replay completion and queued loc changes.
    #[cfg(feature = "test-support")]
    pub fn seed_loc_observation(
        &mut self,
        replay_complete: &[WorldTile],
        unsettled: &[(WorldTile, LocLayer)],
    ) {
        self.loc_observation.replay_complete = [0; REPLAY_ZONE_WORDS];
        for &tile in replay_complete {
            if let Some((word, mask)) = scene_zone_bit(&self.scene, tile) {
                self.loc_observation.replay_complete[word] |= mask;
            }
        }
        let slots = &mut self.loc_observation.unsettled_slots;
        slots.clear();
        slots.extend_from_slice(unsettled);
    }

    pub fn seed_quest_statuses(&mut self, rows: Vec<QuestStatusView>, available: bool) {
        self.quest_statuses = rows;
        self.quest_statuses_available = available;
        self.quest_statuses_root = if available { 1 } else { -1 };
        self.observe_login_quest_colours(self.tick > 0);
    }

    /// Arm proof from the first complete quest-list frame of a cold login.
    /// A reconnect must not call this: its server queues can survive.
    pub fn begin_fresh_login_quest_colours(&mut self) {
        self.login_quest_colours.begin_fresh_login();
        self.observe_login_quest_colours(self.tick > 0);
    }

    /// Whether this row was green at that login and has stayed green.
    pub fn quest_green_since_fresh_login(&self, index: usize) -> bool {
        self.ingame && self.quest_statuses_available && self.login_quest_colours.eligible(index)
    }

    #[doc(hidden)]
    pub fn observe_login_quest_colours(&mut self, first_player_info_seen: bool) {
        self.login_quest_colours.observe(
            self.quest_statuses_root,
            &self.quest_statuses,
            self.ingame && first_player_info_seen && self.quest_statuses_available,
        );
    }

    pub fn seed_varps(&mut self, rows: Vec<VarpView>) {
        self.varps = rows;
    }

    /// Drop every session-derived view while retaining the client-owned
    /// generation watermark. The client intentionally keeps some decoded
    /// actor/interface tables across `logout()`; the host must not publish
    /// those as current, and must not reinterpret the logout invalidation as
    /// fresh data. A later packet moves its family beyond this watermark and
    /// republishes only that family.
    pub fn reset_session(&mut self, gens: ClientGens) {
        let inv_iface_gate = InvIfaceGate {
            iface: gens.iface,
            inv: gens.inv,
        };
        let mut tick_health = std::mem::take(&mut self.tick_health);
        tick_health.observe(
            gens.session,
            gens.player_info,
            gens.player_info,
            std::time::Instant::now(),
            None,
        );
        *self = Self {
            gens,
            tick_health,
            widgets_wanted: self.widgets_wanted,
            loc_gen: gens.scene,
            loc_varp_gen: gens.varp,
            npc_varp_gen: gens.varp,
            ground_item_gen: gens.scene,
            inventory_gate: inv_iface_gate,
            equipment_gate: inv_iface_gate,
            bank_gate: inv_iface_gate,
            bank_side_gate: inv_iface_gate,
            trade_gate: inv_iface_gate,
            shop_gate: inv_iface_gate,
            widgets_gate: inv_iface_gate,
            side_tabs_gate: inv_iface_gate,
            chat_options_gate: gens.iface,
            make_products_gate: gens.iface,
            main_make_gate: inv_iface_gate,
            quest_statuses_gate: gens.iface,
            modals_gate: gens.iface,
            controls_gate: gens.iface,
            menu_gate: gens.iface,
            inv_session_current: false,
            session_start: Some(gens),
            ..Self::default()
        };
    }

    #[doc(hidden)]
    pub fn refresh_event_watermarks(&mut self, teleport_watermark: u64, invalidations: u64) {
        self.local_player_teleport_watermark = teleport_watermark;
        self.gens.invalidations = invalidations;
    }

    /// The published generation counters. Family counters describe their
    /// rebuilt views. Actor-packet counters follow the latest drain; `session`
    /// and `invalidations` retain the session-reset watermark. The current
    /// invalidation watermark is exposed separately by the native snapshot view.
    pub fn gens(&self) -> ClientGens {
        let (session, invalidations) = self
            .session_start
            .as_ref()
            .map_or((0, 0), |start| (start.session, start.invalidations));
        ClientGens {
            session,
            invalidations,
            ..self.gens
        }
    }

    #[doc(hidden)]
    pub fn native_menu_scope(&self) -> Option<(u64, u64)> {
        self.native_menu_scope_published
            .then_some((self.gens.session, self.gens.invalidations))
    }

    /// Scene-family generation this snapshot last rebuilt the collision grid at.
    pub fn scene_generation(&self) -> u64 {
        self.gens.scene
    }

    /// Loc/static-scenery generation that last recopied collision flags.
    pub fn loc_static_generation(&self) -> u64 {
        self.loc_static_gen
    }

    /// Loc model stamp mixed into collision identity, stored separately from
    /// [`Self::loc_static_generation`] so the two cannot XOR-alias.
    pub fn loc_model_stamp(&self) -> u64 {
        self.loc_model_stamp
    }
}
