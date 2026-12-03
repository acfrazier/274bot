//! Walk-outcome and carry fields.

use super::*;

fn carry_native<'a>(rows: &'a [CarryInput<'a>], seq: u64) -> NativeFactsInput<'a> {
    NativeFactsInput {
        walk_outcome_seq: seq,
        walk_missing_carry: rows,
        ..NativeFactsInput::default()
    }
}

#[test]
fn unknown_walk_cancel_reason_is_rejected() {
    let mut b = flatbuffers::FlatBufferBuilder::new();
    let root = {
        let mut snapshot = SnapshotBuilder::new(&mut b);
        snapshot.add_tick(1);
        snapshot.add_walk_outcome_cancel_reason(WalkCancelReason(2));
        snapshot.finish()
    };
    b.finish(root, None);
    let error = match Snapshot::from_bytes(b.finished_data()) {
        Err(error) => error,
        Ok(_) => panic!("unknown bounded enum was accepted"),
    };
    assert!(error.contains("unknown walk outcome cancellation reason"));
}

#[test]
fn omitted_walk_missing_carry_is_absent_on_an_old_buffer() {
    // A buffer written before slot 254 existed (append-only schema): the
    // slot is absent and the reader reports nothing rather than a clear.
    let mut b = flatbuffers::FlatBufferBuilder::new();
    let root = {
        let mut snapshot = SnapshotBuilder::new(&mut b);
        snapshot.add_tick(7);
        snapshot.add_walk_outcome_seq(3);
        snapshot.finish()
    };
    b.finish(root, None);
    let view = Snapshot::from_bytes(b.finished_data()).expect("old snapshot");
    assert!(view.has_walk_outcome_seq());
    assert!(!view.has_user_move_intent_seq());
    assert!(!view.has_walk_outcome_cancel_reason());
    assert_eq!(view.walk_outcome_cancel_reason(), WalkCancelReason::None);
    assert!(!view.has_walk_missing_carry());
    assert!(view.walk_missing_carry().is_none());
}

#[test]
fn walk_outcome_family_posts_named_shorts_with_and_without_a_name() {
    // The name is corroboration: a row the host obj table has no name for
    // still posts its id and count.
    let rows = [
        CarryInput {
            id: 1854,
            count: 1,
            name: Some("Shantay pass"),
        },
        CarryInput {
            id: 995,
            count: 10,
            name: None,
        },
    ];
    let (bytes, _) =
        encode_snapshot_delta_with_native(None, &empty_input(1), carry_native(&rows, 1), false);
    let view = decode_snapshot(&bytes).expect("keyframe");
    assert!(view.has_walk_missing_carry());
    let posted = view.walk_missing_carry().expect("missing carry rows");
    assert_eq!(posted.len(), 2, "posted order is the host's");
    let first = posted.get(0);
    assert_eq!(first.id(), 1854);
    assert_eq!(first.count(), 1);
    assert_eq!(first.name(), Some("Shantay pass"));
    let second = posted.get(1);
    assert_eq!(second.id(), 995);
    assert_eq!(second.count(), 10);
    assert_eq!(second.name(), None);
}

#[test]
fn a_routed_outcome_posts_an_empty_vector_and_never_omits_the_clear() {
    let rows = [CarryInput {
        id: 1854,
        count: 1,
        name: Some("Shantay pass"),
    }];
    let (keyframe, fp) =
        encode_snapshot_delta_with_native(None, &empty_input(1), carry_native(&rows, 1), false);
    assert_eq!(
        decode_snapshot(&keyframe)
            .expect("keyframe")
            .walk_missing_carry()
            .expect("missing carry rows")
            .len(),
        1
    );
    // The next outcome is a route: seq bumped, no named short. The family
    // posts a PRESENT empty vector — the clear rides it, never omitted.
    let (delta, _) =
        encode_snapshot_delta_with_native(Some(&fp), &empty_input(2), carry_native(&[], 2), false);
    let view = decode_snapshot(&delta).expect("delta");
    assert!(view.has_walk_outcome_seq(), "the family re-posts");
    assert!(view.has_walk_missing_carry(), "the clear is never omitted");
    assert!(view
        .walk_missing_carry()
        .expect("cleared missing carry rows")
        .is_empty());
}

#[test]
fn unchanged_walk_outcome_family_omits_the_vector_too() {
    // A keep: the vector rides the family, so an unchanged family posts
    // neither the scalars nor a vector a page could read as a fresh clear.
    let rows = [CarryInput {
        id: 1854,
        count: 1,
        name: None,
    }];
    let native = carry_native(&rows, 4);
    let (keyframe, fp) = encode_snapshot_delta_with_native(None, &empty_input(1), native, false);
    assert!(decode_snapshot(&keyframe)
        .expect("keyframe")
        .has_walk_missing_carry());
    let (delta, _) = encode_snapshot_delta_with_native(Some(&fp), &empty_input(2), native, false);
    let view = decode_snapshot(&delta).expect("delta");
    assert!(!view.has_walk_outcome_seq());
    assert!(!view.has_walk_missing_carry());
}

#[test]
fn a_shopping_list_change_alone_flips_the_walk_outcome_family() {
    // The vector rides the family, so a post that moved only the named
    // shorts still carries it: an outcome that failed for a new reason is
    // not an unchanged outcome.
    let rows = [CarryInput {
        id: 1854,
        count: 1,
        name: None,
    }];
    let (_, fp) =
        encode_snapshot_delta_with_native(None, &empty_input(1), carry_native(&rows, 1), false);
    let same = SnapshotFingerprint::from_input_with_native(&empty_input(2), carry_native(&rows, 1));
    let other = SnapshotFingerprint::from_input_with_native(&empty_input(2), carry_native(&[], 1));
    assert!(!DeltaMask::changed(&fp, &same, false).walk_outcome);
    assert!(
        DeltaMask::changed(&fp, &other, false).walk_outcome,
        "the family bit covers the named shorts"
    );
}

#[test]
fn a_blocked_route_end_rides_the_walk_outcome_family() {
    let blocked = NativeFactsInput {
        walk_outcome_blocked: true,
        ..carry_native(&[], 3)
    };
    let (keyframe, fp) = encode_snapshot_delta_with_native(None, &empty_input(1), blocked, false);
    assert!(decode_snapshot(&keyframe)
        .expect("keyframe")
        .walk_outcome_blocked());
    let (delta, _) =
        encode_snapshot_delta_with_native(Some(&fp), &empty_input(2), carry_native(&[], 3), false);
    let view = decode_snapshot(&delta).expect("delta");
    assert!(
        view.has_walk_outcome_seq(),
        "the flag alone re-posts the family"
    );
    assert!(!view.walk_outcome_blocked());
}
