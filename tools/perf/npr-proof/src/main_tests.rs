use super::*;
use api::selected::{FactKey, StageWindow};

fn gate(quest: &str, signal: &str, min: i32, max: i32) -> QuestGate {
    QuestGate::Window(StageWindow {
        quest: FactKey(quest.into()),
        signal: FactKey(signal.into()),
        values: InclusiveRange {
            min: Some(min),
            max: Some(max),
        },
    })
}

#[test]
fn frozen_fixture_and_order_cover_all_897_calls() {
    let pairs = fixture().expect("exact frozen fixture");
    assert_eq!(pairs.len(), 299);
    assert_eq!(pairs[0], [[3222, 3218, 0], [2584, 3419, 0]]);
    assert_eq!(options().len() * pairs.len(), 897);
    let groups = options();
    assert!(!groups[0].1.allow_teleports && !groups[0].1.allow_wilderness);
    assert!(groups[1].1.allow_teleports && groups[1].1.allow_wilderness);
    assert!(format!("{:?}", groups[2].1.zones).contains("all: true"));
    assert_eq!(NODE_BUDGET, 4_000_000);
    assert_eq!(proof_target(3443), Some(0));
    assert_eq!(proof_target(3506), Some(1));
    assert_eq!(proof_target(3507), Some(1));
    assert_eq!(proof_target(1), None);
}

#[test]
fn raw_state_matches_canonical_input_without_unrelated_evidence() {
    let state = canonical_state();
    assert!(state.map_members);
    assert_eq!(state.combat_level, Some(126));
    assert_eq!(state.stats.len(), 21);
    assert!(state.stats.values().all(|value| *value == 99));
    assert!(state.inv.is_empty() && state.worn.is_empty());
    assert!(state.varps.is_empty() && state.quests.is_empty());
    assert!(state.quest_evidence.is_none());
    assert!(!state.allow_fetchable_worn);
    assert!(!state.inventory_ready && !state.equipment_ready);
}

#[test]
fn provider_tests_actual_stage_and_leaves_all_other_gates_unknown() {
    let provider = ProofEvidence;
    assert_eq!(
        provider.truth(&gate("priestperil", "priestperil", 61, 61)),
        Truth::True
    );
    assert_eq!(
        provider.truth(&gate("priestperil", "priestperil", 62, 80)),
        Truth::False
    );
    assert_eq!(
        provider.truth(&gate("druidspirit", "druidspirit", 1, 110)),
        Truth::True
    );
    assert_eq!(
        provider.truth(&gate("druidspirit", "druidspirit", 2, 110)),
        Truth::False
    );
    assert_eq!(
        provider.truth(&gate("priestperil", "other", 61, 61)),
        Truth::Unknown
    );
    assert_eq!(
        provider.truth(&gate("other", "other", 0, 100)),
        Truth::Unknown
    );
    assert_eq!(
        provider.truth(&QuestGate::Complete(FactKey("priestperil".into()))),
        Truth::Unknown
    );
}

#[test]
fn actual_api_binding_preserves_the_request_floor() {
    let stamp = EvidenceStamp {
        run: RunKey {
            slot: 3,
            run: 4,
            session: 5,
        },
        tick: 6,
        sequence: 7,
    };
    let gate = gate("priestperil", "priestperil", 61, 61);
    let provider: Arc<dyn EvidenceProvider> = Arc::new(ProofEvidence);
    let observed = provider.observe_gate(&gate, stamp).expect("explicit input");
    assert_eq!(observed.truth, Truth::True);
    assert_eq!(observed.observed, Some(stamp));
    let evidence = QuestEvidence::new(provider, stamp);
    assert_eq!(evidence.test(&gate), Truth::True);
    assert_eq!(evidence.required_after(), stamp);
}

#[test]
fn arguments_and_quantiles_are_explicit() {
    assert_eq!(
        parse_args(["--pack".into(), "pack".into()]),
        Ok(PathBuf::from("pack"))
    );
    assert!(parse_args(Vec::<String>::new()).is_err());
    assert!(parse_args(["--pack".into(), "pack".into(), "--subset".into()]).is_err());
    assert_eq!(nearest_rank(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 50), 5);
    assert_eq!(nearest_rank(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 95), 10);
}
