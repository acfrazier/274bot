use super::*;
use super::{client, client_with_cache};

fn setup_ifaces(client: &mut Client, layers: &[(usize, i32, i32)]) {
    for &(id, layer, kind) in layers {
        client.set_iface(
            id,
            IfType {
                id: id as i32,
                layer_id: layer,
                r#type: kind,
                ..Default::default()
            },
        );
        client.iface_mut(id).unwrap().text = format!("decoded {id}");
    }
}

fn install_revision377_overlays(client: &mut Client) {
    Arc::get_mut(&mut client.cache).unwrap().revision_377 =
        Some(Box::new(crate::config::CacheRevision377 {
            config: Default::default(),
            interfaces: crate::config::runtime_377::InterfaceFields377 {
                client_code_layers: Default::default(),
                type1_fields: Vec::new(),
                null_string_masks: Vec::new(),
                initial_overlays: client.ifaces_mut.as_vec_snapshot(),
            },
        }));
}

fn mutate_iface(client: &mut Client, id: usize, text: &str) {
    let com = client.iface_mut(id).unwrap();
    com.text = text.into();
    com.anim_frame = 8;
    com.anim_cycle = 9;
    com.model1_id = 55;
    com.hide = true;
}

fn assert_iface_reset(client: &Client, id: usize, expected_text: String) {
    let com = client.if_(id).unwrap();
    assert_eq!(com.text, expected_text);
    assert_eq!((com.anim_frame, com.anim_cycle, com.model1_id), (0, 0, 0));
    assert!(!com.hide);
}

#[test]
fn open_chat_unloads_replaced_layers_but_retains_inventory_and_same_chat() {
    let mut client = client();
    setup_ifaces(
        &mut client,
        &[
            (200, -1, ComponentType::TYPE_LAYER),
            (201, 200, ComponentType::TYPE_TEXT),
            (202, 200, ComponentType::TYPE_INV),
            (210, -1, ComponentType::TYPE_LAYER),
            (211, 210, ComponentType::TYPE_MODEL),
            (220, -1, ComponentType::TYPE_LAYER),
            (221, 220, ComponentType::TYPE_TEXT),
            (300, -1, ComponentType::TYPE_LAYER),
            (301, 300, ComponentType::TYPE_TEXT),
        ],
    );
    client.iface_mut(202).unwrap().link_obj_type = Some(vec![0, 0]);
    client.iface_mut(202).unwrap().link_obj_number = Some(vec![0, 0]);
    install_revision377_overlays(&mut client);
    for id in [201, 211, 221, 301] {
        mutate_iface(&mut client, id, "live change");
    }
    client.iface_mut(202).unwrap().link_obj_type = Some(vec![11, 22]);
    client.main_modal_id = 200;
    client.side_modal_id = 210;
    client.chat_modal_id = 220;
    let mut open = Packet::new(vec![1, 44]);
    client.dispatch_packet_377(109, &mut open).unwrap();
    assert_eq!(client.chat_modal_id, 300);
    assert_eq!((client.main_modal_id, client.side_modal_id), (-1, -1));
    for id in [201, 211, 221] {
        assert_iface_reset(&client, id, format!("decoded {id}"));
    }
    assert_eq!(
        client.if_(202).unwrap().link_obj_type.as_deref(),
        Some(&[11, 22][..])
    );
    assert_eq!(client.if_(301).unwrap().text, "live change");
    let mut same = Packet::new(vec![1, 44]);
    client.dispatch_packet_377(109, &mut same).unwrap();
    assert_eq!(client.if_(301).unwrap().text, "live change");
    let mut reopen = Packet::new(vec![0, 220]);
    client.dispatch_packet_377(109, &mut reopen).unwrap();
    assert_eq!(client.if_(301).unwrap().text, "decoded 301");
    assert_eq!(client.if_(221).unwrap().text, "decoded 221");
}

#[test]
fn close_button_377_unloads_layers_and_preserves_inventory() {
    let mut client = client();
    setup_ifaces(
        &mut client,
        &[
            (200, -1, ComponentType::TYPE_LAYER),
            (201, 200, ComponentType::TYPE_TEXT),
            (202, 200, ComponentType::TYPE_INV),
            (210, -1, ComponentType::TYPE_LAYER),
            (211, 210, ComponentType::TYPE_MODEL),
            (220, -1, ComponentType::TYPE_LAYER),
            (221, 220, ComponentType::TYPE_TEXT),
        ],
    );
    install_revision377_overlays(&mut client);
    for id in [201, 211, 221] {
        mutate_iface(&mut client, id, "server override");
    }
    client.iface_mut(202).unwrap().link_obj_type = Some(vec![11, 22]);
    client.main_modal_id = 200;
    client.side_modal_id = 210;
    client.chat_modal_id = 220;
    client.dialog_input_open = true;
    client.resumed_pause_button = true;
    client.redraw_side = false;
    client.redraw_icons = false;
    client.redraw_chat = false;
    assert!(client.ensure_menu_slot(0));
    client.menu_action[0] = crate::client::MiniMenuAction::CLOSE_BUTTON;
    client.doAction(0);
    assert_eq!(
        (
            client.main_modal_id,
            client.side_modal_id,
            client.chat_modal_id
        ),
        (-1, -1, -1)
    );
    assert!(client.redraw_side && client.redraw_icons && client.redraw_chat);
    assert!(!client.resumed_pause_button);
    assert!(
        !client.dialog_input_open,
        "the common menu-action prologue closes the count prompt"
    );
    assert_eq!(&client.out.data()[..client.out.pos], &[110]);
    for id in [201, 211, 221] {
        assert_iface_reset(&client, id, format!("decoded {id}"));
    }
    assert_eq!(
        client.if_(202).unwrap().link_obj_type.as_deref(),
        Some(&[11, 22][..])
    );
}

#[test]
fn close_button_377_resets_continue_only_for_side_or_chat_layers() {
    for (side, chat, main) in [
        (-1, -1, -1),
        (-1, -1, 200),
        (210, -1, -1),
        (-1, 220, -1),
        (210, 220, 200),
    ] {
        let mut client = client();
        client.side_modal_id = side;
        client.chat_modal_id = chat;
        client.main_modal_id = main;
        client.resumed_pause_button = true;
        assert!(client.ensure_menu_slot(0));
        client.menu_action[0] = crate::client::MiniMenuAction::CLOSE_BUTTON;
        client.doAction(0);
        assert_eq!(client.resumed_pause_button, side == -1 && chat == -1);
    }
    // Java 289 also retains the debounce when no side/chat modal closes.
    let mut client = client();
    client.revision = crate::client::ClientRevision::R289;
    client.resumed_pause_button = true;
    assert!(client.ensure_menu_slot(0));
    client.menu_action[0] = crate::client::MiniMenuAction::CLOSE_BUTTON;
    client.doAction(0);
    assert!(client.resumed_pause_button);
}

#[test]
fn late_text_packet_invalidates_only_its_visible_cached_layer() {
    let mut client = client();
    client.side_icon[3] = 300;
    client.active_icon = 3;
    client.chat_modal_id = 400;
    client.tut_com_id = 500;
    let bytes = [173, 1, b't', b'i', b'n', 10]; // component 301, Java g2_alt3.
    for (layer, side, chat) in [
        (300, true, false),
        (400, false, true),
        (500, false, true),
        (600, false, false),
    ] {
        client.set_iface(
            301,
            IfType {
                layer_id: layer,
                ..Default::default()
            },
        );
        client.redraw_side = false;
        client.redraw_chat = false;
        let generation = client.gens.iface;
        let mut packet = Packet::new(bytes.to_vec());
        client.dispatch_packet_377(232, &mut packet).unwrap();
        assert_eq!(client.if_(301).unwrap().text, "tin");
        assert_eq!((client.redraw_side, client.redraw_chat), (side, chat));
        assert_eq!(client.gens.iface, generation + 1);
    }
    client.redraw_chat = false;
    client.redraw_side = false;
    let generation = client.gens.iface;
    for len in 0..bytes.len() {
        let mut packet = Packet::new(bytes[..len].to_vec());
        assert!(client.dispatch_packet_377(232, &mut packet).is_err());
        assert_eq!(packet.pos, 0);
        assert_eq!(client.if_(301).unwrap().text, "tin");
        assert!(!client.redraw_chat && !client.redraw_side);
        assert_eq!(client.gens.iface, generation);
    }
}

#[test]
fn survival_inventory_full_partial_and_validation_are_transactional() {
    let mut cache = Cache::default();
    cache.objs.resize_with(2, Default::default);
    let mut client = client_with_cache(cache);
    client.set_iface(300, IfType::default());
    let inv = client.iface_mut(300).unwrap();
    inv.link_obj_type = Some(vec![9; 3]);
    inv.link_obj_number = Some(vec![9; 3]);
    // Java 8065-8085: LE biased IDs, negated quantities, LE large count.
    let mut full = Packet::new(vec![1, 44, 0, 2, 129, 0, 255, 130, 0, 1, 244, 1, 0, 0]);
    client.dispatch_packet_377(206, &mut full).unwrap();
    assert_eq!(
        client.if_(300).unwrap().link_obj_type.as_deref(),
        Some(&[1, 2, 0][..])
    );
    assert_eq!(
        client.if_(300).unwrap().link_obj_number.as_deref(),
        Some(&[1, 500, 0][..])
    );
    let generation = client.gens.inv;
    let mut partial = Packet::new(vec![1, 44, 2, 0, 2, 4]);
    client.dispatch_packet_377(134, &mut partial).unwrap();
    assert_eq!(
        client.if_(300).unwrap().link_obj_type.as_deref(),
        Some(&[1, 2, 2][..])
    );
    assert_eq!(
        client.if_(300).unwrap().link_obj_number.as_deref(),
        Some(&[1, 500, 4][..])
    );
    assert!(client.gens.inv > generation);
    let generation = client.gens.inv;
    let mut invalid = Packet::new(vec![1, 44, 0, 0, 2, 9, 2, 0, 3, 1]);
    assert!(client.dispatch_packet_377(134, &mut invalid).is_err());
    assert_eq!(invalid.pos, 0);
    assert_eq!(client.gens.inv, generation);
    assert_eq!(
        client.if_(300).unwrap().link_obj_number.as_deref(),
        Some(&[1, 500, 4][..])
    );
}

#[test]
fn survival_object_display_angles_and_tab_flash_match_java() {
    let mut cache = Cache::default();
    cache.objs.push(ObjType {
        xan2d: 100,
        yan2d: 200,
        zoom2d: 2000,
        ..Default::default()
    });
    let mut client = client_with_cache(cache);
    client.set_iface(301, IfType::default());
    let mut object = Packet::new(vec![0, 250, 0, 0, 173, 1]);
    client.dispatch_packet_377(21, &mut object).unwrap();
    let mut position = Packet::new(vec![10, 0, 236, 255, 1, 45]);
    client.dispatch_packet_377(166, &mut position).unwrap();
    assert_eq!(
        (client.if_(301).unwrap().x, client.if_(301).unwrap().y),
        (-20, 10)
    );
    let com = client.if_(301).unwrap();
    assert_eq!((com.model1_type, com.model1_id), (4, 0));
    assert_eq!(
        (com.model_xan, com.model_yan, com.model_zoom),
        (100, 200, 800)
    );
    let mut angle = Packet::new(vec![1, 172, 173, 1, 3, 104, 144, 1]);
    client.dispatch_packet_377(186, &mut angle).unwrap();
    let com = client.if_(301).unwrap();
    assert_eq!(
        (com.model_xan, com.model_yan, com.model_zoom),
        (300, 400, 1000)
    );
    let mut invalid = Packet::new(vec![0, 0, 0, 0, 173, 1]);
    assert!(client.dispatch_packet_377(21, &mut invalid).is_err());
    assert_eq!(client.if_(301).unwrap().model_zoom, 1000);
    client.active_icon = 3;
    let mut flash = Packet::new(vec![3]);
    client.dispatch_packet_377(238, &mut flash).unwrap();
    assert_eq!((client.active_icon, client.tut_flash_icon), (1, 3));
    assert!(client.redraw_side);
}
