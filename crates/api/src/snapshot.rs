//! Generation-stamped snapshot families. `GameSnapshot` refreshes packet data
//! when its family's generation moves and reads cheap local client state.
//! Reads borrow cached views instead of deep-copying the world.

use crate::domain::ClientGens;
use serde::Serialize;
mod attack_marks;
pub use attack_marks::{AttackActor, AttackEvidence, AttackMarks, CombatWitness};
mod views;
pub use views::*;
mod native;
pub use native::{
    chat_page_fingerprint, chat_page_matches, ChatLines, ChatModalView, CombatView,
    JournalModalView, Observed, SnapshotView,
};
mod login_quest_colours;
#[doc(hidden)]
pub use login_quest_colours::LoginQuestColours;
mod item_icons;
#[doc(hidden)]
pub use item_icons::{
    item_icon_pixels, register_item_icon_resolver, ItemIconBacking, ItemIconPixels,
};
#[doc(hidden)]
pub mod state;
#[doc(hidden)]
pub use state::{
    empty_loc_model_stamp, BankInvSession, InvIfaceGate, LocObservation, LocRows, LocRowsKey,
    ProjectionDefCache, ProjectionModelExtent, ProjectionModelKey,
};
mod context;
pub use context::ReadContext;
mod reads_bank;
mod reads_chat;
mod reads_inventory;
mod reads_quests;
mod reads_scene;
mod reads_world;
mod seed_actors;
mod seed_core;
mod seed_inventory;
pub use seed_inventory::TransmissionReadiness;
mod interface_ids;
mod seed_ui;
pub use interface_ids::*;

const FIXTURE_BANK_SIDE_ROOT: i32 = 1;
const FIXTURE_BANK_SIZE: i32 = 64;
/// Maximum number of projectiles retained per snapshot. Incoming local-target
/// threats and candidates sourced from the local tile are included; incoming
/// threats retain priority over local-source candidates.
pub const MAX_PROJECTILES_PER_SNAPSHOT: usize = 32;

const REPLAY_ZONE_SIDE: usize = 13;
/// Number of 64-bit words in the replay-completion bitmap.
pub const REPLAY_ZONE_WORDS: usize = 3;

#[doc(hidden)]
pub fn scene_zone_bit(scene: &SceneView, tile: WorldTile) -> Option<(usize, u64)> {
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
    #[doc(hidden)]
    pub gens: ClientGens,
    #[serde(skip)]
    #[doc(hidden)]
    pub native_menu_scope_published: bool,
    #[doc(hidden)]
    pub npc: Vec<NpcView>,
    #[doc(hidden)]
    pub player: Option<LocalPlayerView>,
    #[serde(skip)]
    #[doc(hidden)]
    pub local_overhead_text: Option<String>,
    #[serde(skip)]
    #[doc(hidden)]
    pub taking_damage: bool,
    #[serde(skip)]
    #[doc(hidden)]
    pub thieving_stun_tick: Option<u32>,
    #[serde(skip)]
    #[doc(hidden)]
    pub thieving_stun_stamp: Option<i32>,
    #[serde(skip)]
    #[doc(hidden)]
    pub last_scene_rebuild_tick: Option<u32>,
    #[serde(skip)]
    #[doc(hidden)]
    pub last_server_movement_tick: Option<u32>,
    #[serde(skip)]
    #[doc(hidden)]
    pub local_player_teleport_watermark: u64,
    #[doc(hidden)]
    pub players: Vec<PlayerView>,
    #[serde(skip)]
    #[doc(hidden)]
    pub players_available: bool,
    #[doc(hidden)]
    pub projectiles: Vec<ProjectileView>,
    #[doc(hidden)]
    pub hitmarks: Option<HitmarksView>,
    #[doc(hidden)]
    pub stats: Vec<StatView>,
    #[serde(skip)]
    #[doc(hidden)]
    pub stats_ready: bool,
    #[doc(hidden)]
    pub runenergy: i32,
    #[doc(hidden)]
    pub base: Option<(i32, i32)>,
    #[doc(hidden)]
    pub tile: Option<(i32, i32, i32)>,
    #[serde(skip)]
    #[doc(hidden)]
    pub last_walk_path_local: Vec<(i32, i32)>,
    #[doc(hidden)]
    pub self_slot: i32,
    #[doc(hidden)]
    pub tick: u32,
    #[serde(skip)]
    #[doc(hidden)]
    pub tick_health: crate::tick_health::TickHealth,
    #[doc(hidden)]
    pub inv: Vec<(i32, i32)>,
    #[doc(hidden)]
    pub chat: Option<String>,
    #[doc(hidden)]
    pub ingame: bool,
    #[doc(hidden)]
    pub scene_state: i32,
    #[doc(hidden)]
    pub attached: bool,
    #[doc(hidden)]
    pub loc: std::sync::Arc<LocRows>,
    #[serde(skip)]
    #[doc(hidden)]
    pub loc_observation: LocObservation,
    #[doc(hidden)]
    pub ground_item: Vec<GroundItemView>,
    #[doc(hidden)]
    pub scene: SceneView,
    #[serde(skip)]
    #[doc(hidden)]
    pub projection_scene: ProjectionSceneView,
    #[serde(skip)]
    #[doc(hidden)]
    pub projection_locs_wanted: bool,
    #[serde(skip)]
    #[doc(hidden)]
    pub projection_locs_built: bool,
    #[serde(skip)]
    #[doc(hidden)]
    pub projection_scene_wanted: bool,
    #[serde(skip)]
    #[doc(hidden)]
    pub projection_def_cache: Option<Box<ProjectionDefCache>>,
    #[doc(hidden)]
    pub world: WorldStateView,
    #[doc(hidden)]
    pub camera: CameraView,
    #[doc(hidden)]
    pub map_flag: Option<MapFlagView>,
    #[doc(hidden)]
    pub hint_tile: Option<HintTileView>,
    #[serde(skip)]
    #[doc(hidden)]
    pub loc_gen: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub loc_varp_gen: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub npc_varp_gen: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub loc_model_stamp: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub loc_static_gen: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub loc_bits_prelude: Option<(u64, u64)>,
    #[serde(skip)]
    #[doc(hidden)]
    pub scene_distance_tile: Option<(i32, i32)>,
    #[serde(skip)]
    #[doc(hidden)]
    pub ground_item_gen: u64,

    #[doc(hidden)]
    pub inventory: Vec<ItemView>,
    #[doc(hidden)]
    pub equipment: Vec<ItemView>,
    #[doc(hidden)]
    pub equipment_available: bool,
    #[serde(skip)]
    #[doc(hidden)]
    pub equipment_packet_generation: Option<u64>,
    #[doc(hidden)]
    pub bank: Vec<ItemView>,
    #[doc(hidden)]
    pub bank_side: Vec<ItemView>,
    #[serde(skip)]
    #[doc(hidden)]
    pub inventory_packet_generation: Option<u64>,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_side_packet_generation: Option<u64>,
    /// Whether the inv-tab component is transmitting and has received a full
    /// update (`login_logout/login.rs2:98` `inv_transmit(inv, inventory:inv)`;
    /// the m8aq `inventorySnapshotReady`).
    #[serde(skip)]
    #[doc(hidden)]
    pub inventory_ready: bool,
    /// Whether the open bank's side (deposit) component is transmitting a
    /// full update received at or after this bank session opened
    /// (`interface_bank/scripts/bank.rs2:20` `inv_transmit(inv, bank_side:inv)`;
    /// the m8aq `bankSideSnapshotReady`).
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_side_ready: bool,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_side_com: i32,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_side_last_generation: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_side_last_full_observation: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_side_full_generation: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_prev_side_com: i32,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_prev_side_generation: u64,
    #[doc(hidden)]
    pub inventory_size: i32,
    #[doc(hidden)]
    pub bank_component_id: i32,
    #[doc(hidden)]
    pub bank_size: i32,
    #[doc(hidden)]
    pub puzzle_board_component_id: i32,
    #[doc(hidden)]
    pub puzzle_board_size: i32,
    #[doc(hidden)]
    pub puzzle_session_generation: u64,
    #[doc(hidden)]
    pub bank_session_generation: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_modal_generation_seen: u64,
    #[doc(hidden)]
    pub bank_loaded: bool,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_inventory_session: Option<BankInvSession>,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_prev_inv_com: i32,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_prev_inv_generation: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_full_generation: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_full_com: i32,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_last_inv_com: i32,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_last_inv_generation: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_last_full_observation: u64,
    #[doc(hidden)]
    pub trade: TradeView,
    #[doc(hidden)]
    pub shop: ShopView,
    #[doc(hidden)]
    pub widgets: Vec<WidgetView>,
    #[doc(hidden)]
    pub side_tabs: Vec<SideTabView>,
    #[serde(skip)]
    #[doc(hidden)]
    pub side_tabs_available: bool,
    #[serde(skip)]
    #[doc(hidden)]
    pub widgets_wanted: bool,
    #[doc(hidden)]
    pub chat_lines: Vec<ChatLineView>,
    #[doc(hidden)]
    pub chat_options: Vec<ChatOptionView>,
    #[doc(hidden)]
    pub chat_continue_component_id: i32,
    #[doc(hidden)]
    pub make_products: Vec<MakeProductView>,
    #[doc(hidden)]
    pub main_make: Vec<ItemView>,
    #[doc(hidden)]
    pub quest_statuses: Vec<QuestStatusView>,
    #[doc(hidden)]
    pub quest_statuses_available: bool,
    #[serde(skip)]
    #[doc(hidden)]
    pub quest_statuses_root: i32,
    #[serde(skip)]
    #[doc(hidden)]
    pub login_quest_colours: LoginQuestColours,
    #[doc(hidden)]
    pub run_controls: Option<ToggleControlsView>,
    #[doc(hidden)]
    pub retaliate_controls: Option<ToggleControlsView>,
    #[doc(hidden)]
    pub bank_note_controls: Option<ToggleControlsView>,
    #[doc(hidden)]
    pub modals: ModalView,
    #[doc(hidden)]
    pub tutorial_pending: bool,
    #[doc(hidden)]
    pub menu_entries: Vec<String>,
    #[doc(hidden)]
    pub main_modal_texts: Vec<String>,
    #[doc(hidden)]
    pub chat_modal_texts: Vec<String>,
    #[doc(hidden)]
    pub login_message: String,
    #[doc(hidden)]
    pub count_dialog_open: bool,
    #[doc(hidden)]
    pub active_side_tab: i32,
    #[doc(hidden)]
    pub varps: Vec<VarpView>,
    #[serde(skip)]
    #[doc(hidden)]
    pub inventory_gate: InvIfaceGate,
    #[serde(skip)]
    #[doc(hidden)]
    pub equipment_gate: InvIfaceGate,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_gate: InvIfaceGate,
    #[serde(skip)]
    #[doc(hidden)]
    pub bank_side_gate: InvIfaceGate,
    #[serde(skip)]
    #[doc(hidden)]
    pub trade_gate: InvIfaceGate,
    #[serde(skip)]
    #[doc(hidden)]
    pub shop_gate: InvIfaceGate,
    #[serde(skip)]
    #[doc(hidden)]
    pub widgets_gate: InvIfaceGate,
    #[serde(skip)]
    #[doc(hidden)]
    pub side_tabs_gate: InvIfaceGate,
    #[serde(skip)]
    #[doc(hidden)]
    pub chat_options_gate: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub make_products_gate: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub main_make_gate: InvIfaceGate,
    #[serde(skip)]
    #[doc(hidden)]
    pub puzzle_board_open: bool,
    #[serde(skip)]
    #[doc(hidden)]
    pub quest_statuses_gate: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub modals_gate: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub controls_gate: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub menu_gate: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub inv_session_current: bool,
    #[serde(skip)]
    #[doc(hidden)]
    pub session_start: Option<ClientGens>,
}

const _: () = assert!(std::mem::size_of::<GameSnapshot>() <= 2_776);

impl GameSnapshot {
    /// Request or release the widget and side-tab views. The next widgets
    /// and side-tabs rebuild reflects this setting: releasing clears both
    /// families, requesting rebuilds them from the client's interfaces.
    pub fn set_widgets_wanted(&mut self, wanted: bool) {
        self.widgets_wanted = wanted;
    }

    /// Whether the widget and side-tab views are requested.
    pub fn widgets_wanted(&self) -> bool {
        self.widgets_wanted
    }
}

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
            widgets_wanted: true,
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
