use super::*;
use super::{client_with_cache, client_with_revision};
pub(super) fn spinning_loc() -> Placement {
    Placement {
        y: 0,
        typecode: 0x40000000,
        typecode2: 0,
        heights: CornerHeights {
            sw: 0,
            se: 0,
            ne: 0,
            nw: 0,
        },
    }
}

pub(super) fn spinning_scene() -> Client {
    let mut cache = Cache::default();
    cache.seqs.resize_with(2, Default::default);
    let mut client = client_with_cache(cache);
    client.zone_update_x = 8;
    client.zone_update_z = 16;
    client.groundh_mut()[0][12][19] = 100;
    client.groundh_mut()[0][13][19] = 200;
    client.groundh_mut()[0][13][20] = 300;
    client.groundh_mut()[0][12][20] = 400;
    client
        .world
        .as_deref_mut()
        .unwrap()
        .set_wall(0, 12, 19, 1, 2, &spinning_loc());
    let decor = DecorGeometry {
        offset: (0, 0),
        angle: 0,
        wshape: 0,
    };
    client
        .world
        .as_deref_mut()
        .unwrap()
        .set_decor(0, 12, 19, decor, &spinning_loc());
    assert!(client.world.as_deref_mut().unwrap().add_scenery(
        0,
        12,
        19,
        SceneryFootprint::SINGLE_TILE,
        &spinning_loc(),
    ));
    client
        .world
        .as_deref_mut()
        .unwrap()
        .set_ground_decor(0, 12, 19, &spinning_loc());
    client
}

#[test]
fn spinning_loc_animation_applies_java_shapes_angles_heights_and_stamps() {
    let mut client = spinning_scene();
    for (shape, angle) in [(2, 3), (7, 2), (11, 1), (22, 2)] {
        let generation = client.gens.scene;
        let layer = LOC_SHAPE_TO_LAYER[shape as usize];
        let stamp = if layer == LocLayer::GROUND {
            client
                .world
                .as_deref()
                .unwrap()
                .get_scene(0, 12, 19)
                .unwrap()
                .model_stamp
        } else {
            client
                .world
                .as_deref()
                .unwrap()
                .loc_model_stamp(0, 12, 19, layer)
        };
        // Java 8668-8716: BE sequence, +128 shape/angle byte, raw tile.
        let info = ((shape << 2) | angle) as u8;
        let mut packet = Packet::new(vec![0, 1, info.wrapping_add(128), 0x43]);
        client.dispatch_packet_377(142, &mut packet).unwrap();
        let actual = match layer {
            LocLayer::WALL => {
                let wall = client
                    .world
                    .as_deref()
                    .unwrap()
                    .get_wall(0, 12, 19)
                    .unwrap();
                (
                    wall.anim_seq,
                    wall.anim_shape,
                    wall.anim_angle,
                    wall.h_sw,
                    wall.h_se,
                    wall.h_ne,
                    wall.h_nw,
                )
            }
            LocLayer::WALL_DECOR => {
                let decor = client
                    .world
                    .as_deref()
                    .unwrap()
                    .get_decor(0, 12, 19)
                    .unwrap();
                (
                    decor.anim_seq,
                    decor.anim_shape,
                    decor.anim_angle,
                    decor.h_sw,
                    decor.h_se,
                    decor.h_ne,
                    decor.h_nw,
                )
            }
            LocLayer::GROUND => {
                let scene = client
                    .world
                    .as_deref()
                    .unwrap()
                    .get_scene(0, 12, 19)
                    .unwrap();
                (
                    scene.anim_seq,
                    scene.anim_shape,
                    scene.anim_angle,
                    scene.h_sw,
                    scene.h_se,
                    scene.h_ne,
                    scene.h_nw,
                )
            }
            LocLayer::GROUND_DECOR => {
                let decor = client.world.as_deref().unwrap().get_gd(0, 12, 19).unwrap();
                (
                    decor.anim_seq,
                    decor.anim_shape,
                    decor.anim_angle,
                    decor.h_sw,
                    decor.h_se,
                    decor.h_ne,
                    decor.h_nw,
                )
            }
            _ => unreachable!(),
        };
        let expected_shape = match layer {
            LocLayer::WALL_DECOR => 4,
            LocLayer::GROUND => 10,
            _ => shape,
        };
        let expected_angle = if layer == LocLayer::WALL_DECOR {
            0
        } else {
            angle
        };
        assert_eq!(
            actual,
            (1, expected_shape, expected_angle, 100, 200, 300, 400)
        );
        let next_stamp = if layer == LocLayer::GROUND {
            client
                .world
                .as_deref()
                .unwrap()
                .get_scene(0, 12, 19)
                .unwrap()
                .model_stamp
        } else {
            client
                .world
                .as_deref()
                .unwrap()
                .loc_model_stamp(0, 12, 19, layer)
        };
        assert_eq!(next_stamp, stamp.wrapping_add(1));
        assert_eq!(client.gens.scene, generation + 1);
        assert_eq!(packet.pos, 4);
    }
}

fn wall_animation_cache_377() -> Cache {
    let mut cache = Cache::default();
    cache.seqs.resize_with(3, Default::default);
    cache.revision_377 = Some(Box::new(crate::config::CacheRevision377 {
        config: Default::default(),
        interfaces: crate::config::runtime_377::InterfaceFields377 {
            client_code_layers: Default::default(),
            type1_fields: Vec::new(),
            null_string_masks: Vec::new(),
            initial_overlays: Vec::new(),
        },
    }));
    cache
}

fn wall_animation_client_377(placement_shape: i32) -> Client {
    let mut client = client_with_cache(wall_animation_cache_377());
    client.zone_update_x = 8;
    client.zone_update_z = 16;
    client.groundh_mut()[0][12][19] = 100;
    client.groundh_mut()[0][13][19] = 200;
    client.groundh_mut()[0][13][20] = 300;
    client.groundh_mut()[0][12][20] = 400;
    client.world.as_deref_mut().unwrap().set_wall(
        0,
        12,
        19,
        1,
        2,
        &Placement {
            y: 0,
            typecode: 0x40000000,
            typecode2: placement_shape,
            heights: CornerHeights {
                sw: 10,
                se: 20,
                ne: 30,
                nw: 40,
            },
        },
    );
    client
}

#[test]
fn non_l_loc_anim_keeps_original_static_second_wall_heights() {
    let mut client = wall_animation_client_377(crate::dash3d::LocShape::WALL_L);
    client.loop_cycle = 100;
    let mut packet = Packet::new(vec![0, 1, 128, 0x43]);
    client.dispatch_packet_377(142, &mut packet).unwrap();

    let wall = client
        .world
        .as_deref()
        .unwrap()
        .get_wall(0, 12, 19)
        .unwrap();
    assert_eq!(wall.anim_seq, 1);
    assert_eq!(
        wall.wall_model2_state,
        Some(crate::dash3d::wall::WallModel2State {
            sequence: None,
            angle: 1,
            h_sw: 10,
            h_se: 20,
            h_ne: 30,
            h_nw: 40,
            start_cycle: 0,
        }),
        "the original model2 is static and keeps placement heights"
    );
}

#[test]
fn shape2_then_non2_before_render_keeps_prior_second_animation() {
    let mut client = wall_animation_client_377(crate::dash3d::LocShape::WALL_STRAIGHT);
    client.loop_cycle = 100;
    let shape2_angle3 = ((crate::dash3d::LocShape::WALL_L << 2) | 3) as u8;
    let mut first = Packet::new(vec![0, 1, shape2_angle3.wrapping_add(128), 0x43]);
    client.dispatch_packet_377(142, &mut first).unwrap();
    let previous = client
        .world
        .as_deref()
        .unwrap()
        .get_wall(0, 12, 19)
        .unwrap()
        .wall_model2_state
        .expect("shape-2 packet records field1538");
    assert_eq!(
        previous,
        crate::dash3d::wall::WallModel2State {
            sequence: Some(1),
            angle: 0,
            h_sw: 100,
            h_se: 200,
            h_ne: 300,
            h_nw: 400,
            start_cycle: 100,
        }
    );

    client.loop_cycle = 104;
    client.groundh_mut()[0][12][19] = 500;
    client.groundh_mut()[0][13][19] = 600;
    client.groundh_mut()[0][13][20] = 700;
    client.groundh_mut()[0][12][20] = 800;
    let shape0_angle1 = 1u8;
    let mut second = Packet::new(vec![0, 2, shape0_angle1.wrapping_add(128), 0x43]);
    client.dispatch_packet_377(142, &mut second).unwrap();

    let wall = client
        .world
        .as_deref()
        .unwrap()
        .get_wall(0, 12, 19)
        .unwrap();
    assert_eq!((wall.anim_seq, wall.anim_shape, wall.anim_angle), (2, 0, 1));
    assert_eq!(wall.wall_model2_state, Some(previous));

    let mut renderer = crate::render::RenderWorld::new();
    match renderer
        .wall_model2(
            client.world.as_deref().unwrap(),
            &client.cache,
            client.loop_cycle,
            0,
            12,
            19,
        )
        .expect("the render budget admits the fixture")
        .expect("cold resolution reconstructs prior field1538")
    {
        crate::dash3d::SceneModel::LocAnim(anim) => {
            assert_eq!(anim.anim, Some(1));
            assert_eq!((anim.shape, anim.angle), (2, 0));
            assert_eq!(
                (
                    anim.height_sw,
                    anim.height_se,
                    anim.height_ne,
                    anim.height_nw
                ),
                (100, 200, 300, 400)
            );
            assert_eq!(anim.anim_cycle, 99);
        }
        _ => panic!("the retained second wall model must remain animated"),
    }
}

fn legacy_wall_animation_client(revision: ClientRevision) -> Client {
    let mut cache = Cache::default();
    cache.seqs.resize_with(8, Default::default);
    let mut client = client_with_revision(cache, revision);
    client.zone_update_x = 12;
    client.zone_update_z = 19;
    client.loop_cycle = 100;
    client.groundh_mut()[0][12][19] = 100;
    client.groundh_mut()[0][13][19] = 200;
    client.groundh_mut()[0][13][20] = 300;
    client.groundh_mut()[0][12][20] = 400;
    client.world.as_deref_mut().unwrap().set_wall(
        0,
        12,
        19,
        1,
        2,
        &Placement {
            y: 0,
            typecode: 100 << 14,
            typecode2: crate::dash3d::LocShape::WALL_L,
            heights: CornerHeights {
                sw: 10,
                se: 20,
                ne: 30,
                nw: 40,
            },
        },
    );
    client
}

fn dispatch_legacy_wall_loc_anim(
    client: &mut Client,
    revision: ClientRevision,
    shape: i32,
    angle: i32,
    sequence: i32,
) {
    let info = ((shape << 2) | angle) as u8;
    let mut packet = Packet::new(vec![0, info, (sequence >> 8) as u8, sequence as u8]);
    match revision {
        ClientRevision::R274 => {
            client.dispatch_packet(ServerProt::LOC_ANIM, &mut packet);
        }
        ClientRevision::R289 => {
            let _ = client.dispatch_packet_289(ServerProt289::ZONE_LOC_ANIM, &mut packet);
        }
        ClientRevision::R377 => unreachable!("this helper exercises legacy revisions"),
    }
    assert_eq!(packet.pos, 4);
}

fn assert_wall_anim(
    model: Option<&crate::dash3d::SceneModel>,
    sequence: usize,
    shape: i32,
    angle: i32,
    heights: (i32, i32, i32, i32),
    cycle: i32,
) {
    match model {
        Some(crate::dash3d::SceneModel::LocAnim(anim)) => {
            assert_eq!(anim.anim, Some(sequence));
            assert_eq!((anim.shape, anim.angle), (shape, angle));
            assert_eq!(
                (
                    anim.height_sw,
                    anim.height_se,
                    anim.height_ne,
                    anim.height_nw,
                ),
                heights
            );
            assert_eq!(anim.anim_cycle, cycle);
        }
        _ => panic!("wall model must resolve to ClientLocAnim"),
    }
}

pub(super) fn assert_legacy_wall_animation(revision: ClientRevision) {
    let mut client = legacy_wall_animation_client(revision);
    let static_model2 = std::sync::Arc::new(crate::dash3d::model::RenderModel::default());
    let mut renderer = crate::render::RenderWorld::new();
    renderer
        .set_wall_model(
            client.world.as_deref().unwrap(),
            0,
            12,
            19,
            None,
            Some(crate::dash3d::SceneModel::Shared(std::sync::Arc::clone(
                &static_model2,
            ))),
        )
        .expect("wall model fits the render budget");

    dispatch_legacy_wall_loc_anim(
        &mut client,
        revision,
        crate::dash3d::LocShape::WALL_STRAIGHT,
        1,
        4,
    );
    assert_wall_anim(
        renderer
            .wall_model1(
                client.world.as_deref().unwrap(),
                &client.cache,
                client.loop_cycle,
                0,
                12,
                19,
            )
            .expect("wall model resolves within the render budget"),
        4,
        crate::dash3d::LocShape::WALL_STRAIGHT,
        1,
        (100, 200, 300, 400),
        100,
    );
    assert!(
        matches!(
            renderer
            .wall_model2(client.world.as_deref().unwrap(), &client.cache, client.loop_cycle, 0, 12, 19)
            .expect("wall model resolves within the render budget"),
            Some(crate::dash3d::SceneModel::Shared(model))
                if std::sync::Arc::ptr_eq(model, &static_model2)
        ),
        "a non-2 LOC_ANIM must replace only model1"
    );

    client.loop_cycle = 104;
    client.groundh_mut()[0][12][19] = 500;
    client.groundh_mut()[0][13][19] = 600;
    client.groundh_mut()[0][13][20] = 700;
    client.groundh_mut()[0][12][20] = 800;
    dispatch_legacy_wall_loc_anim(&mut client, revision, crate::dash3d::LocShape::WALL_L, 3, 5);
    assert_wall_anim(
        renderer
            .wall_model1(
                client.world.as_deref().unwrap(),
                &client.cache,
                client.loop_cycle,
                0,
                12,
                19,
            )
            .expect("wall model resolves within the render budget"),
        5,
        2,
        7,
        (500, 600, 700, 800),
        104,
    );
    assert_wall_anim(
        renderer
            .wall_model2(
                client.world.as_deref().unwrap(),
                &client.cache,
                client.loop_cycle,
                0,
                12,
                19,
            )
            .expect("wall model resolves within the render budget"),
        5,
        2,
        0,
        (500, 600, 700, 800),
        104,
    );

    client.loop_cycle = 108;
    client.groundh_mut()[0][12][19] = 900;
    client.groundh_mut()[0][13][19] = 1000;
    client.groundh_mut()[0][13][20] = 1100;
    client.groundh_mut()[0][12][20] = 1200;
    dispatch_legacy_wall_loc_anim(
        &mut client,
        revision,
        crate::dash3d::LocShape::WALL_STRAIGHT,
        2,
        6,
    );
    assert_wall_anim(
        renderer
            .wall_model1(
                client.world.as_deref().unwrap(),
                &client.cache,
                client.loop_cycle,
                0,
                12,
                19,
            )
            .expect("wall model resolves within the render budget"),
        6,
        crate::dash3d::LocShape::WALL_STRAIGHT,
        2,
        (900, 1000, 1100, 1200),
        108,
    );
    assert_wall_anim(
        renderer
            .wall_model2(
                client.world.as_deref().unwrap(),
                &client.cache,
                client.loop_cycle,
                0,
                12,
                19,
            )
            .expect("wall model resolves within the render budget"),
        5,
        2,
        0,
        (500, 600, 700, 800),
        104,
    );
}
