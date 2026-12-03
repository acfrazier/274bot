//! Typed seat batches, bank start payloads and raw-buffer defect vectors.

use super::*;

#[test]
fn typed_seat_batch_round_trips_starts_controls_and_physical_lineage() {
    use script::interact::InteractReq;

    let stamp = |raw| {
        RequestStamp::new(
            RequestId::from_raw(raw).expect("request id"),
            None,
            None,
            api::identity::ExecutionId::first(api::selected::RunKey {
                slot: 1,
                run: 77,
                session: 2,
            }),
        )
        .expect("request stamp")
    };
    let bank = script::bank::request::BankSeatArgs::new(
        script::bank::request::BankSeatOperation::BankNearest,
    );
    let cast_npc = script::combat::CastNpcRequest {
        component_id: 1152,
        index: 7,
    };
    let starts = [
        SeatStartRef {
            stamp: stamp(201),
            kind: NativeKind::BankNearest,
            args: SeatStartArgsRef::Bank(&bank),
        },
        SeatStartRef {
            stamp: stamp(203),
            kind: NativeKind::QuestProgress,
            args: SeatStartArgsRef::QuestProgress {
                name: "cook",
                journal_only: false,
            },
        },
        SeatStartRef {
            stamp: stamp(204),
            kind: NativeKind::CastNpc,
            args: SeatStartArgsRef::CastNpc(&cast_npc),
        },
    ];
    let decision_answer = [1, 3, 5, 7];
    let decisions = [SeatDecisionRef {
        of: RequestId::from_raw(201).expect("decision target"),
        sequence: DecisionSequence::from_raw(2).expect("decision sequence"),
        answer: &decision_answer,
    }];
    let cancels = [SeatCancelInput {
        of: RequestId::from_raw(203).expect("cancel target"),
        reason: CallbackCancelReason::ParentAborted,
    }];
    let requests = [
        InteractReq::Close,
        InteractReq::AbortWalk { request_id: 33 },
    ];
    let parent = RequestId::from_raw(45).expect("lineage id");
    let reqs = [
        SeatInteractRequest {
            lineage: None,
            mirror_owner: None,
            request: &requests[0],
        },
        SeatInteractRequest {
            lineage: Some(parent),
            mirror_owner: Some(RequestId::from_raw(47).expect("mirror owner")),
            request: &requests[1],
        },
    ];
    let mirror_revokes = [
        SeatMirrorRevoke {
            owner: RequestId::from_raw(46).expect("mirror parent"),
            seq: 20,
        },
        SeatMirrorRevoke {
            owner: RequestId::from_raw(47).expect("mirror child"),
            seq: 21,
        },
    ];
    let input = SeatInteractBatchInput {
        consumed_terminal_seq: 19,
        starts: &starts,
        decisions: &decisions,
        cancels: &cancels,
        mirror_revokes: &mirror_revokes,
        reqs: &reqs,
    };
    let bytes = encode_seat_interact_batch(&input).expect("encode typed batch");
    let batch = decode_seat_interact_batch(&bytes).expect("decode typed batch");
    assert_eq!(batch.mirror_revokes, mirror_revokes);
    let retried = decode_seat_interact_batch(
        &encode_seat_interact_batch(&input).expect("resend unacknowledged revokes"),
    )
    .expect("decode retried batch");
    assert_eq!(
        retried.mirror_revokes, mirror_revokes,
        "a dropped batch is retried with the same sequence and owner"
    );
    assert_eq!(batch.consumed_terminal_seq, 19);
    assert_eq!(batch.starts.len(), 3);
    assert_eq!(batch.starts[0].args, SeatStartArgs::Bank(bank));
    assert_eq!(
        batch.starts[1].args,
        SeatStartArgs::QuestProgress {
            name: "cook".into(),
            journal_only: false,
        }
    );
    assert_eq!(batch.starts[2].args, SeatStartArgs::CastNpc(cast_npc));
    assert_eq!(batch.decisions.len(), 1);
    assert_eq!(batch.decisions[0].sequence.get(), 2);
    assert_eq!(batch.decisions[0].answer.as_slice(), decision_answer);
    assert_eq!(
        batch.cancels,
        [SeatCancelDecoded {
            of: RequestId::from_raw(203).expect("cancel target"),
            reason: CallbackCancelReason::ParentAborted,
        }]
    );
    assert_eq!(batch.reqs.len(), 2);
    assert_eq!(
        batch.reqs[0].mirror_owner,
        Some(RequestId::from_raw(47).expect("mirror owner"))
    );
    assert_eq!(batch.reqs[0].lineage, Some(parent));
    assert_ne!(
        batch.reqs[0].lineage, batch.reqs[0].mirror_owner,
        "seat and in-isolate owners share RequestId but cannot collide"
    );
    assert!(matches!(
        batch.reqs[0].request,
        InteractReq::AbortWalk { request_id: 33 }
    ));
    assert_eq!(batch.reqs[1].lineage, None);
    assert!(matches!(batch.reqs[1].request, InteractReq::Close));
    assert_eq!(batch.reqs[1].mirror_owner, None);
}
#[test]
fn native_kind_wire_mapping_covers_every_family() {
    let stamp = |raw| {
        RequestStamp::new(
            RequestId::from_raw(raw).expect("request id"),
            None,
            None,
            api::identity::ExecutionId::first(api::selected::RunKey {
                slot: 1,
                run: 77,
                session: 2,
            }),
        )
        .expect("request stamp")
    };
    let cast_npc = script::combat::CastNpcRequest {
        component_id: 1152,
        index: 7,
    };
    let bank_plan = script::bank::request::BankSeatArgs::new(
        script::bank::request::BankSeatOperation::DepositAll,
    );
    let bank_nearest = script::bank::request::BankSeatArgs::new(
        script::bank::request::BankSeatOperation::BankNearest,
    );
    let supported = NativeKind::ALL
        .iter()
        .copied()
        .filter(|kind| !matches!(kind, NativeKind::Gather | NativeKind::Combat))
        .collect::<Vec<_>>();
    let starts = supported
        .iter()
        .enumerate()
        .map(|(index, kind)| {
            let args = match *kind {
                NativeKind::QuestProgress => SeatStartArgsRef::QuestProgress {
                    name: "cook",
                    journal_only: false,
                },
                NativeKind::BankPlan => SeatStartArgsRef::Bank(&bank_plan),
                NativeKind::BankNearest => SeatStartArgsRef::Bank(&bank_nearest),
                NativeKind::CastNpc => SeatStartArgsRef::CastNpc(&cast_npc),
                _ => SeatStartArgsRef::Empty,
            };
            SeatStartRef {
                stamp: stamp(300 + index as u64),
                kind: *kind,
                args,
            }
        })
        .collect::<Vec<_>>();
    let decisions: [SeatDecisionRef<'_>; 0] = [];
    let cancels: [SeatCancelInput; 0] = [];
    let reqs: [SeatInteractRequest<'_>; 0] = [];
    let input = SeatInteractBatchInput {
        consumed_terminal_seq: 0,
        starts: &starts,
        decisions: &decisions,
        cancels: &cancels,
        mirror_revokes: &[],
        reqs: &reqs,
    };
    let decoded = decode_seat_interact_batch(
        &encode_seat_interact_batch(&input).expect("encode supported JS native families"),
    )
    .expect("decode supported JS native families");
    assert_eq!(
        decoded
            .starts
            .iter()
            .map(|start| start.kind)
            .collect::<Vec<_>>(),
        supported
    );
    for luau_only in [NativeKind::Gather, NativeKind::Combat] {
        let input = SeatInteractBatchInput {
            consumed_terminal_seq: 0,
            starts: &[SeatStartRef {
                stamp: stamp(400),
                kind: luau_only,
                args: SeatStartArgsRef::Empty,
            }],
            decisions: &[],
            cancels: &[],
            mirror_revokes: &[],
            reqs: &[],
        };
        assert!(encode_seat_interact_batch(&input).is_err());
    }
}

#[test]
fn bank_start_payload_round_trips_every_declared_field_and_operation() {
    use script::bank::request::{
        BankSeatArgs, BankSeatDestination, BankSeatNpcAccess, BankSeatObjectAccess,
        BankSeatOperation as Operation, WithdrawLoadSelector, BANK_NEAREST_HOOK_AFTER_DEPOSIT,
        BANK_NEAREST_HOOK_DEPOSIT, BANK_NEAREST_HOOK_LOG, DEPOSIT_MATCH_HOOK_LOG,
        DEPOSIT_MATCH_HOOK_MATCH, HOOK_LOG,
    };

    let stamp = |raw| {
        RequestStamp::new(
            RequestId::from_raw(raw).expect("request id"),
            None,
            None,
            api::identity::ExecutionId::first(api::selected::RunKey {
                slot: 1,
                run: 88,
                session: 3,
            }),
        )
        .expect("request stamp")
    };
    let tile = || api::snapshot::WorldTile {
        x: 3200,
        z: 3210,
        level: 1,
    };
    let object_access =
        || BankSeatObjectAccess::new("Bank booth".into(), "Bank".into(), None, None);
    let object_access_with_opener = || {
        BankSeatObjectAccess::new(
            "Bank chest".into(),
            "Bank".into(),
            Some("Closed chest".into()),
            Some("Open".into()),
        )
    };
    let npc_access = || {
        BankSeatNpcAccess::new(
            "Banker".into(),
            "Bank".into(),
            Some("I'd like to access my bank account".into()),
        )
    };
    let mut payloads = Vec::new();

    let mut args = BankSeatArgs::new(Operation::OpenBooth);
    args.set_stand(Some(tile()));
    args.set_object_access(Some(object_access()));
    payloads.push(args);

    let mut args = BankSeatArgs::new(Operation::OpenNearest);
    args.set_object_access(Some(object_access()));
    payloads.push(args);
    payloads.push(BankSeatArgs::new(Operation::OpenNearestWorld));

    let mut args = BankSeatArgs::new(Operation::OpenObject);
    args.set_object_access(Some(object_access()));
    args.set_hooks_present(HOOK_LOG);
    payloads.push(args);

    let mut args = BankSeatArgs::new(Operation::OpenNpc);
    args.set_npc_access(Some(npc_access()));
    args.set_hooks_present(HOOK_LOG);
    payloads.push(args);

    let mut args = BankSeatArgs::new(Operation::OpenAccess);
    args.set_object_access(Some(object_access_with_opener()));
    args.set_npc_access(Some(npc_access()));
    args.set_fallback_access(Some(object_access()));
    args.set_hooks_present(HOOK_LOG);
    payloads.push(args);

    let mut args = BankSeatArgs::new(Operation::Open);
    args.set_stand(Some(tile()));
    args.set_destination(Some(BankSeatDestination::new(
        tile(),
        Some(object_access()),
        Some(npc_access()),
    )));
    args.set_object_access(Some(object_access()));
    args.set_prefer_nearby(Some(false));
    args.set_nearby_radius(Some(12.5));
    args.set_obstacles(vec!["Gate".into(), "Fence".into()]);
    args.set_hooks_present(HOOK_LOG);
    payloads.push(args);

    for permission in [None, Some(false), Some(true)] {
        let mut args = BankSeatArgs::new(Operation::Select);
        args.set_stand(Some(tile()));
        args.set_allow_wilderness(permission);
        args.set_use_mage_bank(Some(false));
        args.set_use_zanaris_bank(Some(true));
        payloads.push(args);
    }

    let mut args = BankSeatArgs::new(Operation::DepositLabel);
    args.set_item_name(Some("Rune essence".into()));
    args.set_menu_op(Some("Deposit-1".into()));
    payloads.push(args);

    let mut args = BankSeatArgs::new(Operation::WithdrawLabel);
    args.set_item_id(Some(995));
    args.set_menu_op(Some("Withdraw-5".into()));
    payloads.push(args);

    let mut args = BankSeatArgs::new(Operation::WithdrawLabel);
    args.set_item_name(Some("Coins".into()));
    args.set_quantity(Some(1_500));
    payloads.push(args);

    let mut args = BankSeatArgs::new(Operation::WithdrawDelta);
    args.set_item_id(Some(995));
    args.set_quantity(Some(27));
    args.set_lands_as_id(Some(995));
    payloads.push(args);

    let mut args = BankSeatArgs::new(Operation::WithdrawLoad);
    args.set_withdraw_load_selector(Some(WithdrawLoadSelector::Name("Rune essence".into())));
    payloads.push(args);

    let mut args = BankSeatArgs::new(Operation::WithdrawLoad);
    args.set_withdraw_load_selector(Some(WithdrawLoadSelector::Id(995)));
    payloads.push(args);
    payloads.push(BankSeatArgs::new(Operation::DepositAll));

    let mut args = BankSeatArgs::new(Operation::DepositKeep);
    args.set_keep_names(vec!["Coins".into(), "Abyssal pearl".into()]);
    payloads.push(args);

    let mut args = BankSeatArgs::new(Operation::DepositMatch);
    args.set_hooks_present(DEPOSIT_MATCH_HOOK_MATCH | DEPOSIT_MATCH_HOOK_LOG);
    payloads.push(args);

    let mut args = BankSeatArgs::new(Operation::SetNoteMode);
    args.set_note_mode(true);
    payloads.push(args);

    let mut args = BankSeatArgs::new(Operation::Close);
    args.set_timeout_ms(Some(2_000.5));
    payloads.push(args);

    let mut args = BankSeatArgs::new(Operation::WaitReady);
    args.set_timeout_ms(Some(1_500.0));
    args.set_hooks_present(HOOK_LOG);
    payloads.push(args);

    let mut args = BankSeatArgs::new(Operation::WaitSnapshotAfter);
    args.set_timeout_ms(Some(500.0));
    args.set_baseline_generation(Some(42.0));
    payloads.push(args);

    let mut args = BankSeatArgs::new(Operation::BankNearest);
    args.set_destination(Some(BankSeatDestination::new(
        tile(),
        Some(object_access()),
        Some(npc_access()),
    )));
    args.set_object_access(Some(object_access()));
    args.set_return_to(Some(tile()));
    args.set_deposit_all(true);
    args.set_common_junk(false);
    args.set_hooks_present(
        BANK_NEAREST_HOOK_DEPOSIT | BANK_NEAREST_HOOK_AFTER_DEPOSIT | BANK_NEAREST_HOOK_LOG,
    );
    payloads.push(args);

    let starts = payloads
        .iter()
        .enumerate()
        .map(|(index, args)| {
            let kind = if args.operation() == Operation::BankNearest {
                NativeKind::BankNearest
            } else {
                NativeKind::BankPlan
            };
            SeatStartRef {
                stamp: stamp(6000 + index as u64),
                kind,
                args: SeatStartArgsRef::Bank(args),
            }
        })
        .collect::<Vec<_>>();
    let decisions: [SeatDecisionRef<'_>; 0] = [];
    let cancels: [SeatCancelInput; 0] = [];
    let reqs: [SeatInteractRequest<'_>; 0] = [];
    let input = SeatInteractBatchInput {
        consumed_terminal_seq: 0,
        starts: &starts,
        decisions: &decisions,
        cancels: &cancels,
        mirror_revokes: &[],
        reqs: &reqs,
    };
    let bytes = encode_seat_interact_batch(&input).expect("encode bank starts");
    let decoded = decode_seat_interact_batch(&bytes).expect("decode bank starts");
    assert_eq!(decoded.starts.len(), payloads.len());
    for (start, expected) in decoded.starts.iter().zip(payloads) {
        let kind = if expected.operation() == Operation::BankNearest {
            NativeKind::BankNearest
        } else {
            NativeKind::BankPlan
        };
        assert_eq!(start.kind, kind);
        assert_eq!(start.args, SeatStartArgs::Bank(expected));
    }
}

#[test]
fn bank_start_payload_rejects_mismatches_missing_fields_and_oversize_text() {
    use script::bank::request::{BankRequestError, BankSeatArgs, BankSeatOperation as Operation};

    let display_cases = [
        (
            BankRequestError::NoOperation,
            "bank seat start has no operation",
        ),
        (
            BankRequestError::NativeKindMismatch {
                operation: Operation::BankNearest,
                expected_kind: NativeKind::BankPlan,
            },
            "bank operation BankNearest requires native kind BankPlan",
        ),
        (
            BankRequestError::ObjectOpenFirstPair,
            "object open-first name and op must be supplied together",
        ),
        (
            BankRequestError::OpenFirstNotAccepted {
                operation: Operation::Close,
            },
            "bank operation Close does not accept an open-first object access",
        ),
        (
            BankRequestError::InvalidSnapshotBaseline,
            "bank snapshot baseline must be finite and nonnegative",
        ),
        (
            BankRequestError::UnsafeQuantity,
            "bank quantity is outside the safe integer range",
        ),
        (
            BankRequestError::UnusedFields {
                operation: Operation::DepositAll,
                mask: 0x5,
            },
            "bank operation DepositAll carries unused fields (mask 0x5)",
        ),
        (
            BankRequestError::UnknownCallbackBits {
                operation: Operation::DepositMatch,
                mask: 0x8,
            },
            "bank operation DepositMatch has unknown callback bits 0x8",
        ),
        (
            BankRequestError::OpenObjectMissingAccess,
            "OpenObject requires object_access",
        ),
        (
            BankRequestError::OpenNpcMissingAccess,
            "OpenNpc requires npc_access",
        ),
        (
            BankRequestError::DepositLabelMissingItemName,
            "DepositLabel requires item_name",
        ),
        (
            BankRequestError::DepositLabelMissingMenuOp,
            "DepositLabel requires menu_op",
        ),
        (
            BankRequestError::WithdrawLabelNeedsOneSelector,
            "WithdrawLabel requires exactly one of item_id and item_name",
        ),
        (
            BankRequestError::IdWithdrawLabelNeedsMenuOp,
            "id-based WithdrawLabel requires menu_op and no quantity",
        ),
        (
            BankRequestError::NameWithdrawLabelConflicts,
            "name-based WithdrawLabel cannot combine menu_op and quantity",
        ),
        (
            BankRequestError::WithdrawDeltaNeedsOneSelector,
            "WithdrawDelta requires exactly one of item_id and item_name",
        ),
        (
            BankRequestError::WithdrawDeltaMissingQuantity,
            "WithdrawDelta requires quantity",
        ),
        (
            BankRequestError::WithdrawDeltaInvalidQuantity,
            "WithdrawDelta quantity must be a positive i32",
        ),
        (
            BankRequestError::NameWithdrawDeltaHasLandsAsId,
            "name-based WithdrawDelta does not accept lands_as_id",
        ),
        (
            BankRequestError::WithdrawLoadMissingSelector,
            "WithdrawLoad requires an item selector",
        ),
        (
            BankRequestError::WaitSnapshotAfterMissingBaseline,
            "WaitSnapshotAfter requires baseline_generation",
        ),
        (
            BankRequestError::SelectOriginOutOfBounds,
            "Select origin is outside the supported bank-selection bounds",
        ),
        (
            BankRequestError::TooManyStrings,
            "bank start string count exceeds the start charge bound",
        ),
    ];
    for (error, expected) in display_cases {
        assert_eq!(error.to_string(), expected);
    }
    assert_eq!(
        BankRequestError::TextTooLong { max_bytes: 17 }.to_string(),
        "bank start text exceeds 17 bytes"
    );

    let stamp = || {
        RequestStamp::new(
            RequestId::from_raw(9000).expect("request id"),
            None,
            None,
            api::identity::ExecutionId::first(api::selected::RunKey {
                slot: 1,
                run: 88,
                session: 3,
            }),
        )
        .expect("request stamp")
    };
    let encode = |kind, args: &BankSeatArgs| {
        let starts = [SeatStartRef {
            stamp: stamp(),
            kind,
            args: SeatStartArgsRef::Bank(args),
        }];
        let decisions: [SeatDecisionRef<'_>; 0] = [];
        let cancels: [SeatCancelInput; 0] = [];
        let reqs: [SeatInteractRequest<'_>; 0] = [];
        encode_seat_interact_batch(&SeatInteractBatchInput {
            consumed_terminal_seq: 0,
            starts: &starts,
            decisions: &decisions,
            cancels: &cancels,
            mirror_revokes: &[],
            reqs: &reqs,
        })
    };

    let mut args = BankSeatArgs::new(Operation::BankNearest);
    assert!(encode(NativeKind::BankPlan, &args)
        .expect_err("wrong kind rejected")
        .contains("requires native kind BankNearest"));

    args = BankSeatArgs::new(Operation::OpenObject);
    assert!(encode(NativeKind::BankPlan, &args)
        .expect_err("missing access rejected")
        .contains("requires object_access"));

    args = BankSeatArgs::new(Operation::DepositMatch);
    args.set_hooks_present(1 << 2);
    assert!(encode(NativeKind::BankPlan, &args)
        .expect_err("unknown callback bit rejected")
        .contains("unknown callback bits"));

    args = BankSeatArgs::new(Operation::WithdrawLabel);
    args.set_item_id(Some(995));
    args.set_item_name(Some("Coins".into()));
    assert!(encode(NativeKind::BankPlan, &args)
        .expect_err("conflicting selectors rejected")
        .contains("exactly one of item_id and item_name"));

    args = BankSeatArgs::new(Operation::WithdrawLabel);
    args.set_item_name(Some("Coins".into()));
    args.set_quantity(Some(i64::MIN));
    assert!(encode(NativeKind::BankPlan, &args)
        .expect_err("unsafe integer rejected")
        .contains("safe integer"));

    args = BankSeatArgs::new(Operation::WaitSnapshotAfter);
    assert!(encode(NativeKind::BankPlan, &args)
        .expect_err("missing baseline rejected")
        .contains("requires baseline_generation"));

    args = BankSeatArgs::new(Operation::DepositLabel);
    args.set_item_name(Some("x".repeat(MAX_START_CHARGE + 1)));
    args.set_menu_op(Some("Deposit".into()));
    assert!(encode(NativeKind::BankPlan, &args)
        .expect_err("oversize text rejected")
        .contains("bank start text exceeds"));

    let oversized_wire_name = "x".repeat(MAX_START_CHARGE + 1);
    assert!(
        decode_seat_interact_batch(&raw_seat_batch_with_bank_item_name(&oversized_wire_name,))
            .expect_err("oversized wire string rejected")
            .contains("bank start text exceeds")
    );

    assert!(
        decode_seat_interact_batch(&raw_seat_batch_with_start_kind(SeatKind::BankPlan))
            .expect_err("missing bank payload rejected")
            .contains("bank start has no typed banking arguments")
    );
    assert!(
        decode_seat_interact_batch(&raw_seat_batch_with_start_kind(SeatKind::BankNearest))
            .expect_err("missing nearest-bank payload rejected")
            .contains("bank start has no typed banking arguments")
    );
    assert!(
        decode_seat_interact_batch(&raw_seat_batch_with_bank_operation(BankSeatOperation(255),))
            .expect_err("unknown bank operation rejected")
            .contains("unknown bank seat operation")
    );
    let unused_field_cases = [
        (Operation::OpenBooth, false),
        (Operation::OpenNearest, false),
        (Operation::OpenNearestWorld, false),
        (Operation::OpenObject, false),
        (Operation::OpenNpc, false),
        (Operation::OpenAccess, false),
        (Operation::Open, false),
        (Operation::Select, false),
        (Operation::DepositLabel, true),
        (Operation::WithdrawLabel, false),
        (Operation::WithdrawDelta, false),
        (Operation::WithdrawLoad, false),
        (Operation::DepositAll, false),
        (Operation::DepositKeep, false),
        (Operation::DepositMatch, false),
        (Operation::SetNoteMode, true),
        (Operation::Close, false),
        (Operation::WaitReady, false),
        (Operation::WaitSnapshotAfter, false),
        (Operation::BankNearest, false),
    ];
    for (operation, use_quantity) in unused_field_cases {
        let kind = if operation == Operation::BankNearest {
            NativeKind::BankNearest
        } else {
            NativeKind::BankPlan
        };
        let mut args = BankSeatArgs::new(operation);
        if use_quantity {
            args.set_quantity(Some(1));
        } else {
            args.set_note_mode(true);
        }
        if operation == Operation::DepositLabel {
            args.set_item_name(Some("Coins".into()));
            args.set_menu_op(Some("Deposit".into()));
        }
        let error = encode(kind, &args).expect_err("populated unused field rejected");
        assert!(
            error.contains("carries unused fields"),
            "{operation:?} should reject its unused field, got: {error}"
        );
    }

    for kind in [NativeKind::QuestProgress, NativeKind::Hunt] {
        let args = BankSeatArgs::new(Operation::DepositAll);
        let error = encode(kind, &args).expect_err("bank payload on non-bank start rejected");
        let expected = if kind == NativeKind::Hunt {
            "unsupported typed arguments for native start kind"
        } else {
            "native start arguments do not match the family kind"
        };
        assert!(
            error.contains(expected),
            "{kind:?} should reject a bank payload, got: {error}"
        );
        let error = decode_seat_interact_batch(&raw_seat_batch_with_bank_kind(
            seat_kind_wire(kind).expect("non-gather/combat wire kind"),
            BankSeatOperation::DepositAll,
        ))
        .expect_err("raw bank payload on non-bank start rejected");
        let expected = match kind {
            NativeKind::QuestProgress => "QuestProgress start carries mismatched typed arguments",
            NativeKind::Hunt => "native start carries unsupported typed arguments",
            _ => unreachable!(),
        };
        assert!(
            error.contains(expected),
            "{kind:?} raw decode should reject a bank payload, got: {error}"
        );
    }
}

fn raw_seat_batch_with_bank_kind(kind: SeatKind, operation: BankSeatOperation) -> Vec<u8> {
    let mut builder = FlatBufferBuilder::new();
    let mut bank = BankSeatArgsBuilder::new(&mut builder);
    bank.add_operation(operation);
    let bank = bank.finish();
    // Supply the required family payload too, so a missing-field check
    // cannot hide a regression in the mismatched-bank guard.
    let progress_name =
        (kind == SeatKind::QuestProgress).then(|| builder.create_string("Cook's Assistant"));
    let mut args = SeatArgsBuilder::new(&mut builder);
    args.add_bank(bank);
    if let Some(name) = progress_name {
        args.add_progress_name(name);
    }
    let args = args.finish();
    let mut start = NativeRequestBuilder::new(&mut builder);
    start.add_id(1);
    start.add_kind(kind);
    start.add_args(args);
    let start = start.finish();
    let starts = builder.create_vector(&[start]);
    let decisions = builder.create_vector::<WIPOffset<SeatDecide<'_>>>(&[]);
    let cancels = builder.create_vector::<WIPOffset<SeatCancel<'_>>>(&[]);
    let reqs = builder.create_vector::<WIPOffset<Interact<'_>>>(&[]);
    let mut batch = InteractBatchBuilder::new(&mut builder);
    batch.add_reqs(reqs);
    batch.add_starts(starts);
    batch.add_decisions(decisions);
    batch.add_cancels(cancels);
    let root = batch.finish();
    builder.finish(root, None);
    builder.finished_data().to_vec()
}

fn raw_seat_batch_with_start_kind(kind: SeatKind) -> Vec<u8> {
    let mut builder = FlatBufferBuilder::new();
    let args = SeatArgsBuilder::new(&mut builder).finish();
    let mut start = NativeRequestBuilder::new(&mut builder);
    start.add_id(1);
    start.add_kind(kind);
    start.add_args(args);
    let start = start.finish();
    let starts = builder.create_vector(&[start]);
    let decisions = builder.create_vector::<WIPOffset<SeatDecide<'_>>>(&[]);
    let cancels = builder.create_vector::<WIPOffset<SeatCancel<'_>>>(&[]);
    let reqs = builder.create_vector::<WIPOffset<Interact<'_>>>(&[]);
    let mut batch = InteractBatchBuilder::new(&mut builder);
    batch.add_reqs(reqs);
    batch.add_starts(starts);
    batch.add_decisions(decisions);
    batch.add_cancels(cancels);
    let root = batch.finish();
    builder.finish(root, None);
    builder.finished_data().to_vec()
}

fn raw_seat_batch_with_bank_operation(operation: BankSeatOperation) -> Vec<u8> {
    let mut builder = FlatBufferBuilder::new();
    let mut bank = BankSeatArgsBuilder::new(&mut builder);
    bank.add_operation(operation);
    let bank = bank.finish();
    let mut args = SeatArgsBuilder::new(&mut builder);
    args.add_bank(bank);
    let args = args.finish();
    let mut start = NativeRequestBuilder::new(&mut builder);
    start.add_id(1);
    start.add_kind(SeatKind::BankPlan);
    start.add_args(args);
    let start = start.finish();
    let starts = builder.create_vector(&[start]);
    let decisions = builder.create_vector::<WIPOffset<SeatDecide<'_>>>(&[]);
    let cancels = builder.create_vector::<WIPOffset<SeatCancel<'_>>>(&[]);
    let reqs = builder.create_vector::<WIPOffset<Interact<'_>>>(&[]);
    let mut batch = InteractBatchBuilder::new(&mut builder);
    batch.add_reqs(reqs);
    batch.add_starts(starts);
    batch.add_decisions(decisions);
    batch.add_cancels(cancels);
    let root = batch.finish();
    builder.finish(root, None);
    builder.finished_data().to_vec()
}

fn raw_seat_batch_with_bank_item_name(item_name: &str) -> Vec<u8> {
    let mut builder = FlatBufferBuilder::new();
    let item_name = builder.create_string(item_name);
    let menu_op = builder.create_string("Deposit");
    let mut bank = BankSeatArgsBuilder::new(&mut builder);
    bank.add_operation(BankSeatOperation::DepositLabel);
    bank.add_item_name(item_name);
    bank.add_menu_op(menu_op);
    let bank = bank.finish();
    let mut args = SeatArgsBuilder::new(&mut builder);
    args.add_bank(bank);
    let args = args.finish();
    let mut start = NativeRequestBuilder::new(&mut builder);
    start.add_id(1);
    start.add_kind(SeatKind::BankPlan);
    start.add_args(args);
    let start = start.finish();
    let starts = builder.create_vector(&[start]);
    let decisions = builder.create_vector::<WIPOffset<SeatDecide<'_>>>(&[]);
    let cancels = builder.create_vector::<WIPOffset<SeatCancel<'_>>>(&[]);
    let reqs = builder.create_vector::<WIPOffset<Interact<'_>>>(&[]);
    let mut batch = InteractBatchBuilder::new(&mut builder);
    batch.add_reqs(reqs);
    batch.add_starts(starts);
    batch.add_decisions(decisions);
    batch.add_cancels(cancels);
    let root = batch.finish();
    builder.finish(root, None);
    builder.finished_data().to_vec()
}

fn raw_seat_batch_with_start_count(count: usize) -> Vec<u8> {
    let mut builder = FlatBufferBuilder::new();
    let mut starts = Vec::with_capacity(count);
    for index in 0..count {
        let args = SeatArgsBuilder::new(&mut builder).finish();
        let mut start = NativeRequestBuilder::new(&mut builder);
        start.add_id(index as u64 + 1);
        start.add_kind(SeatKind::Hunt);
        start.add_args(args);
        starts.push(start.finish());
    }
    let starts = builder.create_vector(&starts);
    let decisions = builder.create_vector::<WIPOffset<SeatDecide<'_>>>(&[]);
    let cancels = builder.create_vector::<WIPOffset<SeatCancel<'_>>>(&[]);
    let reqs = builder.create_vector::<WIPOffset<Interact<'_>>>(&[]);
    let mut batch = InteractBatchBuilder::new(&mut builder);
    batch.add_reqs(reqs);
    batch.add_starts(starts);
    batch.add_decisions(decisions);
    batch.add_cancels(cancels);
    let root = batch.finish();
    builder.finish(root, None);
    builder.finished_data().to_vec()
}
fn raw_seat_batch_with_mirror_revokes(rows: &[(u64, u64)]) -> Vec<u8> {
    let mut builder = FlatBufferBuilder::new();
    let mut revokes = Vec::with_capacity(rows.len());
    for &(owner, seq) in rows {
        let mut revoke = MirrorRevokeBuilder::new(&mut builder);
        revoke.add_owner(owner);
        revoke.add_seq(seq);
        revokes.push(revoke.finish());
    }
    let revokes = builder.create_vector(&revokes);
    let reqs = builder.create_vector::<WIPOffset<Interact<'_>>>(&[]);
    let mut batch = InteractBatchBuilder::new(&mut builder);
    batch.add_reqs(reqs);
    batch.add_mirror_revokes(revokes);
    let root = batch.finish();
    builder.finish(root, None);
    builder.finished_data().to_vec()
}
fn raw_seat_batch_with_mirror_owner(lineage: u64, mirror_owner: u64) -> Vec<u8> {
    let mut builder = FlatBufferBuilder::new();
    let op = builder.create_string("close");
    let mut row = InteractBuilder::new(&mut builder);
    row.add_op(op);
    row.add_lineage(lineage);
    row.add_mirror_owner(mirror_owner);
    let row = row.finish();
    let reqs = builder.create_vector(&[row]);
    let mut batch = InteractBatchBuilder::new(&mut builder);
    batch.add_reqs(reqs);
    let root = batch.finish();
    builder.finish(root, None);
    builder.finished_data().to_vec()
}

fn raw_seat_batch_with_cancel_reason(reason: SeatCancelReason) -> Vec<u8> {
    let mut builder = FlatBufferBuilder::new();
    let mut cancel = SeatCancelBuilder::new(&mut builder);
    cancel.add_of(1);
    cancel.add_reason(reason);
    let cancel = cancel.finish();
    let starts = builder.create_vector::<WIPOffset<NativeRequest<'_>>>(&[]);
    let decisions = builder.create_vector::<WIPOffset<SeatDecide<'_>>>(&[]);
    let cancels = builder.create_vector(&[cancel]);
    let reqs = builder.create_vector::<WIPOffset<Interact<'_>>>(&[]);
    let mut batch = InteractBatchBuilder::new(&mut builder);
    batch.add_reqs(reqs);
    batch.add_starts(starts);
    batch.add_decisions(decisions);
    batch.add_cancels(cancels);
    let root = batch.finish();
    builder.finish(root, None);
    builder.finished_data().to_vec()
}
fn raw_seat_batch_with_decision_answer_size(size: usize) -> Vec<u8> {
    let mut builder = FlatBufferBuilder::new();
    let answer_bytes = vec![0u8; size];
    let answer = builder.create_vector(&answer_bytes);
    let mut decision = SeatDecideBuilder::new(&mut builder);
    decision.add_of(1);
    decision.add_decision_seq(1);
    decision.add_answer(answer);
    let decision = decision.finish();
    let starts = builder.create_vector::<WIPOffset<NativeRequest<'_>>>(&[]);
    let decisions = builder.create_vector(&[decision]);
    let cancels = builder.create_vector::<WIPOffset<SeatCancel<'_>>>(&[]);
    let reqs = builder.create_vector::<WIPOffset<Interact<'_>>>(&[]);
    let mut batch = InteractBatchBuilder::new(&mut builder);
    batch.add_reqs(reqs);
    batch.add_starts(starts);
    batch.add_decisions(decisions);
    batch.add_cancels(cancels);
    let root = batch.finish();
    builder.finish(root, None);
    builder.finished_data().to_vec()
}

fn raw_snapshot_with_seat_phase(phase: SeatPhase) -> Vec<u8> {
    let mut builder = FlatBufferBuilder::new();
    let mut live = SeatLiveBuilder::new(&mut builder);
    live.add_id(1);
    live.add_phase(phase);
    let live = live.finish();
    let live = builder.create_vector(&[live]);
    let results = builder.create_vector::<WIPOffset<SeatResult<'_>>>(&[]);
    let mut snapshot = SnapshotBuilder::new(&mut builder);
    snapshot.add_tick(1);
    snapshot.add_seat_live(live);
    snapshot.add_seat_results(results);
    let root = snapshot.finish();
    builder.finish(root, None);
    builder.finished_data().to_vec()
}

fn raw_snapshot_with_seat_counts(live_count: usize, result_count: usize) -> Vec<u8> {
    let mut builder = FlatBufferBuilder::new();
    let mut live_rows = Vec::with_capacity(live_count);
    for index in 0..live_count {
        let mut live = SeatLiveBuilder::new(&mut builder);
        live.add_id(index as u64 + 1);
        live.add_phase(SeatPhase::Working);
        live_rows.push(live.finish());
    }
    let live = builder.create_vector(&live_rows);
    let mut result_rows = Vec::with_capacity(result_count);
    for index in 0..result_count {
        let mut outcome = SeatOutcomeBuilder::new(&mut builder);
        outcome.add_kind(SeatOutcomeKind::Done);
        let outcome = outcome.finish();
        let mut result = SeatResultBuilder::new(&mut builder);
        result.add_id(index as u64 + 1000);
        result.add_terminal_seq(index as u64 + 1);
        result.add_outcome(outcome);
        result_rows.push(result.finish());
    }
    let results = builder.create_vector(&result_rows);
    let mut snapshot = SnapshotBuilder::new(&mut builder);
    snapshot.add_tick(1);
    snapshot.add_seat_live(live);
    snapshot.add_seat_results(results);
    let root = snapshot.finish();
    builder.finish(root, None);
    builder.finished_data().to_vec()
}

fn raw_snapshot_with_seat_outcome(
    kind: SeatOutcomeKind,
    refusal: SeatRefusal,
    abort_reason: SeatAbortReason,
) -> Vec<u8> {
    let mut builder = FlatBufferBuilder::new();
    let mut outcome = SeatOutcomeBuilder::new(&mut builder);
    outcome.add_kind(kind);
    outcome.add_refusal(refusal);
    outcome.add_abort_reason(abort_reason);
    let outcome = outcome.finish();
    let mut result = SeatResultBuilder::new(&mut builder);
    result.add_id(1);
    result.add_terminal_seq(1);
    result.add_outcome(outcome);
    let result = result.finish();
    let live = builder.create_vector::<WIPOffset<SeatLive<'_>>>(&[]);
    let results = builder.create_vector(&[result]);
    let mut snapshot = SnapshotBuilder::new(&mut builder);
    snapshot.add_tick(1);
    snapshot.add_seat_live(live);
    snapshot.add_seat_results(results);
    let root = snapshot.finish();
    builder.finish(root, None);
    builder.finished_data().to_vec()
}

fn raw_snapshot_with_prompt_args_size(size: usize) -> Vec<u8> {
    let mut builder = FlatBufferBuilder::new();
    let args_bytes = vec![0u8; size];
    let args = builder.create_vector(&args_bytes);
    let point = builder.create_string("target");
    let mut prompt = SeatPromptBuilder::new(&mut builder);
    prompt.add_seq(1);
    prompt.add_point(point);
    prompt.add_args(args);
    let prompt = prompt.finish();
    let mut live = SeatLiveBuilder::new(&mut builder);
    live.add_id(1);
    live.add_phase(SeatPhase::Waiting);
    live.add_prompt(prompt);
    let live = live.finish();
    let live = builder.create_vector(&[live]);
    let results = builder.create_vector::<WIPOffset<SeatResult<'_>>>(&[]);
    let mut snapshot = SnapshotBuilder::new(&mut builder);
    snapshot.add_tick(1);
    snapshot.add_seat_live(live);
    snapshot.add_seat_results(results);
    let root = snapshot.finish();
    builder.finish(root, None);
    builder.finished_data().to_vec()
}

fn raw_snapshot_with_outcome_value_size(size: usize) -> Vec<u8> {
    let mut builder = FlatBufferBuilder::new();
    let value_bytes = vec![0u8; size];
    let value = builder.create_vector(&value_bytes);
    let mut outcome = SeatOutcomeBuilder::new(&mut builder);
    outcome.add_kind(SeatOutcomeKind::Done);
    outcome.add_value(value);
    let outcome = outcome.finish();
    let mut result = SeatResultBuilder::new(&mut builder);
    result.add_id(1);
    result.add_terminal_seq(1);
    result.add_outcome(outcome);
    let result = result.finish();
    let live = builder.create_vector::<WIPOffset<SeatLive<'_>>>(&[]);
    let results = builder.create_vector(&[result]);
    let mut snapshot = SnapshotBuilder::new(&mut builder);
    snapshot.add_tick(1);
    snapshot.add_seat_live(live);
    snapshot.add_seat_results(results);
    let root = snapshot.finish();
    builder.finish(root, None);
    builder.finished_data().to_vec()
}

#[test]
fn seat_snapshot_decoder_rejects_terminal_enum_defects() {
    assert!(decode_snapshot(&raw_snapshot_with_seat_outcome(
        SeatOutcomeKind::None,
        SeatRefusal::None,
        SeatAbortReason::None,
    ))
    .expect_err("None outcome")
    .contains("no outcome kind"));
    assert!(decode_snapshot(&raw_snapshot_with_seat_outcome(
        SeatOutcomeKind(255),
        SeatRefusal::None,
        SeatAbortReason::None,
    ))
    .expect_err("unknown outcome kind")
    .contains("inconsistent outcome fields"));
    assert!(decode_snapshot(&raw_snapshot_with_seat_outcome(
        SeatOutcomeKind::Refused,
        SeatRefusal::ArgsTooLarge,
        SeatAbortReason::None,
    ))
    .expect_err("local refusal")
    .contains("ArgsTooLarge"));
    assert!(decode_snapshot(&raw_snapshot_with_seat_outcome(
        SeatOutcomeKind::Refused,
        SeatRefusal(255),
        SeatAbortReason::None,
    ))
    .expect_err("unknown refusal")
    .contains("unknown refusal enum"));
    assert!(decode_snapshot(&raw_snapshot_with_seat_outcome(
        SeatOutcomeKind::Aborted,
        SeatRefusal::None,
        SeatAbortReason(255),
    ))
    .expect_err("unknown abort reason")
    .contains("unknown abort enum"));
}

#[test]
fn seat_wire_binary_vectors_share_the_start_charge_cap() {
    let size = MAX_SEAT_BINARY_BYTES + 1;
    assert!(
        decode_seat_interact_batch(&raw_seat_batch_with_decision_answer_size(size))
            .expect_err("decoded answer cap")
            .contains("answer length")
    );
    assert!(decode_snapshot(&raw_snapshot_with_prompt_args_size(size))
        .expect_err("decoded prompt-args cap")
        .contains("prompt args exceed cap"));
    assert!(decode_snapshot(&raw_snapshot_with_outcome_value_size(size))
        .expect_err("decoded terminal value cap")
        .contains("outcome value exceeds cap"));

    let id = RequestId::from_raw(1).expect("live id");
    let live = [SeatEntry {
        id,
        parent: None,
        kind: NativeKind::Hunt,
        origin: api::script_contract::ChildOrigin::Started,
        depth: 0,
        decisions_consumed: 0,
        prompt: Some(1),
    }];
    let args = vec![0u8; size];
    let details = [SeatLiveDetails {
        id,
        phase: NativePhase::Waiting,
        prompt: Some(SeatPromptInput {
            sequence: DecisionSequence::from_raw(1).expect("prompt sequence"),
            point: "target",
            args: &args,
        }),
    }];
    assert!(SeatPageInput::new(&live, &[], &details, 0)
        .err()
        .expect("producer prompt-args cap")
        .to_string()
        .contains("prompt args length"));
}

#[test]
fn seat_snapshot_decoder_enforces_live_and_result_vector_caps() {
    assert!(
        decode_snapshot(&raw_snapshot_with_seat_counts(MAX_SEAT_LIVE + 1, 0))
            .expect_err("decoded live cap")
            .contains("live vector length")
    );
    assert!(
        decode_snapshot(&raw_snapshot_with_seat_counts(0, MAX_SEAT_RESULTS + 1))
            .expect_err("decoded result cap")
            .contains("result vector length")
    );
}

#[test]
fn seat_batch_vector_and_binary_bounds_are_enforced() {
    use script::interact::InteractReq;

    let stamp = |raw| {
        RequestStamp::new(
            RequestId::from_raw(raw).expect("request id"),
            None,
            None,
            api::identity::ExecutionId::first(api::selected::RunKey {
                slot: 1,
                run: 77,
                session: 2,
            }),
        )
        .expect("request stamp")
    };
    let empty_starts: [SeatStartRef<'_>; 0] = [];
    let empty_decisions: [SeatDecisionRef<'_>; 0] = [];
    let empty_cancels: [SeatCancelInput; 0] = [];
    let empty_reqs: [SeatInteractRequest<'_>; 0] = [];

    let too_many_starts = (0..=MAX_SEAT_STARTS)
        .map(|index| SeatStartRef {
            stamp: stamp(1000 + index as u64),
            kind: NativeKind::Hunt,
            args: SeatStartArgsRef::Empty,
        })
        .collect::<Vec<_>>();
    let input = SeatInteractBatchInput {
        consumed_terminal_seq: 0,
        starts: &too_many_starts,
        decisions: &empty_decisions,
        cancels: &empty_cancels,
        mirror_revokes: &[],
        reqs: &empty_reqs,
    };
    assert!(encode_seat_interact_batch(&input)
        .expect_err("start cap")
        .contains("starts vector length"));
    assert!(
        decode_seat_interact_batch(&raw_seat_batch_with_start_count(MAX_SEAT_STARTS + 1))
            .expect_err("decoded start cap")
            .contains("starts vector length")
    );

    let target = RequestId::from_raw(2000).expect("decision target");
    let sequence = DecisionSequence::from_raw(1).expect("decision sequence");
    let too_many_decisions = (0..=MAX_SEAT_DECISIONS)
        .map(|_| SeatDecisionRef {
            of: target,
            sequence,
            answer: &[],
        })
        .collect::<Vec<_>>();
    let input = SeatInteractBatchInput {
        consumed_terminal_seq: 0,
        starts: &empty_starts,
        decisions: &too_many_decisions,
        cancels: &empty_cancels,
        mirror_revokes: &[],
        reqs: &empty_reqs,
    };
    assert!(encode_seat_interact_batch(&input)
        .expect_err("decision cap")
        .contains("decisions vector length"));

    let too_many_cancels = vec![
        SeatCancelInput {
            of: target,
            reason: CallbackCancelReason::HookThrew,
        };
        MAX_SEAT_CANCELS + 1
    ];
    let input = SeatInteractBatchInput {
        consumed_terminal_seq: 0,
        starts: &empty_starts,
        decisions: &empty_decisions,
        cancels: &too_many_cancels,
        mirror_revokes: &[],
        reqs: &empty_reqs,
    };
    assert!(encode_seat_interact_batch(&input)
        .expect_err("cancel cap")
        .contains("cancels vector length"));
    let too_many_mirror_revokes = (0..=MAX_SEAT_MIRROR_REVOKES)
        .map(|index| SeatMirrorRevoke {
            owner: RequestId::from_raw(index as u64 + 1).expect("mirror owner"),
            seq: index as u64 + 1,
        })
        .collect::<Vec<_>>();
    let input = SeatInteractBatchInput {
        consumed_terminal_seq: 0,
        starts: &empty_starts,
        decisions: &empty_decisions,
        cancels: &empty_cancels,
        mirror_revokes: &too_many_mirror_revokes,
        reqs: &empty_reqs,
    };
    assert!(encode_seat_interact_batch(&input)
        .expect_err("mirror revoke encoder cap")
        .contains("mirror revoke vector length"));
    let raw_revokes = too_many_mirror_revokes
        .iter()
        .map(|revoke| (revoke.owner.get(), revoke.seq))
        .collect::<Vec<_>>();
    assert!(
        decode_seat_interact_batch(&raw_seat_batch_with_mirror_revokes(&raw_revokes))
            .expect_err("mirror revoke decoder cap")
            .contains("mirror revoke vector length")
    );

    let requests = vec![InteractReq::Close; MAX_SEAT_GAMEPLAY_ROWS + 1];
    let gameplay = requests
        .iter()
        .map(|request| SeatInteractRequest {
            lineage: None,
            mirror_owner: None,
            request,
        })
        .collect::<Vec<_>>();
    let input = SeatInteractBatchInput {
        consumed_terminal_seq: 0,
        starts: &empty_starts,
        decisions: &empty_decisions,
        cancels: &empty_cancels,
        mirror_revokes: &[],
        reqs: &gameplay,
    };
    assert!(encode_seat_interact_batch(&input)
        .expect_err("gameplay cap")
        .contains("gameplay row count"));

    let large_answer = vec![0; MAX_SEAT_BINARY_BYTES + 1];
    let overbound_decision = [SeatDecisionRef {
        of: target,
        sequence,
        answer: &large_answer,
    }];
    let input = SeatInteractBatchInput {
        consumed_terminal_seq: 0,
        starts: &empty_starts,
        decisions: &overbound_decision,
        cancels: &empty_cancels,
        mirror_revokes: &[],
        reqs: &empty_reqs,
    };
    assert!(encode_seat_interact_batch(&input)
        .expect_err("answer byte cap")
        .contains("answer length"));
}
#[test]
fn seat_mirror_revokes_require_unique_owners_and_contiguous_nonzero_sequences() {
    for (rows, expected) in [
        (&[(41, 20), (42, 22)][..], "not contiguous"),
        (&[(0, 20)][..], "no positive owner"),
        (&[(41, 0)][..], "zero sequence"),
        (
            &[(41, 20), (41, 21)][..],
            "duplicate seat mirror revoke owner",
        ),
    ] {
        assert!(
            decode_seat_interact_batch(&raw_seat_batch_with_mirror_revokes(rows))
                .expect_err("invalid mirror revokes")
                .contains(expected)
        );
    }

    let starts: [SeatStartRef<'_>; 0] = [];
    let decisions: [SeatDecisionRef<'_>; 0] = [];
    let cancels: [SeatCancelInput; 0] = [];
    let reqs: [SeatInteractRequest<'_>; 0] = [];
    let mirror_revokes = [
        SeatMirrorRevoke {
            owner: RequestId::from_raw(41).expect("mirror owner"),
            seq: 20,
        },
        SeatMirrorRevoke {
            owner: RequestId::from_raw(42).expect("mirror owner"),
            seq: 22,
        },
    ];
    let input = SeatInteractBatchInput {
        consumed_terminal_seq: 0,
        starts: &starts,
        decisions: &decisions,
        cancels: &cancels,
        mirror_revokes: &mirror_revokes,
        reqs: &reqs,
    };
    assert!(encode_seat_interact_batch(&input)
        .expect_err("noncontiguous producer sequence")
        .contains("not contiguous"));
}
#[test]
fn seat_mirror_owner_and_lineage_collision_is_rejected() {
    use script::interact::InteractReq;

    let id = RequestId::from_raw(41).expect("shared request id");
    let request = InteractReq::Close;
    let row = [SeatInteractRequest {
        lineage: Some(id),
        mirror_owner: Some(id),
        request: &request,
    }];
    let starts: [SeatStartRef<'_>; 0] = [];
    let decisions: [SeatDecisionRef<'_>; 0] = [];
    let cancels: [SeatCancelInput; 0] = [];
    let input = SeatInteractBatchInput {
        consumed_terminal_seq: 0,
        starts: &starts,
        decisions: &decisions,
        cancels: &cancels,
        mirror_revokes: &[],
        reqs: &row,
    };
    assert!(encode_seat_interact_batch(&input)
        .expect_err("encoder rejects colliding IDs")
        .contains("collides with captured seat lineage"));
    assert!(
        decode_seat_interact_batch(&raw_seat_batch_with_mirror_owner(41, 41))
            .expect_err("decoder rejects colliding IDs")
            .contains("collides with captured seat lineage")
    );
}

#[test]
fn seat_batch_decoder_rejects_missing_lineage_and_unknown_enums() {
    use script::interact::InteractReq;

    let legacy = encode_interact_batch(&[InteractReq::Close]);
    assert!(decode_seat_interact_batch(&legacy)
        .expect_err("missing physical lineage must fail")
        .contains("missing captured lineage"));
    assert!(
        decode_seat_interact_batch(&raw_seat_batch_with_start_kind(SeatKind(255)))
            .expect_err("unknown family enum must fail")
            .contains("unknown family kind")
    );
    assert!(
        decode_seat_interact_batch(&raw_seat_batch_with_cancel_reason(SeatCancelReason(255)))
            .expect_err("unknown cancellation enum must fail")
            .contains("unknown reason")
    );
    assert!(
        decode_snapshot(&raw_snapshot_with_seat_phase(SeatPhase(255)))
            .expect_err("unknown phase enum must fail")
            .contains("unknown phase enum")
    );
}
