//! Generation-stamped snapshot families. `GameSnapshot` refreshes packet data
//! when its family's generation moves and reads cheap local client state.
//! Reads borrow cached views instead of deep-copying the world.

use crate::obj_names::ItemDefView;
use client::client::{Client, ClientGens, ClientNpc, Skill};
use client::config::if_type::{ButtonType, ComponentType, IfType, IfTypeView};
use client::config::{Cache, ObjType};
use client::dash3d::client_entity::ClientEntity;
use serde::Serialize;
mod attack_marks;
pub use attack_marks::{AttackActor, AttackEvidence, AttackMarks, CombatWitness};
mod views;
pub use views::*;
mod client_adapter_cache;
#[cfg(feature = "test-support")]
pub use client_adapter_cache::{
    clear_client_adapter_cache_for_tests, isolate_client_adapter_cache_for_tests,
    set_client_adapter_cache_for_tests, ClientAdapterCacheTestIsolation,
};
#[doc(hidden)]
pub use client_adapter_cache::{client_adapter_cache, ClientAdapterCache, ItemIconPixels};
mod config_models;
pub use config_models::{config_models, ConfigModels};
mod native;
pub use native::{
    chat_page_fingerprint, chat_page_matches, ChatLines, ChatModalView, CombatView,
    JournalModalView, Observed, SnapshotView,
};
mod decode;
mod login_quest_colours;
pub use decode::{
    actor_observation, attacked_by_player, cache_held_ops, menu_entries, tab_inv_component,
    PLAYER_FACE_BASE,
};
mod varbit;
pub(crate) use decode::npc_menu_form;
use decode::{
    empty_loc_model_stamp, loc_dirty_bits, track, BankInvSession, InvIfaceGate, LocRows,
    ProjectionDefCache,
};
use login_quest_colours::LoginQuestColours;
pub use varbit::{varbit_value, VarbitObservation, VarbitUnavailable, VarbitValue};
mod context;
pub use context::ReadContext;
mod reads_bank;
mod reads_chat;
mod reads_inventory;
mod reads_quests;
mod reads_scene;
mod reads_world;
mod rebuild;
mod seed_actors;
mod seed_core;
mod seed_inventory;
pub use seed_inventory::TransmissionReadiness;
mod seed_ui;

const FIXTURE_BANK_SIDE_ROOT: i32 = 1;
const FIXTURE_BANK_SIZE: i32 = 64;
/// Maximum number of projectiles retained per snapshot. Incoming local-target
/// threats and candidates sourced from the local tile are included; incoming
/// threats retain priority over local-source candidates.
pub const MAX_PROJECTILES_PER_SNAPSHOT: usize = 32;

const REPLAY_ZONE_SIDE: usize = 13;
const REPLAY_ZONE_WORDS: usize = 3;

#[derive(Default)]
struct LocObservation {
    replay_complete: [u64; REPLAY_ZONE_WORDS],
    unsettled_slots: Vec<(WorldTile, LocLayer)>,
}

fn scene_zone_bit(scene: &SceneView, tile: WorldTile) -> Option<(usize, u64)> {
    if !scene.available || tile.level != scene.level || scene.width <= 0 || scene.height <= 0 {
        return None;
    }
    let x = i64::from(tile.x) - i64::from(scene.base_x);
    let z = i64::from(tile.z) - i64::from(scene.base_z);
    if x < 0 || z < 0 || x >= i64::from(scene.width) || z >= i64::from(scene.height) {
        return None;
    }
    let zone_x = (x / 8) as usize;
    let zone_z = (z / 8) as usize;
    if zone_x >= REPLAY_ZONE_SIDE || zone_z >= REPLAY_ZONE_SIDE {
        return None;
    }
    let bit = zone_x * REPLAY_ZONE_SIDE + zone_z;
    Some((bit / 64, 1u64 << (bit % 64)))
}

/// Generation-stamped read model with cheap local-state refreshes.
/// Family reads borrow their caches without allocating.
/// Serializes to the whole-window shot sidecar JSON (the terminal state).
#[derive(Serialize)]
pub struct GameSnapshot {
    #[serde(skip)]
    gens: ClientGens,
    #[serde(skip)]
    native_menu_scope_published: bool,
    npc: Vec<NpcView>,
    player: Option<LocalPlayerView>,
    #[serde(skip)]
    local_overhead_text: Option<String>,
    #[serde(skip)]
    taking_damage: bool,
    #[serde(skip)]
    thieving_stun_tick: Option<u32>,
    #[serde(skip)]
    thieving_stun_stamp: Option<i32>,
    #[serde(skip)]
    last_scene_rebuild_tick: Option<u32>,
    #[serde(skip)]
    last_server_movement_tick: Option<u32>,
    #[serde(skip)]
    local_player_teleport_watermark: u64,
    players: Vec<PlayerView>,
    #[serde(skip)]
    players_available: bool,
    projectiles: Vec<ProjectileView>,
    hitmarks: Option<HitmarksView>,
    stats: Vec<StatView>,
    #[serde(skip)]
    stats_ready: bool,
    runenergy: i32,
    base: Option<(i32, i32)>,
    tile: Option<(i32, i32, i32)>,
    #[serde(skip)]
    last_walk_path_local: Vec<(i32, i32)>,
    self_slot: i32,
    tick: u32,
    #[serde(skip)]
    tick_health: crate::tick_health::TickHealth,
    inv: Vec<(i32, i32)>,
    chat: Option<String>,
    ingame: bool,
    scene_state: i32,
    attached: bool,
    loc: std::sync::Arc<LocRows>,
    #[serde(skip)]
    loc_observation: LocObservation,
    ground_item: Vec<GroundItemView>,
    scene: SceneView,
    #[serde(skip)]
    projection_scene: ProjectionSceneView,
    #[serde(skip)]
    projection_locs_wanted: bool,
    #[serde(skip)]
    projection_locs_built: bool,
    #[serde(skip)]
    projection_scene_wanted: bool,
    #[serde(skip)]
    projection_def_cache: Option<Box<ProjectionDefCache>>,
    world: WorldStateView,
    camera: CameraView,
    map_flag: Option<MapFlagView>,
    hint_tile: Option<HintTileView>,
    #[serde(skip)]
    loc_gen: u64,
    #[serde(skip)]
    loc_varp_gen: u64,
    #[serde(skip)]
    npc_varp_gen: u64,
    #[serde(skip)]
    loc_model_stamp: u64,
    #[serde(skip)]
    loc_static_gen: u64,
    #[serde(skip)]
    loc_bits_prelude: Option<(u64, u64)>,
    #[serde(skip)]
    scene_distance_tile: Option<(i32, i32)>,
    #[serde(skip)]
    ground_item_gen: u64,

    inventory: Vec<ItemView>,
    equipment: Vec<ItemView>,
    equipment_available: bool,
    #[serde(skip)]
    equipment_packet_generation: Option<u64>,
    bank: Vec<ItemView>,
    bank_side: Vec<ItemView>,
    #[serde(skip)]
    inventory_packet_generation: Option<u64>,
    #[serde(skip)]
    bank_side_packet_generation: Option<u64>,
    /// Whether the inv-tab component is transmitting and has received a full
    /// update (`login_logout/login.rs2:98` `inv_transmit(inv, inventory:inv)`;
    /// the m8aq `inventorySnapshotReady`).
    #[serde(skip)]
    inventory_ready: bool,
    /// Whether the open bank's side (deposit) component is transmitting a
    /// full update received at or after this bank session opened
    /// (`interface_bank/scripts/bank.rs2:20` `inv_transmit(inv, bank_side:inv)`;
    /// the m8aq `bankSideSnapshotReady`).
    #[serde(skip)]
    bank_side_ready: bool,
    #[serde(skip)]
    bank_side_com: i32,
    #[serde(skip)]
    bank_side_last_generation: u64,
    #[serde(skip)]
    bank_side_last_full_observation: u64,
    #[serde(skip)]
    bank_side_full_generation: u64,
    #[serde(skip)]
    bank_prev_side_com: i32,
    #[serde(skip)]
    bank_prev_side_generation: u64,
    inventory_size: i32,
    bank_component_id: i32,
    bank_size: i32,
    puzzle_board_component_id: i32,
    puzzle_board_size: i32,
    puzzle_session_generation: u64,
    bank_session_generation: u64,
    #[serde(skip)]
    bank_modal_generation_seen: u64,
    bank_loaded: bool,
    #[serde(skip)]
    bank_inventory_session: Option<BankInvSession>,
    #[serde(skip)]
    bank_prev_inv_com: i32,
    #[serde(skip)]
    bank_prev_inv_generation: u64,
    #[serde(skip)]
    bank_full_generation: u64,
    #[serde(skip)]
    bank_full_com: i32,
    #[serde(skip)]
    bank_last_inv_com: i32,
    #[serde(skip)]
    bank_last_inv_generation: u64,
    #[serde(skip)]
    bank_last_full_observation: u64,
    trade: TradeView,
    shop: ShopView,
    widgets: Vec<WidgetView>,
    side_tabs: Vec<SideTabView>,
    #[serde(skip)]
    side_tabs_available: bool,
    chat_lines: Vec<ChatLineView>,
    chat_options: Vec<ChatOptionView>,
    chat_continue_component_id: i32,
    make_products: Vec<MakeProductView>,
    main_make: Vec<ItemView>,
    quest_statuses: Vec<QuestStatusView>,
    quest_statuses_available: bool,
    #[serde(skip)]
    quest_statuses_root: i32,
    #[serde(skip)]
    login_quest_colours: LoginQuestColours,
    run_controls: Option<ToggleControlsView>,
    retaliate_controls: Option<ToggleControlsView>,
    bank_note_controls: Option<ToggleControlsView>,
    modals: ModalView,
    tutorial_pending: bool,
    menu_entries: Vec<String>,
    main_modal_texts: Vec<String>,
    chat_modal_texts: Vec<String>,
    login_message: String,
    count_dialog_open: bool,
    active_side_tab: i32,
    varps: Vec<VarpView>,
    #[serde(skip)]
    inventory_gate: InvIfaceGate,
    #[serde(skip)]
    equipment_gate: InvIfaceGate,
    #[serde(skip)]
    bank_gate: InvIfaceGate,
    #[serde(skip)]
    bank_side_gate: InvIfaceGate,
    #[serde(skip)]
    trade_gate: InvIfaceGate,
    #[serde(skip)]
    shop_gate: InvIfaceGate,
    #[serde(skip)]
    widgets_gate: InvIfaceGate,
    #[serde(skip)]
    side_tabs_gate: InvIfaceGate,
    #[serde(skip)]
    chat_options_gate: u64,
    #[serde(skip)]
    make_products_gate: u64,
    #[serde(skip)]
    main_make_gate: InvIfaceGate,
    #[serde(skip)]
    puzzle_board_open: bool,
    #[serde(skip)]
    quest_statuses_gate: u64,
    #[serde(skip)]
    modals_gate: u64,
    #[serde(skip)]
    controls_gate: u64,
    #[serde(skip)]
    menu_gate: u64,
    #[serde(skip)]
    inv_session_current: bool,
    #[serde(skip)]
    session_start: Option<ClientGens>,
}

const _: () = assert!(std::mem::size_of::<GameSnapshot>() <= 2_776);

impl Default for GameSnapshot {
    fn default() -> Self {
        let gates = empty_inv_gates();
        let vecs = empty_vecs();
        let views = empty_view_defaults();
        GameSnapshot {
            gens: views.0,
            tick_health: views.1,
            native_menu_scope_published: false,
            npc: vecs.0,
            player: None,
            local_overhead_text: None,
            taking_damage: false,
            thieving_stun_tick: None,
            thieving_stun_stamp: None,
            last_scene_rebuild_tick: None,
            last_server_movement_tick: None,
            local_player_teleport_watermark: 0,
            players: vecs.1,
            players_available: false,
            projectiles: Vec::with_capacity(MAX_PROJECTILES_PER_SNAPSHOT),
            hitmarks: None,
            stats: vecs.2,
            stats_ready: false,
            runenergy: 0,
            base: None,
            tile: None,
            last_walk_path_local: vecs.3,
            self_slot: -1,
            tick: 0,
            inv: vecs.4,
            chat: None,
            ingame: false,
            scene_state: 0,
            attached: false,
            loc: LocRows::empty(),
            loc_observation: views.2,
            ground_item: vecs.5,
            scene: views.3,
            projection_scene: views.4,
            projection_locs_wanted: false,
            projection_locs_built: false,
            projection_scene_wanted: false,
            projection_def_cache: None,
            world: views.5,
            camera: views.6,
            map_flag: None,
            hint_tile: None,
            loc_gen: 0,
            loc_varp_gen: 0,
            npc_varp_gen: 0,
            loc_model_stamp: empty_loc_model_stamp(),
            loc_static_gen: 0,
            loc_bits_prelude: None,
            scene_distance_tile: None,
            ground_item_gen: 0,
            inventory: vecs.6,
            equipment: vecs.7,
            equipment_available: false,
            equipment_packet_generation: None,
            bank: vecs.8,
            bank_side: vecs.9,
            inventory_packet_generation: None,
            bank_side_packet_generation: None,
            inventory_ready: false,
            bank_side_ready: false,
            bank_side_com: -1,
            bank_side_last_generation: 0,
            bank_side_last_full_observation: 0,
            bank_side_full_generation: 0,
            bank_prev_side_com: -1,
            bank_prev_side_generation: 0,
            inventory_size: 0,
            bank_component_id: -1,
            bank_size: 0,
            puzzle_board_component_id: -1,
            puzzle_board_size: 0,
            puzzle_session_generation: 0,
            bank_session_generation: 0,
            bank_modal_generation_seen: 0,
            bank_loaded: false,
            bank_inventory_session: None,
            bank_prev_inv_com: -1,
            bank_prev_inv_generation: 0,
            bank_full_generation: 0,
            bank_full_com: -1,
            bank_last_inv_com: -1,
            bank_last_inv_generation: 0,
            bank_last_full_observation: 0,
            trade: views.7,
            shop: views.8,
            widgets: vecs.10,
            side_tabs: vecs.11,
            side_tabs_available: false,
            chat_lines: vecs.12,
            chat_options: vecs.13,
            chat_continue_component_id: -1,
            make_products: vecs.14,
            main_make: vecs.15,
            quest_statuses: vecs.16,
            quest_statuses_available: false,
            quest_statuses_root: -1,
            login_quest_colours: views.9,
            run_controls: None,
            retaliate_controls: None,
            bank_note_controls: None,
            modals: ModalView {
                main: -1,
                side: -1,
                chat: -1,
                tutorial: -1,
            },
            tutorial_pending: false,
            menu_entries: vecs.17,
            main_modal_texts: vecs.18,
            chat_modal_texts: vecs.19,
            login_message: String::new(),
            count_dialog_open: false,
            active_side_tab: 0,
            varps: vecs.20,
            inventory_gate: gates.0,
            equipment_gate: gates.1,
            bank_gate: gates.2,
            bank_side_gate: gates.3,
            trade_gate: gates.4,
            shop_gate: gates.5,
            widgets_gate: gates.6,
            side_tabs_gate: gates.7,
            chat_options_gate: 0,
            make_products_gate: 0,
            main_make_gate: gates.8,
            puzzle_board_open: false,
            quest_statuses_gate: 0,
            modals_gate: 0,
            controls_gate: 0,
            menu_gate: 0,
            inv_session_current: true,
            session_start: None,
        }
    }
}

fn empty_inv_gates() -> (
    InvIfaceGate,
    InvIfaceGate,
    InvIfaceGate,
    InvIfaceGate,
    InvIfaceGate,
    InvIfaceGate,
    InvIfaceGate,
    InvIfaceGate,
    InvIfaceGate,
) {
    (
        InvIfaceGate::default(),
        InvIfaceGate::default(),
        InvIfaceGate::default(),
        InvIfaceGate::default(),
        InvIfaceGate::default(),
        InvIfaceGate::default(),
        InvIfaceGate::default(),
        InvIfaceGate::default(),
        InvIfaceGate::default(),
    )
}

type EmptyVecs = (
    Vec<NpcView>,
    Vec<PlayerView>,
    Vec<StatView>,
    Vec<(i32, i32)>,
    Vec<(i32, i32)>,
    Vec<GroundItemView>,
    Vec<ItemView>,
    Vec<ItemView>,
    Vec<ItemView>,
    Vec<ItemView>,
    Vec<WidgetView>,
    Vec<SideTabView>,
    Vec<ChatLineView>,
    Vec<ChatOptionView>,
    Vec<MakeProductView>,
    Vec<ItemView>,
    Vec<QuestStatusView>,
    Vec<String>,
    Vec<String>,
    Vec<String>,
    Vec<VarpView>,
);

fn empty_vecs() -> EmptyVecs {
    (
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    )
}

fn empty_view_defaults() -> (
    ClientGens,
    crate::tick_health::TickHealth,
    LocObservation,
    SceneView,
    ProjectionSceneView,
    WorldStateView,
    CameraView,
    TradeView,
    ShopView,
    LoginQuestColours,
) {
    (
        ClientGens::default(),
        crate::tick_health::TickHealth::default(),
        LocObservation::default(),
        SceneView::default(),
        ProjectionSceneView::default(),
        WorldStateView::default(),
        CameraView::default(),
        TradeView::default(),
        ShopView::default(),
        LoginQuestColours::default(),
    )
}
