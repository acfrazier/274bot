// Focused Client implementation slice.
use super::*;

mod fields;

impl Client {
    pub fn new(config: ClientConfig) -> Self {
        Self::new_with_revision(config, ClientRevision::R274)
    }

    pub fn new_with_revision(config: ClientConfig, revision: ClientRevision) -> Self {
        Self::new_with_revision_and_http_port(config, revision, 80)
    }

    pub fn new_with_revision_and_http_port(
        config: ClientConfig,
        revision: ClientRevision,
        http_port: u16,
    ) -> Self {
        *Self::new_with_revision_and_http_port_boxed(config, revision, http_port)
    }

    pub fn new_with_revision_and_http_port_boxed(
        config: ClientConfig,
        revision: ClientRevision,
        http_port: u16,
    ) -> Box<Self> {
        // TS `getJagChecksums` downloads `/crc` from the web origin.
        // Local pack/client is missing `wordenc`, so file CRCs fail the
        // engine's CrcBuffer32 check (login code 6). Prefer /crc; fall back
        // to files for tests without a web server.
        let jag_checksum = Self::get_jag_checksums(&config.host, http_port)
            .unwrap_or_else(|_| Self::read_jag_checksums(&config.cache_dir));
        let (cache, ifaces, ifaces_mut, error_loading) =
            match Self::load_cache_revision(&config.cache_dir, config.lowmem, revision) {
                Ok((cache, ifaces, ifaces_mut)) => (cache, ifaces, ifaces_mut.into(), false),
                Err(()) => (Cache::default(), Vec::new(), IfaceMutTable::default(), true),
            };
        let on_demand = Self::load_on_demand(&config, None, revision).unwrap_or(None);
        let mut client = Self::construct_boxed(
            config,
            Arc::new(cache),
            Arc::new(ifaces),
            ifaces_mut,
            ClientConstruction {
                error_loading,
                jag_checksum,
                revision,
                session_profile: None,
                on_demand,
            },
        );
        client.http_port = http_port;
        client
    }

    pub fn from_shared(
        config: ClientConfig,
        cache: Arc<Cache>,
        ifaces: Arc<Vec<Option<Box<IfType>>>>,
        ifaces_mut: impl Into<Arc<Vec<Option<Arc<IfTypeMut>>>>>,
    ) -> Self {
        Self::from_shared_with_revision(config, cache, ifaces, ifaces_mut, ClientRevision::R274)
    }

    pub fn from_shared_with_revision(
        config: ClientConfig,
        cache: Arc<Cache>,
        ifaces: Arc<Vec<Option<Box<IfType>>>>,
        ifaces_mut: impl Into<Arc<Vec<Option<Arc<IfTypeMut>>>>>,
        revision: ClientRevision,
    ) -> Self {
        *Self::from_shared_with_revision_boxed(config, cache, ifaces, ifaces_mut, revision)
    }

    pub fn from_shared_with_revision_boxed(
        config: ClientConfig,
        cache: Arc<Cache>,
        ifaces: Arc<Vec<Option<Box<IfType>>>>,
        ifaces_mut: impl Into<Arc<Vec<Option<Arc<IfTypeMut>>>>>,
        revision: ClientRevision,
    ) -> Box<Self> {
        let jag_checksum = Self::read_jag_checksums(&config.cache_dir);
        let on_demand = Self::load_on_demand(&config, None, revision).unwrap_or(None);
        let mut client = Self::construct_boxed(
            config,
            cache,
            ifaces,
            IfaceMutTable::from(ifaces_mut.into()),
            ClientConstruction {
                error_loading: false,
                jag_checksum,
                revision,
                session_profile: None,
                on_demand,
            },
        );
        client.cache_from_shared = true;
        client
    }

    pub fn from_shared_with_profile(
        config: ClientConfig,
        cache: Arc<Cache>,
        ifaces: Arc<Vec<Option<Box<IfType>>>>,
        ifaces_mut: impl Into<Arc<Vec<Option<Arc<IfTypeMut>>>>>,
        profile: Arc<ClientSessionProfile>,
    ) -> Result<Self, String> {
        Self::from_shared_with_profile_boxed(config, cache, ifaces, ifaces_mut, profile)
            .map(|client| *client)
    }

    pub fn from_shared_with_profile_boxed(
        config: ClientConfig,
        cache: Arc<Cache>,
        ifaces: Arc<Vec<Option<Box<IfType>>>>,
        ifaces_mut: impl Into<Arc<Vec<Option<Arc<IfTypeMut>>>>>,
        profile: Arc<ClientSessionProfile>,
    ) -> Result<Box<Self>, String> {
        let profile_cache = profile
            .cache_dir()
            .to_str()
            .expect("ClientSessionProfile validates UTF-8 cache_dir");
        debug_assert_eq!(config.host, profile.game_host());
        debug_assert_eq!(config.port, profile.game_port());
        debug_assert_eq!(config.cache_dir, profile_cache);

        let jag_checksum = profile
            .expected_crc()
            .unwrap_or_else(|| Self::read_jag_checksums(profile_cache));
        let revision = profile.revision();
        let on_demand = Self::load_on_demand(&config, Some(&profile), revision)?;
        let http_port = profile.asset_port();
        let mut client = Self::construct_boxed(
            config,
            cache,
            ifaces,
            IfaceMutTable::from(ifaces_mut.into()),
            ClientConstruction {
                error_loading: false,
                jag_checksum,
                revision,
                session_profile: Some(profile),
                on_demand,
            },
        );
        client.cache_from_shared = true;
        client.http_port = http_port;
        Ok(client)
    }

    #[inline(never)]
    pub(crate) fn construct_boxed(
        config: ClientConfig,
        cache: Arc<Cache>,
        ifaces: Arc<Vec<Option<Box<IfType>>>>,
        ifaces_mut: IfaceMutTable,
        construction: ClientConstruction,
    ) -> Box<Self> {
        let transport = Self::construction_transport(&construction);
        let resource_cache_dir = Self::construction_resource_cache_dir(&config, &construction);
        let midi = midi_backend(resource_cache_dir);
        let jagfx = Self::unpack_jagfx(resource_cache_dir, config.lowmem, construction.revision);
        let region = SharedRegionBase::empty();
        let entity = fields::entity();
        let stats = fields::stats();
        let playback = fields::playback();
        let menu = fields::menu();
        let map = fields::map();
        let text = fields::text();
        let defaults = fields::defaults();
        let mut client = Box::new(Client {
            shell: Self::construction_shell(construction.revision),
            present: None,
            config,
            revision: construction.revision,
            inventory_packet_states: defaults.inventory_packet_states,
            main_modal_packet_state: defaults.main_modal_packet_state,
            local_animation_update: None,
            packet_observation: 0,
            #[cfg(feature = "scenario-observe")]
            decoded_domain_observer: None,
            #[cfg(feature = "scenario-observe")]
            decoded_domain_source_serial: 0,
            #[cfg(feature = "scenario-observe")]
            decoded_domain_application_serial: 0,
            #[cfg(feature = "scenario-observe")]
            decoded_domain_current_application_serial: 0,
            #[cfg(feature = "scenario-observe")]
            decoded_domain_counter_overflowed: false,
            session_profile: construction.session_profile,
            transport,
            cheat_admission: CheatAdmission::Denied,
            cheat_packets_sent: 0,
            cache,
            ifaces,
            ifaces_mut,
            cache_from_shared: false,

            ingame: false,
            draw: false,
            nav_debug_paint: None,
            nav_debug_charge: None,
            nav_debug_limit: None,
            nav_debug_paint_generation: 0,
            nav_debug_drawable: false,
            journal_paint_hidden: false,
            scene_state: 0,
            in_multizone: 0,
            build_minusedlevel: 0,
            local_player: None,
            players: entity.players,
            npc: entity.npc,

            player_count: 0,
            player_ids: entity.player_ids,
            npc_count: 0,
            npc_ids: entity.npc_ids,
            entity_removal_count: 0,
            entity_removal_ids: entity.entity_removal_ids,
            entity_update_count: 0,
            entity_update_ids: entity.entity_update_ids,
            player_appearance_buffer: entity.player_appearance_buffer,

            groundh: region.groundh.clone(),
            mapl: region.mapl.clone(),
            world: Some(Box::new(World::new(
                (*region.groundh).clone(),
                BuildArea::SIZE,
                BuildArea::LEVELS,
                BuildArea::SIZE,
            ))),
            collision: region.base_collision.clone(),
            region,
            loc_overlay: defaults.loc_overlay,
            loc_generation: 0,
            region_build_generation: 0,
            render_world_wanted: true,
            map_build_data_dropped: false,
            derived: defaults.derived,
            minusedlevel: 0,
            zone_update_x: 0,
            zone_update_z: 0,
            ground_obj: defaults.ground_obj,
            loc_changes: defaults.loc_changes,
            projectiles: defaults.projectiles,
            spotanims: defaults.spotanims,
            self_slot: -1,
            members_account: 0,
            world_update_num: 0,
            hosted_animation_cycles: false,

            stat_base_level: stats.stat_base_level,
            stat_effective_level: stats.stat_effective_level,
            stat_xp: stats.stat_xp,
            var: stats.var,
            var_serv: stats.var_serv,
            runenergy: 0,
            runweight: 0,

            midi_active: true,
            midi_song: -1,
            next_midi_song: -1,
            next_music_delay: 0,
            midi_fading: true,
            midi_volume: 0,
            midi,
            midi_pending: None,
            midi_deferred: false,
            midi_playing: false,
            fade: playback.fade,
            waves: playback.waves,
            last_wave_id: -1,
            last_wave_loops: -1,
            last_wave_start: None,
            last_wave_len: 0,

            wave_enabled: true,
            wave_volume: 0,
            chat_effects: 0,
            wave_count: 0,
            wave_ids: playback.wave_ids,
            wave_loops: playback.wave_loops,
            wave_delay: playback.wave_delay,
            jagfx,

            menu_num_entries: 0,
            menu_option: menu.menu_option,
            menu_action: menu.menu_action,
            menu_param_a: menu.menu_param_a,
            menu_param_b: menu.menu_param_b,
            menu_param_c: menu.menu_param_c,
            is_menu_open: false,
            menu_area: 0,
            menu_x: 0,
            menu_y: 0,
            menu_width: 0,
            menu_height: 0,
            obj_selected_name: text.obj_selected_name,
            target_op: text.target_op,
            target_mask: 0,
            cross_x: 0,
            cross_y: 0,
            cross_mode: 0,
            cross_cycle: 0,
            oplogic1: 0,
            oplogic2: 0,
            oplogic3: 0,
            oplogic4: 0,
            oplogic5: 0,
            oplogic6: 0,
            oplogic7: 0,
            oplogic8: 0,
            oplogic9: 0,
            cyclelogic2: 0,
            revision_state: RevisionState::new(construction.revision),
            cyclelogic6: 0,
            report_abuse_input: text.report_abuse_input,
            report_abuse_mute_option: false,
            report_abuse_com_id: -1,

            try_move_path: defaults.try_move_path,
            try_move_nearest: 0,
            minimap_flag_x: 0,
            minimap_flag_z: 0,
            map_build_base_x: 0,
            map_build_base_z: 0,
            map_build_centre_zone_x: 0,
            map_build_centre_zone_z: 0,
            map_build_prev_base_x: 0,
            map_build_prev_base_z: 0,
            within_tutorial_island: false,
            awaiting_player_info: false,
            scene_load_start_time: Instant::now(),
            map_build_index: map.map_build_index,
            map_build_ground_file: map.map_build_ground_file,
            map_build_location_file: map.map_build_location_file,
            map_build_ground_data: map.map_build_ground_data,
            map_build_location_data: map.map_build_location_data,

            use_mode: 0,
            target_mode: 0,
            one_mouse_button: 0,
            player_op: defaults.player_op,
            player_op_priority: defaults.player_op_priority,
            redraw_side: false,
            active_icon: 3,
            side_icon: [-1; 14],
            side_modal_id: -1,
            chat_modal_id: -1,
            main_modal_id: -1,
            fullscreen_interface_id_0: -1,
            fullscreen_interface_id_1: -1,
            main_overlay_id: -1,
            tut_com_id: -1,
            tut_com_message: None,
            tut_flash_icon: -1,
            dialog_input_open: false,
            dialog_input: text.dialog_input,
            resumed_pause_button: false,
            over_main_com_id: 0,
            over_side_com_id: 0,
            over_chat_com_id: 0,
            last_over_com_id: 0,
            hovered_slot: 0,
            hovered_slot_com_id: 0,
            target_com_id: 0,
            obj_com_id: 0,
            obj_selected_slot: 0,
            obj_selected_com_id: 0,
            selected_area: 0,
            selected_com_id: 0,
            selected_item: 0,
            selected_cycle: 0,
            obj_drag_area: 0,
            obj_drag_com_id: 0,
            obj_drag_slot: 0,
            obj_grab_x: 0,
            obj_grab_y: 0,
            obj_grab_threshold: false,
            obj_drag_cycles: 0,
            bank_arrange_mode: 0,

            out: Packet::alloc_outbound(1),
            r#in: Packet::alloc_inbound(1),

            ptype: 0,
            ptype0: 0,
            ptype1: 0,
            ptype2: 0,
            psize: 0,

            pending_local_idle_request: false,
            session_exit_reason: None,
            session_resumable: false,
            session_frames: 0,
            recent_frames: defaults.recent_frames,

            stream: None,
            on_demand: construction.on_demand,
            staffmodlevel: 0,
            mouse_tracked: false,
            random_in: None,
            jag_checksum: construction.jag_checksum,

            login_user: text.login_user,
            login_pass: text.login_pass,
            login_mes1: text.login_mes1,
            login_mes2: text.login_mes2,
            loop_cycle: 0,
            last_progress_percent: 0,
            last_progress_message: text.last_progress_message,
            http_port: 80,
            already_started: false,
            fetch_retry_wait: defaults.fetch_retry_wait,
            pick_count: 0,
            pick_typecodes: defaults.pick_typecodes,
            pending_brightness: None,
            tex_average: [0; 50],
            chat_interface: defaults.chat_interface,
            scroll_grabbed: false,
            scroll_input_padding: 0,
            scroll_cycle: 0,
            loginscreen: 0,
            login_select: 0,
            redraw_frame: true,
            cam_x: 0,
            cam_y: 0,
            cam_z: 0,
            cam_pitch: 0,
            cam_yaw: 0,
            cinema_cam: false,
            cam_look_at_lx: 0,
            cam_look_at_lz: 0,
            cam_look_at_hei: 0,
            cam_look_at_rate: 0,
            cam_look_at_rate2: 0,
            cam_move_to_lx: 0,
            cam_move_to_lz: 0,
            cam_move_to_hei: 0,
            cam_move_to_rate: 0,
            cam_move_to_rate2: 0,
            cam_shake: [false; 5],
            cam_shake_axis: [0; 5],
            cam_shake_ran: [0; 5],
            cam_shake_amp: [0; 5],
            cam_shake_cycle: [0; 5],
            orbit_camera_pitch: 128,
            orbit_camera_yaw: 0,
            orbit_camera_yaw_velocity: 0,
            orbit_camera_pitch_velocity: 0,
            orbit_camera_x: 0,
            orbit_camera_z: 0,
            macro_camera_x: 0,
            macro_camera_z: 0,
            camera_pitch_clamp: 0,
            macro_camera_angle: 0,
            minimap_state: 0,
            minimap_level: -1,
            macro_minimap_angle: 0,
            macro_minimap_zoom: 0,
            redraw_icons: false,
            redraw_chat: false,
            redraw_chat_mode: false,
            hint_type: 0,
            hint_npc: 0,
            hint_player: 0,
            hint_tile_x: 0,
            hint_tile_z: 0,
            hint_height: 0,
            hint_offset_x: 0,
            hint_offset_z: 0,
            chat_public_mode: 0,
            chat_private_mode: 0,
            chat_trade_mode: 0,
            chat_type: [0; 100],
            chat_username: text.chat_username,
            chat_text: text.chat_text,
            chat_input: text.chat_input,
            chat_scroll_pos: 0,
            chat_scroll_height: 78,
            chat_seq: 0,
            ignore_count: 0,
            ignore_userhash: [0; 100],
            chat_disabled: 0,
            friend_count: 0,
            friend_userhash: [0; 200],
            friend_username: text.friend_username,
            friend_node_id: [0; 200],
            friend_server_status: 0,
            last_login_ip: 0,
            days_since_login: 0,
            days_since_recovery_change: 0,
            last_login_message_count: 0,
            members_warning: 0,
            welcome_interface_id: -1,
            last_login_dns_display: None,
            private_message_ids: [0; 100],
            private_message_count: 0,
            node_id: 10,
            social_input_open: false,
            social_input: text.social_input,
            social_input_type: 0,
            social_input_header: text.social_input_header,
            social_userhash: 0,
            split_private_chat: 0,
            idk_design_gender: true,
            idk_design_redraw: false,
            idk_design_part: [-1; 7],
            idk_design_colour: [0; 5],
            idk_design_button1: None,
            idk_design_button2: None,
            last_login_reconnect: None,
            hosted_title_state: 0,
            baton: false,
            login_deadline: None,
            login_cancel: None,
            logout_timer: 0,
            reboot_timer: 0,
            last_response: None,
            last_outbound: Instant::now(),
            error_loading: construction.error_loading,
            gens: defaults.gens,
            local_player_teleport_watermark: 0,
            session_start_gens: defaults.session_start_gens,
            login_uid: login_uid(),
        });
        if client.error_loading {
            client.shell.set_framerate(1);
        }
        client.sync_construction_world();
        client
    }

    fn construction_transport(construction: &ClientConstruction) -> crate::Transport {
        construction
            .session_profile
            .as_ref()
            .map_or(crate::Transport::Tcp, |profile| profile.transport())
    }

    fn construction_resource_cache_dir<'a>(
        config: &'a ClientConfig,
        construction: &'a ClientConstruction,
    ) -> &'a str {
        construction
            .session_profile
            .as_ref()
            .map_or(config.cache_dir.as_str(), |profile| {
                profile
                    .cache_dir()
                    .to_str()
                    .expect("ClientSessionProfile validates UTF-8 cache_dir")
            })
    }

    fn construction_shell(revision: ClientRevision) -> GameShell {
        let mut shell = GameShell::new();
        let r289 = revision.spec().tracks_r289_zone_replay;
        shell.ground_trace = super::super::ground_trace_289::GroundTrace::from_env(r289);
        if r289 {
            // Applet_Sub1:53-56 fields start at Java int zero.
            shell.mouse_x = 0;
            shell.mouse_y = 0;
        }
        shell
    }

    fn sync_construction_world(&mut self) {
        // World::new defaults overlay_mesh on for direct set_ground tests.
        // A host Client starts unheaded (`draw` false); keep the mesh gate
        // in lockstep so a first map_build before observe cannot write
        // headed overlay verts.
        if let Some(world) = self.world.as_deref_mut() {
            world.overlay_mesh = self.draw;
        }
    }
}
