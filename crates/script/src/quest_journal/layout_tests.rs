use super::*;
use api::{quest_progress::EvidenceStamp, selected::RunKey};

#[test]
fn unsupported_journal_and_observed_page_order() {
    assert!(matches!(
        layout_for(ClientRevision::R274),
        Err(ActionError::Unavailable(_))
    ));
    let layout = layout_for(ClientRevision::R289).unwrap();
    assert_eq!((layout.root, layout.title), (8134, 8144));
    let stamp = EvidenceStamp {
        run: RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        tick: 1,
        sequence: 1,
    };
    let page = ["second", "", "first"];
    let lines = layout
        .with_lines(SnapshotView::new(None, stamp), page.into_iter(), |lines| {
            lines.collect::<Vec<_>>()
        })
        .unwrap();
    assert_eq!(lines, page);
    assert!(super::super::title_matches(
        "@dre@ Cook's Assistant ",
        "Cook's Assistant"
    ));
}

fn components() -> impl Iterator<Item = (i32, i32, Option<&'static str>)> {
    (12174..=12223)
        .rev()
        .chain((8145..=8195).rev())
        .map(|id| match id {
            8145 => (id, 4, Some("first")),
            8146 => (id, 5, Some("control")),
            8195 => (id, 4, Some("before gap")),
            12174 => (id, 4, Some("after gap")),
            12223 => (id, 4, Some("last")),
            _ => (id, 4, None),
        })
}

#[test]
fn split_journal_orders_both_ranges_and_skips_control() {
    let layout = layout_for(ClientRevision::R377).unwrap();
    assert_eq!((layout.root, layout.title), (8134, 8144));
    let lines = layout.ordered_lines(components()).unwrap();
    assert_eq!(lines[0], Some("first"));
    assert_eq!(lines[1], Some(""));
    assert_eq!(lines[49], Some("before gap"));
    assert_eq!(lines[50], Some("after gap"));
    assert_eq!(lines[99], Some("last"));
}

#[test]
fn split_journal_rejects_missing_duplicate_and_non_text_lines() {
    let layout = layout_for(ClientRevision::R377).unwrap();
    let missing = layout.ordered_lines(components().filter(|row| row.0 != 12174));
    assert!(
        matches!(missing, Err(ActionError::Failed(reason)) if reason.contains("12174 unavailable"))
    );
    let duplicate = layout.ordered_lines(components().chain([(8145, 4, None)]));
    assert!(matches!(duplicate, Err(ActionError::Failed(reason)) if reason.contains("ambiguous")));
    let wrong_type = layout.ordered_lines([(8147, 5, None)].into_iter());
    assert!(
        matches!(wrong_type, Err(ActionError::Failed(reason)) if reason.contains("not a text component"))
    );
}
