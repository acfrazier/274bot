use super::*;

impl World {
    pub fn new(groundh: LevelHeightmaps, max_tile_z: i32, max_level: i32, max_tile_x: i32) -> Self {
        let squares =
            FlatSquares::new(max_level as usize, max_tile_x as usize, max_tile_z as usize);
        World {
            min_level: 0,
            max_tile_level: max_level,
            max_tile_x,
            max_tile_z,
            groundh,
            squares,
            sprites: Vec::new(),
            free_dynamic_sprites: Vec::new(),
            last_sprite: None,
            dynamic_count: 0,
            dynamic_sprites: Vec::new(),
            num_occluders: [0; OCCLUDER_LEVELS],
            occluders: (0..OCCLUDER_LEVELS * MAX_OCCLUDERS).map(|_| None).collect(),
            click: false,
            click_x: 0,
            click_y: 0,
            ground_x: -1,
            ground_z: -1,
            // A fresh world starts at generation 0 so a fresh `RenderWorld`
            // (which also starts at 0) does not clear its model cache on the
            // first `render_all`; every `map_build` calls `reset_map`, which
            // bumps it and invalidates the render-side cache. The
            // constructor needs no reset (all grids are already empty).
            build_generation: 0,
            static_loc_generation: 0,
            share_light_pending: false,
            overlay_mesh: true,
            overlay_pending: false,
        }
    }

    pub fn reset_map(&mut self) {
        // Process-unique, so a renderer that outlives this world never
        // mistakes a rebuilt world for the scene its caches hold.
        static NEXT_BUILD_GENERATION: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1);
        self.build_generation =
            NEXT_BUILD_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.bump_static_loc_generation();

        self.squares.clear();

        for l in 0..OCCLUDER_LEVELS {
            for o in 0..self.num_occluders[l] as usize {
                self.occluders[l * MAX_OCCLUDERS + o] = None;
            }
            self.num_occluders[l] = 0;
        }

        for sprite in self.dynamic_sprites.iter_mut() {
            *sprite = None;
        }
        self.dynamic_count = 0;
        self.sprites.clear();
        self.free_dynamic_sprites.clear();
        self.last_sprite = None;
    }

    /// Materialize Java's empty-square painter dependencies for every revision.
    pub fn fill_base_level(&mut self, level: i32) {
        self.min_level = level;
        // Java's base-level fills materialize empty squares even before geometry
        // has been added.
        for x in 0..self.max_tile_x {
            for z in 0..self.max_tile_z {
                self.squares
                    .slot_mut(level as usize, x as usize, z as usize)
                    .get_or_insert_with(|| Box::new(Square::new(level, x, z)));
            }
        }
    }

    pub fn push_down(&mut self, stx: i32, stz: i32) {
        let (ux, uz) = (stx as usize, stz as usize);
        let below = self.squares.slot_mut(0, ux, uz).take();

        for level in 0..3usize {
            self.push_down_level(level, ux, uz, stx, stz);
        }

        let tile = self
            .squares
            .slot_mut(0, ux, uz)
            .get_or_insert_with(|| Box::new(Square::new(0, stx, stz)));
        tile.linked_square = below;

        *self.squares.slot_mut(3, ux, uz) = None;
    }

    fn push_down_level(&mut self, level: usize, ux: usize, uz: usize, stx: i32, stz: i32) {
        let above = self.squares.slot_mut(level + 1, ux, uz).take();
        let tile = self.squares.slot_mut(level, ux, uz);
        *tile = above;
        let Some(tile) = tile else { return };
        tile.level -= 1;
        for i in 0..tile.sprite_count as usize {
            let Some(sprite_index) = tile.sprite(i) else {
                continue;
            };
            let Some(sprite) = self.sprites[sprite_index].as_mut() else {
                continue;
            };
            if is_anchored_scene_sprite(sprite, stx, stz) {
                sprite.level -= 1;
            }
        }
    }

    /// TS `World.setOcclude(level, type, minX, minY, minZ, maxX, maxY,
    /// maxZ)`.
    pub fn set_occlude(&mut self, level: i32, r#type: i32, bounds: OccludeBounds) {
        let count = self.num_occluders[level as usize] as usize;
        if count >= MAX_OCCLUDERS {
            return;
        }
        self.occluders[level as usize * MAX_OCCLUDERS + count] = Some(Occlude::new(r#type, bounds));
        self.num_occluders[level as usize] += 1;
    }

    pub fn set_layer(&mut self, level: i32, stx: i32, stz: i32, draw_level: i32) {
        if let Some(tile) = self
            .squares
            .slot_mut(level as usize, stx as usize, stz as usize)
        {
            tile.draw_level = draw_level;
        }
    }

    /// TS `World.setGround(level, x, z, ...)`; `stamp` carries the overlay
    /// inputs after the tile.
    pub fn set_ground(&mut self, level: i32, x: i32, z: i32, stamp: GroundStamp) {
        for l in (0..=level).rev() {
            let slot = self.squares.slot_mut(l as usize, x as usize, z as usize);
            if slot.is_none() {
                *slot = Some(Box::new(Square::new(l, x, z)));
            }
        }

        let tile = self
            .squares
            .slot_mut(level as usize, x as usize, z as usize);
        let Some(tile) = tile else { return };

        // Rule 6 of the head design: the sim always records the overlay
        // typecodes (`overlay_stamp`); the render-only mesh is built now
        // only when headed. An unheaded build materializes it on attach.
        tile.overlay_stamp = Some(Box::new(stamp));
        if self.overlay_mesh && !crate::render::budget::RenderBudget::is_scoped() {
            stamp.apply_to(tile);
        } else if self.overlay_mesh {
            // A host build records only inputs. Its render owner admits the
            // complete mesh payload before the first materializing paint.
            self.overlay_pending = true;
        }
    }

    /// TS `World.setGroundDecor(level, x, z, y, ...)`; `p` carries the
    /// loc's base height, typecodes and decode heights.
    pub fn set_ground_decor(&mut self, tile_level: i32, tile_x: i32, tile_z: i32, p: &Placement) {
        let tile = self
            .squares
            .slot_mut(tile_level as usize, tile_x as usize, tile_z as usize);
        if tile.is_none() {
            *tile = Some(Box::new(Square::new(tile_level, tile_x, tile_z)));
        }
        if let Some(tile) = tile {
            tile.ground_decor = Some(Box::new(GroundDecor::new(
                [tile_x * 128 + 64, p.y, tile_z * 128 + 64],
                p.typecode,
                p.typecode2,
                p.heights,
            )));
            tile.gd_model_stamp = tile.gd_model_stamp.wrapping_add(1);
        }
    }

    pub fn del_ground_decor(&mut self, level: i32, x: i32, z: i32) {
        let Some(tile) = self
            .squares
            .slot_mut(level as usize, x as usize, z as usize)
        else {
            return;
        };
        tile.ground_decor = None;
        tile.gd_model_stamp = tile.gd_model_stamp.wrapping_add(1);
    }

    /// TS `World.setObj`; `stack` is the top/middle/bottom object stack.
    pub fn set_obj(
        &mut self,
        stx: i32,
        stz: i32,
        y: i32,
        level: i32,
        typecode: i32,
        stack: ObjStack,
    ) {
        let ObjStack {
            top,
            middle,
            bottom,
        } = stack;
        let tile = self
            .squares
            .slot_mut(level as usize, stx as usize, stz as usize);
        if tile.is_none() {
            *tile = Some(Box::new(Square::new(level, stx, stz)));
        }
        if let Some(tile) = tile {
            tile.ground_object = Some(Box::new(GroundObject::new(GroundObjectSpec {
                y,
                x: stx * 128 + 64,
                z: stz * 128 + 64,
                typecode,
                top,
                middle,
                bottom,
            })));
            tile.obj_model_stamp = tile.obj_model_stamp.wrapping_add(1);
        }
    }

    pub fn del_obj(&mut self, level: i32, x: i32, z: i32) {
        let Some(tile) = self
            .squares
            .slot_mut(level as usize, x as usize, z as usize)
        else {
            return;
        };
        tile.ground_object = None;
        tile.obj_model_stamp = tile.obj_model_stamp.wrapping_add(1);
    }

    /// TS `World.setWall(level, x, z, y, angle1, angle2, ...)`; `p` carries
    /// the loc's base height, typecodes and decode heights.
    pub fn set_wall(
        &mut self,
        level: i32,
        tile_x: i32,
        tile_z: i32,
        angle1: i32,
        angle2: i32,
        p: &Placement,
    ) {
        for l in (0..=level).rev() {
            let slot = self
                .squares
                .slot_mut(l as usize, tile_x as usize, tile_z as usize);
            if slot.is_none() {
                *slot = Some(Box::new(Square::new(l, tile_x, tile_z)));
            }
        }

        let tile = self
            .squares
            .slot_mut(level as usize, tile_x as usize, tile_z as usize);
        if let Some(tile) = tile {
            tile.wall = Some(Box::new(Wall::new(
                [tile_x * 128 + 64, p.y, tile_z * 128 + 64],
                angle1,
                angle2,
                p.typecode,
                p.typecode2,
                p.heights,
            )));
            tile.wall_model_stamp = tile.wall_model_stamp.wrapping_add(1);
        }
    }

    pub fn del_wall(&mut self, level: i32, x: i32, z: i32) {
        let Some(tile) = self
            .squares
            .slot_mut(level as usize, x as usize, z as usize)
        else {
            return;
        };
        tile.wall = None;
        tile.wall_model_stamp = tile.wall_model_stamp.wrapping_add(1);
    }

    /// TS `World.setDecor(level, x, z, y, offsetX, offsetZ, ...)`; `decor`
    /// carries the offset, angle and wall shape, `p` the loc's base height,
    /// typecodes and decode heights.
    pub fn set_decor(
        &mut self,
        level: i32,
        tile_x: i32,
        tile_z: i32,
        decor: DecorGeometry,
        p: &Placement,
    ) {
        let DecorGeometry {
            offset: (offset_x, offset_z),
            angle,
            wshape,
        } = decor;
        for l in (0..=level).rev() {
            let slot = self
                .squares
                .slot_mut(l as usize, tile_x as usize, tile_z as usize);
            if slot.is_none() {
                *slot = Some(Box::new(Square::new(l, tile_x, tile_z)));
            }
        }

        let tile = self
            .squares
            .slot_mut(level as usize, tile_x as usize, tile_z as usize);
        if let Some(tile) = tile {
            tile.decor = Some(Box::new(Decor::new(
                [
                    tile_x * 128 + offset_x + 64,
                    p.y,
                    tile_z * 128 + offset_z + 64,
                ],
                wshape,
                angle,
                p.typecode,
                p.typecode2,
                p.heights,
            )));
            tile.decor_model_stamp = tile.decor_model_stamp.wrapping_add(1);
        }
    }

    pub fn del_decor(&mut self, level: i32, x: i32, z: i32) {
        let Some(tile) = self
            .squares
            .slot_mut(level as usize, x as usize, z as usize)
        else {
            return;
        };
        tile.decor = None;
        tile.decor_model_stamp = tile.decor_model_stamp.wrapping_add(1);
    }

    pub fn move_decor(&mut self, level: i32, x: i32, z: i32, offset: i32) {
        let Some(tile) = self
            .squares
            .slot_mut(level as usize, x as usize, z as usize)
        else {
            return;
        };
        let Some(decor) = tile.decor.as_deref_mut() else {
            return;
        };

        let sx = x * 128 + 64;
        let sz = z * 128 + 64;
        decor.x = sx + (((decor.x - sx) * offset) / 16);
        decor.z = sz + (((decor.z - sz) * offset) / 16);
    }

    /// TS `World.addScenery(level, x, z, y, model, typecode, info, width,
    /// length, yaw)`; `footprint` carries the width, length and yaw, `p` the
    /// loc's base height, typecodes and decode heights.
    pub fn add_scenery(
        &mut self,
        level: i32,
        tile_x: i32,
        tile_z: i32,
        footprint: SceneryFootprint,
        p: &Placement,
    ) -> bool {
        let SceneryFootprint { width, length, yaw } = footprint;
        let scene_x = tile_x * 128 + width * 64;
        let scene_z = tile_z * 128 + length * 64;
        let sprite = Sprite::new(SpriteSpec {
            level,
            pos: [scene_x, p.y, scene_z],
            yaw,
            span: TileSpan {
                min_x: tile_x,
                max_x: tile_x + width - 1,
                min_z: tile_z,
                max_z: tile_z + length - 1,
            },
            typecode: p.typecode,
            typecode2: p.typecode2,
            heights: p.heights,
        });
        let added = self.set_sprite(sprite, false).is_some();
        if added {
            self.bump_static_loc_generation();
        }
        added
    }

    /// `addDynamic` from client-ts: place a dynamic sprite (players/npcs/
    /// projectiles/spot-anims) at scene `pos` (`[x, y, z]`) and return its
    /// arena index so the render side can attach the (already-built,
    /// entity-state) `SceneModel` to its parallel `sprite_models` arena.
    pub fn add_dynamic(
        &mut self,
        level: i32,
        pos: [i32; 3],
        typecode: i32,
        yaw: i32,
        padding: i32,
        forward_padding: bool,
    ) -> Option<usize> {
        let [x, _, z] = pos;
        let mut x0 = x - padding;
        let mut z0 = z - padding;
        let mut x1 = x + padding;
        let mut z1 = z + padding;

        if forward_padding {
            if yaw > 640 && yaw < 1408 {
                z1 += 128;
            }
            if yaw > 1152 && yaw < 1920 {
                x1 += 128;
            }
            if !(384..=1664).contains(&yaw) {
                z0 -= 128;
            }
            if yaw > 128 && yaw < 896 {
                x0 -= 128;
            }
        }

        x0 /= 128;
        z0 /= 128;
        x1 /= 128;
        z1 /= 128;

        let span = TileSpan {
            min_x: x0,
            max_x: x1,
            min_z: z0,
            max_z: z1,
        };
        let sprite = Sprite::new(SpriteSpec {
            level,
            pos,
            yaw,
            span,
            typecode,
            typecode2: 0,
            heights: ZERO_HEIGHTS,
        });
        self.set_sprite(sprite, true)
    }

    /// `addDynamic2` from client-ts: place a dynamic sprite at scene `pos`
    /// (`[x, y, z]`) over the explicit tile `span`.
    pub fn add_dynamic2(
        &mut self,
        level: i32,
        pos: [i32; 3],
        span: TileSpan,
        typecode: i32,
        yaw: i32,
    ) -> Option<usize> {
        let sprite = Sprite::new(SpriteSpec {
            level,
            pos,
            yaw,
            span,
            typecode,
            typecode2: 0,
            heights: ZERO_HEIGHTS,
        });
        self.set_sprite(sprite, true)
    }

    pub fn del_loc(&mut self, level: i32, x: i32, z: i32) {
        let index = {
            let tile = self
                .squares
                .slot(level as usize, x as usize, z as usize)
                .as_ref();
            let Some(tile) = tile else { return };
            let mut found = None;
            for l in 0..tile.sprite_count as usize {
                if let Some(idx) = tile.sprite(l) {
                    if let Some(sprite) = &self.sprites[idx] {
                        if (sprite.typecode >> 29) & 0x3 == 2
                            && sprite.min_tile_x == x
                            && sprite.min_tile_z == z
                        {
                            found = Some(idx);
                            break;
                        }
                    }
                }
            }
            found
        };
        if let Some(index) = index {
            self.del_sprite(index);
            self.bump_static_loc_generation();
        }
    }
}

fn is_anchored_scene_sprite(sprite: &Sprite, stx: i32, stz: i32) -> bool {
    (sprite.typecode >> 29) & 0x3 == 2 && sprite.min_tile_x == stx && sprite.min_tile_z == stz
}

#[cfg(test)]
mod size_tests {
    use super::World;
    use crate::dash3d::Square;

    #[test]
    fn empty_tile_grid_is_pointer_sized() {
        let tiles = 4 * 104 * 104;
        let grid = tiles * std::mem::size_of::<Option<Box<Square>>>();
        assert_eq!(
            std::mem::size_of::<Option<Box<Square>>>(),
            8,
            "empty tiles must be a pointer, not an inlined Square"
        );
        assert!(
            std::mem::size_of::<Square>() < 200,
            "occupied Square must stay compact, got {}",
            std::mem::size_of::<Square>()
        );
        assert!(
            grid < 400_000,
            "boxed empty grid should be ~346 KB, got {grid}"
        );
    }

    #[test]
    fn fill_base_level_materializes_empty_squares() {
        let max_level = 1;
        let max_tile_x = 104;
        let max_tile_z = 104;
        let groundh = vec![
            vec![vec![0i32; max_tile_z as usize + 1]; max_tile_x as usize + 1];
            max_level as usize
        ];
        let mut w = World::new(groundh, max_tile_z, max_level, max_tile_x);
        w.fill_base_level(0);
        let mut n = 0usize;
        for x in 0..max_tile_x {
            for z in 0..max_tile_z {
                if w.square(0, x, z).is_some() {
                    n += 1;
                }
            }
        }
        assert_eq!(
            n,
            max_tile_x as usize * max_tile_z as usize,
            "base plane must be materialized, got {n} squares"
        );
        assert_eq!(w.min_level, 0);
    }

    #[test]
    fn base_fill_creates_empty_squares_and_preserves_existing_contents() {
        let mut world = World::new(vec![vec![vec![0; 4]; 5]; 2], 3, 2, 4);
        let mut occupied = Square::new(1, 1, 2);
        occupied.draw_level = 7;
        *world.squares.slot_mut(1, 1, 2) = Some(Box::new(occupied));

        world.fill_base_level(1);
        assert_eq!(world.min_level, 1);
        assert!(world.squares.level_slice(1).iter().all(Option::is_some));
        assert!(world.squares.level_slice(0).iter().all(Option::is_none));
        assert_eq!(world.square(1, 1, 2).unwrap().draw_level, 7);

        world.fill_base_level(1);
        assert_eq!(world.square(1, 1, 2).unwrap().draw_level, 7);
        world.reset_map();
        world.fill_base_level(1);
        assert!(world.squares.level_slice(1).iter().all(Option::is_some));
    }
}
#[cfg(test)]
mod static_loc_observation_tests {
    use super::*;

    fn tiny_world() -> World {
        World::new(vec![vec![vec![0; 8]; 8]; 1], 7, 1, 7)
    }

    fn scene_typecode(id: i32) -> i32 {
        0x4000_0000 | (id << 14)
    }

    /// Loc `id`'s scenery placement: ground height 0, info 10, flat.
    fn scenery(id: i32) -> Placement {
        Placement {
            y: 0,
            typecode: scene_typecode(id),
            typecode2: 10,
            heights: ZERO_HEIGHTS,
        }
    }

    #[test]
    fn static_add_and_remove_bump_generation() {
        let mut world = tiny_world();
        assert_eq!(world.static_loc_generation(), 0);

        assert!(world.add_scenery(0, 2, 3, SceneryFootprint::SINGLE_TILE, &scenery(9)));
        assert_eq!(world.static_loc_generation(), 1);
        assert!(world.get_scene(0, 2, 3).is_some());

        world.del_loc(0, 2, 3);
        assert_eq!(world.static_loc_generation(), 2);
        assert!(world.get_scene(0, 2, 3).is_none());
    }

    #[test]
    fn no_op_and_failed_static_ops_do_not_bump() {
        let mut world = tiny_world();
        world.del_loc(0, 2, 3);
        assert_eq!(world.static_loc_generation(), 0);

        assert!(!world.add_scenery(0, 20, 20, SceneryFootprint::SINGLE_TILE, &scenery(1)));
        assert_eq!(world.static_loc_generation(), 0);

        for id in 0..5 {
            assert!(world.add_scenery(0, 1, 1, SceneryFootprint::SINGLE_TILE, &scenery(id)));
        }
        let generation = world.static_loc_generation();
        assert_eq!(generation, 5);
        assert!(!world.add_scenery(0, 1, 1, SceneryFootprint::SINGLE_TILE, &scenery(5)));
        assert_eq!(world.static_loc_generation(), generation);
    }

    #[test]
    fn multi_tile_static_loc_bumps_once() {
        let mut world = tiny_world();
        let footprint = SceneryFootprint {
            width: 2,
            length: 2,
            yaw: 0,
        };
        assert!(world.add_scenery(0, 2, 2, footprint, &scenery(4)));
        assert_eq!(world.static_loc_generation(), 1);
        world.del_loc(0, 2, 2);
        assert_eq!(world.static_loc_generation(), 2);
        assert!(world.get_scene(0, 2, 2).is_none());
    }

    #[test]
    fn dynamic_churn_does_not_bump_static_generation() {
        let mut world = tiny_world();
        assert!(world.add_scenery(0, 1, 1, SceneryFootprint::SINGLE_TILE, &scenery(8)));
        let generation = world.static_loc_generation();
        let index = world
            .add_dynamic(0, [192, 0, 192], scene_typecode(2), 0, 0, false)
            .expect("dynamic sprite");
        world.release_dynamic_sprite(index);
        assert_eq!(world.static_loc_generation(), generation);
        assert!(world.get_scene(0, 1, 1).is_some());
    }

    #[test]
    fn reset_map_bumps_static_generation() {
        let mut world = tiny_world();
        assert!(world.add_scenery(0, 1, 1, SceneryFootprint::SINGLE_TILE, &scenery(8)));
        world.reset_map();
        assert_eq!(world.static_loc_generation(), 2);
        assert!(world.get_scene(0, 1, 1).is_none());
        world.reset_map();
        assert_eq!(world.static_loc_generation(), 3);
    }
}

#[cfg(test)]
mod overlay_scope_tests {
    use super::*;
    use crate::dash3d::TerrainOverlayShape;
    use crate::render::budget::{RenderBudget, RenderBudgetLimits};

    fn ground_world() -> World {
        World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4)
    }

    fn stamp_plain(world: &mut World) {
        world.set_ground(
            0,
            1,
            1,
            GroundStamp {
                shape: TerrainOverlayShape::PLAIN,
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
    fn set_ground_under_scope_records_inputs_without_materializing_mesh() {
        let budget = RenderBudget::new(RenderBudgetLimits::uniform(0));
        let _scope = budget.scope();
        let mut world = ground_world();
        stamp_plain(&mut world);
        let (stamped, quick, ground) = match world.square(0, 1, 1) {
            Some(tile) => (
                tile.overlay_stamp.is_some(),
                tile.quick_ground.is_some(),
                tile.ground.is_some(),
            ),
            None => panic!("scoped set_ground must create the stamped tile"),
        };
        assert!(stamped, "scoped set_ground records the overlay inputs");
        assert!(
            !quick && !ground,
            "scoped set_ground must not materialize the render mesh"
        );
        assert!(
            world.overlay_pending,
            "scoped set_ground flags the pending host attach"
        );
    }

    #[test]
    fn set_ground_unscoped_still_materializes_mesh() {
        let mut world = ground_world();
        stamp_plain(&mut world);
        let (stamped, quick) = match world.square(0, 1, 1) {
            Some(tile) => (tile.overlay_stamp.is_some(), tile.quick_ground.is_some()),
            None => panic!("unscoped set_ground must create the stamped tile"),
        };
        assert!(stamped, "legacy set_ground records the overlay inputs");
        assert!(
            quick,
            "unscoped legacy set_ground materializes the render mesh"
        );
        assert!(
            !world.overlay_pending,
            "legacy set_ground leaves nothing pending"
        );
    }
}
