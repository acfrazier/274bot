//! The per-slot snapshot fingerprint: an owned copy of the snapshot fields
//! the host last posted, compared against the next input to build the delta.

use super::fingerprint::reach_fp;
use super::*;

/// The per-slot last-post fingerprint: an owned copy of the snapshot
/// fields the host last posted, compared against the next input to build
/// the delta. Content equality (not a hash) is fine — the tables are
/// small and the compare runs once per slot per tick.
pub type StatRowFp = (i32, String, i32, i32, i32);
pub type ChatOptionFp = (String, i32);
pub type ChatLineFp = (i32, String, i32, Option<String>);
pub type WidgetFp = (i32, String, i32);
pub type QuestStatusFp = (String, String, Option<i32>);
pub type MainModalTextsFp = (i32, Vec<String>);

#[derive(Clone, Default, PartialEq, Eq)]
pub struct SnapshotFingerprint {
    pub here: Option<TileInput>,
    pub ingame: bool,
    pub inv: Arc<[ItemRowFp]>,
    pub inv_size: i32,
    pub stats: Arc<[StatRowFp]>,
    pub booths: Vec<TileInput>,
    pub nearest_booth: Option<NearestBoothFp>,
    pub banks: Arc<[BankStandFp]>,
    pub bank: Arc<[ItemRowFp]>,
    pub bank_side: Arc<[ItemRowFp]>,
    pub bank_open: bool,
    pub bank_loaded: bool,
    pub inv_ready: bool,
    pub stats_ready: bool,
    pub bank_side_ready: bool,
    pub bank_generation: u64,
    pub count_dialog_open: bool,
    pub withdraw_x_result_seq: u64,
    pub withdraw_x_result: bool,
    pub hold: bool,
    pub ours: bool,
    pub npcs: Arc<[SceneEntityFp]>,
    pub bank_op_result_seq: u64,
    pub bank_op_result: bool,
    pub locs: Arc<[SceneEntityFp]>,
    pub players: Arc<[SceneEntityFp]>,
    pub ground: Arc<[(SceneEntityFp, i32)]>,
    pub equipment: Arc<[ItemRowFp]>,
    pub chat_open: bool,
    pub chat_continue: bool,
    pub chat_text: Option<String>,
    pub chat_options: Arc<[ChatOptionFp]>,
    pub side_tab: i32,
    pub varps: Arc<[VarpInput]>,
    pub combat_styles: Arc<[CombatStyleFp]>,
    pub run_energy: i32,
    pub run_enabled: bool,
    pub retaliate_enabled: bool,
    pub my_name: Option<String>,
    pub in_combat: bool,
    pub animating: bool,
    pub main_modal_id: i32,
    pub chat_modal_id: i32,
    pub make_products: Arc<[MakeProductFp]>,
    pub side_tab_ifaces: Vec<SideTabIfaceInput>,
    pub spell_buttons: Arc<[CombatStyleFp]>,
    pub chat_lines: Arc<[ChatLineFp]>,
    pub bank_note_on: i32,
    pub bank_note_off: i32,
    pub scene_state: i32,
    pub weight: i32,
    pub combat_level: i32,
    pub camera_yaw: i32,
    pub camera_pitch: i32,
    pub teleports_enabled: bool,
    pub self_slot: i32,
    pub trade_offer_open: bool,
    pub trade_confirm_open: bool,
    pub trade_partner: Option<String>,
    pub trade_mine: Arc<[ItemRowFp]>,
    pub trade_theirs: Arc<[ItemRowFp]>,
    pub trade_side: Arc<[ItemRowFp]>,
    pub trade_accept_id: i32,
    pub trade_decline_id: i32,
    pub shop_open: bool,
    pub shop_stock: Arc<[ItemRowFp]>,
    pub shop_player: Option<Arc<[ItemRowFp]>>,
    pub main_make: Option<Arc<[ItemRowFp]>>,
    pub reach: ReachViewFp,
    pub attacked_by_player: bool,
    pub self_target_kind: i32,
    pub self_target_index: i32,
    pub widgets: Arc<[WidgetFp]>,
    pub self_chat: Option<String>,
    pub hint_tile: Option<(i32, i32)>,
    pub retaliate_controls: Option<(i32, i32)>,
    /// `(name, status, component_id)` per posted row. The id is part of the
    /// comparison: a name/status match after a quiet interface rebuild
    /// would keep a row whose click target is stale or gone.
    pub quest_statuses: Option<Arc<[QuestStatusFp]>>,
    /// `(root, texts)` — the whole pair or nothing. A missing pair is not
    /// a closed modal, so the comparison cannot tear lines off the root.
    pub main_modal_texts: Option<Arc<MainModalTextsFp>>,
    /// One complete host-captured projection of synchronous ClientAdapter reads.
    pub client_adapter: Option<Arc<ClientAdapterFactsFp>>,
    /// The whole board observation (identity, size, rows, generation) or
    /// nothing — one family, so a delta cannot post one half.
    pub puzzle_board: Option<Arc<PuzzleBoardFp>>,
    pub npc_boxes: Option<Vec<NpcBoxInput>>,
    /// `(spotanim, target player slot)` — only policy-relevant projectile facts.
    pub projectiles: Option<ProjectilePageFingerprint>,
    pub bank_approaches: Option<Vec<BankApproachInput>>,
    pub user_move_intent_seq: u64,

    pub walk_outcome_seq: u64,
    pub walk_outcome_generation: u64,
    pub walk_outcome_failed: bool,
    pub walk_outcome_x: i32,
    pub walk_outcome_z: i32,
    pub walk_outcome_level: i32,
    pub walk_outcome_radius: i32,
    pub walk_outcome_allow_teleports: bool,
    pub walk_outcome_request_id: u64,
    pub walk_outcome_blocked: bool,
    pub walk_outcome_no_path: bool,
    pub walk_remaining_request_id: u64,
    pub walk_remaining: u64,
    /// One immutable crossing per (request, Open-send tick) in a login.
    pub(super) door_crossing: Option<(u64, u64)>,
    pub walk_outcome_cancel_reason: WalkCancelReason,
    /// The walk outcome's named shorts. Part of that family: a list that moved
    /// without a scalar moving still re-posts the family, so a clear is never
    /// left to a stale keep.
    pub walk_missing_carry: Arc<[CarryFp]>,
    pub route_inspect: Arc<RouteInspectFp>,
    pub collision: CollisionViewFp,
    pub bank_selection: BankSelectionInput,
    pub self_anim: Option<i32>,
    pub local_player_motion: u8,
    /// The current page identity; only a new `(token, kind)` is posted.
    pub api_progress: Option<(u64, u8)>,
    pub bank_snapshot_generation: Option<i64>,
    pub chat_page_fingerprint: u64,
    pub local_attack_marks: u64,
    pub side_modal_id: Option<i32>,
    pub(super) seat_page: Option<Arc<SeatPageFingerprint>>,
    pub taking_damage: Option<bool>,
    /// Current guardian-owned or handled event; an empty string clears it.
    pub guardian_active_event: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct RouteInspectFp {
    pub latest: RouteInspectTerminalFp,
    pub prev: RouteInspectTerminalFp,
    pub running_id: u64,
    pub pending_id: u64,
    pub accepted_id: u64,
    pub replaced_id: u64,
    pub replaced_prev_id: u64,
    pub refused_id: u64,
    pub refused_id_2: u64,
    pub refused_id_3: u64,
    pub unobserved: u64,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct RouteInspectTerminalFp {
    pub seq: u64,
    pub generation: u64,
    pub request_id: u64,
    pub ok: bool,
    pub reason: String,
    pub bank_planned: bool,
    pub ticks_bits: u64,
    pub terminal: Option<(i32, i32, i32)>,
    pub hops: Vec<InspectHopFp>,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct InspectHopFp {
    pub kind: String,
    pub loc_id: i32,
    pub loc_name: String,
    pub action: String,
    pub option: i32,
    pub from_x: i32,
    pub from_z: i32,
    pub from_level: i32,
    pub to_x: i32,
    pub to_z: i32,
    pub to_level: i32,
    pub ticks: i32,
}

impl SnapshotFingerprint {
    /// Own the input's field values (names cloned) for later comparison.
    pub fn from_input(input: &SnapshotInput<'_>) -> SnapshotFingerprint {
        Self::from_input_with_native(input, NativeFactsInput::default())
    }

    pub fn from_input_with_native(
        input: &SnapshotInput<'_>,
        native: NativeFactsInput<'_>,
    ) -> SnapshotFingerprint {
        Self::from_input_with_native_reusing(None, input, &native)
    }

    /// Build the next fingerprint while reusing `Arc`-backed slices from `prev`
    /// whenever the borrowed input matches verbatim (zero allocations for
    /// unchanged entity/item/bank/varp/widget families).
    pub(super) fn from_input_with_native_reusing(
        prev: Option<&SnapshotFingerprint>,
        input: &SnapshotInput<'_>,
        native: &NativeFactsInput<'_>,
    ) -> SnapshotFingerprint {
        let mut fp = SnapshotFingerprint::default();
        fp_fill_core(&mut fp, input, native);
        fp_fill_rows(&mut fp, prev, input, native);
        fp_fill_banks(&mut fp, prev, input, native);
        fp_fill_entities(&mut fp, prev, input, native);
        fp_fill_chat(&mut fp, prev, input, native);
        fp_fill_combat(&mut fp, prev, input, native);
        fp_fill_trade(&mut fp, input);
        fp_fill_native(&mut fp, prev, input, native);
        fp_fill_walk(&mut fp, prev, input, native);
        fp_fill_route(&mut fp, prev, input, native);
        fp
    }
}

fn item_row_eq(fp: &ItemRowFp, r: &ItemRowInput<'_>) -> bool {
    fp.id == r.id
        && fp.count == r.count
        && fp.slot == r.slot
        && fp.component_id == r.component_id
        && fp.noted == r.noted
        && fp.cert == r.cert
        && fp.name.as_deref() == r.name
        && fp.ops.len() == r.ops.len()
        && fp
            .ops
            .iter()
            .zip(r.ops.iter())
            .all(|(a, b)| a.as_str() == b.as_str())
}

fn item_rows_eq(fp: &[ItemRowFp], rows: &[ItemRowInput<'_>]) -> bool {
    fp.len() == rows.len() && fp.iter().zip(rows.iter()).all(|(a, b)| item_row_eq(a, b))
}

fn entity_eq(fp: &SceneEntityFp, e: &SceneEntityInput<'_>) -> bool {
    fp.index == e.index
        && fp.id == e.id
        && fp.x == e.x
        && fp.z == e.z
        && fp.level == e.level
        && fp.distance == e.distance
        && fp.health == e.health
        && fp.max_health == e.max_health
        && fp.in_combat == e.in_combat
        && fp.animating == e.animating
        && fp.animation == e.animation
        && fp.reachable == e.reachable
        && fp.reachable_adj == e.reachable_adj
        && fp.combat_level == e.combat_level
        && fp.target_kind == e.target_kind
        && fp.target_index == e.target_index
        && fp.size == e.size
        && fp.nx == e.nx
        && fp.nz == e.nz
        && fp.shape == e.shape
        && fp.angle == e.angle
        && fp.name.as_deref() == e.name
        && fp.actions.len() == e.actions.len()
        && fp
            .actions
            .iter()
            .zip(e.actions.iter())
            .all(|(a, b)| a.as_str() == b.as_str())
}

fn entities_eq(fp: &[SceneEntityFp], rows: &[SceneEntityInput<'_>]) -> bool {
    fp.len() == rows.len() && fp.iter().zip(rows.iter()).all(|(a, b)| entity_eq(a, b))
}

fn ground_eq(fp: &[(SceneEntityFp, i32)], rows: &[GroundItemInput<'_>]) -> bool {
    fp.len() == rows.len()
        && fp
            .iter()
            .zip(rows.iter())
            .all(|((e, count), row)| *count == row.count && entity_eq(e, &row.entity))
}

fn bank_stands_eq(fp: &[BankStandFp], rows: &[BankStandInput<'_>]) -> bool {
    fp.len() == rows.len()
        && fp.iter().zip(rows.iter()).all(|(a, b)| {
            a.x == b.x
                && a.z == b.z
                && a.level == b.level
                && a.op == b.op
                && a.name == b.name
                && a.kind == b.kind
                && a.choose.as_deref() == b.choose
        })
}

fn stats_eq(fp: &[StatRowFp], rows: &[StatInput<'_>]) -> bool {
    fp.len() == rows.len()
        && fp.iter().zip(rows.iter()).all(|(a, b)| {
            a.0 == b.index && a.2 == b.xp && a.3 == b.base && a.4 == b.effective && a.1 == b.name
        })
}

fn widget_fact_eq(fp: &WidgetFactFp, w: &WidgetFactInput<'_>) -> bool {
    fp.component_id == w.component_id
        && fp.root_component_id == w.root_component_id
        && fp.parent_id == w.parent_id
        && fp.type_ == w.type_
        && fp.button_type == w.button_type
        && fp.client_code == w.client_code
        && fp.x == w.x
        && fp.y == w.y
        && fp.width == w.width
        && fp.height == w.height
        && fp.hidden == w.hidden
        && fp.model_type == w.model_type
        && fp.model_id == w.model_id
        && fp.script_opcode == w.script_opcode
        && fp.script_varp == w.script_varp
        && fp.script_value == w.script_value
        && fp.colour == w.colour
        && fp.inventory_ready == w.inventory_ready
        && fp.text.as_deref() == w.text
        && fp.alternate_text.as_deref() == w.alternate_text
        && fp.button_text.as_deref() == w.button_text
        && fp.target_base.as_deref() == w.target_base
        && item_rows_eq(&fp.items, w.items)
}

fn client_adapter_facts_eq(fp: &ClientAdapterFactsFp, facts: &ClientAdapterFactsInput<'_>) -> bool {
    fp.attached == facts.attached
        && fp.map_build_base == facts.map_build_base
        && fp.server_tile == facts.server_tile
        && fp.hint_tile_level == facts.hint_tile_level
        && fp.bank_com_id == facts.bank_com_id
        && fp.chat_continue_component_id == facts.chat_continue_component_id
        && fp.player_count == facts.player_count
        && fp.npc_count == facts.npc_count
        && fp.run_controls == facts.run_controls
        && fp.session_generation == facts.session_generation
        && fp.modal_close_generation == facts.modal_close_generation
        && fp.login_message == facts.login_message
        && fp.last_walk_path_local.as_slice() == facts.last_walk_path_local
        && fp.chat_modal_texts.0 == facts.chat_modal_texts.root
        && fp.chat_modal_texts.1.as_slice() == facts.chat_modal_texts.texts
        && fp.menu_entries.len() == facts.menu_entries.len()
        && fp
            .menu_entries
            .iter()
            .zip(facts.menu_entries.iter())
            .all(|(a, b)| a.as_str() == *b)
        && fp.widgets.len() == facts.widget_facts.len()
        && fp
            .widgets
            .iter()
            .zip(facts.widget_facts.iter())
            .all(|(a, b)| widget_fact_eq(a, b))
        && match (&fp.projection_scene, &facts.projection_scene) {
            (None, None) => true,
            (Some(a), Some(b)) => a.view == *b.view,
            _ => false,
        }
}

fn reuse_item_rows(prev: Option<&Arc<[ItemRowFp]>>, rows: &[ItemRowInput<'_>]) -> Arc<[ItemRowFp]> {
    if let Some(prev) = prev {
        if item_rows_eq(prev, rows) {
            return Arc::clone(prev);
        }
    }
    rows.iter().map(item_row_fp).collect()
}

fn reuse_entities(
    prev: Option<&Arc<[SceneEntityFp]>>,
    rows: &[SceneEntityInput<'_>],
) -> Arc<[SceneEntityFp]> {
    if let Some(prev) = prev {
        if entities_eq(prev, rows) {
            return Arc::clone(prev);
        }
    }
    rows.iter().map(entity_fp).collect()
}

fn item_row_fp(r: &ItemRowInput<'_>) -> ItemRowFp {
    ItemRowFp {
        name: r.name.map(str::to_string),
        count: r.count,
        id: r.id,
        ops: r.ops.iter().map(|a| a.to_string()).collect(),
        noted: r.noted,
        cert: r.cert,
        component_id: r.component_id,
        slot: r.slot,
    }
}

fn entity_fp(e: &SceneEntityInput<'_>) -> SceneEntityFp {
    SceneEntityFp {
        index: e.index,
        id: e.id,
        name: e.name.map(str::to_string),
        x: e.x,
        z: e.z,
        level: e.level,
        distance: e.distance,
        health: e.health,
        max_health: e.max_health,
        in_combat: e.in_combat,
        animating: e.animating,
        animation: e.animation,
        actions: e.actions.iter().map(|a| a.to_string()).collect(),
        reachable: e.reachable,
        reachable_adj: e.reachable_adj,
        combat_level: e.combat_level,
        target_kind: e.target_kind,
        target_index: e.target_index,
        size: e.size,
        nx: e.nx,
        nz: e.nz,
        shape: e.shape,
        angle: e.angle,
    }
}

fn combat_style_fp(c: &CombatStyleInput<'_>) -> CombatStyleFp {
    CombatStyleFp {
        mode: c.mode,
        label: c.label.to_string(),
        component_id: c.component_id,
    }
}

fn make_button_fp(b: &MakeButtonInput) -> MakeButtonFp {
    MakeButtonFp {
        qty: b.qty,
        com_id: b.com_id,
    }
}

fn make_product_fp(p: &MakeProductInput<'_>) -> MakeProductFp {
    MakeProductFp {
        object_id: p.object_id,
        name: p.name.to_string(),
        buttons: p.buttons.iter().map(make_button_fp).collect(),
    }
}

fn widget_fact_fp(w: &WidgetFactInput<'_>) -> WidgetFactFp {
    WidgetFactFp {
        component_id: w.component_id,
        root_component_id: w.root_component_id,
        parent_id: w.parent_id,
        type_: w.type_,
        button_type: w.button_type,
        client_code: w.client_code,
        x: w.x,
        y: w.y,
        width: w.width,
        height: w.height,
        hidden: w.hidden,
        text: w.text.map(str::to_string),
        alternate_text: w.alternate_text.map(str::to_string),
        button_text: w.button_text.map(str::to_string),
        target_base: w.target_base.map(str::to_string),
        model_type: w.model_type,
        model_id: w.model_id,
        script_opcode: w.script_opcode,
        script_varp: w.script_varp,
        script_value: w.script_value,
        colour: w.colour,
        inventory_ready: w.inventory_ready,
        items: w.items.iter().map(item_row_fp).collect(),
    }
}

fn client_adapter_facts_fp(facts: &ClientAdapterFactsInput<'_>) -> ClientAdapterFactsFp {
    ClientAdapterFactsFp {
        attached: facts.attached,
        map_build_base: facts.map_build_base,
        server_tile: facts.server_tile,
        hint_tile_level: facts.hint_tile_level,
        bank_com_id: facts.bank_com_id,
        chat_continue_component_id: facts.chat_continue_component_id,
        chat_modal_texts: (
            facts.chat_modal_texts.root,
            facts.chat_modal_texts.texts.to_vec(),
        ),
        widgets: facts.widget_facts.iter().map(widget_fact_fp).collect(),
        player_count: facts.player_count,
        npc_count: facts.npc_count,
        run_controls: facts.run_controls,
        login_message: facts.login_message.to_string(),
        menu_entries: facts
            .menu_entries
            .iter()
            .map(|entry| entry.to_string())
            .collect(),
        last_walk_path_local: facts.last_walk_path_local.to_vec(),
        session_generation: facts.session_generation,
        modal_close_generation: facts.modal_close_generation,
        projection_scene: facts.projection_scene.map(|projection| ProjectionSceneFp {
            view: (*projection.view).clone(),
        }),
    }
}

fn puzzle_board_fp(board: &PuzzleBoardInput<'_>) -> PuzzleBoardFp {
    PuzzleBoardFp {
        component_id: board.component_id,
        size: board.size,
        items: board.items.iter().map(item_row_fp).collect(),
        generation: board.generation,
    }
}

fn fp_fill_core(
    fp: &mut SnapshotFingerprint,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
) {
    fp.here = input.here;
    fp.ingame = input.ingame;
    fp.inv_size = input.inv_size;
    fp.my_name = input.my_name.map(str::to_string);
    fp.scene_state = input.scene_state;
    fp.weight = input.weight;
    fp.combat_level = input.combat_level;
    fp.camera_yaw = input.camera_yaw;
    fp.camera_pitch = input.camera_pitch;
    fp.teleports_enabled = input.teleports_enabled;
    fp.self_slot = input.self_slot;
    fp.hold = input.hold;
    fp.ours = input.ours;
    fp.in_combat = input.in_combat;
    fp.animating = input.animating;
    fp.main_modal_id = input.main_modal_id;
    fp.chat_modal_id = input.chat_modal_id;
    fp.side_modal_id = native.side_modal_id;
    fp.side_tab = input.side_tab;
    fp.side_tab_ifaces = input.side_tab_ifaces.to_vec();
    fp.taking_damage = native.taking_damage;
}

fn fp_fill_rows(
    fp: &mut SnapshotFingerprint,
    prev: Option<&SnapshotFingerprint>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
) {
    fp.inv = reuse_item_rows(prev.map(|p| &p.inv), input.inv);
    fp.bank = reuse_item_rows(prev.map(|p| &p.bank), input.bank);
    fp.bank_side = reuse_item_rows(prev.map(|p| &p.bank_side), input.bank_side);
    fp.equipment = reuse_item_rows(prev.map(|p| &p.equipment), input.equipment);
    fp.trade_mine = reuse_item_rows(prev.map(|p| &p.trade_mine), input.trade_mine);
    fp.trade_theirs = reuse_item_rows(prev.map(|p| &p.trade_theirs), input.trade_theirs);
    fp.trade_side = reuse_item_rows(prev.map(|p| &p.trade_side), input.trade_side);
    fp.shop_stock = reuse_item_rows(prev.map(|p| &p.shop_stock), input.shop_stock);
    fp.shop_player = native
        .shop_player
        .map(|rows| reuse_item_rows(prev.and_then(|p| p.shop_player.as_ref()), rows));
    fp.main_make = native
        .main_make
        .map(|rows| reuse_item_rows(prev.and_then(|p| p.main_make.as_ref()), rows));
}

fn fp_fill_banks(
    fp: &mut SnapshotFingerprint,
    prev: Option<&SnapshotFingerprint>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
) {
    fp.stats = match prev {
        Some(p) if stats_eq(&p.stats, input.stats) => Arc::clone(&p.stats),
        _ => input
            .stats
            .iter()
            .map(|s| (s.index, s.name.to_string(), s.xp, s.base, s.effective))
            .collect(),
    };
    fp.booths = input.booths.to_vec();
    fp.nearest_booth = input.nearest_booth.as_ref().map(|b| NearestBoothFp {
        x: b.x,
        z: b.z,
        level: b.level,
        id: b.id,
        name: b.name.to_string(),
        op: b.op.to_string(),
    });
    fp.banks = match prev {
        Some(p) if bank_stands_eq(&p.banks, input.banks) => Arc::clone(&p.banks),
        _ => input
            .banks
            .iter()
            .map(|b| BankStandFp {
                name: b.name.to_string(),
                x: b.x,
                z: b.z,
                level: b.level,
                kind: b.kind.to_string(),
                op: b.op,
                choose: b.choose.map(str::to_string),
            })
            .collect(),
    };
    fp.bank_open = input.bank_open;
    fp.bank_loaded = input.bank_loaded;
    fp.inv_ready = native.inv_ready;
    fp.stats_ready = native.stats_ready;
    fp.bank_side_ready = native.bank_side_ready;
    fp.bank_generation = input.bank_generation;
    fp.count_dialog_open = input.count_dialog_open;
    fp.withdraw_x_result_seq = input.withdraw_x_result_seq;
    fp.withdraw_x_result = input.withdraw_x_result;
    fp.bank_op_result_seq = input.bank_op_result_seq;
    fp.bank_op_result = input.bank_op_result;
    fp.bank_note_on = input.bank_note_on;
    fp.bank_note_off = input.bank_note_off;
    fp.bank_selection = native.bank_selection;
    fp.bank_snapshot_generation = native.bank_snapshot_generation;
    fp.bank_approaches = native.bank_approaches.map(<[BankApproachInput]>::to_vec);
}

fn fp_fill_entities(
    fp: &mut SnapshotFingerprint,
    prev: Option<&SnapshotFingerprint>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
) {
    fp.npcs = reuse_entities(prev.map(|p| &p.npcs), input.npcs);
    fp.locs = reuse_entities(prev.map(|p| &p.locs), input.locs);
    fp.players = reuse_entities(prev.map(|p| &p.players), input.players);
    fp.ground = match prev {
        Some(p) if ground_eq(&p.ground, input.ground) => Arc::clone(&p.ground),
        _ => input
            .ground
            .iter()
            .map(|item| (entity_fp(&item.entity), item.count))
            .collect(),
    };
    fp.npc_boxes = native.npc_boxes.map(<[NpcBoxInput]>::to_vec);
}

fn quest_status_rows(rows: &[QuestStatusInput<'_>]) -> Vec<QuestStatusFp> {
    rows.iter()
        .map(|q| (q.name.to_string(), q.status.to_string(), q.component_id))
        .collect()
}

fn reuse_chat_options(
    prev: Option<&Arc<[ChatOptionFp]>>,
    rows: &[ChatOptionInput<'_>],
) -> Arc<[ChatOptionFp]> {
    if let Some(prev) = prev {
        if prev.len() == rows.len()
            && prev
                .iter()
                .zip(rows.iter())
                .all(|((text, com_id), row)| text.as_str() == row.text && *com_id == row.com_id)
        {
            return Arc::clone(prev);
        }
    }
    rows.iter()
        .map(|o| (o.text.to_string(), o.com_id))
        .collect()
}

fn reuse_chat_lines(
    prev: Option<&Arc<[ChatLineFp]>>,
    rows: &[ChatLineInput<'_>],
) -> Arc<[ChatLineFp]> {
    if let Some(prev) = prev {
        if prev.len() == rows.len()
            && prev
                .iter()
                .zip(rows.iter())
                .all(|((seq, text, type_, username), row)| {
                    *seq == row.seq
                        && text.as_str() == row.text
                        && *type_ == row.type_
                        && username.as_deref() == row.username
                })
        {
            return Arc::clone(prev);
        }
    }
    rows.iter()
        .map(|l| {
            (
                l.seq,
                l.text.to_string(),
                l.type_,
                l.username.map(str::to_string),
            )
        })
        .collect()
}

fn reuse_widgets(prev: Option<&Arc<[WidgetFp]>>, rows: &[WidgetTextInput<'_>]) -> Arc<[WidgetFp]> {
    if let Some(prev) = prev {
        if prev.len() == rows.len()
            && prev
                .iter()
                .zip(rows.iter())
                .all(|((id, text, count), row)| {
                    *id == row.component_id && text.as_str() == row.text && *count == row.item_count
                })
        {
            return Arc::clone(prev);
        }
    }
    rows.iter()
        .map(|w| (w.component_id, w.text.to_string(), w.item_count))
        .collect()
}

fn reuse_quest_statuses(
    prev: Option<&Option<Arc<[QuestStatusFp]>>>,
    rows: Option<&[QuestStatusInput<'_>]>,
) -> Option<Arc<[QuestStatusFp]>> {
    let rows = rows?;
    if let Some(Some(prev)) = prev {
        if prev.len() == rows.len()
            && prev
                .iter()
                .zip(rows.iter())
                .all(|((name, status, id), row)| {
                    name.as_str() == row.name
                        && status.as_str() == row.status
                        && *id == row.component_id
                })
        {
            return Some(Arc::clone(prev));
        }
    }
    Some(quest_status_rows(rows).into())
}

fn reuse_main_modal_texts(
    prev: Option<&Option<Arc<MainModalTextsFp>>>,
    pair: Option<MainModalTextsInput<'_>>,
) -> Option<Arc<MainModalTextsFp>> {
    let pair = pair?;
    if let Some(Some(prev)) = prev {
        if prev.0 == pair.root && prev.1.as_slice() == pair.texts {
            return Some(Arc::clone(prev));
        }
    }
    Some(Arc::new((pair.root, pair.texts.to_vec())))
}

fn reuse_combat_styles(
    prev: Option<&Arc<[CombatStyleFp]>>,
    rows: &[CombatStyleInput<'_>],
) -> Arc<[CombatStyleFp]> {
    if let Some(prev) = prev {
        if prev.len() == rows.len()
            && prev.iter().zip(rows.iter()).all(|(fp, row)| {
                fp.mode == row.mode
                    && fp.label.as_str() == row.label
                    && fp.component_id == row.component_id
            })
        {
            return Arc::clone(prev);
        }
    }
    rows.iter().map(combat_style_fp).collect()
}

fn puzzle_board_eq(fp: &PuzzleBoardFp, board: &PuzzleBoardInput<'_>) -> bool {
    fp.component_id == board.component_id
        && fp.size == board.size
        && fp.generation == board.generation
        && item_rows_eq(&fp.items, board.items)
}

fn reuse_make_products(
    prev: Option<&Arc<[MakeProductFp]>>,
    rows: &[MakeProductInput<'_>],
) -> Arc<[MakeProductFp]> {
    if let Some(prev) = prev {
        if prev.len() == rows.len()
            && prev.iter().zip(rows.iter()).all(|(fp, row)| {
                fp.object_id == row.object_id
                    && fp.name.as_str() == row.name
                    && fp.buttons.len() == row.buttons.len()
                    && fp
                        .buttons
                        .iter()
                        .zip(row.buttons.iter())
                        .all(|(a, b)| a.qty == b.qty && a.com_id == b.com_id)
            })
        {
            return Arc::clone(prev);
        }
    }
    rows.iter().map(make_product_fp).collect()
}

fn reuse_carry(prev: Option<&Arc<[CarryFp]>>, rows: &[CarryInput<'_>]) -> Arc<[CarryFp]> {
    if let Some(prev) = prev {
        if prev.len() == rows.len()
            && prev.iter().zip(rows.iter()).all(|(fp, row)| {
                fp.id == row.id && fp.count == row.count && fp.name.as_deref() == row.name
            })
        {
            return Arc::clone(prev);
        }
    }
    rows.iter()
        .map(|row| CarryFp {
            id: row.id,
            count: row.count,
            name: row.name.map(str::to_string),
        })
        .collect()
}

fn seat_page_eq(fp: &SeatPageFingerprint, page: &SeatPageInput<'_>) -> bool {
    let candidate = SeatPageFingerprint::from(*page);
    fp == &candidate
}

fn fp_fill_chat(
    fp: &mut SnapshotFingerprint,
    prev: Option<&SnapshotFingerprint>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
) {
    fp.chat_open = input.chat_open;
    fp.chat_continue = input.chat_continue;
    fp.chat_text = input.chat_text.map(str::to_string);
    fp.chat_options = reuse_chat_options(prev.map(|p| &p.chat_options), input.chat_options);
    fp.chat_lines = reuse_chat_lines(prev.map(|p| &p.chat_lines), input.chat_lines);
    fp.quest_statuses =
        reuse_quest_statuses(prev.map(|p| &p.quest_statuses), native.quest_statuses);
    fp.main_modal_texts =
        reuse_main_modal_texts(prev.map(|p| &p.main_modal_texts), native.main_modal_texts);
    fp.widgets = reuse_widgets(prev.map(|p| &p.widgets), input.widgets);
    fp.self_chat = native.self_chat.map(str::to_string);
    fp.hint_tile = native.hint_tile;
    fp.api_progress = native.api_progress.map(|page| (page.token(), page.kind()));
    fp.chat_page_fingerprint = native.chat_page_fingerprint;
    fp.varps = match prev {
        Some(p) if p.varps.as_ref() == input.varps => Arc::clone(&p.varps),
        _ => Arc::from(input.varps),
    };
}

fn fp_fill_combat(
    fp: &mut SnapshotFingerprint,
    prev: Option<&SnapshotFingerprint>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
) {
    fp.run_energy = input.run_energy;
    fp.run_enabled = input.run_enabled;
    fp.retaliate_enabled = input.retaliate_enabled;
    fp.retaliate_controls = native.retaliate_controls;
    fp.attacked_by_player = input.attacked_by_player;
    fp.self_target_kind = input.self_target_kind;
    fp.self_target_index = input.self_target_index;
    fp.combat_styles = reuse_combat_styles(prev.map(|p| &p.combat_styles), input.combat_styles);
    fp.spell_buttons = reuse_combat_styles(prev.map(|p| &p.spell_buttons), input.spell_buttons);
    fp.local_player_motion = local_player_motion_code(native.local_player_moving);
    fp.projectiles = native
        .projectiles
        .map(|rows| ProjectilePageFingerprint::from_input(rows, input.self_slot));
    fp.local_attack_marks = native.local_attack_marks;
    fp.guardian_active_event = native.guardian_active_event.map(str::to_string);
}

fn fp_fill_trade(fp: &mut SnapshotFingerprint, input: &SnapshotInput<'_>) {
    fp.trade_offer_open = input.trade_offer_open;
    fp.trade_confirm_open = input.trade_confirm_open;
    fp.trade_partner = input.trade_partner.map(str::to_string);
    fp.trade_accept_id = input.trade_accept_id;
    fp.trade_decline_id = input.trade_decline_id;
    fp.shop_open = input.shop_open;
}

fn fp_fill_native(
    fp: &mut SnapshotFingerprint,
    prev: Option<&SnapshotFingerprint>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
) {
    fp.client_adapter =
        native
            .client_adapter
            .map(|facts| match prev.and_then(|p| p.client_adapter.as_ref()) {
                Some(last) if client_adapter_facts_eq(last, &facts) => Arc::clone(last),
                _ => Arc::new(client_adapter_facts_fp(&facts)),
            });

    fp.puzzle_board =
        native
            .puzzle_board
            .map(|board| match prev.and_then(|p| p.puzzle_board.as_ref()) {
                Some(last) if puzzle_board_eq(last, &board) => Arc::clone(last),
                _ => Arc::new(puzzle_board_fp(&board)),
            });
    fp.self_anim = native.self_anim;
    fp.make_products = reuse_make_products(prev.map(|p| &p.make_products), input.make_products);
    fp.reach = reach_fp(&input.reach);
}

fn fp_fill_walk(
    fp: &mut SnapshotFingerprint,
    prev: Option<&SnapshotFingerprint>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
) {
    fp.user_move_intent_seq = input.user_move_intent_seq;
    fp.walk_outcome_seq = native.walk_outcome_seq;
    fp.walk_outcome_generation = native.walk_outcome_generation;
    fp.walk_outcome_failed = native.walk_outcome_failed;
    fp.walk_outcome_x = native.walk_outcome_x;
    fp.walk_outcome_z = native.walk_outcome_z;
    fp.walk_outcome_level = native.walk_outcome_level;
    fp.walk_outcome_radius = native.walk_outcome_radius;
    fp.walk_outcome_allow_teleports = native.walk_outcome_allow_teleports;
    fp.walk_outcome_request_id = native.walk_outcome_request_id;
    fp.walk_outcome_blocked = native.walk_outcome_blocked;
    fp.walk_outcome_no_path = native.walk_outcome_no_path;
    fp.walk_remaining_request_id = native.walk_remaining_request_id;
    fp.walk_remaining = native.walk_remaining;
    fp.door_crossing = native
        .door_crossing
        .map(|row| (row.request_id, row.open_sent));
    fp.walk_outcome_cancel_reason = input.walk_outcome_cancel_reason.into();
    fp.walk_missing_carry = reuse_carry(
        prev.map(|p| &p.walk_missing_carry),
        native.walk_missing_carry,
    );
}

fn fp_fill_route(
    fp: &mut SnapshotFingerprint,
    prev: Option<&SnapshotFingerprint>,
    _input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
) {
    fp.route_inspect = match prev.map(|p| &p.route_inspect) {
        Some(prev) if **prev == route_inspect_fp(&native.route_inspect) => Arc::clone(prev),
        _ => Arc::new(route_inspect_fp(&native.route_inspect)),
    };
    fp.collision = collision_fp(None, native.collision);
    fp.seat_page = native
        .seat_page
        .map(|page| match prev.and_then(|p| p.seat_page.as_ref()) {
            Some(last) if seat_page_eq(last, &page) => Arc::clone(last),
            _ => Arc::new(SeatPageFingerprint::from(page)),
        });
}

fn inspect_hop_fp(h: &InspectHopInput<'_>) -> InspectHopFp {
    InspectHopFp {
        kind: h.kind.to_string(),
        loc_id: h.loc_id,
        loc_name: h.loc_name.to_string(),
        action: h.action.to_string(),
        option: h.option,
        from_x: h.from_x,
        from_z: h.from_z,
        from_level: h.from_level,
        to_x: h.to_x,
        to_z: h.to_z,
        to_level: h.to_level,
        ticks: h.ticks,
    }
}

fn route_inspect_terminal_fp(t: &RouteInspectTerminalInput<'_>) -> RouteInspectTerminalFp {
    RouteInspectTerminalFp {
        seq: t.seq,
        generation: t.generation,
        request_id: t.request_id,
        ok: t.ok,
        reason: t.reason.unwrap_or("").to_string(),
        bank_planned: t.bank_planned,
        ticks_bits: t.ticks.to_bits(),
        terminal: t.terminal.map(|tile| (tile.x, tile.z, tile.level)),
        hops: t.hops.iter().map(inspect_hop_fp).collect(),
    }
}

fn route_inspect_fp(facts: &RouteInspectFactsInput<'_>) -> RouteInspectFp {
    RouteInspectFp {
        latest: route_inspect_terminal_fp(&facts.latest),
        prev: route_inspect_terminal_fp(&facts.prev),
        running_id: facts.running_id,
        pending_id: facts.pending_id,
        accepted_id: facts.accepted_id,
        replaced_id: facts.replaced_id,
        replaced_prev_id: facts.replaced_prev_id,
        refused_id: facts.refused_id,
        refused_id_2: facts.refused_id_2,
        refused_id_3: facts.refused_id_3,
        unobserved: facts.unobserved,
    }
}

#[cfg(test)]
#[path = "snapshot_fingerprint_tests.rs"]
mod tests;
