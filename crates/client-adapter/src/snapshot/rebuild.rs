use super::*;

impl Snap<'_> {
    /// Refresh `family` from generation-gated packet data and local client state.
    /// Returns true when the family refreshes. `client` is borrowed immutably
    /// (the ground-item lists iterate through the `LinkList`'s shared iterator).
    pub fn rebuild_family(&mut self, client: &Client, family: Family) -> bool {
        self.refresh_event_watermarks(
            client.local_player_teleport_watermark,
            client.gens.invalidations,
        );
        if !self.family_observed(client, family) {
            return false;
        }
        match family {
            Family::Npc
            | Family::Player
            | Family::Scene
            | Family::Loc
            | Family::GroundItem
            | Family::Camera
            | Family::MapFlag => self.rebuild_scene_family(client, family),
            Family::World
            | Family::Inv
            | Family::Varp
            | Family::Stat
            | Family::Chat
            | Family::Iface
            | Family::Inventory => self.rebuild_data_family(client, family),
            Family::Equipment
            | Family::Bank
            | Family::BankSide
            | Family::Trade
            | Family::Shop
            | Family::Widgets
            | Family::SideTabs => self.rebuild_interface_family(client, family),
            Family::ChatOptions
            | Family::MakeProducts
            | Family::MainMake
            | Family::QuestStatuses
            | Family::Modals
            | Family::Controls
            | Family::Menu => self.rebuild_overlay_family(client, family),
        }
    }

    fn rebuild_scene_family(&mut self, client: &Client, family: Family) -> bool {
        match family {
            Family::Npc => self.rebuild_npcs(client),
            Family::Player => {
                let player_info_ticks = client.gens.player_info.wrapping_sub(self.gens.player_info);
                let changed = self.rebuild_player(client, player_info_ticks);
                self.gens.player_info = client.gens.player_info;
                changed
            }
            Family::Scene => self.rebuild_scene(client),
            Family::Loc => self.rebuild_loc(client),
            Family::GroundItem => self.rebuild_ground_items(client),
            Family::Camera => self.rebuild_camera(client),
            Family::MapFlag => self.rebuild_map_flag(client),
            _ => false,
        }
    }

    fn rebuild_data_family(&mut self, client: &Client, family: Family) -> bool {
        match family {
            Family::World => self.rebuild_world(client),
            Family::Inv => self.rebuild_inv(client),
            Family::Varp => self.rebuild_varps(client),
            Family::Stat => self.rebuild_stat(client),
            Family::Chat => self.rebuild_chat(client),
            Family::Iface => track(client.gens.iface, &mut self.gens.iface),
            Family::Inventory => self.rebuild_inventory(client),
            _ => false,
        }
    }

    fn rebuild_interface_family(&mut self, client: &Client, family: Family) -> bool {
        match family {
            Family::Equipment => self.rebuild_equipment(client),
            Family::Bank => self.rebuild_bank(client),
            Family::BankSide => self.rebuild_bank_side(client),
            Family::Trade => self.rebuild_trade(client),
            Family::Shop => self.rebuild_shop(client),
            Family::Widgets => self.rebuild_widgets(client),
            Family::SideTabs => self.rebuild_side_tabs(client),
            _ => false,
        }
    }

    fn rebuild_overlay_family(&mut self, client: &Client, family: Family) -> bool {
        match family {
            Family::ChatOptions => self.rebuild_chat_options(client),
            Family::MakeProducts => self.rebuild_make_products(client),
            Family::MainMake => self.rebuild_main_make(client),
            Family::QuestStatuses => self.rebuild_quest_statuses(client),
            Family::Modals => self.rebuild_modals(client),
            Family::Controls => self.rebuild_controls(client),
            Family::Menu => self.rebuild_menu(client),
            _ => false,
        }
    }

    /// A scene invalidation refreshes current views but cannot make retained
    /// packet data from an earlier connection current. Subtract the client's
    /// explicit invalidation count, rather than guessing from equal deltas.
    pub(super) fn family_observed(&self, client: &Client, family: Family) -> bool {
        let Some(start) = self.session_start else {
            return true;
        };
        if always_current(family) {
            return true;
        }
        if family == Family::Player {
            client.gens.player_info != start.player_info
        } else if matches!(
            family,
            Family::Inventory
                | Family::Equipment
                | Family::Bank
                | Family::BankSide
                | Family::Trade
                | Family::Shop
                | Family::Widgets
                | Family::SideTabs
                | Family::MainMake
        ) {
            let now = from_client_gens(client.gens);
            now.iface != start.iface || now.inv != start.inv
        } else {
            let (now, before) = gen_pair(from_client_gens(client.gens), start, family);
            now.wrapping_sub(before) != client.gens.invalidations.wrapping_sub(start.invalidations)
        }
    }

    /// Rebuild every family whose gen moved and count each newly observed
    /// `PLAYER_INFO` packet. Returns true iff any family gen moved.
    pub fn rebuild(&mut self, client: &Client) -> bool {
        let packet_delta = client.gens.player_info.wrapping_sub(self.gens.player_info);
        self.rebuild_from_drain(client, packet_delta)
    }

    /// Refresh the complete host view, retaining each family's generation
    /// gate and the cheap scalar reads that can change without a packet.
    /// Only a real PLAYER_INFO observation advances the host tick.
    /// Publish actor-packet generations so exact NPC references refuse clicks
    /// captured before a later `NPC_INFO`. The NPC-family rebuild publishes
    /// `npc_info` today; the drain-end copy is a redundant backstop.
    /// `session` and `invalidations` remain the [`Self::reset_session`]
    /// watermark; the host handles session changes before this rebuild.
    pub fn rebuild_from_drain(&mut self, client: &Client, packet_delta: u64) -> bool {
        self.rebuild_from_drain_at(client, packet_delta, std::time::Instant::now(), None)
    }

    /// Rebuild at the drain's receive-observation instant. Service delay is
    /// the previous completed host service, not packet latency.
    pub fn rebuild_from_drain_at(
        &mut self,
        client: &Client,
        packet_delta: u64,
        received_at: std::time::Instant,
        host_service_delay: Option<std::time::Duration>,
    ) -> bool {
        self.observe_drain_health(client, received_at, host_service_delay);
        self.refresh_event_watermarks(
            client.local_player_teleport_watermark,
            client.gens.invalidations,
        );
        client_adapter_cache::publish(&client.cache);
        let login_player_info = client
            .gens
            .player_info
            .wrapping_sub(client.session_start_gens().player_info);
        self.login_quest_colours.observe_session(
            client.gens.session,
            client.ingame && client.last_login_reconnect == Some(false),
            login_player_info,
        );
        let player_info_ticks = if packet_delta != 0 {
            client.gens.player_info.wrapping_sub(self.gens.player_info)
        } else {
            0
        };
        self.refresh_native_facts(client);
        let mut dirty = self.rebuild_drain_actors(client, player_info_ticks);
        dirty |= self.rebuild_drain_interfaces(client, login_player_info);
        self.publish_gens(client);
        dirty
    }

    fn observe_drain_health(
        &mut self,
        client: &Client,
        received_at: std::time::Instant,
        host_service_delay: Option<std::time::Duration>,
    ) {
        self.tick_health.observe(
            client.gens.session,
            client.gens.player_info,
            client.session_start_gens().player_info,
            received_at,
            host_service_delay,
        );
    }

    fn rebuild_drain_actors(&mut self, client: &Client, player_info_ticks: u64) -> bool {
        self.loc_bits_prelude = Some(loc_dirty_bits(client));
        let mut dirty = false;
        dirty |= self.rebuild_family(client, Family::Npc);
        dirty |= self.rebuild_player(client, player_info_ticks);
        dirty |= self.rebuild_family(client, Family::Inv);
        dirty |= self.rebuild_family(client, Family::Varp);
        dirty |= self.rebuild_family(client, Family::Stat);
        dirty |= self.rebuild_family(client, Family::Chat);
        dirty |= self.rebuild_family(client, Family::Scene);
        dirty |= self.rebuild_family(client, Family::Loc);
        self.publish_loc_observation(client);
        self.loc_bits_prelude = None;
        dirty |= self.rebuild_family(client, Family::GroundItem);
        dirty |= self.rebuild_family(client, Family::Iface);
        dirty |= self.rebuild_family(client, Family::Camera);
        dirty |= self.rebuild_family(client, Family::MapFlag);
        dirty |= self.rebuild_family(client, Family::World);
        dirty
    }

    fn rebuild_drain_interfaces(&mut self, client: &Client, login_player_info: u64) -> bool {
        let mut dirty = false;
        dirty |= self.rebuild_family(client, Family::Inventory);
        dirty |= self.rebuild_family(client, Family::Equipment);
        dirty |= self.rebuild_family(client, Family::Bank);
        dirty |= self.rebuild_family(client, Family::BankSide);
        dirty |= self.rebuild_family(client, Family::Trade);
        dirty |= self.rebuild_family(client, Family::Shop);
        dirty |= self.rebuild_family(client, Family::Widgets);
        dirty |= self.rebuild_family(client, Family::SideTabs);
        dirty |= self.rebuild_family(client, Family::ChatOptions);
        dirty |= self.rebuild_family(client, Family::MakeProducts);
        dirty |= self.rebuild_family(client, Family::MainMake);
        let quests_changed = self.rebuild_family(client, Family::QuestStatuses);
        dirty |= quests_changed;
        if quests_changed || self.login_quest_colours.needs_initial_observation() {
            self.observe_login_quest_colours(login_player_info != 0);
        }
        dirty |= self.rebuild_family(client, Family::Modals);
        dirty |= self.rebuild_family(client, Family::Controls);
        dirty |= self.rebuild_family(client, Family::Menu);
        dirty
    }

    fn publish_gens(&mut self, client: &Client) {
        self.gens.player_info = client.gens.player_info;
        self.gens.npc_info = client.gens.npc_info;
        self.gens.session = client.gens.session;
        self.gens.invalidations = client.gens.invalidations;
        self.native_menu_scope_published = true;
    }

    fn publish_loc_observation(&mut self, client: &Client) {
        self.loc_observation.replay_complete = if client.ingame && client.scene_state == 2 {
            client.zone_replay_complete_zones()
        } else {
            [0; REPLAY_ZONE_WORDS]
        };
        let slots = &mut self.loc_observation.unsettled_slots;
        slots.clear();
        if !client.ingame {
            return;
        }
        client.loc_changes.for_each(|change| {
            if change.start_time == -1 && change.end_time == -1 {
                return;
            }
            let layer = match change.layer {
                client::dash3d::LocLayer::WALL => LocLayer::Wall,
                client::dash3d::LocLayer::WALL_DECOR => LocLayer::WallDecoration,
                client::dash3d::LocLayer::GROUND => LocLayer::Ground,
                client::dash3d::LocLayer::GROUND_DECOR => LocLayer::GroundDecoration,
                _ => return,
            };
            slots.push((
                WorldTile {
                    x: client.map_build_base_x + change.x,
                    z: client.map_build_base_z + change.z,
                    level: change.level,
                },
                layer,
            ));
        });
    }
}

fn always_current(family: Family) -> bool {
    matches!(
        family,
        Family::World | Family::Scene | Family::Loc | Family::GroundItem
    )
}

fn gen_pair(now: ClientGens, before: ClientGens, family: Family) -> (u64, u64) {
    match family {
        Family::Npc => (now.npc, before.npc),
        Family::Inv
        | Family::Inventory
        | Family::Equipment
        | Family::Bank
        | Family::BankSide
        | Family::Trade
        | Family::Shop
        | Family::MainMake => (now.inv, before.inv),
        Family::Varp => (now.varp, before.varp),
        Family::Stat => (now.stat, before.stat),
        Family::Chat => (now.chat, before.chat),
        Family::Iface
        | Family::Widgets
        | Family::SideTabs
        | Family::ChatOptions
        | Family::MakeProducts
        | Family::QuestStatuses
        | Family::Modals
        | Family::Controls
        | Family::Menu => (now.iface, before.iface),
        Family::Camera => (now.camera, before.camera),
        _ => (now.map_flag, before.map_flag),
    }
}
