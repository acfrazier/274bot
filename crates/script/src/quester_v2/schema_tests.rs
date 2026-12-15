use crate::quester_v2::registry::{bundled_quest, bundled_quest_list};
use crate::quester_v2::schema::QuestSequence;
use crate::quester_v2::ui_state::{
    clear_ui_state, publish_ui_state, read_ui_state, QuesterUiSnapshot,
};
use client::io::ClientRevision;

#[test]
fn bundled_pilot_quests_parse_and_compile_preflight_cleanly() {
    let list = bundled_quest_list();
    assert!(list.iter().any(|(id, _)| id == "cook"));
    assert!(list.iter().any(|(id, _)| id == "hunt"));

    let cook = bundled_quest("cook").expect("cook bundled");
    assert_eq!(cook.complete, 2);
    assert_eq!(cook.sequences.len(), 2);

    let hunt = bundled_quest("hunt").expect("hunt bundled");
    assert_eq!(hunt.complete, 4);
    assert!(hunt.extra_coins >= 60);

    if let Ok(data) = api::game_data::for_revision(ClientRevision::R289) {
        let cook_spec = cook.to_preflight_spec(&data);
        assert_eq!(cook_spec.items.len(), 3);
        let hunt_spec = hunt.to_preflight_spec(&data);
        assert!(!hunt_spec.items.is_empty());
    }
}

#[test]
fn stage_sequence_matching_supports_exact_and_range() {
    let exact = QuestSequence {
        stage: 2,
        stage_max: None,
        comment: None,
        steps: Vec::new(),
    };
    assert!(exact.matches_stage(2));
    assert!(!exact.matches_stage(1));
    assert!(!exact.matches_stage(3));

    let range = QuestSequence {
        stage: 3,
        stage_max: Some(6),
        comment: None,
        steps: Vec::new(),
    };
    assert!(!range.matches_stage(2));
    assert!(range.matches_stage(3));
    assert!(range.matches_stage(5));
    assert!(range.matches_stage(6));
    assert!(!range.matches_stage(7));
}

#[test]
fn ui_state_is_strictly_isolated_per_account() {
    let acct_a = "quester_v2_test_acct_a";
    let acct_b = "quester_v2_test_acct_b";
    clear_ui_state(acct_a);
    clear_ui_state(acct_b);

    let snap_a = QuesterUiSnapshot {
        active_quest_id: Some("cook".to_owned()),
        active_quest_display: Some("Cook's Assistant".to_owned()),
        stage: Some(1),
        step_index: 2,
        step_total: 4,
        current_task: "Acquire bucket_milk".to_owned(),
        running: true,
        ..QuesterUiSnapshot::default()
    };
    let snap_b = QuesterUiSnapshot {
        active_quest_id: Some("dragon".to_owned()),
        active_quest_display: Some("Dragon Slayer".to_owned()),
        stage: Some(8),
        step_index: 1,
        step_total: 3,
        current_task: "Combat Elvarg".to_owned(),
        running: true,
        in_combat: true,
        neural_combat: true,
        preflight_shortages: vec!["Need 1x Dragonfire shield".to_owned()],
        ..QuesterUiSnapshot::default()
    };

    publish_ui_state(acct_a, snap_a.clone());
    publish_ui_state(acct_b, snap_b.clone());

    assert_eq!(read_ui_state(acct_a), Some(snap_a));
    assert_eq!(read_ui_state(acct_b), Some(snap_b.clone()));

    clear_ui_state(acct_a);
    assert_eq!(read_ui_state(acct_a), None);
    assert_eq!(read_ui_state(acct_b), Some(snap_b));

    clear_ui_state(acct_b);
    assert_eq!(read_ui_state(acct_b), None);
}

#[test]
fn quester_v2_card_is_registered_in_compiled_cards() {
    assert!(crate::compiled_card(crate::CompiledId("QuesterV2")).is_some());
    assert!(crate::compiled_cards()
        .iter()
        .any(|card| card.id == crate::CompiledId("QuesterV2")));
}
