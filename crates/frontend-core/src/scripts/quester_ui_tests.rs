use super::*;

#[test]
fn account_store_isolates_drafts_filters_and_policies_across_account_switches() {
    let mut store = QuesterUiStore::default();

    {
        let alice = store.for_account_mut("alice");
        alice.minimized = true;
        alice.search = "dragon".to_owned();
        alice.queue_draft = vec!["dragon".to_owned(), "cook".to_owned()];
        alice.allow_wilderness = true;
        alice.allow_teleports = false;
    }

    {
        let bob = store.for_account_mut("bob");
        assert!(!bob.minimized);
        assert!(bob.search.is_empty());
        assert!(bob.queue_draft.is_empty());
        assert!(!bob.allow_wilderness);
        assert!(bob.allow_teleports);
        bob.search = "hunt".to_owned();
        bob.queue_draft = vec!["hunt".to_owned()];
    }

    // Flipping back to alice sees alice's exact untouched state.
    let alice = store.for_account("alice").expect("alice retained");
    assert!(alice.minimized);
    assert_eq!(alice.search, "dragon");
    assert_eq!(alice.queue_draft, vec!["dragon", "cook"]);
    assert!(alice.allow_wilderness);
    assert!(!alice.allow_teleports);

    // Removing alice leaves bob untouched.
    store.remove_account("alice");
    assert!(store.for_account("alice").is_none());
    let bob = store.for_account("bob").expect("bob untouched");
    assert_eq!(bob.search, "hunt");
    assert_eq!(bob.queue_draft, vec!["hunt"]);
}

#[test]
fn live_quester_view_reads_strictly_per_account() {
    let a = "fc_quester_ui_test_a";
    let b = "fc_quester_ui_test_b";
    script::quester_v2::clear_ui_state(a);
    script::quester_v2::clear_ui_state(b);

    script::quester_v2::publish_ui_state(
        a,
        script::quester_v2::QuesterUiSnapshot {
            active_quest_display: Some("Cook's Assistant".to_owned()),
            current_task: "Talk Cook".to_owned(),
            running: true,
            ..Default::default()
        },
    );
    script::quester_v2::publish_ui_state(
        b,
        script::quester_v2::QuesterUiSnapshot {
            active_quest_display: Some("Dragon Slayer".to_owned()),
            current_task: "Combat Elvarg".to_owned(),
            running: true,
            in_combat: true,
            neural_combat: true,
            preflight_shortages: vec!["Need 1x Dragonfire shield".to_owned()],
            ..Default::default()
        },
    );

    let view_a = live_quester_view(a).expect("account a live");
    let view_b = live_quester_view(b).expect("account b live");
    assert_eq!(
        view_a.active_quest_display.as_deref(),
        Some("Cook's Assistant")
    );
    assert!(!view_a.neural_combat);
    assert!(view_a.preflight_shortages.is_empty());

    assert_eq!(
        view_b.active_quest_display.as_deref(),
        Some("Dragon Slayer")
    );
    assert!(view_b.in_combat);
    assert!(view_b.neural_combat);
    assert_eq!(view_b.preflight_shortages.len(), 1);

    script::quester_v2::clear_ui_state(a);
    script::quester_v2::clear_ui_state(b);
}

#[test]
fn truncate_task_label_caps_at_questionable_width() {
    assert_eq!(truncate_task_label("Talk Cook"), "Talk Cook");
    let long = "Acquire 100x Bucket of milk from Lumbridge cow field right now";
    let truncated = truncate_task_label(long);
    assert!(truncated.len() <= 44);
    assert!(truncated.ends_with("..."));
}
