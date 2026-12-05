use super::*;

impl GameSnapshot {
    /// Offline fixture seed for an observed remote-player family.
    pub fn seed_players(&mut self, rows: Vec<PlayerView>) {
        self.players = rows;
        self.players_available = true;
    }

    /// Offline fixture seed for posted side-tab rows and selection.
    pub fn seed_side_tabs(&mut self, rows: Vec<SideTabView>, active: i32) {
        self.side_tabs = rows;
        self.active_side_tab = active;
        self.side_tabs_available = true;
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

    pub(super) fn refresh_event_watermarks(&mut self, client: &Client) {
        self.local_player_teleport_watermark = client.local_player_teleport_watermark;
        self.gens.invalidations = client.gens.invalidations;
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

    pub(crate) fn native_menu_scope(&self) -> Option<(u64, u64)> {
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
