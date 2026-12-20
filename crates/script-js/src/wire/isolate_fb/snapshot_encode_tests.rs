use super::*;
use script::surface::SnapshotWakeFlags;
use std::sync::Arc;

static INV: [ItemRowInput<'static>; 1] = [ItemRowInput {
    name: Some("Sword"),
    count: 1,
    id: 5,
    ops: &[],
    noted: false,
    cert: -1,
    component_id: -1,
    slot: 0,
}];

fn wake_input<'a>(inv: &'a [ItemRowInput<'a>]) -> SnapshotInput<'a> {
    SnapshotInput {
        tick: 1,
        here: None,
        ingame: true,
        inv,
        inv_size: 28,
        stats: &[],
        booths: &[],
        banks: &[],
        bank: &[],
        bank_side: &[],
        bank_open: false,
        bank_loaded: false,
        bank_generation: 0,
        count_dialog_open: false,
        withdraw_x_result_seq: 0,
        withdraw_x_result: false,
        bank_op_result_seq: 0,
        bank_op_result: false,
        hold: false,
        ours: false,
        npcs: &[],
        locs: &[],
        players: &[],
        ground: &[],
        equipment: &[],
        chat_open: false,
        chat_continue: false,
        chat_text: None,
        chat_options: &[],
        side_tab: 0,
        varps: &[],
        combat_styles: &[],
        run_energy: 0,
        run_enabled: false,
        retaliate_enabled: false,
        my_name: None,
        in_combat: false,
        animating: false,
        main_modal_id: -1,
        chat_modal_id: -1,
        make_products: &[],
        side_tab_ifaces: &[],
        spell_buttons: &[],
        chat_lines: &[],
        nearest_booth: None,
        bank_note_on: -1,
        bank_note_off: -1,
        scene_state: 2,
        weight: 0,
        combat_level: 0,
        camera_yaw: 0,
        camera_pitch: 0,
        teleports_enabled: false,
        self_slot: 0,
        trade_offer_open: false,
        trade_confirm_open: false,
        trade_partner: None,
        trade_mine: &[],
        trade_theirs: &[],
        trade_side: &[],
        trade_accept_id: -1,
        trade_decline_id: -1,
        shop_open: false,
        shop_stock: &[],
        reach: ReachViewInput::UNAVAILABLE,
        attacked_by_player: false,
        self_target_kind: 0,
        self_target_index: -1,
        widgets: &[],
        user_move_intent_seq: 0,
        walk_outcome_cancel_reason: Default::default(),
    }
}

#[test]
fn wake_preserve_inv_retains_last_inv_and_npc_boxes() {
    let mut buf = IsolateBuf::new();
    let native = NativeFactsInput::default();
    let (_, last) = buf.encode_snapshot_delta(None, &wake_input(&INV), false);
    let retained = Arc::clone(&last.inv);
    let mut next = last;
    let (bytes, fp) = buf.encode_snapshot_wake_with_native(
        Some(&mut next),
        &wake_input(&[]),
        native,
        SnapshotWakeFlags {
            force_banks: false,
            preserve_inv: true,
        },
    );
    assert!(!bytes.is_empty());
    assert!(Arc::ptr_eq(&retained, &fp.inv));
    assert_eq!(fp.inv_size, 28);
}
