//! Seat-page snapshot round trips, bounds and enum mappings.

use super::*;

#[test]
fn seat_page_keyframe_and_delta_round_trip_typed_terminals() {
    let live_id = RequestId::from_raw(101).expect("live id");
    let live = [SeatEntry {
        id: live_id,
        parent: None,
        kind: NativeKind::Hunt,
        origin: api::script_contract::ChildOrigin::Started,
        depth: 0,
        decisions_consumed: 0,
        prompt: Some(1),
    }];
    let prompt_args = [4, 8, 15, 16];
    let details = [SeatLiveDetails {
        id: live_id,
        phase: NativePhase::Waiting,
        prompt: Some(SeatPromptInput {
            sequence: DecisionSequence::from_raw(1).expect("sequence"),
            point: "target",
            args: &prompt_args,
        }),
    }];
    let results = [
        NativeSeatResult {
            id: RequestId::from_raw(102).expect("result id"),
            seq: 1,
            outcome: SeatTerminal::Done,
            prior_parent: None,
            session: None,
            authority_revoked: false,
        },
        NativeSeatResult {
            id: RequestId::from_raw(103).expect("result id"),
            seq: 2,
            outcome: SeatTerminal::Failed,
            prior_parent: None,
            session: None,
            authority_revoked: false,
        },
        NativeSeatResult {
            id: RequestId::from_raw(104).expect("result id"),
            seq: 3,
            outcome: SeatTerminal::Refused(Refusal::Busy),
            prior_parent: None,
            session: None,
            authority_revoked: false,
        },
        NativeSeatResult {
            id: RequestId::from_raw(105).expect("result id"),
            seq: 4,
            outcome: SeatTerminal::Aborted(AbortReason::Superseded),
            prior_parent: None,
            session: None,
            authority_revoked: false,
        },
    ];
    let done_value = [7, 8, 9];
    let failed_value = [4, 2];
    let result_values = [
        SeatResultValue {
            id: results[0].id,
            value: &done_value,
        },
        SeatResultValue {
            id: results[1].id,
            value: &failed_value,
        },
    ];
    let page = SeatPageInput::new(&live, &results, &details, 0)
        .expect("valid page")
        .with_result_values(&result_values)
        .expect("valid result values");
    let facts = NativeFactsInput {
        seat_page: Some(page),
        ..NativeFactsInput::default()
    };
    let (keyframe, fingerprint) =
        encode_snapshot_delta_with_native(None, &empty_input(1), facts, false);
    let view = decode_snapshot(&keyframe).expect("seat keyframe");
    assert!(view.seat_live().is_some());
    assert!(view.seat_results().is_some());
    assert_eq!(view.mirror_revokes_consumed(), Some(0));
    let wire_live = view.seat_live().expect("live vector");
    assert_eq!(wire_live.len(), 1);
    let wire_prompt = wire_live.get(0).prompt().expect("prompt");
    assert_eq!(wire_prompt.seq(), 1);
    assert_eq!(wire_prompt.point(), Some("target"));
    assert_eq!(
        wire_prompt
            .args()
            .expect("prompt args")
            .iter()
            .collect::<Vec<_>>(),
        prompt_args
    );
    let wire_results = view.seat_results().expect("results vector");
    assert_eq!(wire_results.len(), 4);
    assert_eq!(
        wire_results.get(0).outcome().expect("done outcome").kind(),
        SeatOutcomeKind::Done
    );
    assert_eq!(
        wire_results
            .get(0)
            .outcome()
            .expect("done outcome")
            .value()
            .expect("done result bytes")
            .iter()
            .collect::<Vec<_>>(),
        done_value.to_vec()
    );
    assert_eq!(
        wire_results
            .get(1)
            .outcome()
            .expect("failed outcome")
            .value()
            .expect("failed result bytes")
            .iter()
            .collect::<Vec<_>>(),
        failed_value.to_vec()
    );
    assert_eq!(
        wire_results
            .get(1)
            .outcome()
            .expect("failed outcome")
            .kind(),
        SeatOutcomeKind::Failed
    );
    assert_eq!(
        wire_results
            .get(2)
            .outcome()
            .expect("refused outcome")
            .refusal(),
        SeatRefusal::Busy
    );
    assert_eq!(
        wire_results
            .get(3)
            .outcome()
            .expect("aborted outcome")
            .abort_reason(),
        SeatAbortReason::Superseded
    );

    let changed_details = [SeatLiveDetails {
        id: live_id,
        phase: NativePhase::Waiting,
        prompt: Some(SeatPromptInput {
            sequence: DecisionSequence::from_raw(1).expect("sequence"),
            point: "target-next",
            args: &prompt_args,
        }),
    }];
    let changed_page = SeatPageInput::new(&live, &results, &changed_details, 1)
        .expect("changed page")
        .with_result_values(&result_values)
        .expect("changed page result values");
    let changed_facts = NativeFactsInput {
        seat_page: Some(changed_page),
        ..NativeFactsInput::default()
    };
    let (delta, changed_fingerprint) = encode_snapshot_delta_with_native(
        Some(&fingerprint),
        &empty_input(2),
        changed_facts,
        false,
    );
    let delta = decode_snapshot(&delta).expect("seat page delta");
    assert!(delta.seat_live().is_some());
    assert!(delta.seat_results().is_some());
    assert_eq!(delta.mirror_revokes_consumed(), Some(1));
    assert_eq!(
        delta
            .seat_live()
            .expect("changed live vector")
            .get(0)
            .prompt()
            .expect("changed prompt")
            .point(),
        Some("target-next")
    );
    let next_done_value = [10, 11, 12];
    let next_result_values = [
        SeatResultValue {
            id: results[0].id,
            value: &next_done_value,
        },
        SeatResultValue {
            id: results[1].id,
            value: &failed_value,
        },
    ];
    let value_page = SeatPageInput::new(&live, &results, &changed_details, 1)
        .expect("result value page")
        .with_result_values(&next_result_values)
        .expect("changed result value");
    let (value_delta, latest_fingerprint) = encode_snapshot_delta_with_native(
        Some(&changed_fingerprint),
        &empty_input(3),
        NativeFactsInput {
            seat_page: Some(value_page),
            ..NativeFactsInput::default()
        },
        false,
    );
    let value_delta = decode_snapshot(&value_delta).expect("result value delta");
    let updated_results = value_delta.seat_results().expect("changed result vector");
    assert_eq!(
        updated_results
            .get(0)
            .outcome()
            .expect("done outcome")
            .value()
            .expect("done result bytes")
            .iter()
            .collect::<Vec<_>>(),
        next_done_value.to_vec()
    );
    let (omitted_ack, _) = encode_snapshot_delta_with_native(
        Some(&latest_fingerprint),
        &empty_input(4),
        NativeFactsInput::default(),
        false,
    );
    let omitted_ack = decode_snapshot(&omitted_ack).expect("delta without page");
    assert!(
        omitted_ack.mirror_revokes_consumed().is_none(),
        "an omitted delta ack keeps the host's previous level"
    );
}

#[test]
fn seat_terminal_and_cancellation_mappings_cover_native_variants() {
    let refusals = [
        (Refusal::Busy, SeatRefusal::Busy),
        (Refusal::ParentBusy, SeatRefusal::ParentBusy),
        (Refusal::ParentNotLive, SeatRefusal::ParentNotLive),
        (Refusal::LineageDepth, SeatRefusal::LineageDepth),
        (Refusal::HistoryExpired, SeatRefusal::HistoryExpired),
        (Refusal::Unknown, SeatRefusal::Unknown),
        (Refusal::AwaitingDecision, SeatRefusal::AwaitingDecision),
    ];
    for (native, wire) in refusals {
        assert_eq!(seat_refusal_wire(native).expect("wire refusal"), wire);
        let terminal = seat_terminal_wire(SeatTerminal::Refused(native)).expect("terminal");
        assert_eq!(terminal.0, SeatOutcomeKind::Refused);
        assert_eq!(terminal.1, wire);
        assert_eq!(terminal.2, SeatAbortReason::None);
    }
    assert!(seat_refusal_wire(Refusal::ArgsTooLarge).is_err());

    for (native, wire) in [
        (AbortReason::Superseded, SeatAbortReason::Superseded),
        (AbortReason::UserInput, SeatAbortReason::UserInput),
        (AbortReason::ParentAborted, SeatAbortReason::ParentAborted),
    ] {
        assert_eq!(seat_abort_wire(native).expect("wire abort"), wire);
        let terminal = seat_terminal_wire(SeatTerminal::Aborted(native)).expect("terminal");
        assert_eq!(terminal.0, SeatOutcomeKind::Aborted);
        assert_eq!(terminal.1, SeatRefusal::None);
        assert_eq!(terminal.2, wire);
    }
    assert!(seat_abort_wire(AbortReason::Reset).is_err());
    assert!(seat_abort_wire(AbortReason::Terminated).is_err());

    for reason in [
        CallbackCancelReason::HookThrew,
        CallbackCancelReason::ParentAborted,
    ] {
        assert_eq!(
            decode_seat_cancel_reason(seat_cancel_reason_wire(reason)).expect("cancel reason"),
            reason
        );
    }
}

#[test]
fn native_phase_wire_mapping_covers_every_phase() {
    let phases = [
        NativePhase::Preparing,
        NativePhase::Working,
        NativePhase::Waiting,
        NativePhase::Blocked,
        NativePhase::Complete,
    ];
    let live = phases
        .iter()
        .enumerate()
        .map(|(index, _)| SeatEntry {
            id: RequestId::from_raw(index as u64 + 1).expect("live id"),
            parent: None,
            kind: NativeKind::Hunt,
            origin: api::script_contract::ChildOrigin::Started,
            depth: 0,
            decisions_consumed: 0,
            prompt: None,
        })
        .collect::<Vec<_>>();
    let details = phases
        .iter()
        .enumerate()
        .map(|(index, phase)| SeatLiveDetails {
            id: live[index].id,
            phase: *phase,
            prompt: None,
        })
        .collect::<Vec<_>>();
    let page = SeatPageInput::new(&live, &[], &details, 0).expect("valid phase page");
    let bytes = encode_snapshot_with_native(
        &empty_input(1),
        NativeFactsInput {
            seat_page: Some(page),
            ..NativeFactsInput::default()
        },
    );
    let snapshot = decode_snapshot(&bytes).expect("phase keyframe");
    for (row, expected) in snapshot.seat_live().expect("live rows").iter().zip(phases) {
        assert_eq!(
            native_phase_from_wire(row.phase()).expect("known wire phase"),
            expected
        );
    }
}

#[test]
fn seat_page_rejects_unsorted_and_overbound_pages() {
    use script::native::seat_rows::SeatPageError;
    for (error, expected) in [
        (
            SeatPageError::LiveTooLarge { len: 17 },
            format!("seat live vector length 17 exceeds cap {MAX_SEAT_LIVE}"),
        ),
        (
            SeatPageError::ResultsTooLarge { len: 17 },
            format!("seat result vector length 17 exceeds cap {MAX_SEAT_RESULTS}"),
        ),
        (
            SeatPageError::CreditLimit,
            format!(
                "seat live and result credits exceed cap {}",
                api::script_contract::MAX_RESULTS
            ),
        ),
        (
            SeatPageError::LiveDetailCountMismatch {
                live: 2,
                details: 1,
            },
            "seat live/detail count mismatch: 2 live, 1 details".to_owned(),
        ),
        (
            SeatPageError::LiveDetailIdMismatch { index: 3 },
            "seat live/detail id mismatch at index 3".to_owned(),
        ),
        (
            SeatPageError::OwnParent { id: 17 },
            "seat live entry 17 is its own parent".to_owned(),
        ),
        (
            SeatPageError::PromptArgsTooLarge { len: 9999 },
            format!("seat prompt args length 9999 exceeds cap {MAX_SEAT_BINARY_BYTES}"),
        ),
        (
            SeatPageError::PromptSequenceMismatch { id: 17 },
            "seat live entry 17 has misaligned prompt sequence".to_owned(),
        ),
        (
            SeatPageError::UnorderedResults,
            "seat results are not strictly ordered by terminal sequence".to_owned(),
        ),
        (
            SeatPageError::ResultValueTooLarge { len: 9999 },
            format!("seat result value length 9999 exceeds cap {MAX_SEAT_BINARY_BYTES}"),
        ),
        (
            SeatPageError::DuplicateResultValue { id: 17 },
            "duplicate seat result value for 17".to_owned(),
        ),
        (
            SeatPageError::MissingTerminalResult { id: 17 },
            "seat result value 17 has no matching terminal result".to_owned(),
        ),
        (
            SeatPageError::AmbiguousTerminalResult { id: 17 },
            "seat result value 17 matches multiple terminal results".to_owned(),
        ),
        (
            SeatPageError::ResultValueOutcome { id: 17 },
            "seat result value 17 requires a Done or Failed outcome".to_owned(),
        ),
        (
            SeatPageError::DuplicateSeatId,
            "duplicate live/terminal seat id".to_owned(),
        ),
        (
            SeatPageError::LocalArgsTooLargeRefusal,
            "local ArgsTooLarge refusal cannot be published on the seat wire".to_owned(),
        ),
        (
            SeatPageError::ResetTerminal,
            "Reset is not a seat-published terminal".to_owned(),
        ),
        (
            SeatPageError::TerminatedTerminal,
            "Terminated is not a seat-published terminal".to_owned(),
        ),
    ] {
        assert_eq!(error.to_string(), expected);
    }
    let result = |id, seq| NativeSeatResult {
        id: RequestId::from_raw(id).expect("result id"),
        seq,
        outcome: SeatTerminal::Done,
        prior_parent: None,
        session: None,
        authority_revoked: false,
    };
    let unsorted = [result(501, 2), result(502, 1)];
    assert!(SeatPageInput::new(&[], &unsorted, &[], 0)
        .err()
        .expect("terminal sequence must be ordered")
        .to_string()
        .contains("strictly ordered"));

    let too_many_results = (0..=MAX_SEAT_RESULTS)
        .map(|index| result(600 + index as u64, index as u64 + 1))
        .collect::<Vec<_>>();
    assert!(SeatPageInput::new(&[], &too_many_results, &[], 0)
        .err()
        .expect("result vector must stay bounded")
        .to_string()
        .contains("exceeds cap"));

    let live = (0..=MAX_SEAT_LIVE)
        .map(|index| SeatEntry {
            id: RequestId::from_raw(800 + index as u64).expect("live id"),
            parent: None,
            kind: NativeKind::Hunt,
            origin: api::script_contract::ChildOrigin::Started,
            depth: 0,
            decisions_consumed: 0,
            prompt: None,
        })
        .collect::<Vec<_>>();
    let details = live
        .iter()
        .map(|entry| SeatLiveDetails {
            id: entry.id,
            phase: NativePhase::Working,
            prompt: None,
        })
        .collect::<Vec<_>>();
    assert!(SeatPageInput::new(&live, &[], &details, 0)
        .err()
        .expect("live vector must stay bounded")
        .to_string()
        .contains("exceeds cap"));
    assert!(SeatPageInput::new(&live[..1], &[], &[], 0)
        .err()
        .expect("live/detail vectors must align")
        .to_string()
        .contains("count mismatch"));
}

#[test]
fn seat_page_result_values_require_unique_done_or_failed_results_and_bounded_bytes() {
    let done = NativeSeatResult {
        id: RequestId::from_raw(701).expect("done id"),
        seq: 1,
        outcome: SeatTerminal::Done,
        prior_parent: None,
        session: None,
        authority_revoked: false,
    };
    let refused = NativeSeatResult {
        id: RequestId::from_raw(702).expect("refused id"),
        seq: 2,
        outcome: SeatTerminal::Refused(Refusal::Busy),
        prior_parent: None,
        session: None,
        authority_revoked: false,
    };
    let done_results = [done];
    let refused_results = [refused];
    let bytes = [1, 2, 3];
    let missing = [SeatResultValue {
        id: RequestId::from_raw(799).expect("missing id"),
        value: &bytes,
    }];
    assert!(SeatPageInput::new(&[], &done_results, &[], 0)
        .expect("base page")
        .with_result_values(&missing)
        .is_err());

    let duplicate = [
        SeatResultValue {
            id: done.id,
            value: &bytes,
        },
        SeatResultValue {
            id: done.id,
            value: &bytes,
        },
    ];
    assert!(SeatPageInput::new(&[], &done_results, &[], 0)
        .expect("base page")
        .with_result_values(&duplicate)
        .err()
        .expect("duplicate value ID rejected")
        .to_string()
        .contains("duplicate seat result value"));

    let refused_value = [SeatResultValue {
        id: refused.id,
        value: &bytes,
    }];
    assert!(SeatPageInput::new(&[], &refused_results, &[], 0)
        .expect("base page")
        .with_result_values(&refused_value)
        .err()
        .expect("refused outcome value rejected")
        .to_string()
        .contains("Done or Failed"));

    let oversized = vec![0; MAX_SEAT_BINARY_BYTES + 1];
    let oversized_value = [SeatResultValue {
        id: done.id,
        value: &oversized,
    }];
    assert!(SeatPageInput::new(&[], &done_results, &[], 0)
        .expect("base page")
        .with_result_values(&oversized_value)
        .err()
        .expect("oversized value rejected")
        .to_string()
        .contains("exceeds cap"));
}
