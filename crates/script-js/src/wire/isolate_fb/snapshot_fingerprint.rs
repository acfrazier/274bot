// Copyright 2026, 274bot contributors
//
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The per-slot snapshot fingerprint: an owned copy of the snapshot fields
//! the host last posted, compared against the next input to build the delta.

use super::fingerprint::reach_fp;
use super::*;

/// The per-slot last-post fingerprint: an owned copy of the snapshot
/// fields the host last posted, compared against the next input to build
/// the delta. Content equality (not a hash) is fine — the tables are
/// small and the compare runs once per slot per tick.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SnapshotFingerprint {
    pub here: Option<TileInput>,
    pub ingame: bool,
    pub inv: Vec<ItemRowFp>,
    pub inv_size: i32,
    pub stats: Vec<(i32, String, i32, i32, i32)>,
    pub booths: Vec<TileInput>,
    pub nearest_booth: Option<NearestBoothFp>,
    pub banks: Vec<BankStandFp>,
    pub bank: Vec<ItemRowFp>,
    pub bank_side: Vec<ItemRowFp>,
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
    pub npcs: Vec<SceneEntityFp>,
    pub bank_op_result_seq: u64,
    pub bank_op_result: bool,
    pub locs: Vec<SceneEntityFp>,
    pub players: Vec<SceneEntityFp>,
    pub ground: Vec<(SceneEntityFp, i32)>,
    pub equipment: Vec<ItemRowFp>,
    pub chat_open: bool,
    pub chat_continue: bool,
    pub chat_text: Option<String>,
    pub chat_options: Vec<(String, i32)>,
    pub side_tab: i32,
    pub varps: Vec<VarpInput>,
    pub combat_styles: Vec<CombatStyleFp>,
    pub run_energy: i32,
    pub run_enabled: bool,
    pub retaliate_enabled: bool,
    pub my_name: Option<String>,
    pub in_combat: bool,
    pub animating: bool,
    pub main_modal_id: i32,
    pub chat_modal_id: i32,
    pub make_products: Vec<MakeProductFp>,
    pub side_tab_ifaces: Vec<SideTabIfaceInput>,
    pub spell_buttons: Vec<CombatStyleFp>,
    pub chat_lines: Vec<(i32, String, i32, Option<String>)>,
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
    pub trade_mine: Vec<ItemRowFp>,
    pub trade_theirs: Vec<ItemRowFp>,
    pub trade_side: Vec<ItemRowFp>,
    pub trade_accept_id: i32,
    pub trade_decline_id: i32,
    pub shop_open: bool,
    pub shop_stock: Vec<ItemRowFp>,
    pub shop_player: Option<Vec<ItemRowFp>>,
    pub main_make: Option<Vec<ItemRowFp>>,
    pub reach: ReachViewFp,
    pub attacked_by_player: bool,
    pub self_target_kind: i32,
    pub self_target_index: i32,
    pub widgets: Vec<(i32, String, i32)>,
    pub self_chat: Option<String>,
    pub hint_tile: Option<(i32, i32)>,
    pub retaliate_controls: Option<(i32, i32)>,
    /// `(name, status, component_id)` per posted row. The id is part of the
    /// comparison: a name/status match after a quiet interface rebuild
    /// would keep a row whose click target is stale or gone.
    pub quest_statuses: Option<Vec<(String, String, Option<i32>)>>,
    /// `(root, texts)` — the whole pair or nothing. A missing pair is not
    /// a closed modal, so the comparison cannot tear lines off the root.
    pub main_modal_texts: Option<(i32, Vec<String>)>,
    /// One complete host-captured projection of synchronous ClientAdapter reads.
    pub client_adapter: Option<ClientAdapterFactsFp>,
    /// The whole board observation (identity, size, rows, generation) or
    /// nothing — one family, so a delta cannot post one half.
    pub puzzle_board: Option<PuzzleBoardFp>,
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
    pub walk_missing_carry: Vec<CarryFp>,
    pub route_inspect: RouteInspectFp,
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
    pub(super) seat_page: Option<SeatPageFingerprint>,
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
        let mut fp = SnapshotFingerprint::default();
        fp_fill_core(&mut fp, input, &native);
        fp_fill_rows(&mut fp, input, &native);
        fp_fill_banks(&mut fp, input, &native);
        fp_fill_entities(&mut fp, input, &native);
        fp_fill_chat(&mut fp, input, &native);
        fp_fill_combat(&mut fp, input, &native);
        fp_fill_trade(&mut fp, input);
        fp_fill_native(&mut fp, input, &native);
        fp_fill_walk(&mut fp, input, &native);
        fp_fill_route(&mut fp, input, &native);
        fp
    }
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

fn item_rows_fp(rows: &[ItemRowInput<'_>]) -> Vec<ItemRowFp> {
    rows.iter().map(item_row_fp).collect()
}

fn fp_fill_rows(
    fp: &mut SnapshotFingerprint,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
) {
    fp.inv = item_rows_fp(input.inv);
    fp.bank = item_rows_fp(input.bank);
    fp.bank_side = item_rows_fp(input.bank_side);
    fp.equipment = item_rows_fp(input.equipment);
    fp.trade_mine = item_rows_fp(input.trade_mine);
    fp.trade_theirs = item_rows_fp(input.trade_theirs);
    fp.trade_side = item_rows_fp(input.trade_side);
    fp.shop_stock = item_rows_fp(input.shop_stock);
    fp.shop_player = native.shop_player.map(|rows| item_rows_fp(rows));
    fp.main_make = native.main_make.map(|rows| item_rows_fp(rows));
}

fn fp_fill_banks(
    fp: &mut SnapshotFingerprint,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
) {
    fp.stats = input
        .stats
        .iter()
        .map(|s| (s.index, s.name.to_string(), s.xp, s.base, s.effective))
        .collect();
    fp.booths = input.booths.to_vec();
    fp.nearest_booth = input.nearest_booth.as_ref().map(|b| NearestBoothFp {
        x: b.x,
        z: b.z,
        level: b.level,
        id: b.id,
        name: b.name.to_string(),
        op: b.op.to_string(),
    });
    fp.banks = input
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
        .collect();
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
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
) {
    fp.npcs = input.npcs.iter().map(entity_fp).collect();
    fp.locs = input.locs.iter().map(entity_fp).collect();
    fp.players = input.players.iter().map(entity_fp).collect();
    fp.ground = input
        .ground
        .iter()
        .map(|item| (entity_fp(&item.entity), item.count))
        .collect();
    fp.npc_boxes = native.npc_boxes.map(<[NpcBoxInput]>::to_vec);
}

fn quest_status_rows(rows: &[QuestStatusInput<'_>]) -> Vec<(String, String, Option<i32>)> {
    rows.iter()
        .map(|q| (q.name.to_string(), q.status.to_string(), q.component_id))
        .collect()
}

fn fp_fill_chat(
    fp: &mut SnapshotFingerprint,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
) {
    fp.chat_open = input.chat_open;
    fp.chat_continue = input.chat_continue;
    fp.chat_text = input.chat_text.map(str::to_string);
    fp.chat_options = input
        .chat_options
        .iter()
        .map(|o| (o.text.to_string(), o.com_id))
        .collect();
    fp.chat_lines = input
        .chat_lines
        .iter()
        .map(|l| {
            (
                l.seq,
                l.text.to_string(),
                l.type_,
                l.username.map(str::to_string),
            )
        })
        .collect();
    fp.quest_statuses = native.quest_statuses.map(quest_status_rows);
    fp.main_modal_texts = native
        .main_modal_texts
        .map(|pair| (pair.root, pair.texts.to_vec()));
    fp.widgets = input
        .widgets
        .iter()
        .map(|w| (w.component_id, w.text.to_string(), w.item_count))
        .collect();
    fp.self_chat = native.self_chat.map(str::to_string);
    fp.hint_tile = native.hint_tile;
    fp.api_progress = native.api_progress.map(|page| (page.token(), page.kind()));
    fp.chat_page_fingerprint = native.chat_page_fingerprint;
    fp.varps = input.varps.to_vec();
}

fn fp_fill_combat(
    fp: &mut SnapshotFingerprint,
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
    fp.combat_styles = input.combat_styles.iter().map(combat_style_fp).collect();
    fp.spell_buttons = input.spell_buttons.iter().map(combat_style_fp).collect();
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
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
) {
    fp.client_adapter = native
        .client_adapter
        .map(|facts| client_adapter_facts_fp(&facts));
    fp.puzzle_board = native.puzzle_board.map(|board| puzzle_board_fp(&board));
    fp.self_anim = native.self_anim;
    fp.make_products = input.make_products.iter().map(make_product_fp).collect();
    fp.reach = reach_fp(&input.reach);
}

fn fp_fill_walk(
    fp: &mut SnapshotFingerprint,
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
    fp.walk_missing_carry = native
        .walk_missing_carry
        .iter()
        .map(|row| CarryFp {
            id: row.id,
            count: row.count,
            name: row.name.map(str::to_string),
        })
        .collect();
}

fn fp_fill_route(
    fp: &mut SnapshotFingerprint,
    _input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
) {
    fp.route_inspect = route_inspect_fp(&native.route_inspect);
    fp.collision = collision_fp(None, native.collision);
    fp.seat_page = native.seat_page.map(SeatPageFingerprint::from);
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
