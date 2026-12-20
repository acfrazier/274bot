use super::*;
use super::{client, client_with_cache};
pub(super) fn stopped_ondemand() -> OnDemand {
    use std::io::Write;
    // A whole-compressed versionlist keeps the actual OnDemand reference
    // validator in the packet path without a cache or network dependency.
    let files: [(&str, &[u8]); 8] = [
        ("model_version", &[0, 1]),
        ("anim_version", &[0, 1]),
        ("midi_version", &[0, 1]),
        ("map_version", &[0, 1]),
        ("model_crc", &[0; 4]),
        ("anim_crc", &[0; 4]),
        ("midi_crc", &[0; 4]),
        ("map_crc", &[0; 4]),
    ];
    let mut body = Packet::new(vec![0; 256]);
    body.p2(files.len() as i32);
    for (name, data) in files {
        body.p4(JagFile::gen_hash(name));
        body.p3(data.len() as i32);
        body.p3(data.len() as i32);
    }
    for (_, data) in files {
        body.pdata(data, 0, data.len());
    }
    let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
    encoder.write_all(&body.data()[..body.pos]).unwrap();
    let compressed = encoder.finish().unwrap();
    let mut archive = Packet::new(vec![0; compressed.len() + 6]);
    archive.p3(body.pos as i32);
    archive.p3((compressed.len() - 4) as i32);
    archive.pdata(&compressed[4..], 0, compressed.len() - 4);
    let versionlist = JagFile::new(archive.data()[..archive.pos].to_vec());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut od = OnDemand::new_with_revision(
        &versionlist,
        "127.0.0.1",
        listener.local_addr().unwrap().port(),
        "",
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ClientRevision::R377,
    )
    .unwrap();
    od.stop(); // Retain tables and the client queue, without a worker.
    od
}

#[test]
fn quest_jingle_validates_then_obeys_java_lowmem_and_mute_guards() {
    let mut client = client();
    client.on_demand = Some(stopped_ondemand());
    client.midi_song = 7;
    client.next_midi_song = 8;
    client.next_music_delay = 9;
    client.midi_fading = true;
    let bytes = [0, 0, 0x34, 0x12, 0x56]; // song 0, delay 0x123456.
    for invalid in (0..bytes.len())
        .map(|len| bytes[..len].to_vec())
        .chain([vec![1, 0, 0x34, 0x12, 0x56]])
    {
        let mut packet = Packet::new(invalid);
        assert!(client.dispatch_packet_377(249, &mut packet).is_err());
        assert_eq!(packet.pos, 0);
        assert_eq!((client.midi_song, client.next_music_delay), (7, 9));
        assert!(client.midi_fading);
        assert_eq!(client.on_demand.as_ref().unwrap().remaining(), 0);
    }
    for (lowmem, active) in [(true, true), (false, false)] {
        client.config.lowmem = lowmem;
        client.midi_active = active;
        let mut packet = Packet::new(bytes.to_vec());
        client.dispatch_packet_377(249, &mut packet).unwrap();
        assert_eq!(packet.pos, bytes.len());
        assert_eq!((client.midi_song, client.next_music_delay), (7, 9));
        assert!(client.midi_fading);
        assert_eq!(client.on_demand.as_ref().unwrap().remaining(), 0);
    }
    client.config.lowmem = false;
    client.midi_active = true;
    let mut packet = Packet::new(bytes.to_vec());
    client.dispatch_packet_377(249, &mut packet).unwrap();
    assert_eq!(packet.pos, bytes.len());
    assert_eq!(client.midi_song, 0);
    assert_eq!(client.next_music_delay, 0x123456);
    assert_eq!(client.next_midi_song, 8);
    assert!(!client.midi_fading);
    assert_eq!(client.on_demand.as_ref().unwrap().remaining(), 1);
}

#[test]
fn synth_sound_respects_java_lowmem_and_sentinel_branches() {
    let mut client = client();
    let mut quiet = Packet::new(vec![0, 0, 1, 0, 18]);
    client.dispatch_packet_377(26, &mut quiet).unwrap();
    assert_eq!(client.wave_count, 0);
    client.config.lowmem = false;
    client.wave_enabled = true;
    Arc::make_mut(&mut client.jagfx.delays)[0] = 7;
    let mut sound = Packet::new(vec![0, 0, 2, 0, 18]);
    client.dispatch_packet_377(26, &mut sound).unwrap();
    assert_eq!(client.wave_count, 1);
    assert_eq!(
        (
            client.wave_ids[0],
            client.wave_loops[0],
            client.wave_delay[0]
        ),
        (0, 2, 25)
    );
    client.config.lowmem = true;
    client.wave_enabled = false;
    let mut sentinel = Packet::new(vec![255, 255, 1, 255, 255]);
    client.dispatch_packet_377(26, &mut sentinel).unwrap();
    assert_eq!(client.wave_count, 2);
    assert_eq!((client.wave_ids[1], client.wave_delay[1]), (-1, 0));
}

#[test]
fn dialogue_pages_apply_heads_animation_text_and_reset_continue_latch() {
    let mut cache = Cache::default();
    cache.npcs.push(Default::default());
    cache.seqs.push(Default::default());
    let mut client = client_with_cache(cache);

    let page = IfType {
        children: Some(vec![301]),
        ..Default::default()
    };
    client.set_iface(300, page);
    client.set_iface(301, IfType::default());
    client.set_iface(302, IfType::default());
    client.set_iface(303, IfType::default());
    client.iface_mut(301).unwrap().model_anim = 7;
    client.iface_mut(301).unwrap().anim_frame = 4;
    client.iface_mut(301).unwrap().anim_cycle = 5;

    let mut head = Packet::new(vec![0, 128, 45, 1]);
    client.dispatch_packet_377(162, &mut head).unwrap();
    let mut animation = Packet::new(vec![173, 1, 0, 128]);
    client.dispatch_packet_377(2, &mut animation).unwrap();
    let mut text = Packet::new([vec![174, 1], b"Hello, adventurer!".to_vec(), vec![10]].concat());
    client.dispatch_packet_377(232, &mut text).unwrap();
    let mut hide = Packet::new(vec![1, 1, 45]);
    client.dispatch_packet_377(82, &mut hide).unwrap();

    let component = client.iface_mut(301).unwrap();
    assert_eq!((component.model1_type, component.model1_id), (2, 0));
    assert_eq!(
        (
            component.model_anim,
            component.anim_frame,
            component.anim_cycle
        ),
        (0, 0, 0)
    );
    assert!(client.iface_mut(301).unwrap().hide);
    assert_eq!(client.iface_mut(302).unwrap().text, "Hello, adventurer!");

    client.iface_mut(301).unwrap().anim_frame = 8;
    client.iface_mut(301).unwrap().anim_cycle = 9;
    client.main_modal_id = 40;
    client.side_modal_id = 41;
    client.chat_modal_id = 42;
    client.resumed_pause_button = true;
    let iface_generation = client.gens.iface;
    let mut first_page = Packet::new(vec![1, 44]);
    client.dispatch_packet_377(109, &mut first_page).unwrap();
    assert_eq!(client.chat_modal_id, 300);
    assert_eq!(client.main_modal_id, -1);
    assert_eq!(client.side_modal_id, -1);
    assert!(!client.resumed_pause_button);
    assert_eq!(client.gens.iface, iface_generation + 1);
    let component = client.iface_mut(301).unwrap();
    assert_eq!((component.model1_type, component.model1_id), (2, 0));
    assert_eq!(
        (
            component.model_anim,
            component.anim_frame,
            component.anim_cycle
        ),
        (0, 0, 0)
    );

    client.resumed_pause_button = true;
    let mut second_page = Packet::new(vec![1, 47]);
    client.dispatch_packet_377(109, &mut second_page).unwrap();
    assert_eq!(client.chat_modal_id, 303);
    assert!(!client.resumed_pause_button);
}

#[test]
fn invalid_dialogue_resource_fails_before_any_mutation() {
    let mut cache = Cache::default();
    cache.npcs.push(Default::default());
    let mut client = client_with_cache(cache);
    client.set_iface(301, IfType::default());
    let component = client.iface_mut(301).unwrap();
    component.model1_type = 4;
    component.model1_id = 55;
    component.model_anim = 7;
    component.anim_frame = 8;
    component.anim_cycle = 9;
    client.main_modal_id = 40;
    client.side_modal_id = 41;
    client.chat_modal_id = 42;
    client.resumed_pause_button = true;
    client.ptype = 73;
    let iface_generation = client.gens.iface;

    let mut invalid_head = Packet::new(vec![0, 129, 45, 1]);
    assert!(client.dispatch_packet_377(162, &mut invalid_head).is_err());

    let component = client.iface_mut(301).unwrap();
    assert_eq!((component.model1_type, component.model1_id), (4, 55));
    assert_eq!(
        (
            component.model_anim,
            component.anim_frame,
            component.anim_cycle
        ),
        (7, 8, 9)
    );
    assert_eq!(client.main_modal_id, 40);
    assert_eq!(client.side_modal_id, 41);
    assert_eq!(client.chat_modal_id, 42);
    assert!(client.resumed_pause_button);
    assert_eq!(client.ptype, 73);
    assert_eq!(invalid_head.pos, 0);
    assert_eq!(client.gens.iface, iface_generation);
}

#[test]
fn quest_colour_decodes_validates_then_applies_java_rgb555() {
    let mut client = client();
    client.set_iface(301, IfType::default());
    client.iface_mut(301).unwrap().colour = 7;
    let generation = client.gens.iface;
    // IF_SETCOLOUR: component BE, RGB555 BE with biased low byte.
    let mut valid = Packet::new(vec![1, 45, 0x7c, 0x80]);
    client.dispatch_packet_377(218, &mut valid).unwrap();
    assert_eq!(client.if_(301).unwrap().colour, 0xf80000);
    assert_eq!(valid.pos, 4);
    assert_eq!(client.gens.iface, generation + 1);
    let mut channels = Packet::new(vec![1, 45, 0x04, 0xc3]);
    client.dispatch_packet_377(218, &mut channels).unwrap();
    assert_eq!(client.if_(301).unwrap().colour, 0x081018);
    let generation = client.gens.iface;
    for bytes in [vec![1, 46, 0x7c, 0x80], vec![1, 45, 0x7c]] {
        let mut invalid = Packet::new(bytes);
        assert!(client.dispatch_packet_377(218, &mut invalid).is_err());
        assert_eq!(invalid.pos, 0);
        assert_eq!(client.if_(301).unwrap().colour, 0x081018);
        assert_eq!(client.gens.iface, generation);
    }
}

#[test]
fn bank_main_side_validates_both_components_before_opening() {
    let mut client = client();
    client.set_iface(301, IfType::default());
    client.set_iface(302, IfType::default());
    client.main_modal_id = 17;
    client.side_modal_id = 18;
    client.chat_modal_id = 19;
    client.dialog_input_open = true;
    client.resumed_pause_button = true;
    let generation = client.gens.iface;
    for bytes in [vec![1, 173, 175, 1], vec![1, 173, 174]] {
        let mut invalid = Packet::new(bytes);
        assert!(client.dispatch_packet_377(128, &mut invalid).is_err());
        assert_eq!(invalid.pos, 0);
        assert_eq!(
            (
                client.main_modal_id,
                client.side_modal_id,
                client.chat_modal_id
            ),
            (17, 18, 19)
        );
        assert!(client.resumed_pause_button && client.dialog_input_open);
        assert_eq!(client.gens.iface, generation);
    }
    let mut valid = Packet::new(vec![1, 173, 174, 1]);
    client.dispatch_packet_377(128, &mut valid).unwrap();
    assert_eq!(
        (
            client.main_modal_id,
            client.side_modal_id,
            client.chat_modal_id
        ),
        (301, 302, -1)
    );
    assert!(!client.dialog_input_open && !client.resumed_pause_button);
    assert!(client.redraw_chat && client.redraw_side && client.redraw_icons);
    assert_eq!(client.gens.iface, generation + 1);
}

#[test]
fn bank_scroll_clamps_and_non_layer_is_unchanged() {
    let mut client = client();
    client.set_iface(
        301,
        IfType {
            r#type: ComponentType::TYPE_LAYER,
            height: 100,
            ..Default::default()
        },
    );
    client.iface_mut(301).unwrap().scroll_height = 300;
    for (wire, expected) in [(150, 150), (500, 200)] {
        let mut packet = Packet::new(vec![
            1,
            45,
            (wire as u8).wrapping_add(128),
            (wire >> 8) as u8,
        ]);
        client.dispatch_packet_377(200, &mut packet).unwrap();
        assert_eq!(client.if_(301).unwrap().scroll_pos, expected);
    }
    let generation = client.gens.iface;
    for bytes in [vec![1, 46, 128, 0], vec![1, 45, 128]] {
        let mut packet = Packet::new(bytes);
        assert!(client.dispatch_packet_377(200, &mut packet).is_err());
        assert_eq!(packet.pos, 0);
        assert_eq!(client.gens.iface, generation);
        assert_eq!(client.if_(301).unwrap().scroll_pos, 200);
    }
    client.set_iface(302, IfType::default());
    client.iface_mut(302).unwrap().scroll_pos = 27;
    client
        .dispatch_packet_377(200, &mut Packet::new(vec![1, 46, 128, 0]))
        .unwrap();
    assert_eq!(client.if_(302).unwrap().scroll_pos, 27);
}

#[test]
fn smithing_inventory_stop_clears_ids_but_keeps_java_counts() {
    let mut client = client();
    client.set_iface(301, IfType::default());
    let inventory = client.iface_mut(301).unwrap();
    inventory.link_obj_type = Some(vec![2, 3]);
    inventory.link_obj_number = Some(vec![7, 8]);
    let generation = client.gens.inv;
    for bytes in [vec![46, 1], vec![45]] {
        let mut packet = Packet::new(bytes);
        assert!(client.dispatch_packet_377(219, &mut packet).is_err());
        assert_eq!(packet.pos, 0);
        assert_eq!(client.gens.inv, generation);
        assert_eq!(
            client.if_(301).unwrap().link_obj_type.as_deref(),
            Some(&[2, 3][..])
        );
    }
    let mut packet = Packet::new(vec![45, 1]);
    client.dispatch_packet_377(219, &mut packet).unwrap();
    assert_eq!(packet.pos, 2);
    assert_eq!(
        client.if_(301).unwrap().link_obj_type.as_deref(),
        Some(&[0, 0][..])
    );
    assert_eq!(
        client.if_(301).unwrap().link_obj_number.as_deref(),
        Some(&[7, 8][..])
    );
    assert_eq!(client.gens.inv, generation + 1);
}
