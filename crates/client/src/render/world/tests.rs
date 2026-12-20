#[cfg(test)]
use super::types::TileModels;
use super::{
    capture_model_face, clip_near_intersection, clip_near_plane, fill_trace, sprite_farther_than,
    ClipVertex, FillEvent, FillKind, GpuVertex, ModelContext, RenderWorld, SceneCaptureScope,
    SceneEye, SceneMesh, SpriteRank, TakenCapture,
};
#[cfg(test)]
use crate::config::{Cache, CornerHeights};
#[cfg(test)]
use crate::core::world::World;
#[cfg(test)]
use crate::dash3d::model::RenderModel;
use crate::dash3d::{ClientLocAnim, LocAnimStart, LocLayer, LocShape, Model, SceneModel};
#[cfg(test)]
use crate::graphics::{Pix2D, Pix3D, Pix3DDraw};
#[cfg(test)]
use crate::render::budget::{RenderBudget, RenderLimit, RenderResource};

#[cfg(test)]
mod compact_vertex_tests {
    use super::{capture_model_face, GpuVertex, SceneMesh};
    use crate::dash3d::Model;
    use crate::graphics::Pix3DDraw;
    use crate::render::budget::{RenderLimit, RenderResource};

    #[test]
    fn every_coordinate_uv_and_shade_halfword_round_trips_losslessly() {
        for bits in 0..=u16::MAX {
            let signed = i32::from(bits as i16);
            let opposite = i32::from(!bits as i16);
            let vertex = GpuVertex::textured(
                [signed, opposite, signed],
                [
                    u32::from(bits) | 0xabcd_0000,
                    u32::from(!bits) | 0x1234_0000,
                ],
                i32::from(bits) | 0x7654_0000,
                0x95,
                50,
            )
            .unwrap();
            assert_eq!(vertex.position(), [signed, opposite, signed]);
            assert_eq!(vertex.texture_uv(), [bits as i16, !bits as i16]);
            assert_eq!(vertex.shade(), bits);
            assert_eq!(vertex.alpha(), 0x95);
            assert_eq!(vertex.texture_id_plus_one(), 50);
            assert!(!vertex.polygon_hclip());
            // These are the four words and signed shifts used by WGSL.
            let words: &[u32] = bytemuck::cast_slice(std::slice::from_ref(&vertex));
            let low = |word: u32| (word << 16) as i32 >> 16;
            let high = |word: u32| word as i32 >> 16;
            assert_eq!(
                [low(words[0]), high(words[0]), low(words[1])],
                vertex.position()
            );
            assert_eq!(words[1] >> 16, u32::from(bits));
            assert_eq!([low(words[2]), high(words[2])], [signed, opposite]);
            assert_eq!(words[3], 0x3295);
        }
    }

    #[test]
    fn every_alpha_texture_and_polygon_flag_combination_is_independent() {
        for alpha in 0..=u8::MAX {
            for texture in 0..=50 {
                for hclip in [false, true] {
                    let mut vertex = GpuVertex::textured(
                        [-32768, 32767, -1],
                        [0x8000, 0x7fff],
                        0xbeef,
                        alpha,
                        texture,
                    )
                    .unwrap();
                    if hclip {
                        vertex.attributes |= GpuVertex::POLYGON_HCLIP;
                    }
                    assert_eq!(vertex.position(), [-32768, 32767, -1]);
                    assert_eq!(vertex.texture_uv(), [-32768, 32767]);
                    assert_eq!(vertex.shade(), 0xbeef);
                    assert_eq!(vertex.alpha(), alpha);
                    assert_eq!(u32::from(vertex.texture_id_plus_one()), texture);
                    assert_eq!(vertex.polygon_hclip(), hclip);
                    assert_eq!(vertex.attributes & !0x7fff, 0);
                }
            }
        }
    }

    #[test]
    fn flat_vertices_keep_shade_wrapping_without_texture_or_clip_bits() {
        for shade in [i32::MIN, -65537, -1, 0, 65535, 65536, i32::MAX] {
            let vertex = GpuVertex::new(-32768, 0, 32767, shade, 255).unwrap();
            assert_eq!(vertex.position(), [-32768, 0, 32767]);
            assert_eq!(vertex.shade(), shade as u16);
            assert_eq!(vertex.alpha(), 255);
            assert_eq!(vertex.texture_id_plus_one(), 0);
            assert_eq!(vertex.texture_uv(), [0, 0]);
            assert!(!vertex.polygon_hclip());
        }
    }

    #[test]
    fn out_of_range_coordinates_return_bounded_faults_on_every_axis() {
        let values = [i32::MIN, -32769, -32768, -1, 0, 32767, 32768, i32::MAX];
        for (axis, axis_name) in ["x", "y", "z"].into_iter().enumerate() {
            for value in values {
                let mut position = [0, 0, 50];
                position[axis] = value;
                let result = GpuVertex::textured(position, [0, 0], 0, 255, 0);
                if i16::try_from(value).is_ok() {
                    assert_eq!(
                        result.unwrap().position(),
                        position,
                        "{axis_name}={value} should fit"
                    );
                } else {
                    let error = match result {
                        Err(error) => error,
                        Ok(_) => panic!("{axis_name}={value} must not wrap into a vertex"),
                    };
                    let maximum = if value < 0 {
                        i16::MIN.unsigned_abs() as usize
                    } else {
                        i16::MAX as usize
                    };
                    assert_eq!(
                        error,
                        RenderLimit::new(
                            RenderResource::VertexCoordinates,
                            value.unsigned_abs() as usize,
                            maximum,
                        ),
                        "{axis_name}={value}"
                    );
                }
            }
        }
    }

    #[test]
    fn rejected_textured_face_does_not_append_a_partial_triangle() {
        let model = Model {
            num_faces: 1,
            face_colour_a: Some(vec![1]),
            face_colour_b: Some(vec![2]),
            face_colour_c: Some(vec![3]),
            face_render_type: Some(vec![2]),
            face_colour: Some(vec![7]),
            ..Model::default()
        };

        let original = [
            GpuVertex::new(1, 2, 100, 11, 255).unwrap(),
            GpuVertex::new(3, 4, 100, 12, 255).unwrap(),
            GpuVertex::new(5, 6, 100, 13, 255).unwrap(),
        ];
        let mut mesh = SceneMesh::default();
        mesh.push(original[0], original[1], original[2]).unwrap();
        let mut pix = Pix3DDraw::default();
        pix.capture = Some(mesh);

        let error = capture_model_face(
            &model,
            0,
            [0, 1, 2],
            [(32768, 0, 100), (0, 1, 100), (1, 0, 100)],
            &mut pix,
        )
        .expect_err("unrepresentable camera-space position must refuse the face");
        assert_eq!(
            error,
            RenderLimit::new(RenderResource::VertexCoordinates, 32768, 32767)
        );
        let fault = crate::render::backend::RenderFault::Budget(error);
        assert_eq!(
            fault.to_string(),
            "compact vertex coordinate magnitude 32768 exceeds signed 16-bit bound 32767"
        );

        let captured = pix.capture.as_ref().expect("capture mesh remains bound");
        assert_eq!(captured.vertices().len(), original.len());
        for (vertex, expected) in captured.vertices().iter().zip(original) {
            assert_eq!(vertex.position(), expected.position());
        }
    }

    #[test]
    #[cfg(debug_assertions)]
    fn out_of_range_texture_ids_keep_the_existing_debug_assertion() {
        assert!(
            std::panic::catch_unwind(|| GpuVertex::textured([0, 0, 50], [0, 0], 0, 255, 51))
                .is_err()
        );
    }
}

#[cfg(test)]
mod near_plane_tests {
    use super::{clip_near_intersection, clip_near_plane, ClipVertex};

    fn v(x: i32, y: i32, z: i32) -> ClipVertex {
        ClipVertex {
            x,
            y,
            z,
            shade: 0,
            u: 0,
            v: 0,
        }
    }

    fn clip(verts: [ClipVertex; 3]) -> ([ClipVertex; 4], usize) {
        let mut clipped = [verts[0]; 4];
        let len = clip_near_plane(verts, &mut clipped);
        (clipped, len)
    }

    /// A triangle with one vertex behind the near plane: the clipped output
    /// must match `render3_z_clip`'s A/B/C order — the winding test and the
    /// triangle fan consume it, so the order is load-bearing.
    #[test]
    fn a_behind_clips_in_abc_order() {
        // A behind, B and C in front.
        let (clipped, len) = clip([v(0, 0, 10), v(10, 0, 100), v(0, 10, 100)]);
        let clipped = &clipped[..len];
        assert_eq!(clipped.len(), 4, "one-behind clips to a quad");
        // render3_z_clip order: clip(A→C), clip(A→B), B, C.
        assert_eq!(clipped[0].z, 50);
        assert_eq!(clipped[1].z, 50);
        assert_eq!(clipped[2].z, 100);
        assert_eq!(clipped[3].z, 100);
        // The two intersections are distinct: on edge A→C and edge A→B.
        let (i_ac, i_ab) = (clipped[0], clipped[1]);
        assert!(
            i_ab.x > 0 && i_ab.y == 0,
            "A→B intersection lies on y=0, x>0"
        );
        assert!(
            i_ac.x == 0 && i_ac.y > 0,
            "A→C intersection lies on x=0, y>0"
        );
    }

    #[test]
    fn two_behind_clips_to_a_triangle() {
        let (clipped, len) = clip([v(0, 0, 10), v(10, 0, 10), v(0, 10, 100)]);
        let clipped = &clipped[..len];
        assert_eq!(clipped.len(), 3, "two-behind clips to a triangle");
        assert!(clipped.iter().all(|p| p.z >= 50));
    }

    #[test]
    fn all_behind_clips_to_nothing() {
        let (_, len) = clip([v(0, 0, 10), v(10, 0, 10), v(0, 10, 10)]);
        assert_eq!(len, 0, "a fully-behind triangle is invisible");
    }

    #[test]
    fn intersection_lands_on_the_near_plane_with_interpolated_xy() {
        let p = clip_near_intersection(v(100, 0, 100), v(0, 0, 0));
        assert_eq!(p.z, 50);
        assert_eq!(p.x, 50, "half-way between x=0 and x=100");
        assert_eq!(p.y, 0);
    }
}
#[cfg(test)]
mod fill_java_order_tests {
    use super::{
        fill_trace, sprite_farther_than, FillEvent, FillKind, ModelContext, RenderWorld, SceneEye,
        SpriteRank,
    };
    use crate::config::{Cache, CornerHeights};
    use crate::core::build::{Placement, SceneryFootprint};
    use crate::core::World;
    use crate::dash3d::{GroundStamp, Model, SceneModel, TerrainOverlayShape};
    use crate::graphics::{Pix2D, Pix3D, Pix3DDraw, PixMap};

    #[test]
    fn occlusion_cache_belongs_to_the_head_and_reuses_its_allocation() {
        let mut world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        let cache = Cache::default();
        let eye = SceneEye {
            x: 64,
            y: 0,
            z: 64,
            max_level: 0,
            yaw: 0,
            pitch: 128,
        };
        let mut head = RenderWorld::new();
        assert!(head.occlusion_cycle.is_empty());
        head.prepare_scene(&mut world, &cache, 0, eye).unwrap();
        assert_eq!(head.occlusion_cycle.len(), 25);
        let allocation = head.occlusion_cycle.as_ptr();
        let capacity = head.occlusion_cycle.capacity();
        assert!(!head.ground_occluded(&mut world, 0, 0, 0));
        assert_eq!(head.occ_cycle(&world, 0, 0, 0), -head.cycle_no);
        let mut fresh = RenderWorld::new();
        fresh.prepare_scene(&mut world, &cache, 0, eye).unwrap();
        assert_eq!(fresh.occ_cycle(&world, 0, 0, 0), 0);
        assert_ne!(fresh.occlusion_cycle.as_ptr(), allocation);
        world.reset_map();
        head.prepare_scene(&mut world, &cache, 0, eye).unwrap();
        assert_eq!(head.occlusion_cycle.as_ptr(), allocation);
        assert_eq!(head.occlusion_cycle.capacity(), capacity);
        assert!(!head.ground_occluded(&mut world, 0, 0, 0));
        assert_eq!(head.occ_cycle(&world, 0, 0, 0), -head.cycle_no);
        let mut larger = World::new(vec![vec![vec![0; 6]; 6]; 2], 5, 2, 5);
        head.prepare_scene(&mut larger, &cache, 0, eye).unwrap();
        assert_eq!(head.occlusion_cycle.len(), 72);
        assert!(head.occlusion_cycle.iter().all(|&stamp| stamp == 0));
    }
    const SHADE: i32 = 200 * 128 + 100;
    const SOUTH_SHADE: i32 = 40 * 128 + 80;
    const NORTH_SHADE: i32 = 90 * 128 + 40;
    const WALL_SHADE: i32 = 70 * 128 + 30;

    fn game_distance_table() -> [i32; 9] {
        let mut distance = [0i32; 9];
        for (x, slot) in distance.iter_mut().enumerate() {
            let angle = x as i32 * 32 + 128 + 15;
            let offset = angle * 3 + 600;
            let sin = Pix3D::sin_table()[angle as usize];
            *slot = (offset * sin) >> 16;
        }
        distance
    }

    fn ns_box_model() -> Model {
        let mut model = Model {
            num_points: 8,
            point_x: Some(vec![-128, 128, 128, -128, -128, 128, 128, -128]),
            point_y: Some(vec![0, 0, -200, -200, 0, 0, -200, -200]),
            point_z: Some(vec![-128, -128, -128, -128, 128, 128, 128, 128]),
            num_faces: 4,
            face_vertex_a: Some(vec![0, 0, 4, 4]),
            face_vertex_b: Some(vec![1, 2, 6, 7]),
            face_vertex_c: Some(vec![2, 3, 5, 6]),
            face_colour: Some(vec![SOUTH_SHADE, SOUTH_SHADE, NORTH_SHADE, NORTH_SHADE]),
            ..Model::default()
        };
        model.calculate_normals(64, 768, -50, -10, -50, false);
        model.face_colour_a = Some(vec![SOUTH_SHADE, SOUTH_SHADE, NORTH_SHADE, NORTH_SHADE]);
        model.face_colour_b = Some(vec![SOUTH_SHADE, SOUTH_SHADE, NORTH_SHADE, NORTH_SHADE]);
        model.face_colour_c = Some(vec![SOUTH_SHADE, SOUTH_SHADE, NORTH_SHADE, NORTH_SHADE]);
        model
    }

    fn corner_wall_model() -> Model {
        let mut model = Model {
            num_points: 4,
            point_x: Some(vec![-60, 60, 60, -60]),
            point_y: Some(vec![0, 0, -180, -180]),
            point_z: Some(vec![0, 0, 0, 0]),
            num_faces: 2,
            face_vertex_a: Some(vec![0, 0]),
            face_vertex_b: Some(vec![1, 2]),
            face_vertex_c: Some(vec![2, 3]),
            face_colour_a: Some(vec![WALL_SHADE, WALL_SHADE]),
            face_colour_b: Some(vec![WALL_SHADE, WALL_SHADE]),
            face_colour_c: Some(vec![WALL_SHADE, WALL_SHADE]),
            ..Model::default()
        };
        model.calc_bounding_cylinder();
        model
    }

    fn set_flat_ground(world: &mut World, x: i32, z: i32) {
        world.set_ground(
            0,
            x,
            z,
            GroundStamp {
                shape: TerrainOverlayShape::PLAIN,
                rotation: 0,
                texture: -1,
                height_sw: 0,
                height_se: 0,
                height_ne: 0,
                height_nw: 0,
                colour_sw: SHADE,
                colour_se: SHADE,
                colour_ne: SHADE,
                colour_nw: SHADE,
                colour2_sw: SHADE,
                colour2_se: SHADE,
                colour2_ne: SHADE,
                colour2_nw: SHADE,
                overlay: 0,
                underlay: 0,
            },
        );
    }

    fn flat_world(max_tile: i32) -> World {
        let groundh = vec![vec![vec![2000i32; max_tile as usize + 1]; max_tile as usize + 1]; 1];
        let mut world = World::new(groundh, max_tile, 1, max_tile);
        world.fill_base_level(0);
        for x in 0..max_tile {
            for z in 0..max_tile {
                set_flat_ground(&mut world, x, z);
            }
        }
        world
    }

    fn sparse_world(max_tile: i32, tiles: &[(i32, i32)]) -> World {
        // Height gate `groundh - eye_y >= 2000` marks these tiles visible
        // even when visBacking is empty around a sparse island.
        let groundh = vec![vec![vec![4000i32; max_tile as usize + 1]; max_tile as usize + 1]; 1];
        let mut world = World::new(groundh, max_tile, 1, max_tile);
        world.fill_base_level(0);
        for &(x, z) in tiles {
            set_flat_ground(&mut world, x, z);
        }
        world
    }

    /// Place `model` as a `(width, length)`-tile scenery sprite at (`x`, `z`).
    fn place_scenery(
        rw: &mut RenderWorld,
        world: &mut World,
        x: i32,
        z: i32,
        model: Model,
        typecode: i32,
        (width, length): (i32, i32),
    ) {
        world.add_scenery(
            0,
            x,
            z,
            SceneryFootprint {
                width,
                length,
                yaw: 0,
            },
            &Placement {
                y: 2000,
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
        let index = world.last_sprite_index().expect("sprite pushed");
        rw.set_sprite_model(world, index, Some(SceneModel::Model(model.into())))
            .unwrap();
    }

    fn place_wall(
        rw: &mut RenderWorld,
        world: &mut World,
        x: i32,
        z: i32,
        typecode: i32,
        angle1: i32,
    ) {
        world.set_wall(
            0,
            x,
            z,
            angle1,
            0,
            &Placement {
                y: 2000,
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
        rw.set_wall_model(
            world,
            0,
            x,
            z,
            Some(SceneModel::Model(corner_wall_model().into())),
            None,
        )
        .unwrap();
    }

    fn render_traced(
        world: &mut World,
        rw: &mut RenderWorld,
        eye_x: i32,
        eye_z: i32,
    ) -> Vec<FillEvent> {
        Pix3D::init_colour_table(0.6);
        rw.reset_vis_calc(&game_distance_table(), 500, 800, 512, 334)
            .unwrap();
        let mut pix = Pix3DDraw::default();
        let mut map = PixMap::new(512, 334);
        fill_trace::start();
        {
            let mut surface = Pix2D::with_pixels(&mut map.pixels, map.width, map.height);
            pix.set_render_clipping(&surface);
            pix.trans = 0;
            rw.render_all(
                world,
                &mut pix,
                &mut surface,
                &Cache::default(),
                0,
                SceneEye {
                    x: eye_x,
                    y: 1950,
                    z: eye_z,
                    max_level: 3,
                    yaw: 0,
                    pitch: 128,
                },
            )
            .unwrap();
        }
        fill_trace::take()
    }

    /// Drive the real `fill` visit of the leftover-corner wall after the
    /// closer handshake tile has already finished its RING front pass
    /// (`drawFront` cleared). Full `render_all` on a 3-tile island lets
    /// checkAdjacent keep that closer tile waiting, so the Java body and
    /// the `drawFront` skip hide each other; this is the mid-frame state
    /// fill actually reaches once the closer tile has been drawn. `eye` is
    /// the scene `(x, z)` eye; `closer` and `wall` are `(x, z)` tiles.
    fn leftover_corner_wall_visit(
        world: &mut World,
        rw: &mut RenderWorld,
        (eye_x, eye_z): (i32, i32),
        (closer_x, closer_z): (i32, i32),
        (wall_x, wall_z): (i32, i32),
    ) -> Vec<FillEvent> {
        Pix3D::init_colour_table(0.6);
        rw.reset_vis_calc(&game_distance_table(), 500, 800, 512, 334)
            .unwrap();
        let mut pix = Pix3DDraw::default();
        let mut map = PixMap::new(512, 334);
        fill_trace::start();
        {
            let mut surface = Pix2D::with_pixels(&mut map.pixels, map.width, map.height);
            pix.set_render_clipping(&surface);
            pix.trans = 0;
            let cache = Cache::default();
            rw.prepare_scene(
                world,
                &cache,
                0,
                SceneEye {
                    x: eye_x,
                    y: 1950,
                    z: eye_z,
                    max_level: 3,
                    yaw: 0,
                    pitch: 128,
                },
            )
            .unwrap();
            if let Some(tile) = world
                .squares
                .slot_mut(0, closer_x as usize, closer_z as usize)
                .as_deref_mut()
            {
                tile.draw_front = false;
            }
            crate::render::world::fill::fill_for_test(
                rw,
                world,
                &mut pix,
                &mut surface,
                ModelContext {
                    cache: &cache,
                    loop_cycle: 0,
                    varps: &[],
                },
                (0, wall_x, wall_z),
                false,
            )
            .expect("the leftover-corner fill stays within its render budget");
        }
        fill_trace::take()
    }

    #[test]
    fn equal_tile_distance_prefers_larger_wrapping_xz() {
        let rank = |distance, x, z| SpriteRank { distance, x, z };
        assert!(sprite_farther_than(
            rank(2, 896, 1088),
            rank(2, 960, 1024),
            1024,
            1024
        ));
        assert!(!sprite_farther_than(
            rank(2, 960, 1024),
            rank(2, 896, 1088),
            1024,
            1024
        ));
        assert!(sprite_farther_than(rank(3, 0, 0), rank(2, 0, 0), 0, 0));
        assert!(!sprite_farther_than(rank(1, 0, 0), rank(2, 0, 0), 0, 0));
        let wrapped = sprite_farther_than(rank(1, 46341, 0), rank(1, 20000, 0), 0, 0);
        let naive = (46341i64 * 46341) > (20000i64 * 20000);
        assert_ne!(
            wrapped, naive,
            "tie-break must use wrapping squares, not i64"
        );
    }

    /// Java World.java:1450-1453 on the real fill path.
    ///
    /// Camera (gx=7,gz=10) makes (7,8) direction=7. Angle 16 is in
    /// MIDTAB[7] (not PRETAB), so fill sets cornerSides=3,
    /// sidesBefore=MIDDEP_16[7]=1, sidesAfter=2 and does not front-paint
    /// the wall. The 2×1 at (6,8) has spriteSpan 1, so
    /// `(span & 3) == 1` delays the corner pass. The 1×2 at (7,8) occupies
    /// the wall with spans=2; after the closer north tile has already
    /// cleared drawFront, `(2 & 3) == 2` is the only skip. Without the
    /// 1450-1453 body fill buffers loc 200 on that visit; with it the loc
    /// is not buffered there. A separate full `render_all` still paints
    /// both the wall and the loc.
    #[test]
    fn java_sides_after_corner_defers_buffer_until_later_visit() {
        let mut world = sparse_world(16, &[(6, 8), (7, 8), (7, 9)]);
        let mut rw = RenderWorld::new();
        place_scenery(&mut rw, &mut world, 7, 8, ns_box_model(), 200, (1, 2));
        place_scenery(&mut rw, &mut world, 6, 8, ns_box_model(), 300, (2, 1));
        place_wall(&mut rw, &mut world, 7, 8, 100, 16);
        let leftover =
            leftover_corner_wall_visit(&mut world, &mut rw, (7 * 128, 10 * 128), (7, 9), (7, 8));
        let wall_visit = leftover
            .iter()
            .find(|e| e.kind == FillKind::Visit && e.tile_x == 7 && e.tile_z == 8)
            .map(|e| e.visit)
            .expect("fill must visit leftover-corner tile (7,8)");
        assert!(
            leftover.iter().all(|e| {
                !(e.visit == wall_visit
                    && e.typecode == 200
                    && matches!(e.kind, FillKind::Buffered | FillKind::Sprite))
            }),
            "Java sidesAfterCorner must not buffer or paint loc 200 on leftover-corner visit {wall_visit}; events={leftover:?}"
        );

        let mut world = sparse_world(16, &[(6, 8), (7, 8), (7, 9)]);
        let mut rw = RenderWorld::new();
        place_scenery(&mut rw, &mut world, 7, 8, ns_box_model(), 200, (1, 2));
        place_scenery(&mut rw, &mut world, 6, 8, ns_box_model(), 300, (2, 1));
        place_wall(&mut rw, &mut world, 7, 8, 100, 16);
        let full = render_traced(&mut world, &mut rw, 7 * 128, 10 * 128);
        assert!(
            full.iter()
                .any(|e| e.kind == FillKind::Wall && e.typecode == 100),
            "MIDTAB corner wall typecode 100 must still paint; events={full:?}"
        );
        assert!(
            full.iter()
                .any(|e| e.kind == FillKind::Sprite && e.typecode == 200),
            "handshake loc typecode 200 must still paint after the defer; events={full:?}"
        );
    }

    #[test]
    fn sprite_tile_finishes_and_paints_its_back_wall() {
        let mut world = sparse_world(16, &[(7, 8), (8, 8)]);
        let mut rw = RenderWorld::new();
        let index = world
            .add_dynamic(0, [7 * 128 + 120, 2000, 8 * 128 + 64], 200, 0, 60, false)
            .unwrap();
        rw.set_sprite_model(
            &world,
            index,
            Some(SceneModel::Model(ns_box_model().into())),
        )
        .unwrap();
        place_wall(&mut rw, &mut world, 7, 8, 100, 8);
        let events = render_traced(&mut world, &mut rw, 7 * 128, 6 * 128);
        assert!(
            !world.square(0, 7, 8).unwrap().draw_back,
            "a fully drawn sprite must not strand its tile's back pass: {events:?}"
        );
        let sprite = events
            .iter()
            .position(|e| e.kind == FillKind::Sprite && e.typecode == 200)
            .expect("spanning entity must paint");
        let wall = events
            .iter()
            .position(|e| e.kind == FillKind::Wall && e.typecode == 100)
            .expect("back wall must paint");
        assert!(
            sprite < wall,
            "the back wall must cover the entity: {events:?}"
        );
    }

    /// Two overlapping-footprint locs on shared tile (7,8), same tile-manhattan
    /// from camera (gx=8,gz=8). Java paints the farther camera-xz first.
    #[test]
    fn java_sprite_distance_tie_paints_farther_xz_first() {
        let mut world = flat_world(16);
        let mut rw = RenderWorld::new();
        place_scenery(&mut rw, &mut world, 7, 7, ns_box_model(), 10, (1, 2));
        place_scenery(&mut rw, &mut world, 6, 8, ns_box_model(), 20, (2, 1));
        let events = render_traced(&mut world, &mut rw, 8 * 128, 8 * 128);
        let order: Vec<i32> = events
            .iter()
            .filter(|e| e.kind == FillKind::Sprite)
            .map(|e| e.typecode)
            .collect();
        eprintln!("sprite distance tie sprite paints={order:?}");
        let near = order.iter().position(|&t| t == 10);
        let far = order.iter().position(|&t| t == 20);
        assert!(
            near.is_some() && far.is_some(),
            "both tie-break locs must paint ({order:?})"
        );
        assert!(
            far < near,
            "Java World.fill (32f30626:1481-1488) paints the farther camera-xz loc first on a tile-distance tie; got far@{:?} near@{:?} order={order:?}",
            far,
            near
        );
    }
}

#[cfg(test)]
mod wall_anim_377_tests {
    use super::*;
    use crate::config::{runtime_377::InterfaceFields377, CacheRevision377};
    use crate::core::build::Placement;
    use crate::dash3d::wall::WallModel2State;
    use std::sync::Arc;

    fn cache_377() -> Cache {
        let mut cache = Cache::default();
        cache.seqs.resize_with(8, Default::default);
        cache.revision_377 = Some(Box::new(CacheRevision377 {
            config: Default::default(),
            interfaces: InterfaceFields377 {
                client_code_layers: Default::default(),
                type1_fields: Vec::new(),
                null_string_masks: Vec::new(),
                initial_overlays: Vec::new(),
            },
        }));
        cache
    }

    fn wall_world(placement_shape: i32) -> World {
        let mut world = World::new(vec![vec![vec![0; 3]; 3]; 1], 2, 1, 2);
        world.fill_base_level(0);
        world.set_wall(
            0,
            0,
            0,
            0,
            0,
            &Placement {
                y: 0,
                typecode: 100 << 14,
                typecode2: placement_shape,
                heights: CornerHeights {
                    sw: 10,
                    se: 20,
                    ne: 30,
                    nw: 40,
                },
            },
        );
        world
    }

    fn animate_wall(world: &mut World, sequence: i32, shape: i32, angle: i32) {
        {
            let wall = world.get_wall_mut(0, 0, 0).expect("fixture wall");
            wall.anim_seq = sequence;
            wall.anim_shape = shape;
            wall.anim_angle = angle;
            wall.h_sw = 110;
            wall.h_se = 120;
            wall.h_ne = 130;
            wall.h_nw = 140;
        }
        world.bump_loc_stamp(0, 0, 0, LocLayer::WALL);
    }

    #[test]
    fn r377_non_l_loc_anim_preserves_static_second_wall_model() {
        let cache = cache_377();
        let mut world = wall_world(LocShape::WALL_L);
        let model2 = Arc::new(RenderModel::default());
        let mut renderer = RenderWorld::new();
        renderer
            .set_wall_model(
                &world,
                0,
                0,
                0,
                None,
                Some(SceneModel::Shared(Arc::clone(&model2))),
            )
            .expect("the render budget admits the fixture");
        world
            .get_wall_mut(0, 0, 0)
            .expect("fixture wall")
            .wall_model2_state = Some(WallModel2State {
            sequence: None,
            angle: 1,
            h_sw: 10,
            h_se: 20,
            h_ne: 30,
            h_nw: 40,
            start_cycle: 0,
        });

        animate_wall(&mut world, 4, LocShape::WALL_STRAIGHT, 1);
        match renderer.wall_model2(&world, &cache, 0, 0, 0, 0).unwrap() {
            Some(SceneModel::Shared(resolved)) => {
                assert!(Arc::ptr_eq(&model2, resolved));
            }
            _ => panic!("the static second wall model must survive LOC_ANIM"),
        }
    }

    #[test]
    fn r377_non_l_loc_anim_preserves_materialized_second_animation() {
        let cache = cache_377();
        let mut world = wall_world(LocShape::WALL_STRAIGHT);
        let state = WallModel2State {
            sequence: Some(7),
            angle: 2,
            h_sw: 11,
            h_se: 12,
            h_ne: 13,
            h_nw: 14,
            start_cycle: 100,
        };
        {
            let wall = world.get_wall_mut(0, 0, 0).expect("fixture wall");
            wall.anim_seq = 7;
            wall.anim_shape = LocShape::WALL_L;
            wall.anim_angle = 1;
            wall.wall_model2_state = Some(state);
        }
        let prior_model2 = SceneModel::LocAnim(ClientLocAnim::new(
            &cache,
            100,
            2,
            state.angle,
            CornerHeights {
                sw: state.h_sw,
                se: state.h_se,
                ne: state.h_ne,
                nw: state.h_nw,
            },
            LocAnimStart {
                seq: state.sequence.expect("animated fixture"),
                random_frame: false,
                loop_cycle: state.start_cycle,
            },
        ));
        let mut renderer = RenderWorld::new();
        renderer
            .set_wall_model(&world, 0, 0, 0, None, Some(prior_model2))
            .expect("the render budget admits the fixture");

        animate_wall(&mut world, 6, LocShape::WALL_STRAIGHT, 3);
        match renderer.wall_model2(&world, &cache, 120, 0, 0, 0).unwrap() {
            Some(SceneModel::LocAnim(anim)) => {
                assert_eq!(anim.anim, Some(7));
                assert_eq!((anim.shape, anim.angle), (2, 2));
                assert_eq!(
                    (
                        anim.height_sw,
                        anim.height_se,
                        anim.height_ne,
                        anim.height_nw
                    ),
                    (11, 12, 13, 14)
                );
                assert_eq!(anim.anim_cycle, 99);
            }
            _ => panic!("the previous second wall animation must remain materialized"),
        }
    }

    #[test]
    fn r289_non_l_loc_anim_preserves_static_second_wall_model() {
        let mut cache = Cache::default();
        cache.seqs.resize_with(8, Default::default);
        let mut world = wall_world(LocShape::WALL_L);
        let mut renderer = RenderWorld::new();
        renderer
            .set_wall_model(
                &world,
                0,
                0,
                0,
                None,
                Some(SceneModel::Model(RenderModel::default())),
            )
            .expect("the render budget admits the fixture");
        world
            .get_wall_mut(0, 0, 0)
            .expect("fixture wall")
            .wall_model2_state = Some(WallModel2State {
            sequence: None,
            angle: 1,
            h_sw: 10,
            h_se: 20,
            h_ne: 30,
            h_nw: 40,
            start_cycle: 0,
        });

        animate_wall(&mut world, 4, LocShape::WALL_STRAIGHT, 1);
        assert!(
            matches!(
                renderer.wall_model2(&world, &cache, 0, 0, 0, 0).unwrap(),
                Some(SceneModel::Model(_))
            ),
            "a non-2 LOC_ANIM must not clear the static second wall model"
        );
    }
}

#[cfg(test)]
mod ground_decor_anim_tests {
    use super::{RenderWorld, SceneModel};
    use crate::config::{
        runtime_377::InterfaceFields377, Cache, CacheRevision377, CornerHeights, LocType,
    };
    use crate::core::build::Placement;
    use crate::core::world::World;

    fn cache(revision_377: bool) -> Cache {
        let mut cache = Cache::default();
        cache.locs.push(LocType {
            anim: 0,
            ..LocType::default()
        });
        cache.seqs.resize_with(1, Default::default);
        if revision_377 {
            cache.revision_377 = Some(Box::new(CacheRevision377 {
                config: Default::default(),
                interfaces: InterfaceFields377 {
                    client_code_layers: Default::default(),
                    type1_fields: Vec::new(),
                    null_string_masks: Vec::new(),
                    initial_overlays: Vec::new(),
                },
            }));
        }
        cache
    }

    #[test]
    fn animated_ground_decoration_uses_placement_angle_for_every_revision() {
        let placement_angle = 3;
        for revision_377 in [false, true] {
            let cache = cache(revision_377);
            let mut world = World::new(vec![vec![vec![0; 2]; 2]; 1], 1, 1, 1);
            world.fill_base_level(0);
            world.set_ground_decor(
                0,
                0,
                0,
                &Placement {
                    y: 0,
                    typecode: 0,
                    typecode2: (placement_angle << 6) | 22,
                    heights: CornerHeights {
                        sw: 10,
                        se: 20,
                        ne: 30,
                        nw: 40,
                    },
                },
            );
            let mut renderer = RenderWorld::new();

            match renderer
                .gd_model(&world, &cache, 0, 0, 0, 0)
                .expect("ground decoration fits the render budget")
                .expect("animated ground decoration resolves")
            {
                SceneModel::LocAnim(anim) => {
                    assert_eq!(
                        anim.angle, placement_angle,
                        "placement angle must not depend on revision_377={revision_377}"
                    );
                    assert_eq!(anim.shape, 22);
                }
                _ => panic!("animated ground decoration must use ClientLocAnim"),
            }
        }
    }
}

#[cfg(test)]
mod budget_capture_tests {
    use super::*;
    use crate::dash3d::GroundStamp;
    use crate::graphics::PixMap;
    use crate::render::budget::RenderBudgetLimits;
    use crate::test_allocator::ALLOCATION_CALLS;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    fn fixture(capture: usize, misc: usize) -> RenderBudget {
        RenderBudget::new(RenderBudgetLimits {
            capture,
            head_misc: misc,
            ..RenderBudgetLimits::uniform(0)
        })
    }

    fn triangle(mesh: &mut SceneMesh) -> Result<(), RenderLimit> {
        let vertex = GpuVertex::new(64, 64, 128, 100, 255)?;
        mesh.push(vertex, vertex, vertex)
    }

    fn stamp_ground(world: &mut World, shape: i32) {
        world.set_ground(
            0,
            1,
            1,
            GroundStamp {
                shape,
                rotation: 0,
                texture: -1,
                height_sw: 0,
                height_se: 0,
                height_ne: 0,
                height_nw: 0,
                colour_sw: 100,
                colour_se: 100,
                colour_ne: 100,
                colour_nw: 100,
                colour2_sw: 100,
                colour2_se: 100,
                colour2_ne: 100,
                colour2_nw: 100,
                overlay: 0,
                underlay: 0,
            },
        );
    }

    #[test]
    fn render_budget_rejects_before_triangle_or_model_allocation() {
        let budget = fixture(0, 0);
        let _scope = budget.scope();
        let mut mesh = SceneMesh::default();
        mesh.prepare_budget().unwrap();
        let source = Model {
            num_points: 3,
            point_x: Some(vec![0, 64, 0]),
            point_y: Some(vec![0, 0, 64]),
            point_z: Some(vec![128, 128, 128]),
            ..Model::default()
        };
        let source_storage = source.point_x.as_ref().unwrap().as_ptr();
        let mesh_storage = mesh.vertices.as_ptr();
        let model_budget = budget
            .for_resource(RenderResource::TempModels)
            .expect("TempModels is a byte-budget resource");
        ALLOCATION_CALLS.with(|count| count.set(Some(0)));
        let triangle_error = triangle(&mut mesh).unwrap_err();
        let model_error = match source.try_clone_for_render(model_budget) {
            Err(error) => error,
            Ok(_) => panic!("the zero model budget must reject before copying"),
        };
        let allocations = ALLOCATION_CALLS.with(|count| count.replace(None).unwrap());
        assert_eq!(
            allocations, 0,
            "both typed refusals precede allocator calls"
        );
        assert_eq!(triangle_error.resource(), RenderResource::Capture);
        assert_eq!(model_error.resource(), RenderResource::TempModels);
        assert_eq!(mesh.vertices.capacity(), 0);
        assert_eq!(mesh.vertices.as_ptr(), mesh_storage);
        assert_eq!(source.point_x.as_ref().unwrap().as_ptr(), source_storage);
        assert_eq!(
            budget
                .for_resource(RenderResource::Capture)
                .expect("Capture is a byte-budget resource")
                .live(),
            0
        );
        assert_eq!(model_budget.live(), 0);
    }

    #[test]
    fn budget_error_and_unwind_restore_capture_storage() {
        let triangle_bytes = 3 * std::mem::size_of::<GpuVertex>();
        let budget = fixture(triangle_bytes, 0);
        let _scope = budget.scope();
        let mut target = SceneMesh::default();
        target.prepare_budget().unwrap();
        triangle(&mut target).unwrap();
        let target_storage = target.vertices.as_ptr();
        let mut previous = SceneMesh::default();
        triangle(&mut previous).unwrap();
        let previous_storage = previous.vertices.as_ptr();
        let mut pix = Pix3DDraw::default();
        pix.capture = Some(previous);
        {
            let mut capture = SceneCaptureScope::new(&mut pix, &mut target);
            let error = triangle(capture.pix().capture.as_mut().unwrap()).unwrap_err();
            assert_eq!(error.resource(), RenderResource::Capture);
        }
        assert_eq!(target.vertices.len(), 3, "no partial triangle");
        assert_eq!(target.vertices.as_ptr(), target_storage);
        assert_eq!(
            pix.capture.as_ref().unwrap().vertices.as_ptr(),
            previous_storage
        );
        assert_eq!(
            budget
                .for_resource(RenderResource::Capture)
                .expect("Capture is a byte-budget resource")
                .live(),
            triangle_bytes
        );
        let unwind = catch_unwind(AssertUnwindSafe(|| {
            let mut capture = SceneCaptureScope::new(&mut pix, &mut target);
            let mut separated = TakenCapture::new(capture.pix());
            let (_, mesh) = separated.parts();
            mesh.clear();
            triangle(mesh).unwrap();
            panic!("exercise both capture storage guards");
        }));
        assert!(unwind.is_err());
        assert_eq!(target.vertices.as_ptr(), target_storage);
        assert_eq!(
            pix.capture.as_ref().unwrap().vertices.as_ptr(),
            previous_storage
        );

        let mut world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        let mut render = RenderWorld::new();
        let index = world.add_dynamic(0, [192, 0, 192], 1, 0, 0, false).unwrap();
        render.remove_sprites(&mut world);
        assert_eq!(
            world.add_dynamic(0, [192, 0, 192], 1, 0, 0, false),
            Some(index)
        );
        let error = render
            .capture_scene(
                &mut world,
                &mut pix,
                &Cache::default(),
                0,
                SceneEye {
                    x: 64,
                    y: 0,
                    z: 64,
                    max_level: 0,
                    yaw: 0,
                    pitch: 128,
                },
                &mut target,
            )
            .unwrap_err();
        assert_eq!(error.resource(), RenderResource::HeadMisc);
        assert_eq!(target.vertices.as_ptr(), target_storage);
        assert_eq!(
            pix.capture.as_ref().unwrap().vertices.as_ptr(),
            previous_storage
        );
        assert_eq!(world.dynamic_count(), 0);
        assert_eq!(world.square(0, 1, 1).unwrap().sprite_count, 0);
    }

    #[test]
    fn capture_unwind_cleans_sprites_and_leaves_materialization_pending() {
        let triangle_bytes = 3 * std::mem::size_of::<GpuVertex>();
        let budget = fixture(triangle_bytes, usize::MAX);
        let _scope = budget.scope();
        let mut world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        // Invalid internal shape intentionally panics inside the real ground
        // materializer, after capture storage and transient sprites are bound.
        stamp_ground(&mut world, 13);
        let mut render = RenderWorld::new();
        render.prepare_dynamic_storage(&mut world).unwrap();
        world.add_dynamic(0, [192, 0, 192], 1, 0, 0, false).unwrap();
        let mut target = SceneMesh::default();
        target.prepare_budget().unwrap();
        triangle(&mut target).unwrap();
        let storage = target.vertices.as_ptr();
        let mut pix = Pix3DDraw::default();
        let unwind = catch_unwind(AssertUnwindSafe(|| {
            render
                .capture_scene(
                    &mut world,
                    &mut pix,
                    &Cache::default(),
                    0,
                    SceneEye {
                        x: 64,
                        y: 0,
                        z: 64,
                        max_level: 0,
                        yaw: 0,
                        pitch: 128,
                    },
                    &mut target,
                )
                .unwrap();
        }));
        assert!(unwind.is_err());
        assert!(pix.capture.is_none());
        assert_eq!(target.vertices.as_ptr(), storage);
        assert_eq!(world.dynamic_count(), 0);
        assert_eq!(world.square(0, 1, 1).unwrap().sprite_count, 0);
        assert!(world.overlay_pending);
        assert!(world.square(0, 1, 1).unwrap().ground.is_none());
    }

    #[test]
    fn overlay_and_dynamic_payloads_are_admitted_before_allocation() {
        let budget = fixture(0, std::mem::size_of::<crate::dash3d::Ground>() - 1);
        let _scope = budget.scope();
        let mut world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        stamp_ground(&mut world, 4);
        let mut render = RenderWorld::new();
        let error = render.materialize_overlay(&mut world).unwrap_err();
        assert_eq!(error.resource(), RenderResource::HeadMisc);
        assert!(world.overlay_pending);
        assert!(world.square(0, 1, 1).unwrap().ground.is_none());
        assert_eq!(world.render_storage_bytes(), 0);
        let error = render.prepare_dynamic_storage(&mut world).unwrap_err();
        assert_eq!(error.resource(), RenderResource::HeadMisc);
        assert!(world.dynamic_sprites.is_empty());
        assert_eq!(world.render_storage_bytes(), 0);
        assert_eq!(
            budget
                .for_resource(RenderResource::HeadMisc)
                .expect("HeadMisc is a byte-budget resource")
                .live(),
            0
        );
    }

    #[test]
    fn obj_render_capture_budget_zero_rejects_and_retains_nothing() {
        const SHADE: i32 = 200 * 128 + 100;
        Pix3D::init_colour_table(0.6);
        let budget = fixture(0, 0);
        let _scope = budget.scope();
        let mut mesh = SceneMesh::default();
        mesh.prepare_budget().unwrap();
        let mut pix = Pix3DDraw::default();
        pix.trans = 0;
        pix.capture = Some(mesh);
        // Front-facing one-face model (a=0, b=2, c=1) on the ground plane;
        // num_t writes the view-space coordinates the capture reads.
        let mut model = Model {
            num_points: 3,
            point_x: Some(vec![-50, 50, 50]),
            point_y: Some(vec![-50, -50, 50]),
            point_z: Some(vec![0, 0, 0]),
            num_faces: 1,
            num_t: 1,
            face_vertex_a: Some(vec![0]),
            face_vertex_b: Some(vec![2]),
            face_vertex_c: Some(vec![1]),
            face_colour_a: Some(vec![SHADE]),
            face_colour_b: Some(vec![SHADE]),
            face_colour_c: Some(vec![SHADE]),
            ..Model::default()
        };
        model.calc_bounding_cylinder();
        let mut map = PixMap::new(512, 334);
        let mut surface = Pix2D::with_pixels(&mut map.pixels, map.width, map.height);
        pix.set_render_clipping(&surface);
        let error = model
            .obj_render(&mut pix, &mut surface, [0, 0, 0], 0, [0, 0, 512])
            .expect_err("zero capture budget must reject the obj_render face");
        assert_eq!(error.resource(), RenderResource::Capture);
        assert_eq!(
            budget
                .for_resource(RenderResource::Capture)
                .expect("Capture is a byte-budget resource")
                .live(),
            0,
            "the rejected capture must retain no bytes"
        );
        assert!(
            pix.capture.as_ref().unwrap().vertices().is_empty(),
            "the rejected capture must retain no vertices"
        );
    }

    #[test]
    fn tile_model_boxes_share_one_budget_charge_and_release_on_clear_and_drop() {
        let tile_bytes = std::mem::size_of::<TileModels>();
        #[cfg(target_pointer_width = "64")]
        assert_eq!(tile_bytes, 4704);

        let world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        let mut render = RenderWorld::new();
        render.slot(&world, 0, 1, 1).unwrap();
        let index = render.tile_index(&world, 0, 1, 1);
        render.linked_slot(index).unwrap();
        assert!(render.tile_model_charge.is_none());

        let expected = 2 * tile_bytes;
        let refused = fixture(0, expected - 1);
        let refused_head = refused
            .for_resource(RenderResource::HeadMisc)
            .expect("HeadMisc is a byte-budget resource");
        {
            let _scope = refused.scope();
            let error = render.bind_head_budget().unwrap_err();
            assert_eq!(error.resource(), RenderResource::HeadMisc);
        }
        assert!(render.head_misc.is_none());
        assert!(render.tile_model_charge.is_none());
        assert_eq!(refused_head.live(), 0);

        let budget = fixture(0, expected);
        let head = budget
            .for_resource(RenderResource::HeadMisc)
            .expect("HeadMisc is a byte-budget resource");
        {
            let _scope = budget.scope();
            render.bind_head_budget().unwrap();
        }
        assert_eq!(render.tile_model_charge.as_ref().unwrap().bytes(), expected);
        assert_eq!(head.live(), expected);

        let retained_before = render.retained_render_bytes().1;
        render.clear_tile_models();
        assert_eq!(retained_before - render.retained_render_bytes().1, expected);
        assert_eq!(head.live(), 0);

        {
            let _scope = budget.scope();
            render.slot(&world, 0, 1, 1).unwrap();
        }
        assert_eq!(
            render.tile_model_charge.as_ref().unwrap().bytes(),
            tile_bytes
        );
        drop(render);
        assert_eq!(head.live(), 0);
    }

    #[test]
    fn tile_model_box_budget_refusal_precedes_box_allocation() {
        let world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        let mut render = RenderWorld::new();
        let index = render.tile_index(&world, 0, 1, 1);
        render.grow_tile_models(index).unwrap();
        let vector_bytes =
            render.tile_models.capacity() * std::mem::size_of::<Option<Box<TileModels>>>();
        let tile_bytes = std::mem::size_of::<TileModels>();
        let budget = fixture(0, vector_bytes + tile_bytes - 1);
        let head = budget
            .for_resource(RenderResource::HeadMisc)
            .expect("HeadMisc is a byte-budget resource");
        let _scope = budget.scope();

        ALLOCATION_CALLS.with(|count| count.set(Some(0)));
        let error = match render.slot(&world, 0, 1, 1) {
            Err(error) => error,
            Ok(_) => panic!("tile model must be refused before Box allocation"),
        };
        let allocations = ALLOCATION_CALLS.with(|count| count.replace(None).unwrap());

        assert_eq!(error.resource(), RenderResource::HeadMisc);
        assert_eq!(allocations, 0, "tile admission precedes Box allocation");
        assert!(render.tile_models[index].is_none());
        assert!(render.tile_model_charge.is_none());
        assert_eq!(head.live(), vector_bytes);
    }

    #[test]
    fn detached_tile_model_charge_releases_on_unwind() {
        let world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        let mut render = RenderWorld::new();
        let budget = fixture(0, usize::MAX);
        let head = budget
            .for_resource(RenderResource::HeadMisc)
            .expect("HeadMisc is a byte-budget resource");
        let _scope = budget.scope();
        render.slot(&world, 0, 1, 1).unwrap();
        let index = render.tile_index(&world, 0, 1, 1);
        let tile_bytes = std::mem::size_of::<TileModels>();
        let before = head.live();

        let unwind = catch_unwind(AssertUnwindSafe(|| {
            let detached = render.take_tile_model_box(index, false);
            assert!(detached.tile.is_some());
            assert!(detached.charge.is_some());
            panic!("exercise detached tile model cleanup");
        }));

        assert!(unwind.is_err());
        assert!(render.tile_models[index].is_none());
        assert_eq!(render.tile_model_charge.as_ref().unwrap().bytes(), 0);
        assert_eq!(head.live(), before - tile_bytes);
    }
}
