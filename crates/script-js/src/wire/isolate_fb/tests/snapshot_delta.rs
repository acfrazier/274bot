//! Snapshot delta, scene and projectile round trips.

use super::*;

#[test]
fn omitted_walk_outcome_fields_default_safe() {
    let mut b = flatbuffers::FlatBufferBuilder::new();
    let mut snapshot = SnapshotBuilder::new(&mut b);
    snapshot.add_tick(7);
    let root = snapshot.finish();
    b.finish(root, None);
    let view = Snapshot::from_bytes(b.finished_data()).expect("old snapshot");
    assert!(!view.has_walk_outcome_seq());
    assert_eq!(view.walk_outcome_seq(), 0);
    assert_eq!(view.walk_outcome_generation(), 0);
    assert!(!view.walk_outcome_failed());
    assert_eq!(view.walk_outcome_x(), 0);
    assert_eq!(view.walk_outcome_z(), 0);
    assert_eq!(view.walk_outcome_level(), 0);
    assert_eq!(view.walk_outcome_radius(), 0);
    assert!(!view.walk_outcome_allow_teleports());
    assert_eq!(view.walk_outcome_request_id(), 0);
    assert!(!view.has_route_inspect_seq());
    assert_eq!(view.route_inspect_seq(), 0);
    assert_eq!(view.route_inspect_request_id(), 0);
    assert!(!view.route_inspect_ok());
    assert_eq!(view.route_inspect_reason(), None);
    assert!(!view.route_inspect_bank_planned());
    assert_eq!(view.route_inspect_ticks(), 0.0);
    assert!(view.route_inspect_hops().is_none());
    assert_eq!(view.route_inspect_prev_seq(), 0);
    assert_eq!(view.route_inspect_prev_request_id(), 0);
    assert_eq!(view.route_inspect_running_id(), 0);
    assert_eq!(view.route_inspect_pending_id(), 0);
    assert_eq!(view.route_inspect_accepted_id(), 0);
    assert_eq!(view.route_inspect_replaced_id(), 0);
    assert_eq!(view.route_inspect_replaced_prev_id(), 0);
    assert_eq!(view.route_inspect_refused_id(), 0);
    assert_eq!(view.route_inspect_refused_id_2(), 0);
    assert_eq!(view.route_inspect_refused_id_3(), 0);
    assert_eq!(view.route_inspect_unobserved(), 0);
}

#[test]
fn chat_page_fingerprint_round_trips_as_a_delta_scalar() {
    let native = |chat_page_fingerprint| NativeFactsInput {
        chat_page_fingerprint,
        ..NativeFactsInput::default()
    };
    crate::scene::observed::on_reset();
    let mut input = empty_input(1);
    let (keyframe_bytes, fp) =
        encode_snapshot_delta_with_native(None, &input, NativeFactsInput::default(), false);
    let keyframe = decode_snapshot(&keyframe_bytes).expect("keyframe");
    assert!(
        keyframe.has_chat_page_fingerprint(),
        "a zero-valued keyframe scalar is still present"
    );
    assert_eq!(keyframe.chat_page_fingerprint(), 0);
    crate::scene::observed::apply(&keyframe);

    let fingerprint = 0xfedc_ba98_7654_3210;
    input.tick = 2;
    let (changed_bytes, fp) =
        encode_snapshot_delta_with_native(Some(&fp), &input, native(fingerprint), false);
    let changed = decode_snapshot(&changed_bytes).expect("changed delta");
    assert!(changed.has_chat_page_fingerprint());
    assert_eq!(changed.chat_page_fingerprint(), fingerprint);
    assert!(
        !changed.has_ingame(),
        "only the fingerprint changed apart from always-posted fields"
    );
    crate::scene::observed::apply(&changed);
    crate::scene::observed::with(|scene| {
        assert_eq!(scene.latest().chat_page_fingerprint(), Some(fingerprint));
        assert_eq!(
            scene.since_login().chat_page_fingerprint(),
            Some(fingerprint)
        );
    });

    input.tick = 3;
    let (unchanged_bytes, fp) =
        encode_snapshot_delta_with_native(Some(&fp), &input, native(fingerprint), false);
    let unchanged = decode_snapshot(&unchanged_bytes).expect("unchanged delta");
    assert!(
        !unchanged.has_chat_page_fingerprint(),
        "an unchanged scalar is omitted"
    );
    crate::scene::observed::apply(&unchanged);
    crate::scene::observed::with(|scene| {
        assert_eq!(
            scene.latest().chat_page_fingerprint(),
            Some(fingerprint),
            "omission retains the latest observed scalar"
        );
        assert_eq!(
            scene.since_login().chat_page_fingerprint(),
            Some(fingerprint)
        );
    });

    input.tick = 4;
    input.ingame = false;
    let (logout_bytes, fp) =
        encode_snapshot_delta_with_native(Some(&fp), &input, native(fingerprint), false);
    let logout = decode_snapshot(&logout_bytes).expect("logout delta");
    assert!(logout.has_ingame());
    assert!(
        !logout.has_chat_page_fingerprint(),
        "logout does not need to resend an unchanged fingerprint"
    );
    crate::scene::observed::apply(&logout);
    crate::scene::observed::with(|scene| {
        assert_eq!(scene.latest().chat_page_fingerprint(), Some(fingerprint));
        assert_eq!(
            scene.since_login().chat_page_fingerprint(),
            None,
            "logout hides the prior session's scalar"
        );
    });

    input.tick = 5;
    input.ingame = true;
    let (login_bytes, fp) =
        encode_snapshot_delta_with_native(Some(&fp), &input, native(fingerprint), false);
    let login = decode_snapshot(&login_bytes).expect("login delta");
    assert!(!login.has_chat_page_fingerprint());
    crate::scene::observed::apply(&login);
    crate::scene::observed::with(|scene| {
        assert_eq!(
            scene.since_login().chat_page_fingerprint(),
            None,
            "an omitted scalar stays unobserved in the new session"
        );
    });

    input.tick = 6;
    let (clear_bytes, _) =
        encode_snapshot_delta_with_native(Some(&fp), &input, NativeFactsInput::default(), false);
    let clear = decode_snapshot(&clear_bytes).expect("zero clear");
    assert!(
        clear.has_chat_page_fingerprint(),
        "zero is an explicit clear"
    );
    assert_eq!(clear.chat_page_fingerprint(), 0);
    assert!(!clear.has_ingame());
    crate::scene::observed::apply(&clear);
    crate::scene::observed::with(|scene| {
        assert_eq!(scene.latest().chat_page_fingerprint(), Some(0));
        assert_eq!(scene.since_login().chat_page_fingerprint(), Some(0));
    });
}

#[test]
fn local_attack_marks_round_trip_as_a_delta_scalar_and_force_a_post() {
    let native = |local_attack_marks| NativeFactsInput {
        local_attack_marks,
        ..NativeFactsInput::default()
    };
    crate::scene::observed::on_reset();
    let mut input = empty_input(1);
    let (keyframe_bytes, fp) =
        encode_snapshot_delta_with_native(None, &input, NativeFactsInput::default(), false);
    let keyframe = decode_snapshot(&keyframe_bytes).expect("keyframe");
    assert!(
        !keyframe.has_local_attack_marks(),
        "a keyframe with no marks leaves the slot absent, as before the field"
    );
    assert_eq!(keyframe.local_attack_marks(), None);
    crate::scene::observed::apply(&keyframe);

    let marks = api::snapshot::AttackMarks::new(1100, 7, 640, 5200).to_wire();
    input.tick = 2;
    let mut buf = IsolateBuf::new();
    let (changed_bytes, fp, evidence) = buf.encode_snapshot_delta_with_native_and_evidence(
        Some(&fp),
        &input,
        &native(marks),
        false,
    );
    assert!(evidence, "a mark alone is a posted evidence change");
    let changed = decode_snapshot(&changed_bytes).expect("changed delta");
    assert!(changed.has_local_attack_marks());
    assert_eq!(changed.local_attack_marks(), Some(marks));
    crate::scene::observed::apply(&changed);
    crate::scene::observed::with(|scene| {
        assert_eq!(scene.latest().local_attack_marks(), Some(marks));
        assert_eq!(scene.since_login().local_attack_marks(), Some(marks));
    });

    input.tick = 3;
    let (unchanged_bytes, _) =
        encode_snapshot_delta_with_native(Some(&fp), &input, native(marks), false);
    let unchanged = decode_snapshot(&unchanged_bytes).expect("unchanged delta");
    assert!(
        !unchanged.has_local_attack_marks(),
        "unchanged marks are omitted"
    );
    crate::scene::observed::apply(&unchanged);
    crate::scene::observed::with(|scene| {
        assert_eq!(
            scene.since_login().local_attack_marks(),
            Some(marks),
            "omission retains the last observed marks"
        );
    });

    input.tick = 4;
    let (clear_bytes, _) = encode_snapshot_delta_with_native(Some(&fp), &input, native(0), false);
    let clear = decode_snapshot(&clear_bytes).expect("clear delta");
    assert!(
        clear.has_local_attack_marks(),
        "a delta posts an explicit 0 when the marks go away"
    );
    assert_eq!(clear.local_attack_marks(), Some(0));
    crate::scene::observed::apply(&clear);
    crate::scene::observed::with(|scene| {
        assert_eq!(scene.since_login().local_attack_marks(), Some(0));
    });

    let (marked_keyframe_bytes, _) =
        encode_snapshot_delta_with_native(None, &input, native(marks), false);
    let marked_keyframe = decode_snapshot(&marked_keyframe_bytes).expect("marked keyframe");
    assert_eq!(
        marked_keyframe.local_attack_marks(),
        Some(marks),
        "a keyframe with marks carries them"
    );
}

#[test]
fn evidence_change_metadata_ignores_keyframes_and_forced_retransmits() {
    let mut input = empty_input(1);
    let mut buf = IsolateBuf::new();
    let (_, fingerprint, changed) = buf.encode_snapshot_delta_with_native_and_evidence(
        None,
        &input,
        &NativeFactsInput::default(),
        false,
    );
    assert!(!changed, "the keyframe establishes a baseline");

    input.tick = 2;
    let (_, fingerprint, changed) = buf.encode_snapshot_delta_with_native_and_evidence(
        Some(&fingerprint),
        &input,
        &NativeFactsInput::default(),
        true,
    );
    assert!(
        !changed,
        "tick, always-posted hold, and an unchanged forced bank list are not changes"
    );

    let (_, _, changed) = buf.encode_snapshot_delta_with_native_and_evidence(
        None,
        &input,
        &NativeFactsInput::default(),
        false,
    );
    assert!(!changed, "a full keyframe retransmission is not a change");
    static BANK_STANDS: [BankStandInput<'static>; 1] = [BankStandInput {
        name: "Bank",
        x: 1,
        z: 2,
        level: 0,
        kind: "booth",
        op: 1,
        choose: None,
    }];
    input.banks = &BANK_STANDS;
    let (_, fingerprint, changed) = buf.encode_snapshot_delta_with_native_and_evidence(
        Some(&fingerprint),
        &input,
        &NativeFactsInput::default(),
        true,
    );
    assert!(
        changed,
        "a real bank-list change counts even when banks are forced"
    );

    input.bank_open = true;
    let (_, _, changed) = buf.encode_snapshot_delta_with_native_and_evidence(
        Some(&fingerprint),
        &input,
        &NativeFactsInput::default(),
        true,
    );
    assert!(
        changed,
        "a real bank field change counts even when banks are forced"
    );
}

/// `side_modal_id` is an appended delta scalar: present on the
/// keyframe, omitted (and retained) while unchanged, an explicit `-1`
/// on close, never leaked across a login, and absent on old buffers.
#[test]
fn side_modal_id_round_trips_as_a_delta_scalar() {
    let native = |side| NativeFactsInput {
        side_modal_id: Some(side),
        ..NativeFactsInput::default()
    };
    let side = |scene: &crate::scene::observed::Scene| {
        (
            scene.latest().side_modal_id(),
            scene.since_login().side_modal_id(),
        )
    };
    crate::scene::observed::on_reset();
    let mut input = empty_input(1);
    input.bank_open = true;
    let (keyframe_bytes, fp) = encode_snapshot_delta_with_native(None, &input, native(700), false);
    let keyframe = decode_snapshot(&keyframe_bytes).expect("keyframe");
    assert!(keyframe.has_side_modal_id());
    assert_eq!(keyframe.side_modal_id(), Some(700));
    crate::scene::observed::apply(&keyframe);
    assert_eq!(crate::scene::observed::with(side), (Some(700), Some(700)));

    input.tick = 2;
    let (unchanged_bytes, fp) =
        encode_snapshot_delta_with_native(Some(&fp), &input, native(700), false);
    let unchanged = decode_snapshot(&unchanged_bytes).expect("unchanged");
    assert!(
        !unchanged.has_side_modal_id(),
        "an unchanged root is omitted"
    );
    assert_eq!(unchanged.side_modal_id(), None, "the reader sees omission");
    crate::scene::observed::apply(&unchanged);
    assert_eq!(
        crate::scene::observed::with(side),
        (Some(700), Some(700)),
        "omission retains the posted root, not -1"
    );

    input.tick = 3;
    input.bank_open = false;
    let (closed_bytes, fp) =
        encode_snapshot_delta_with_native(Some(&fp), &input, native(-1), false);
    let closed = decode_snapshot(&closed_bytes).expect("closed");
    assert!(closed.has_side_modal_id(), "-1 is an explicit close");
    assert_eq!(closed.side_modal_id(), Some(-1));
    crate::scene::observed::apply(&closed);
    assert_eq!(crate::scene::observed::with(side), (Some(-1), Some(-1)));

    input.tick = 4;
    input.bank_open = true;
    let (open_bytes, fp) = encode_snapshot_delta_with_native(Some(&fp), &input, native(700), false);
    crate::scene::observed::apply(&decode_snapshot(&open_bytes).expect("reopen"));
    input.tick = 5;
    input.ingame = false;
    let (logout_bytes, fp) =
        encode_snapshot_delta_with_native(Some(&fp), &input, native(700), false);
    crate::scene::observed::apply(&decode_snapshot(&logout_bytes).expect("logout"));
    input.tick = 6;
    input.ingame = true;
    let (login_bytes, _) = encode_snapshot_delta_with_native(Some(&fp), &input, native(700), false);
    let login = decode_snapshot(&login_bytes).expect("login");
    assert!(!login.has_side_modal_id());
    crate::scene::observed::apply(&login);
    assert_eq!(
        crate::scene::observed::with(side),
        (Some(700), None),
        "a prior session's root is not this session's observation"
    );

    // A caller that supplies no root writes none, and an old buffer
    // without the slot reads absent.
    let (old_bytes, _) = encode_snapshot_delta(None, &empty_input(7), false);
    let old = decode_snapshot(&old_bytes).expect("old");
    assert!(!old.has_side_modal_id());
    assert_eq!(old.side_modal_id(), None);
}

#[test]
fn taking_damage_round_trips_as_a_delta_scalar() {
    let native = |taking_damage| NativeFactsInput {
        taking_damage,
        ..NativeFactsInput::default()
    };
    let mut input = empty_input(1);
    let (absent_bytes, absent_fingerprint) =
        encode_snapshot_delta_with_native(None, &input, native(None), false);
    let absent = decode_snapshot(&absent_bytes).expect("absent keyframe");
    assert_eq!(absent.taking_damage(), None);
    assert_eq!(absent_fingerprint.taking_damage, None);

    let (keyframe_bytes, fingerprint) =
        encode_snapshot_delta_with_native(None, &input, native(Some(true)), false);
    let keyframe = decode_snapshot(&keyframe_bytes).expect("keyframe");
    assert_eq!(keyframe.taking_damage(), Some(true));

    input.tick = 2;
    let (unchanged_bytes, fingerprint) =
        encode_snapshot_delta_with_native(Some(&fingerprint), &input, native(None), false);
    let unchanged = decode_snapshot(&unchanged_bytes).expect("unchanged");
    assert_eq!(unchanged.taking_damage(), None, "absent is omitted");
    assert_eq!(
        fingerprint.taking_damage,
        Some(true),
        "absence retains state"
    );

    input.tick = 3;
    let (cleared_bytes, _) =
        encode_snapshot_delta_with_native(Some(&fingerprint), &input, native(Some(false)), false);
    let cleared = decode_snapshot(&cleared_bytes).expect("clear");
    assert_eq!(cleared.taking_damage(), Some(false));
}

/// Stats rows carry base + effective (+ xp/name/index) through the blob.
#[test]
fn encode_decode_stat_base_and_effective() {
    let mut input = empty_input(3);
    let stats = [StatInput {
        index: 3,
        name: "hitpoints",
        xp: 1500,
        base: 10,
        effective: 7,
    }];
    input.stats = &stats;
    let bytes = encode_snapshot(&input);
    let view = decode_snapshot(&bytes).expect("snapshot decodes");
    assert!(view.has_stats());
    let got = view.stats().expect("stats vector");
    assert_eq!(got.len(), 1);
    let stat = got.get(0);
    assert_eq!(stat.index(), 3);
    assert_eq!(stat.name(), Some("hitpoints"));
    assert_eq!(stat.xp(), 1500);
    assert_eq!(stat.base(), 10);
    assert_eq!(stat.effective(), 7);
}

/// Task 8 — an npc SceneEntity view round-trips through encode/decode.
#[test]
fn encode_decode_npc_view_round_trips() {
    let actions = ["Attack".to_string(), "Pick-up".to_string()];
    let npc = SceneEntityInput {
        index: 7,
        id: 41,
        name: Some("Chicken"),
        x: 3222,
        z: 3295,
        level: 0,
        distance: 3,
        health: 3,
        max_health: 3,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &actions,
        reachable: false,
        reachable_adj: false,
        combat_level: 1,
        target_kind: 0,
        target_index: -1,
        size: 4,
        nx: 2832,
        nz: 9825,
        shape: 0,
        angle: 0,
    };
    let mut input = empty_input(9);
    let npcs = [npc];
    input.npcs = &npcs;
    let bytes = encode_snapshot(&input);
    let view = decode_snapshot(&bytes).expect("snapshot decodes");
    assert!(view.has_npcs(), "keyframe carries npcs");
    let got = view.npcs().expect("npc vector");
    assert_eq!(got.len(), 1);
    let npc = got.get(0);
    assert_eq!(npc.index(), 7);
    assert_eq!(npc.id(), 41);
    assert_eq!(npc.name(), Some("Chicken"));
    assert_eq!((npc.x(), npc.z(), npc.level()), (3222, 3295, 0));
    assert_eq!((npc.size(), npc.nx(), npc.nz()), (4, 2832, 9825));
    assert_eq!(
        npc.actions()
            .expect("npc actions")
            .iter()
            .collect::<Vec<_>>(),
        vec!["Attack", "Pick-up"]
    );
    assert!(
        // SAFETY: The decoder returned this NPC view from our encoder output.
        // Its table and vtable remain in bounds for the live buffer.
        unsafe { npc._tab.get::<i32>(SceneEntity::VT_SHAPE, None) }.is_none(),
        "non-loc rows omit zero-valued loc geometry slots"
    );
    assert!(
        // SAFETY: The same decoded NPC table remains live; its vtable bounds this optional scalar read.
        unsafe { npc._tab.get::<i32>(SceneEntity::VT_ANGLE, None) }.is_none(),
        "non-loc rows omit zero-valued loc geometry slots"
    );
}

/// Task 8 — an omitted npc table is absent, not an empty vector.
#[test]
fn omitted_npc_table_is_absent_not_empty() {
    let actions = ["Attack".to_string()];
    let npc = SceneEntityInput {
        index: 1,
        id: 2,
        name: Some("Goblin"),
        x: 100,
        z: 100,
        level: 0,
        distance: 1,
        health: 5,
        max_health: 5,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &actions,
        reachable: false,
        reachable_adj: false,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 0,
        nx: 0,
        nz: 0,
        shape: 0,
        angle: 0,
    };
    let mut input = empty_input(1);
    let npcs = [npc];
    input.npcs = &npcs;
    let (keyframe, fp) = encode_snapshot_delta(None, &input, false);
    let kf = decode_snapshot(&keyframe).expect("keyframe");
    assert!(kf.has_npcs());
    let (delta, _) = encode_snapshot_delta(Some(&fp), &input, false);
    let view = decode_snapshot(&delta).expect("delta");
    assert!(!view.has_npcs(), "unchanged npcs omitted from delta");
    assert!(view.npcs().is_none(), "absent reads as None");
}

#[test]
fn old_scene_entity_defaults_size_nx_nz_zero() {
    let mut snap_b = flatbuffers::FlatBufferBuilder::new();
    let ent_off = {
        let mut entity = SceneEntityBuilder::new(&mut snap_b);
        entity.add_index(7);
        entity.add_x(10);
        entity.add_z(20);
        entity.finish()
    };
    let entities = snap_b.create_vector(&[ent_off]);
    let root = {
        let mut snapshot = SnapshotBuilder::new(&mut snap_b);
        snapshot.add_tick(1);
        snapshot.add_npcs(entities);
        snapshot.finish()
    };
    snap_b.finish(root, None);
    let snap = Snapshot::from_bytes(snap_b.finished_data()).expect("old snap");
    let got = snap.npcs().expect("npc vector");
    assert_eq!(got.len(), 1);
    let npc = got.get(0);
    assert_eq!(npc.size(), 0);
    assert_eq!(npc.nx(), 0);
    assert_eq!(npc.nz(), 0);
    assert_eq!(npc.target_index(), -1);
}

#[test]
fn old_snapshot_self_target_defaults_none() {
    let mut b = flatbuffers::FlatBufferBuilder::new();
    let mut snapshot = SnapshotBuilder::new(&mut b);
    snapshot.add_tick(7);
    let root = snapshot.finish();
    b.finish(root, None);
    let view = Snapshot::from_bytes(b.finished_data()).expect("old snapshot");
    assert!(!view.has_self_target_kind());
    assert!(!view.has_self_target_index());
    assert_eq!(view.self_target_kind(), 0);
    assert_eq!(view.self_target_index(), -1);
}

#[test]
fn packed_size_zero_world_is_present_when_size_at_least_one() {
    let actions: [String; 0] = [];
    let npc = SceneEntityInput {
        index: 1,
        id: 1,
        name: Some("Man"),
        x: 0,
        z: 0,
        level: 0,
        distance: 0,
        health: 1,
        max_health: 1,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &actions,
        reachable: false,
        reachable_adj: false,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 1,
        nx: 0,
        nz: 0,
        shape: 0,
        angle: 0,
    };
    let mut input = empty_input(2);
    let npcs = [npc];
    input.npcs = &npcs;
    let bytes = encode_snapshot(&input);
    let view = decode_snapshot(&bytes).expect("snapshot");
    let npc = view.npcs().expect("npc vector").get(0);
    assert_eq!(npc.size(), 1);
    assert_eq!((npc.nx(), npc.nz()), (0, 0));
}

#[test]
fn loc_row_omits_size_slots() {
    let actions: [String; 0] = [];
    let loc = SceneEntityInput {
        index: 9,
        id: 9,
        name: Some("Tree"),
        x: 10,
        z: 10,
        level: 0,
        distance: 1,
        health: -1,
        max_health: -1,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &actions,
        reachable: false,
        reachable_adj: false,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 0,
        nx: 0,
        nz: 0,
        shape: 9,
        angle: 1,
    };
    let mut input = empty_input(3);
    let locs = [loc];
    input.locs = &locs;
    let bytes = encode_snapshot(&input);
    let view = decode_snapshot(&bytes).expect("snapshot");
    let loc = view.locs().expect("loc vector").get(0);
    assert_eq!(loc.size(), 0);
    assert_eq!((loc.nx(), loc.nz()), (0, 0));
    assert_eq!((loc.shape(), loc.angle()), (9, 1));
}

#[test]
fn fingerprint_changes_when_size_or_network_origin_changes() {
    let actions = ["Attack".to_string()];
    let mut npc = SceneEntityInput {
        index: 1,
        id: 9,
        name: Some("Goblin"),
        x: 10,
        z: 10,
        level: 0,
        distance: 1,
        health: 5,
        max_health: 5,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &actions,
        reachable: false,
        reachable_adj: false,
        combat_level: 2,
        target_kind: 0,
        target_index: -1,
        size: 1,
        nx: 10,
        nz: 10,
        shape: 0,
        angle: 0,
    };
    let mut input = empty_input(4);
    let npcs = [npc];
    input.npcs = &npcs;
    let fp1 = SnapshotFingerprint::from_input(&input);
    npc.size = 4;
    let npcs = [npc];
    input.npcs = &npcs;
    let fp2 = SnapshotFingerprint::from_input(&input);
    assert_ne!(fp1.npcs, fp2.npcs);
    npc.size = 4;
    npc.nx = 11;
    let npcs = [npc];
    input.npcs = &npcs;
    let fp3 = SnapshotFingerprint::from_input(&input);
    assert_ne!(fp2.npcs, fp3.npcs);
    npc.nx = 11;
    npc.nz = 12;
    let npcs = [npc];
    input.npcs = &npcs;
    let fp4 = SnapshotFingerprint::from_input(&input);
    assert_ne!(fp3.npcs, fp4.npcs);
}

#[test]
fn self_target_delta_omits_when_unchanged_and_posts_on_change() {
    let mut input = empty_input(5);
    input.self_target_kind = 1;
    input.self_target_index = 42;
    let (kf, fp) = encode_snapshot_delta(None, &input, false);
    let kf_view = decode_snapshot(&kf).expect("kf");
    assert_eq!(kf_view.self_target_kind(), 1);
    assert_eq!(kf_view.self_target_index(), 42);
    let (delta, _) = encode_snapshot_delta(Some(&fp), &input, false);
    let d = decode_snapshot(&delta).expect("delta");
    assert!(!d.has_self_target_kind());
    assert!(!d.has_self_target_index());
    input.self_target_kind = 2;
    input.self_target_index = 7;
    let (delta2, _) = encode_snapshot_delta(Some(&fp), &input, false);
    let d2 = decode_snapshot(&delta2).expect("delta2");
    assert!(d2.has_self_target_kind());
    assert_eq!(d2.self_target_kind(), 2);
    assert_eq!(d2.self_target_index(), 7);
}

#[test]
fn wake_retains_unobserved_projections_until_a_tick_explicitly_clears_them() {
    let mut buf = IsolateBuf::new();
    let mut input = empty_input(5);
    let inventory = [ItemRowInput::nc(Some("Coins"), 42)];
    input.inv = &inventory;
    input.inv_size = 28;
    let boxes = [NpcBoxInput {
        index: 7,
        points: [(12, 34); 8],
    }];
    let (_, mut fp) = buf.encode_snapshot_delta_with_native(
        None,
        &input,
        NativeFactsInput {
            npc_boxes: Some(&boxes),
            ..NativeFactsInput::default()
        },
        false,
    );
    input.inv_size = 0;
    input.inv = &[];
    for _ in 0..2 {
        let (bytes, next) = buf.encode_snapshot_wake_with_native(
            Some(&mut fp),
            &input,
            NativeFactsInput::default(),
            false,
            true,
        );
        let wake = decode_snapshot(&bytes).unwrap();
        assert!(!wake.has_npc_boxes_available());
        assert!(!wake.has_npc_boxes());
        assert!(!wake.has_inv());
        assert!(!wake.has_inv_size());
        fp = next;
    }
    let (bytes, _) = buf.encode_snapshot_delta_with_native(
        Some(&fp),
        &input,
        NativeFactsInput::default(),
        false,
    );
    let tick = decode_snapshot(&bytes).unwrap();
    assert!(tick.has_npc_boxes_available());
    assert!(!tick.npc_boxes_available());
    assert!(tick.has_inv_size());
    assert_eq!(tick.inv_size(), 0);
    assert!(tick.has_inv());
    assert_eq!(tick.inv().unwrap().len(), 0);
}

/// The local player's animation id rides the keyframe, is omitted while
/// unchanged, posts on a change (idle `-1` included), and an old or
/// unsupplied buffer reads as absent `-1`.
#[test]
fn self_anim_delta_omits_when_unchanged_and_posts_on_change() {
    let input = empty_input(5);
    let native = |anim| NativeFactsInput {
        self_anim: Some(anim),
        ..NativeFactsInput::default()
    };
    let (kf, fp) = encode_snapshot_delta_with_native(None, &input, native(390), false);
    let kf_view = decode_snapshot(&kf).expect("kf");
    assert!(kf_view.has_self_anim());
    assert_eq!(kf_view.self_anim(), 390);
    let (same, _) = encode_snapshot_delta_with_native(Some(&fp), &input, native(390), false);
    assert!(!decode_snapshot(&same).expect("same").has_self_anim());
    let (idle, _) = encode_snapshot_delta_with_native(Some(&fp), &input, native(-1), false);
    let idle = decode_snapshot(&idle).expect("idle");
    assert!(idle.has_self_anim());
    assert_eq!(idle.self_anim(), -1);
    let (old, _) = encode_snapshot_delta(None, &input, false);
    let old = decode_snapshot(&old).expect("old");
    assert!(!old.has_self_anim());
    assert_eq!(old.self_anim(), -1);
}

#[test]
fn local_player_motion_delta_is_independent_of_animation() {
    let mut input = empty_input(5);
    input.animating = true;
    let native = |moving| NativeFactsInput {
        self_anim: Some(390),
        local_player_moving: moving,
        ..NativeFactsInput::default()
    };
    let (moving_bytes, moving_fp) =
        encode_snapshot_delta_with_native(None, &input, native(Some(true)), false);
    let moving = decode_snapshot(&moving_bytes).expect("moving");
    assert!(moving.has_local_player_motion());
    assert_eq!(moving.local_player_motion(), LOCAL_PLAYER_MOTION_MOVING);

    let (same_bytes, _) =
        encode_snapshot_delta_with_native(Some(&moving_fp), &input, native(Some(true)), false);
    assert!(!decode_snapshot(&same_bytes)
        .expect("unchanged motion")
        .has_local_player_motion());

    let (stationary_bytes, stationary_fp) =
        encode_snapshot_delta_with_native(Some(&moving_fp), &input, native(Some(false)), false);
    let stationary = decode_snapshot(&stationary_bytes).expect("stationary");
    assert!(stationary.has_local_player_motion());
    assert_eq!(
        stationary.local_player_motion(),
        LOCAL_PLAYER_MOTION_STATIONARY
    );

    let (unknown_bytes, _) =
        encode_snapshot_delta_with_native(Some(&stationary_fp), &input, native(None), false);
    let unknown = decode_snapshot(&unknown_bytes).expect("unknown");
    assert!(unknown.has_local_player_motion());
    assert_eq!(unknown.local_player_motion(), LOCAL_PLAYER_MOTION_UNKNOWN);
}

#[test]
fn projectile_encoder_filters_to_self_and_ignores_irrelevant_changes() {
    let mut input = empty_input(5);
    input.self_slot = 4;
    let local = Some(ActorTargetView {
        kind: ActorKind::Player,
        index: 4,
    });
    let other = Some(ActorTargetView {
        kind: ActorKind::Player,
        index: 3,
    });
    let npc = Some(ActorTargetView {
        kind: ActorKind::Npc,
        index: 7,
    });
    let initial = [
        projectile(91, other, 10),
        projectile(92, npc, 20),
        projectile(93, None, 30),
        projectile(44, local, 40),
    ];
    let native = NativeFactsInput {
        projectiles: Some(&initial),
        ..NativeFactsInput::default()
    };
    let (keyframe, fingerprint) = encode_snapshot_delta_with_native(None, &input, native, false);
    let page = decode_snapshot(&keyframe)
        .expect("keyframe")
        .projectiles()
        .expect("present projectile page");
    assert_eq!(page.len(), 1);
    assert_eq!(page.get(0).spotanim(), 44);
    assert_eq!(page.get(0).target_player_index(), Some(4));

    // Other actors and source/timing changes are not consumed by policy.
    let irrelevant_changes = [
        projectile(191, other, 110),
        projectile(192, npc, 120),
        projectile(193, None, 130),
        projectile(44, local, 140),
    ];
    let native = NativeFactsInput {
        projectiles: Some(&irrelevant_changes),
        ..NativeFactsInput::default()
    };
    let (delta, next_fingerprint) =
        encode_snapshot_delta_with_native(Some(&fingerprint), &input, native, false);
    assert!(decode_snapshot(&delta)
        .expect("unchanged delta")
        .projectiles()
        .is_none());

    let relevant_change = [projectile(45, local, 140)];
    let native = NativeFactsInput {
        projectiles: Some(&relevant_change),
        ..NativeFactsInput::default()
    };
    let (delta, _) =
        encode_snapshot_delta_with_native(Some(&next_fingerprint), &input, native, false);
    let page = decode_snapshot(&delta)
        .expect("changed delta")
        .projectiles()
        .expect("changed projectile page");
    assert_eq!(page.len(), 1);
    assert_eq!(page.get(0).spotanim(), 45);
}

#[test]
fn projectile_encoder_caps_filtered_synthetic_rows() {
    let mut input = empty_input(5);
    input.self_slot = 4;
    let local = Some(ActorTargetView {
        kind: ActorKind::Player,
        index: 4,
    });
    let other = Some(ActorTargetView {
        kind: ActorKind::Player,
        index: 3,
    });
    let npc = Some(ActorTargetView {
        kind: ActorKind::Npc,
        index: 7,
    });
    let mut rows = Vec::with_capacity(MAX_PROJECTILES_PER_SNAPSHOT + 3);
    rows.extend([
        projectile(1, other, 1),
        projectile(2, npc, 2),
        projectile(3, None, 3),
    ]);
    for index in 0..MAX_PROJECTILES_PER_SNAPSHOT + 5 {
        let index = i32::try_from(index).expect("small capped test index");
        rows.push(projectile(700 + index, local, index));
        rows.push(projectile(900 + index, other, index));
    }

    let native = NativeFactsInput {
        projectiles: Some(&rows),
        ..NativeFactsInput::default()
    };
    let (keyframe, _) = encode_snapshot_delta_with_native(None, &input, native, false);
    let page = decode_snapshot(&keyframe)
        .expect("keyframe")
        .projectiles()
        .expect("present projectile page");
    assert_eq!(page.len(), MAX_PROJECTILES_PER_SNAPSHOT);
    for index in 0..MAX_PROJECTILES_PER_SNAPSHOT {
        let spotanim = 700 + i32::try_from(index).expect("small capped test index");
        assert_eq!(page.get(index).spotanim(), spotanim);
        assert_eq!(page.get(index).target_player_index(), Some(4));
    }
}

#[test]
fn projectile_empty_vector_delta_clears_but_none_omits() {
    let input = empty_input(5);
    let rows = [projectile(
        44,
        Some(ActorTargetView {
            kind: ActorKind::Player,
            index: 0,
        }),
        40,
    )];
    let native = NativeFactsInput {
        projectiles: Some(&rows),
        ..NativeFactsInput::default()
    };
    let (keyframe, fingerprint) = encode_snapshot_delta_with_native(None, &input, native, false);
    assert_eq!(
        decode_snapshot(&keyframe)
            .expect("keyframe")
            .projectiles()
            .expect("present page")
            .len(),
        1
    );

    let (omitted, omitted_fingerprint) = encode_snapshot_delta_with_native(
        Some(&fingerprint),
        &input,
        NativeFactsInput::default(),
        false,
    );
    assert!(decode_snapshot(&omitted)
        .expect("omitted delta")
        .projectiles()
        .is_none());

    let native = NativeFactsInput {
        projectiles: Some(&[]),
        ..NativeFactsInput::default()
    };
    let (clear, _) =
        encode_snapshot_delta_with_native(Some(&omitted_fingerprint), &input, native, false);
    assert_eq!(
        decode_snapshot(&clear)
            .expect("empty-page delta")
            .projectiles()
            .expect("explicit clear page")
            .len(),
        0
    );
}

#[test]
fn reset_posts_empty_npcs_and_none_target() {
    let actions = ["Attack".to_string()];
    let npc = SceneEntityInput {
        index: 1,
        id: 2,
        name: Some("Goblin"),
        x: 100,
        z: 100,
        level: 0,
        distance: 1,
        health: 5,
        max_health: 5,
        in_combat: false,
        animating: false,
        animation: -1,
        actions: &actions,
        reachable: false,
        reachable_adj: false,
        combat_level: 0,
        target_kind: 0,
        target_index: -1,
        size: 1,
        nx: 100,
        nz: 100,
        shape: 0,
        angle: 0,
    };
    let mut input = empty_input(6);
    let npcs = [npc];
    input.npcs = &npcs;
    input.self_target_kind = 1;
    input.self_target_index = 1;
    let (_, fp) = encode_snapshot_delta(None, &input, false);
    let mut reset = empty_input(7);
    reset.self_target_kind = 0;
    reset.self_target_index = -1;
    let (delta, _) = encode_snapshot_delta(Some(&fp), &reset, false);
    let view = decode_snapshot(&delta).expect("reset");
    assert!(view.has_npcs());
    assert!(view.npcs().expect("cleared npc vector").is_empty());
    assert_eq!(view.self_target_kind(), 0);
    assert_eq!(view.self_target_index(), -1);
}
