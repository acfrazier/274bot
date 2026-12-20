use super::*;
use script::native::snapshot_source::{
    ChatLineInput, ChatOptionInput, CombatStyleInput, ItemRowInput, MakeButtonInput,
    MakeProductInput, PuzzleBoardInput, QuestStatusInput, WidgetTextInput,
};
use std::sync::{Arc, LazyLock};

static CHAT_OPTIONS: [ChatOptionInput<'static>; 1] = [ChatOptionInput {
    text: "Yes",
    com_id: 1,
}];
static COMBAT_STYLES: [CombatStyleInput<'static>; 1] = [CombatStyleInput {
    mode: 0,
    label: "Attack",
    component_id: 10,
}];
static SPELL_BUTTONS: [CombatStyleInput<'static>; 1] = [CombatStyleInput {
    mode: 1,
    label: "Magic",
    component_id: 11,
}];
static CHAT_LINES: [ChatLineInput<'static>; 1] = [ChatLineInput {
    seq: 7,
    text: "hi",
    type_: 2,
    username: Some("alice"),
}];
static WIDGETS: [WidgetTextInput<'static>; 1] = [WidgetTextInput {
    component_id: 42,
    text: "hp",
    item_count: -1,
}];
static BUTTONS: [MakeButtonInput; 1] = [MakeButtonInput { qty: 1, com_id: 3 }];
static MAKE_PRODUCTS: [MakeProductInput<'static>; 1] = [MakeProductInput {
    object_id: 5,
    name: "Sword",
    buttons: &BUTTONS,
}];
static QUEST_STATUSES: [QuestStatusInput<'static>; 1] = [QuestStatusInput {
    name: "Quest",
    status: "In progress",
    component_id: Some(9),
}];
static CARRY: [CarryInput<'static>; 1] = [CarryInput {
    id: 1,
    count: 2,
    name: Some("Rope"),
}];

static MODAL_STRINGS: LazyLock<Vec<String>> = LazyLock::new(|| vec!["line".to_string()]);
static EMPTY_BOARD_ITEMS: [ItemRowInput<'static>; 0] = [];

fn base_input<'a>() -> (SnapshotInput<'a>, NativeFactsInput<'a>) {
    let modal_strings: &'static [String] = &MODAL_STRINGS;
    let board_items: &'static [ItemRowInput<'static>] = &EMPTY_BOARD_ITEMS;
    let input = SnapshotInput {
        tick: 1,
        here: None,
        ingame: true,
        inv: &[],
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
        chat_options: &CHAT_OPTIONS,
        side_tab: 0,
        varps: &[],
        combat_styles: &COMBAT_STYLES,
        run_energy: 0,
        run_enabled: false,
        retaliate_enabled: false,
        my_name: None,
        in_combat: false,
        animating: false,
        main_modal_id: -1,
        chat_modal_id: -1,
        make_products: &MAKE_PRODUCTS,
        side_tab_ifaces: &[],
        spell_buttons: &SPELL_BUTTONS,
        chat_lines: &CHAT_LINES,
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
        widgets: &WIDGETS,
        user_move_intent_seq: 0,
        walk_outcome_cancel_reason: Default::default(),
    };
    let native = NativeFactsInput {
        quest_statuses: Some(&QUEST_STATUSES),
        main_modal_texts: Some(MainModalTextsInput {
            root: 3,
            texts: modal_strings,
        }),
        puzzle_board: Some(PuzzleBoardInput {
            component_id: 8,
            size: 0,
            items: board_items,
            generation: 4,
        }),
        walk_missing_carry: &CARRY,
        ..NativeFactsInput::default()
    };
    (input, native)
}

fn assert_all_reused(prev: &SnapshotFingerprint, next: &SnapshotFingerprint) {
    assert!(Arc::ptr_eq(&prev.chat_options, &next.chat_options));
    assert!(Arc::ptr_eq(&prev.chat_lines, &next.chat_lines));
    assert!(Arc::ptr_eq(&prev.widgets, &next.widgets));
    assert!(Arc::ptr_eq(
        prev.quest_statuses.as_ref().unwrap(),
        next.quest_statuses.as_ref().unwrap()
    ));
    assert!(Arc::ptr_eq(
        prev.main_modal_texts.as_ref().unwrap(),
        next.main_modal_texts.as_ref().unwrap()
    ));
    assert!(Arc::ptr_eq(&prev.combat_styles, &next.combat_styles));
    assert!(Arc::ptr_eq(&prev.spell_buttons, &next.spell_buttons));
    assert!(Arc::ptr_eq(
        prev.puzzle_board.as_ref().unwrap(),
        next.puzzle_board.as_ref().unwrap()
    ));
    assert!(Arc::ptr_eq(&prev.make_products, &next.make_products));
    assert!(Arc::ptr_eq(
        &prev.walk_missing_carry,
        &next.walk_missing_carry
    ));
    assert!(Arc::ptr_eq(&prev.route_inspect, &next.route_inspect));
    let mask = DeltaMask::changed(prev, next, false);
    assert!(
        !mask.chat_options
            && !mask.chat_lines
            && !mask.widgets
            && !mask.quest_statuses
            && !mask.main_modal_texts
    );
    assert!(
        !mask.combat_styles
            && !mask.spell_buttons
            && !mask.puzzle_board
            && !mask.make_products
            && !mask.route_inspect
            && !mask.walk_outcome
    );
}

#[test]
fn identical_ticks_reuse_all_arc_fields() {
    let (input, native) = base_input();
    let first = SnapshotFingerprint::from_input_with_native_reusing(None, &input, &native);
    let second = SnapshotFingerprint::from_input_with_native_reusing(Some(&first), &input, &native);
    assert_all_reused(&first, &second);
}

#[test]
fn single_element_mutation_rebuilds_only_that_field() {
    let (input, native) = base_input();
    let first = SnapshotFingerprint::from_input_with_native_reusing(None, &input, &native);
    let changed_options = [ChatOptionInput {
        text: "No",
        com_id: 1,
    }];
    let mut input2 = input;
    input2.chat_options = &changed_options;
    let second =
        SnapshotFingerprint::from_input_with_native_reusing(Some(&first), &input2, &native);
    assert!(!Arc::ptr_eq(&first.chat_options, &second.chat_options));
    assert!(DeltaMask::changed(&first, &second, false).chat_options);
    assert!(Arc::ptr_eq(&first.chat_lines, &second.chat_lines));
    assert!(Arc::ptr_eq(&first.combat_styles, &second.combat_styles));
    assert!(Arc::ptr_eq(&first.route_inspect, &second.route_inspect));
}
