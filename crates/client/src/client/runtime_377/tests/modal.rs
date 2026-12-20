use super::*;
use super::{audio::stopped_ondemand, client};
#[test]
fn fullscreen_open_and_all_modal_replacements_preserve_java_layer_lifecycle() {
    let mut client = client();
    for id in 0..5 {
        client.set_iface(id, IfType::default());
    }
    client.set_iface(
        5,
        IfType {
            layer_id: 1,
            client_code: 660,
            ..Default::default()
        },
    );
    for opcode in [29, 109, 159, 128, 246] {
        client.main_modal_id = 2;
        client.side_modal_id = 3;
        client.chat_modal_id = 4;
        client.dialog_input_open = true;
        client.resumed_pause_button = true;
        let generation = client.gens.iface;
        client
            .dispatch_packet_377(253, &mut Packet::new(vec![0, 0, 0, 129]))
            .unwrap();
        assert_eq!(
            (
                client.fullscreen_interface_id_0,
                client.fullscreen_interface_id_1
            ),
            (1, 0)
        );
        assert_eq!(client.welcome_interface_id, 1);
        assert_eq!(
            (
                client.main_modal_id,
                client.side_modal_id,
                client.chat_modal_id
            ),
            (-1, -1, -1)
        );
        assert!(!client.dialog_input_open && !client.resumed_pause_button);
        assert_eq!(client.gens.iface, generation + 1);
        let bytes = match opcode {
            29 => vec![],
            109 => vec![0, 2],
            128 => vec![0, 130, 131, 0],
            _ => vec![130, 0],
        };
        client
            .dispatch_packet_377(opcode, &mut Packet::new(bytes))
            .unwrap();
        assert_eq!(
            (
                client.fullscreen_interface_id_0,
                client.fullscreen_interface_id_1
            ),
            (-1, -1)
        );
        assert!(client.redraw_frame);
        match opcode {
            109 => assert_eq!(client.chat_modal_id, 2),
            159 | 128 => assert_eq!(client.main_modal_id, 2),
            246 => assert_eq!(client.side_modal_id, 2),
            _ => {}
        }
    }
    client
        .dispatch_packet_377(253, &mut Packet::new(vec![0, 0, 0, 129]))
        .unwrap();
    client.out.pos = 0;
    client.close_interfaces_377();
    assert_eq!(client.fullscreen_interface_id(), -1);
    assert_eq!(client.out.data()[0], 110);
}

#[test]
fn login_metadata_does_not_open_a_modal_and_reboot_timer_uses_java_cycles() {
    let mut client = client();
    let bytes = vec![
        2, 0, 131, 0, 0, 9, 0, 4, 232, 3, 0, 133, 3, 103, 0, 30, 4, 3, 2, 1, 132, 0, 127,
    ];
    client
        .dispatch_packet_377(76, &mut Packet::new(bytes))
        .unwrap();
    let info = client.last_login_377.as_ref().unwrap();
    assert_eq!(
        (
            info.days_since_password_change,
            info.field371,
            info.field504
        ),
        (2, 3, 4)
    );
    assert_eq!(
        (
            info.current_day,
            info.previous_login_day,
            info.recovery_change_day
        ),
        (1000, 999, 4)
    );
    assert_eq!(
        (info.unread_messages, info.members_days, info.last_address),
        (5, 30, 0x01020304)
    );
    assert_eq!(
        (
            client.last_login_ip,
            client.days_since_login,
            client.last_login_message_count
        ),
        (0x01020304, 1, 5)
    );
    assert_eq!(
        (client.main_modal_id, client.fullscreen_interface_id()),
        (-1, -1)
    );
    assert!(client.last_login_dns_display.is_none());
    assert_eq!(client.out.pos, 0);
    client
        .dispatch_packet_377(190, &mut Packet::new(vec![10, 0]))
        .unwrap();
    assert_eq!(client.reboot_timer, 300);
}

fn send_private_message(client: &mut Client, alice: i64, body: &[u8], id: i32, staff: u8) {
    let mut bytes = alice.to_be_bytes().to_vec();
    bytes.extend(id.to_be_bytes());
    bytes.push(staff);
    bytes.extend(body);
    client
        .dispatch_packet_377(135, &mut Packet::new(bytes))
        .unwrap();
}

#[test]
fn friend_and_private_message_packets_update_social_state_and_filter_duplicates() {
    let mut client = client();
    let alice = JString::to_userhash("alice") as i64;
    for world in [0, 2] {
        let mut bytes = alice.to_be_bytes().to_vec();
        bytes.push(world);
        client
            .dispatch_packet_377(78, &mut Packet::new(bytes))
            .unwrap();
    }
    assert_eq!(client.friend_count, 1);
    assert_eq!(client.friend_node_id[0], 2);
    assert_eq!(client.chat_text[0], "Alice has logged in.");
    assert!(client.redraw_side);
    let mut packed = Packet::new(vec![0; 100]);
    WordPack::pack(&mut packed, "hello alice");
    let body = packed.data()[..packed.pos].to_vec();
    send_private_message(&mut client, alice, &body, 1, 0);
    assert_eq!(client.chat_type[0], 3);
    assert_eq!(client.chat_username[0], "Alice");
    assert_eq!(client.chat_text[0].trim(), "Hello alice");
    let generation = client.gens.chat;
    send_private_message(&mut client, alice, &body, 1, 0);
    assert_eq!(client.gens.chat, generation);
    client.ignore_count = 1;
    client.ignore_userhash[0] = alice;
    send_private_message(&mut client, alice, &body, 2, 1);
    assert_eq!(client.gens.chat, generation);
    send_private_message(&mut client, alice, &body, 3, 3);
    assert_eq!(client.chat_username[0], "@cr2@Alice");
    assert_eq!(client.chat_type[0], 7);
    client.chat_disabled = 1;
    send_private_message(&mut client, alice, &body, 4, 2);
    assert_eq!(client.private_message_count, 2);
}

#[test]
fn active_tab_and_model_apply_to_the_component() {
    let mut client = client();
    client.set_iface(1, IfType::default());
    client.on_demand = Some(stopped_ondemand());
    let mut packet = Packet::new(vec![128, 0, 129, 0]);
    client.dispatch_packet_377(216, &mut packet).unwrap();
    let com = client.if_(1).unwrap();
    assert_eq!((com.model1_type, com.model1_id), (1, 0));
    client.redraw_side = false;
    client.redraw_icons = false;
    client
        .dispatch_packet_377(252, &mut Packet::new(vec![253]))
        .unwrap();
    assert_eq!(client.active_icon, 3);
    assert!(client.redraw_side && client.redraw_icons);
}
