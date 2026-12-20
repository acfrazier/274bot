use super::*;
use super::{client, client_with_cache};

#[test]
fn firemaking_ground_logs_add_delete_and_validate_transactionally() {
    let mut cache = Cache::default();
    cache.objs.resize_with(2, Default::default);
    let mut client = client_with_cache(cache);
    client.zone_update_x = 8;
    client.zone_update_z = 16;
    // Java g2(object), g1_alt2(tile 2,3), g2_alt2(count).
    let mut add = Packet::new(vec![0, 1, 221, 0, 131]);
    let generation = client.gens.scene;
    client.dispatch_packet_377(107, &mut add).unwrap();
    assert_eq!(client.gens.scene, generation + 1);
    let objects = client.ground_obj.get_mut(0, 10, 19).unwrap();
    let obj = objects.head().unwrap();
    assert_eq!((obj.id, obj.count), (1, 3));
    assert!(objects.next_node().is_none());
    assert_eq!(
        client
            .world
            .as_deref()
            .unwrap()
            .ground_object_at(0, 10, 19)
            .unwrap()
            .top,
        Some((1, 3))
    );

    // A second same-ID node survives the first deletion.
    let mut duplicate = Packet::new(vec![0, 1, 221, 0, 132]);
    client.dispatch_packet_377(107, &mut duplicate).unwrap();
    let generation = client.gens.scene;
    for (opcode, bytes) in [
        (107, vec![0, 2, 221, 0, 129]),
        (107, vec![0, 1, 221, 0]),
        (208, vec![0, 130, 163]),
        (208, vec![0, 129]),
    ] {
        let mut invalid = Packet::new(bytes);
        assert!(client.dispatch_packet_377(opcode, &mut invalid).is_err());
        assert_eq!(invalid.pos, 0);
        assert_eq!(client.gens.scene, generation);
    }
    // Deletion masks bit 15 and uses g1_alt1(tile).
    let mut delete = Packet::new(vec![128, 129, 163]);
    client.dispatch_packet_377(208, &mut delete).unwrap();
    let objects = client.ground_obj.get_mut(0, 10, 19).unwrap();
    assert_eq!(objects.head().unwrap().id, 1);
    assert!(objects.next_node().is_none());
    let mut delete = Packet::new(vec![0, 129, 163]);
    client.dispatch_packet_377(208, &mut delete).unwrap();
    assert!(client.ground_obj.get(0, 10, 19).is_none());
    assert!(client
        .world
        .as_deref()
        .unwrap()
        .ground_object_at(0, 10, 19)
        .is_none());
}

#[test]
fn tutorial_ground_count_matches_old_count_and_is_transactional() {
    let mut cache = Cache::default();
    cache.objs.push(Default::default());
    let mut client = client_with_cache(cache);
    client.zone_update_x = 8;
    client.zone_update_z = 16;
    let mut objects = LinkList::new();
    for count in [5, 5, 4] {
        objects.push(ClientObj::new(0, count));
    }
    client.ground_obj.set(0, 10, 19, Some(objects));
    fn counts(client: &mut Client) -> Vec<i32> {
        let objects = client.ground_obj.get_mut(0, 10, 19).unwrap();
        let mut values = Vec::new();
        let mut node = objects.head();
        while let Some(obj) = node {
            values.push(obj.count);
            node = objects.next_node();
        }
        values.sort_unstable();
        values
    }
    // Java 8736-8747: packed tile, masked object 0, old 5, new 9.
    let bytes = [0x23, 0x80, 0, 0, 5, 0, 9];
    let generation = client.gens.scene;
    for len in 0..bytes.len() {
        let mut packet = Packet::new(bytes[..len].to_vec());
        assert!(client.dispatch_packet_377(121, &mut packet).is_err());
        assert_eq!(packet.pos, 0);
        assert_eq!(counts(&mut client), [4, 5, 5]);
        assert_eq!(client.gens.scene, generation);
    }
    let mut invalid = bytes;
    invalid[1] = 0;
    invalid[2] = 1;
    let mut batch = vec![8, 144, 121];
    batch.extend(bytes);
    batch.push(121);
    batch.extend(invalid);
    let mut packet = Packet::new(batch);
    assert!(client.dispatch_packet_377(183, &mut packet).is_err());
    assert_eq!(packet.pos, 0);
    assert_eq!(counts(&mut client), [4, 5, 5]);
    assert_eq!(client.gens.scene, generation);
    let mut packet = Packet::new(bytes.to_vec());
    client.dispatch_packet_377(121, &mut packet).unwrap();
    assert_eq!(packet.pos, bytes.len());
    assert_eq!(counts(&mut client), [4, 5, 9]);
    assert_eq!(client.gens.scene, generation + 1);
    let mut no_match = Packet::new(vec![0x23, 0, 0, 0, 8, 0, 7]);
    client.dispatch_packet_377(121, &mut no_match).unwrap();
    assert_eq!(counts(&mut client), [4, 5, 9]);
    let mut absent = Packet::new(vec![0x22, 0, 0, 0, 5, 0, 9]);
    client.dispatch_packet_377(121, &mut absent).unwrap();
    assert!(client.ground_obj.get(0, 10, 18).is_none());
}

#[test]
fn tutorial_object_reveal_matches_java_receiver_and_scene_guards() {
    let mut cache = Cache::default();
    cache.objs.resize_with(2, Default::default);
    let mut client = client_with_cache(cache);
    client.self_slot = 7;
    client.zone_update_x = 8;
    client.zone_update_z = 16;
    // Java 8652-8657: tile (2,3), count 4, object 1, receiver 8.
    let bytes = [163, 132, 0, 0, 129, 0, 136];
    let generation = client.gens.scene;
    for len in 0..bytes.len() {
        let mut packet = Packet::new(bytes[..len].to_vec());
        assert!(client.dispatch_packet_377(106, &mut packet).is_err());
        assert_eq!(packet.pos, 0);
        assert_eq!(client.gens.scene, generation);
        assert!(client.ground_obj.get(0, 10, 19).is_none());
    }
    for invalid in [
        vec![163, 132, 0, 0, 130, 0, 136],   // missing object 2
        vec![163, 132, 0, 0, 129, 255, 126], // invalid receiver 65534
    ] {
        let mut packet = Packet::new(invalid);
        assert!(client.dispatch_packet_377(106, &mut packet).is_err());
        assert_eq!(packet.pos, 0);
        assert_eq!(client.gens.scene, generation);
        assert!(client.ground_obj.get(0, 10, 19).is_none());
    }
    let mut packet = Packet::new(bytes.to_vec());
    client.dispatch_packet_377(106, &mut packet).unwrap();
    assert_eq!(packet.pos, bytes.len());
    assert_eq!(client.gens.scene, generation + 1);
    assert_eq!(
        client
            .world
            .as_deref()
            .unwrap()
            .ground_object_at(0, 10, 19)
            .unwrap()
            .top,
        Some((1, 4))
    );
    // The owner already sees the private object. Do not duplicate it.
    let mut owner = Packet::new(vec![163, 137, 0, 0, 129, 0, 135]);
    client.dispatch_packet_377(106, &mut owner).unwrap();
    assert_eq!(owner.pos, bytes.len());
    let objects = client.ground_obj.get_mut(0, 10, 19).unwrap();
    let obj = objects.head().unwrap();
    assert_eq!((obj.id, obj.count), (1, 4));
    assert!(objects.next_node().is_none());
    // Java compares the broadcast sentinel with the PID like any receiver.
    let mut broadcast = Packet::new(vec![163, 137, 0, 0, 129, 255, 127]);
    client.dispatch_packet_377(106, &mut broadcast).unwrap();
    assert_eq!(broadcast.pos, bytes.len());
    let objects = client.ground_obj.get_mut(0, 10, 19).unwrap();
    let mut counts = Vec::new();
    let mut node = objects.head();
    while let Some(obj) = node {
        assert_eq!(obj.id, 1);
        counts.push(obj.count);
        node = objects.next_node();
    }
    counts.sort_unstable();
    assert_eq!(counts, [4, 9]);
    client.zone_update_x = 103;
    client.zone_update_z = 103;
    let mut outside = Packet::new(bytes.to_vec());
    client.dispatch_packet_377(106, &mut outside).unwrap();
    assert_eq!(outside.pos, bytes.len());
    assert!(client.ground_obj.get(0, 103, 103).is_none());
}

#[test]
fn tutorial_enclosed_object_reveal_validates_whole_observed_batch() {
    let mut cache = Cache::default();
    cache.objs.resize_with(2531, Default::default);
    let mut client = client_with_cache(cache);
    client.self_slot = 7;
    client.zone_update_x = 8;
    client.zone_update_z = 16;
    // Reconstructed from the decoded live frame: origin (64,64), tile
    // (5,6), two count-1 objects 2530/2134, receiver 2. Not a raw capture.
    let bytes = [
        64, 192, 106, 214, 129, 0, 9, 98, 0, 130, 106, 214, 129, 0, 8, 214, 0, 130,
    ];
    let mut invalid_object = bytes;
    invalid_object[14] = 10;
    let mut invalid_receiver = bytes;
    invalid_receiver[16] = 8;
    invalid_receiver[17] = 128;
    let generation = client.gens.scene;
    for invalid in [
        bytes[..17].to_vec(),
        invalid_object.to_vec(),
        invalid_receiver.to_vec(),
    ] {
        let mut packet = Packet::new(invalid);
        assert!(client.dispatch_packet_377(183, &mut packet).is_err());
        assert_eq!(packet.pos, 0);
        assert_eq!(client.gens.scene, generation);
        assert_eq!((client.zone_update_x, client.zone_update_z), (8, 16));
        assert!(client.ground_obj.get(0, 69, 70).is_none());
    }
    let mut packet = Packet::new(bytes.to_vec());
    client.dispatch_packet_377(183, &mut packet).unwrap();
    assert_eq!(packet.pos, bytes.len());
    assert_eq!((client.zone_update_x, client.zone_update_z), (64, 64));
    assert_eq!(client.gens.scene, generation + 1);
    let objects = client.ground_obj.get_mut(0, 69, 70).unwrap();
    let mut values = Vec::new();
    let mut node = objects.head();
    while let Some(obj) = node {
        values.push((obj.id, obj.count));
        node = objects.next_node();
    }
    values.sort_unstable();
    assert_eq!(values, [(2134, 1), (2530, 1)]);
    assert!(client
        .world
        .as_deref()
        .unwrap()
        .ground_object_at(0, 69, 70)
        .is_some());
}

#[test]
fn enclosed_firemaking_batch_rejects_late_invalid_and_unknown_children() {
    let mut cache = Cache::default();
    cache.objs.push(Default::default());
    let mut client = client_with_cache(cache);
    for suffix in [
        vec![107, 0, 1, 221, 0, 129], // invalid second object
        vec![60],                     // unknown enclosed opcode
    ] {
        let mut batch = vec![8, 144, 107, 0, 0, 221, 0, 129];
        batch.extend(suffix);
        let mut packet = Packet::new(batch);
        let generation = client.gens.scene;
        assert!(client.dispatch_packet_377(183, &mut packet).is_err());
        assert_eq!(packet.pos, 0);
        assert_eq!(client.gens.scene, generation);
        assert_eq!((client.zone_update_x, client.zone_update_z), (0, 0));
        assert!(client.ground_obj.get(0, 10, 19).is_none());
    }
    let mut packet = Packet::new(vec![8, 144, 107, 0, 0, 221, 0, 129, 208, 0, 128, 163]);
    client.dispatch_packet_377(183, &mut packet).unwrap();
    assert_eq!((client.zone_update_x, client.zone_update_z), (8, 16));
    assert!(client.ground_obj.get(0, 10, 19).is_none());
    assert!(client
        .world
        .as_deref()
        .unwrap()
        .ground_object_at(0, 10, 19)
        .is_none());
}

#[test]
fn chef_player_dialogue_head_matches_java_hash_and_validates_before_apply() {
    let mut client = client();
    client.set_iface(301, IfType::default());
    let player = client.local_player.as_mut().unwrap();
    player.appearance[11] = 257;
    player.appearance[8] = 258;
    player.appearance[0] = 259;
    player.appearance[1] = 260;
    player.colour[0] = 2;
    player.colour[4] = 3;
    let mut packet = Packet::new(vec![173, 1]);
    let generation = client.gens.iface;
    client.dispatch_packet_377(255, &mut packet).unwrap();
    assert_eq!(packet.pos, 2);
    assert_eq!(client.gens.iface, generation + 1);
    let component = client.if_(301).unwrap();
    assert_eq!((component.model1_type, component.model1_id), (3, 79014180));
    client.local_player.as_mut().unwrap().transmog = Some(943);
    let mut packet = Packet::new(vec![173, 1]);
    client.dispatch_packet_377(255, &mut packet).unwrap();
    assert_eq!(client.if_(301).unwrap().model1_id, 305420839);
    let generation = client.gens.iface;
    for bytes in [vec![173], vec![128, 255]] {
        let mut invalid = Packet::new(bytes);
        assert!(client.dispatch_packet_377(255, &mut invalid).is_err());
        assert_eq!(invalid.pos, 0);
        assert_eq!(client.gens.iface, generation);
        assert_eq!(client.if_(301).unwrap().model1_id, 305420839);
    }
    client.local_player = None;
    let mut invalid = Packet::new(vec![173, 1]);
    assert!(client.dispatch_packet_377(255, &mut invalid).is_err());
    assert_eq!(invalid.pos, 0);
    assert_eq!(client.gens.iface, generation);
    assert_eq!(client.if_(301).unwrap().model1_id, 305420839);
}
