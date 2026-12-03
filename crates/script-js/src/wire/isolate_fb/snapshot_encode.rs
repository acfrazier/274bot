//! `IsolateBuf` and the root-`Snapshot` encoder.

use super::*;

/// One reusable FlatBuffer builder for isolate IPC. Each started JS slot
/// holds one on the host encode path and one on the V8 isolate thread:
/// `reset` keeps the backing allocation so a 50+ isolate wall does not
/// construct a new builder (or a JSON document) per PLAYER_INFO.
pub struct IsolateBuf {
    builder: FlatBufferBuilder<'static>,
}

impl Default for IsolateBuf {
    fn default() -> Self {
        Self::new()
    }
}

impl IsolateBuf {
    pub fn new() -> Self {
        let mut builder = FlatBufferBuilder::new();
        builder.force_defaults(true);
        Self { builder }
    }

    fn copy_finished(&self) -> Vec<u8> {
        self.builder.finished_data().to_vec()
    }

    /// Encode `input` as a root-`Snapshot` FlatBuffer carrying every field
    /// — the keyframe posted on Start / isolate spawn.
    pub fn encode_snapshot(&mut self, input: &SnapshotInput<'_>) -> Vec<u8> {
        self.encode_snapshot_with_native(input, NativeFactsInput::default())
    }

    pub fn encode_snapshot_with_native(
        &mut self,
        input: &SnapshotInput<'_>,
        native: NativeFactsInput<'_>,
    ) -> Vec<u8> {
        self.builder.reset();
        encode_snapshot_masked_into(&mut self.builder, input, &native, &DeltaMask::all());
        self.copy_finished()
    }

    /// Encode a delta snapshot: `tick` always; every other field only when
    /// it differs from `last` (all fields when `last` is `None` — the
    /// keyframe). Returns the encoded buffer and the fingerprint of what
    /// was just posted.
    pub fn encode_snapshot_delta(
        &mut self,
        last: Option<&SnapshotFingerprint>,
        input: &SnapshotInput<'_>,
        force_banks: bool,
    ) -> (Vec<u8>, SnapshotFingerprint) {
        self.encode_snapshot_delta_with_native(
            last,
            input,
            NativeFactsInput::default(),
            force_banks,
        )
    }

    pub fn encode_snapshot_delta_with_native(
        &mut self,
        last: Option<&SnapshotFingerprint>,
        input: &SnapshotInput<'_>,
        native: NativeFactsInput<'_>,
        force_banks: bool,
    ) -> (Vec<u8>, SnapshotFingerprint) {
        let (bytes, fingerprint, _) =
            self.encode_snapshot_delta_with_native_and_evidence(last, input, &native, force_banks);
        (bytes, fingerprint)
    }

    /// Encode a delta and report whether its mask contains a changed
    /// evidence field. Keyframes and forced retransmissions stay unchanged.
    pub(crate) fn encode_snapshot_delta_with_native_and_evidence(
        &mut self,
        last: Option<&SnapshotFingerprint>,
        input: &SnapshotInput<'_>,
        native: &NativeFactsInput<'_>,
        force_banks: bool,
    ) -> (Vec<u8>, SnapshotFingerprint, bool) {
        let mut fp = SnapshotFingerprint::from_input_with_native(input, *native);
        if let Some(previous) = last {
            fp.taking_damage = native.taking_damage.or(previous.taking_damage);
            if input.ingame && fp.door_crossing.is_none() {
                fp.door_crossing = previous.door_crossing;
            }
        }
        fp.collision = collision_fp(last.map(|prev| &prev.collision), native.collision);
        let (mask, evidence_changed) = match last {
            None => (DeltaMask::all(), false),
            Some(prev) => {
                let mask = DeltaMask::changed(prev, &fp, force_banks);
                let evidence_changed = mask.has_evidence_change(prev, &fp);
                (mask, evidence_changed)
            }
        };
        self.builder.reset();
        encode_snapshot_masked_into(&mut self.builder, input, native, &mask);
        (self.copy_finished(), fp, evidence_changed)
    }

    /// Wake posts do not observe the tick-only screen projection. Retain its
    /// fingerprint without copying it, so the next tick still detects changes.
    /// Inventory is retained only when the wake has no decoded inventory.
    pub fn encode_snapshot_wake_with_native(
        &mut self,
        last: Option<&mut SnapshotFingerprint>,
        input: &SnapshotInput<'_>,
        native: NativeFactsInput<'_>,
        force_banks: bool,
        preserve_inv: bool,
    ) -> (Vec<u8>, SnapshotFingerprint) {
        let (bytes, fingerprint, _) = self.encode_snapshot_wake_with_native_and_evidence(
            last,
            input,
            &native,
            force_banks,
            preserve_inv,
        );
        (bytes, fingerprint)
    }

    /// Encode a wake delta and report only evidence carried by its final
    /// mask, after wake-suppressed pages have been removed.
    pub(crate) fn encode_snapshot_wake_with_native_and_evidence(
        &mut self,
        last: Option<&mut SnapshotFingerprint>,
        input: &SnapshotInput<'_>,
        native: &NativeFactsInput<'_>,
        force_banks: bool,
        preserve_inv: bool,
    ) -> (Vec<u8>, SnapshotFingerprint, bool) {
        let Some(last) = last else {
            return self.encode_snapshot_delta_with_native_and_evidence(
                None,
                input,
                native,
                force_banks,
            );
        };
        let mut fp = SnapshotFingerprint::from_input_with_native(input, *native);
        fp.taking_damage = native.taking_damage.or(last.taking_damage);
        if input.ingame && fp.door_crossing.is_none() {
            fp.door_crossing = last.door_crossing;
        }
        fp.collision = collision_fp(Some(&last.collision), native.collision);
        let mut mask = DeltaMask::changed(last, &fp, force_banks);
        mask.npc_boxes = false;
        fp.npc_boxes = last.npc_boxes.take();
        if preserve_inv {
            mask.inv = false;
            mask.inv_size = false;
            fp.inv = std::mem::take(&mut last.inv);
            fp.inv_size = last.inv_size;
            mask.inv_ready = false;
            fp.inv_ready = last.inv_ready;
        }
        let evidence_changed = mask.has_evidence_change(last, &fp);
        self.builder.reset();
        encode_snapshot_masked_into(&mut self.builder, input, native, &mask);
        (self.copy_finished(), fp, evidence_changed)
    }

    /// Encode the tick's shim interact queue as a root-`InteractBatch`.
    pub fn encode_interact_batch(&mut self, reqs: &[script::interact::InteractReq]) -> Vec<u8> {
        self.builder.reset();
        encode_interact_batch_into(&mut self.builder, reqs);
        self.copy_finished()
    }

    /// Encode one complete seat batch after validating all reservation bounds.
    pub fn encode_seat_interact_batch(
        &mut self,
        input: &SeatInteractBatchInput<'_>,
    ) -> Result<Vec<u8>, String> {
        self.builder.reset();
        encode_seat_interact_batch_into(&mut self.builder, input)?;
        Ok(self.copy_finished())
    }
}

/// Encode `input` as a root-`Snapshot` FlatBuffer carrying every field —
/// the keyframe posted on Start / isolate spawn. Tests and one-shot
/// callers; the live path uses [`IsolateBuf`].
pub fn encode_snapshot(input: &SnapshotInput<'_>) -> Vec<u8> {
    IsolateBuf::new().encode_snapshot(input)
}

pub fn encode_snapshot_with_native(
    input: &SnapshotInput<'_>,
    native: NativeFactsInput<'_>,
) -> Vec<u8> {
    IsolateBuf::new().encode_snapshot_with_native(input, native)
}

/// Encode a delta snapshot: `tick` always; every other field only when it
/// differs from `last` (all fields when `last` is `None` — the keyframe).
/// Omitted tables are absent from the buffer, never empty: the isolate
/// keeps its last JS values for them. Packed `banks` are carried on the
/// keyframe and when `force_banks` even if the stand list is unchanged
/// (a `NavWorld` identity change). Returns the encoded buffer and the
/// fingerprint of what was just posted — the caller stores it as the new
/// `last` (per-slot, reset on Start). Tests and one-shot callers; the
/// live path uses [`IsolateBuf`].
pub fn encode_snapshot_delta(
    last: Option<&SnapshotFingerprint>,
    input: &SnapshotInput<'_>,
    force_banks: bool,
) -> (Vec<u8>, SnapshotFingerprint) {
    IsolateBuf::new().encode_snapshot_delta(last, input, force_banks)
}

pub fn encode_snapshot_delta_with_native(
    last: Option<&SnapshotFingerprint>,
    input: &SnapshotInput<'_>,
    native: NativeFactsInput<'_>,
    force_banks: bool,
) -> (Vec<u8>, SnapshotFingerprint) {
    IsolateBuf::new().encode_snapshot_delta_with_native(last, input, native, force_banks)
}

/// Encode `input` carrying exactly the masked fields (`tick` is always
/// carried).
fn encode_snapshot_masked_into(
    b: &mut FlatBufferBuilder<'_>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
) {
    // Children (strings, sub-tables, vectors) are written before the root
    // table's own start — masked-in fields only.
    let here_off = if mask.here {
        input.here.map(|h| tile_off(b, h))
    } else {
        None
    };
    let inv_off = if mask.inv {
        let offs = input.inv.iter().map(|r| row_off(b, r)).collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let stats_off = if mask.stats {
        let offs = input
            .stats
            .iter()
            .map(|s| stat_off(b, s))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let booths_off = if mask.booths {
        let offs = input
            .booths
            .iter()
            .map(|t| booth_off(b, *t))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let banks_off = if mask.banks {
        let offs = input
            .banks
            .iter()
            .map(|s| bank_stand_off(b, s))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let bank_off = if mask.bank {
        let offs = input.bank.iter().map(|r| row_off(b, r)).collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let bank_side_off = if mask.bank_side {
        let offs = input
            .bank_side
            .iter()
            .map(|r| row_off(b, r))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let mut entities_off = |entities: &[SceneEntityInput<'_>]| {
        let offs = entities
            .iter()
            .map(|e| scene_entity_off(b, e, None))
            .collect::<Vec<_>>();
        b.create_vector(&offs)
    };
    let npcs_off = if mask.npcs {
        Some(entities_off(input.npcs))
    } else {
        None
    };
    let locs_off = if mask.locs {
        Some(entities_off(input.locs))
    } else {
        None
    };
    let players_off = if mask.players {
        Some(entities_off(input.players))
    } else {
        None
    };
    let ground_off = if mask.ground {
        let offs = input
            .ground
            .iter()
            .map(|item| scene_entity_off(b, &item.entity, Some(item.count)))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let equipment_off = if mask.equipment {
        let offs = input
            .equipment
            .iter()
            .map(|r| row_off(b, r))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let chat_text_off = if mask.chat_text {
        Some(b.create_string(input.chat_text.unwrap_or("")))
    } else {
        None
    };
    let chat_options_off = if mask.chat_options {
        let offs = input
            .chat_options
            .iter()
            .map(|o| chat_option_off(b, o))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let make_products_off = if mask.make_products {
        let offs = input
            .make_products
            .iter()
            .map(|p| make_product_off(b, p))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let varps_off = if mask.varps {
        let offs = input
            .varps
            .iter()
            .map(|v| varp_off(b, v))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let combat_styles_off = if mask.combat_styles {
        let offs = input
            .combat_styles
            .iter()
            .map(|c| combat_style_off(b, c))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let side_tab_ifaces_off = if mask.side_tab_ifaces {
        let offs = input
            .side_tab_ifaces
            .iter()
            .map(|t| side_tab_iface_off(b, *t))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let spell_buttons_off = if mask.spell_buttons {
        let offs = input
            .spell_buttons
            .iter()
            .map(|c| combat_style_off(b, c))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let chat_lines_off = if mask.chat_lines {
        let offs = input
            .chat_lines
            .iter()
            .map(|l| chat_line_off(b, l))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let nearest_booth_table_off = if mask.nearest_booth {
        input
            .nearest_booth
            .as_ref()
            .map(|nb| nearest_booth_table_off(b, nb))
    } else {
        None
    };
    let my_name_off = if mask.my_name {
        Some(b.create_string(input.my_name.unwrap_or("")))
    } else {
        None
    };
    let trade_partner_off = if mask.trade_partner {
        Some(b.create_string(input.trade_partner.unwrap_or("")))
    } else {
        None
    };
    let guardian_active_event_off = if mask.guardian_active_event {
        native
            .guardian_active_event
            .map(|event| b.create_string(event))
    } else {
        None
    };
    let trade_mine_off = if mask.trade_mine {
        let offs = input
            .trade_mine
            .iter()
            .map(|r| row_off(b, r))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let trade_theirs_off = if mask.trade_theirs {
        let offs = input
            .trade_theirs
            .iter()
            .map(|r| row_off(b, r))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let trade_side_off = if mask.trade_side {
        let offs = input
            .trade_side
            .iter()
            .map(|r| row_off(b, r))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let shop_stock_off = if mask.shop_stock {
        let offs = input
            .shop_stock
            .iter()
            .map(|r| row_off(b, r))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let shop_player_off = if mask.shop_player {
        native.shop_player.map(|rows| {
            let offs = rows.iter().map(|r| row_off(b, r)).collect::<Vec<_>>();
            b.create_vector(&offs)
        })
    } else {
        None
    };
    let main_make_off = if mask.main_make {
        native.main_make.map(|rows| {
            let offs = rows.iter().map(|r| row_off(b, r)).collect::<Vec<_>>();
            b.create_vector(&offs)
        })
    } else {
        None
    };
    let reach_table_off = if mask.reach {
        Some(reach_off(b, &input.reach))
    } else {
        None
    };
    let collision_table_off = if mask.collision {
        native.collision.map(|c| collision_off(b, &c))
    } else {
        None
    };
    // The main modal's paired text walk. ONE table: when it is written both
    // inner slots are written, and an empty `texts` stays `[]` (a supplied
    // walk of a closed or text-less modal). The table is absent only when
    // the native fact was not supplied — that omits the slot, which is not
    // an observed close.
    let main_modal_texts_off = if mask.main_modal_texts {
        native
            .main_modal_texts
            .map(|pair| main_modal_texts_off(b, &pair))
    } else {
        None
    };
    let client_adapter_off = if mask.client_adapter {
        native
            .client_adapter
            .map(|facts| client_adapter_off(b, &facts))
    } else {
        None
    };
    // The open puzzle board. ONE table carrying the identity, the slot count
    // and the rows; all three inner slots are always written, so a present
    // board can never be half-posted. The table is absent only when the
    // native fact was not supplied — that omits both Snapshot slots (a delta
    // keep), which is not an observed close.
    let puzzle_board_slot = if mask.puzzle_board {
        native
            .puzzle_board
            .map(|board| (puzzle_board_off(b, &board), board.generation))
    } else {
        None
    };
    // Slot 68 co-posts with the pair (a text-only change still carries the
    // id those lines belong to). A present table's root wins over
    // `input.main_modal_id` — the co-posted integer must be the root the
    // lines were walked from, so the page can never read one root's lines
    // beside another root's id. Never `-1` merely because `texts` is empty.
    let main_modal_id_slot = if mask.main_modal_texts {
        Some(
            native
                .main_modal_texts
                .map_or(input.main_modal_id, |pair| pair.root),
        )
    } else if mask.main_modal_id {
        Some(input.main_modal_id)
    } else {
        None
    };
    let widgets_off = if mask.widgets {
        let offs = input
            .widgets
            .iter()
            .map(|w| widget_text_off(b, w))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let self_chat_off = if mask.self_chat {
        Some(b.create_string(native.self_chat.unwrap_or("")))
    } else {
        None
    };
    let quest_statuses_off = if mask.quest_statuses {
        native.quest_statuses.map(|rows| {
            let offs = rows
                .iter()
                .map(|q| quest_status_off(b, q))
                .collect::<Vec<_>>();
            b.create_vector(&offs)
        })
    } else {
        None
    };
    let npc_boxes_off = if mask.npc_boxes {
        native.npc_boxes.map(|rows| {
            let offs = rows
                .iter()
                .map(|row| npc_box_off(b, row))
                .collect::<Vec<_>>();
            b.create_vector(&offs)
        })
    } else {
        None
    };
    let bank_approaches_off = if mask.bank_approaches {
        native.bank_approaches.map(|rows| {
            let offs = rows
                .iter()
                .map(|row| bank_approach_off(b, row))
                .collect::<Vec<_>>();
            b.create_vector(&offs)
        })
    } else {
        None
    };
    // The walk outcome's own family: the carry vector is built and pushed with
    // it, never on its own. The rows are always supplied, so an empty vector
    // posts as a present clear and the family never omits one.
    let walk_missing_carry_off = if mask.walk_outcome {
        let offs = native
            .walk_missing_carry
            .iter()
            .map(|row| carry_off(b, row))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let inspect_reason_off = if mask.route_inspect {
        Some(b.create_string(native.route_inspect.latest.reason.unwrap_or("")))
    } else {
        None
    };
    let inspect_prev_reason_off = if mask.route_inspect {
        Some(b.create_string(native.route_inspect.prev.reason.unwrap_or("")))
    } else {
        None
    };
    let inspect_terminal_off = if mask.route_inspect {
        native
            .route_inspect
            .latest
            .terminal
            .map(|tile| tile_off(b, tile))
    } else {
        None
    };
    let inspect_prev_terminal_off = if mask.route_inspect {
        native
            .route_inspect
            .prev
            .terminal
            .map(|tile| tile_off(b, tile))
    } else {
        None
    };
    let inspect_hops_off = if mask.route_inspect {
        let offs = native
            .route_inspect
            .latest
            .hops
            .iter()
            .map(|hop| inspect_hop_off(b, hop))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    let inspect_prev_hops_off = if mask.route_inspect {
        let offs = native
            .route_inspect
            .prev
            .hops
            .iter()
            .map(|hop| inspect_hop_off(b, hop))
            .collect::<Vec<_>>();
        Some(b.create_vector(&offs))
    } else {
        None
    };
    // The live page posts an explicit request-id-zero table on keyframes and
    // A progress page is present only when supplied and changed. Unlike the
    // live Gatherer page, there is no request-id-zero clear table.
    let api_progress_slot = if mask.api_progress {
        native.api_progress.map(|page| api_progress_off(b, page))
    } else {
        None
    };
    let seat_page_slots = if mask.seat_page {
        native.seat_page.map(|page| {
            let (live, results) =
                seat_page_vectors_off(b, page).expect("seat page validated before encoding");
            (live, results, page.mirror_revokes_consumed())
        })
    } else {
        None
    };
    let projectiles_off = if mask.projectiles {
        native.projectiles.map(|rows| {
            let mut offsets = [WIPOffset::new(0); MAX_PROJECTILES_PER_SNAPSHOT];
            let mut len = 0;
            for projectile in local_target_projectiles(rows, input.self_slot) {
                offsets[len] = combat_projectile_off(b, projectile);
                len += 1;
            }
            b.create_vector(&offsets[..len])
        })
    } else {
        None
    };
    let door_crossing_table_off = if mask.door_crossing {
        native
            .door_crossing
            .map(|crossing| door_crossing_off(b, crossing))
    } else {
        None
    };
    let mut table = SnapshotBuilder::new(b);
    table.add_tick(input.tick);
    if mask.here {
        if let Some(off) = here_off {
            table.add_here(off);
        }
    }
    if mask.ingame {
        table.add_ingame(input.ingame);
    }
    if mask.inv {
        table.add_inv(inv_off.expect("mask checked"));
    }
    if mask.inv_size {
        table.add_inv_size(input.inv_size);
    }
    if mask.stats {
        table.add_stats(stats_off.expect("mask checked"));
    }
    if mask.booths {
        table.add_booths(booths_off.expect("mask checked"));
    }
    if mask.nearest_booth {
        if let Some(off) = nearest_booth_table_off {
            table.add_nearest_booth(off);
        }
    }
    if mask.banks {
        table.add_banks(banks_off.expect("mask checked"));
    }
    if mask.bank {
        table.add_bank(bank_off.expect("mask checked"));
    }
    if mask.bank_side {
        table.add_bank_side(bank_side_off.expect("mask checked"));
    }
    if mask.bank_open {
        table.add_bank_open(input.bank_open);
    }
    if mask.bank_loaded {
        table.add_bank_loaded(input.bank_loaded);
    }
    if mask.inv_ready {
        table.add_inv_ready(native.inv_ready);
    }
    if mask.stats_ready {
        table.add_stats_ready(native.stats_ready);
    }
    if mask.bank_side_ready {
        table.add_bank_side_ready(native.bank_side_ready);
    }
    if mask.bank_generation {
        table.add_bank_generation(input.bank_generation);
    }
    if mask.count_dialog_open {
        table.add_count_dialog_open(input.count_dialog_open);
    }
    if mask.withdraw_x_result_seq {
        table.add_withdraw_x_result_seq(input.withdraw_x_result_seq);
    }
    if mask.withdraw_x_result {
        table.add_withdraw_x_result(input.withdraw_x_result);
    }
    if mask.bank_op_result_seq {
        table.add_bank_op_result_seq(input.bank_op_result_seq);
    }
    if mask.bank_op_result {
        table.add_bank_op_result(input.bank_op_result);
    }
    if mask.hold {
        table.add_hold(input.hold);
    }
    if mask.ours {
        table.add_ours(input.ours);
    }
    if mask.npcs {
        table.add_npcs(npcs_off.expect("mask checked"));
    }
    if mask.locs {
        table.add_locs(locs_off.expect("mask checked"));
    }
    if mask.players {
        table.add_players(players_off.expect("mask checked"));
    }
    if mask.ground {
        table.add_ground(ground_off.expect("mask checked"));
    }
    if mask.equipment {
        table.add_equipment(equipment_off.expect("mask checked"));
    }
    if mask.chat_open {
        table.add_chat_open(input.chat_open);
    }
    if mask.chat_continue {
        table.add_chat_continue(input.chat_continue);
    }
    if mask.chat_text {
        table.add_chat_text(chat_text_off.expect("mask checked"));
    }
    if mask.chat_options {
        table.add_chat_options(chat_options_off.expect("mask checked"));
    }
    if mask.side_tab {
        table.add_side_tab(input.side_tab);
    }
    if mask.varps {
        table.add_varps(varps_off.expect("mask checked"));
    }
    if mask.combat_styles {
        table.add_combat_styles(combat_styles_off.expect("mask checked"));
    }
    if mask.run_energy {
        table.add_run_energy(input.run_energy);
    }
    if mask.run_enabled {
        table.add_run_enabled(input.run_enabled);
    }
    if mask.retaliate_enabled {
        table.add_retaliate_enabled(input.retaliate_enabled);
    }
    if mask.my_name {
        table.add_my_name(my_name_off.expect("mask checked"));
    }
    if mask.in_combat {
        table.add_in_combat(input.in_combat);
    }
    if mask.animating {
        table.add_animating(input.animating);
    }
    if let Some(main_modal_id) = main_modal_id_slot {
        table.add_main_modal_id(main_modal_id);
    }
    if mask.chat_modal_id {
        table.add_chat_modal_id(input.chat_modal_id);
    }
    if mask.make_products {
        table.add_make_products(make_products_off.expect("mask checked"));
    }
    if mask.side_tab_ifaces {
        table.add_side_tab_ifaces(side_tab_ifaces_off.expect("mask checked"));
    }
    if mask.spell_buttons {
        table.add_spell_buttons(spell_buttons_off.expect("mask checked"));
    }
    if mask.chat_lines {
        table.add_chat_lines(chat_lines_off.expect("mask checked"));
    }
    if mask.bank_note_on {
        table.add_bank_note_on(input.bank_note_on);
    }
    if mask.bank_note_off {
        table.add_bank_note_off(input.bank_note_off);
    }
    if mask.scene_state {
        table.add_scene_state(input.scene_state);
    }
    if mask.weight {
        table.add_weight(input.weight);
    }
    if mask.combat_level {
        table.add_combat_level(input.combat_level);
    }
    if mask.camera_yaw {
        table.add_camera_yaw(input.camera_yaw);
    }
    if mask.camera_pitch {
        table.add_camera_pitch(input.camera_pitch);
    }
    if mask.teleports_enabled {
        table.add_teleports_enabled(input.teleports_enabled);
    }
    if mask.self_slot {
        table.add_self_slot(input.self_slot);
    }
    if mask.trade_offer_open {
        table.add_trade_offer_open(input.trade_offer_open);
    }
    if mask.trade_confirm_open {
        table.add_trade_confirm_open(input.trade_confirm_open);
    }
    if mask.trade_partner {
        table.add_trade_partner(trade_partner_off.expect("mask checked"));
    }
    if mask.trade_mine {
        table.add_trade_mine(trade_mine_off.expect("mask checked"));
    }
    if mask.trade_theirs {
        table.add_trade_theirs(trade_theirs_off.expect("mask checked"));
    }
    if mask.trade_side {
        table.add_trade_side(trade_side_off.expect("mask checked"));
    }
    if mask.trade_accept_id {
        table.add_trade_accept_id(input.trade_accept_id);
    }
    if mask.trade_decline_id {
        table.add_trade_decline_id(input.trade_decline_id);
    }
    if mask.shop_open {
        table.add_shop_open(input.shop_open);
    }
    if mask.shop_stock {
        table.add_shop_stock(shop_stock_off.expect("mask checked"));
    }
    if mask.shop_player {
        table.add_shop_player_available(native.shop_player.is_some());
        if let Some(off) = shop_player_off {
            table.add_shop_player(off);
        }
    }
    if mask.main_make {
        table.add_main_make_available(native.main_make.is_some());
        if let Some(off) = main_make_off {
            table.add_main_make(off);
        }
    }
    if mask.reach {
        table.add_reach(reach_table_off.expect("mask checked"));
    }
    if mask.attacked_by_player {
        table.add_attacked_by_player(input.attacked_by_player);
    }
    if mask.self_target {
        table.add_self_target_kind(input.self_target_kind);
        table.add_self_target_index(input.self_target_index);
    }
    if mask.widgets {
        table.add_widgets(widgets_off.expect("mask checked"));
    }
    if mask.bank_selection {
        table.add_bank_selection_request_id(native.bank_selection.request_id);
        table.add_bank_selection_generation(native.bank_selection.generation);
        table.add_bank_selection_index(native.bank_selection.bank_index);
        table.add_bank_selection_kind(native.bank_selection.kind);
    }
    if let (true, Some(anim)) = (mask.self_anim, native.self_anim) {
        table.add_self_anim(anim);
    }
    if let (true, Some(generation)) = (
        mask.bank_snapshot_generation,
        native.bank_snapshot_generation,
    ) {
        table.add_bank_snapshot_generation(generation);
    }
    if mask.self_chat {
        table.add_self_chat(self_chat_off.expect("mask checked"));
    }
    if mask.hint_tile {
        let (x, z) = native.hint_tile.unwrap_or((-1, -1));
        table.add_hint_tile_x(x);
        table.add_hint_tile_z(z);
    }
    if mask.retaliate_controls {
        let (on, off) = native.retaliate_controls.unwrap_or((-1, -1));
        table.add_retaliate_on_com_id(on);
        table.add_retaliate_off_com_id(off);
    }
    if mask.quest_statuses {
        table.add_quest_statuses_available(native.quest_statuses.is_some());
        if let Some(off) = quest_statuses_off {
            table.add_quest_statuses(off);
        }
    }
    if mask.npc_boxes {
        table.add_npc_boxes_available(native.npc_boxes.is_some());
        if let Some(off) = npc_boxes_off {
            table.add_npc_boxes(off);
        }
    }
    if mask.bank_approaches {
        if let Some(off) = bank_approaches_off {
            table.add_bank_approaches(off);
        }
    }
    if mask.user_move_intent_seq {
        table.add_user_move_intent_seq(input.user_move_intent_seq);
    }
    if mask.walk_outcome {
        table.add_walk_outcome_seq(native.walk_outcome_seq);
        table.add_walk_outcome_generation(native.walk_outcome_generation);
        table.add_walk_outcome_failed(native.walk_outcome_failed);
        table.add_walk_outcome_x(native.walk_outcome_x);
        table.add_walk_outcome_z(native.walk_outcome_z);
        table.add_walk_outcome_level(native.walk_outcome_level);
        table.add_walk_outcome_radius(native.walk_outcome_radius);
        table.add_walk_outcome_allow_teleports(native.walk_outcome_allow_teleports);
        table.add_walk_outcome_request_id(native.walk_outcome_request_id);
        table.add_walk_outcome_blocked(native.walk_outcome_blocked);
        table.add_walk_outcome_no_path(native.walk_outcome_no_path);
        table.add_walk_remaining_request_id(native.walk_remaining_request_id);
        table.add_walk_remaining(native.walk_remaining);
        table.add_walk_outcome_cancel_reason(input.walk_outcome_cancel_reason.into());
        // the observed "no named short", so a clear is never omitted. Only a
        // caller that supplied no list at all omits the slot.
        if let Some(off) = walk_missing_carry_off {
            table.add_walk_missing_carry(off);
        }
    }
    if mask.route_inspect {
        let facts = &native.route_inspect;
        table.add_route_inspect_seq(facts.latest.seq);
        table.add_route_inspect_generation(facts.latest.generation);
        table.add_route_inspect_request_id(facts.latest.request_id);
        table.add_route_inspect_ok(facts.latest.ok);
        if let Some(off) = inspect_reason_off {
            table.add_route_inspect_reason(off);
        }
        table.add_route_inspect_bank_planned(facts.latest.bank_planned);
        table.add_route_inspect_ticks(facts.latest.ticks);
        if let Some(off) = inspect_terminal_off {
            table.add_route_inspect_terminal(off);
        }
        if let Some(off) = inspect_hops_off {
            table.add_route_inspect_hops(off);
        }
        table.add_route_inspect_prev_seq(facts.prev.seq);
        table.add_route_inspect_prev_generation(facts.prev.generation);
        table.add_route_inspect_prev_request_id(facts.prev.request_id);
        table.add_route_inspect_prev_ok(facts.prev.ok);
        if let Some(off) = inspect_prev_reason_off {
            table.add_route_inspect_prev_reason(off);
        }
        table.add_route_inspect_prev_bank_planned(facts.prev.bank_planned);
        table.add_route_inspect_prev_ticks(facts.prev.ticks);
        if let Some(off) = inspect_prev_terminal_off {
            table.add_route_inspect_prev_terminal(off);
        }
        if let Some(off) = inspect_prev_hops_off {
            table.add_route_inspect_prev_hops(off);
        }
        table.add_route_inspect_running_id(facts.running_id);
        table.add_route_inspect_pending_id(facts.pending_id);
        table.add_route_inspect_accepted_id(facts.accepted_id);
        table.add_route_inspect_replaced_id(facts.replaced_id);
        table.add_route_inspect_replaced_prev_id(facts.replaced_prev_id);
        table.add_route_inspect_refused_id(facts.refused_id);
        table.add_route_inspect_refused_id_2(facts.refused_id_2);
        table.add_route_inspect_refused_id_3(facts.refused_id_3);
        table.add_route_inspect_unobserved(facts.unobserved);
    }
    if mask.collision {
        if let Some(off) = collision_table_off {
            table.add_collision(off);
        }
    }
    if mask.main_modal_texts {
        if let Some(off) = main_modal_texts_off {
            table.add_main_modal_texts(off);
        }
    }
    if mask.client_adapter {
        if let Some(off) = client_adapter_off {
            table.add_client_adapter(off);
        }
    }
    // Both slots or neither: the generation is pushed only from the same
    // `Some` that produced the table, so no buffer can carry a generation
    // without a board (or a board without its generation).
    if let Some((off, generation)) = puzzle_board_slot {
        table.add_puzzle_board(off);
        table.add_puzzle_board_generation(generation);
    }
    if let Some(off) = api_progress_slot {
        table.add_api_progress(off);
    }
    if let Some((live, results, mirror_revokes_consumed)) = seat_page_slots {
        table.add_seat_live(live);
        table.add_seat_results(results);
        table.add_mirror_revokes_consumed(mirror_revokes_consumed);
    }
    if let Some(off) = projectiles_off {
        table.add_projectiles(off);
    }
    if mask.chat_page_fingerprint {
        table.add_chat_page_fingerprint(native.chat_page_fingerprint);
    }
    // A keyframe with no marks leaves the slot absent (no observation), so it
    // stays byte-identical to one from before the field. A delta writes the
    // value whenever it changed, an explicit 0 included.
    if mask.local_attack_marks && (native.local_attack_marks != 0 || !mask.keyframe) {
        table.add_local_attack_marks(native.local_attack_marks);
    }
    if let (true, Some(side)) = (mask.side_modal_id, native.side_modal_id) {
        table.add_side_modal_id(side);
    }
    if mask.local_player_motion {
        table.add_local_player_motion(local_player_motion_code(native.local_player_moving));
    }
    if mask.taking_damage {
        if let Some(taking_damage) = native.taking_damage {
            table.add_taking_damage(taking_damage);
        }
    }
    if let Some(off) = guardian_active_event_off {
        table.add_guardian_active_event(off);
    }
    if let Some(off) = door_crossing_table_off {
        table.add_door_crossing(off);
    }
    table.add_canvas_width(SNAPSHOT_CANVAS_W);
    table.add_canvas_height(SNAPSHOT_CANVAS_H);
    let root = table.finish();
    b.finish(root, None);
}
