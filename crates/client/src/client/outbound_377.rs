//! Revision-377 outbound packet writers and session input telemetry.
//!
//! Packet ids and field layouts are taken from Client-Java 377. Keep these
//! helpers independent of the 274/289 `map_client_prot` translation: each
//! in-game emitter uses the generated revision-377 packet descriptor, while
//! the login wrapper is a raw, unencrypted handshake frame.

#[cfg(test)]
use super::client::Client;
#[cfg(test)]
use crate::io::ClientProt377;
use crate::io::Packet;
use std::cell::Cell;
#[cfg(test)]
use std::collections::VecDeque;

#[path = "outbound_377_actions.rs"]
mod outbound_377_actions;
#[path = "outbound_377_client.rs"]
mod outbound_377_client;
#[path = "outbound_377_input.rs"]
mod outbound_377_input;
#[path = "outbound_377_inventory.rs"]
mod outbound_377_inventory;
#[path = "outbound_377_messages.rs"]
mod outbound_377_messages;

use outbound_377_input::{camera_position_377, focus_377, mouse_click_377, mouse_move_377};

pub(crate) use outbound_377_actions::*;
#[cfg(test)]
pub(crate) use outbound_377_client::{
    anticheat_cyclelogic2_377, anticheat_cyclelogic4_377, anticheat_cyclelogic5_377,
};
pub(crate) use outbound_377_input::{event_synth_error_377, resume_p_namedialog_377};
pub(crate) use outbound_377_inventory::*;
pub(crate) use outbound_377_messages::*;

/// Session input state copied from the Java 377 client's persistent fields.
#[derive(Default)]
pub(crate) struct Outbound377 {
    camera_delay: u8,
    camera_pending: bool,
    focus: bool,
    last_click_time: i64,
    mouse_x: i32,
    mouse_y: i32,
    duplicates: i32,
    cyclelogic1: i32,
    cyclelogic2: i32,
    cyclelogic3: i32,
    cyclelogic4: i32,
    cyclelogic5: i32,
    cyclelogic6: i32,
    /// Java `signlink.reporterror` is enabled by default.
    synth_error_reporting_disabled: bool,
    /// Java `chatbackInputOpen == 2`, isolated from legacy prompt state.
    name_dialog_open: bool,
    /// Set by revision-gated shared emitters before the session flush gate.
    pub(crate) unmapped: Cell<Option<i32>>,
}

fn p1_alt3(packet: &mut Packet, value: i32) {
    packet.p1(128i32.wrapping_sub(value));
}

fn p2_alt1(packet: &mut Packet, value: i32) {
    packet.p1(value);
    packet.p1(value >> 8);
}

fn p2_alt2(packet: &mut Packet, value: i32) {
    packet.p1(value >> 8);
    packet.p1(value.wrapping_add(128));
}

fn p2_alt3(packet: &mut Packet, value: i32) {
    packet.p1(value.wrapping_add(128));
    packet.p1(value >> 8);
}
fn p1_alt1(packet: &mut Packet, value: i32) {
    packet.p1(value.wrapping_add(128));
}

fn p1_alt2(packet: &mut Packet, value: i32) {
    packet.p1(value.wrapping_neg());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_wrappers_match_original_java_packet_bytes() {
        let expected: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/revision_377/wire.json"))
                .unwrap();
        let mut block = Packet::alloc(1);
        write_login_block(
            &mut block,
            [1, 2, 0x1234_5678, -1],
            0x7654_3210,
            "alice",
            "test",
        );
        block.rsaenc(
            &((num_bigint::BigUint::from(1u32) << 512usize) - num_bigint::BigUint::from(1u32)),
            &num_bigint::BigUint::from(1u32),
        );
        for reconnect in [false, true] {
            let mut wrapper = Packet::alloc(1);
            write_login_wrapper(
                &mut wrapper,
                LoginWrapperMode {
                    reconnect,
                    low_mem: reconnect,
                },
                &std::array::from_fn(|i| 0x1020_3040 + i as i32),
                &block,
            );
            let expected_hex = expected["wrappers"][usize::from(reconnect)]
                .as_str()
                .unwrap();
            assert_eq!(expected_hex.len(), wrapper.pos * 2);
            for (&actual, pair) in wrapper.data()[..wrapper.pos]
                .iter()
                .zip(expected_hex.as_bytes().as_chunks::<2>().0)
            {
                let expected = u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
                assert_eq!(actual, expected);
            }
        }
    }

    use super::super::{ClientConfig, ClientNpc, ClientPlayer, MiniMenuAction};
    use crate::config::if_type::{ComponentType, IfType, IfTypeMut};
    use crate::config::CornerHeights;
    use crate::core::build::Placement;
    use crate::dash3d::LocShape;
    use crate::io::{ClientProt, ClientRevision};

    fn client_with_revision(
        revision: ClientRevision,
    ) -> crate::client::test_support::IsolatedClient {
        crate::client::test_support::isolated_client_handle(
            ClientConfig {
                host: String::new(),
                port: 0,
                cache_dir: String::new(),
                members: true,
                lowmem: false,
            },
            revision,
        )
    }

    fn set_menu_action(client: &mut Client, action: i32, a: i32, b: i32, c: i32) {
        assert!(client.ensure_menu_slot(0));
        client.menu_action[0] = action;
        client.menu_param_a[0] = a;
        client.menu_param_b[0] = b;
        client.menu_param_c[0] = c;
    }

    fn install_ground_decor(client: &mut Client, location_id: i32, x: i32, z: i32) -> i32 {
        let typecode = location_id << 14;
        client.world.as_deref_mut().unwrap().set_ground_decor(
            0,
            x,
            z,
            &Placement {
                y: 0,
                typecode,
                typecode2: LocShape::GROUND_DECOR,
                heights: CornerHeights {
                    sw: 0,
                    se: 0,
                    ne: 0,
                    nw: 0,
                },
            },
        );
        typecode
    }

    fn do_377_action(
        action: i32,
        a: i32,
        b: i32,
        c: i32,
        prepare: impl FnOnce(&mut Client),
    ) -> crate::client::test_support::IsolatedClient {
        let mut client = client_with_revision(ClientRevision::R377);
        prepare(&mut client);
        set_menu_action(&mut client, action, a, b, c);
        client.doAction(0);
        client
    }

    fn assert_377_route(client: &Client, expected_packet: &[u8]) {
        let bytes = &client.out.data()[..client.out.pos];
        assert!(
            bytes.ends_with(expected_packet),
            "outbound bytes {bytes:?} do not end with {expected_packet:?}"
        );
        let state = client
            .revision_state
            .r377_outbound()
            .expect("377 route must retain revision-specific outbound state");
        assert!(state.unmapped.get().is_none());
        assert_eq!(
            [
                client.oplogic1,
                client.oplogic2,
                client.oplogic3,
                client.oplogic4,
                client.oplogic5,
                client.oplogic6,
                client.oplogic7,
                client.oplogic8,
                client.oplogic9,
            ],
            [0; 9],
            "these Java menu branches have no anticheat preamble"
        );
    }
    #[test]
    fn login_block_matches_java_377_literal() {
        // J:2701-2710 writes opcode 10, four seed words, signlink.uid,
        // username and password as newline-terminated strings.
        let mut block = Packet::alloc(0);
        write_login_block(
            &mut block,
            [0x0102_0304, 0x1112_1314, 0x2122_2324, 0x3132_3334],
            0x4142_4344,
            "u",
            "p",
        );

        assert_eq!(
            &block.data()[..block.pos],
            &[
                0x0a, 0x01, 0x02, 0x03, 0x04, 0x11, 0x12, 0x13, 0x14, 0x21, 0x22, 0x23, 0x24, 0x31,
                0x32, 0x33, 0x34, 0x41, 0x42, 0x43, 0x44, b'u', 0x0a, b'p', 0x0a,
            ]
        );
    }

    #[test]
    fn login_wrapper_matches_java_377_literal() {
        // J:2711-2724: 16, length=(RSA block+40), 255, revision 377,
        // low-memory flag, nine big-endian JAG CRCs, then the RSA bytes.
        let mut rsa_block = Packet::alloc(0);
        rsa_block.p1(0xaa);
        rsa_block.p1(0xbb);
        let checksums = [
            0x0102_0304,
            0x1112_1314,
            0x2122_2324,
            0x3132_3334,
            0x4142_4344,
            0x5152_5354,
            0x6162_6364,
            0x7172_7374,
            0x8182_8384u32 as i32,
        ];
        let mut wrapper = Packet::alloc(1);

        write_login_wrapper(
            &mut wrapper,
            LoginWrapperMode {
                reconnect: false,
                low_mem: true,
            },
            &checksums,
            &rsa_block,
        );

        assert_eq!(
            &wrapper.data()[..wrapper.pos],
            &[
                0x10, 0x2a, 0xff, 0x01, 0x79, 0x01, 0x01, 0x02, 0x03, 0x04, 0x11, 0x12, 0x13, 0x14,
                0x21, 0x22, 0x23, 0x24, 0x31, 0x32, 0x33, 0x34, 0x41, 0x42, 0x43, 0x44, 0x51, 0x52,
                0x53, 0x54, 0x61, 0x62, 0x63, 0x64, 0x71, 0x72, 0x73, 0x74, 0x81, 0x82, 0x83, 0x84,
                0xaa, 0xbb,
            ]
        );
    }

    #[test]
    fn reconnect_wrapper_uses_java_opcode_18() {
        // J:2712-2716 selects 18 for reconnect, with the same 377 wrapper.
        let mut rsa_block = Packet::alloc(0);
        rsa_block.p1(0xaa);
        let mut wrapper = Packet::alloc(1);

        write_login_wrapper(
            &mut wrapper,
            LoginWrapperMode {
                reconnect: true,
                low_mem: false,
            },
            &[0; 9],
            &rsa_block,
        );

        assert_eq!(&wrapper.data()[..2], &[0x12, 0x29]);
        assert_eq!(&wrapper.data()[2..6], &[0xff, 0x01, 0x79, 0x00]);
        assert_eq!(wrapper.data()[wrapper.pos - 1], 0xaa);
    }

    #[test]
    fn minimum_377_game_packets_match_java_literals() {
        // J:3407-3410 (keepalive), 3496-3501 (scene completion), and
        // 9890-9893 (IF_BUTTON; the logout clientButton path allows it).
        let mut packet = Packet::alloc_outbound(1);
        no_timeout(&mut packet);
        assert_eq!(&packet.data()[..packet.pos], &[40]);

        packet.pos = 0;
        map_build_complete(&mut packet);
        assert_eq!(&packet.data()[..packet.pos], &[6]);

        packet.pos = 0;
        if_button(&mut packet, 2458);
        assert_eq!(&packet.data()[..packet.pos], &[79, 0x09, 0x9a]);

        assert_eq!(ClientProt377::NO_TIMEOUT.length, 0);
        assert_eq!(ClientProt377::MAP_BUILD_COMPLETE.length, 0);
        assert_eq!(ClientProt377::IF_BUTTON.length, 2);
    }

    #[test]
    fn first_location_action_matches_java_literal() {
        let mut packet = Packet::alloc_outbound(1);
        oploc1_377(&mut packet, 3098, 3107, 3014);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[181, 0x0c, 0x9a, 0x23, 0x0c, 0xc6, 0x0b]
        );
    }
    #[test]
    fn use_held_on_held_matches_java_377_literal() {
        let mut packet = Packet::alloc_outbound(1);
        opheldu_377(
            &mut packet,
            OpHeldU377 {
                target_item_id: 0x1234,
                selected_slot: 0x2345,
                item_id: 0x3456,
                selected_interface: 0x4567,
                target_slot: 0x5678,
                target_interface: 0x6789,
            },
        );

        assert_eq!(
            &packet.data()[..packet.pos],
            &[1, 0x12, 0x34, 0x45, 0x23, 0x56, 0x34, 0xe7, 0x45, 0x56, 0xf8, 0x67, 0x09]
        );
        assert_eq!(ClientProt377::OPHELDU.length, 12);
    }

    #[test]
    fn use_held_on_location_matches_java_377_literal() {
        let mut packet = Packet::alloc_outbound(1);
        oplocu_377(
            &mut packet,
            OpLocU377 {
                location: 0x1234,
                selected_interface: 0x2345,
                item_id: 0x3456,
                z: 0x4567,
                selected_slot: 0x5678,
                x: 0x6789,
            },
        );

        assert_eq!(
            &packet.data()[..packet.pos],
            &[152, 0x34, 0x12, 0x45, 0x23, 0x56, 0x34, 0x67, 0x45, 0x56, 0x78, 0x09, 0x67]
        );
        assert_eq!(ClientProt377::OPLOCU.length, 12);
    }

    #[test]
    fn tutorial_interaction_writers_match_java_377_literal_bytes() {
        let mut packet = Packet::alloc_outbound(1);

        oploc2_377(&mut packet, 0x2345, 0x3456, 0x1234);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[241, 0x12, 0x34, 0x23, 0x45, 0x34, 0xd6]
        );
        assert_eq!(ClientProt377::OPLOC2.length, 6);

        packet.pos = 0;
        opnpc2_377(&mut packet, 0x1234);
        assert_eq!(&packet.data()[..packet.pos], &[67, 0x12, 0xb4]);
        assert_eq!(ClientProt377::OPNPC2.length, 2);

        packet.pos = 0;
        opheld2_377(&mut packet, 0x1234, 0x2345, 0x3456);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[24, 0x56, 0x34, 0x34, 0x12, 0x23, 0xc5]
        );
        assert_eq!(ClientProt377::OPHELD2.length, 6);

        packet.pos = 0;
        inv_button1_377(&mut packet, 0x1234, 0x2345, 0x3456);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[3, 0x12, 0xb4, 0x34, 0x56, 0x23, 0x45]
        );
        assert_eq!(ClientProt377::INV_BUTTON1.length, 6);

        packet.pos = 0;
        opnpct_377(&mut packet, 0x3456, 0x1234);
        assert_eq!(&packet.data()[..packet.pos], &[104, 0x34, 0xd6, 0x34, 0x12]);
        assert_eq!(ClientProt377::OPNPCT.length, 4);

        packet.pos = 0;
        if_button(&mut packet, 0x3456);
        assert_eq!(&packet.data()[..packet.pos], &[79, 0x34, 0x56]);
        assert_eq!(ClientProt377::IF_BUTTON.length, 2);

        packet.pos = 0;
        close_modal_377(&mut packet);
        assert_eq!(&packet.data()[..packet.pos], &[110]);
        assert_eq!(ClientProt377::CLOSE_MODAL.length, 0);
    }

    #[test]
    fn missing_menu_packet_writers_match_java_literal_bytes() {
        // The transformed words and opcodes below are literal Java 377
        // layouts, independently anchored by each writer's source reference.
        let mut packet = Packet::alloc_outbound(1);

        opobj1_377(&mut packet, 0x1234, 0x2345, 0x3456);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[77, 0x23, 0xc5, 0x34, 0x56, 0xb4, 0x12]
        );

        packet.pos = 0;
        opobj4_377(&mut packet, 0x1234, 0x2345, 0x3456);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[54, 0x12, 0xb4, 0x56, 0x34, 0x23, 0x45]
        );

        packet.pos = 0;
        opobj5_377(&mut packet, 0x1234, 0x2345, 0x3456);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[230, 0x34, 0x12, 0x23, 0xc5, 0x34, 0x56]
        );

        packet.pos = 0;
        opobjt_377(&mut packet, 0x1234, 0x2345, 0x3456, 0x4567);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[83, 0x34, 0x12, 0x34, 0x56, 0x67, 0x45, 0xc5, 0x23]
        );

        packet.pos = 0;
        opobju_377(
            &mut packet,
            OpObjU377 {
                object_id: 0x1234,
                x: 0x2345,
                z: 0x3456,
                selected_object: 0x5678,
                selected_slot: 0x6789,
                selected_component: 0x789a,
            },
        );
        assert_eq!(
            &packet.data()[..packet.pos],
            &[211, 0x09, 0x67, 0x56, 0xf8, 0xd6, 0x34, 0xc5, 0x23, 0x9a, 0x78, 0x34, 0x12]
        );

        packet.pos = 0;
        opnpc4_377(&mut packet, 0x1234);
        assert_eq!(&packet.data()[..packet.pos], &[42, 0x34, 0x12]);

        packet.pos = 0;
        opnpc5_377(&mut packet, 0x1234);
        assert_eq!(&packet.data()[..packet.pos], &[8, 0x34, 0x12]);

        packet.pos = 0;
        opnpcu_377(&mut packet, 0x1234, 0x5678, 0x6789, 0x789a);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[57, 0x12, 0x34, 0x78, 0x56, 0x1a, 0x78, 0x67, 0x89]
        );

        packet.pos = 0;
        oploc3_377(&mut packet, 0x2345, 0x3456, 0x1234);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[50, 0x34, 0xd6, 0x34, 0x12, 0xc5, 0x23]
        );

        packet.pos = 0;
        oploc4_377(&mut packet, 0x2345, 0x3456, 0x1234);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[136, 0x23, 0x45, 0x56, 0x34, 0x12, 0x34]
        );

        packet.pos = 0;
        oploc5_377(&mut packet, 0x2345, 0x3456, 0x1234);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[55, 0x34, 0x12, 0x56, 0x34, 0x23, 0x45]
        );

        packet.pos = 0;
        oploct_377(&mut packet, 0x2345, 0x3456, 0x1234, 0x4567);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[210, 0x45, 0x67, 0x34, 0x12, 0x23, 0xc5, 0x56, 0x34]
        );

        packet.pos = 0;
        opplayer1_377(&mut packet, 0x1234);
        assert_eq!(&packet.data()[..packet.pos], &[245, 0xb4, 0x12]);

        packet.pos = 0;
        opplayer2_377(&mut packet, 0x1234);
        assert_eq!(&packet.data()[..packet.pos], &[233, 0x12, 0xb4]);

        packet.pos = 0;
        opplayer3_377(&mut packet, 0x1234);
        assert_eq!(&packet.data()[..packet.pos], &[194, 0x34, 0x12]);

        packet.pos = 0;
        opplayer4_377(&mut packet, 0x1234);
        assert_eq!(&packet.data()[..packet.pos], &[116, 0x34, 0x12]);

        packet.pos = 0;
        opplayer5_377(&mut packet, 0x1234);
        assert_eq!(&packet.data()[..packet.pos], &[45, 0x12, 0xb4]);

        packet.pos = 0;
        opplayert_377(&mut packet, 0x1234, 0x4567);
        assert_eq!(&packet.data()[..packet.pos], &[31, 0x12, 0x34, 0x67, 0x45]);

        packet.pos = 0;
        opplayeru_377(&mut packet, 0x1234, 0x5678, 0x6789, 0x789a);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[143, 0x78, 0x56, 0x09, 0x67, 0x78, 0x9a, 0x12, 0xb4]
        );

        packet.pos = 0;
        opheld3_377(&mut packet, 0x1234, 0x2345, 0x3456);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[161, 0xc5, 0x23, 0xb4, 0x12, 0x56, 0x34]
        );

        packet.pos = 0;
        opheldt_377(&mut packet, 0x1234, 0x2345, 0x3456, 0x4567);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[36, 0x45, 0x67, 0x34, 0xd6, 0x23, 0xc5, 0x12, 0xb4]
        );

        packet.pos = 0;
        inv_button3_377(&mut packet, 0x1234, 0x2345, 0x3456);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[91, 0x34, 0x12, 0xc5, 0x23, 0x34, 0x56]
        );

        packet.pos = 0;
        inv_button5_377(&mut packet, 0x1234, 0x2345, 0x3456);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[158, 0xc5, 0x23, 0xb4, 0x12, 0x56, 0x34]
        );

        packet.pos = 0;
        inv_buttond_377(&mut packet, 0x2345, 0x1234, 0x3456, 7);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[123, 0xd6, 0x34, 0x87, 0x23, 0xc5, 0x34, 0x12]
        );
    }

    #[test]
    fn do_action_new_object_packets_route_to_377() {
        for (action, expected_packet) in [
            (
                MiniMenuAction::OP_OBJ1,
                &[77, 0, 0x85, 0, 5, 0xb4, 0x12][..],
            ),
            (MiniMenuAction::OP_OBJ4, &[54, 0x12, 0xb4, 5, 0, 0, 5][..]),
            (
                MiniMenuAction::OP_OBJ5,
                &[230, 0x34, 0x12, 0, 0x85, 0, 5][..],
            ),
            (
                MiniMenuAction::TGT_OBJ,
                &[83, 0x34, 0x12, 0, 5, 0x67, 0x45, 0x85, 0][..],
            ),
            (
                MiniMenuAction::USEHELD_ONOBJ,
                &[
                    211, 0x09, 0x67, 0x56, 0xf8, 0x85, 0, 0x85, 0, 0x9a, 0x78, 0x34, 0x12,
                ][..],
            ),
        ] {
            let client = do_377_action(action, 0x1234, 5, 5, |client| {
                client.local_player = Some(ClientPlayer::at(5, 5));
                client.target_com_id = 0x4567;
                client.obj_com_id = 0x5678;
                client.obj_selected_slot = 0x6789;
                client.obj_selected_com_id = 0x789a;
            });
            assert_377_route(&client, expected_packet);
        }
    }

    #[test]
    fn do_action_new_npc_packets_route_to_377() {
        for (action, expected_packet) in [
            (MiniMenuAction::OP_NPC4, &[42, 42, 0][..]),
            (MiniMenuAction::OP_NPC5, &[8, 42, 0][..]),
            (
                MiniMenuAction::USEHELD_ONNPC,
                &[57, 0, 42, 0x78, 0x56, 0x1a, 0x78, 0x67, 0x89][..],
            ),
        ] {
            let client = do_377_action(action, 42, 0, 0, |client| {
                client.local_player = Some(ClientPlayer::at(5, 5));
                client.npc[42] = Some(Box::new(ClientNpc::at(5, 5)));
                client.obj_com_id = 0x5678;
                client.obj_selected_slot = 0x6789;
                client.obj_selected_com_id = 0x789a;
            });
            assert_377_route(&client, expected_packet);
        }

        let client = do_377_action(MiniMenuAction::TGT_NPC, 42, 0, 0, |client| {
            client.local_player = Some(ClientPlayer::at(5, 5));
            client.npc[42] = Some(Box::new(ClientNpc::at(5, 5)));
            client.target_com_id = 0x3456;
        });
        assert_377_route(&client, &[104, 0x34, 0xd6, 42, 0]);
    }

    #[test]
    fn do_action_new_location_packets_route_to_377_and_keep_target_gate() {
        let typecode = 0x1234 << 14;
        for (action, expected_packet) in [
            (
                MiniMenuAction::OP_LOC3,
                &[50, 0, 0x85, 0x34, 0x12, 0x85, 0][..],
            ),
            (MiniMenuAction::OP_LOC4, &[136, 0, 5, 5, 0, 0x12, 0x34][..]),
            (MiniMenuAction::OP_LOC5, &[55, 0x34, 0x12, 5, 0, 0, 5][..]),
            (
                MiniMenuAction::TGT_LOC,
                &[210, 0x45, 0x67, 0x34, 0x12, 0, 0x85, 5, 0][..],
            ),
        ] {
            let client = do_377_action(action, typecode, 5, 5, |client| {
                client.local_player = Some(ClientPlayer::at(5, 5));
                install_ground_decor(client, 0x1234, 5, 5);
                client.target_com_id = 0x4567;
            });
            assert_377_route(&client, expected_packet);
        }

        let held_on_loc = do_377_action(MiniMenuAction::USEHELD_ONLOC, typecode, 5, 5, |client| {
            client.local_player = Some(ClientPlayer::at(5, 5));
            install_ground_decor(client, 0x1234, 5, 5);
            client.obj_selected_com_id = 0x789a;
            client.obj_com_id = 0x5678;
            client.obj_selected_slot = 0x6789;
        });
        assert_377_route(
            &held_on_loc,
            &[
                152, 0x34, 0x12, 0x9a, 0x78, 0x78, 0x56, 5, 0, 0x67, 0x89, 0x85, 0,
            ],
        );

        let mut rejected = client_with_revision(ClientRevision::R377);
        set_menu_action(&mut rejected, MiniMenuAction::TGT_LOC, typecode, 5, 5);
        rejected.target_com_id = 0x4567;
        rejected.doAction(0);
        assert_eq!(
            rejected.out.pos, 0,
            "OPLOCT needs a successful loc interaction"
        );
        assert_377_route(&rejected, &[]);
    }

    #[test]
    fn do_action_new_player_packets_and_trade_duel_aliases_route_to_377() {
        for (action, expected_packet) in [
            (MiniMenuAction::OP_PLAYER1, &[245, 0xaa, 0][..]),
            (MiniMenuAction::OP_PLAYER2, &[233, 0, 0xaa][..]),
            (MiniMenuAction::OP_PLAYER3, &[194, 42, 0][..]),
            (MiniMenuAction::OP_PLAYER4, &[116, 42, 0][..]),
            (MiniMenuAction::OP_PLAYER5, &[45, 0, 0xaa][..]),
            (MiniMenuAction::TGT_PLAYER, &[31, 0, 42, 0x67, 0x45][..]),
            (
                MiniMenuAction::USEHELD_ONPLAYER,
                &[143, 0x78, 0x56, 0x09, 0x67, 0x78, 0x9a, 0, 0xaa][..],
            ),
        ] {
            let client = do_377_action(action, 42, 0, 0, |client| {
                client.local_player = Some(ClientPlayer::at(5, 5));
                client.players[42] = Some(Box::new(ClientPlayer::at(5, 5)));
                client.target_com_id = 0x4567;
                client.obj_com_id = 0x5678;
                client.obj_selected_slot = 0x6789;
                client.obj_selected_com_id = 0x789a;
            });
            assert_377_route(&client, expected_packet);
        }

        for (action, option, expected_packet) in [
            (
                MiniMenuAction::ACCEPT_TRADEREQ,
                "Accept trade @whi@Alice",
                &[116, 42, 0][..],
            ),
            (
                MiniMenuAction::ACCEPT_DUELREQ,
                "Accept duel @whi@Alice",
                &[245, 0xaa, 0][..],
            ),
        ] {
            let client = do_377_action(action, 42, 0, 0, |client| {
                client.local_player = Some(ClientPlayer::at(5, 5));
                let mut player = ClientPlayer::at(5, 5);
                player.name = Some("Alice".into());
                client.players[42] = Some(Box::new(player));
                client.player_count = 1;
                client.player_ids[0] = 42;
                client.menu_option[0] = option.into();
            });
            assert_377_route(&client, expected_packet);
        }
    }

    #[test]
    fn do_action_new_held_inventory_and_drag_packets_route_to_377() {
        for (action, expected_packet) in [
            (
                MiniMenuAction::OP_HELD3,
                &[161, 0xc5, 0x23, 0xb4, 0x12, 0x56, 0x34][..],
            ),
            (
                MiniMenuAction::TGT_HELD,
                &[36, 0x45, 0x67, 0x34, 0xd6, 0x23, 0xc5, 0x12, 0xb4][..],
            ),
            (
                MiniMenuAction::INV_BUTTON3,
                &[91, 0x34, 0x12, 0xc5, 0x23, 0x34, 0x56][..],
            ),
            (
                MiniMenuAction::INV_BUTTON5,
                &[158, 0xc5, 0x23, 0xb4, 0x12, 0x56, 0x34][..],
            ),
        ] {
            let client = do_377_action(action, 0x1234, 0x2345, 0x3456, |client| {
                client.target_com_id = 0x4567;
            });
            assert_377_route(&client, expected_packet);
        }

        let mut client = client_with_revision(ClientRevision::R377);
        client.side_modal_id = 1;
        client.bank_arrange_mode = 1;
        client.set_iface(
            1,
            IfType {
                id: 1,
                r#type: ComponentType::TYPE_LAYER,
                width: 190,
                height: 261,
                children: Some(vec![2]),
                child_x: Some(vec![0]),
                child_y: Some(vec![0]),
                ..IfType::default()
            },
        );
        client.set_iface(
            2,
            IfType {
                id: 2,
                layer_id: 1,
                r#type: ComponentType::TYPE_INV,
                client_code: 206,
                width: 2,
                height: 1,
                margin_x: 0,
                margin_y: 0,
                ..IfType::default()
            },
        );
        client.set_iface_mut(
            2,
            IfTypeMut {
                link_obj_type: Some(vec![5, 6]),
                link_obj_number: Some(vec![1, 2]),
                ..IfTypeMut::default()
            },
        );
        client.obj_drag_area = 2;
        client.obj_drag_com_id = 2;
        client.obj_drag_slot = 0;
        client.obj_grab_threshold = true;
        client.obj_drag_cycles = 5;
        client.shell.mouse_x = 553 + 32 + 16;
        client.shell.mouse_y = 205 + 16;
        client.shell.mouse_button = 0;
        client.handle_obj_drag();
        // INV_BUTTOND carries destination slot 1 and arrange mode 1.
        assert_377_route(&client, &[123, 0x81, 0, 0x81, 0, 0x82, 0, 0]);
        assert_eq!(
            client.if_(2).unwrap().link_obj_type.as_ref().unwrap(),
            &vec![6, 5]
        );
        assert_eq!(
            client.if_(2).unwrap().link_obj_number.as_ref().unwrap(),
            &vec![2, 1]
        );
    }

    #[test]
    fn new_inventory_buttons_preserve_274_and_289_legacy_layouts() {
        for (revision, button3, button5) in [
            (ClientRevision::R274, 239, 46),
            (ClientRevision::R289, 124, 227),
        ] {
            for (action, opcode) in [
                (MiniMenuAction::INV_BUTTON3, button3),
                (MiniMenuAction::INV_BUTTON5, button5),
            ] {
                let mut client = client_with_revision(revision);
                set_menu_action(&mut client, action, 0x1234, 0x2345, 0x3456);
                client.doAction(0);
                assert_eq!(
                    &client.out.data()[..client.out.pos],
                    &[opcode, 0x12, 0x34, 0x23, 0x45, 0x34, 0x56]
                );
            }
        }
    }

    #[test]
    fn do_action_oploc2_uses_377_layout_without_274_anticheat() {
        let mut client = client_with_revision(ClientRevision::R377);
        let typecode = install_ground_decor(&mut client, 0x1234, 5, 5);
        client.local_player = Some(ClientPlayer::at(5, 5));
        client.oplogic1 = 138;
        set_menu_action(&mut client, MiniMenuAction::OP_LOC2, typecode, 5, 5);

        client.doAction(0);

        let bytes = &client.out.data()[..client.out.pos];
        assert_eq!(
            &bytes[client.out.pos - 7..client.out.pos],
            &[241, 0x12, 0x34, 0, 5, 0, 0x85]
        );
        assert_eq!(client.oplogic1, 138);
        let legacy_anticheat = [ClientProt::ANTICHEAT_OPLOGIC1.id as u8, 0, 0, 0, 0];
        assert!(!bytes
            .windows(legacy_anticheat.len())
            .any(|w| w == legacy_anticheat));

        let mut legacy = client_with_revision(ClientRevision::R274);
        let typecode = install_ground_decor(&mut legacy, 0x1234, 5, 5);
        legacy.local_player = Some(ClientPlayer::at(5, 5));
        legacy.oplogic1 = 138;
        set_menu_action(&mut legacy, MiniMenuAction::OP_LOC2, typecode, 5, 5);

        legacy.doAction(0);

        let legacy_bytes = &legacy.out.data()[..legacy.out.pos];
        assert!(legacy_bytes
            .windows(5)
            .any(|w| w == [ClientProt::ANTICHEAT_OPLOGIC1.id as u8, 0, 0, 0, 0]));
        assert_eq!(
            &legacy_bytes[legacy.out.pos - 7..legacy.out.pos],
            &[ClientProt::OPLOC2.id as u8, 0, 5, 0, 5, 0x12, 0x34]
        );
    }

    #[test]
    fn do_action_npc2_and_spell_on_npc_keep_revision_specific_layouts() {
        for (revision, opcode, transformed_index) in [
            (ClientRevision::R377, 67, [0, 0xaa]),
            (ClientRevision::R274, ClientProt::OPNPC2.id as u8, [0, 42]),
        ] {
            let mut client = client_with_revision(revision);
            client.local_player = Some(ClientPlayer::at(5, 5));
            client.npc[42] = Some(Box::new(ClientNpc::at(5, 5)));
            set_menu_action(&mut client, MiniMenuAction::OP_NPC2, 42, 0, 0);

            client.doAction(0);

            assert_eq!(
                &client.out.data()[client.out.pos - 3..client.out.pos],
                &[opcode, transformed_index[0], transformed_index[1]]
            );
        }

        for (revision, expected) in [
            (ClientRevision::R377, [104, 0x34, 0xd6, 42, 0]),
            (
                ClientRevision::R274,
                [ClientProt::OPNPCT.id as u8, 0, 42, 0x34, 0x56],
            ),
        ] {
            let mut client = client_with_revision(revision);
            client.local_player = Some(ClientPlayer::at(5, 5));
            client.npc[42] = Some(Box::new(ClientNpc::at(5, 5)));
            client.target_com_id = 0x3456;
            set_menu_action(&mut client, MiniMenuAction::TGT_NPC, 42, 0, 0);

            client.doAction(0);

            assert_eq!(
                &client.out.data()[client.out.pos - expected.len()..client.out.pos],
                &expected
            );
        }
    }

    #[test]
    fn do_action_held2_and_inventory_button1_keep_274_isolation() {
        let mut client = client_with_revision(ClientRevision::R377);
        set_menu_action(
            &mut client,
            MiniMenuAction::OP_HELD2,
            0x1234,
            0x2345,
            0x3456,
        );
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[24, 0x56, 0x34, 0x34, 0x12, 0x23, 0xc5]
        );

        let mut legacy = client_with_revision(ClientRevision::R274);
        set_menu_action(
            &mut legacy,
            MiniMenuAction::OP_HELD2,
            0x1234,
            0x2345,
            0x3456,
        );
        legacy.doAction(0);
        assert_eq!(
            &legacy.out.data()[..legacy.out.pos],
            &[
                ClientProt::OPHELD2.id as u8,
                0x12,
                0x34,
                0x23,
                0x45,
                0x34,
                0x56
            ]
        );

        let mut client = client_with_revision(ClientRevision::R377);
        client.oplogic6 = 132;
        set_menu_action(
            &mut client,
            MiniMenuAction::INV_BUTTON1,
            0x1234,
            0x2345,
            0x3456,
        );
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[3, 0x12, 0xb4, 0x34, 0x56, 0x23, 0x45]
        );
        assert_eq!(client.oplogic6, 132);

        let mut legacy = client_with_revision(ClientRevision::R274);
        legacy.oplogic6 = 132;
        set_menu_action(
            &mut legacy,
            MiniMenuAction::INV_BUTTON1,
            0x1234,
            0x2345,
            0x3456,
        );
        legacy.doAction(0);
        assert_eq!(
            &legacy.out.data()[..legacy.out.pos],
            &[
                ClientProt::ANTICHEAT_OPLOGIC6.id as u8,
                0x17,
                0xe6,
                ClientProt::INV_BUTTON1.id as u8,
                0x12,
                0x34,
                0x23,
                0x45,
                0x34,
                0x56
            ]
        );
    }

    #[test]
    fn menu_anticheat_npc3_matches_java_threshold_and_resets() {
        let mut client = client_with_revision(ClientRevision::R377);
        client.local_player = Some(ClientPlayer::at(5, 5));
        client.npc[42] = Some(Box::new(ClientNpc::at(5, 5)));
        client.oplogic3 = 100;
        set_menu_action(&mut client, MiniMenuAction::OP_NPC3, 42, 0, 0);
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[247, 5, 0x85, 0, 0, 0x85, 0, 13, 0xaa, 0]
        );
        assert_eq!(client.oplogic3, 142);

        client.out.pos = 0;
        client.npc[1] = Some(Box::new(ClientNpc::at(5, 5)));
        set_menu_action(&mut client, MiniMenuAction::OP_NPC3, 1, 0, 0);
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[247, 5, 0x85, 0, 0, 0x85, 0, 157, 0, 0, 0, 0, 13, 0x81, 0]
        );
        assert_eq!(client.oplogic3, 0);
        assert_eq!(ClientProt377::ANTICHEAT_OPLOGIC3.length, 4);

        client.out.pos = 0;
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[247, 5, 0x85, 0, 0, 0x85, 0, 13, 0x81, 0]
        );
        assert_eq!(client.oplogic3, 1);

        client.out.pos = 0;
        client.npc[3263] = Some(Box::new(ClientNpc::at(5, 5)));
        set_menu_action(&mut client, MiniMenuAction::OP_NPC3, 3263, 0, 0);
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[247, 5, 0x85, 0, 0, 0x85, 0, 157, 0, 0, 0, 0, 13, 0x3f, 0x0c]
        );
        assert_eq!(client.oplogic3, 0);

        client.out.pos = 0;
        client.oplogic3 = 142;
        client.npc[3263] = None;
        client.doAction(0);
        assert_eq!(client.out.pos, 0);
        assert_eq!(client.oplogic3, 142);
        assert!(client
            .revision_state
            .r377_outbound()
            .unwrap()
            .unmapped
            .get()
            .is_none());
    }

    #[test]
    fn menu_anticheat_obj2_matches_java_threshold_and_resets() {
        let mut client = client_with_revision(ClientRevision::R377);
        client.local_player = Some(ClientPlayer::at(5, 5));
        client.oplogic1 = 118;
        set_menu_action(&mut client, MiniMenuAction::OP_OBJ2, 0x1234, 5, 5);
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[247, 5, 0x85, 0, 0, 0x85, 0, 100, 0, 5, 0, 0x85, 0xb4, 0x12]
        );
        assert_eq!(client.oplogic1, 119);

        client.out.pos = 0;
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[247, 5, 0x85, 0, 0, 0x85, 0, 95, 0, 0, 0, 0, 100, 0, 5, 0, 0x85, 0xb4, 0x12]
        );
        assert_eq!(client.oplogic1, 0);
        assert_eq!(ClientProt377::ANTICHEAT_OPLOGIC1.length, 4);
        assert_eq!(ClientProt377::OPOBJ2.length, 6);

        client.out.pos = 0;
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[247, 5, 0x85, 0, 0, 0x85, 0, 100, 0, 5, 0, 0x85, 0xb4, 0x12]
        );
        assert_eq!(client.oplogic1, 1);
        assert!(client
            .revision_state
            .r377_outbound()
            .unwrap()
            .unmapped
            .get()
            .is_none());
    }

    #[test]
    fn menu_anticheat_held4_matches_java_threshold_and_resets() {
        let mut client = client_with_revision(ClientRevision::R377);
        client.oplogic2 = 60;
        client.oplogic9 = 115;
        set_menu_action(
            &mut client,
            MiniMenuAction::OP_HELD4,
            0x1234,
            0x2345,
            0x3456,
        );
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[228, 0x45, 0x23, 0x12, 0xb4, 0x34, 0x56]
        );
        assert_eq!(client.oplogic2, 61);
        assert_eq!(client.oplogic9, 115);

        client.out.pos = 0;
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[165, 206, 228, 0x45, 0x23, 0x12, 0xb4, 0x34, 0x56]
        );
        assert_eq!(client.oplogic2, 0);
        assert_eq!(ClientProt377::ANTICHEAT_OPLOGIC2.length, 1);
        assert_eq!(ClientProt377::OPHELD4.length, 6);
        assert_eq!(
            (
                client.selected_item,
                client.selected_com_id,
                client.selected_area
            ),
            (0x2345, 0x3456, 2)
        );

        client.out.pos = 0;
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[228, 0x45, 0x23, 0x12, 0xb4, 0x34, 0x56]
        );
        assert_eq!(client.oplogic2, 1);
        assert!(client
            .revision_state
            .r377_outbound()
            .unwrap()
            .unmapped
            .get()
            .is_none());
    }

    #[test]
    fn menu_anticheat_held1_matches_java_object_sum_and_resets() {
        let mut client = client_with_revision(ClientRevision::R377);
        set_menu_action(&mut client, MiniMenuAction::OP_HELD1, 57, 0x2345, 0x3456);
        for sum in [57, 114] {
            client.out.pos = 0;
            client.doAction(0);
            assert_eq!(
                &client.out.data()[..client.out.pos],
                &[203, 0x34, 0xd6, 0x45, 0x23, 57, 0]
            );
            assert_eq!(client.oplogic5, sum);
        }

        client.out.pos = 0;
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[126, 125, 203, 0x34, 0xd6, 0x45, 0x23, 57, 0]
        );
        assert_eq!(client.oplogic5, 0);
        assert_eq!(ClientProt377::ANTICHEAT_OPLOGIC5.length, 1);
        assert_eq!(ClientProt377::OPHELD1.length, 6);

        client.out.pos = 0;
        client.oplogic5 = 114;
        set_menu_action(&mut client, MiniMenuAction::OP_HELD1, 1, 0x2345, 0x3456);
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[126, 125, 203, 0x34, 0xd6, 0x45, 0x23, 1, 0]
        );
        assert_eq!(client.oplogic5, 0);

        client.out.pos = 0;
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[203, 0x34, 0xd6, 0x45, 0x23, 1, 0]
        );
        assert_eq!(client.oplogic5, 1);
        assert!(client
            .revision_state
            .r377_outbound()
            .unwrap()
            .unmapped
            .get()
            .is_none());
    }

    #[test]
    fn menu_anticheat_obj3_counts_only_divisible_object_ids() {
        let mut client = client_with_revision(ClientRevision::R377);
        client.local_player = Some(ClientPlayer::at(5, 5));
        client.oplogic4 = 83;
        set_menu_action(&mut client, MiniMenuAction::OP_OBJ3, 0x1235, 5, 5);
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[247, 5, 0x85, 0, 0, 0x85, 0, 71, 0xb5, 0x12, 0x85, 0, 0, 0x85]
        );
        assert_eq!(client.oplogic4, 83);

        client.out.pos = 0;
        set_menu_action(&mut client, MiniMenuAction::OP_OBJ3, 0x1234, 5, 5);
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[
                247, 5, 0x85, 0, 0, 0x85, 0, 222, 0xab, 0xc8, 0x42, 71, 0xb4, 0x12, 0x85, 0, 0,
                0x85
            ]
        );
        assert_eq!(client.oplogic4, 0);
    }

    #[test]
    fn input_reset_leaves_shared_cold_login_counters_to_acceptance() {
        let mut client = client_with_revision(ClientRevision::R377);
        client.oplogic1 = 119;
        client.oplogic2 = 61;
        client.oplogic3 = 142;
        client.oplogic4 = 83;
        client.oplogic5 = 114;
        client.oplogic6 = 6;
        client.oplogic7 = 7;
        client.oplogic8 = 8;
        client.oplogic9 = 9;
        client.in_multizone = 1;
        client.shell.focused = false;
        client.shell.idle_cycles = 7;
        client.cold_login_input_377();
        assert_eq!(
            [
                client.oplogic1,
                client.oplogic2,
                client.oplogic3,
                client.oplogic4,
                client.oplogic5,
                client.oplogic6,
                client.oplogic7,
                client.oplogic8,
                client.oplogic9,
            ],
            [119, 61, 142, 83, 114, 6, 7, 8, 9]
        );
        assert_eq!(client.in_multizone, 1);
        assert!(client.shell.focused);
        assert_eq!(client.shell.idle_cycles, 0);
        // The actual response-2 reset is shared by all revisions and covered
        // by the real relog handshakes in tests/fidelity_b7.rs.
    }

    #[test]
    fn new_menu_actions_route_to_377_and_preserve_legacy_layouts() {
        let mut client = client_with_revision(ClientRevision::R377);
        client.local_player = Some(ClientPlayer::at(5, 5));
        client.npc[42] = Some(Box::new(ClientNpc::at(5, 5)));
        set_menu_action(&mut client, MiniMenuAction::OP_NPC3, 42, 0, 0);
        client.doAction(0);
        assert_eq!(
            &client.out.data()[client.out.pos - 3..client.out.pos],
            &[13, 0xaa, 0]
        );

        let mut client = client_with_revision(ClientRevision::R377);
        client.local_player = Some(ClientPlayer::at(5, 5));
        set_menu_action(&mut client, MiniMenuAction::OP_OBJ3, 0x1234, 5, 5);
        client.doAction(0);
        assert_eq!(
            &client.out.data()[client.out.pos - 7..client.out.pos],
            &[71, 0xb4, 0x12, 0x85, 0, 0, 0x85]
        );
        assert_eq!(client.oplogic4, 1);

        let mut threshold = client_with_revision(ClientRevision::R377);
        threshold.local_player = Some(ClientPlayer::at(5, 5));
        threshold.oplogic4 = 83;
        set_menu_action(&mut threshold, MiniMenuAction::OP_OBJ3, 0x1234, 5, 5);
        threshold.doAction(0);
        assert_eq!(
            &threshold.out.data()[threshold.out.pos - 11..threshold.out.pos],
            &[222, 0xab, 0xc8, 0x42, 71, 0xb4, 0x12, 0x85, 0, 0, 0x85]
        );
        assert_eq!(threshold.oplogic4, 0);

        let mut client = client_with_revision(ClientRevision::R377);
        set_menu_action(
            &mut client,
            MiniMenuAction::OP_HELD5,
            0x1234,
            0x2345,
            0x3456,
        );
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[4, 0x45, 0x23, 0xb4, 0x12, 0xd6, 0x34]
        );
        assert_eq!(
            (
                client.selected_item,
                client.selected_com_id,
                client.selected_area
            ),
            (0x2345, 0x3456, 2)
        );

        let mut client = client_with_revision(ClientRevision::R377);
        client.oplogic6 = 132;
        set_menu_action(
            &mut client,
            MiniMenuAction::INV_BUTTON2,
            0x1234,
            0x2345,
            0x3456,
        );
        client.doAction(0);
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[177, 0x23, 0xc5, 0x34, 0x12, 0x56, 0x34]
        );
        assert_eq!(client.oplogic6, 132);
        assert_eq!(
            (
                client.selected_item,
                client.selected_com_id,
                client.selected_area
            ),
            (0x2345, 0x3456, 2)
        );

        for (revision, npc3, obj3, held5, inv2) in [
            (ClientRevision::R274, 223, 108, 42, 82),
            (ClientRevision::R289, 178, 110, 79, 111),
        ] {
            let mut client = client_with_revision(revision);
            client.local_player = Some(ClientPlayer::at(5, 5));
            client.npc[42] = Some(Box::new(ClientNpc::at(5, 5)));
            set_menu_action(&mut client, MiniMenuAction::OP_NPC3, 42, 0, 0);
            client.doAction(0);
            assert_eq!(
                &client.out.data()[client.out.pos - 3..client.out.pos],
                &[npc3, 0, 42]
            );

            let mut client = client_with_revision(revision);
            client.local_player = Some(ClientPlayer::at(5, 5));
            set_menu_action(&mut client, MiniMenuAction::OP_OBJ3, 0x1234, 5, 5);
            client.doAction(0);
            assert_eq!(
                &client.out.data()[client.out.pos - 7..client.out.pos],
                &[obj3, 0, 5, 0, 5, 0x12, 0x34]
            );
            assert_eq!(client.oplogic4, 0);

            let mut client = client_with_revision(revision);
            set_menu_action(
                &mut client,
                MiniMenuAction::OP_HELD5,
                0x1234,
                0x2345,
                0x3456,
            );
            client.doAction(0);
            assert_eq!(
                &client.out.data()[..client.out.pos],
                &[held5, 0x12, 0x34, 0x23, 0x45, 0x34, 0x56]
            );

            let mut client = client_with_revision(revision);
            set_menu_action(
                &mut client,
                MiniMenuAction::INV_BUTTON2,
                0x1234,
                0x2345,
                0x3456,
            );
            client.doAction(0);
            assert_eq!(
                &client.out.data()[..client.out.pos],
                &[inv2, 0x12, 0x34, 0x23, 0x45, 0x34, 0x56]
            );
        }
    }

    #[test]
    fn do_action_run_and_combat_buttons_and_close_use_revision_packet_ids() {
        for action in [MiniMenuAction::TOGGLE_BUTTON, MiniMenuAction::SELECT_BUTTON] {
            let mut client = client_with_revision(ClientRevision::R377);
            set_menu_action(&mut client, action, 0, 0, 0x1234);
            client.doAction(0);
            assert_eq!(&client.out.data()[..client.out.pos], &[79, 0x12, 0x34]);

            let mut legacy = client_with_revision(ClientRevision::R274);
            set_menu_action(&mut legacy, action, 0, 0, 0x1234);
            legacy.doAction(0);
            assert_eq!(
                &legacy.out.data()[..legacy.out.pos],
                &[ClientProt::IF_BUTTON.id as u8, 0x12, 0x34]
            );
        }

        let mut client = client_with_revision(ClientRevision::R377);
        client.main_modal_id = 17;
        set_menu_action(&mut client, MiniMenuAction::CLOSE_BUTTON, 0, 0, 0);
        client.doAction(0);
        assert_eq!(&client.out.data()[..client.out.pos], &[110]);
        assert_eq!(client.main_modal_id, -1);

        let mut legacy = client_with_revision(ClientRevision::R274);
        legacy.main_modal_id = 17;
        set_menu_action(&mut legacy, MiniMenuAction::CLOSE_BUTTON, 0, 0, 0);
        legacy.doAction(0);
        assert_eq!(
            &legacy.out.data()[..legacy.out.pos],
            &[ClientProt::CLOSE_MODAL.id as u8]
        );
        assert_eq!(legacy.main_modal_id, -1);
    }

    #[test]
    fn use_held_on_held_do_action_routes_377_and_marks_target() {
        use super::super::{ClientConfig, MiniMenuAction};
        use crate::io::ClientRevision;

        let (mut client, _environment) = crate::client::test_support::isolated_client(
            ClientConfig {
                host: String::new(),
                port: 0,
                cache_dir: String::new(),
                members: true,
                lowmem: false,
            },
            ClientRevision::R377,
        );
        client.menu_action[0] = MiniMenuAction::USEHELD_ONHELD;
        client.menu_param_a[0] = 0x6789;
        client.menu_param_b[0] = 0x5678;
        client.menu_param_c[0] = 0x1234;
        client.obj_com_id = 0x3456;
        client.obj_selected_slot = 0x2345;
        client.obj_selected_com_id = 0x4567;
        client.use_mode = 1;
        client.target_mode = 1;

        client.doAction(0);

        assert_eq!(
            &client.out.data()[..client.out.pos],
            &[1, 0x67, 0x89, 0x45, 0x23, 0x56, 0x34, 0xe7, 0x45, 0x56, 0xf8, 0x12, 0xb4]
        );
        assert_eq!(client.selected_cycle, 0);
        assert_eq!(client.selected_com_id, 0x1234);
        assert_eq!(client.selected_item, 0x5678);
        assert_eq!(client.selected_area, 2);
        assert_eq!((client.use_mode, client.target_mode), (0, 0));
    }

    #[test]
    fn use_held_on_held_keeps_274_wire_path() {
        use super::super::{ClientConfig, MiniMenuAction};
        use crate::io::ClientRevision;

        let (mut client, _environment) = crate::client::test_support::isolated_client(
            ClientConfig {
                host: String::new(),
                port: 0,
                cache_dir: String::new(),
                members: true,
                lowmem: false,
            },
            ClientRevision::R274,
        );
        client.menu_action[0] = MiniMenuAction::USEHELD_ONHELD;
        client.menu_param_a[0] = 0x6789;
        client.menu_param_b[0] = 0x5678;
        client.menu_param_c[0] = 0x1234;
        client.obj_com_id = 0x3456;
        client.obj_selected_slot = 0x2345;
        client.obj_selected_com_id = 0x4567;

        client.doAction(0);

        assert_eq!(
            &client.out.data()[1..client.out.pos],
            &[0x67, 0x89, 0x56, 0x78, 0x12, 0x34, 0x34, 0x56, 0x23, 0x45, 0x45, 0x67]
        );
    }

    #[test]
    fn pending_door_step_377_uses_native_codec_and_refuses_without_writing() {
        let seed = [1, 2, 3, 4];
        let mut client = client_with_revision(ClientRevision::R377);
        client.out.random = Some(crate::io::Isaac::new(&seed));
        for (x, z) in [(-1, 3206), (65536, 3206), (3205, -1), (3205, 65536)] {
            assert!(!client.write_pending_door_step_377(x, z));
            assert_eq!(client.out.pos, 0);
        }
        assert!(client.write_pending_door_step_377(3205, 3206));
        let mut expected = Packet::alloc_outbound(1);
        expected.random = Some(crate::io::Isaac::new(&seed));
        assert!(movement_377(
            &mut expected,
            0,
            3205,
            3206,
            false,
            std::iter::empty(),
        ));
        assert_eq!(
            &client.out.data()[..client.out.pos],
            &expected.data()[..expected.pos],
            "the shared codec owns both bytes and cipher progression"
        );
        for revision in [ClientRevision::R274, ClientRevision::R289] {
            let mut client = client_with_revision(revision);
            assert!(!client.write_pending_door_step_377(3205, 3206));
            assert_eq!(client.out.pos, 0);
        }
    }

    #[test]
    fn movement_writers_match_377_literal_bytes_and_lengths() {
        let mut packet = Packet::alloc_outbound(1);
        assert!(movement_377(
            &mut packet,
            0,
            0x1234,
            0x5678,
            true,
            [(5, -3), (-7, 4)].into_iter(),
        ));
        assert_eq!(
            &packet.data()[..packet.pos],
            &[28, 9, 0xb4, 0x12, 1, 0xf8, 0x56, 5, 0x83, 0xf9, 0x7c]
        );

        packet.pos = 0;
        assert!(movement_377(
            &mut packet,
            1,
            0x1234,
            0x5678,
            false,
            std::iter::empty(),
        ));
        assert_eq!(
            &packet.data()[..packet.pos],
            &[213, 19, 0xb4, 0x12, 0, 0xf8, 0x56]
        );

        packet.pos = 0;
        assert!(movement_377(
            &mut packet,
            2,
            0x1234,
            0x5678,
            true,
            [(5, -3), (-7, 4)].into_iter(),
        ));
        assert_eq!(
            &packet.data()[..packet.pos],
            &[247, 9, 0xb4, 0x12, 1, 0xf8, 0x56, 5, 0x83, 0xf9, 0x7c]
        );

        packet.pos = 0;
        assert!(!movement_377(
            &mut packet,
            3,
            0,
            0,
            false,
            std::iter::empty(),
        ));
        assert_eq!(packet.pos, 0);
        assert_eq!(ClientProt377::MOVE_GAMECLICK.length, -1);
        assert_eq!(ClientProt377::MOVE_MINIMAPCLICK.length, -1);
        assert_eq!(ClientProt377::MOVE_OPCLICK.length, -1);
    }

    #[test]
    fn new_377_action_writers_match_java_packet_literals() {
        // The byte transforms are Java Packet.p2_alt1/2/3
        // (Packet.java:340-354), independently checked against each action.
        let mut packet = Packet::alloc_outbound(1);
        anticheat_oplogic4_377(&mut packet);
        assert_eq!(&packet.data()[..packet.pos], &[222, 0xab, 0xc8, 0x42]);
        assert_eq!(ClientProt377::ANTICHEAT_OPLOGIC4.length, 3);
        packet.pos = 0;

        opnpc3_377(&mut packet, 0x1234);
        assert_eq!(&packet.data()[..packet.pos], &[13, 0xb4, 0x12]);
        assert_eq!(ClientProt377::OPNPC3.length, 2);

        packet.pos = 0;
        opobj3_377(&mut packet, 0x1234, 0x2345, 0x3456);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[71, 0xb4, 0x12, 0xc5, 0x23, 0x34, 0xd6]
        );
        assert_eq!(ClientProt377::OPOBJ3.length, 6);

        packet.pos = 0;
        opheld5_377(&mut packet, 0x1234, 0x2345, 0x3456);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[4, 0x45, 0x23, 0xb4, 0x12, 0xd6, 0x34]
        );
        assert_eq!(ClientProt377::OPHELD5.length, 6);

        packet.pos = 0;
        inv_button2_377(&mut packet, 0x1234, 0x2345, 0x3456);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[177, 0x23, 0xc5, 0x34, 0x12, 0x56, 0x34]
        );
        assert_eq!(ClientProt377::INV_BUTTON2.length, 6);
    }

    #[test]
    fn bank_all_writer_matches_java_literal_bytes() {
        let mut packet = Packet::alloc_outbound(1);
        inv_button4_377(&mut packet, 0x1234, 0x2345, 0x3456);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[231, 0xd6, 0x34, 0x45, 0x23, 0x12, 0x34]
        );
        assert_eq!(ClientProt377::INV_BUTTON4.length, 6);
    }

    #[test]
    fn bank_all_action_routes_377_and_preserves_legacy_layouts() {
        for (revision, expected) in [
            (
                ClientRevision::R377,
                [231, 0xd6, 0x34, 0x45, 0x23, 0x12, 0x34],
            ),
            (
                ClientRevision::R274,
                [
                    ClientProt::INV_BUTTON4.id as u8,
                    0x12,
                    0x34,
                    0x23,
                    0x45,
                    0x34,
                    0x56,
                ],
            ),
            (
                ClientRevision::R289,
                [248, 0x12, 0x34, 0x23, 0x45, 0x34, 0x56],
            ),
        ] {
            let mut client = client_with_revision(revision);
            set_menu_action(
                &mut client,
                MiniMenuAction::INV_BUTTON4,
                0x1234,
                0x2345,
                0x3456,
            );
            client.doAction(0);
            assert_eq!(&client.out.data()[..client.out.pos], &expected);
            assert_eq!(
                (
                    client.selected_item,
                    client.selected_com_id,
                    client.selected_area
                ),
                (0x2345, 0x3456, 2)
            );
        }
    }

    #[test]
    fn interaction_writers_match_377_literal_bytes_and_lengths() {
        let mut packet = Packet::alloc_outbound(1);
        opnpc1_377(&mut packet, 0x1234);
        assert_eq!(&packet.data()[..packet.pos], &[112, 0x34, 0x12]);
        assert_eq!(ClientProt377::OPNPC1.length, 2);

        packet.pos = 0;
        resume_pausebutton_377(&mut packet, 0x1234);
        assert_eq!(&packet.data()[..packet.pos], &[226, 0x12, 0x34]);
        assert_eq!(ClientProt377::RESUME_PAUSEBUTTON.length, 2);

        packet.pos = 0;
        idk_savedesign_377(&mut packet, 1, &[1, 2, 3, 4, 5, 6, 7], &[8, 9, 10, 11, 12]);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[163, 1, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]
        );
        assert_eq!(ClientProt377::IDK_SAVEDESIGN.length, 13);
    }

    #[test]
    fn send_snapshot_377_matches_java_report_bytes() {
        let mut packet = Packet::alloc_outbound(1);
        send_snapshot_377(&mut packet, 3295, 12, true);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[184, 0, 0, 0, 0, 0, 0, 0x0c, 0xdf, 12, 1]
        );
        assert_eq!(ClientProt377::SEND_SNAPSHOT.length, 10);
    }

    #[test]
    fn session_input_writers_match_377_literal_bytes_and_lengths() {
        let mut packet = Packet::alloc_outbound(1);
        let mut state = Outbound377::default();
        let mut samples = VecDeque::new();
        samples.extend([(5, 7), (5, 7), (40, 60)]);
        mouse_move_377(&mut packet, &mut state, true, 1, Some(&mut samples));
        assert_eq!(
            &packet.data()[..packet.pos],
            &[171, 5, 0x09, 0x67, 0x88, 0xb3, 0x74]
        );
        assert!(samples.is_empty());
        assert_eq!(ClientProt377::EVENT_MOUSE_MOVE.length, -1);

        packet.pos = 0;
        mouse_click_377(&mut packet, &mut state, 2, 1, 2, 50);
        assert_eq!(&packet.data()[..packet.pos], &[19, 0, 0x18, 0x05, 0xfb]);
        assert_eq!(ClientProt377::EVENT_MOUSE_CLICK.length, 4);

        packet.pos = 0;
        camera_position_377(&mut packet, 0x1234, 0x5678);
        assert_eq!(&packet.data()[..packet.pos], &[140, 0x34, 0x12, 0x78, 0x56]);
        assert_eq!(ClientProt377::EVENT_CAMERA_POSITION.length, 4);

        packet.pos = 0;
        focus_377(&mut packet, true);
        assert_eq!(&packet.data()[..packet.pos], &[187, 1]);
        assert_eq!(ClientProt377::EVENT_APPLET_FOCUS.length, 1);

        packet.pos = 0;
        idle_timer_377(&mut packet);
        assert_eq!(&packet.data()[..packet.pos], &[202]);
        assert_eq!(ClientProt377::IDLE_TIMER.length, 0);
    }

    #[test]
    fn mouse_move_377_bounds_body_at_java_intended_threshold() {
        let mut packet = Packet::alloc_outbound(1);
        let mut state = Outbound377 {
            mouse_x: 0,
            mouse_y: 0,
            ..Outbound377::default()
        };
        let mut samples = VecDeque::new();
        for i in 0..81 {
            samples.push_back((if i % 2 == 0 { 100 } else { 0 }, 100));
        }

        mouse_move_377(&mut packet, &mut state, true, 1, Some(&mut samples));

        let mut expected = vec![171, 240];
        for _ in 0..40 {
            expected.extend_from_slice(&[0x81, 0x2b, 0x38, 0x81, 0x2a, 0xd4]);
        }
        assert_eq!(&packet.data()[..packet.pos], expected.as_slice());
        assert_eq!(samples.front(), Some(&(100, 100)));
        assert_eq!(samples.len(), 1);
        assert_eq!(ClientProt377::EVENT_MOUSE_MOVE.length, -1);
    }

    #[test]
    fn renderer_anticheat_writers_match_377_java_payloads() {
        let mut packet = Packet::alloc_outbound(1);
        anticheat_cyclelogic1_377(&mut packet, 0x1234, 0x56, true, 0x78);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[
                244, 15, 219, 0x93, 0x71, 61, 0xaa, 0xec, 0x12, 0x34, 0x56, 0xc7, 0xe3, 0x3d, 0xc0,
                97, 0x78
            ]
        );
        assert_eq!(ClientProt377::ANTICHEAT_CYCLELOGIC1.length, -1);

        packet.pos = 0;
        anticheat_cyclelogic1_377(&mut packet, 0, 0, false, 0);
        assert_eq!(
            &packet.data()[..packet.pos],
            &[244, 13, 219, 0x93, 0x71, 61, 0xaa, 0xec, 0, 0, 0, 0xc7, 0xe3, 97, 0]
        );

        packet.pos = 0;
        anticheat_cyclelogic3_377(&mut packet);
        assert_eq!(&packet.data()[..packet.pos], &[197, 0, 0, 0, 0]);
        assert_eq!(ClientProt377::ANTICHEAT_CYCLELOGIC3.length, 4);

        packet.pos = 0;
        anticheat_cyclelogic6_377(&mut packet);
        assert_eq!(&packet.data()[..packet.pos], &[22, 0x95, 0xa0]);
        assert_eq!(ClientProt377::ANTICHEAT_CYCLELOGIC6.length, 2);
        packet.pos = 0;
        anticheat_cyclelogic2_377(&mut packet);
        assert_eq!(&packet.data()[..packet.pos], &[168]);
        assert_eq!(ClientProt377::ANTICHEAT_CYCLELOGIC2.length, 0);

        packet.pos = 0;
        anticheat_cyclelogic4_377(&mut packet);
        assert_eq!(&packet.data()[..packet.pos], &[173, 0x28, 0x8b, 0x80]);
        assert_eq!(ClientProt377::ANTICHEAT_CYCLELOGIC4.length, 3);

        packet.pos = 0;
        anticheat_cyclelogic5_377(&mut packet);
        assert_eq!(&packet.data()[..packet.pos], &[248]);
        assert_eq!(ClientProt377::ANTICHEAT_CYCLELOGIC5.length, 0);
    }
    #[test]
    fn public_chat_377_matches_java_transforms_and_prefixes() {
        let (colour, effect, text) = public_chat_prefixes_377("rEd:WaVe2:Hi");
        assert_eq!((colour, effect, text), (1, 2, "Hi"));
        for (prefix, expected_effect) in [
            ("wave:", 1),
            ("wave2:", 2),
            ("shake:", 3),
            ("scroll:", 4),
            ("slide:", 5),
        ] {
            let input = format!("{prefix}Hi");
            assert_eq!(public_chat_prefixes_377(&input), (0, expected_effect, "Hi"));
        }
        for effect in 3..=5 {
            let mut packet = Packet::alloc_outbound(1);
            message_public_377(&mut packet, 1, effect, "Hi");
            assert_eq!(
                &packet.data()[..packet.pos],
                &[49, 3, 0xff, (effect + 128) as u8, 0x65]
            );
        }

        let mut packet = Packet::alloc_outbound(1);
        message_public_377(&mut packet, colour, effect, text);
        assert_eq!(&packet.data()[..packet.pos], &[49, 3, 0xff, 0x82, 0x65]);
        assert_eq!(ClientProt377::MESSAGE_PUBLIC.length, -1);
    }

    #[test]
    fn private_chat_377_matches_java_variable_frame() {
        let mut packet = Packet::alloc_outbound(1);
        message_private_377(&mut packet, 0x0102_0304_0506_0708, "Hi");
        assert_eq!(
            &packet.data()[..packet.pos],
            &[227, 9, 1, 2, 3, 4, 5, 6, 7, 8, 0x65]
        );
        assert_eq!(ClientProt377::MESSAGE_PRIVATE.length, -1);
    }
}
