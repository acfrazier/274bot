use super::resolve_repeated_output;
use crate::quester::path::PathDocument;
use crate::quester::registry::{bundled_index_for, bundled_path_for};
use api::selected::ClientRevision;
use std::collections::HashSet;

#[test]
fn every_literal_receipt_step_id_exists_in_a_shipped_path() {
    let mut shipped = HashSet::new();
    for revision in [ClientRevision::R289, ClientRevision::R377] {
        for row in &bundled_index_for(revision).paths {
            let Some(bytes) = bundled_path_for(revision, &row.id) else {
                continue;
            };
            let document: PathDocument = serde_json::from_slice(bytes).unwrap();
            for role in &document.roles {
                for step in role
                    .prelude
                    .iter()
                    .chain(role.sequences.iter().flat_map(|sequence| &sequence.steps))
                {
                    shipped.insert(step.id.0.to_string());
                }
            }
            if let Some(header) = &document.quest {
                for step in header.acquire.values().flatten() {
                    shipped.insert(step.id.0.to_string());
                }
            }
        }
    }

    // Read the actual selectors rather than maintaining a second list that
    // could omit a newly added receipt. Fail closed on an unfamiliar spelling.
    let source = include_str!("effects.rs");
    let selector = "step.id.0.as_ref()";
    assert_eq!(
        source.matches("step.id").count(),
        source.matches(selector).count()
    );
    let mut checked = 0;
    for suffix in source.split(selector).skip(1) {
        let suffix = suffix.trim_start();
        let literals: Vec<_> = if let Some(equality) = suffix.strip_prefix("==") {
            vec![equality.split('"').nth(1).expect("literal step equality")]
        } else if let Some(patterns) = suffix.strip_prefix(',') {
            patterns
                .split_once(')')
                .expect("literal matches selector")
                .0
                .split('"')
                .skip(1)
                .step_by(2)
                .collect()
        } else {
            panic!("unsupported receipt step selector: {suffix:.80}");
        };
        assert!(!literals.is_empty());
        for id in literals {
            assert!(
                shipped.contains(id),
                "receipt selector {id:?} has no shipped 289/377 step"
            );
            checked += 1;
        }
    }
    assert!(checked > 0);
}

#[test]
fn unresolved_repeated_output_is_a_compile_error() {
    crate::require_local_game_data_for_test!(ClientRevision::R377);
    let selected = api::game_data::for_revision(ClientRevision::R377).unwrap();
    let error = resolve_repeated_output(Some(("missing_receipt_output", 1)), &selected)
        .expect_err("an unresolved output must not silently become one repetition");
    assert_eq!(error.code.as_ref(), "unresolved-obj");
    assert_eq!(error.detail.as_deref(), Some("missing_receipt_output"));
    assert_eq!(resolve_repeated_output(None, &selected).unwrap(), None);
}
