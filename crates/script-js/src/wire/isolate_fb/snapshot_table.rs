//! Masked root-`Snapshot` table field adds, in the exact order the
//! monolithic encoder added them after the root table's start.

use super::snapshot_phases::{SnapshotChildren, SnapshotTable};
use super::*;

pub(super) fn add_table_all<'b>(
    table: &mut SnapshotTable<'b, '_>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &SnapshotChildren<'b>,
) {
    add_table_core_a(table, input, native, mask, children);
    add_table_core_b(table, input, native, mask, children);
    add_table_core_c(table, input, native, mask, children);
    add_table_chat_a(table, input, native, mask, children);
    add_table_chat_b(table, input, native, mask, children);
    add_table_banks(table, input, native, mask, children);
    add_table_trade_a(table, input, native, mask, children);
    add_table_trade_b(table, input, native, mask, children);
    add_table_modals_a(table, input, native, mask, children);
    add_table_modals_b(table, input, native, mask, children);
    add_table_walk(table, input, native, mask, children);
    add_table_route_a(table, input, native, mask, children);
    add_table_route_b(table, input, native, mask, children);
    add_table_native_a(table, input, native, mask, children);
    add_table_native_b(table, input, native, mask, children);
}

fn add_table_core_a<'b>(
    table: &mut SnapshotTable<'b, '_>,
    input: &SnapshotInput<'_>,
    _native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &SnapshotChildren<'b>,
) {
    if mask.here {
        if let Some(off) = children.here_off {
            table.add_here(off);
        }
    }
    if mask.ingame {
        table.add_ingame(input.ingame);
    }
    if mask.inv {
        table.add_inv(children.inv_off.expect("mask checked"));
    }
    if mask.inv_size {
        table.add_inv_size(input.inv_size);
    }
    if mask.stats {
        table.add_stats(children.stats_off.expect("mask checked"));
    }
    if mask.booths {
        table.add_booths(children.booths_off.expect("mask checked"));
    }
    if mask.nearest_booth {
        if let Some(off) = children.nearest_booth_table_off {
            table.add_nearest_booth(off);
        }
    }
    if mask.banks {
        table.add_banks(children.banks_off.expect("mask checked"));
    }
}

fn add_table_core_b<'b>(
    table: &mut SnapshotTable<'b, '_>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &SnapshotChildren<'b>,
) {
    if mask.bank {
        table.add_bank(children.bank_off.expect("mask checked"));
    }
    if mask.bank_side {
        table.add_bank_side(children.bank_side_off.expect("mask checked"));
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
}

fn add_table_core_c<'b>(
    table: &mut SnapshotTable<'b, '_>,
    input: &SnapshotInput<'_>,
    _native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &SnapshotChildren<'b>,
) {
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
        table.add_npcs(children.npcs_off.expect("mask checked"));
    }
    if mask.locs {
        table.add_locs(children.locs_off.expect("mask checked"));
    }
    if mask.players {
        table.add_players(children.players_off.expect("mask checked"));
    }
    if mask.ground {
        table.add_ground(children.ground_off.expect("mask checked"));
    }
    if mask.equipment {
        table.add_equipment(children.equipment_off.expect("mask checked"));
    }
}

fn add_table_chat_a<'b>(
    table: &mut SnapshotTable<'b, '_>,
    input: &SnapshotInput<'_>,
    _native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &SnapshotChildren<'b>,
) {
    if mask.chat_open {
        table.add_chat_open(input.chat_open);
    }
    if mask.chat_continue {
        table.add_chat_continue(input.chat_continue);
    }
    if mask.chat_text {
        table.add_chat_text(children.chat_text_off.expect("mask checked"));
    }
    if mask.chat_options {
        table.add_chat_options(children.chat_options_off.expect("mask checked"));
    }
    if mask.side_tab {
        table.add_side_tab(input.side_tab);
    }
    if mask.varps {
        table.add_varps(children.varps_off.expect("mask checked"));
    }
    if mask.combat_styles {
        table.add_combat_styles(children.combat_styles_off.expect("mask checked"));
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
}

fn add_table_chat_b<'b>(
    table: &mut SnapshotTable<'b, '_>,
    input: &SnapshotInput<'_>,
    _native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &SnapshotChildren<'b>,
) {
    if mask.my_name {
        table.add_my_name(children.my_name_off.expect("mask checked"));
    }
    if mask.in_combat {
        table.add_in_combat(input.in_combat);
    }
    if mask.animating {
        table.add_animating(input.animating);
    }
    if let Some(main_modal_id) = children.main_modal_id_slot {
        table.add_main_modal_id(main_modal_id);
    }
    if mask.chat_modal_id {
        table.add_chat_modal_id(input.chat_modal_id);
    }
    if mask.make_products {
        table.add_make_products(children.make_products_off.expect("mask checked"));
    }
    if mask.side_tab_ifaces {
        table.add_side_tab_ifaces(children.side_tab_ifaces_off.expect("mask checked"));
    }
    if mask.spell_buttons {
        table.add_spell_buttons(children.spell_buttons_off.expect("mask checked"));
    }
    if mask.chat_lines {
        table.add_chat_lines(children.chat_lines_off.expect("mask checked"));
    }
}

fn add_table_banks<'b>(
    table: &mut SnapshotTable<'b, '_>,
    input: &SnapshotInput<'_>,
    _native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    _children: &SnapshotChildren<'b>,
) {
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
}

fn add_table_trade_a<'b>(
    table: &mut SnapshotTable<'b, '_>,
    input: &SnapshotInput<'_>,
    _native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &SnapshotChildren<'b>,
) {
    if mask.trade_offer_open {
        table.add_trade_offer_open(input.trade_offer_open);
    }
    if mask.trade_confirm_open {
        table.add_trade_confirm_open(input.trade_confirm_open);
    }
    if mask.trade_partner {
        table.add_trade_partner(children.trade_partner_off.expect("mask checked"));
    }
    if mask.trade_mine {
        table.add_trade_mine(children.trade_mine_off.expect("mask checked"));
    }
    if mask.trade_theirs {
        table.add_trade_theirs(children.trade_theirs_off.expect("mask checked"));
    }
    if mask.trade_side {
        table.add_trade_side(children.trade_side_off.expect("mask checked"));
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
        table.add_shop_stock(children.shop_stock_off.expect("mask checked"));
    }
}

fn add_table_trade_b<'b>(
    table: &mut SnapshotTable<'b, '_>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &SnapshotChildren<'b>,
) {
    if mask.shop_player {
        table.add_shop_player_available(native.shop_player.is_some());
        if let Some(off) = children.shop_player_off {
            table.add_shop_player(off);
        }
    }
    if mask.main_make {
        table.add_main_make_available(native.main_make.is_some());
        if let Some(off) = children.main_make_off {
            table.add_main_make(off);
        }
    }
    if mask.reach {
        table.add_reach(children.reach_table_off.expect("mask checked"));
    }
    if mask.attacked_by_player {
        table.add_attacked_by_player(input.attacked_by_player);
    }
    if mask.self_target {
        table.add_self_target_kind(input.self_target_kind);
        table.add_self_target_index(input.self_target_index);
    }
    if mask.widgets {
        table.add_widgets(children.widgets_off.expect("mask checked"));
    }
}

fn add_table_modals_a<'b>(
    table: &mut SnapshotTable<'b, '_>,
    _input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &SnapshotChildren<'b>,
) {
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
        table.add_self_chat(children.self_chat_off.expect("mask checked"));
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
}

fn add_table_modals_b<'b>(
    table: &mut SnapshotTable<'b, '_>,
    _input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &SnapshotChildren<'b>,
) {
    if mask.quest_statuses {
        table.add_quest_statuses_available(native.quest_statuses.is_some());
        if let Some(off) = children.quest_statuses_off {
            table.add_quest_statuses(off);
        }
    }
    if mask.npc_boxes {
        table.add_npc_boxes_available(native.npc_boxes.is_some());
        if let Some(off) = children.npc_boxes_off {
            table.add_npc_boxes(off);
        }
    }
    if mask.bank_approaches {
        if let Some(off) = children.bank_approaches_off {
            table.add_bank_approaches(off);
        }
    }
}

fn add_table_walk<'b>(
    table: &mut SnapshotTable<'b, '_>,
    input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &SnapshotChildren<'b>,
) {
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
        if let Some(off) = children.walk_missing_carry_off {
            table.add_walk_missing_carry(off);
        }
    }
}

fn add_table_route_a<'b>(
    table: &mut SnapshotTable<'b, '_>,
    _input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &SnapshotChildren<'b>,
) {
    if mask.route_inspect {
        let facts = &native.route_inspect;
        table.add_route_inspect_seq(facts.latest.seq);
        table.add_route_inspect_generation(facts.latest.generation);
        table.add_route_inspect_request_id(facts.latest.request_id);
        table.add_route_inspect_ok(facts.latest.ok);
        if let Some(off) = children.inspect_reason_off {
            table.add_route_inspect_reason(off);
        }
        table.add_route_inspect_bank_planned(facts.latest.bank_planned);
        table.add_route_inspect_ticks(facts.latest.ticks);
        if let Some(off) = children.inspect_terminal_off {
            table.add_route_inspect_terminal(off);
        }
        if let Some(off) = children.inspect_hops_off {
            table.add_route_inspect_hops(off);
        }
    }
}

fn add_table_route_b<'b>(
    table: &mut SnapshotTable<'b, '_>,
    _input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &SnapshotChildren<'b>,
) {
    if mask.route_inspect {
        let facts = &native.route_inspect;
        table.add_route_inspect_prev_seq(facts.prev.seq);
        table.add_route_inspect_prev_generation(facts.prev.generation);
        table.add_route_inspect_prev_request_id(facts.prev.request_id);
        table.add_route_inspect_prev_ok(facts.prev.ok);
        if let Some(off) = children.inspect_prev_reason_off {
            table.add_route_inspect_prev_reason(off);
        }
        table.add_route_inspect_prev_bank_planned(facts.prev.bank_planned);
        table.add_route_inspect_prev_ticks(facts.prev.ticks);
        if let Some(off) = children.inspect_prev_terminal_off {
            table.add_route_inspect_prev_terminal(off);
        }
        if let Some(off) = children.inspect_prev_hops_off {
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
        if let Some(off) = children.collision_table_off {
            table.add_collision(off);
        }
    }
}

fn add_table_native_a<'b>(
    table: &mut SnapshotTable<'b, '_>,
    _input: &SnapshotInput<'_>,
    _native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &SnapshotChildren<'b>,
) {
    if mask.main_modal_texts {
        if let Some(off) = children.main_modal_texts_off {
            table.add_main_modal_texts(off);
        }
    }
    if mask.client_adapter {
        if let Some(off) = children.client_adapter_off {
            table.add_client_adapter(off);
        }
    }
    // Both slots or neither: the generation is pushed only from the same
    // `Some` that produced the table, so no buffer can carry a generation
    // without a board (or a board without its generation).
    if let Some((off, generation)) = children.puzzle_board_slot {
        table.add_puzzle_board(off);
        table.add_puzzle_board_generation(generation);
    }
    if let Some(off) = children.api_progress_slot {
        table.add_api_progress(off);
    }
    if let Some((live, results, mirror_revokes_consumed)) = children.seat_page_slots {
        table.add_seat_live(live);
        table.add_seat_results(results);
        table.add_mirror_revokes_consumed(mirror_revokes_consumed);
    }
    if let Some(off) = children.projectiles_off {
        table.add_projectiles(off);
    }
}

fn add_table_native_b<'b>(
    table: &mut SnapshotTable<'b, '_>,
    _input: &SnapshotInput<'_>,
    native: &NativeFactsInput<'_>,
    mask: &DeltaMask,
    children: &SnapshotChildren<'b>,
) {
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
    if let Some(off) = children.guardian_active_event_off {
        table.add_guardian_active_event(off);
    }
    if let Some(off) = children.door_crossing_table_off {
        table.add_door_crossing(off);
    }
}
