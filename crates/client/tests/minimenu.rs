// Minimenu chrome: `open_menu` clamps the menu into the panel holding the
// click (0 viewport, 1 side, 2 chat) and sizes it to the widest option.
// World picks: `add_world_options` fills the menu from `pix3d` picks.
// Every fixture owns an empty cache and uses a closed loopback origin, so
// initialization cannot observe machine-local cache data or an engine `/crc`.
#[path = "common/isolation.rs"]
mod isolation;

use isolation::IsolatedClient;
use std::sync::Arc;

use client::client::{Client, ClientRevision, MiniMenuAction};
use client::config::if_type::{ButtonType, ComponentType, IfType, IfTypeMut};
use client::config::{Cache, CornerHeights, LocType, NpcType, ObjType};
use client::core::build::{Placement, SceneryFootprint};
use client::dash3d::{ClientEntity, ClientNpc, ClientObj, ClientPlayer};
use client::datastruct::LinkList;
use client::io::{synthetic_jag, JagFile};
use client::render::Renderer;

fn client() -> IsolatedClient {
    client_with_revision(ClientRevision::R274)
}

fn client_with_revision(revision: ClientRevision) -> IsolatedClient {
    IsolatedClient::new(revision, None)
}

fn client_for(revision: ClientRevision) -> IsolatedClient {
    client_with_revision(revision)
}

fn multiloc_cache() -> Cache {
    fn named_loc(name: &str) -> Vec<u8> {
        let mut data = vec![2];
        data.extend_from_slice(name.as_bytes());
        data.extend_from_slice(&[10, 0]);
        data
    }

    let mut root = vec![77, 0, 0, 2, 0, 1, 0, 2, 0xff, 0xff, 2];
    root.extend_from_slice(b"Root after opcode 77");
    root.extend_from_slice(&[10, 0]);
    let records = [root, named_loc("Closed form"), named_loc("Open form")];
    let mut loc_data = Vec::new();
    let mut loc_index = Vec::new();
    loc_data.extend_from_slice(&(records.len() as u16).to_be_bytes());
    loc_index.extend_from_slice(&(records.len() as u16).to_be_bytes());
    for record in &records {
        loc_index.extend_from_slice(&(record.len() as u16).to_be_bytes());
        loc_data.extend_from_slice(record);
    }
    let varbit_data = [0, 1, 1, 0, 0, 1, 2, 0];
    let varp_data = [0, 1, 0];
    let jag = synthetic_jag(&[
        ("loc.dat", loc_data.as_slice()),
        ("loc.idx", loc_index.as_slice()),
        ("varbit.dat", &varbit_data),
        ("varp.dat", &varp_data),
    ]);
    Cache::unpack(&JagFile::new(jag))
}

#[test]
fn shared_hit_helpers_preserve_viewport_and_minimenu_geometry() {
    assert!(!Client::world_viewport_hit(4, 5));
    assert!(!Client::world_viewport_hit(5, 4));
    assert!(Client::world_viewport_hit(5, 5));
    assert!(Client::world_viewport_hit(515, 337));
    assert!(!Client::world_viewport_hit(516, 337));
    assert!(!Client::world_viewport_hit(515, 338));

    let mut c = client();
    c.menu_num_entries = 2;
    c.menu_x = 10;
    c.menu_y = 20;
    c.menu_width = 30;

    // Each panel's applet origin is removed before applying the same
    // strict row bands: row 1 is 38 < y < 54, row 0 is 53 < y < 69.
    for (area, origin_x, origin_y) in [(0, 4, 4), (1, 553, 205), (2, 17, 357)] {
        c.menu_area = area;
        assert_eq!(c.menu_option_at(origin_x + 11, origin_y + 43), Some(1));
        assert_eq!(c.menu_option_at(origin_x + 10, origin_y + 43), None);
        assert_eq!(c.menu_option_at(origin_x + 11, origin_y + 38), None);
        assert_eq!(c.menu_option_at(origin_x + 11, origin_y + 39), Some(1));
        assert_eq!(c.menu_option_at(origin_x + 40, origin_y + 43), None);
        assert_eq!(c.menu_option_at(origin_x + 11, origin_y + 68), Some(0));
        assert_eq!(c.menu_option_at(origin_x + 11, origin_y + 69), None);
    }
    // Adjacent row bands overlap continuously by one pixel; integer applet
    // coordinates resolve at either edge to the last matching row.
    c.menu_area = 0;
    assert_eq!(c.menu_option_at(15, 57), Some(1));
    assert_eq!(c.menu_option_at(15, 58), Some(0));
}

#[test]
fn minimap_hit_keeps_half_open_bounds_and_centered_offsets() {
    assert_eq!(Client::minimap_hit(575, 8), Some((-73, -75)));
    assert_eq!(Client::minimap_hit(648, 83), Some((0, 0)));
    assert_eq!(Client::minimap_hit(720, 158), Some((72, 75)));
    assert_eq!(Client::minimap_hit(574, 83), None);
    assert_eq!(Client::minimap_hit(721, 83), None);
    assert_eq!(Client::minimap_hit(648, 7), None);
    assert_eq!(Client::minimap_hit(648, 159), None);
}

#[test]
fn left_click_off_menu_rows_dismisses_without_selecting_an_action() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.is_menu_open = true;
    c.menu_area = 0;
    c.menu_x = 10;
    c.menu_y = 10;
    c.menu_width = 40;
    c.menu_height = 51;
    c.menu_num_entries = 2;
    c.shell.apply_mouse_down(1, 100, 100);
    c.shell.latch_click();

    c.mouse_loop();

    assert!(!c.is_menu_open);
    assert!(!c.world.as_deref().unwrap().click);
}

#[test]
fn open_menu_in_viewport_sets_area_0_and_geometry() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.menu_num_entries = 3;
    c.menu_option[0] = "Cancel".into();
    c.menu_option[1] = "Walk here".into();
    c.menu_option[2] = "Examine @cya@Tree".into();
    c.shell.mouse_click_x = 100;
    c.shell.mouse_click_y = 100;
    c.open_menu();
    assert!(c.is_menu_open);
    assert_eq!(c.menu_area, 0);
    assert!(c.menu_width >= 8);
    assert_eq!(c.menu_height, 3 * 15 + 22);
}

#[test]
fn open_menu_in_side_sets_area_1() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.menu_num_entries = 2;
    c.menu_option[0] = "Cancel".into();
    c.menu_option[1] = "Wear".into();
    c.shell.mouse_click_x = 600;
    c.shell.mouse_click_y = 300;
    c.open_menu();
    assert!(c.is_menu_open);
    assert_eq!(c.menu_area, 1);
}

#[test]
fn open_menu_in_chat_sets_area_2() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.menu_num_entries = 2;
    c.menu_option[0] = "Cancel".into();
    c.menu_option[1] = "Report abuse".into();
    c.shell.mouse_click_x = 100;
    c.shell.mouse_click_y = 400;
    c.open_menu();
    assert!(c.is_menu_open);
    assert_eq!(c.menu_area, 2);
}

#[test]
fn open_menu_clamps_viewport_menu_inside_512x334() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.menu_num_entries = 3;
    c.menu_option[0] = "Cancel".into();
    c.menu_option[1] = "Walk here".into();
    c.menu_option[2] = "Examine @cya@Tree".into();
    c.shell.mouse_click_x = 514;
    c.shell.mouse_click_y = 330;
    c.open_menu();
    assert!(c.is_menu_open);
    assert_eq!(c.menu_area, 0);
    assert_eq!(c.menu_x + c.menu_width, 512);
    // The y-clamp fits the 15*3+21 height (TS 8473-8478); the stored
    // `menu_height` is 15*3+22 (TS 8481), one taller, kept verbatim.
    assert_eq!(c.menu_y, 334 - (3 * 15 + 21));
    assert_eq!(c.menu_height, 3 * 15 + 22);
}

/// `add_world_options` fills the menu from `pix3d` picks. With no pick and
/// no use/target armed, the only entry added on top of Cancel is Walk here.
#[test]
fn add_world_options_walk_when_idle() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.menu_num_entries = 1; // Cancel already
    c.shell.mouse_x = 50;
    c.shell.mouse_y = 80;
    c.add_world_options();
    assert!(c.menu_num_entries >= 2);
    assert_eq!(c.menu_action[1], MiniMenuAction::WALK);
    assert_eq!(c.menu_param_b[1], 50);
    assert_eq!(c.menu_param_c[1], 80);
}

/// A picked single-form R289 loc lists its ops and Examine after
/// `world.type_code2` resolves the tile. The Examine action must print its
/// local chat text from the same loc id that the menu stores.
#[test]
fn r289_examine_uses_single_form_loc() {
    let _r = Renderer::new(false);
    let mut c = client_for(ClientRevision::R289);
    c.menu_num_entries = 1;
    // typecode: entity 2, typeId 1, x=10, z=12
    let type_id = 1i32;
    let x = 10i32;
    let z = 12i32;
    let typecode = (2 << 29) | ((type_id & 0x7fff) << 14) | ((z & 0x7f) << 7) | (x & 0x7f);
    c.pick_count = 1;
    c.pick_typecodes[0] = typecode;
    if c.cache.locs.len() <= 1 {
        Arc::get_mut(&mut c.cache)
            .unwrap()
            .locs
            .push(LocType::default());
        Arc::get_mut(&mut c.cache)
            .unwrap()
            .locs
            .push(LocType::default());
    }
    Arc::get_mut(&mut c.cache).unwrap().locs[1].name = "Tree".into();
    Arc::get_mut(&mut c.cache).unwrap().locs[1].id = type_id;
    Arc::get_mut(&mut c.cache).unwrap().locs[1].op =
        vec![Some("Chop".into()), None, None, None, None];
    c.world.as_deref_mut().unwrap().add_scenery(
        0,
        x,
        z,
        SceneryFootprint {
            width: 1,
            length: 1,
            yaw: 0,
        },
        &Placement {
            y: 0,
            typecode,
            typecode2: 0,
            heights: CornerHeights {
                sw: 0,
                se: 0,
                ne: 0,
                nw: 0,
            },
        },
    );
    assert!(c.world.as_deref().unwrap().type_code2(0, x, z, typecode) >= 0);
    c.add_world_options();
    let actions: Vec<i32> = (0..c.menu_num_entries)
        .map(|i| c.menu_action[i as usize])
        .collect();
    assert!(actions.contains(&MiniMenuAction::WALK));
    let chop = actions
        .iter()
        .position(|&a| a == MiniMenuAction::OP_LOC1)
        .expect("op[0]");
    assert_eq!(c.menu_option[chop], "Chop @cya@Tree");
    assert!(actions.contains(&MiniMenuAction::OP_LOC6), "Examine");
    let examine = actions
        .iter()
        .position(|&a| a == MiniMenuAction::OP_LOC6)
        .unwrap();
    assert_eq!(c.menu_param_a[examine], type_id << 14);
    c.doAction(examine as i32);
    assert_eq!(c.chat_type[0], 0);
    assert_eq!(c.chat_text[0], "It's a Tree.");
}

#[test]
fn r289_loc_opcode_77_consumes_payload_and_resolves_varbit_forms() {
    let cache = multiloc_cache();

    assert_eq!(cache.locs[0].name, "Root after opcode 77");
    assert!(cache.loc_has_morph(0));
    assert!(!cache.loc_has_morph(1));
    assert_eq!(cache.resolve_loc(0, &[0]).unwrap().id, 1);
    assert_eq!(cache.resolve_loc(0, &[2]).unwrap().id, 2);
    assert!(cache.resolve_loc(0, &[4]).is_none());
}

#[test]
fn r289_examine_uses_the_selected_multiloc_form() {
    let _renderer = Renderer::new(false);
    let mut c = client_for(ClientRevision::R289);
    c.cache = Arc::new(multiloc_cache());
    c.var.resize(1, 0);
    c.var[0] = 2;
    c.menu_num_entries = 1;

    let (x, z) = (10, 12);
    let root_id = 0;
    let typecode = (2 << 29) | (root_id << 14) | (z << 7) | x;
    c.pick_count = 1;
    c.pick_typecodes[0] = typecode;
    c.world.as_deref_mut().unwrap().add_scenery(
        0,
        x,
        z,
        SceneryFootprint {
            width: 1,
            length: 1,
            yaw: 0,
        },
        &Placement {
            y: 0,
            typecode,
            typecode2: 0,
            heights: CornerHeights {
                sw: 0,
                se: 0,
                ne: 0,
                nw: 0,
            },
        },
    );
    assert!(c.world.as_deref().unwrap().type_code2(0, x, z, typecode) >= 0);

    c.add_world_options();

    let examine = (0..c.menu_num_entries as usize)
        .find(|&i| c.menu_action[i] == MiniMenuAction::OP_LOC6)
        .expect("Examine option");
    assert_eq!(c.menu_option[examine], "Examine @cya@Open form");
    assert_eq!(c.menu_param_a[examine], 2 << 14);
    c.doAction(examine as i32);
    assert_eq!(c.chat_type[0], 0);
    assert_eq!(c.chat_text[0], "It's a Open form.");
}

/// A picked npc (entity 1) lists its non-attack ops, then Attack with a
/// priority suffix when it outlevels the local player, then Examine. A
/// visible level appends the combat-colour level to the name.
#[test]
fn add_world_options_npc_ops_from_pick() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.menu_num_entries = 1;
    // typecode: entity 1, npc slot 5, x=8, z=9
    let npc_slot = 5i32;
    let x = 8i32;
    let z = 9i32;
    let typecode = (1 << 29) | ((npc_slot & 0x7fff) << 14) | ((z & 0x7f) << 7) | (x & 0x7f);
    c.pick_count = 1;
    c.pick_typecodes[0] = typecode;
    if c.cache.npcs.len() <= 2 {
        Arc::get_mut(&mut c.cache)
            .unwrap()
            .npcs
            .push(NpcType::default());
        Arc::get_mut(&mut c.cache)
            .unwrap()
            .npcs
            .push(NpcType::default());
        Arc::get_mut(&mut c.cache)
            .unwrap()
            .npcs
            .push(NpcType::default());
    }
    Arc::get_mut(&mut c.cache).unwrap().npcs[2].name = "Goblin".into();
    Arc::get_mut(&mut c.cache).unwrap().npcs[2].size = 1;
    Arc::get_mut(&mut c.cache).unwrap().npcs[2].vislevel = 10;
    Arc::get_mut(&mut c.cache).unwrap().npcs[2].op =
        vec![Some("Attack".into()), Some("Talk".into())];
    let local = ClientPlayer {
        combat_level: 3,
        ..Default::default()
    };
    c.local_player = Some(local);
    let npc = ClientNpc {
        r#type: Some(2),
        entity: ClientEntity {
            x: x * 128 + 64,
            z: z * 128 + 64,
            ..Default::default()
        },
        ..Default::default()
    };
    c.npc[npc_slot as usize] = Some(Box::new(npc));
    c.add_world_options();
    let actions: Vec<i32> = (0..c.menu_num_entries)
        .map(|i| c.menu_action[i as usize])
        .collect();
    assert!(
        actions.contains(&MiniMenuAction::OP_NPC2),
        "Talk -> OP_NPC2"
    );
    // vislevel 10 > local 3 makes Attack priority-pinned
    let attack = actions
        .iter()
        .position(|&a| a == MiniMenuAction::_PRIORITY + MiniMenuAction::OP_NPC1)
        .expect("prioritised Attack");
    assert_eq!(
        c.menu_option[attack],
        "Attack @yel@Goblin@or3@ (level-10)" // local 3 - 10 = -7 -> @or3@
    );
    assert!(actions.contains(&MiniMenuAction::OP_NPC6), "Examine");
}

/// A picked player (entity 0) shows the `player_op` options with `_PRIORITY`
/// on priority ops, and renames the Walk here entry with the player name.
#[test]
fn add_world_options_player_ops_from_pick() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.menu_num_entries = 1;
    c.shell.mouse_x = 50;
    c.shell.mouse_y = 80;
    // typecode: entity 0, player slot 3, x=6, z=7
    let player_slot = 3i32;
    let x = 6i32;
    let z = 7i32;
    let typecode = ((player_slot & 0x7fff) << 14) | ((z & 0x7f) << 7) | (x & 0x7f);
    c.pick_count = 1;
    c.pick_typecodes[0] = typecode;
    let local = ClientPlayer {
        combat_level: 10,
        ..Default::default()
    };
    c.local_player = Some(local);
    let mut player = ClientPlayer {
        name: Some("Bob".into()),
        ..Default::default()
    };
    player.combat_level = 12; // outlevels the local player: Attack is pinned
    player.skill_level = 0;
    player.x = x * 128 + 64;
    player.z = z * 128 + 64;
    c.players[player_slot as usize] = Some(Box::new(player));
    c.player_op[1] = Some("Trade with".into());
    c.player_op[2] = Some("Attack".into());
    // playerOpPriority only pins non-attack ops (TS 9640-9644)
    c.player_op_priority[1] = true;
    c.add_world_options();
    let actions: Vec<i32> = (0..c.menu_num_entries)
        .map(|i| c.menu_action[i as usize])
        .collect();
    assert!(
        actions.contains(&(MiniMenuAction::_PRIORITY + MiniMenuAction::OP_PLAYER2)),
        "prioritised Trade with"
    );
    assert!(
        actions.contains(&(MiniMenuAction::_PRIORITY + MiniMenuAction::OP_PLAYER3)),
        "prioritised Attack"
    );
    // Walk here renamed with the player name: local 10 - 12 = -2 -> @or1@
    let walk = actions
        .iter()
        .position(|&a| a == MiniMenuAction::WALK)
        .unwrap();
    assert_eq!(c.menu_option[walk], "Walk here @whi@Bob@or1@ (level-12)");
}

#[test]
fn player_attack_priority_respects_nonzero_teams() {
    for revision in [ClientRevision::R289, ClientRevision::R377] {
        for (local_team, target_team, target_level, expected_priority) in [
            (1, 1, 1, MiniMenuAction::_PRIORITY),
            (1, 2, 99, 0),
            (0, 2, 99, MiniMenuAction::_PRIORITY),
        ] {
            let mut c = client_with_revision(revision);
            c.menu_num_entries = 0;
            let mut local = ClientPlayer::at(5, 5);
            local.combat_level = 10;
            local.team = local_team;
            c.local_player = Some(local);
            let mut target = ClientPlayer::at(6, 6);
            target.combat_level = target_level;
            target.team = target_team;
            c.players[9] = Some(Box::new(target));
            c.player_op[0] = Some("Attack".into());

            c.add_player_options(9, 0, 0);

            assert_eq!(
                c.menu_action[0],
                expected_priority + MiniMenuAction::OP_PLAYER1,
                "{revision:?}: local team {local_team}, target team {target_team}, \
                 target combat level {target_level}"
            );
        }
    }
}

/// A picked obj tile (entity 3) iterates the ground list tail->prev, with
/// Take as the default op[2] fallback and Examine last per object.
#[test]
fn add_world_options_obj_take_and_examine_from_pick() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.menu_num_entries = 1;
    // typecode: entity 3, typeId 9 (idle), x=4, z=5
    let x = 4i32;
    let z = 5i32;
    let typecode = (3 << 29) | ((9 & 0x7fff) << 14) | ((z & 0x7f) << 7) | (x & 0x7f);
    c.pick_count = 1;
    c.pick_typecodes[0] = typecode;
    if c.cache.objs.len() <= 7 {
        while c.cache.objs.len() < 8 {
            Arc::get_mut(&mut c.cache)
                .unwrap()
                .objs
                .push(ObjType::default());
        }
    }
    Arc::get_mut(&mut c.cache).unwrap().objs[7].name = "Coins".into();
    Arc::get_mut(&mut c.cache).unwrap().objs[7].op[2] = Some("Take".into());
    Arc::get_mut(&mut c.cache).unwrap().objs[6].name = "Rune".into();
    Arc::get_mut(&mut c.cache).unwrap().objs[6].op[0] = Some("Loot".into());
    let mut objs = LinkList::new();
    objs.push(ClientObj::new(7, 1)); // tail
    objs.push(ClientObj::new(6, 1)); // head
    c.ground_obj.set(0, x, z, Some(objs));
    c.add_world_options();
    let actions: Vec<i32> = (0..c.menu_num_entries)
        .map(|i| c.menu_action[i as usize])
        .collect();
    assert!(actions.contains(&MiniMenuAction::OP_OBJ1), "Loot");
    assert!(actions.contains(&MiniMenuAction::OP_OBJ3), "Take fallback");
    assert!(actions.contains(&MiniMenuAction::OP_OBJ6), "Examine");
    // tail->prev (newest first): Rune pushed last, so it iterates first
    let rune = actions
        .iter()
        .position(|&a| a == MiniMenuAction::OP_OBJ6)
        .unwrap();
    assert_eq!(c.menu_option[rune], "Examine @lre@Rune");
    let coins = actions
        .iter()
        .rposition(|&a| a == MiniMenuAction::OP_OBJ6)
        .unwrap();
    assert_eq!(c.menu_option[coins], "Examine @lre@Coins");
}

/// Duplicate picked typecodes add their options only once.
#[test]
fn add_world_options_skips_duplicate_typecodes() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.menu_num_entries = 1;
    let typecode = (3 << 29) | ((9 & 0x7fff) << 14) | ((5 & 0x7f) << 7) | (4 & 0x7f);
    c.pick_count = 2;
    c.pick_typecodes[0] = typecode;
    c.pick_typecodes[1] = typecode;
    if c.cache.objs.len() <= 7 {
        while c.cache.objs.len() < 8 {
            Arc::get_mut(&mut c.cache)
                .unwrap()
                .objs
                .push(ObjType::default());
        }
    }
    Arc::get_mut(&mut c.cache).unwrap().objs[7].name = "Coins".into();
    let mut objs = LinkList::new();
    objs.push(ClientObj::new(7, 1));
    c.ground_obj.set(0, 4, 5, Some(objs));
    c.add_world_options();
    let examines: i32 = (0..c.menu_num_entries)
        .filter(|&i| c.menu_action[i as usize] == MiniMenuAction::OP_OBJ6)
        .count() as i32;
    assert_eq!(examines, 1);
}

/// `add_npc_options`/`add_player_options` are `pub` so the minimenu walk can
/// call them directly (they are also reachable through `add_world_options`).
#[test]
fn add_npc_options_and_add_player_options_callable_directly() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.menu_num_entries = 1;
    if c.cache.npcs.len() <= 2 {
        Arc::get_mut(&mut c.cache)
            .unwrap()
            .npcs
            .push(NpcType::default());
        Arc::get_mut(&mut c.cache)
            .unwrap()
            .npcs
            .push(NpcType::default());
        Arc::get_mut(&mut c.cache)
            .unwrap()
            .npcs
            .push(NpcType::default());
    }
    Arc::get_mut(&mut c.cache).unwrap().npcs[2].name = "Rat".into();
    Arc::get_mut(&mut c.cache).unwrap().npcs[2].op = vec![Some("Attack".into())];
    c.add_npc_options(2, 7, 3, 4);
    let mut p = ClientPlayer {
        name: Some("Bob".into()),
        ..Default::default()
    };
    p.skill_level = 1; // no combat suffix: (skill-1) tooltip
    c.players[9] = Some(Box::new(p));
    c.player_op[1] = Some("Attack".into());
    c.add_player_options(9, 2, 3);
    let actions: Vec<i32> = (0..c.menu_num_entries)
        .map(|i| c.menu_action[i as usize])
        .collect();
    assert!(actions.contains(&MiniMenuAction::OP_NPC6), "npc Examine");
    assert!(actions.contains(&MiniMenuAction::OP_NPC1), "npc Attack");
    assert!(
        actions.contains(&MiniMenuAction::OP_PLAYER2),
        "player op[1]"
    );
}

// ---- `build_minimenu`: Cancel seed, inv/held/button options, sort (Task 3) ----

/// A side-panel TYPE_INV tree: the side icon at `active_icon` is walked
/// when no side modal is open (`side_modal_id == -1`), the same path the
/// hover walk uses.
fn side_inv_fixture(c: &mut Client) {
    c.side_modal_id = -1;
    c.side_icon[3] = 1;
    c.active_icon = 3;
    let layer = IfType {
        r#type: ComponentType::TYPE_LAYER,
        width: 190,
        height: 261,
        children: Some(vec![2]),
        child_x: Some(vec![0]),
        child_y: Some(vec![0]),
        ..Default::default()
    };
    let inv = IfType {
        id: 2,
        r#type: ComponentType::TYPE_INV,
        obj_ops: true,
        width: 1,
        height: 1,
        ..Default::default()
    };
    let inv_mut = IfTypeMut {
        link_obj_type: Some(vec![2]), // obj id 1
        link_obj_number: Some(vec![1]),
        ..Default::default()
    };
    c.set_iface(1, layer);
    c.set_iface(2, inv);
    c.set_iface_mut(2, inv_mut);
    if c.cache.objs.len() < 2 {
        Arc::get_mut(&mut c.cache)
            .expect("cache Arc is uniquely owned")
            .objs
            .resize(2, ObjType::default());
        Arc::get_mut(&mut c.cache)
            .expect("cache Arc is uniquely owned")
            .objs[1]
            .name = "Rune".into();
    }
    c.shell.mouse_x = 553 + 16;
    c.shell.mouse_y = 205 + 16;
}

#[test]
fn build_minimenu_starts_with_cancel() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.build_minimenu();
    assert_eq!(c.menu_num_entries, 1);
    assert_eq!(c.menu_action[0], MiniMenuAction::CANCEL);
}

#[test]
fn inv_slot_adds_drop_and_examine() {
    let _r = Renderer::new(false);
    let mut c = client();
    side_inv_fixture(&mut c);
    c.build_minimenu();
    let actions: Vec<i32> = (0..c.menu_num_entries)
        .map(|i| c.menu_action[i as usize])
        .collect();
    assert!(actions.contains(&MiniMenuAction::OP_HELD5), "Drop");
    assert!(actions.contains(&MiniMenuAction::OP_HELD6), "Examine");
}

/// The bubble sort (TS 2569-2598) moves adjacent `<1000`/`>1000` pairs so
/// the `>1000` entry sinks: Cancel (1106) pins index 0, Examine (1328)
/// lands below Drop (100).
#[test]
fn build_minimenu_sorts_1000_plus_below_actions() {
    let _r = Renderer::new(false);
    let mut c = client();
    side_inv_fixture(&mut c);
    c.build_minimenu();
    assert_eq!(
        c.menu_action[1],
        MiniMenuAction::OP_HELD6,
        "Examine sinks below the actions"
    );
    assert_eq!(
        c.menu_action[2],
        MiniMenuAction::OP_HELD5,
        "Drop stays last entry"
    );
}

/// `obj.iop` and the component's `iop` fill the held ops: obj iop[3] is
/// OP_HELD4, iop[0] is OP_HELD1, and the component iop[0] is INV_BUTTON1
/// (TS 9737-9781). All carry the obj id, slot and component id params.
#[test]
fn inv_slot_obj_iop_and_component_iop_options() {
    let _r = Renderer::new(false);
    let mut c = client();
    side_inv_fixture(&mut c);
    let mut inv = IfType {
        id: 2,
        r#type: ComponentType::TYPE_INV,
        obj_ops: true,
        width: 1,
        height: 1,
        ..Default::default()
    };
    inv.iop[0] = Some("Bank".into());
    c.set_iface(2, inv);
    c.set_iface_mut(
        2,
        IfTypeMut {
            link_obj_type: Some(vec![2]),
            link_obj_number: Some(vec![1]),
            ..IfTypeMut::default()
        },
    );
    if c.cache.objs.len() < 2 {
        Arc::get_mut(&mut c.cache)
            .unwrap()
            .objs
            .resize(2, ObjType::default());
    }
    Arc::get_mut(&mut c.cache).unwrap().objs[1].name = "Rune".into();
    Arc::get_mut(&mut c.cache).unwrap().objs[1].iop[0] = Some("Wield".into());
    Arc::get_mut(&mut c.cache).unwrap().objs[1].iop[3] = Some("Unnote".into());
    c.build_minimenu();
    let actions: Vec<i32> = (0..c.menu_num_entries)
        .map(|i| c.menu_action[i as usize])
        .collect();
    assert!(actions.contains(&MiniMenuAction::OP_HELD1), "obj iop[0]");
    assert!(actions.contains(&MiniMenuAction::OP_HELD4), "obj iop[3]");
    assert!(
        actions.contains(&MiniMenuAction::INV_BUTTON1),
        "component iop[0]"
    );
    let held1 = actions
        .iter()
        .position(|&a| a == MiniMenuAction::OP_HELD1)
        .unwrap();
    assert_eq!(c.menu_option[held1], "Wield @lre@Rune");
    assert_eq!(c.menu_param_a[held1], 1, "obj id");
    assert_eq!(c.menu_param_b[held1], 0, "slot");
    assert_eq!(c.menu_param_c[held1], 2, "component id");
    let inv1 = actions
        .iter()
        .position(|&a| a == MiniMenuAction::INV_BUTTON1)
        .unwrap();
    assert_eq!(c.menu_option[inv1], "Bank @lre@Rune");
}

/// `use_mode`/`target_mode` replace the held ops: Use → USEHELD_ONHELD
/// (skipping the selected slot itself), target with the `0x10` mask bit →
/// TGT_HELD (TS 9684-9701).
#[test]
fn inv_slot_use_and_target_replace_ops() {
    let _r = Renderer::new(false);
    let mut c = client();
    side_inv_fixture(&mut c);
    c.use_mode = 1;
    c.obj_selected_name = "Knife".into();
    c.obj_selected_com_id = 2;
    c.obj_selected_slot = 1; // not the hovered slot 0
    c.build_minimenu();
    let actions: Vec<i32> = (0..c.menu_num_entries)
        .map(|i| c.menu_action[i as usize])
        .collect();
    assert!(
        actions.contains(&MiniMenuAction::USEHELD_ONHELD),
        "Use with"
    );
    assert!(
        !actions.contains(&MiniMenuAction::OP_HELD5),
        "no Drop in use mode"
    );
    assert!(
        !actions.contains(&MiniMenuAction::OP_HELD6),
        "no Examine in use mode"
    );

    c.use_mode = 0;
    c.target_mode = 1;
    c.target_op = "Cast".into();
    c.target_mask = 0x10;
    c.build_minimenu();
    let actions: Vec<i32> = (0..c.menu_num_entries)
        .map(|i| c.menu_action[i as usize])
        .collect();
    assert!(
        actions.contains(&MiniMenuAction::TGT_HELD),
        "target with 0x10 mask"
    );
    assert!(!actions.contains(&MiniMenuAction::OP_HELD6));

    c.target_mask = 0x1; // no 0x10 bit: nothing is pushed for the slot
    c.build_minimenu();
    assert_eq!(
        c.menu_num_entries, 1,
        "no target option without the 0x10 mask bit"
    );
}

/// Overlapping non-inv children: each visible button under the pointer
/// pushes its option — OK→IF_BUTTON (button_text), CLOSE→'Close',
/// TOGGLE/SELECT→button_text, CONTINUE→PAUSE_BUTTON, TARGET→TGT_BUTTON
/// (prefix verb + base) — with the component id in `menu_param_c`
/// (TS 9795-9839).
#[test]
fn non_inv_buttons_push_button_actions() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.side_modal_id = -1;
    c.side_icon[3] = 1;
    c.active_icon = 3;
    let layer = IfType {
        r#type: ComponentType::TYPE_LAYER,
        width: 190,
        height: 261,
        children: Some(vec![2, 3, 4, 5, 6, 7]),
        child_x: Some(vec![0, 0, 0, 0, 0, 0]),
        child_y: Some(vec![0, 0, 0, 0, 0, 0]),
        ..Default::default()
    };
    c.set_iface(1, layer);
    let button = |id: i32, button_type: i32| -> (IfType, IfTypeMut) {
        (
            IfType {
                id,
                r#type: ComponentType::TYPE_RECT,
                width: 50,
                height: 15,
                ..IfType::default()
            },
            IfTypeMut {
                button_type,
                ..IfTypeMut::default()
            },
        )
    };
    let (mut ok, ok_mut) = button(2, ButtonType::BUTTON_OK);
    ok.button_text = "Ok".into();
    c.set_iface(2, ok);
    c.set_iface_mut(2, ok_mut);
    let (close, close_mut) = button(3, ButtonType::BUTTON_CLOSE);
    c.set_iface(3, close);
    c.set_iface_mut(3, close_mut);
    let (mut toggle, toggle_mut) = button(4, ButtonType::BUTTON_TOGGLE);
    toggle.button_text = "Trade".into();
    c.set_iface(4, toggle);
    c.set_iface_mut(4, toggle_mut);
    let (mut select, select_mut) = button(5, ButtonType::BUTTON_SELECT);
    select.button_text = "Deposit".into();
    c.set_iface(5, select);
    c.set_iface_mut(5, select_mut);
    let (mut cont, cont_mut) = button(6, ButtonType::BUTTON_CONTINUE);
    cont.button_text = "Continue".into();
    c.set_iface(6, cont);
    c.set_iface_mut(6, cont_mut);
    let (mut target, target_mut) = button(7, ButtonType::BUTTON_TARGET);
    target.target_verb = "Cast on".into();
    target.target_base = "Tree".into();
    c.set_iface(7, target);
    c.set_iface_mut(7, target_mut);
    c.shell.mouse_x = 553 + 10;
    c.shell.mouse_y = 205 + 10;
    c.build_minimenu();
    let actions: Vec<i32> = (0..c.menu_num_entries)
        .map(|i| c.menu_action[i as usize])
        .collect();
    assert!(actions.contains(&MiniMenuAction::IF_BUTTON));
    assert!(actions.contains(&MiniMenuAction::CLOSE_BUTTON));
    assert!(actions.contains(&MiniMenuAction::TOGGLE_BUTTON));
    assert!(actions.contains(&MiniMenuAction::SELECT_BUTTON));
    assert!(actions.contains(&MiniMenuAction::PAUSE_BUTTON));
    assert!(actions.contains(&MiniMenuAction::TGT_BUTTON));
    let close = actions
        .iter()
        .position(|&a| a == MiniMenuAction::CLOSE_BUTTON)
        .unwrap();
    assert_eq!(c.menu_option[close], "Close");
    assert_eq!(c.menu_param_c[close], 3);
    let target = actions
        .iter()
        .position(|&a| a == MiniMenuAction::TGT_BUTTON)
        .unwrap();
    assert_eq!(
        c.menu_option[target], "Cast @gre@Tree",
        "prefix is the first word of targetVerb"
    );
}

/// Java `addComponentOptions` buttonType 1 has no empty-text gate
/// (`Client.java` 5962-5966). Emote tiles on the player-controls panel
/// (`controls:com_13` etc.) are BUTTON_OK graphics with empty option
/// text; skipping them was a live no-op.
#[test]
fn empty_ok_button_still_fires_if_button() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.side_modal_id = -1;
    c.side_icon[13] = 1;
    c.active_icon = 13;
    let layer = IfType {
        r#type: ComponentType::TYPE_LAYER,
        width: 190,
        height: 261,
        children: Some(vec![2]),
        child_x: Some(vec![0]),
        child_y: Some(vec![0]),
        ..Default::default()
    };
    c.set_iface(1, layer);
    c.set_iface(
        2,
        IfType {
            id: 2,
            r#type: ComponentType::TYPE_GRAPHIC,
            width: 36,
            height: 25,
            ..IfType::default()
        },
    );
    c.set_iface_mut(
        2,
        IfTypeMut {
            button_type: ButtonType::BUTTON_OK,
            ..IfTypeMut::default()
        },
    );
    c.shell.mouse_x = 553 + 10;
    c.shell.mouse_y = 205 + 10;
    c.build_minimenu();
    let actions: Vec<i32> = (0..c.menu_num_entries)
        .map(|i| c.menu_action[i as usize])
        .collect();
    assert!(
        actions.contains(&MiniMenuAction::IF_BUTTON),
        "emote tiles with empty button_text must still send IF_BUTTON"
    );
}

/// `resumed_pause_button` suppresses the CONTINUE option and `target_mode`
/// suppresses the TARGET option (TS 9831-9839).
#[test]
fn paused_and_targeting_suppress_continue_and_target_buttons() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.side_modal_id = -1;
    c.side_icon[3] = 1;
    c.active_icon = 3;
    let layer = IfType {
        r#type: ComponentType::TYPE_LAYER,
        width: 190,
        height: 261,
        children: Some(vec![2, 3]),
        child_x: Some(vec![0, 0]),
        child_y: Some(vec![0, 0]),
        ..Default::default()
    };
    let cont = IfType {
        id: 2,
        r#type: ComponentType::TYPE_RECT,
        width: 50,
        height: 15,
        button_text: "Continue".into(),
        ..Default::default()
    };
    let cont_mut = IfTypeMut {
        button_type: ButtonType::BUTTON_CONTINUE,
        ..Default::default()
    };
    let target = IfType {
        id: 3,
        r#type: ComponentType::TYPE_RECT,
        width: 50,
        height: 15,
        target_verb: "Cast".into(),
        target_base: "Tree".into(),
        ..Default::default()
    };
    let target_mut = IfTypeMut {
        button_type: ButtonType::BUTTON_TARGET,
        ..Default::default()
    };
    c.set_iface(1, layer);
    c.set_iface(2, cont);
    c.set_iface_mut(2, cont_mut);
    c.set_iface(3, target);
    c.set_iface_mut(3, target_mut);
    c.shell.mouse_x = 553 + 10;
    c.shell.mouse_y = 205 + 10;
    c.resumed_pause_button = true;
    c.target_mode = 1;
    c.build_minimenu();
    let actions: Vec<i32> = (0..c.menu_num_entries)
        .map(|i| c.menu_action[i as usize])
        .collect();
    assert!(
        !actions.contains(&MiniMenuAction::PAUSE_BUTTON),
        "paused latches the Continue"
    );
    assert!(
        !actions.contains(&MiniMenuAction::TGT_BUTTON),
        "targeting replaces TGT_BUTTON"
    );
}

/// An in-flight inventory drag returns before seeding Cancel (TS 2515).
#[test]
fn build_minimenu_returns_while_obj_drag_active() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.obj_drag_area = 2;
    c.menu_num_entries = 0;
    c.build_minimenu();
    assert_eq!(c.menu_num_entries, 0);
}

/// The no-chat-modal branch (TS 2556-2560): a staff player hovering a
/// public line gets "Report abuse" (ABUSE_REPORT); a non-staff player gets
/// nothing (friends/ignore options are slice 5).
#[test]
fn chat_region_adds_report_abuse_for_staff() {
    let _r = Renderer::new(false);
    let mut c = client();
    let local = ClientPlayer {
        name: Some("Me".into()),
        ..Default::default()
    };
    c.local_player = Some(local);
    c.staffmodlevel = 1;
    c.add_chat(1, "hello", "Bob");
    c.shell.mouse_x = 200;
    c.shell.mouse_y = 420; // line 0's band: relative 63 in (60, 74]
    c.build_minimenu();
    let actions: Vec<i32> = (0..c.menu_num_entries)
        .map(|i| c.menu_action[i as usize])
        .collect();
    assert!(
        actions.contains(&MiniMenuAction::ABUSE_REPORT),
        "staff report-abuse"
    );
    let abuse = actions
        .iter()
        .position(|&a| a == MiniMenuAction::ABUSE_REPORT)
        .unwrap();
    assert_eq!(c.menu_option[abuse], "Report abuse @whi@Bob");

    c.staffmodlevel = 0;
    c.build_minimenu();
    let actions: Vec<i32> = (0..c.menu_num_entries)
        .map(|i| c.menu_action[i as usize])
        .collect();
    assert!(
        !actions.contains(&MiniMenuAction::ABUSE_REPORT),
        "non-staff has no report abuse"
    );
}

// ---- `mouse_loop`: right-click opens, left-click fires the last entry (Task 4) ----

/// A right click in the viewport opens the minimenu in the viewport
/// (`menu_area` 0) via `open_menu` (TS 8379-8380).
#[test]
fn right_click_viewport_opens_menu() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.shell.mouse_x = 100;
    c.shell.mouse_y = 100;
    c.build_minimenu();
    c.shell.apply_mouse_down(2, 100, 100);
    c.shell.latch_click();
    c.mouse_loop();
    assert!(c.is_menu_open);
    assert_eq!(c.menu_area, 0);
}

/// A left click fires the last menu entry (TS 8375-8376). With no picks
/// and no use/target armed, the last entry is Walk here: WALK arms picking
/// and does not write `out`.
#[test]
fn left_click_fires_last_entry_walk() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.shell.mouse_x = 100;
    c.shell.mouse_y = 100;
    c.build_minimenu();
    let last = c.menu_num_entries - 1;
    assert_eq!(c.menu_action[last as usize], MiniMenuAction::WALK);
    c.shell.apply_mouse_down(1, 100, 100);
    c.shell.latch_click();
    c.mouse_loop();
    // WALK arms picking; does not write out
    assert!(!c.is_menu_open);
}

/// With the menu open, a left click on an option row fires it and closes
/// the menu (TS 8266-8291). The two-entry viewport menu renders bottom-up:
/// row 1 (Walk here) sits at `menu_y + 31`, so a click there arms picking.
#[test]
fn left_click_on_open_menu_row_fires_option_and_closes() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.shell.mouse_x = 100;
    c.shell.mouse_y = 100;
    c.build_minimenu();
    c.shell.apply_mouse_down(2, 100, 100);
    c.shell.latch_click();
    c.mouse_loop();
    assert!(c.is_menu_open);
    // row 1 band: option_y = menu_y + 31, click within option_y - 13 .. + 3
    // (menu_y + 23 lands at shifted click_y menu_y + 19, inside the band)
    let click_y = c.menu_y + 23;
    c.shell.apply_mouse_down(1, 100, click_y);
    c.shell.latch_click();
    c.mouse_loop();
    assert!(!c.is_menu_open);
    assert!(
        c.world.as_deref().unwrap().click,
        "the Walk row fires doAction(WALK)"
    );
}

// ---- Task 5: friends/ignore/PM menu options ----

/// A public line (TS gate: type 1 always counts, type 2 only for friends
/// in chatPublicMode 1) offers Add ignore / Add friend after the staff
/// Report abuse (TS 2687-2698).
#[test]
fn chat_line_adds_friend_and_ignore_for_friend() {
    let _r = Renderer::new(false);
    let mut c = client();
    let local = ClientPlayer {
        name: Some("Me".into()),
        ..Default::default()
    };
    c.local_player = Some(local);
    c.chat_public_mode = 1;
    c.friend_count = 1;
    c.friend_username[0] = "Bob".into();
    c.add_chat(1, "hello", "Bob");
    c.shell.mouse_x = 200;
    c.shell.mouse_y = 420; // line 0's band: relative 63 in (60, 74]
    c.build_minimenu();
    let actions: Vec<i32> = (0..c.menu_num_entries)
        .map(|i| c.menu_action[i as usize])
        .collect();
    assert!(
        actions.contains(&MiniMenuAction::FRIENDLIST_ADD),
        "Add friend"
    );
    assert!(
        actions.contains(&MiniMenuAction::IGNORELIST_ADD),
        "Add ignore"
    );
    let add = actions
        .iter()
        .position(|&a| a == MiniMenuAction::FRIENDLIST_ADD)
        .unwrap();
    assert_eq!(c.menu_option[add], "Add friend @whi@Bob");

    // a non-friend's type-2 line in chatPublicMode 1 counts/hovers nothing
    let _r = Renderer::new(false);
    let mut c2 = client();
    let local = ClientPlayer {
        name: Some("Me".into()),
        ..Default::default()
    };
    c2.local_player = Some(local);
    c2.chat_public_mode = 1;
    c2.friend_count = 1;
    c2.friend_username[0] = "Bob".into();
    c2.add_chat(2, "hello", "Eve");
    c2.shell.mouse_x = 200;
    c2.shell.mouse_y = 420;
    c2.build_minimenu();
    let actions: Vec<i32> = (0..c2.menu_num_entries)
        .map(|i| c2.menu_action[i as usize])
        .collect();
    assert!(
        !actions.contains(&MiniMenuAction::FRIENDLIST_ADD),
        "non-friend has no Add friend"
    );
}

/// A BUTTON_OK with a friend-list client code (1..=200 or 701..=900)
/// pushes Remove/Message via `addSocialOptions` instead of the button text
/// (TS 9799-9807); the ignore range pushes Remove only (TS 9866-9872).
#[test]
fn social_component_ok_override_pushes_remove_and_message() {
    let _r = Renderer::new(false);
    let mut c = client();
    c.friend_count = 1;
    c.friend_username[0] = "Bob".into();
    let layer = IfType {
        r#type: ComponentType::TYPE_LAYER,
        width: 190,
        height: 261,
        children: Some(vec![2]),
        child_x: Some(vec![0]),
        child_y: Some(vec![0]),
        ..Default::default()
    };
    let mut button = IfType {
        id: 2,
        r#type: ComponentType::TYPE_RECT,
        button_text: "OK".into(),
        ..Default::default()
    };
    button.client_code = 1; // CC_FRIENDS_START → friendUsername[0]
    button.width = 50;
    button.height = 15;
    let button_mut = IfTypeMut {
        button_type: ButtonType::BUTTON_OK,
        ..Default::default()
    };
    c.set_iface(1, layer);
    c.set_iface(2, button);
    c.set_iface_mut(2, button_mut);
    c.side_modal_id = -1;
    c.side_icon[3] = 1;
    c.active_icon = 3;
    c.shell.mouse_x = 553 + 10;
    c.shell.mouse_y = 205 + 10;
    c.build_minimenu();
    let actions: Vec<i32> = (0..c.menu_num_entries)
        .map(|i| c.menu_action[i as usize])
        .collect();
    assert!(
        !actions.contains(&MiniMenuAction::IF_BUTTON),
        "override suppresses IF_BUTTON"
    );
    assert!(actions.contains(&MiniMenuAction::FRIENDLIST_DEL), "Remove");
    assert!(
        actions.contains(&MiniMenuAction::MESSAGE_PRIVATE),
        "Message"
    );
    let remove = actions
        .iter()
        .position(|&a| a == MiniMenuAction::FRIENDLIST_DEL)
        .unwrap();
    assert_eq!(c.menu_option[remove], "Remove @whi@Bob");
}

/// A left click whose last menu entry is FRIENDLIST_ADD opens the
/// multi-entry menu instead of firing (TS 8370-8372).
#[test]
fn left_click_add_friend_last_entry_opens_menu() {
    let _r = Renderer::new(false);
    let mut c = client();
    let local = ClientPlayer {
        name: Some("Me".into()),
        ..Default::default()
    };
    c.local_player = Some(local);
    c.chat_public_mode = 1;
    c.friend_count = 1;
    c.friend_username[0] = "Bob".into();
    c.add_chat(1, "hello", "Bob");
    c.shell.mouse_x = 200;
    c.shell.mouse_y = 420;
    c.build_minimenu();
    let last = c.menu_num_entries - 1;
    assert_eq!(
        c.menu_action[last as usize],
        MiniMenuAction::FRIENDLIST_ADD,
        "last entry is Add friend"
    );
    c.shell.apply_mouse_down(1, 200, 420);
    c.shell.latch_click();
    c.mouse_loop();
    assert!(
        c.is_menu_open,
        "the add-friend last entry must open the menu"
    );
}
