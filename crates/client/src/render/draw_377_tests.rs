use std::sync::Arc;

use crate::client::client::Client;
use crate::client::config::ClientConfig;
use crate::config::if_type::{ButtonType, ComponentType, IfType, IfTypeMut};
use crate::config::{Cache, CornerHeights, LocType, NpcType};
use crate::core::build::Placement;
use crate::dash3d::{ClientNpc, ClientPlayer};
use crate::graphics::{Pix32, Pix8, PixFont, PixMap};
use crate::io::ClientRevision;
use crate::render::backend::{BackendKind, FrameOutput};
use crate::render::media::{Media, Media377};
use crate::render::Renderer;

const FULLSCREEN_ROOT: i32 = 500;

fn fullscreen_interface(client: &mut Client, root_id: i32, x: i32, y: i32, button_type: i32) {
    client.set_iface(
        root_id as usize,
        IfType {
            id: root_id,
            layer_id: root_id,
            r#type: ComponentType::TYPE_LAYER,
            width: 512,
            height: 334,
            children: Some(vec![root_id + 1]),
            child_x: Some(vec![x]),
            child_y: Some(vec![y]),
            ..IfType::default()
        },
    );
    client.set_iface_mut(root_id as usize, IfTypeMut::default());
    client.set_iface(
        (root_id + 1) as usize,
        IfType {
            id: root_id + 1,
            layer_id: root_id,
            r#type: ComponentType::TYPE_RECT,
            width: 30,
            height: 20,
            fill: true,
            button_text: "CLICK HERE TO PLAY".into(),
            ..IfType::default()
        },
    );
    client.set_iface_mut(
        (root_id + 1) as usize,
        IfTypeMut {
            button_type,
            colour: 0x123456,
            ..IfTypeMut::default()
        },
    );
}

fn solid_test_font() -> PixFont {
    PixFont {
        char_mask: vec![vec![1]; 256],
        char_mask_width: [1; 256],
        char_mask_height: [1; 256],
        char_offset_x: [0; 256],
        char_offset_y: [0; 256],
        char_advance: [2; 256],
        height: 1,
    }
}

fn chat_mode_strip(revision: ClientRevision) -> Vec<i32> {
    let mut client = client(revision, Cache::default());
    client.redraw_chat_mode = true;
    let mut renderer = Renderer::new_prefer(false, BackendKind::Cpu);
    renderer.prepare_game(&mut client);
    let mut media = Media::empty();
    media.p12 = Some(solid_test_font());
    renderer.media = Arc::new(media);
    let FrameOutput::PixMap(frame) = renderer.game_draw(&mut client) else {
        panic!("CPU renderer should return the software frame");
    };
    (453..503)
        .flat_map(|y| frame.pixels[y * 765 + 280..y * 765 + 370].iter().copied())
        .collect()
}

#[test]
fn fullscreen_377_draws_both_layers_across_the_765_by_503_frame() {
    let mut client = client(ClientRevision::R377, Cache::default());
    fullscreen_interface(
        &mut client,
        FULLSCREEN_ROOT,
        700,
        400,
        ButtonType::BUTTON_CLOSE,
    );
    fullscreen_interface(
        &mut client,
        FULLSCREEN_ROOT + 100,
        720,
        420,
        ButtonType::BUTTON_CLOSE,
    );
    client.fullscreen_interface_id_0 = FULLSCREEN_ROOT;
    client.fullscreen_interface_id_1 = FULLSCREEN_ROOT + 100;
    client.scene_state = 2;

    let mut renderer = Renderer::new_prefer(false, BackendKind::Cpu);
    renderer.media = Arc::new(Media::empty());
    renderer.draw_area.pixels.fill(0xabcdef);
    let FrameOutput::PixMap(frame) = renderer.game_draw(&mut client) else {
        panic!("CPU renderer should return the software frame");
    };

    assert_eq!(frame.width, 765);
    assert_eq!(frame.height, 503);
    assert_eq!(pixel(&frame.pixels, 765, 700, 400), 0x123456);
    assert_eq!(pixel(&frame.pixels, 765, 720, 420), 0x123456);
    assert_eq!(pixel(&frame.pixels, 765, 650, 350), 0);
    assert_eq!(client.if_(FULLSCREEN_ROOT as usize).unwrap().width, 512);
}

#[test]
fn fullscreen_377_routes_component_input_without_chat_or_world_actions() {
    let mut client = client(ClientRevision::R377, Cache::default());
    fullscreen_interface(
        &mut client,
        FULLSCREEN_ROOT,
        300,
        480,
        ButtonType::BUTTON_OK,
    );
    client.fullscreen_interface_id_0 = FULLSCREEN_ROOT;
    client.shell.mouse_x = 300;
    client.shell.mouse_y = 480;
    client.shell.mouse_click_button = 1;
    client.shell.mouse_click_x = 300;
    client.shell.mouse_click_y = 480;
    client.chat_trade_mode = 0;
    client.social_input_open = false;
    client.social_input_type = 0;
    client.shell.key_queue[0] = i32::from(b'x');
    client.shell.key_queue_write = 1;
    let mut local = ClientPlayer::default();
    local.entity.x = 25 * 128 + 64;
    local.entity.z = 25 * 128 + 64;
    local.entity.route_x[0] = 25;
    local.entity.route_z[0] = 25;
    client.local_player = Some(local);
    client.world.as_deref_mut().unwrap().ground_x = 26;
    client.world.as_deref_mut().unwrap().ground_z = 25;

    client.build_minimenu();
    assert_eq!(client.menu_num_entries, 2);
    assert_eq!(
        client.menu_action[1],
        crate::client::mini_menu_action::MiniMenuAction::IF_BUTTON
    );
    assert_eq!(client.menu_param_c[1], FULLSCREEN_ROOT + 1);
    client.game_loop();

    let packet = &client.out.data()[client.out.pos - 3..client.out.pos];
    assert_eq!(packet, &[79, 0x01, 0xf5]);
    assert_eq!(client.chat_trade_mode, 0);
    assert!(client.chat_input.is_empty());
    assert!(client.social_input.is_empty());
    assert_eq!(client.shell.key_queue_read, client.shell.key_queue_write);
    assert_eq!(client.minimap_flag_x, 0);
    assert_eq!(client.fullscreen_interface_id(), FULLSCREEN_ROOT);
}

#[test]
fn fullscreen_377_close_button_uses_close_modal_wire_action() {
    let mut client = client(ClientRevision::R377, Cache::default());
    fullscreen_interface(
        &mut client,
        FULLSCREEN_ROOT,
        700,
        400,
        ButtonType::BUTTON_CLOSE,
    );
    client.fullscreen_interface_id_0 = FULLSCREEN_ROOT;
    client.shell.mouse_x = 700;
    client.shell.mouse_y = 400;
    client.shell.mouse_click_button = 1;
    client.shell.mouse_click_x = 700;
    client.shell.mouse_click_y = 400;
    client.build_minimenu();
    assert_eq!(client.menu_num_entries, 2);
    assert_eq!(
        client.menu_action[1],
        crate::client::mini_menu_action::MiniMenuAction::CLOSE_BUTTON
    );
    client.mouse_loop();

    assert_eq!(client.out.data()[0], 110);
    assert_eq!(client.fullscreen_interface_id(), -1);
}

#[test]
fn revision_377_welcome_components_use_last_login_metadata_without_dns() {
    let mut client = client(ClientRevision::R377, Cache::default());
    assert_eq!(client.fullscreen_interface_id(), -1);
    client.set_last_login_377(Some(crate::client::packet_377::LastLogin377 {
        days_since_password_change: 0,
        field371: 0,
        unused_word: 0,
        field504: 0,
        current_day: 100,
        unread_messages: 2,
        previous_login_day: 100,
        members_days: 0,
        last_address: 0x01020304,
        recovery_change_day: 0,
        unused_byte: 0,
    }));
    for client_code in [660, 661, 662, 663, 665, 667, 668] {
        client.set_iface(
            client_code as usize,
            IfType {
                id: client_code,
                layer_id: FULLSCREEN_ROOT,
                client_code,
                r#type: ComponentType::TYPE_TEXT,
                ..IfType::default()
            },
        );
        client.set_iface_mut(client_code as usize, IfTypeMut::default());
        client.client_component(client_code);
    }

    assert_eq!(
        client.if_(660).unwrap().text,
        "You last logged in @red@earlier today@bla@ from: @red@1.2.3.4"
    );
    assert_eq!(
        client.if_(661).unwrap().text,
        r"\nYou have not yet set any recovery questions.\nIt is @lre@strongly@yel@ recommended that you do so.\n\nIf you don't you will be @lre@unable to recover your\n@lre@password@yel@ if you forget it, or it is stolen."
    );
    assert_eq!(
        client.if_(662).unwrap().text,
        r"You have @gre@2 unread messages\nin your message centre."
    );
    assert_eq!(
        client.if_(663).unwrap().text,
        r"Last password change:\n@gre@Never changed"
    );
    assert_eq!(
        client.if_(665).unwrap().text,
        r"You are not a member.\n\nChoose to subscribe and\nyou'll get loads of extra\nbenefits and features."
    );
    assert_eq!(
        client.if_(667).unwrap().text,
        r"To start a subscripton:\n1) Logout and return to the frontpage of this website.\n2) Choose 'Start a new subscription'"
    );
    assert_eq!(
        client.if_(668).unwrap().text,
        r"To change your recovery questions:\n1) Logout and return to the frontpage of this website.\n2) Choose 'Set new recovery questions'."
    );
}

#[test]
fn logout_clears_fullscreen_and_last_login_377_state() {
    let mut client = client(ClientRevision::R377, Cache::default());
    client.fullscreen_interface_id_0 = FULLSCREEN_ROOT;
    client.fullscreen_interface_id_1 = FULLSCREEN_ROOT + 100;
    client.set_last_login_377(Some(crate::client::packet_377::LastLogin377 {
        days_since_password_change: 1,
        field371: 0,
        unused_word: 0,
        field504: 0,
        current_day: 100,
        unread_messages: 0,
        previous_login_day: 99,
        members_days: 0,
        last_address: 0,
        recovery_change_day: 0,
        unused_byte: 0,
    }));
    client.logout();

    assert_eq!(client.fullscreen_interface_id(), -1);
    assert_eq!(client.fullscreen_interface_id_1, -1);
    assert!(client.last_login_377().is_none());
}

#[test]
fn revision_377_chat_strip_uses_trade_compete_wording_only() {
    let strip_377 = chat_mode_strip(ClientRevision::R377);
    let strip_289 = chat_mode_strip(ClientRevision::R289);
    let strip_274 = chat_mode_strip(ClientRevision::R274);

    assert_ne!(strip_377, strip_289);
    assert_eq!(strip_289, strip_274);
}

fn client(revision: ClientRevision, cache: Cache) -> Client {
    let mut client = Client::from_shared_with_revision(
        ClientConfig {
            host: "127.0.0.1".into(),
            port: 43595,
            cache_dir: std::env::temp_dir()
                .join(format!("revision-377-sprites-{}", std::process::id()))
                .to_string_lossy()
                .into_owned(),
            members: true,
            lowmem: true,
        },
        Arc::new(cache),
        Arc::new(Vec::new()),
        Arc::new(Vec::new()),
        revision,
    );
    crate::client::client::seed_entity_arrays(&mut client);
    client.ingame = true;
    client.cam_x = 0;
    client.cam_y = 0;
    client.cam_z = 0;
    client.cam_pitch = 0;
    client.cam_yaw = 0;
    client
}

fn renderer() -> Renderer {
    let mut renderer = Renderer::new(false);
    renderer.media = Arc::new(Media::empty());
    renderer.area_game = Some(PixMap::new(512, 334));
    renderer.area_map = Some(PixMap::new(172, 156));
    renderer.pix3d.set_clipping(512, 334);
    renderer.pix3d.origin_x = 256;
    renderer.pix3d.origin_y = 167;
    renderer
}

fn sprite(rgb: i32) -> Pix32 {
    let mut sprite = Pix32::new(1, 1);
    sprite.data[0] = rgb;
    sprite
}

fn pixel(pixels: &[i32], width: usize, x: i32, y: i32) -> i32 {
    pixels[y as usize * width + x as usize]
}

fn player(name: &str, x: i32, z: i32, team: u8) -> ClientPlayer {
    ClientPlayer {
        entity: crate::dash3d::client_entity::ClientEntity {
            x,
            z,
            ..Default::default()
        },
        ready: true,
        name: Some(name.to_string()),
        team,
        ..ClientPlayer::default()
    }
}

fn dot_media() -> Arc<Media> {
    let mut media = Media::empty();
    media.mapdots3 = Some(sprite(0x222222));
    media.mapdots4 = Some(sprite(0x333333));
    let mut revision_377 = Media377::empty();
    revision_377.mapdots5 = Some(sprite(0x444444));
    media.sprites_377 = Some(revision_377);
    Arc::new(media)
}

fn player_dot_client(revision: ClientRevision) -> Client {
    let mut client = client(revision, Cache::default());
    client.local_player = Some(ClientPlayer {
        entity: crate::dash3d::client_entity::ClientEntity {
            x: 3200,
            z: 3200,
            ..Default::default()
        },
        team: 42,
        ..ClientPlayer::default()
    });
    client.player_count = 3;
    client.player_ids[..3].copy_from_slice(&[0, 1, 2]);
    client.players[0] = Some(Box::new(player("friend", 3360, 3200, 42)));
    client.players[1] = Some(Box::new(player("teammate", 3520, 3200, 42)));
    client.players[2] = Some(Box::new(player("ordinary", 3680, 3200, 0)));
    client.friend_count = 1;
    client.friend_username[0] = "Friend".to_string();
    client.friend_node_id[0] = 301;
    client.macro_minimap_angle = 0;
    client.macro_minimap_zoom = 0;
    client.orbit_camera_yaw = 0;
    client
}

#[test]
fn minimap_377_uses_friend_then_team_then_ordinary_dots() {
    let media = dot_media();
    let mut renderer_377 = renderer();
    renderer_377.media = media;
    let mut client_377 = player_dot_client(ClientRevision::R377);
    client_377.players[0].as_mut().unwrap().team = 7;
    // Production `prepare_game` sizes the scanline masks before this draw.
    renderer_377.build_minimap_masks(&mut client_377);
    renderer_377.minimap_draw(&mut client_377);
    let pixels_377 = &renderer_377.area_map.as_ref().unwrap().pixels;
    assert_eq!(pixel(pixels_377, 172, 103, 79), 0x333333);
    assert_eq!(pixel(pixels_377, 172, 108, 79), 0x444444);
    assert_eq!(pixel(pixels_377, 172, 113, 79), 0x222222);
}

#[test]
fn fidelity_b1_legacy_minimap_uses_userhash_and_289_team_override() {
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        for (online, local_team, remote_team, expected_friend) in [
            (true, 0, 0, true),
            (false, 0, 0, false),
            (false, 42, 42, true),
            (true, 42, 7, false),
            (true, 0, 7, true),
            (true, 42, 0, true),
        ] {
            let mut client = player_dot_client(revision);
            client.player_count = 1;
            client.local_player.as_mut().unwrap().team = local_team;
            client.players[0].as_mut().unwrap().team = remote_team;
            client.friend_userhash[0] = crate::util::JString::to_userhash("friend") as i64;
            client.friend_username[0] = "Not the displayed name".into();
            client.friend_node_id[0] = if online { 301 } else { 0 };
            let mut renderer = renderer();
            renderer.media = dot_media();
            renderer.build_minimap_masks(&mut client);
            renderer.minimap_draw(&mut client);
            let friend = if revision.is_289() {
                expected_friend
            } else {
                online
            };
            let expected = if friend { 0x333333 } else { 0x222222 };
            assert_eq!(
                pixel(&renderer.area_map.as_ref().unwrap().pixels, 172, 103, 79),
                expected,
                "{revision:?}: online={online}, local={local_team}, remote={remote_team}"
            );
        }
    }
}

#[test]
fn high_mapscene_and_mapfunction_indices_reach_minimap_rendering() {
    let cache = Cache {
        locs: vec![LocType {
            mapscene: 71,
            mapfunction: 69,
            ..LocType::default()
        }],
        ..Cache::default()
    };
    let mut client = client(ClientRevision::R377, cache);
    client.minusedlevel = 0;
    client.minimap_state = 0;
    client.local_player = Some(ClientPlayer {
        entity: crate::dash3d::client_entity::ClientEntity {
            x: 45 * 128 + 64,
            z: 45 * 128 + 64,
            ..Default::default()
        },
        ..ClientPlayer::default()
    });
    client.world.as_deref_mut().unwrap().set_ground_decor(
        0,
        50,
        50,
        &Placement {
            y: 0,
            typecode: 1,
            typecode2: 0,
            heights: CornerHeights {
                sw: 0,
                se: 0,
                ne: 0,
                nw: 0,
            },
        },
    );

    let mut revision_377 = Media377::empty();
    let mut scene = Pix8::new(1, 1, vec![0, 0x123456]);
    scene.data[0] = 1;
    revision_377.mapscene[71] = Some(scene);
    revision_377.mapfunction[69] = Some(sprite(0x345678));
    let mut media = Media::empty();
    media.sprites_377 = Some(revision_377);

    let mut renderer = renderer();
    renderer.media = Arc::new(media);
    renderer.minimap = Some(Pix32::new(512, 512));
    renderer.minimap_build_buffer(&mut client, 0);

    let mapscene_color = renderer.media.sprites_377.as_ref().unwrap().mapscene[71]
        .as_ref()
        .unwrap()
        .bpal[1];
    let minimap = &renderer.minimap.as_ref().unwrap().data;
    assert_eq!(minimap[261 * 512 + 249], mapscene_color);
    assert_eq!(renderer.active_map_function_count, 1);
    assert_eq!(
        renderer.active_map_functions[0].as_ref().unwrap().data,
        [0x345678]
    );

    let anchor_x = renderer.active_map_function_x[0];
    let anchor_z = renderer.active_map_function_z[0];
    let player_x = client.local_player.as_ref().unwrap().x / 32;
    let player_z = client.local_player.as_ref().unwrap().z / 32;
    let icon = renderer.active_map_functions[0].as_ref().unwrap();
    let dot_x = anchor_x * 4 + 2 - player_x;
    let dot_y = anchor_z * 4 + 2 - player_z;
    let screen_x = dot_x + 94 - icon.owi / 2 + 4;
    let screen_y = 83 - dot_y - icon.ohi / 2 - 4;

    renderer.minimap = None;
    renderer.minimap_draw(&mut client);
    let area_map = &renderer.area_map.as_ref().unwrap().pixels;
    assert_eq!(pixel(area_map, 172, screen_x, screen_y), 0x345678);
}

#[test]
fn player_pk_prayer_and_hint_stack_use_distinct_377_tables() {
    let cache = Cache {
        npcs: vec![NpcType {
            headicon: 8,
            ..NpcType::default()
        }],
        ..Cache::default()
    };
    let mut client = client(ClientRevision::R377, cache);
    client.player_count = 1;
    client.player_ids[0] = 0;
    let mut player = player("icon stack", 384, 1280, 0);
    player.entity.height = 100;
    player.pk_icon_377 = 2;
    player.prayer_icon_377 = 3;
    player.headicons = 1;
    client.players[0] = Some(Box::new(player));
    client.hint_type = 10;
    client.hint_player = 0;
    client.npc_count = 1;
    client.npc_ids[0] = 0;
    let npc = ClientNpc {
        entity: crate::dash3d::client_entity::ClientEntity {
            x: 600,
            z: 1280,
            height: 100,
            ..Default::default()
        },
        r#type: Some(0),
        ..ClientNpc::default()
    };
    client.npc[0] = Some(Box::new(npc));

    let mut media = Media::empty();
    media.headicons[0] = Some(sprite(0x00AA00));
    media.headicons_hint[1] = Some(sprite(0xFFFF00));
    let mut revision_377 = Media377::empty();
    revision_377.headicons_pk[2] = Some(sprite(0xFF0000));
    revision_377.headicons_prayer[3] = Some(sprite(0x0000FF));
    revision_377.headicons_prayer[8] = Some(sprite(0xAA00AA));
    media.sprites_377 = Some(revision_377);

    let mut renderer = renderer();
    renderer.media = Arc::new(media);
    let player = client.players[0].as_ref().unwrap();
    let (player_x, player_y) =
        renderer.project_overlay(&client, player.x, player.z, player.height + 15);
    let npc = client.npc[0].as_ref().unwrap();
    let (npc_x, npc_y) = renderer.project_overlay(&client, npc.x, npc.z, npc.height + 15);

    renderer
        .entity_overlays(&mut client)
        .expect("the render budget admits the fixture");

    let pixels = &renderer.area_game.as_ref().unwrap().pixels;
    assert_eq!(pixel(pixels, 512, player_x - 12, player_y - 30), 0xFF0000);
    assert_eq!(pixel(pixels, 512, player_x - 12, player_y - 55), 0x0000FF);
    assert_eq!(pixel(pixels, 512, player_x - 12, player_y - 80), 0xFFFF00);
    assert_eq!(pixel(pixels, 512, npc_x - 12, npc_y - 30), 0xAA00AA);
    assert!(!pixels.contains(&0x00AA00));
}

#[test]
fn multiway_overlay_uses_java_377_sprite_and_preserves_legacy_rendering() {
    let mut media = Media::empty();
    media.headicons[1] = Some(sprite(0x00AA00));
    let mut revision_377 = Media377::empty();
    revision_377.overlay_multiway = Some(sprite(0xFF0000));
    media.sprites_377 = Some(revision_377);
    let media = Arc::new(media);

    for (revision, expected) in [
        (ClientRevision::R377, 0xFF0000),
        (ClientRevision::R289, 0x00AA00),
        (ClientRevision::R274, 0x00AA00),
    ] {
        let mut client = client(revision, Cache::default());
        client.in_multizone = 1;
        let mut renderer = renderer();
        renderer.media = media.clone();
        renderer
            .other_overlays(&mut client)
            .expect("the render budget admits the fixture");
        assert_eq!(
            renderer.area_game.as_ref().unwrap().pixels[296 * 512 + 472],
            expected
        );
    }
}
