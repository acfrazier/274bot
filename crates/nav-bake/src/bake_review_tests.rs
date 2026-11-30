use super::*;

#[test]
fn acquisition_outside_attack_mask_starts_pursuit_to_later_attack_tile() {
    use api::line_of_sight::{has_line_of_sight_local, Footprint};

    let mut flags = vec![0u32; 4 * 48 * 48];
    for z in (0..48usize).filter(|z| *z != 30) {
        // Walk-only fence with a one-tile gap. The size-2 hunter cannot
        // cross it, but HuntIterator's player-to-NPC ray can cross it.
        flags[z * 48 + 20] = CollisionFlag::W_E as u32;
        flags[z * 48 + 21] = CollisionFlag::W_W as u32;
    }
    let mut collision = collision_with_flags(48, 48, &[]);
    collision.attach_flags(flags);
    let zone = Zone::npc(
        WorldTile {
            x: 24,
            z: 24,
            level: 0,
        },
        4,
        ZoneClass::Always,
        u16::MAX,
        0,
    );
    let (members, threat) = mobile_acquisition(
        &collision,
        &|x, z| collision.flag(x, z, 0),
        &zone,
        MobileReach {
            size: 2,
            move_radius: 11,
            hunt_range: 2,
            attack_range: 1,
            target_radius: 9,
            ap: false,
            melee: true,
            line_of_sight: true,
            strategy: StepStrategy::Normal,
        },
        0,
    )
    .unwrap();
    let width = (zone.max_x - zone.min_x + 1) as usize;
    let x_tile = WorldTile {
        x: 20,
        z: 24,
        level: 0,
    };
    let t_tile = WorldTile {
        x: 24,
        z: 31,
        level: 0,
    };
    assert!(has_line_of_sight_local(
        &|x, z| Some(collision.flag(x, z, 0) as i32),
        Footprint {
            lx: x_tile.x,
            lz: x_tile.z,
            size: 1
        },
        Footprint {
            lx: 21,
            lz: 24,
            size: 1
        },
    ));
    assert!(!threat_bit(&threat, x_tile.x, x_tile.z));
    assert!(
        members[(x_tile.z - zone.min_z) as usize * width + (x_tile.x - zone.min_x) as usize],
        "X remains an acquisition tile"
    );
    assert!(
        t_tile.z > zone.max_z,
        "T is outside the acquisition rectangle"
    );
    assert!(threat_bit(&threat, t_tile.x, t_tile.z));

    let mut carves = Vec::new();
    append_mobile_reach_carves(&zone, &members, 0, &mut carves).unwrap();
    let table = ZoneTable::from_parts(
        vec![zone],
        vec![ZoneKind::new("hunter", "Hunter", 1, 1, false, false)],
        vec![],
        carves,
        vec![],
        collision.origin,
        48,
        48,
        &nav_planner::transport::WildernessRules::default(),
    )
    .unwrap()
    .with_threat_envelopes(vec![threat])
    .unwrap();
    assert_eq!(table.at(x_tile).collect::<Vec<_>>(), vec![0]);
    assert_eq!(table.at(t_tile).count(), 0);
    assert_eq!(table.threat_contains(0, x_tile), Some(false));
    assert_eq!(table.threat_contains(0, t_tile), Some(true));
}

#[test]
fn area_quest_and_unpacked_diagonal_doors_keep_conservative_mobile_reach_in_both_states() {
    for config in [
        "areas/area_example/configs/doors.loc",
        "quests/quest_example/configs/doors.loc",
        "_unpack/225/doors.loc",
    ] {
        for shape in [1, 2, 3, 9] {
            for placed in [200, 201] {
                let content = SyntheticHunterContent::new(4, false, false);
                content.write(
                    &format!("scripts/{config}"),
                    "[loc_200]\nop1=Open\nparam=next_loc_stage,loc_201\n[loc_201]\nop1=Close\n",
                );
                content.write("maps/m44_56.jm2", &format!(
                    "==== MAP ====\n==== LOC ====\n0 35 14: {placed} {shape} 1\n==== NPC ====\n0 35 14: 1101\n"
                ));
                let mut collision = collision_with_flags(64, 64, &[]);
                collision.origin = WorldTile {
                    x: 2819,
                    z: 3566,
                    level: 0,
                };
                let mut flags = vec![0u32; 4 * 64 * 64];
                for x in 0..64 {
                    flags[32 * 64 + x] = (CollisionFlag::W_N | CollisionFlag::V_N) as u32;
                    flags[33 * 64 + x] = (CollisionFlag::W_S | CollisionFlag::V_S) as u32;
                }
                collision.attach_flags(flags);
                let target = WorldTile {
                    x: 2851,
                    z: 3600,
                    level: 0,
                };
                let derived = derive_synthetic_hunter_zones(&content, &collision);
                let index = synthetic_thrower_zone_index(&derived.table);
                assert!(
                    derived.table.at(target).any(|row| row == index as u16),
                    "{config} shape {shape}, state {placed} must not carve acquisition"
                );
                assert_eq!(
                    derived.table.threat_contains(index as u16, target),
                    Some(true),
                    "{config} shape {shape}, state {placed} must not carve pursuit"
                );
            }
        }
    }
}

#[test]
fn same_collision_openable_scenery_does_not_replace_the_hunter_mask() {
    for size in ["", "width=2\nlength=2\n"] {
        for placed in [200, 201] {
            let content = SyntheticHunterContent::new(4, false, false);
            let collision = collision_with_scenery_ridge();
            let baseline = derive_synthetic_hunter_zones(&content, &collision);
            let index = synthetic_thrower_zone_index(&baseline.table) as u16;
            assert_eq!(
                baseline.table.threat_contains(
                    index,
                    WorldTile {
                        x: 2845,
                        z: 3598,
                        level: 0
                    }
                ),
                Some(false),
                "the fixture must distinguish carved reach from a full square"
            );
            content.write(
                "pack/loc.pack",
                "200=container_closed\n201=container_open\n",
            );
            content.write(
                "scripts/general/configs/containers.loc",
                &format!(
                    "[container_closed]\n{size}op1=Open\ncategory=container_closed\nparam=other,container_open\n\
                     [container_open]\n{size}op1=Close\ncategory=container_open\nparam=other,container_closed\n"
                ),
            );
            content.write(
                "scripts/general/scripts/containers.rs2",
                "[oploc1,_container_closed]\n~change_container(loc_param(other));\n\
                 [oploc1,_container_open]\n~change_container(loc_param(other));\n\
                 [proc,change_container](loc $other)\nloc_change($other, 300);\n",
            );
            content.write(
                "maps/m44_56.jm2",
                &format!(
                    "==== MAP ====\n==== LOC ====\n0 35 14: {placed} 10 1\n==== NPC ====\n0 35 14: 1101\n"
                ),
            );
            let derived = derive_synthetic_hunter_zones(&content, &collision);
            let index = synthetic_thrower_zone_index(&derived.table) as u16;
            for z in 3575..=3620 {
                for x in 2828..=2875 {
                    let tile = WorldTile { x, z, level: 0 };
                    assert_eq!(
                        derived.table.threat_contains(index, tile),
                        baseline.table.threat_contains(index, tile),
                        "same-collision scenery size {size:?}, state {placed}, tile {tile:?}"
                    );
                    assert_eq!(
                        derived.table.at(tile).any(|row| row == index),
                        baseline.table.at(tile).any(|row| row == index),
                        "same-collision scenery must retain acquisition carves"
                    );
                }
            }
        }
    }
}

#[test]
fn temporary_proc_outputs_do_not_make_permanent_wall_placements_movable() {
    let content = SyntheticHunterContent::new(4, false, false);
    let collision = collision_with_scenery_ridge();
    let baseline = derive_synthetic_hunter_zones(&content, &collision);
    content.write(
        "scripts/areas/configs/leaves.loc",
        "[loc_200]\nop1=Open\nparam=next_loc_stage,loc_201\n\
         [loc_201]\nop1=Close\n[loc_202]\n",
    );
    content.write(
        "scripts/areas/scripts/leaves.rs2",
        "[oploc1,loc_200]\nloc_del(3);\n\
         loc_add(loc_coord, loc_202, loc_angle, loc_shape, 3);\n\
         loc_add(movecoord(loc_coord, 1, 0, 0), loc_201, 1, loc_shape, 3);\n",
    );
    content.write(
        "maps/m44_56.jm2",
        "==== MAP ====\n==== LOC ====\n0 35 14: 202 9 1\n==== NPC ====\n0 35 14: 1101\n",
    );
    let derived = derive_synthetic_hunter_zones(&content, &collision);
    assert_eq!(derived.table, baseline.table);
}

#[test]
fn scenery_with_a_content_collision_change_keeps_conservative_hunter_reach() {
    for (open_fields, operation) in [
        (
            "blockwalk=no\n",
            "~replace_leaf(loc_param(next_loc_stage));",
        ),
        (
            "blockrange=no\n",
            "~replace_leaf(loc_param(next_loc_stage));",
        ),
        ("width=2\n", "~replace_leaf(loc_param(next_loc_stage));"),
        ("length=2\n", "~replace_leaf(loc_param(next_loc_stage));"),
        (
            "breakroutefinding=yes\n",
            "~replace_leaf(loc_param(next_loc_stage));",
        ),
        ("", "~remove_leaf;"),
        (
            "",
            "loc_add(loc_coord, loc_201, loc_angle, wall_diagonal, 300);",
        ),
    ] {
        for placed in [200, 201] {
            let content = SyntheticHunterContent::new(4, false, false);
            content.write(
                "scripts/quests/configs/leaves.loc",
                &format!(
                    "[loc_200]\nop1=Open\nparam=next_loc_stage,loc_201\n\
                     [loc_201]\nop1=Close\n{open_fields}"
                ),
            );
            content.write(
                "scripts/quests/scripts/leaves.rs2",
                &format!(
                    "[oploc1,loc_200]\n{operation}\n\
                     [proc,replace_leaf](loc $other)\n~replace_leaf_inner($other);\n\
                     [proc,replace_leaf_inner](loc $other)\nloc_change($other, 300);\n\
                     [proc,remove_leaf]\nloc_del(300);\n"
                ),
            );
            content.write(
                "maps/m44_56.jm2",
                &format!(
                    "==== MAP ====\n==== LOC ====\n0 35 14: {placed} 10 1\n==== NPC ====\n0 35 14: 1101\n"
                ),
            );
            let derived = derive_synthetic_hunter_zones(&content, &collision_with_scenery_ridge());
            let index = synthetic_thrower_zone_index(&derived.table) as u16;
            let behind_ridge = WorldTile {
                x: 2845,
                z: 3598,
                level: 0,
            };
            assert_eq!(
                derived.table.threat_contains(index, behind_ridge),
                Some(true),
                "collision change {open_fields:?}, {operation}, state {placed}"
            );
        }
    }
}

fn threat_behind_ridge_with_container(
    leaves: &str,
    handlers: &str,
    placed: i32,
) -> (Option<bool>, Option<bool>) {
    let content = SyntheticHunterContent::new(4, false, false);
    let collision = collision_with_scenery_ridge();
    let baseline = derive_synthetic_hunter_zones(&content, &collision);
    content.write("scripts/quests/configs/leaves.loc", leaves);
    content.write("scripts/quests/scripts/leaves.rs2", handlers);
    content.write(
        "maps/m44_56.jm2",
        &format!(
            "==== MAP ====\n==== LOC ====\n0 35 14: {placed} 10 1\n==== NPC ====\n0 35 14: 1101\n"
        ),
    );
    let derived = derive_synthetic_hunter_zones(&content, &collision);
    let behind_ridge = WorldTile {
        x: 2845,
        z: 3598,
        level: 0,
    };
    (
        baseline.table.threat_contains(
            synthetic_thrower_zone_index(&baseline.table) as u16,
            behind_ridge,
        ),
        derived.table.threat_contains(
            synthetic_thrower_zone_index(&derived.table) as u16,
            behind_ridge,
        ),
    )
}

#[test]
fn an_unresolved_state_target_counts_as_a_collision_change() {
    for placed in [200, 201] {
        let (baseline, derived) = threat_behind_ridge_with_container(
            "[loc_200]\nop1=Open\n[loc_201]\nop1=Close\n",
            "[oploc1,loc_200]\nloc_change(not_a_loc, 300);\n\
             [oploc1,loc_201]\nloc_change(not_a_loc, 300);\n",
            placed,
        );
        assert_eq!(baseline, Some(false), "the fixture must carve the ridge");
        assert_eq!(derived, Some(true), "state {placed}");
    }
}

#[test]
fn label_jumps_bind_the_label_arguments_to_the_state_target() {
    for (counterpart_fields, expected) in [("", Some(false)), ("width=2\n", Some(true))] {
        for placed in [200, 201] {
            let (baseline, derived) = threat_behind_ridge_with_container(
                &format!("[loc_200]\nop1=Open\n[loc_201]\nop1=Close\n{counterpart_fields}"),
                "[oploc1,loc_200] @swap_leaf(loc_201, 5);\n\
                 [label,swap_leaf](loc $other, int $start)\nloc_change($other, 300);\n",
                placed,
            );
            assert_eq!(baseline, Some(false), "the fixture must carve the ridge");
            assert_eq!(
                derived, expected,
                "counterpart {counterpart_fields:?}, state {placed}"
            );
        }
    }
}

#[test]
fn stationary_ranged_hunters_do_not_treat_open_door_leaves_as_permanent_cover() {
    for config in [
        "areas/area_example/configs/doors.loc",
        "quests/quest_example/configs/doors.loc",
        "_unpack/225/doors.loc",
    ] {
        for shape in [0, 1, 2, 3, 9] {
            for placed in [200, 201] {
                let content = SyntheticHunterContent::new(0, true, false);
                content.write(
                    &format!("scripts/{config}"),
                    "[loc_200]\nop1=Open\nparam=next_loc_stage,loc_201\n[loc_201]\nop1=Close\n",
                );
                content.write("maps/m44_56.jm2", &format!(
                    "==== MAP ====\n==== LOC ====\n0 35 14: {placed} {shape} 1\n==== NPC ====\n0 35 14: 1101\n"
                ));
                let mut collision = collision_with_flags(64, 64, &[]);
                collision.origin = WorldTile {
                    x: 2819,
                    z: 3566,
                    level: 0,
                };
                let mut flags = vec![0u32; 4 * 64 * 64];
                for x in 0..64 {
                    flags[32 * 64 + x] = (CollisionFlag::W_N | CollisionFlag::V_N) as u32;
                    flags[33 * 64 + x] = (CollisionFlag::W_S | CollisionFlag::V_S) as u32;
                }
                collision.attach_flags(flags);
                let target = WorldTile {
                    x: 2851,
                    z: 3600,
                    level: 0,
                };
                let derived = derive_synthetic_hunter_zones(&content, &collision);
                let index = synthetic_thrower_zone_index(&derived.table);
                assert!(
                    derived.table.at(target).any(|row| row == index as u16),
                    "{config} shape {shape}, state {placed} must not carve stationary ranged reach"
                );
            }
        }
    }
}

#[test]
fn stationary_melee_hunters_keep_attack_neighbours_across_movable_door_shapes() {
    for config in [
        "areas/area_example/configs/doors.loc",
        "quests/quest_example/configs/doors.loc",
        "_unpack/225/doors.loc",
    ] {
        for shape in [0, 1, 2, 3, 9] {
            for placed in [200, 201] {
                let content = SyntheticHunterContent::new(0, true, false);
                content.write("scripts/configs/hunters.hunt",
                    "[aggressive_ranged]\ntype=player\ncheck_nottoostrong=off\nfind_newmode=opplayer2\n\
                     [support]\ntype=player\ncheck_nottoostrong=off\nfind_newmode=opplayer2\n");
                content.write(
                    &format!("scripts/{config}"),
                    "[loc_200]\nop1=Open\nparam=next_loc_stage,loc_201\n[loc_201]\nop1=Close\n",
                );
                content.write("maps/m44_56.jm2", &format!(
                    "==== MAP ====\n==== LOC ====\n0 35 14: {placed} {shape} 1\n==== NPC ====\n0 35 14: 1101\n"
                ));
                let mut collision = collision_with_flags(64, 64, &[]);
                collision.origin = WorldTile {
                    x: 2819,
                    z: 3566,
                    level: 0,
                };
                let mut flags = vec![0u32; 4 * 64 * 64];
                flags[32 * 64 + 32] = (CollisionFlag::W_N | CollisionFlag::V_N) as u32;
                flags[33 * 64 + 32] = (CollisionFlag::W_S | CollisionFlag::V_S) as u32;
                collision.attach_flags(flags);
                let target = WorldTile {
                    x: 2851,
                    z: 3599,
                    level: 0,
                };
                let derived = derive_synthetic_hunter_zones(&content, &collision);
                let index = synthetic_thrower_zone_index(&derived.table);
                assert!(
                    derived.table.at(target).any(|row| row == index as u16),
                    "{config} shape {shape}, state {placed} must not carve stationary melee reach"
                );
            }
        }
    }
}

#[test]
fn stationary_mixed_styles_keep_melee_contact_without_removing_far_projectile_occlusion() {
    for initial_mode in ["opplayer2", "applayer2"] {
        for attack_range in [0, 8] {
            let content = SyntheticHunterContent::new(0, true, false);
            content.write("scripts/configs/hunters.npc", &format!(
                "[thrower]\nhuntmode=aggressive_ranged\nhuntrange=8\nwanderrange=0\nmaxrange=20\nattackrange={attack_range}\nmoverestrict=nomove\n\
                 [white_wolf]\nhuntmode=support\nhuntrange=1\nwanderrange=0\nmaxrange=1\n\
                 [draynor_guard]\nhuntmode=support\nhuntrange=1\nwanderrange=0\nmaxrange=1\n"
            ));
            content.write("scripts/configs/hunters.hunt", &format!(
                "[aggressive_ranged]\ntype=player\ncheck_nottoostrong=off\nfind_newmode={initial_mode}\ncheck_vis=lineofsight\n\
                 [support]\ntype=player\ncheck_nottoostrong=off\nfind_newmode=opplayer2\n"
            ));
            content.write(
                "scripts/areas/styles.rs2",
                "[ai_opplayer2,thrower]\nnpc_setmode(applayer2);\n\
                 [ai_applayer2,thrower]\nnpc_setmode(opplayer2);\n",
            );
            let mut collision = collision_with_flags(64, 64, &[]);
            collision.origin = WorldTile {
                x: 2819,
                z: 3566,
                level: 0,
            };
            let mut flags = vec![0u32; 4 * 64 * 64];
            for x in 0..64 {
                flags[32 * 64 + x] = CollisionFlag::V_N as u32;
                flags[33 * 64 + x] = CollisionFlag::V_S as u32;
            }
            collision.attach_flags(flags);
            let derived = derive_synthetic_hunter_zones(&content, &collision);
            let index = synthetic_thrower_zone_index(&derived.table);
            let contact = WorldTile {
                x: 2851,
                z: 3599,
                level: 0,
            };
            let far = WorldTile {
                x: 2851,
                z: 3600,
                level: 0,
            };
            assert!(derived.table.at(contact).any(|row| row == index as u16),
                "{initial_mode}, range {attack_range}: a projectile-only wall cannot remove melee contact");
            assert!(!derived.table.at(far).any(|row| row == index as u16),
                "{initial_mode}, range {attack_range}: retain permanent projectile occlusion beyond contact");
        }
    }
}
