//! Interact batch codec round trips and buffer reuse.

use super::*;

/// Task 8 — interact `npc` + label round-trips through the batch codec.
#[test]
fn encode_decode_interact_npc_pick_round_trips() {
    let reqs = vec![InteractReq::Npc {
        name: "Chicken".into(),
        action: "Pick".into(),
        index: None,
    }];
    let bytes = encode_interact_batch(&reqs);
    let got = decode_interact_batch(&bytes).expect("interact batch decodes");
    assert_eq!(got, reqs);
}

#[test]
fn encode_decode_interact_use_widget_on_target_id_round_trips() {
    let request = InteractReq::UseWidgetOn {
        component_id: 1922,
        kind: "npc".into(),
        target_name: Some("Cow".into()),
        x: 3220,
        z: 3220,
        level: 0,
        index: Some(7),
        target_id: Some(81),
        target_item_id: None,
        target_item_slot: None,
    };
    let bytes = encode_interact_batch(std::slice::from_ref(&request));
    assert_eq!(
        decode_interact_batch(&bytes).expect("decode NPC target interaction"),
        vec![request]
    );
}

#[test]
fn progress_read_wire_carries_journal_mode() {
    let bytes = encode_interact_batch(&[InteractReq::ProgressRead {
        request_id: 42,
        name: "Cook's Assistant".into(),
        journal_only: true,
    }]);
    let batch = InteractBatch::from_bytes(&bytes).expect("decode progress-read wire");
    let row = batch.reqs().expect("progress-read row").get(0);
    assert_eq!(row.op(), Some("progress-read"));
    assert_eq!(row.request_id(), 42);
    assert_eq!(row.name(), Some("Cook's Assistant"));
    assert!(row.progress_journal_only());
}

#[test]
fn continue_dialog_optional_component_round_trips() {
    let requests = [
        InteractReq::ContinueDialog { component_id: None },
        InteractReq::ContinueDialog {
            component_id: Some(0),
        },
        InteractReq::ContinueDialog {
            component_id: Some(104),
        },
    ];
    let bytes = encode_interact_batch(&requests);
    assert_eq!(decode_interact_batch(&bytes).unwrap(), requests);
    assert_eq!(
        serde_json::from_value::<InteractReq>(serde_json::json!({ "op": "continue" })).unwrap(),
        requests[0]
    );
    assert_eq!(
        serde_json::from_value::<InteractReq>(serde_json::json!({
            "op": "continue", "component_id": 104
        }))
        .unwrap(),
        requests[2]
    );
}

#[test]
fn encode_decode_run_policy_replacements_round_trip() {
    use api::run_policy::{RunEnergyMin, RunPolicyOverride};

    let reqs = vec![
        InteractReq::RunPolicyOverride {
            policy: Some(RunPolicyOverride {
                run_auto: Some(false),
                energy_min: Some(RunEnergyMin::Floor(80)),
            }),
        },
        InteractReq::RunPolicyOverride {
            policy: Some(RunPolicyOverride {
                run_auto: Some(true),
                energy_min: Some(RunEnergyMin::NotANumber),
            }),
        },
        InteractReq::RunPolicyOverride {
            policy: Some(RunPolicyOverride::default()),
        },
        InteractReq::RunPolicyOverride { policy: None },
    ];
    let bytes = encode_interact_batch(&reqs);
    let got = decode_interact_batch(&bytes).expect("run-policy batch decodes");
    assert_eq!(got, reqs);
}

/// `wear` and `unequip` share the name slot; the op string keeps a
/// removal from decoding as a wear of the same item.
#[test]
fn encode_decode_interact_wear_and_unequip_round_trip() {
    let reqs = vec![
        InteractReq::Wear {
            name: "Iron chainbody".into(),
            id: Some(1101),
            slot: Some(0),
        },
        InteractReq::Unequip {
            name: "Iron chainbody".into(),
        },
    ];
    let bytes = encode_interact_batch(&reqs);
    let got = decode_interact_batch(&bytes).expect("interact batch decodes");
    assert_eq!(got, reqs);
}

/// A spell cast onto a pack, ground or loc target carries the exact row
/// (item ID and slot) across the wire; an absent identity stays absent.
#[test]
fn encode_decode_interact_use_widget_on_keeps_the_exact_target_row() {
    let reqs = vec![
        InteractReq::UseWidgetOn {
            component_id: 1176,
            kind: "held".into(),
            target_name: Some("Sapphire ring".into()),
            x: 0,
            z: 0,
            level: 0,
            index: None,
            target_item_id: Some(1637),
            target_item_slot: Some(9),
            target_id: None,
        },
        InteractReq::UseWidgetOn {
            component_id: 1176,
            kind: "held".into(),
            target_name: Some("Sapphire ring".into()),
            x: 0,
            z: 0,
            level: 0,
            index: None,
            target_item_id: None,
            target_item_slot: None,
            target_id: None,
        },
    ];
    let bytes = encode_interact_batch(&reqs);
    let got = decode_interact_batch(&bytes).expect("interact batch decodes");
    assert_eq!(got, reqs);
}

/// `abort-walk` crosses the wire as its own op, in batch order, so the
/// host stops the follow before the click queued after it.
#[test]
fn encode_decode_interact_abort_walk_keeps_its_place_in_the_batch() {
    let reqs = vec![
        InteractReq::AbortWalk { request_id: 42 },
        InteractReq::Loc {
            x: 7,
            z: 5,
            level: 0,
            action: "Open".into(),
            id: Some(1530),
        },
    ];
    let bytes = encode_interact_batch(&reqs);
    let got = decode_interact_batch(&bytes).expect("interact batch decodes");
    assert_eq!(got, reqs);
}

/// `puzzle-move` round-trips on the reused Interact slots (id / slot /
/// component / generation) even when a bank row carries the same four
/// numbers: the op string is the discriminator, and the operation slot
/// the component family needs stays unset for the board row.
#[test]
fn encode_decode_interact_puzzle_move_round_trips_beside_a_bank_row() {
    let reqs = vec![
        InteractReq::PuzzleMove {
            id: 2749,
            slot: 0,
            component: 6600,
            generation: 3,
        },
        InteractReq::InvButton {
            id: 2749,
            slot: 0,
            component: 6600,
            operation: 5,
            bank_generation: 3,
        },
    ];
    let bytes = encode_interact_batch(&reqs);
    let got = decode_interact_batch(&bytes).expect("interact batch decodes");
    assert_eq!(
        got, reqs,
        "the op string decides the variant, not the slots"
    );
}

#[test]
fn encode_decode_interact_key_down_and_enter_up_round_trips() {
    let reqs = vec![
        InteractReq::Key {
            down: true,
            key: "2".into(),
            code: "2".into(),
        },
        InteractReq::Key {
            down: false,
            key: "Enter".into(),
            code: "Enter".into(),
        },
    ];
    let bytes = encode_interact_batch(&reqs);
    let got = decode_interact_batch(&bytes).expect("key batch decodes");
    assert_eq!(got, reqs);
}

#[test]
fn decode_interact_unknown_op_still_fails_the_batch() {
    let bytes = encode_interact_batch(&[InteractReq::Key {
        down: true,
        key: "2".into(),
        code: String::new(),
    }]);
    let got = decode_interact_batch(&bytes).expect("empty code still decodes");
    assert_eq!(
        got,
        vec![InteractReq::Key {
            down: true,
            key: "2".into(),
            code: String::new(),
        }]
    );
    assert!(
        decode_interact_batch(b"not a batch").is_err(),
        "unknown bytes fail closed"
    );
}

#[test]
fn old_snapshot_without_optional_tables_remains_valid() {
    let mut builder = FlatBufferBuilder::new();
    let mut snapshot = SnapshotBuilder::new(&mut builder);
    snapshot.add_tick(3);
    let root = snapshot.finish();
    builder.finish(root, None);

    let decoded = Snapshot::from_bytes(builder.finished_data()).expect("old snapshot verifies");
    assert_eq!(decoded.tick(), 3);
    assert!(!decoded.has_api_progress());
}

#[test]
fn encode_decode_interact_mouse_center_and_up_round_trips() {
    let reqs = vec![
        InteractReq::Mouse {
            down: true,
            x: 382.5,
            y: 251.5,
            button: 0,
            identity: 7,
        },
        InteractReq::Mouse {
            down: false,
            x: 382.5,
            y: 251.5,
            button: 0,
            identity: 7,
        },
        InteractReq::Key {
            down: true,
            key: "2".into(),
            code: "2".into(),
        },
    ];
    let bytes = encode_interact_batch(&reqs);
    let got = decode_interact_batch(&bytes).expect("mouse batch decodes");
    assert_eq!(got, reqs);
}

#[test]
fn encode_decode_mouse_preserves_negative_fraction() {
    let reqs = vec![InteractReq::Mouse {
        down: true,
        x: -0.25,
        y: 10.0,
        button: 0,
        identity: 0,
    }];
    let bytes = encode_interact_batch(&reqs);
    let got = decode_interact_batch(&bytes).expect("neg fraction decodes");
    match &got[0] {
        InteractReq::Mouse { x, y, .. } => {
            assert!((*x - -0.25).abs() < 1e-12, "{x}");
            assert!((*y - 10.0).abs() < 1e-12, "{y}");
        }
        other => panic!("{other:?}"),
    }
}

/// Task 8 fix — delta with mask set clears optional `chat_text`.
#[test]
fn optional_string_delta_clears_chat_text() {
    let mut input = empty_input(1);
    input.chat_text = Some("hi");
    let (keyframe, fp) = encode_snapshot_delta(None, &input, false);
    let kf = decode_snapshot(&keyframe).expect("keyframe");
    assert_eq!(kf.chat_text(), Some("hi"));

    input.chat_text = None;
    let (delta, _) = encode_snapshot_delta(Some(&fp), &input, false);
    let view = decode_snapshot(&delta).expect("delta");
    assert!(
        view.has_chat_text(),
        "cleared chat_text is present in delta"
    );
    assert_eq!(view.chat_text(), Some(""), "None encodes as empty string");
}

/// Task 8 fix — delta with mask set clears optional `my_name`.
#[test]
fn optional_string_delta_clears_my_name() {
    let mut input = empty_input(1);
    input.my_name = Some("Alice");
    let (keyframe, fp) = encode_snapshot_delta(None, &input, false);
    let kf = decode_snapshot(&keyframe).expect("keyframe");
    assert_eq!(kf.my_name(), Some("Alice"));

    input.my_name = None;
    let (delta, _) = encode_snapshot_delta(Some(&fp), &input, false);
    let view = decode_snapshot(&delta).expect("delta");
    assert!(view.has_my_name(), "cleared my_name is present in delta");
    assert_eq!(view.my_name(), Some(""), "None encodes as empty string");
}

#[test]
fn held_wire_roundtrip_retains_legacy_unspecified_slot() {
    let request = InteractReq::Held {
        name: "Logs".into(),
        action: "Drop".into(),
        slot: None,
        target_item_id: None,
    };
    assert_eq!(
        decode_interact_batch(&encode_interact_batch(std::slice::from_ref(&request))).unwrap(),
        vec![request]
    );
}

#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "slot-exact Held is native-only")]
fn slot_exact_held_cannot_cross_the_isolate_wire() {
    encode_interact_batch(&[InteractReq::Held {
        name: "Logs".into(),
        action: "Drop".into(),
        slot: Some(7),
        target_item_id: None,
    }]);
}

#[test]
fn native_held_op_has_no_accepted_isolate_wire_form() {
    let request = InteractReq::HeldOp {
        item_id: 590,
        slot: 0,
        operation: 2,
    };
    assert!(seat_interact_class(&request).is_err());
    let bytes = encode_interact_batch(std::slice::from_ref(&request));
    let error = decode_interact_batch(&bytes).expect_err("held-op is not a JS wire op");
    assert!(error.contains("unknown interact op: held-op"), "{error}");
}

/// One reusable builder encodes snapshot, then paint, then interact —
/// the per-slot / per-V8 buffer, reset between messages, never a
/// JSON document and never `FlatBufferBuilder::new()` per tick.
#[test]
fn one_isolate_buf_encodes_snapshot_then_paint_then_interact() {
    let mut buf = IsolateBuf::new();
    let bytes = buf.encode_snapshot(&empty_input(1));
    let snap = Snapshot::from_bytes(&bytes).expect("snapshot");
    assert_eq!(snap.tick(), 1);

    let reqs = vec![
        InteractReq::Held {
            name: "Bones".into(),
            action: "Bury".into(),
            slot: None,
            target_item_id: None,
        },
        InteractReq::Walk {
            x: 1,
            z: 2,
            level: 0,
            allow_teleports: true,
            allow_wilderness: false,
            allow_bank_fetch: false,
            allow_prereq_dialogue: None,
            allow_quest_start: None,
            request_id: 9,
            track_door_crossing: false,
            avoid: Vec::new(),
            cross: Vec::new(),
        },
        InteractReq::WalkNear {
            x: 2656,
            z: 3286,
            level: 0,
            radius: 3,
            compat_tile_intent: false,
            allow_teleports: false,
            allow_wilderness: false,
            allow_bank_fetch: false,
            allow_prereq_dialogue: None,
            allow_quest_start: None,
            request_id: 0,
            track_door_crossing: false,
            avoid: Vec::new(),
            cross: Vec::new(),
        },
        InteractReq::WalkTo {
            x: 3,
            z: 4,
            level: 0,
        },
        InteractReq::NoteProgress,
        InteractReq::LoopSettled,
        InteractReq::WaitEnqueued,
        InteractReq::WaitSettled,
        InteractReq::RecoveryAnchor {
            x: 10,
            z: 20,
            level: 1,
        },
        InteractReq::RecoveryAnchorNone,
    ];
    let ibytes = buf.encode_interact_batch(&reqs);
    let got = decode_interact_batch(&ibytes).expect("interact");
    assert_eq!(got, reqs);
}

#[test]
fn walk_find_options_roundtrip_through_interact_batch() {
    let reqs = vec![
        InteractReq::Walk {
            x: 3100,
            z: 3525,
            level: 1,
            allow_teleports: false,
            allow_wilderness: true,
            allow_bank_fetch: true,
            allow_prereq_dialogue: None,
            allow_quest_start: Some(false),
            request_id: 11,
            track_door_crossing: false,
            avoid: Vec::new(),
            cross: Vec::new(),
        },
        InteractReq::WalkNear {
            x: 3222,
            z: 3222,
            level: 0,
            radius: 2,
            compat_tile_intent: true,
            allow_teleports: true,
            allow_wilderness: false,
            allow_bank_fetch: true,
            allow_prereq_dialogue: Some(true),
            allow_quest_start: None,
            request_id: 12,
            track_door_crossing: false,
            avoid: Vec::new(),
            cross: Vec::new(),
        },
    ];
    let bytes = encode_interact_batch(&reqs);
    assert_eq!(decode_interact_batch(&bytes).expect("decode"), reqs);
}
#[test]
fn walk_door_crossing_opt_in_roundtrips_for_both_walk_shapes() {
    let requests = [
        InteractReq::Walk {
            x: 10,
            z: 20,
            level: 0,
            allow_teleports: false,
            allow_wilderness: true,
            allow_bank_fetch: true,
            allow_prereq_dialogue: None,
            allow_quest_start: None,
            request_id: 31,
            track_door_crossing: true,
            avoid: Vec::new(),
            cross: Vec::new(),
        },
        InteractReq::WalkNear {
            x: 30,
            z: 40,
            level: 0,
            radius: 1,
            compat_tile_intent: true,
            allow_teleports: false,
            allow_wilderness: true,
            allow_bank_fetch: true,
            allow_prereq_dialogue: None,
            allow_quest_start: None,
            request_id: 32,
            track_door_crossing: true,
            avoid: Vec::new(),
            cross: Vec::new(),
        },
    ];
    let bytes = encode_interact_batch(&requests);
    assert_eq!(decode_interact_batch(&bytes).expect("decode"), requests);
}

#[test]
fn walk_prerequisite_overrides_roundtrip_without_collapsing_inherit_and_forbid() {
    for allow_prereq_dialogue in [None, Some(false), Some(true)] {
        for allow_quest_start in [None, Some(false), Some(true)] {
            let reqs = [
                InteractReq::Walk {
                    x: 3100,
                    z: 3525,
                    level: 0,
                    allow_teleports: false,
                    allow_wilderness: false,
                    allow_bank_fetch: false,
                    allow_prereq_dialogue,
                    allow_quest_start,
                    request_id: 11,
                    track_door_crossing: false,
                    avoid: Vec::new(),
                    cross: Vec::new(),
                },
                InteractReq::WalkNear {
                    x: 3222,
                    z: 3222,
                    level: 0,
                    radius: 2,
                    compat_tile_intent: true,
                    allow_teleports: false,
                    allow_wilderness: false,
                    allow_bank_fetch: false,
                    allow_prereq_dialogue,
                    allow_quest_start,
                    request_id: 12,
                    track_door_crossing: false,
                    avoid: Vec::new(),
                    cross: Vec::new(),
                },
            ];
            let bytes = encode_interact_batch(&reqs);
            assert_eq!(decode_interact_batch(&bytes).expect("decode"), reqs);
        }
    }
}

#[test]
fn inspect_ack_roundtrip_preserves_seq_and_generation() {
    let reqs = vec![InteractReq::InspectAck {
        seq: 4,
        generation: 2,
    }];
    let bytes = encode_interact_batch(&reqs);
    assert_eq!(decode_interact_batch(&bytes).expect("ack"), reqs);
}

#[test]
fn old_walk_buffers_default_new_find_options_false() {
    let mut b = FlatBufferBuilder::new();
    let op_off = b.create_string("walk");
    let row = {
        let mut interact = InteractBuilder::new(&mut b);
        interact.add_op(op_off);
        interact.add_x(1);
        interact.add_z(2);
        interact.add_level(0);
        interact.add_request_id(7);
        interact.finish()
    };
    let reqs = b.create_vector(&[row]);
    let root = {
        let mut batch = InteractBatchBuilder::new(&mut b);
        batch.add_reqs(reqs);
        batch.finish()
    };
    b.finish(root, None);
    let got = decode_interact_batch(b.finished_data()).expect("old walk");
    assert_eq!(
        got,
        vec![InteractReq::Walk {
            x: 1,
            z: 2,
            level: 0,
            allow_teleports: false,
            allow_wilderness: false,
            allow_bank_fetch: false,
            allow_prereq_dialogue: None,
            allow_quest_start: None,
            request_id: 7,
            track_door_crossing: false,
            avoid: Vec::new(),
            cross: Vec::new(),
        }]
    );
}

/// Truncated isolate→host buffers must not panic; invalid roots err.
#[test]
fn truncated_paint_and_interact_buffers_return_err() {
    let reqs = vec![InteractReq::Close];
    let ibytes = IsolateBuf::new().encode_interact_batch(&reqs);
    for cut in 1..ibytes.len() {
        let _ = decode_interact_batch(&ibytes[..cut]);
    }
    let mid = ibytes.len().saturating_sub(4);
    assert!(
        decode_interact_batch(&ibytes[..mid]).is_err(),
        "interact truncated mid-payload should err"
    );
    let mut bad_root = ibytes;
    bad_root[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(
        decode_interact_batch(&bad_root).is_err(),
        "huge interact root offset should err"
    );
}

/// Resetting the same builder must not leave the previous root's tick
/// in the finished bytes.
#[test]
fn reused_isolate_buf_second_snapshot_does_not_keep_first_tick() {
    let mut buf = IsolateBuf::new();
    let _ = buf.encode_snapshot(&empty_input(1));
    let bytes = buf.encode_snapshot(&empty_input(2));
    let snap = Snapshot::from_bytes(&bytes).expect("snapshot");
    assert_eq!(snap.tick(), 2);
}
