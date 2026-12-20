use super::*;
use super::{client, client_with_cache};

#[test]
fn complete_frame_validation_precedes_any_apply() {
    let mut client = client();
    client.chat_public_mode = 7;
    let mut short = Packet::new(vec![1, 2]);
    short.set_frame_end(2);
    assert!(client.dispatch_packet_377(201, &mut short).is_err());
    assert_eq!(client.chat_public_mode, 7);
    assert!(client.ingame);
    assert_eq!(short.pos, 0);
    let mut unknown = Packet::new(vec![]);
    assert!(client
        .dispatch_packet_377(60, &mut unknown)
        .unwrap_err()
        .contains("UnknownOpcode"));
}

#[test]
fn multiway_packet_applies_exact_java_byte_only_after_frame_validation() {
    let mut client = client();
    for value in [0, 1, 255] {
        let mut packet = Packet::new(vec![value]);
        packet.set_frame_end(1);
        client.ptype = 233;
        client.dispatch_packet_377(233, &mut packet).unwrap();
        assert_eq!(client.in_multizone, i32::from(value));
        assert_eq!(packet.pos, 1);
        assert_eq!(client.ptype, -1);
    }
    for bytes in [vec![], vec![1, 0]] {
        client.in_multizone = 7;
        client.ptype = 233;
        let mut packet = Packet::new(bytes);
        packet.set_frame_end(packet.length());
        assert!(client.dispatch_packet_377(233, &mut packet).is_err());
        assert_eq!(client.in_multizone, 7);
        assert_eq!(packet.pos, 0);
        assert_eq!(client.ptype, 233);
        assert!(client.ingame);
    }
}

#[test]
fn count_dialog_applies_java_prompt_state_only_after_frame_validation() {
    let mut client = client();
    client.social_input_open = true;
    client.dialog_input = "old amount".into();
    client.redraw_chat = false;
    let generation = client.gens.iface;
    let mut invalid = Packet::new(vec![1]);
    invalid.set_frame_end(1);
    client.ptype = 58;
    assert!(client.dispatch_packet_377(58, &mut invalid).is_err());
    assert!(client.social_input_open);
    assert!(!client.dialog_input_open);
    assert_eq!(client.dialog_input, "old amount");
    assert!(!client.redraw_chat);
    assert_eq!(client.gens.iface, generation);
    assert_eq!(invalid.pos, 0);
    assert_eq!(client.ptype, 58);
    assert!(client.ingame);

    let mut valid = Packet::new(vec![]);
    client.dispatch_packet_377(58, &mut valid).unwrap();
    assert!(!client.social_input_open);
    assert!(client.dialog_input_open);
    assert!(client.dialog_input.is_empty());
    assert!(client.redraw_chat);
    assert_eq!(client.gens.iface, generation + 1);
    assert_eq!(client.ptype, -1);
    assert!(client.ingame);
}

#[test]
fn name_dialog_dispatch_keyboard_and_replacement_match_java377() {
    let mut c = client();
    c.social_input_open = true;
    c.dialog_input = "stale".into();
    c.redraw_chat = false;
    let generation = c.gens.iface;

    let mut prompt = Packet::new(vec![]);
    c.dispatch_packet_377(6, &mut prompt).unwrap();
    assert!(!c.social_input_open);
    assert!(c.dialog_input_open);
    // Renderer uses this mode to display Java's "Enter name:" prompt.
    assert!(c.name_dialog_open_377());
    assert!(c.dialog_input.is_empty());
    assert!(c.redraw_chat);
    assert_eq!(c.gens.iface, generation + 1);

    // Java accepts ASCII 32..=122, caps at 12, supports backspace, and
    // ignores keys outside the accepted range.
    for key in 65..=77 {
        c.consume_chat_key(key);
    }
    assert_eq!(c.dialog_input, "ABCDEFGHIJKL");
    c.consume_chat_key(123);
    assert_eq!(c.dialog_input, "ABCDEFGHIJKL");
    c.consume_chat_key(8);
    assert_eq!(c.dialog_input, "ABCDEFGHIJK");
    c.consume_chat_key(76);
    c.consume_chat_key(13);

    // JString.toBase37("ABCDEFGHIJKL") = 0x029bb1b8aded3bf6.
    assert_eq!(
        &c.out.data()[..c.out.pos],
        &[206, 0x02, 0x9b, 0xb1, 0xb8, 0xad, 0xed, 0x3b, 0xf6]
    );
    assert!(!c.dialog_input_open);
    assert!(!c.name_dialog_open_377());

    let mut empty = client();
    let mut prompt = Packet::new(vec![]);
    empty.dispatch_packet_377(6, &mut prompt).unwrap();
    empty.consume_chat_key(10);
    assert_eq!(empty.out.pos, 0, "empty names do not send a response");
    assert!(!empty.dialog_input_open);
    assert!(!empty.name_dialog_open_377());

    let mut zero_hash = client();
    let mut prompt = Packet::new(vec![]);
    zero_hash.dispatch_packet_377(6, &mut prompt).unwrap();
    for key in [33, 64, 35] {
        zero_hash.consume_chat_key(key);
    }
    assert_eq!(zero_hash.dialog_input, "!@#");
    zero_hash.consume_chat_key(13);
    assert_eq!(
        &zero_hash.out.data()[..zero_hash.out.pos],
        &[206, 0, 0, 0, 0, 0, 0, 0, 0],
        "nonempty punctuation hashes to zero but still sends p8(0)"
    );

    let mut amount = client();
    let mut prompt = Packet::new(vec![]);
    amount.dispatch_packet_377(6, &mut prompt).unwrap();
    amount.consume_chat_key(65);
    assert!(amount.name_dialog_open_377());
    let mut count_dialog = Packet::new(vec![]);
    amount.dispatch_packet_377(58, &mut count_dialog).unwrap();
    assert!(amount.dialog_input_open);
    assert!(!amount.name_dialog_open_377());
    assert!(amount.dialog_input.is_empty());
    amount.consume_chat_key(52);
    amount.consume_chat_key(50);
    amount.consume_chat_key(13);
    assert_eq!(
        &amount.out.data()[..amount.out.pos],
        &[75, 0, 0, 0, 42],
        "replacement amount prompt emits RESUME_P_COUNTDIALOG"
    );

    let mut closed = client();
    let mut prompt = Packet::new(vec![]);
    closed.dispatch_packet_377(6, &mut prompt).unwrap();
    closed.consume_chat_key(65);
    let mut if_close = Packet::new(vec![]);
    closed.dispatch_packet_377(29, &mut if_close).unwrap();
    assert!(!closed.dialog_input_open);
    assert!(!closed.name_dialog_open_377());
    assert_eq!(closed.out.pos, 0, "IF_CLOSE sends no prompt response");
}

#[test]
fn tutorial_projectile_matches_java_and_rejects_invalid_frames_before_apply() {
    let mut cache = Cache::default();
    cache.spots.push(Default::default());
    let mut client = client_with_cache(cache);
    client.zone_update_x = 8;
    client.zone_update_z = 16;
    client.loop_cycle = 100;
    // Java 8756-8768: tile(2,3), destination(+2,-1), NPC slot 0,
    // spot 0, heights 3*4/5*4, delays 4/12, peak 16, arc 8.
    let bytes = [0x23, 2, 255, 0, 1, 0, 0, 3, 5, 0, 4, 0, 12, 16, 8];
    let generation = client.gens.scene;
    for len in 0..bytes.len() {
        let mut packet = Packet::new(bytes[..len].to_vec());
        assert!(client.dispatch_packet_377(181, &mut packet).is_err());
        assert_eq!(packet.pos, 0);
        assert!(client.projectiles.head().is_none());
        assert_eq!(client.gens.scene, generation);
    }
    let mut invalid = bytes;
    invalid[6] = 1; // Missing spot resource.
    let mut packet = Packet::new(invalid.to_vec());
    assert!(client.dispatch_packet_377(181, &mut packet).is_err());
    assert_eq!(packet.pos, 0);
    assert!(client.projectiles.head().is_none());
    assert_eq!(client.gens.scene, generation);
    // A late invalid enclosed child cannot publish the earlier projectile
    // or change the zone origin.
    let mut enclosed = vec![24, 160, 181];
    enclosed.extend(bytes);
    enclosed.push(181);
    enclosed.extend(invalid);
    let mut packet = Packet::new(enclosed);
    assert!(client.dispatch_packet_377(183, &mut packet).is_err());
    assert_eq!(packet.pos, 0);
    assert_eq!((client.zone_update_x, client.zone_update_z), (8, 16));
    assert!(client.projectiles.head().is_none());
    assert_eq!(client.gens.scene, generation);
    let mut packet = Packet::new(bytes.to_vec());
    client.dispatch_packet_377(181, &mut packet).unwrap();
    assert_eq!(packet.pos, bytes.len());
    let projectile = client.projectiles.head().unwrap();
    assert_eq!((projectile.src_x, projectile.src_z), (1344, 2496));
    assert_eq!((projectile.h1, projectile.h2), (-12, 20));
    assert_eq!((projectile.t1, projectile.t2), (104, 112));
    assert_eq!(
        (projectile.angle, projectile.startpos, projectile.target),
        (16, 8, 1)
    );
    assert_eq!(projectile.spotanim, 0);
    assert!(projectile.velocity_x > 0.0 && projectile.velocity_z < 0.0);
    assert!(projectile.acceleration_y.is_finite());
    assert_eq!(client.gens.scene, generation + 1);
}

#[test]
fn mainland_map_animation_matches_java_and_rejects_partial_batches() {
    let mut cache = Cache::default();
    cache.spots.resize_with(87, Default::default);
    let mut client = client_with_cache(cache);
    client.zone_update_x = 8;
    client.zone_update_z = 16;
    client.loop_cycle = 100;
    client.minusedlevel = 2;
    for x in 10..=11 {
        for z in 19..=20 {
            client.groundh_mut()[2][x][z] = 300;
        }
    }
    let bytes = [0x23, 0, 86, 124, 0, 4];
    let generation = client.gens.scene;
    for len in 0..bytes.len() {
        let mut packet = Packet::new(bytes[..len].to_vec());
        assert!(client.dispatch_packet_377(59, &mut packet).is_err());
        assert_eq!(packet.pos, 0);
        assert!(client.spotanims.head().is_none());
        assert_eq!(client.gens.scene, generation);
    }
    let mut missing = bytes;
    missing[2] = 87;
    let mut packet = Packet::new(missing.to_vec());
    assert!(client.dispatch_packet_377(59, &mut packet).is_err());
    assert_eq!(packet.pos, 0);
    assert!(client.spotanims.head().is_none());
    assert_eq!(client.gens.scene, generation);
    // Literal reconstruction of the observed mainland frame, not raw
    // capture bytes: origin (24,64), offset (4,4), spot 86, height 124.
    let observed = [24, 192, 59, 0x44, 0, 86, 124, 0, 0];
    let mut late_invalid = observed.to_vec();
    late_invalid.push(59);
    late_invalid.extend(missing);
    for invalid in [
        late_invalid[..late_invalid.len() - 1].to_vec(),
        late_invalid,
    ] {
        let mut packet = Packet::new(invalid);
        assert!(client.dispatch_packet_377(183, &mut packet).is_err());
        assert_eq!(packet.pos, 0);
        assert_eq!((client.zone_update_x, client.zone_update_z), (8, 16));
        assert!(client.spotanims.head().is_none());
        assert_eq!(client.gens.scene, generation);
    }
    let mut packet = Packet::new(bytes.to_vec());
    client.dispatch_packet_377(59, &mut packet).unwrap();
    assert_eq!(packet.pos, bytes.len());
    let animation = client.spotanims.head().unwrap();
    assert_eq!((animation.spotanim, animation.level), (86, 2));
    assert_eq!((animation.x, animation.y, animation.z), (1344, 176, 2496));
    assert_eq!(animation.start_cycle, 104);
    assert!(!animation.anim_complete);
    assert_eq!(client.gens.scene, generation + 1);

    let mut packet = Packet::new(observed.to_vec());
    client.dispatch_packet_377(183, &mut packet).unwrap();
    assert_eq!(packet.pos, observed.len());
    assert_eq!((client.zone_update_x, client.zone_update_z), (24, 64));
    let mut animations = Vec::new();
    client.spotanims.for_each(|animation| {
        animations.push((
            animation.spotanim,
            animation.x,
            animation.y,
            animation.z,
            animation.start_cycle,
        ));
    });
    animations.sort_unstable();
    assert_eq!(
        animations,
        [(86, 1344, 176, 2496, 104), (86, 3648, -124, 8768, 100)]
    );
    assert_eq!(client.gens.scene, generation + 2);

    client.zone_update_x = -8;
    client.zone_update_z = 103;
    let mut packet = Packet::new(vec![0x77, 0, 86, 124, 0, 4]);
    client.dispatch_packet_377(59, &mut packet).unwrap();
    assert_eq!(packet.pos, 6);
    let mut count = 0;
    client.spotanims.for_each(|_| count += 1);
    assert_eq!(
        count, 2,
        "Java consumes out-of-scene effects without adding one"
    );
}

#[test]
fn tutorial_projectile_sentinel_and_outside_endpoints_are_consumed_without_entities() {
    let mut cache = Cache::default();
    cache.spots.push(Default::default());
    let mut client = client_with_cache(cache);
    for bytes in [
        [
            0x23, 2, 255, 0x7f, 0xff, 0xff, 0xff, 3, 5, 0, 4, 0, 12, 16, 8,
        ],
        [0x23, 127, 0, 0, 0, 0, 0, 3, 5, 0, 4, 0, 12, 16, 8],
        [0x23, 0x80, 0, 0, 0, 0, 0, 3, 5, 0, 4, 0, 12, 16, 8],
    ] {
        let mut packet = Packet::new(bytes.to_vec());
        client.dispatch_packet_377(181, &mut packet).unwrap();
        assert_eq!(packet.pos, bytes.len());
        assert!(client.projectiles.head().is_none());
    }
}

#[test]
fn tutorial_inventory_weight_is_signed_and_validates_before_apply() {
    let mut client = client();
    for (tab, redraw) in [(3, false), (12, true)] {
        client.active_icon = tab;
        client.redraw_side = false;
        let generation = client.gens.stat;
        let mut weight = Packet::new(vec![0xff, 0xfe]);
        client.dispatch_packet_377(174, &mut weight).unwrap();
        assert_eq!(client.runweight, -2);
        assert_eq!(client.redraw_side, redraw);
        assert_eq!(client.gens.stat, generation + 1);
    }
    let generation = client.gens.stat;
    let mut short = Packet::new(vec![1]);
    assert!(client.dispatch_packet_377(174, &mut short).is_err());
    assert_eq!(client.runweight, -2);
    assert_eq!(client.gens.stat, generation);
    assert_eq!(short.pos, 0);
}

#[test]
fn large_tutorial_varp_validates_before_publishing() {
    let mut cache = Cache::default();
    cache.varps.resize_with(2, Default::default);
    let mut client = client_with_cache(cache);
    let generation = client.gens.varp;
    // Java Client.java:7574 and Packet.java:414: g4_alt3, then g2_alt1.
    let mut large = Packet::new(vec![0x34, 0x12, 0x78, 0x56, 1, 0]);
    client.dispatch_packet_377(115, &mut large).unwrap();
    assert_eq!(client.var_serv[1], 0x12345678);
    assert_eq!(client.var[1], 0x12345678);
    assert_eq!(client.gens.varp, generation + 1);
    assert_eq!(large.pos, 6);

    let generation = client.gens.varp;
    for body in [
        vec![0x34, 0x12, 0x78, 0x56, 2, 0],
        vec![0x34, 0x12, 0x78, 0x56, 1],
    ] {
        let mut invalid = Packet::new(body);
        assert!(client.dispatch_packet_377(115, &mut invalid).is_err());
        assert_eq!(invalid.pos, 0);
        assert_eq!(client.var_serv[1], 0x12345678);
        assert_eq!(client.var[1], 0x12345678);
        assert_eq!(client.gens.varp, generation);
    }
}

#[test]
fn tutorial_location_packets_schedule_real_scene_changes_after_validation() {
    let mut cache = Cache::default();
    cache.locs.push(Default::default());
    let mut client = client_with_cache(cache);
    let mut origin = Packet::new(vec![248, 144]);
    client.dispatch_packet_377(75, &mut origin).unwrap();
    assert_eq!((client.zone_update_x, client.zone_update_z), (8, 16));
    // shape 10, angle 1, loc 0 and zone offset (2,3).
    let mut add = Packet::new(vec![215, 128, 0, 163]);
    client.dispatch_packet_377(152, &mut add).unwrap();
    {
        let change = client.loc_changes.head().unwrap();
        assert_eq!(
            (change.level, change.layer, change.x, change.z),
            (0, 2, 10, 19)
        );
        assert_eq!(
            (change.new_type, change.new_shape, change.new_angle),
            (0, 10, 1)
        );
    }
    let generation = client.gens.scene;
    let mut invalid = Packet::new(vec![215, 129, 0, 163]);
    assert!(client.dispatch_packet_377(152, &mut invalid).is_err());
    assert_eq!(client.gens.scene, generation);
    let mut delete = Packet::new(vec![93, 87]);
    client.dispatch_packet_377(88, &mut delete).unwrap();
    let change = client.loc_changes.head().unwrap();
    assert_eq!(
        (change.new_type, change.new_shape, change.new_angle),
        (-1, 10, 1)
    );
}
