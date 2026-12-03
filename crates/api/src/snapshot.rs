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
pub use attack_marks::{AttackActor, AttackMarks};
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
use decode::{empty_loc_model_stamp, loc_dirty_bits, track, BankInvSession, InvIfaceGate};
use login_quest_colours::LoginQuestColours;
pub use varbit::{varbit_value, VarbitObservation, VarbitUnavailable, VarbitValue};
mod context;
pub use context::ReadContext;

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
    // Native observation history; deliberately absent from serialized snapshots.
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
    /// Placed locs from the last loc rebuild (sweeps the sim world's four
    /// layers at `minusedlevel`).
    loc: Vec<LocView>,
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

impl Default for GameSnapshot {
    /// An empty snapshot: no gens moved, no views. The "no such component
    /// or slot" sentinels default to -1 (never component 0) and the modal
    /// roots to "none".
    fn default() -> Self {
        GameSnapshot {
            gens: ClientGens::default(),
            tick_health: crate::tick_health::TickHealth::default(),
            native_menu_scope_published: false,
            npc: Vec::new(),
            player: None,
            local_overhead_text: None,
            taking_damage: false,
            thieving_stun_tick: None,
            thieving_stun_stamp: None,
            last_scene_rebuild_tick: None,
            last_server_movement_tick: None,
            local_player_teleport_watermark: 0,
            players: Vec::new(),
            players_available: false,
            projectiles: Vec::with_capacity(MAX_PROJECTILES_PER_SNAPSHOT),
            hitmarks: None,
            stats: Vec::new(),
            stats_ready: false,
            runenergy: 0,
            base: None,
            tile: None,
            last_walk_path_local: Vec::new(),
            self_slot: -1,
            tick: 0,
            inv: Vec::new(),
            chat: None,
            ingame: false,
            scene_state: 0,
            attached: false,
            loc: Vec::new(),
            loc_observation: LocObservation::default(),
            ground_item: Vec::new(),
            scene: SceneView::default(),
            projection_scene: ProjectionSceneView::default(),
            projection_locs_wanted: false,
            projection_locs_built: false,
            projection_scene_wanted: false,
            world: WorldStateView::default(),
            camera: CameraView::default(),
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
            inventory: Vec::new(),
            equipment: Vec::new(),
            equipment_available: false,
            equipment_packet_generation: None,
            bank: Vec::new(),
            bank_side: Vec::new(),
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
            trade: TradeView::default(),
            shop: ShopView::default(),
            widgets: Vec::new(),
            side_tabs: Vec::new(),
            side_tabs_available: false,
            chat_lines: Vec::new(),
            chat_options: Vec::new(),
            chat_continue_component_id: -1,
            make_products: Vec::new(),
            main_make: Vec::new(),
            quest_statuses: Vec::new(),
            quest_statuses_available: false,
            quest_statuses_root: -1,
            login_quest_colours: LoginQuestColours::default(),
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
            menu_entries: Vec::new(),
            main_modal_texts: Vec::new(),
            chat_modal_texts: Vec::new(),
            login_message: String::new(),
            count_dialog_open: false,
            active_side_tab: 0,
            varps: Vec::new(),
            inventory_gate: InvIfaceGate::default(),
            equipment_gate: InvIfaceGate::default(),
            bank_gate: InvIfaceGate::default(),
            bank_side_gate: InvIfaceGate::default(),
            trade_gate: InvIfaceGate::default(),
            shop_gate: InvIfaceGate::default(),
            widgets_gate: InvIfaceGate::default(),
            side_tabs_gate: InvIfaceGate::default(),
            chat_options_gate: 0,
            make_products_gate: 0,
            main_make_gate: InvIfaceGate::default(),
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

impl GameSnapshot {
    pub fn new() -> Self {
        Self::default()
    }

    /// Request or release the expensive loc list used by the client-adapter
    /// projection reader. The next loc-family rebuild reflects this setting.
    pub fn set_loc_projection_wanted(&mut self, wanted: bool) {
        self.projection_locs_wanted = wanted;
    }
    /// Offline fixture seed: an in-game frame. Production rebuilds never
    /// call this; readiness getters then observe empty families instead of
    /// treating a disconnected default as an empty world.
    pub fn seed_ingame(&mut self, scene_state: i32) {
        self.ingame = true;
        self.scene_state = scene_state;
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

    fn observe_login_quest_colours(&mut self, first_player_info_seen: bool) {
        self.login_quest_colours.observe(
            self.quest_statuses_root,
            &self.quest_statuses,
            self.ingame && first_player_info_seen && self.quest_statuses_available,
        );
    }

    pub fn seed_varps(&mut self, rows: Vec<VarpView>) {
        self.varps = rows;
    }

    /// Offline fixture seed for inventory rows.
    pub fn seed_inventory(&mut self, rows: Vec<ItemView>, size: i32) {
        self.inv = rows
            .iter()
            .filter(|item| item.def.id >= 0)
            .map(|item| (item.def.id, item.count))
            .collect();
        self.inventory = rows;
        self.inventory_size = size;
    }

    /// Offline fixture seed for the `(obj id, count)` inventory view that
    /// `inv()` and `inv_count()` read.
    pub fn seed_inv(&mut self, rows: Vec<(i32, i32)>) {
        self.inv = rows;
    }

    /// Offline fixture observation of main-inventory and bank-side packet revisions.
    pub fn seed_inventory_packet_generations(&mut self, main: Option<u64>, side: Option<u64>) {
        self.inventory_packet_generation = main;
        self.bank_side_packet_generation = side;
    }
    /// Offline fixture observation of inventory and bank-side transmission readiness.
    pub fn seed_transmission_ready(&mut self, inventory: bool, bank_side: bool) {
        self.inventory_ready = inventory;
        self.bank_side_ready = bank_side;
    }
    /// Offline fixture observation of the equipment packet revision.
    pub fn seed_equipment_packet_generation(&mut self, generation: Option<u64>) {
        self.equipment_packet_generation = generation;
    }

    /// Offline fixture observation of a trade page; production uses decoded widgets.
    pub fn seed_trade(&mut self, trade: TradeView) {
        self.trade = trade;
    }

    /// Offline fixture observation of a bank modal and its two containers.
    /// `None` means the bank table is unread, not loaded empty stock.
    /// An open fixture bank raises a side root as the real opening does
    /// (one main+side packet after the side inventory), so `side` reads as
    /// posted; [`Self::seed_side_modal`] models a side root still down.
    pub fn seed_bank_observation(
        &mut self,
        component_id: i32,
        generation: u64,
        rows: Option<Vec<ItemView>>,
        side: Vec<ItemView>,
    ) {
        if self.bank_component_id != component_id {
            self.bank_session_generation = self.bank_session_generation.wrapping_add(1);
        }
        self.bank_component_id = component_id;
        self.bank_loaded = component_id >= 0 && rows.is_some();
        self.bank_inventory_session = None;
        if self.bank_loaded {
            self.open_bank_inv_session(component_id);
        }
        self.bank_last_inv_com = component_id;
        self.bank_last_inv_generation = generation;
        self.bank_size = match &rows {
            Some(rows) if self.bank_loaded => FIXTURE_BANK_SIZE.max(rows.len() as i32),
            _ => 0,
        };
        self.bank = rows.unwrap_or_default();
        // A fixture bank posts its side pack with the opening, as the
        // content does (`bank.rs2:20-22`).
        self.bank_side_ready = component_id >= 0;
        self.bank_side = side;
        self.modals.side = if component_id < 0 {
            -1
        } else if self.modals.side < 0 {
            FIXTURE_BANK_SIDE_ROOT
        } else {
            self.modals.side
        };
    }

    /// Offline fixture seed for the side modal root alone (`-1` none).
    pub fn seed_side_modal(&mut self, root: i32) {
        self.modals.side = root;
    }

    /// Offline fixture seed for the client's enter-amount prompt
    /// (`dialog_input_open`), which has no modal root of its own.
    pub fn seed_count_dialog(&mut self, open: bool) {
        self.count_dialog_open = open;
    }

    pub fn seed_equipment(&mut self, rows: Vec<ItemView>) {
        self.equipment = rows;
        self.equipment_available = true;
    }

    pub fn seed_stats(&mut self, rows: Vec<StatView>) {
        self.stats = rows;
    }

    pub fn seed_chat_lines(&mut self, rows: Vec<ChatLineView>) {
        self.chat_lines = rows;
    }

    pub fn seed_chat_options(&mut self, rows: Vec<ChatOptionView>, continue_component_id: i32) {
        self.chat_options = rows;
        self.chat_continue_component_id = continue_component_id;
    }

    pub fn seed_chat_modal(&mut self, root: i32, texts: Vec<String>) {
        self.modals.chat = root;
        self.chat_modal_texts = texts;
    }

    pub fn seed_main_modal_texts(&mut self, texts: Vec<String>) {
        self.main_modal_texts = texts;
    }

    /// Seed an observed main-root/widget pair through the native test seam.
    pub fn seed_main_modal(&mut self, root: i32, widgets: Vec<WidgetView>) {
        self.modals.main = root;
        self.main_modal_texts = widgets
            .iter()
            .filter(|widget| !widget.hidden && widget.root == WidgetRoot::Main)
            .filter_map(|widget| widget.text.clone())
            .collect();
        self.widgets = widgets;
    }

    /// Offline fixture seed for the observed puzzle board: the identified
    /// piece container, its observed slot count and its session generation.
    /// The rows come from the seeded widget with this `component_id`, as the
    /// decode path reads them.
    pub fn seed_puzzle_board(&mut self, component_id: i32, size: i32, generation: u64) {
        self.puzzle_board_component_id = component_id;
        self.puzzle_board_size = size;
        self.puzzle_session_generation = generation;
    }

    pub fn seed_npcs(&mut self, rows: Vec<NpcView>) {
        self.npc = rows;
    }

    pub fn seed_locs(&mut self, rows: Vec<LocView>) {
        self.loc = rows;
    }

    pub fn seed_ground_items(&mut self, rows: Vec<GroundItemView>) {
        self.ground_item = rows;
    }

    pub fn seed_runenergy(&mut self, energy: i32) {
        self.runenergy = energy;
    }

    pub fn seed_local_player(&mut self, player: LocalPlayerView) {
        self.player = Some(player);
        self.players_available = true;
    }

    /// Offline fixture seed for the raw local hitmark observation.
    pub fn seed_hitmarks(&mut self, marks: HitmarksView) {
        self.taking_damage = marks
            .marks
            .iter()
            .any(|mark| mark.kind == 1 && mark.value > 0 && mark.cycle > marks.loop_cycle);
        self.hitmarks = Some(marks);
    }

    /// Offline fixture seed for the current projectile family.
    pub fn seed_projectiles(&mut self, rows: Vec<ProjectileView>) {
        self.projectiles = rows;
    }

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

    fn refresh_event_watermarks(&mut self, client: &Client) {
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

    /// Refresh `family` from generation-gated packet data and local client state.
    /// Returns true when the family refreshes. `client` is borrowed immutably
    /// (the ground-item lists iterate through the `LinkList`'s shared iterator).
    pub fn rebuild_family(&mut self, client: &Client, family: Family) -> bool {
        self.refresh_event_watermarks(client);
        if !self.family_observed(client, family) {
            return false;
        }
        match family {
            Family::Npc => self.rebuild_npcs(client),
            Family::Player => {
                let player_info_ticks = client.gens.player_info.wrapping_sub(self.gens.player_info);
                let changed = self.rebuild_player(client, player_info_ticks);
                self.gens.player_info = client.gens.player_info;
                changed
            }
            Family::Inv => self.rebuild_inv(client),
            Family::Varp => self.rebuild_varps(client),
            Family::Stat => self.rebuild_stat(client),
            Family::Chat => self.rebuild_chat(client),
            Family::Scene => self.rebuild_scene(client),
            Family::Loc => self.rebuild_loc(client),
            Family::GroundItem => self.rebuild_ground_items(client),
            Family::Iface => track(client.gens.iface, &mut self.gens.iface),
            Family::Camera => self.rebuild_camera(client),
            Family::MapFlag => self.rebuild_map_flag(client),
            Family::World => self.rebuild_world(client),
            Family::Inventory => self.rebuild_inventory(client),
            Family::Equipment => self.rebuild_equipment(client),
            Family::Bank => self.rebuild_bank(client),
            Family::BankSide => self.rebuild_bank_side(client),
            Family::Trade => self.rebuild_trade(client),
            Family::Shop => self.rebuild_shop(client),
            Family::Widgets => self.rebuild_widgets(client),
            Family::SideTabs => self.rebuild_side_tabs(client),
            Family::ChatOptions => self.rebuild_chat_options(client),
            Family::MakeProducts => self.rebuild_make_products(client),
            Family::MainMake => self.rebuild_main_make(client),
            Family::QuestStatuses => self.rebuild_quest_statuses(client),
            Family::Modals => self.rebuild_modals(client),
            Family::Controls => self.rebuild_controls(client),
            Family::Menu => self.rebuild_menu(client),
        }
    }

    /// A scene invalidation refreshes current views but cannot make retained
    /// packet data from an earlier connection current. Subtract the client's
    /// explicit invalidation count, rather than guessing from equal deltas.
    fn family_observed(&self, client: &Client, family: Family) -> bool {
        let Some(start) = self.session_start else {
            return true;
        };
        let current = client.gens;
        let (now, before) = match family {
            Family::Player => return current.player_info != start.player_info,
            Family::Npc => (current.npc, start.npc),
            Family::Inv
            | Family::Inventory
            | Family::Equipment
            | Family::Bank
            | Family::BankSide
            | Family::Trade
            | Family::Shop
            | Family::MainMake => (current.inv, start.inv),
            Family::Varp => (current.varp, start.varp),
            Family::Stat => (current.stat, start.stat),
            Family::Chat => (current.chat, start.chat),
            Family::Iface
            | Family::Widgets
            | Family::SideTabs
            | Family::ChatOptions
            | Family::MakeProducts
            | Family::QuestStatuses
            | Family::Modals
            | Family::Controls
            | Family::Menu => (current.iface, start.iface),
            Family::Camera => (current.camera, start.camera),
            Family::MapFlag => (current.map_flag, start.map_flag),
            // World scalars describe the same current build as Scene/Loc.
            // Login need not receive a world-generation packet before that
            // build is ready; retaining defaults here misclassifies loaded
            // placements and the account's membership.
            Family::World | Family::Scene | Family::Loc | Family::GroundItem => return true,
        };
        now.wrapping_sub(before) != current.invalidations.wrapping_sub(start.invalidations)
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
        self.tick_health.observe(
            client.gens.session,
            client.gens.player_info,
            client.session_start_gens().player_info,
            received_at,
            host_service_delay,
        );
        self.refresh_event_watermarks(client);
        client_adapter_cache::publish(&client.cache);
        // The first PLAYER_INFO follows the login script's quest-colour refresh.
        // A new observer that missed it cannot recover login-colour history.
        let login_player_info = client
            .gens
            .player_info
            .wrapping_sub(client.session_start_gens().player_info);
        self.login_quest_colours.observe_session(
            client.gens.session,
            client.ingame && client.last_login_reconnect == Some(false),
            login_player_info,
        );
        // A lazy player-family read may already have counted part of this drain.
        let player_info_ticks = if packet_delta != 0 {
            client.gens.player_info.wrapping_sub(self.gens.player_info)
        } else {
            0
        };
        self.refresh_native_facts(client);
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
        self.gens.player_info = client.gens.player_info;
        // Backstop: rebuild_npcs already publishes this with the NPC family.
        self.gens.npc_info = client.gens.npc_info;
        self.gens.session = client.gens.session;
        self.gens.invalidations = client.gens.invalidations;
        self.native_menu_scope_published = true;
        dirty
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

    /// NPC views from the last npc rebuild, in `npc_ids` order (not sorted
    /// slots).
    pub fn npcs(&self) -> &[NpcView] {
        &self.npc
    }

    /// Game tick when the latest thieving stun spot-animation packet was
    /// observed. This is an onset hint, not an authoritative lock duration.
    pub fn thieving_stun_tick(&self) -> Option<u32> {
        (self.ingame && self.player.is_some())
            .then_some(self.thieving_stun_tick)
            .flatten()
    }

    /// The local player view from the last player rebuild; `None` before
    /// the first `PLAYER_INFO` decodes one.
    pub fn local_player(&self) -> Option<&LocalPlayerView> {
        self.player.as_ref()
    }

    /// The local actor's current native overhead text. This deliberately
    /// does not fall back to the game-chat ring or another player's bubble.
    pub fn local_overhead_text(&self) -> Option<&str> {
        self.ingame
            .then_some(self.local_overhead_text.as_deref())
            .flatten()
    }

    /// Whether the local player currently has an active positive type-1
    /// combat hit. Fail-closed outside an active session or without a local
    /// player; expires with the hitmark cycle even when player gen is quiet.
    pub fn taking_damage(&self) -> bool {
        self.taking_damage
    }

    /// Remote player views from the last player rebuild, in `player_ids`
    /// order (the local player lives on `local_player()`).
    pub fn players(&self) -> &[PlayerView] {
        &self.players
    }

    /// Projectiles from the latest full snapshot rebuild.
    pub fn projectiles(&self) -> &[ProjectileView] {
        &self.projectiles
    }

    /// Raw local hitmarks from the latest full snapshot rebuild, if a local
    /// player was available during that rebuild.
    pub fn hitmarks(&self) -> Option<&HitmarksView> {
        self.hitmarks.as_ref()
    }

    /// The local player's [`AttackMarks`] from the latest rebuild: the newest
    /// hitmark (any kind), local animation serial, local spot animation
    /// stamp and the newest live projectile aimed at the local player. `None`
    /// without a local player or hit data: the caller then has no baseline
    /// to order marks against.
    pub fn local_attack_marks(&self) -> Option<AttackMarks> {
        let local = self.local_player()?;
        let hits = self.hitmarks()?;
        let hit_stamp = hits.marks.iter().map(|mark| mark.cycle).max().unwrap_or(0);
        let serial = local.animation_update.map_or(0, |update| update.serial);
        let aimed_at_local = ActorTargetView {
            kind: ActorKind::Player,
            index: local.player.index,
        };
        let projectile_start = self
            .projectiles()
            .iter()
            .filter(|projectile| projectile.target == Some(aimed_at_local))
            .map(|projectile| projectile.t1)
            .max()
            .unwrap_or(0);
        Some(AttackMarks::new(
            hit_stamp,
            serial,
            local.player.actor.spot_animation_stamp,
            projectile_start,
        ))
    }

    /// All 25 skill slots from the last stat rebuild.
    pub fn stats(&self) -> &[StatView] {
        &self.stats
    }

    /// Whether every used skill has an exact stat update receipt for this login.
    pub fn stats_ready(&self) -> bool {
        self.stats_ready
    }

    /// The client's varp table from the last varp rebuild, one view per
    /// definition (unset values read 0).
    pub fn varps(&self) -> &[VarpView] {
        &self.varps
    }

    /// Last rebuilt run energy (stat family). `0` until a stat rebuild.
    pub fn runenergy(&self) -> i32 {
        self.runenergy
    }

    /// The world build origin `(x, z)` from the last player-family
    /// rebuild; `None` before any world built.
    pub fn base(&self) -> Option<(i32, i32)> {
        self.base
    }
    /// Last non-empty local path captured from the client pathfinder.
    pub fn last_walk_path_local(&self) -> &[(i32, i32)] {
        &self.last_walk_path_local
    }

    /// The local player's world tile `(x, z, level)` from the last
    /// player-family rebuild.
    pub fn tile(&self) -> Option<(i32, i32, i32)> {
        self.tile
    }

    /// Whether this scene-level tile's zone has completed its revision-289
    /// reset/replay interval in the latest drain.
    pub fn zone_replay_complete(&self, tile: WorldTile) -> bool {
        if !self.ingame || self.scene_state != 2 {
            return false;
        }
        let Some((word, mask)) = scene_zone_bit(&self.scene, tile) else {
            return false;
        };
        self.loc_observation.replay_complete[word] & mask != 0
    }

    /// Whether the scene-level tile falls in the server's current active set:
    /// within three zones of the player and six zones of the build center.
    pub fn tile_in_active_zones(&self, tile: WorldTile) -> bool {
        if !self.ingame || self.scene_state != 2 || scene_zone_bit(&self.scene, tile).is_none() {
            return false;
        }
        let Some((player_x, player_z, player_level)) = self.tile else {
            return false;
        };
        if player_level != tile.level
            || scene_zone_bit(
                &self.scene,
                WorldTile {
                    x: player_x,
                    z: player_z,
                    level: player_level,
                },
            )
            .is_none()
        {
            return false;
        }
        let in_active_axis = |tile: i32, player: i32, base: i32| {
            let tile_zone = i64::from(tile).div_euclid(8);
            let player_zone = i64::from(player).div_euclid(8);
            let center_zone = i64::from(base).div_euclid(8) + 6;
            (tile_zone - player_zone).abs() <= 3 && (tile_zone - center_zone).abs() <= 6
        };
        in_active_axis(tile.x, player_x, self.scene.base_x)
            && in_active_axis(tile.z, player_z, self.scene.base_z)
    }

    /// Whether no queued client change remains for this exact world slot.
    pub fn loc_slot_settled(&self, tile: WorldTile, layer: LocLayer) -> bool {
        !self
            .loc_observation
            .unsettled_slots
            .contains(&(tile, layer))
    }

    /// The local player's slot (`Client.self_slot`) from the last
    /// player-family rebuild; -1 before the first `PLAYER_INFO`.
    pub fn self_slot(&self) -> i32 {
        self.self_slot
    }

    /// The session-relative game-tick count: one bump per observed `PLAYER_INFO`
    /// since the session reset. This differs from the raw `gens().player_info`
    /// generation used by ordered dispatch and the host's native evidence tick.
    pub fn tick(&self) -> u32 {
        self.tick
    }

    /// Packet counts, sampled-state coverage, and independent delay evidence
    /// from the latest client drain. No wall interval implies missing ticks.
    pub fn tick_health(&self) -> crate::tick_health::TickHealthReceipt {
        self.tick_health.receipt()
    }

    /// Latest observed tick at which scene loading began or the scene identity changed.
    /// This is an observation time, not the client's collision-grid refresh time.
    pub fn last_scene_rebuild_tick(&self) -> Option<u32> {
        self.last_scene_rebuild_tick
    }

    /// Latest PLAYER_INFO observation that changed an already known server tile.
    /// Render interpolation and scene-only refreshes do not advance this value.
    pub fn last_server_movement_tick(&self) -> Option<u32> {
        self.last_server_movement_tick
    }

    /// The inventory view `(obj id, count)` from the last inv rebuild.
    pub fn inv(&self) -> &[(i32, i32)] {
        &self.inv
    }

    /// The stacked count of `id` across inventory slots (0 when absent).
    pub fn inv_count(&self, id: i32) -> i32 {
        self.inv
            .iter()
            .filter(|(oid, _)| *oid == id)
            .map(|(_, n)| *n)
            .sum()
    }

    /// The most recent chat line from the last chat rebuild.
    pub fn chat(&self) -> Option<&str> {
        self.chat.as_deref()
    }

    /// `Client.ingame` from the last scene rebuild.
    pub fn ingame(&self) -> bool {
        self.ingame
    }

    /// `Client.scene_state` from the last scene rebuild.
    pub fn scene_state(&self) -> i32 {
        self.scene_state
    }

    /// Socket state from the last scene rebuild: whether the slot is
    /// attached to a server connection.
    pub fn attached(&self) -> bool {
        self.attached
    }

    /// Placed locs from the last loc rebuild, in scene sweep order (per
    /// tile: wall, ground, ground decoration, wall decoration).
    pub fn locs(&self) -> &[LocView] {
        &self.loc
    }

    /// The nearest scene loc whose actions include `Use-quickly` on the
    /// player's plane. None when off-scene or no booth on the plane.
    pub fn nearest_use_quickly_booth(&self) -> Option<&LocView> {
        let (px, pz, level) = self.tile()?;
        self.locs()
            .iter()
            .filter(|l| {
                l.tile.level == level
                    && l.actions.iter().any(|a| {
                        a.as_deref()
                            .is_some_and(|s| s.eq_ignore_ascii_case("Use-quickly"))
                    })
            })
            .min_by_key(|l| (l.tile.x - px).abs().max((l.tile.z - pz).abs()))
    }

    /// Ground-object stacks from the last ground-item rebuild.
    pub fn ground_items(&self) -> &[GroundItemView] {
        &self.ground_item
    }

    /// The built scene (base, level, collision flags) from the last scene
    /// rebuild; the default is "no scene available".
    pub fn scene(&self) -> &SceneView {
        &self.scene
    }
    /// Bounded native-only projection inputs for ClientAdapter readers.
    pub fn projection_scene(&self) -> &ProjectionSceneView {
        &self.projection_scene
    }

    /// The client's world scalars from the last world rebuild.
    pub fn world(&self) -> &WorldStateView {
        &self.world
    }

    /// The camera state from the last camera rebuild.
    pub fn camera(&self) -> &CameraView {
        &self.camera
    }

    /// The minimap flag from the last map-flag rebuild; `None` while no
    /// flag is set.
    pub fn map_flag(&self) -> Option<&MapFlagView> {
        self.map_flag.as_ref()
    }

    /// The current normalized coordinate hint, absent for other hint kinds
    /// and outside an active game session.
    pub fn hint_tile(&self) -> Option<&HintTileView> {
        self.ingame.then_some(self.hint_tile.as_ref()).flatten()
    }

    /// Inventory item views from the last inventory rebuild, in slot
    /// order (the inv tab's TYPE_INV component).
    pub fn inventory(&self) -> &[ItemView] {
        &self.inventory
    }

    /// The inv tab component's slot count from the last inventory rebuild
    /// (the m8aq `inventorySize`); 0 until the inv tab loads.
    pub fn inventory_size(&self) -> i32 {
        self.inventory_size
    }

    /// Latest received packet generation for the inv-tab component, if one
    /// has been observed.
    pub fn inventory_packet_generation(&self) -> Option<u64> {
        self.inventory_packet_generation
    }

    /// Whether the inv-tab component is transmitting and has a full update.
    pub fn inventory_ready(&self) -> bool {
        self.inventory_ready
    }

    /// Worn-items views from the last equipment rebuild, in slot order.
    pub fn equipment(&self) -> &[ItemView] {
        &self.equipment
    }

    /// Whether the worn component has posted its slot data this session;
    /// an observed empty worn set is posted, a pre-login frame is not.
    pub fn equipment_posted(&self) -> bool {
        self.equipment_available
    }

    /// Latest received packet generation for the equipment component, if any.
    pub fn equipment_packet_generation(&self) -> Option<u64> {
        self.equipment_packet_generation
    }

    /// Bank item views from the last bank rebuild (the open main modal's
    /// withdraw component).
    pub fn bank(&self) -> &[ItemView] {
        &self.bank
    }

    /// The open main modal's withdraw component from the last bank
    /// rebuild; -1 while no bank is open.
    pub fn bank_component_id(&self) -> i32 {
        self.bank_component_id
    }

    /// The open withdraw component's slot count (the m8aq bank grid's
    /// `link_obj_type` length); 0 while no bank is open. Never the row
    /// count: an occupied 3-row bank still reports every slot.
    pub fn bank_size(&self) -> i32 {
        self.bank_size
    }

    /// The open puzzle board: the identified TYPE_INV component (the first
    /// depth-first component with `obj_ops` under the main modal), its
    /// `link_obj_type` slot count, its session generation and the rows the
    /// identified widget already holds. Always present — `component_id` is
    /// `-1` for a closed board, which is a postable observation, not an
    /// omitted fact. The rows borrow that widget's own view: no copy.
    pub fn puzzle_board(&self) -> PuzzleBoardView<'_> {
        PuzzleBoardView {
            component_id: self.puzzle_board_component_id,
            size: self.puzzle_board_size,
            generation: self.puzzle_session_generation,
            items: self
                .widgets
                .iter()
                .find(|w| w.component_id == self.puzzle_board_component_id)
                .map_or(&[], |w| w.items.as_slice()),
        }
    }

    /// Identity of the current bank open/close session.
    pub fn bank_session_generation(&self) -> u64 {
        self.bank_session_generation
    }

    /// Packet generation of the open bank's item snapshot, or `None` while
    /// closed. Full, partial and stop-transmit packets advance this counter;
    /// opening or closing the modal alone does not. Readiness is separate.
    pub fn bank_snapshot_generation(&self) -> Option<u64> {
        self.bank_inventory_session?;
        (self.bank_component_id >= 0).then_some(
            if self.bank_last_inv_com == self.bank_component_id {
                self.bank_last_inv_generation
            } else {
                0
            },
        )
    }

    /// Whether the current bank component has a transmitting full snapshot
    /// that is current for this open session.
    pub fn bank_loaded(&self) -> bool {
        self.bank_loaded
    }

    /// Bank-side (deposit) item views from the last bank-side rebuild.
    pub fn bank_side(&self) -> &[ItemView] {
        &self.bank_side
    }

    /// Latest received packet generation for the bank-side component, if one
    /// has been observed.
    pub fn bank_side_packet_generation(&self) -> Option<u64> {
        self.bank_side_packet_generation
    }

    /// Whether the bank-side component carries a full update current for the
    /// open bank session. Callers still check that the bank and its side root
    /// are open.
    pub fn bank_side_ready(&self) -> bool {
        self.bank_side_ready
    }

    /// The trade state (offer/confirm open, the four containers, partner).
    pub fn trade(&self) -> &TradeView {
        &self.trade
    }

    /// The shop modal's stock (empty while the shop root is not the main
    /// modal).
    pub fn shop(&self) -> &ShopView {
        &self.shop
    }

    /// Widget views from the last widgets rebuild, one per component
    /// reachable from an open root.
    pub fn widgets(&self) -> &[WidgetView] {
        &self.widgets
    }

    /// Side-tab views (all 14 slots) from the last side-tabs rebuild.
    pub fn side_tabs(&self) -> &[SideTabView] {
        &self.side_tabs
    }

    /// Chat history from the last chat rebuild, newest first (ring order).
    pub fn chat_lines(&self) -> &[ChatLineView] {
        &self.chat_lines
    }

    /// The chat modal's BUTTON_OK choices from the last chat-options
    /// rebuild, in walk order.
    pub fn chat_options(&self) -> &[ChatOptionView] {
        &self.chat_options
    }

    /// The chat modal's BUTTON_CONTINUE component (-1 while the pause
    /// button is latched or no chat modal is open).
    pub fn chat_continue_component_id(&self) -> i32 {
        self.chat_continue_component_id
    }

    /// Make-X products from the last make-products rebuild.
    pub fn make_products(&self) -> &[MakeProductView] {
        &self.make_products
    }

    /// Main-modal skill-multi rows from the last main-make rebuild. Empty
    /// while no main modal is open or the open modal has no Make TYPE_INV.
    pub fn main_make(&self) -> &[ItemView] {
        &self.main_make
    }

    /// Quest-journal entries from the last quest-statuses rebuild.
    pub fn quest_statuses(&self) -> &[QuestStatusView] {
        &self.quest_statuses
    }

    /// Whether the native quest-tab root was loaded for the last rebuild.
    pub fn quest_statuses_available(&self) -> bool {
        self.quest_statuses_available
    }

    /// The run-toggle pair from the last controls rebuild.
    pub fn run_controls(&self) -> Option<&ToggleControlsView> {
        self.run_controls.as_ref()
    }

    /// The auto-retaliate toggle pair from the last controls rebuild.
    pub fn retaliate_controls(&self) -> Option<&ToggleControlsView> {
        self.retaliate_controls.as_ref()
    }

    /// The open bank's Note (on) / Item (off) toggle pair; None when the
    /// bank is shut or the buttons are not on the main modal tree.
    pub fn bank_note_controls(&self) -> Option<&ToggleControlsView> {
        self.bank_note_controls.as_ref()
    }

    /// The four open modal roots from the last modals rebuild.
    pub fn modals(&self) -> &ModalView {
        &self.modals
    }

    /// Whether the 289 tutorial pending-text box is showing on this
    /// client's chat (`tut_com_message.is_some()`). True only while a
    /// left click would be consumed to ack it — the panel's getvar drain
    /// clicks exactly then, so the click can never reach the chat menu.
    pub fn tutorial_pending(&self) -> bool {
        self.tutorial_pending
    }

    /// The minimenu entries from the last menu rebuild.
    pub fn menu_entries(&self) -> &[String] {
        &self.menu_entries
    }

    /// The main modal's TYPE_TEXT lines from the last modals rebuild.
    pub fn main_modal_texts(&self) -> &[String] {
        &self.main_modal_texts
    }

    /// The chat modal's TYPE_TEXT lines from the last modals rebuild.
    pub fn chat_modal_texts(&self) -> &[String] {
        &self.chat_modal_texts
    }

    /// The login screen message (`login_mes1` + `login_mes2`) from the
    /// last menu rebuild.
    pub fn login_message(&self) -> &str {
        &self.login_message
    }

    /// Whether the enter-name/amount dialog is up from the last modals
    /// rebuild.
    pub fn count_dialog_open(&self) -> bool {
        self.count_dialog_open
    }

    /// The selected side tab from the last modals rebuild.
    pub fn active_side_tab(&self) -> i32 {
        self.active_side_tab
    }
}
#[cfg(test)]
mod loc_observation_layout_tests {
    use super::LocObservation;

    #[test]
    fn loc_observation_uses_one_bitset_and_one_reused_vec() {
        assert_eq!(std::mem::size_of::<LocObservation>(), 48);
    }
}
