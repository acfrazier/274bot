use super::super::*;

pub(super) struct EntityParts {
    pub(super) players: Vec<Option<Box<ClientPlayer>>>,
    pub(super) npc: Vec<Option<Box<ClientNpc>>>,
    pub(super) player_ids: Vec<i32>,
    pub(super) npc_ids: Vec<i32>,
    pub(super) entity_removal_ids: Vec<i32>,
    pub(super) entity_update_ids: Vec<i32>,
    pub(super) player_appearance_buffer: Vec<Option<Box<Packet>>>,
}

fn entity_parts() -> EntityParts {
    EntityParts {
        players: vec![None; MAX_PLAYER_COUNT],
        npc: vec![None; MAX_NPC_COUNT],
        player_ids: vec![0; MAX_PLAYER_COUNT],
        npc_ids: vec![0; MAX_NPC_COUNT],
        entity_removal_ids: vec![0; 1000],
        entity_update_ids: vec![0; MAX_PLAYER_COUNT],
        player_appearance_buffer: (0..MAX_PLAYER_COUNT).map(|_| None).collect(),
    }
}

pub(super) struct StatParts {
    pub(super) stat_base_level: Vec<i32>,
    pub(super) stat_effective_level: Vec<i32>,
    pub(super) stat_xp: Vec<i32>,
    pub(super) var: Vec<i32>,
    pub(super) var_serv: Vec<i32>,
}

fn stat_parts() -> StatParts {
    StatParts {
        stat_base_level: vec![0; Skill::count],
        stat_effective_level: vec![0; Skill::count],
        stat_xp: vec![0; Skill::count],
        var: Vec::new(),
        var_serv: Vec::new(),
    }
}

pub(super) struct PlaybackParts {
    pub(super) fade: Arc<Mutex<Fade>>,
    pub(super) waves: Arc<Mutex<WavePlayback>>,
    pub(super) wave_ids: Vec<i32>,
    pub(super) wave_loops: Vec<i32>,
    pub(super) wave_delay: Vec<i32>,
}

fn playback_parts() -> PlaybackParts {
    PlaybackParts {
        fade: Arc::new(Mutex::new(Fade::new())),
        waves: Arc::new(Mutex::new(WavePlayback::new())),
        wave_ids: vec![0; 50],
        wave_loops: vec![0; 50],
        wave_delay: vec![0; 50],
    }
}

pub(super) struct MenuParts {
    pub(super) menu_option: Vec<String>,
    pub(super) menu_action: Vec<i32>,
    pub(super) menu_param_a: Vec<i32>,
    pub(super) menu_param_b: Vec<i32>,
    pub(super) menu_param_c: Vec<i32>,
}

fn menu_parts() -> MenuParts {
    MenuParts {
        menu_option: vec![String::new(); MENU_CAPACITY],
        menu_action: vec![0; MENU_CAPACITY],
        menu_param_a: vec![0; MENU_CAPACITY],
        menu_param_b: vec![0; MENU_CAPACITY],
        menu_param_c: vec![0; MENU_CAPACITY],
    }
}

pub(super) struct MapParts {
    pub(super) map_build_index: Vec<i32>,
    pub(super) map_build_ground_file: Vec<i32>,
    pub(super) map_build_location_file: Vec<i32>,
    pub(super) map_build_ground_data: Vec<Option<Vec<u8>>>,
    pub(super) map_build_location_data: Vec<Option<Vec<u8>>>,
}

fn map_parts() -> MapParts {
    MapParts {
        map_build_index: Vec::new(),
        map_build_ground_file: Vec::new(),
        map_build_location_file: Vec::new(),
        map_build_ground_data: Vec::new(),
        map_build_location_data: Vec::new(),
    }
}

pub(super) struct TextParts {
    pub(super) obj_selected_name: String,
    pub(super) target_op: String,
    pub(super) report_abuse_input: String,
    pub(super) dialog_input: String,
    pub(super) login_user: String,
    pub(super) login_pass: String,
    pub(super) login_mes1: String,
    pub(super) login_mes2: String,
    pub(super) last_progress_message: String,
    pub(super) chat_username: [String; 100],
    pub(super) chat_text: [String; 100],
    pub(super) chat_input: String,
    pub(super) friend_username: [String; 200],
    pub(super) social_input: String,
    pub(super) social_input_header: String,
}

fn text_parts() -> TextParts {
    TextParts {
        obj_selected_name: String::new(),
        target_op: String::new(),
        report_abuse_input: String::new(),
        dialog_input: String::new(),
        login_user: String::new(),
        login_pass: String::new(),
        login_mes1: String::new(),
        login_mes2: String::new(),
        last_progress_message: String::new(),
        chat_username: [const { String::new() }; 100],
        chat_text: [const { String::new() }; 100],
        chat_input: String::new(),
        friend_username: [const { String::new() }; 200],
        social_input: String::new(),
        social_input_header: String::new(),
    }
}

pub(super) fn entity() -> EntityParts {
    entity_parts()
}

pub(super) fn stats() -> StatParts {
    stat_parts()
}

pub(super) fn playback() -> PlaybackParts {
    playback_parts()
}

pub(super) fn menu() -> MenuParts {
    menu_parts()
}

pub(super) fn map() -> MapParts {
    map_parts()
}

pub(super) struct DefaultParts {
    pub(super) inventory_packet_states: HashMap<i32, InventoryPacketState>,
    pub(super) main_modal_packet_state: MainModalPacketState,
    pub(super) loc_overlay: LocOverlay,
    pub(super) derived: DerivedSlot,
    pub(super) ground_obj: GroundObjects,
    pub(super) loc_changes: LinkList<LocChange>,
    pub(super) zone_replay_marks: ZoneReplayMarks,
    pub(super) projectiles: LinkList<ClientProj>,
    pub(super) spotanims: LinkList<MapSpotAnim>,
    pub(super) recent_frames: RecentFrames,
    pub(super) try_move_path: Vec<(i32, i32)>,
    pub(super) player_op: [Option<String>; 5],
    pub(super) player_op_priority: [bool; 5],
    pub(super) pick_typecodes: Vec<i32>,
    pub(super) fetch_retry_wait: Duration,
    pub(super) chat_interface: IfTypeMut,
    pub(super) gens: ClientGens,
    pub(super) session_start_gens: ClientGens,
}

pub(super) fn defaults() -> DefaultParts {
    DefaultParts {
        inventory_packet_states: HashMap::new(),
        main_modal_packet_state: MainModalPacketState::default(),
        loc_overlay: LocOverlay::default(),
        derived: DerivedSlot::default(),
        ground_obj: GroundObjects::default(),
        loc_changes: LinkList::new(),
        zone_replay_marks: ZoneReplayMarks::default(),
        projectiles: LinkList::new(),
        spotanims: LinkList::new(),
        recent_frames: RecentFrames::default(),
        try_move_path: Vec::new(),
        player_op: Default::default(),
        player_op_priority: Default::default(),
        pick_typecodes: vec![0; 1000],
        fetch_retry_wait: Duration::from_secs(5),
        chat_interface: IfTypeMut::default(),
        gens: ClientGens::default(),
        session_start_gens: ClientGens::default(),
    }
}

pub(super) fn text() -> TextParts {
    text_parts()
}
