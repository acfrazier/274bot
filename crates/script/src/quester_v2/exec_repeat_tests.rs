use super::expand_doc_macros;
use crate::quester_v2::schema::{QuestDoc, QuestSequence, QuestStep, SkipCondition};
use std::collections::BTreeMap;

fn sample_doc(macros: BTreeMap<String, Vec<QuestStep>>, steps: Vec<QuestStep>) -> QuestDoc {
    QuestDoc {
        id: "test".to_owned(),
        display: "Test".to_owned(),
        varp: "test".to_owned(),
        complete: 1,
        complete_bit: None,
        members: false,
        min_qp: 0,
        prereqs: Vec::new(),
        skills: Vec::new(),
        extra_coins: 0,
        must_keep: Vec::new(),
        items: Vec::new(),
        gear: None,
        food_hp: None,
        reserved_slots: None,
        macros,
        sequences: vec![QuestSequence {
            stage: 0,
            stage_max: None,
            comment: None,
            journal_markers: Vec::new(),
            steps,
        }],
    }
}

fn wait_step(ticks: u16) -> QuestStep {
    QuestStep::Wait {
        ticks,
        until_chat: None,
        close_modal: false,
        no_eat: false,
        skip_if: None,
        comment: None,
    }
}

#[test]
fn expand_macros_inlines_plain_calls_and_wraps_guarded_calls() {
    let mut macros = BTreeMap::new();
    macros.insert("pair".to_owned(), vec![wait_step(1), wait_step(2)]);
    let guard = SkipCondition {
        on_level: Some(1),
        ..SkipCondition::default()
    };
    let mut doc = sample_doc(
        macros,
        vec![
            QuestStep::Call {
                name: "pair".to_owned(),
                skip_if: None,
                comment: None,
            },
            QuestStep::Call {
                name: "pair".to_owned(),
                skip_if: Some(guard),
                comment: Some("Guarded pair".to_owned()),
            },
        ],
    );
    expand_doc_macros(&mut doc).expect("expand macros");
    let steps = &doc.sequences[0].steps;
    assert_eq!(steps.len(), 3);
    assert!(matches!(steps[0], QuestStep::Wait { ticks: 1, .. }));
    assert!(matches!(steps[1], QuestStep::Wait { ticks: 2, .. }));
    match &steps[2] {
        QuestStep::Repeat {
            until,
            max_iters,
            steps: inner,
            skip_if,
            ..
        } => {
            assert!(until.is_none());
            assert_eq!(*max_iters, 1);
            assert_eq!(inner.len(), 2);
            assert!(skip_if.is_some());
        }
        other => panic!("expected Repeat wrapper, got {other:?}"),
    }
}

#[test]
fn expand_macros_rejects_unknown_and_cyclic_calls() {
    let mut missing = sample_doc(
        BTreeMap::new(),
        vec![QuestStep::Call {
            name: "nope".to_owned(),
            skip_if: None,
            comment: None,
        }],
    );
    assert!(expand_doc_macros(&mut missing).is_err());

    let mut cycle_macros = BTreeMap::new();
    cycle_macros.insert(
        "a".to_owned(),
        vec![QuestStep::Call {
            name: "a".to_owned(),
            skip_if: None,
            comment: None,
        }],
    );
    let mut cyclic = sample_doc(
        cycle_macros,
        vec![QuestStep::Call {
            name: "a".to_owned(),
            skip_if: None,
            comment: None,
        }],
    );
    assert!(expand_doc_macros(&mut cyclic).is_err());
}
