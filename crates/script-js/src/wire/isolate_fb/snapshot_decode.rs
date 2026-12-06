//! Root-`Snapshot` decode, seat-page validation and `Snapshot` accessors.

use super::seat_page_validate::{
    validate_live_seat_rows, validate_seat_page_caps, validate_seat_result_rows, SeatIdAudit,
};
use super::*;

/// Decode `buf` as a root-`Snapshot` FlatBuffer after bounded verification.
pub fn decode_snapshot(buf: &[u8]) -> Result<Snapshot<'_>, String> {
    let snapshot = Snapshot::from_bytes(buf)?;
    validate_seat_snapshot(&snapshot)?;
    Ok(snapshot)
}

fn validate_seat_snapshot(snapshot: &Snapshot<'_>) -> Result<(), String> {
    let live = snapshot.seat_live();
    let results = snapshot.seat_results();
    if live.is_some() != results.is_some() {
        return Err("snapshot carries only one half of the seat page".into());
    }
    let (Some(live), Some(results)) = (live, results) else {
        return Ok(());
    };
    validate_seat_page_caps(live, results)?;
    let mut audit = SeatIdAudit::new();
    validate_live_seat_rows(live, &mut audit)?;
    validate_seat_result_rows(results, &mut audit)?;
    audit.check_unique()
}

impl<'a> Snapshot<'a> {
    pub fn from_bytes(buf: &'a [u8]) -> Result<Self, String> {
        let snapshot = root_as_snapshot_with_opts(&isolate_verify_opts(), buf)
            .map_err(|err: InvalidFlatbuffer| err.to_string())?;
        if snapshot.has_walk_outcome_cancel_reason()
            && !matches!(
                snapshot.walk_outcome_cancel_reason(),
                WalkCancelReason::None | WalkCancelReason::UserInput
            )
        {
            return Err("unknown walk outcome cancellation reason".to_string());
        }
        Ok(snapshot)
    }

    presence_methods! {
        has_tick => VT_TICK,
        has_here => VT_HERE,
        has_ingame => VT_INGAME,
        has_inv => VT_INV,
        has_inv_size => VT_INV_SIZE,
        has_stats => VT_STATS,
        has_booths => VT_BOOTHS,
        has_banks => VT_BANKS,
        has_bank => VT_BANK,
        has_bank_side => VT_BANK_SIDE,
        has_bank_open => VT_BANK_OPEN,
        has_bank_loaded => VT_BANK_LOADED,
        has_inv_ready => VT_INV_READY,
        has_bank_side_ready => VT_BANK_SIDE_READY,
        has_stats_ready => VT_STATS_READY,
        has_hold => VT_HOLD,
        has_ours => VT_OURS,
        has_npcs => VT_NPCS,
        has_locs => VT_LOCS,
        has_players => VT_PLAYERS,
        has_ground => VT_GROUND,
        has_equipment => VT_EQUIPMENT,
        has_chat_open => VT_CHAT_OPEN,
        has_chat_continue => VT_CHAT_CONTINUE,
        has_chat_text => VT_CHAT_TEXT,
        has_chat_options => VT_CHAT_OPTIONS,
        has_side_tab => VT_SIDE_TAB,
        has_varps => VT_VARPS,
        has_combat_styles => VT_COMBAT_STYLES,
        has_run_energy => VT_RUN_ENERGY,
        has_run_enabled => VT_RUN_ENABLED,
        has_retaliate_enabled => VT_RETALIATE_ENABLED,
        has_my_name => VT_MY_NAME,
        has_in_combat => VT_IN_COMBAT,
        has_animating => VT_ANIMATING,
        has_main_modal_id => VT_MAIN_MODAL_ID,
        has_chat_modal_id => VT_CHAT_MODAL_ID,
        has_make_products => VT_MAKE_PRODUCTS,
        has_side_tab_ifaces => VT_SIDE_TAB_IFACES,
        has_spell_buttons => VT_SPELL_BUTTONS,
        has_chat_lines => VT_CHAT_LINES,
        has_nearest_booth => VT_NEAREST_BOOTH,
        has_bank_note_on => VT_BANK_NOTE_ON,
        has_bank_note_off => VT_BANK_NOTE_OFF,
        has_scene_state => VT_SCENE_STATE,
        has_weight => VT_WEIGHT,
        has_camera_yaw => VT_CAMERA_YAW,
        has_camera_pitch => VT_CAMERA_PITCH,
        has_teleports_enabled => VT_TELEPORTS_ENABLED,
        has_self_slot => VT_SELF_SLOT,
        has_trade_offer_open => VT_TRADE_OFFER_OPEN,
        has_trade_confirm_open => VT_TRADE_CONFIRM_OPEN,
        has_trade_partner => VT_TRADE_PARTNER,
        has_trade_mine => VT_TRADE_MINE,
        has_trade_theirs => VT_TRADE_THEIRS,
        has_trade_side => VT_TRADE_SIDE,
        has_trade_accept_id => VT_TRADE_ACCEPT_ID,
        has_trade_decline_id => VT_TRADE_DECLINE_ID,
        has_shop_open => VT_SHOP_OPEN,
        has_shop_stock => VT_SHOP_STOCK,
        has_bank_generation => VT_BANK_GENERATION,
        has_count_dialog_open => VT_COUNT_DIALOG_OPEN,
        has_withdraw_x_result_seq => VT_WITHDRAW_X_RESULT_SEQ,
        has_withdraw_x_result => VT_WITHDRAW_X_RESULT,
        has_bank_op_result_seq => VT_BANK_OP_RESULT_SEQ,
        has_bank_op_result => VT_BANK_OP_RESULT,
        has_reach => VT_REACH,
        has_attacked_by_player => VT_ATTACKED_BY_PLAYER,
        has_widgets => VT_WIDGETS,
        has_self_chat => VT_SELF_CHAT,
        has_hint_tile_x => VT_HINT_TILE_X,
        has_hint_tile_z => VT_HINT_TILE_Z,
        has_retaliate_on_com_id => VT_RETALIATE_ON_COM_ID,
        has_retaliate_off_com_id => VT_RETALIATE_OFF_COM_ID,
        has_quest_statuses => VT_QUEST_STATUSES,
        has_quest_statuses_available => VT_QUEST_STATUSES_AVAILABLE,
        has_npc_boxes => VT_NPC_BOXES,
        has_npc_boxes_available => VT_NPC_BOXES_AVAILABLE,
        has_shop_player => VT_SHOP_PLAYER,
        has_shop_player_available => VT_SHOP_PLAYER_AVAILABLE,
        has_main_make => VT_MAIN_MAKE,
        has_main_make_available => VT_MAIN_MAKE_AVAILABLE,
        has_bank_approaches => VT_BANK_APPROACHES,
        has_user_move_intent_seq => VT_USER_MOVE_INTENT_SEQ,
        has_walk_outcome_cancel_reason => VT_WALK_OUTCOME_CANCEL_REASON,

        has_walk_outcome_seq => VT_WALK_OUTCOME_SEQ,
        has_walk_outcome_generation => VT_WALK_OUTCOME_GENERATION,
        has_walk_outcome_failed => VT_WALK_OUTCOME_FAILED,
        has_walk_outcome_x => VT_WALK_OUTCOME_X,
        has_walk_outcome_z => VT_WALK_OUTCOME_Z,
        has_walk_outcome_level => VT_WALK_OUTCOME_LEVEL,
        has_walk_outcome_radius => VT_WALK_OUTCOME_RADIUS,
        has_walk_outcome_allow_teleports => VT_WALK_OUTCOME_ALLOW_TELEPORTS,
        has_walk_outcome_request_id => VT_WALK_OUTCOME_REQUEST_ID,
        has_canvas_width => VT_CANVAS_WIDTH,
        has_canvas_height => VT_CANVAS_HEIGHT,
        has_combat_level => VT_COMBAT_LEVEL,
        has_route_inspect_seq => VT_ROUTE_INSPECT_SEQ,
        has_route_inspect_generation => VT_ROUTE_INSPECT_GENERATION,
        has_route_inspect_request_id => VT_ROUTE_INSPECT_REQUEST_ID,
        has_route_inspect_ok => VT_ROUTE_INSPECT_OK,
        has_route_inspect_reason => VT_ROUTE_INSPECT_REASON,
        has_route_inspect_bank_planned => VT_ROUTE_INSPECT_BANK_PLANNED,
        has_route_inspect_ticks => VT_ROUTE_INSPECT_TICKS,
        has_route_inspect_hops => VT_ROUTE_INSPECT_HOPS,
        has_route_inspect_prev_seq => VT_ROUTE_INSPECT_PREV_SEQ,
        has_route_inspect_prev_generation => VT_ROUTE_INSPECT_PREV_GENERATION,
        has_route_inspect_prev_request_id => VT_ROUTE_INSPECT_PREV_REQUEST_ID,
        has_route_inspect_prev_ok => VT_ROUTE_INSPECT_PREV_OK,
        has_route_inspect_prev_reason => VT_ROUTE_INSPECT_PREV_REASON,
        has_route_inspect_prev_bank_planned => VT_ROUTE_INSPECT_PREV_BANK_PLANNED,
        has_route_inspect_prev_ticks => VT_ROUTE_INSPECT_PREV_TICKS,
        has_route_inspect_prev_hops => VT_ROUTE_INSPECT_PREV_HOPS,
        has_route_inspect_running_id => VT_ROUTE_INSPECT_RUNNING_ID,
        has_route_inspect_pending_id => VT_ROUTE_INSPECT_PENDING_ID,
        has_route_inspect_accepted_id => VT_ROUTE_INSPECT_ACCEPTED_ID,
        has_route_inspect_replaced_id => VT_ROUTE_INSPECT_REPLACED_ID,
        has_route_inspect_replaced_prev_id => VT_ROUTE_INSPECT_REPLACED_PREV_ID,
        has_route_inspect_refused_id => VT_ROUTE_INSPECT_REFUSED_ID,
        has_route_inspect_refused_id_2 => VT_ROUTE_INSPECT_REFUSED_ID_2,
        has_route_inspect_refused_id_3 => VT_ROUTE_INSPECT_REFUSED_ID_3,
        has_route_inspect_unobserved => VT_ROUTE_INSPECT_UNOBSERVED,
        has_collision => VT_COLLISION,
        has_self_target_kind => VT_SELF_TARGET_KIND,
        has_self_target_index => VT_SELF_TARGET_INDEX,
        has_main_modal_texts => VT_MAIN_MODAL_TEXTS,
        has_puzzle_board => VT_PUZZLE_BOARD,
        has_puzzle_board_generation => VT_PUZZLE_BOARD_GENERATION,
        has_walk_missing_carry => VT_WALK_MISSING_CARRY,
        has_bank_selection_request_id => VT_BANK_SELECTION_REQUEST_ID,
        has_bank_selection_generation => VT_BANK_SELECTION_GENERATION,
        has_bank_selection_index => VT_BANK_SELECTION_INDEX,
        has_bank_selection_kind => VT_BANK_SELECTION_KIND,
        has_self_anim => VT_SELF_ANIM,
        has_walk_outcome_blocked => VT_WALK_OUTCOME_BLOCKED,
        has_walk_outcome_no_path => VT_WALK_OUTCOME_NO_PATH,
        has_walk_remaining_request_id => VT_WALK_REMAINING_REQUEST_ID,
        has_walk_remaining => VT_WALK_REMAINING,
        has_bank_snapshot_generation => VT_BANK_SNAPSHOT_GENERATION,
        has_api_progress => VT_API_PROGRESS,
        has_chat_page_fingerprint => VT_CHAT_PAGE_FINGERPRINT,
        has_local_attack_marks => VT_LOCAL_ATTACK_MARKS,
        has_side_modal_id => VT_SIDE_MODAL_ID,
        has_local_player_motion => VT_LOCAL_PLAYER_MOTION,
        has_guardian_active_event => VT_GUARDIAN_ACTIVE_EVENT,
    }

    pub fn bank_selection(&self) -> Option<BankSelectionInput> {
        self.has_bank_selection_request_id()
            .then(|| BankSelectionInput {
                request_id: self.bank_selection_request_id(),
                generation: self.bank_selection_generation(),
                bank_index: self.bank_selection_index(),
                kind: self.bank_selection_kind(),
            })
    }

    pub fn has_hint_tile(&self) -> bool {
        self.has_hint_tile_x() || self.has_hint_tile_z()
    }

    pub fn hint_tile(&self) -> Option<(i32, i32)> {
        let x = self.hint_tile_x();
        let z = self.hint_tile_z();
        (x >= 0 && z >= 0).then_some((x, z))
    }

    pub fn has_retaliate_controls(&self) -> bool {
        self.has_retaliate_on_com_id() || self.has_retaliate_off_com_id()
    }

    pub fn retaliate_controls(&self) -> Option<(i32, i32)> {
        let on = self.retaliate_on_com_id();
        let off = self.retaliate_off_com_id();
        (on >= 0 && off >= 0).then_some((on, off))
    }
}

impl Row<'_> {
    presence_methods! {
        has_component_id => VT_COMPONENT_ID,
        has_slot => VT_SLOT,
    }
}

impl Carry<'_> {
    presence_methods! {
        has_name => VT_NAME,
    }
}

impl Interact<'_> {
    presence_methods! {
        has_x => VT_X,
        has_z => VT_Z,
        has_level => VT_LEVEL,
    }
}

impl<'a> InteractBatch<'a> {
    pub fn from_bytes(buf: &'a [u8]) -> Result<Self, String> {
        root_with_opts::<Self>(&isolate_verify_opts(), buf)
            .map_err(|err: InvalidFlatbuffer| err.to_string())
    }
}
