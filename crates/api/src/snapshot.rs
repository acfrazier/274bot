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

/// Side root an open [`GameSnapshot::seed_bank_observation`] fixture raises.
const FIXTURE_BANK_SIDE_ROOT: i32 = 1;
/// Slot count an open [`GameSnapshot::seed_bank_observation`] fixture
/// reports (a fixture bank is never smaller than its rows).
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
    /// World generations the snapshot has been rebuilt up to.
    #[serde(skip)]
    gens: ClientGens,
    /// Whether a full rebuild has published current connection counters in `gens`.
    /// `session_start` retains the reset watermarks returned by `gens()`.
    #[serde(skip)]
    native_menu_scope_published: bool,
    npc: Vec<NpcView>,
    player: Option<LocalPlayerView>,
    /// The local actor's native overhead text. This is refreshed on every
    /// snapshot read because local send/expiry changes do not bump a family.
    #[serde(skip)]
    local_overhead_text: Option<String>,
    /// Whether the local player currently shows an active positive combat
    /// hitmark (value > 0, type 1, cycle still ahead of `loop_cycle`). Refreshed
    /// every snapshot read so splat expiry stays current without a player-gen
    /// advance; fail-closed when logged out or no local player.
    #[serde(skip)]
    taking_damage: bool,
    /// Native observation history; deliberately absent from serialized snapshots.
    #[serde(skip)]
    thieving_stun_tick: Option<u32>,
    #[serde(skip)]
    thieving_stun_stamp: Option<i32>,
    #[serde(skip)]
    last_scene_rebuild_tick: Option<u32>,
    #[serde(skip)]
    last_server_movement_tick: Option<u32>,
    /// The applied local-player Teleport watermark from the latest client drain.
    #[serde(skip)]
    local_player_teleport_watermark: u64,
    players: Vec<PlayerView>,
    /// Whether the player family has posted at least once in this session.
    #[serde(skip)]
    players_available: bool,
    /// Projectiles are refreshed from the client list on each full snapshot
    /// rebuild because the client has no projectile generation counter.
    projectiles: Vec<ProjectileView>,
    /// Hitmarks and their cycle are refreshed with the local actor every read.
    hitmarks: Option<HitmarksView>,
    stats: Vec<StatView>,
    /// True only when each used skill has a per-session stat update receipt.
    /// The pinned client exposes no exact per-skill receipt, so this is false.
    #[serde(skip)]
    stats_ready: bool,
    runenergy: i32,
    /// The scene origin (`map_build_base_x/z`); `None` before a world
    /// build. The mainland-seed gate reads it (the tutorial island build
    /// origin stays below 3000).
    base: Option<(i32, i32)>,
    /// The local player's world tile `(x, z, level)`; `None` before the
    /// first `PLAYER_INFO`. Tile level is not decoded on the body yet
    /// (gaps.md), so this is always level 0.
    tile: Option<(i32, i32, i32)>,
    /// Last non-empty scene-local path observed from the client pathfinder.
    /// It remains available after arrival until another successful path.
    #[serde(skip)]
    last_walk_path_local: Vec<(i32, i32)>,
    /// The local player's slot (`Client.self_slot`, -1 before `UPDATE_PID`).
    self_slot: i32,
    /// The host game-tick count this snapshot reflects: one bump per
    /// `PLAYER_INFO` (the same tick edge `should_emit_tick` reads).
    tick: u32,
    #[serde(skip)]
    tick_health: crate::tick_health::TickHealth,
    /// Inventory `(obj id, count)` from the TYPE_INV iface, rebuilt when
    /// the inv gen moves (the server's `UPDATE_INV_FULL` fills it each
    /// frame). Empty before the inv iface loads.
    inv: Vec<(i32, i32)>,
    /// The most recent chat line (`chat_text[0]` is the ring head).
    chat: Option<String>,
    ingame: bool,
    scene_state: i32,
    /// Socket state (`Client.stream`): whether the slot is attached to a
    /// server connection (the m8aq `attached`).
    attached: bool,
    /// Placed locs from the last loc rebuild (the scene's four layers at
    /// `minusedlevel`), shared with every other snapshot of the same client.
    loc: std::sync::Arc<LocRows>,
    /// Replay-complete scene zones and loc slots still waiting in the client.
    /// The queue is read anew on every drain, independently of loc geometry.
    #[serde(skip)]
    loc_observation: LocObservation,
    /// Ground-object stacks from the last ground-item rebuild.
    ground_item: Vec<GroundItemView>,
    /// The built scene's collision grid from the last scene rebuild.
    scene: SceneView,
    /// Native-only bounded camera/height/loc data for synchronous projection.
    /// Built only while a live script reader asks for it (about 99 KB of
    /// height and link grids per scene, plus the loc list).
    #[serde(skip)]
    projection_scene: ProjectionSceneView,
    /// Whether the projection scene and loc list are requested by a live
    /// script reader.
    #[serde(skip)]
    projection_locs_wanted: bool,
    /// Whether the projection loc list is settled for the current wanted state.
    #[serde(skip)]
    projection_locs_built: bool,
    /// The wanted state the projection scene was last published for.
    #[serde(skip)]
    projection_scene_wanted: bool,
    /// Loc names and model extents the projection rows reuse within a scene;
    /// allocated only while the projection is wanted.
    #[serde(skip)]
    projection_def_cache: Option<Box<ProjectionDefCache>>,
    /// The client's world scalars from the last world rebuild.
    world: WorldStateView,
    /// The camera state from the last camera rebuild.
    camera: CameraView,
    /// The minimap flag from the last map-flag rebuild; `None` while no
    /// flag is set.
    map_flag: Option<MapFlagView>,
    /// The client's current coordinate hint. NPC/player/no hint kinds are
    /// absent; this is refreshed on every snapshot read because HINT_ARROW
    /// has no dedicated generation family.
    hint_tile: Option<HintTileView>,
    /// Scene gen the loc/ground-item views were rebuilt up to. Loc and
    /// ground-item changes bump `gens.scene`, so both track it here
    /// (separately from the scene family's own counter).
    #[serde(skip)]
    loc_gen: u64,
    /// Revision 377 loc forms can change on a varp update without scene churn.
    #[serde(skip)]
    loc_varp_gen: u64,
    /// Revision 377 NPC menu forms can change without an NPC_INFO packet.
    #[serde(skip)]
    npc_varp_gen: u64,
    /// Sum of the tiles' loc-layer generations from the last loc sweep. Locs can
    /// change without a scene gen bump (door multiloc, map restamp), so
    /// the cheap stamp gates the 104×104×4 sweep between gen moves.
    #[serde(skip)]
    loc_model_stamp: u64,
    /// World static-scenery mutation generation from the last loc sweep.
    /// Ground loc add/del does not bump tile stamps, and LOC_DEL's scene
    /// gen can be consumed before `loc_change_do_queue` applies.
    #[serde(skip)]
    loc_static_gen: u64,
    /// One complete-rebuild fold of `loc_dirty_bits`. Standalone Scene/Loc
    /// compute the pair themselves; this is never a cross-tick cache.
    #[serde(skip)]
    loc_bits_prelude: Option<(u64, u64)>,
    /// Local-player origin for cached loc and ground-item distance scalars.
    /// Player ticks refresh them in place without cloning definitions or
    /// re-sweeping the scene.
    #[serde(skip)]
    scene_distance_tile: Option<(i32, i32)>,
    #[serde(skip)]
    ground_item_gen: u64,

    /// Task 4 iface-derived views, rebuilt when their gen moved. The
    /// item-bearing families track the iface and inv gens (component ids
    /// on the iface gen, slot data on the inv gen); the pure-tree and
    /// scalar families track the iface gen. Each family keeps its own
    /// gate so a movement rebuilds only that family.
    inventory: Vec<ItemView>,
    equipment: Vec<ItemView>,
    /// Whether the loaded worn-items tab has non-empty, aligned item and count arrays.
    equipment_available: bool,
    /// Latest received equipment packet revision.
    #[serde(skip)]
    equipment_packet_generation: Option<u64>,
    bank: Vec<ItemView>,
    bank_side: Vec<ItemView>,
    /// Latest received inventory packet revision for the inv-tab component.
    #[serde(skip)]
    inventory_packet_generation: Option<u64>,
    /// Latest received inventory packet revision for the bank-side component.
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
    /// The inv tab component's slot count (the m8aq `inventorySize`);
    /// 0 until the inv tab loads.
    inventory_size: i32,
    /// The open main modal's withdraw component (the m8aq
    /// `bankComponentId`); -1 while no bank is open.
    bank_component_id: i32,
    /// The open withdraw component's slot count (its `link_obj_type`
    /// length, decoded like `inventory_size`); 0 while no bank is open. A
    /// `GameSnapshot` fact only, never posted to the script FlatBuffer: the
    /// bank memory reserves its rows from it.
    bank_size: i32,
    /// The open puzzle board's identified TYPE_INV component (the first
    /// depth-first component with `obj_ops` under the main modal); -1 while
    /// no board is open.
    puzzle_board_component_id: i32,
    /// That component's `link_obj_type` slot count, as observed (never the
    /// row count).
    puzzle_board_size: i32,
    /// Puzzle-session identity: bumps when the modal session opens, closes,
    /// or the board component changes — never on a piece move.
    puzzle_session_generation: u64,
    /// Snapshot-local identity for the current bank session. This advances
    /// whenever the selected withdraw component opens, closes, or changes.
    bank_session_generation: u64,
    #[serde(skip)]
    bank_modal_generation_seen: u64,
    /// True when the open withdraw component is transmitting a full inventory
    /// snapshot whose last-full generation is at least the inv generation
    /// recorded at the previous close (0 if this component was never closed).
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
    /// Side-tab readiness is separate from the (possibly empty) tab rows.
    #[serde(skip)]
    side_tabs_available: bool,
    chat_lines: Vec<ChatLineView>,
    chat_options: Vec<ChatOptionView>,
    chat_continue_component_id: i32,
    make_products: Vec<MakeProductView>,
    /// Main-modal TYPE_INV rows whose component ops start with Make.
    main_make: Vec<ItemView>,
    quest_statuses: Vec<QuestStatusView>,
    quest_statuses_available: bool,
    #[serde(skip)]
    quest_statuses_root: i32,
    #[serde(skip)]
    login_quest_colours: LoginQuestColours,
    run_controls: Option<ToggleControlsView>,
    retaliate_controls: Option<ToggleControlsView>,
    /// The Note/Item toggle pair on the open bank main modal; None while
    /// no bank is open or the buttons are absent.
    bank_note_controls: Option<ToggleControlsView>,
    modals: ModalView,
    /// Whether the 289 tutorial pending-text box is showing
    /// (`Client.tut_com_message.is_some()`). Copied on every modals
    /// rebuild: the left-click ack that clears it bumps no packet family,
    /// so like `taking_damage` it refreshes on every read rather than
    /// behind a gen gate.
    tutorial_pending: bool,
    menu_entries: Vec<String>,
    main_modal_texts: Vec<String>,
    chat_modal_texts: Vec<String>,
    login_message: String,
    count_dialog_open: bool,
    active_side_tab: i32,
    /// The client's varp table (one view per definition, from
    /// `Client.var`).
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
    /// Whether the main modal was open at the last board refresh (the
    /// session edge the generation advances on).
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
    /// False only after a session reset, until that session publishes an
    /// inventory packet. It prevents later unrelated iface updates from
    /// reviving retained item tables from the previous session.
    #[serde(skip)]
    inv_session_current: bool,
    #[serde(skip)]
    session_start: Option<ClientGens>,
}

const _: () = assert!(std::mem::size_of::<GameSnapshot>() <= 2_776);

impl Default for GameSnapshot {
    /// An empty snapshot: no gens moved, no views. The "no such component
    /// or slot" sentinels default to -1 (never component 0) and the modal
    /// roots to "none".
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
