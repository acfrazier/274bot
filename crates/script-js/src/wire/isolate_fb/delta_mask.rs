//! `DeltaMask`: which snapshot fields a delta post carries.

use super::*;

/// Which snapshot fields a delta carries. `tick` is always carried; every
/// other field only when it changed vs the last post (or on the keyframe —
/// first post / isolate spawn). `force_banks` re-includes the packed banks
/// when the `NavWorld` identity changed even though the stand list is
/// byte-identical.
#[derive(Clone, Copy, Default)]
pub struct DeltaMask {
    pub here: bool,
    pub ingame: bool,
    pub inv: bool,
    pub inv_size: bool,
    pub stats: bool,
    pub booths: bool,
    pub nearest_booth: bool,
    pub banks: bool,
    pub bank: bool,
    pub bank_side: bool,
    pub bank_open: bool,
    pub bank_loaded: bool,
    pub inv_ready: bool,
    pub stats_ready: bool,
    pub bank_side_ready: bool,
    pub bank_generation: bool,
    pub count_dialog_open: bool,
    pub withdraw_x_result_seq: bool,
    pub withdraw_x_result: bool,
    pub bank_op_result_seq: bool,
    pub bank_op_result: bool,
    pub hold: bool,
    pub ours: bool,
    pub npcs: bool,
    pub locs: bool,
    pub projectiles: bool,
    pub players: bool,
    pub ground: bool,
    pub equipment: bool,
    pub chat_open: bool,
    pub chat_continue: bool,
    pub chat_text: bool,
    pub chat_options: bool,
    pub side_tab: bool,
    pub varps: bool,
    pub combat_styles: bool,
    pub run_energy: bool,
    pub run_enabled: bool,
    pub retaliate_enabled: bool,
    pub my_name: bool,
    pub in_combat: bool,
    pub animating: bool,
    pub main_modal_id: bool,
    pub chat_modal_id: bool,
    pub make_products: bool,
    pub side_tab_ifaces: bool,
    pub spell_buttons: bool,
    pub chat_lines: bool,
    pub bank_note_on: bool,
    pub bank_note_off: bool,
    pub scene_state: bool,
    pub weight: bool,
    pub combat_level: bool,
    pub camera_yaw: bool,
    pub camera_pitch: bool,
    pub teleports_enabled: bool,
    pub self_slot: bool,
    pub trade_offer_open: bool,
    pub trade_confirm_open: bool,
    pub trade_partner: bool,
    pub trade_mine: bool,
    pub trade_theirs: bool,
    pub trade_side: bool,
    pub trade_accept_id: bool,
    pub trade_decline_id: bool,
    pub shop_open: bool,
    pub shop_stock: bool,
    pub shop_player: bool,
    pub main_make: bool,
    pub reach: bool,
    pub attacked_by_player: bool,
    pub self_target: bool,
    pub widgets: bool,
    pub self_chat: bool,
    pub hint_tile: bool,
    pub retaliate_controls: bool,
    pub quest_statuses: bool,
    pub npc_boxes: bool,
    pub bank_approaches: bool,
    pub user_move_intent_seq: bool,
    pub walk_outcome: bool,
    pub door_crossing: bool,
    pub route_inspect: bool,
    pub collision: bool,
    /// One bit for the `MainModalTexts` pair: `(root, texts)` changes
    /// together so a buffer can never carry lines from one root beside
    /// another root's id. When set, slot 248 and slot 68 post in the same
    /// buffer.
    pub main_modal_texts: bool,
    pub client_adapter: bool,
    /// One bit for the whole board family (identity, size, rows AND
    /// generation): when set, slot 250 and slot 252 post in the same
    /// buffer. Never set for the generation alone — the generation is not
    /// a field of its own.
    pub puzzle_board: bool,
    pub bank_selection: bool,
    /// The local player's animation id; written only when supplied.
    pub self_anim: bool,
    /// Slot 286, independent of animation and user movement intent.
    pub local_player_motion: bool,
    pub bank_snapshot_generation: bool,
    /// A progress page is replaced by the next request or cleared on teardown.
    pub api_progress: bool,
    pub chat_page_fingerprint: bool,
    pub local_attack_marks: bool,
    /// The mask is the keyframe's ([`DeltaMask::all`]), not a delta's.
    pub keyframe: bool,
    /// The side modal root; written only when supplied.
    pub side_modal_id: bool,
    /// One bit for the seat live and retained-result pages, posted together.
    pub seat_page: bool,
    pub taking_damage: bool,
    /// The guardian-owned or currently handled event. Empty clears it.
    pub guardian_active_event: bool,
}

impl DeltaMask {
    /// Every field: the full (keyframe) snapshot.
    pub(super) fn all() -> DeltaMask {
        DeltaMask {
            keyframe: true,
            here: true,
            ingame: true,
            inv: true,
            inv_size: true,
            stats: true,
            booths: true,
            nearest_booth: true,
            banks: true,
            bank: true,
            bank_side: true,
            bank_open: true,
            bank_loaded: true,
            inv_ready: true,
            stats_ready: true,
            bank_side_ready: true,
            bank_generation: true,
            count_dialog_open: true,
            withdraw_x_result_seq: true,
            withdraw_x_result: true,
            bank_op_result_seq: true,
            bank_op_result: true,
            hold: true,
            ours: true,
            npcs: true,
            locs: true,
            players: true,
            ground: true,
            equipment: true,
            projectiles: true,
            chat_open: true,
            chat_continue: true,
            chat_text: true,
            chat_options: true,
            side_tab: true,
            varps: true,
            combat_styles: true,
            run_energy: true,
            run_enabled: true,
            retaliate_enabled: true,
            my_name: true,
            in_combat: true,
            animating: true,
            main_modal_id: true,
            chat_modal_id: true,
            make_products: true,
            side_tab_ifaces: true,
            spell_buttons: true,
            chat_lines: true,
            bank_note_on: true,
            bank_note_off: true,
            scene_state: true,
            weight: true,
            combat_level: true,
            camera_yaw: true,
            camera_pitch: true,
            teleports_enabled: true,
            self_slot: true,
            trade_offer_open: true,
            trade_confirm_open: true,
            trade_partner: true,
            trade_mine: true,
            trade_theirs: true,
            trade_side: true,
            trade_accept_id: true,
            trade_decline_id: true,
            shop_open: true,
            shop_stock: true,
            shop_player: true,
            main_make: true,
            reach: true,
            attacked_by_player: true,
            self_target: true,
            widgets: true,
            self_chat: true,
            hint_tile: true,
            retaliate_controls: true,
            quest_statuses: true,
            npc_boxes: true,
            bank_approaches: true,
            user_move_intent_seq: true,
            walk_outcome: true,
            door_crossing: true,
            route_inspect: true,
            collision: true,
            main_modal_texts: true,
            client_adapter: true,
            puzzle_board: true,
            bank_selection: true,
            self_anim: true,
            local_player_motion: true,
            bank_snapshot_generation: true,
            api_progress: true,
            chat_page_fingerprint: true,
            local_attack_marks: true,
            side_modal_id: true,
            seat_page: true,
            taking_damage: true,
            guardian_active_event: true,
        }
    }

    /// The fields that differ from `last` (all when there is no last post
    /// — a keyframe). Packed banks are additionally forced by
    /// `force_banks` (a `NavWorld` identity change the list alone cannot
    /// see).
    pub(super) fn changed(
        last: &SnapshotFingerprint,
        next: &SnapshotFingerprint,
        force_banks: bool,
    ) -> DeltaMask {
        DeltaMask {
            keyframe: false,
            here: next.here != last.here,
            ingame: next.ingame != last.ingame,
            inv: !Arc::ptr_eq(&next.inv, &last.inv) && next.inv != last.inv,
            inv_size: next.inv_size != last.inv_size,
            stats: !Arc::ptr_eq(&next.stats, &last.stats) && next.stats != last.stats,
            booths: next.booths != last.booths,
            nearest_booth: next.nearest_booth != last.nearest_booth,
            banks: force_banks
                || (!Arc::ptr_eq(&next.banks, &last.banks) && next.banks != last.banks),
            bank: !Arc::ptr_eq(&next.bank, &last.bank) && next.bank != last.bank,
            bank_side: !Arc::ptr_eq(&next.bank_side, &last.bank_side)
                && next.bank_side != last.bank_side,
            bank_open: next.bank_open != last.bank_open,
            bank_loaded: next.bank_loaded != last.bank_loaded,
            inv_ready: next.inv_ready != last.inv_ready,
            stats_ready: next.stats_ready != last.stats_ready,
            bank_side_ready: next.bank_side_ready != last.bank_side_ready,
            bank_generation: next.bank_generation != last.bank_generation,
            count_dialog_open: next.count_dialog_open != last.count_dialog_open,
            withdraw_x_result_seq: next.withdraw_x_result_seq != last.withdraw_x_result_seq,
            withdraw_x_result: next.withdraw_x_result != last.withdraw_x_result,
            bank_op_result_seq: next.bank_op_result_seq != last.bank_op_result_seq,
            bank_op_result: next.bank_op_result != last.bank_op_result,
            // SAFETY: re-post hold every tick (SEC-004) so JS cannot clear
            // the host hold in onPaint and unfreeze loop().
            hold: true,
            ours: next.ours != last.ours,
            npcs: !Arc::ptr_eq(&next.npcs, &last.npcs) && next.npcs != last.npcs,
            locs: !Arc::ptr_eq(&next.locs, &last.locs) && next.locs != last.locs,
            projectiles: next.projectiles != last.projectiles,
            players: !Arc::ptr_eq(&next.players, &last.players) && next.players != last.players,
            ground: !Arc::ptr_eq(&next.ground, &last.ground) && next.ground != last.ground,
            equipment: !Arc::ptr_eq(&next.equipment, &last.equipment)
                && next.equipment != last.equipment,
            chat_open: next.chat_open != last.chat_open,
            chat_continue: next.chat_continue != last.chat_continue,
            chat_text: next.chat_text != last.chat_text,
            chat_options: !Arc::ptr_eq(&next.chat_options, &last.chat_options)
                && next.chat_options != last.chat_options,
            side_tab: next.side_tab != last.side_tab,
            varps: !Arc::ptr_eq(&next.varps, &last.varps) && next.varps != last.varps,
            combat_styles: !Arc::ptr_eq(&next.combat_styles, &last.combat_styles)
                && next.combat_styles != last.combat_styles,
            run_energy: next.run_energy != last.run_energy,
            run_enabled: next.run_enabled != last.run_enabled,
            retaliate_enabled: next.retaliate_enabled != last.retaliate_enabled,
            my_name: next.my_name != last.my_name,
            in_combat: next.in_combat != last.in_combat,
            animating: next.animating != last.animating,
            main_modal_id: next.main_modal_id != last.main_modal_id,
            chat_modal_id: next.chat_modal_id != last.chat_modal_id,
            make_products: !Arc::ptr_eq(&next.make_products, &last.make_products)
                && next.make_products != last.make_products,
            side_tab_ifaces: next.side_tab_ifaces != last.side_tab_ifaces,
            spell_buttons: !Arc::ptr_eq(&next.spell_buttons, &last.spell_buttons)
                && next.spell_buttons != last.spell_buttons,
            chat_lines: !Arc::ptr_eq(&next.chat_lines, &last.chat_lines)
                && next.chat_lines != last.chat_lines,
            bank_note_on: next.bank_note_on != last.bank_note_on,
            bank_note_off: next.bank_note_off != last.bank_note_off,
            scene_state: next.scene_state != last.scene_state,
            weight: next.weight != last.weight,
            combat_level: next.combat_level != last.combat_level,
            camera_yaw: next.camera_yaw != last.camera_yaw,
            camera_pitch: next.camera_pitch != last.camera_pitch,
            teleports_enabled: next.teleports_enabled != last.teleports_enabled,
            self_slot: next.self_slot != last.self_slot,
            trade_offer_open: next.trade_offer_open != last.trade_offer_open,
            trade_confirm_open: next.trade_confirm_open != last.trade_confirm_open,
            trade_partner: next.trade_partner != last.trade_partner,
            trade_mine: !Arc::ptr_eq(&next.trade_mine, &last.trade_mine)
                && next.trade_mine != last.trade_mine,
            trade_theirs: !Arc::ptr_eq(&next.trade_theirs, &last.trade_theirs)
                && next.trade_theirs != last.trade_theirs,
            trade_side: !Arc::ptr_eq(&next.trade_side, &last.trade_side)
                && next.trade_side != last.trade_side,
            trade_accept_id: next.trade_accept_id != last.trade_accept_id,
            trade_decline_id: next.trade_decline_id != last.trade_decline_id,
            shop_open: next.shop_open != last.shop_open,
            shop_stock: !Arc::ptr_eq(&next.shop_stock, &last.shop_stock)
                && next.shop_stock != last.shop_stock,
            shop_player: match (&next.shop_player, &last.shop_player) {
                (Some(a), Some(b)) => !Arc::ptr_eq(a, b) && a != b,
                (None, None) => false,
                _ => true,
            },
            main_make: match (&next.main_make, &last.main_make) {
                (Some(a), Some(b)) => !Arc::ptr_eq(a, b) && a != b,
                (None, None) => false,
                _ => true,
            },
            reach: next.reach != last.reach,
            attacked_by_player: next.attacked_by_player != last.attacked_by_player,
            self_target: next.self_target_kind != last.self_target_kind
                || next.self_target_index != last.self_target_index,
            widgets: !Arc::ptr_eq(&next.widgets, &last.widgets) && next.widgets != last.widgets,
            self_chat: next.self_chat != last.self_chat,
            hint_tile: next.hint_tile != last.hint_tile,
            retaliate_controls: next.retaliate_controls != last.retaliate_controls,
            quest_statuses: match (&next.quest_statuses, &last.quest_statuses) {
                (Some(a), Some(b)) => !Arc::ptr_eq(a, b) && a != b,
                (None, None) => false,
                _ => true,
            },
            npc_boxes: next.npc_boxes != last.npc_boxes,
            bank_approaches: next.bank_approaches != last.bank_approaches,
            user_move_intent_seq: next.user_move_intent_seq != last.user_move_intent_seq,
            walk_outcome: next.walk_outcome_seq != last.walk_outcome_seq
                || next.walk_outcome_generation != last.walk_outcome_generation
                || next.walk_outcome_failed != last.walk_outcome_failed
                || next.walk_outcome_x != last.walk_outcome_x
                || next.walk_outcome_z != last.walk_outcome_z
                || next.walk_outcome_level != last.walk_outcome_level
                || next.walk_outcome_radius != last.walk_outcome_radius
                || next.walk_outcome_allow_teleports != last.walk_outcome_allow_teleports
                || next.walk_outcome_request_id != last.walk_outcome_request_id
                || next.walk_outcome_blocked != last.walk_outcome_blocked
                || next.walk_outcome_no_path != last.walk_outcome_no_path
                || next.walk_remaining_request_id != last.walk_remaining_request_id
                || next.walk_remaining != last.walk_remaining
                || next.walk_outcome_cancel_reason != last.walk_outcome_cancel_reason
                || (!Arc::ptr_eq(&next.walk_missing_carry, &last.walk_missing_carry)
                    && next.walk_missing_carry != last.walk_missing_carry),
            door_crossing: next.door_crossing != last.door_crossing,
            route_inspect: !Arc::ptr_eq(&next.route_inspect, &last.route_inspect)
                && next.route_inspect != last.route_inspect,
            collision: next.collision != last.collision,
            main_modal_texts: match (&next.main_modal_texts, &last.main_modal_texts) {
                (Some(a), Some(b)) => !Arc::ptr_eq(a, b) && a != b,
                (None, None) => false,
                _ => true,
            },
            client_adapter: match (&next.client_adapter, &last.client_adapter) {
                (Some(a), Some(b)) => !Arc::ptr_eq(a, b) && a != b,
                (None, None) => false,
                _ => true,
            },
            puzzle_board: match (&next.puzzle_board, &last.puzzle_board) {
                (Some(a), Some(b)) => !Arc::ptr_eq(a, b) && a != b,
                (None, None) => false,
                _ => true,
            },
            bank_selection: next.bank_selection != last.bank_selection,
            self_anim: next.self_anim != last.self_anim,
            local_player_motion: next.local_player_motion != last.local_player_motion,
            bank_snapshot_generation: next.bank_snapshot_generation
                != last.bank_snapshot_generation,
            api_progress: next.api_progress.is_some() && next.api_progress != last.api_progress,
            chat_page_fingerprint: next.chat_page_fingerprint != last.chat_page_fingerprint,
            local_attack_marks: next.local_attack_marks != last.local_attack_marks,
            side_modal_id: next.side_modal_id != last.side_modal_id,
            seat_page: match (&next.seat_page, &last.seat_page) {
                (Some(a), Some(b)) => !Arc::ptr_eq(a, b) && a != b,
                (None, None) => false,
                _ => true,
            },
            taking_damage: next.taking_damage != last.taking_damage,
            guardian_active_event: next.guardian_active_event != last.guardian_active_event,
        }
    }
    /// Whether this delta carries an actual evidence change. The tick and
    /// unchanged forced `hold`/`banks` retransmissions do not advance it.
    pub(super) fn has_evidence_change(
        &self,
        last: &SnapshotFingerprint,
        next: &SnapshotFingerprint,
    ) -> bool {
        self.here
            || self.ingame
            || self.inv
            || self.inv_size
            || self.stats
            || self.booths
            || self.nearest_booth
            || self.bank
            || self.bank_side
            || self.bank_open
            || self.bank_loaded
            || self.inv_ready
            || self.stats_ready
            || self.bank_side_ready
            || self.bank_generation
            || self.count_dialog_open
            || self.withdraw_x_result_seq
            || self.withdraw_x_result
            || self.bank_op_result_seq
            || self.bank_op_result
            || self.ours
            || self.npcs
            || self.locs
            || self.projectiles
            || self.players
            || self.ground
            || self.equipment
            || self.chat_open
            || self.chat_continue
            || self.chat_text
            || self.chat_options
            || self.side_tab
            || self.varps
            || self.combat_styles
            || self.run_energy
            || self.run_enabled
            || self.retaliate_enabled
            || self.my_name
            || self.in_combat
            || self.animating
            || self.main_modal_id
            || self.chat_modal_id
            || self.make_products
            || self.side_tab_ifaces
            || self.spell_buttons
            || self.chat_lines
            || self.bank_note_on
            || self.bank_note_off
            || self.scene_state
            || self.weight
            || self.combat_level
            || self.camera_yaw
            || self.camera_pitch
            || self.teleports_enabled
            || self.self_slot
            || self.trade_offer_open
            || self.trade_confirm_open
            || self.trade_partner
            || self.trade_mine
            || self.trade_theirs
            || self.trade_side
            || self.trade_accept_id
            || self.trade_decline_id
            || self.shop_open
            || self.shop_stock
            || self.shop_player
            || self.main_make
            || self.reach
            || self.attacked_by_player
            || self.self_target
            || self.widgets
            || self.self_chat
            || self.hint_tile
            || self.retaliate_controls
            || self.quest_statuses
            || self.npc_boxes
            || self.bank_approaches
            || self.user_move_intent_seq
            || self.walk_outcome
            || self.door_crossing
            || self.route_inspect
            || self.collision
            || self.main_modal_texts
            || self.client_adapter
            || self.puzzle_board
            || self.bank_selection
            || self.self_anim
            || self.local_player_motion
            || self.bank_snapshot_generation
            || self.api_progress
            || self.chat_page_fingerprint
            || self.local_attack_marks
            || self.side_modal_id
            || self.seat_page
            || self.guardian_active_event
            || (self.banks && next.banks != last.banks)
            || (self.hold && next.hold != last.hold)
            || self.taking_damage
    }
}
