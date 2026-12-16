use crate::quester_v2::registry::{bundled_quest, bundled_quest_list};
use crate::quester_v2::schema::QuestSequence;
use crate::quester_v2::ui_state::{
    clear_ui_state, publish_ui_state, read_ui_state, QuesterUiSnapshot,
};
use client::io::ClientRevision;

#[test]
fn bundled_pilot_quests_parse_and_compile_preflight_cleanly() {
    let list = bundled_quest_list();
    let filter: Option<Vec<String>> = std::env::var("QUESTER_VALIDATE_FILTER")
        .ok()
        .map(|s| {
            s.split(',')
                .map(|part| part.trim().to_owned())
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty());
    let data = api::game_data::for_revision(ClientRevision::R289).ok();
    let mut all_errs = Vec::new();
    for (id, _) in &list {
        if let Some(ref only) = filter {
            if !only.iter().any(|want| want == id) {
                continue;
            }
        }
        let doc = bundled_quest(id).expect("bundled quest");
        assert!(!doc.sequences.is_empty(), "{id} has sequences");
        if let Some(ref gd) = data {
            if let Err(errs) = doc.validate(gd) {
                all_errs.extend(errs);
            }
            let _spec = doc.to_preflight_spec(gd);
        }
    }
    if !all_errs.is_empty() {
        panic!(
            "{} strict schema validation errors across bundled quests:\n{}",
            all_errs.len(),
            all_errs.join("\n")
        );
    }
    for id in ["cook", "hunt", "elemental_workshop", "dragon", "upass"] {
        assert!(list.iter().any(|(q, _)| q == id), "missing pilot {id}");
        if let Some(ref gd) = data {
            let doc = bundled_quest(id).expect("pilot bundled");
            let spec = doc.to_preflight_spec(gd);
            assert!(
                !spec.items.is_empty() || spec.extra_coins > 0,
                "{id} preflight spec populated"
            );
        }
    }

    let ew = bundled_quest("elemental_workshop").expect("elemental_workshop");
    assert_eq!(ew.complete_bit, Some(20));
    assert!(!ew.is_complete_varp(1 << 13));
    assert!(ew.is_complete_varp(1 << 20));

    let dragon = bundled_quest("dragon").expect("dragon");
    assert_eq!(dragon.min_qp, 32);
    assert!(dragon.extra_coins >= 12_000);
}

#[test]
fn stage_sequence_matching_supports_exact_and_range() {
    let exact = QuestSequence {
        stage: 2,
        stage_max: None,
        comment: None,
        journal_markers: Vec::new(),
        steps: Vec::new(),
    };
    assert!(exact.matches_stage(2));
    assert!(!exact.matches_stage(1));
    assert!(!exact.matches_stage(3));

    let range = QuestSequence {
        stage: 3,
        stage_max: Some(6),
        comment: None,
        journal_markers: Vec::new(),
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
    let card = crate::compiled_card(crate::CompiledId("Quester")).expect("Quester card registered");
    assert_eq!(card.schema_version, 4);
    assert!(crate::compiled_card(crate::CompiledId("QuesterV2")).is_none());
    assert!(crate::compiled_cards()
        .iter()
        .any(|c| c.id == crate::CompiledId("Quester")));
}
