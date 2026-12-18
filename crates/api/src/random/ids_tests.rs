use super::{trapped_area, FightEvent, RandomEventIds, RandomKind};

#[test]
fn lamp_and_mime_button_order() {
    for rev in [274, 289, 377] {
        let ids = RandomEventIds::for_revision(rev).unwrap();
        assert_eq!(ids.lamp_obj, 2528);
        assert_eq!(
            (ids.lamp_if_root, ids.lamp_if_first, ids.lamp_if_confirm),
            (2808, 2812, 2831)
        );
        assert_eq!(
            ids.lamp_if_skills,
            [
                "attack",
                "strength",
                "ranged",
                "magic",
                "defence",
                "hitpoints",
                "prayer",
                "agility",
                "herblore",
                "thieving",
                "crafting",
                "runecraft",
                "mining",
                "smithing",
                "fishing",
                "cooking",
                "firemaking",
                "woodcutting",
                "fletching",
            ]
        );
        assert_eq!(ids.mime_if_root, 6543);
        for (answer, seq) in [860, 857, 861, 866, 1130, 1129, 1128, 1131]
            .into_iter()
            .enumerate()
        {
            assert!(ids.mime_emote_by_seq.contains(&(seq, answer)));
            assert_eq!(ids.mime_if_buttons[answer], 6546 + answer as i32);
        }
    }
}

#[test]
fn cube_children_and_shape_colour_matrix() {
    for rev in [274, 289, 377] {
        let ids = RandomEventIds::for_revision(rev).unwrap();
        assert_eq!(ids.strange_box_obj, 3062);
        assert_eq!(ids.cube_if_root, 6554);
        assert_eq!(ids.cube_if_models, [6555, 6557, 6559]);
        assert_eq!(ids.cube_if_question, 6561);
        assert_eq!(ids.cube_if_buttons, [6562, 6563, 6564]);
        for (i, &(obj, shape, colour)) in ids.cube_parts.iter().enumerate() {
            assert_eq!(obj, 3063 + 2 * i as i32);
            assert_eq!(
                shape,
                ["triangle", "square", "circle", "star", "half moon"][i / 3]
            );
            assert_eq!(colour, ["red", "blue", "yellow"][i % 3]);
        }
    }
}

#[test]
fn maze_geometry_and_trapped_squares() {
    for rev in [274, 289, 377] {
        let ids = RandomEventIds::for_revision(rev).unwrap();
        assert_eq!(ids.maze_square, (45, 71));
        assert_eq!(ids.mime_square, (31, 74));
        assert_eq!(ids.maze_shrine, (2911, 4575));
        assert_eq!(ids.maze_shrine_door, (2910, 4576));
        assert_eq!(ids.maze_shrine_size, 3);
        assert_eq!(
            ids.maze_touch_stands,
            [(2910, 4576), (2911, 4576), (2910, 4577)]
        );
        assert_eq!(ids.maze_wall_id, 3626);
        assert_eq!(ids.maze_door_ids, [3628, 3629, 3630, 3631, 3632]);
        assert_eq!(ids.maze_door_directions, [0, 1, 2, 2, 1]);
        assert_eq!(ids.maze_shrine_loc, 3634);
        for (x, z) in ids.maze_touch_stands {
            assert_eq!(trapped_area(x, z, 0), Some(RandomKind::Maze));
        }
        assert_eq!(trapped_area(31 << 6, 74 << 6, 0), Some(RandomKind::Mime));
    }
}

#[test]
fn hostile_types_exclude_whirlpools_and_non_fighters() {
    for rev in [274, 289, 377] {
        let ids = RandomEventIds::for_revision(rev).unwrap();
        assert_eq!(ids, RandomEventIds::DEFAULT);
        assert_eq!(ids.whirlpool_npc_ids, [403, 404, 405, 406]);
        assert_eq!((ids.angry_plant_npc, ids.swarm_npc), (408, 411));
        for npc in 390..=444 {
            let expected = match npc {
                391..=396 => Some(FightEvent::RiverTroll),
                413..=418 => Some(FightEvent::RockGolem),
                419..=424 => Some(FightEvent::Zombie),
                425..=430 => Some(FightEvent::Shade),
                431..=436 => Some(FightEvent::Watchman),
                438..=443 => Some(FightEvent::TreeSpirit),
                _ => None,
            };
            assert_eq!(FightEvent::of_npc_type(npc), expected);
        }
    }
    assert!(RandomEventIds::for_revision(0).is_none());
}
