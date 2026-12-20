use super::*;

#[derive(Clone, Copy)]
struct SpriteFootprint {
    level: i32,
    min_tile_x: i32,
    max_tile_x: i32,
    min_tile_z: i32,
    max_tile_z: i32,
}

impl From<&Sprite> for SpriteFootprint {
    fn from(sprite: &Sprite) -> Self {
        SpriteFootprint {
            level: sprite.level,
            min_tile_x: sprite.min_tile_x,
            max_tile_x: sprite.max_tile_x,
            min_tile_z: sprite.min_tile_z,
            max_tile_z: sprite.max_tile_z,
        }
    }
}

impl World {
    /// `World.setSprite` from client-ts: link `sprite` into every tile of its
    /// `min_tile`..=`max_tile` footprint, or place nothing when the footprint
    /// leaves the map or a tile already holds five sprites.
    pub(super) fn set_sprite(&mut self, sprite: Sprite, dynamic: bool) -> Option<usize> {
        if !self.sprite_footprint_available(&sprite) {
            return None;
        }
        let footprint = SpriteFootprint::from(&sprite);
        let index = self.allocate_sprite_index(dynamic);
        self.last_sprite = Some(index);
        self.sprites[index] = Some(sprite);
        self.link_sprite_to_tiles(footprint, index);
        if dynamic {
            self.track_dynamic_sprite(index);
        }
        Some(index)
    }

    fn sprite_footprint_available(&self, sprite: &Sprite) -> bool {
        for tx in sprite.min_tile_x..=sprite.max_tile_x {
            for tz in sprite.min_tile_z..=sprite.max_tile_z {
                if tx < 0 || tz < 0 || tx >= self.max_tile_x || tz >= self.max_tile_z {
                    return false;
                }
                if self
                    .squares
                    .slot(sprite.level as usize, tx as usize, tz as usize)
                    .as_ref()
                    .is_some_and(|tile| tile.sprite_count >= 5)
                {
                    return false;
                }
            }
        }
        true
    }

    fn allocate_sprite_index(&mut self, dynamic: bool) -> usize {
        if dynamic {
            if let Some(index) = self.free_dynamic_sprites.pop() {
                return index;
            }
        }
        let index = self.sprites.len();
        self.sprites.push(None);
        index
    }

    fn link_sprite_to_tiles(&mut self, footprint: SpriteFootprint, index: usize) {
        for tx in footprint.min_tile_x..=footprint.max_tile_x {
            for tz in footprint.min_tile_z..=footprint.max_tile_z {
                let spans = sprite_spans(footprint, tx, tz);
                self.ensure_sprite_squares(footprint.level, tx, tz);
                self.link_sprite_tile(footprint.level, tx, tz, index, spans);
            }
        }
    }

    fn ensure_sprite_squares(&mut self, level: i32, tx: i32, tz: i32) {
        for l in (0..=level).rev() {
            let slot = self.squares.slot_mut(l as usize, tx as usize, tz as usize);
            if slot.is_none() {
                *slot = Some(Box::new(Square::new(l, tx, tz)));
            }
        }
    }

    fn link_sprite_tile(&mut self, level: i32, tx: i32, tz: i32, index: usize, spans: i32) {
        let tile = self
            .squares
            .slot_mut(level as usize, tx as usize, tz as usize);
        if let Some(tile) = tile {
            tile.set_sprite(tile.sprite_count as usize, Some(index));
            tile.sprite_span[tile.sprite_count as usize] = spans;
            tile.sprite_spans |= spans;
            tile.sprite_count += 1;
        }
    }

    fn track_dynamic_sprite(&mut self, index: usize) {
        if self.dynamic_sprites.is_empty() {
            self.dynamic_sprites = vec![None; MAX_DYNAMIC_SPRITES];
        }
        self.dynamic_sprites[self.dynamic_count as usize] = Some(index);
        self.dynamic_count += 1;
    }

    /// Invalidate only the loc layer whose animation state changed.
    pub fn bump_loc_stamp(&mut self, level: i32, x: i32, z: i32, layer: i32) {
        if let Some(tile) = tile_at_mut(&mut self.squares, level, x, z) {
            let stamp = match layer {
                LocLayer::WALL => &mut tile.wall_model_stamp,
                LocLayer::WALL_DECOR => &mut tile.decor_model_stamp,
                LocLayer::GROUND_DECOR => &mut tile.gd_model_stamp,
                _ => unreachable!("scene sprite stamps live on the sprite"),
            };
            *stamp = stamp.wrapping_add(1);
        }
    }

    /// The render side's pending share-light flag (set by `finish_build`);
    /// consumed by the first `render_all` after a build.
    pub fn take_share_light_pending(&mut self) -> bool {
        let pending = self.share_light_pending;
        self.share_light_pending = false;
        pending
    }

    /// The render side's pending overlay-materialize flag (set by
    /// `finish_build`); consumed by the first `prepare_scene` after a
    /// build, which then runs `materialize_overlay`.
    pub fn take_overlay_pending(&mut self) -> bool {
        let pending = self.overlay_pending;
        self.overlay_pending = false;
        pending
    }

    pub(crate) fn overlay_heap_allocations(&self, include_pending: bool) -> usize {
        let mut allocations = 0usize;
        for square in self.squares.iter() {
            let mut cursor = square.as_deref();
            while let Some(tile) = cursor {
                if tile.ground.is_some()
                    || (include_pending
                        && tile.quick_ground.is_none()
                        && tile.overlay_stamp.as_ref().is_some_and(|stamp| {
                            stamp.shape != crate::dash3d::TerrainOverlayShape::PLAIN
                                && stamp.shape != crate::dash3d::TerrainOverlayShape::DIAGONAL
                        }))
                {
                    allocations = allocations.saturating_add(1);
                }
                cursor = tile.linked_square.as_deref();
            }
        }
        allocations
    }

    /// Actual render-only allocations kept on the simulation world's tiles.
    /// The inline quick-ground and square storage already belong to the sim.
    pub fn render_storage_bytes(&self) -> usize {
        self.overlay_heap_allocations(false) * std::mem::size_of::<crate::dash3d::Ground>()
            + self.dynamic_sprite_storage_bytes()
            + self.free_dynamic_sprites.capacity() * std::mem::size_of::<usize>()
            + self.sprites.capacity() * std::mem::size_of::<Option<Sprite>>()
    }

    /// Materialize the render-only overlay meshes from the tile stamps
    /// (`Square.overlay_stamp`) an unheaded `set_ground` recorded, so an
    /// attached renderer paints the same overlay a headed build wrote.
    /// Idempotent: tiles that already carry a mesh (headed build or an
    /// earlier attach) are left alone, as are their pushed-down linked
    /// squares (a `push_down` moves the old level-0 tile off the grid).
    pub fn materialize_overlay(&mut self) {
        for slot in self.squares.iter_mut() {
            let mut cursor = slot.as_mut();
            while let Some(tile) = cursor {
                if let Some(stamp) = tile.overlay_stamp.as_deref().copied() {
                    stamp.apply_to(tile);
                }
                cursor = tile.linked_square.as_mut();
            }
        }
    }

    /// Drop the render-only overlay meshes (`Square.ground`/
    /// `quick_ground`) a headed build or attach wrote, keeping the compact
    /// `overlay_stamp` typecodes (rule 6 of the head design): a head
    /// detach (`draw` off) must not leave headed data on the sim. Re-arms
    /// `overlay_pending` so the next attach's `prepare_scene` re-runs
    /// `materialize_overlay` from the stamps, and `share_light_pending`
    /// because loc models died with the renderer. Also removes any transient
    /// draw sprites and releases their index storage. Repeated calls are harmless.
    pub fn dematerialize_overlay(&mut self) {
        for slot in self.squares.iter_mut() {
            let mut cursor = slot.as_mut();
            while let Some(tile) = cursor {
                if tile.overlay_stamp.is_some() {
                    tile.ground = None;
                    tile.quick_ground = None;
                }
                cursor = tile.linked_square.as_mut();
            }
        }
        // A draw-off edge ends the lifetime of the transient render list.
        // Clean any interrupted frame before dropping its index storage.
        for i in 0..self.dynamic_count as usize {
            if let Some(index) = self.dynamic_sprites[i].take() {
                self.release_dynamic_sprite(index);
            }
        }
        self.dynamic_count = 0;
        self.dynamic_sprites = Vec::new();
        if crate::render::budget::RenderBudget::is_scoped() {
            self.free_dynamic_sprites = Vec::new();
            let retained = self
                .sprites
                .iter()
                .rposition(Option::is_some)
                .map_or(0, |last| last + 1);
            self.sprites.truncate(retained);
            self.sprites.shrink_to_fit();
        }
        self.overlay_pending = true;
        self.share_light_pending = true;
    }

    /// Called only by render teardown after a dynamic sprite's frame ends.
    /// Static scenery indices are never recycled.
    pub(crate) fn release_dynamic_sprite(&mut self, index: usize) {
        if self.sprites.get(index).is_some_and(|slot| slot.is_some()) {
            self.del_sprite(index);
            self.free_dynamic_sprites.push(index);
        }
    }

    pub(crate) fn del_sprite(&mut self, index: usize) {
        let Some(sprite) = self.sprites.get(index).and_then(|s| s.as_ref()) else {
            return;
        };
        let level = sprite.level;
        let (min_x, max_x) = (sprite.min_tile_x, sprite.max_tile_x);
        let (min_z, max_z) = (sprite.min_tile_z, sprite.max_tile_z);
        for tx in min_x..=max_x {
            for tz in min_z..=max_z {
                self.remove_sprite_from_tile(level, tx, tz, index);
            }
        }
        self.sprites[index] = None;
    }

    fn remove_sprite_from_tile(&mut self, level: i32, tx: i32, tz: i32, index: usize) {
        let Some(tile) = self
            .squares
            .slot_mut(level as usize, tx as usize, tz as usize)
        else {
            return;
        };
        remove_tile_sprite(tile, index);
        tile.sprite_spans = 0;
        for i in 0..tile.sprite_count as usize {
            tile.sprite_spans |= tile.sprite_span[i];
        }
    }

    /// `updateMousePicking(mouseX, mouseY)` from client-ts: arm the pick and
    /// reset the ground answer. Stays on the sim half — `doAction` (sim)
    /// arms it with the click coords; the render pass raycasts it and
    /// writes `ground_x`/`ground_z` for `game_loop` (sim) to consume.
    pub fn update_mouse_picking(&mut self, mouse_x: i32, mouse_y: i32) {
        self.click = true;
        self.click_x = mouse_x;
        self.click_y = mouse_y;
        self.ground_x = -1;
        self.ground_z = -1;
    }
}

fn sprite_spans(footprint: SpriteFootprint, tx: i32, tz: i32) -> i32 {
    let mut spans = 0i32;
    if tx > footprint.min_tile_x {
        spans |= 0x1;
    }
    if tx < footprint.max_tile_x {
        spans += 0x4;
    }
    if tz > footprint.min_tile_z {
        spans += 0x8;
    }
    if tz < footprint.max_tile_z {
        spans += 0x2;
    }
    spans
}

fn remove_tile_sprite(tile: &mut Square, index: usize) {
    for i in 0..tile.sprite_count as usize {
        if tile.sprite(i) == Some(index) {
            tile.sprite_count -= 1;
            for j in i..tile.sprite_count as usize {
                tile.set_sprite(j, tile.sprite(j + 1));
                tile.sprite_span[j] = tile.sprite_span[j + 1];
            }
            tile.set_sprite(tile.sprite_count as usize, None);
            break;
        }
    }
}

#[cfg(test)]
mod sprite_reuse_tests {
    use super::*;

    /// A level-0 sprite covering the single tile `(tile, tile)`, centred on
    /// it, with `typecode`.
    fn tile_sprite(tile: i32, typecode: i32) -> Sprite {
        let centre = tile * 128 + 64;
        let span = TileSpan {
            min_x: tile,
            max_x: tile,
            min_z: tile,
            max_z: tile,
        };
        Sprite::new(SpriteSpec {
            level: 0,
            pos: [centre, 0, centre],
            yaw: 0,
            span,
            typecode,
            typecode2: 0,
            heights: ZERO_HEIGHTS,
        })
    }

    #[test]
    fn dynamic_sprite_slots_stay_bounded_across_frames() {
        let mut world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        assert_eq!(world.dynamic_sprite_storage_bytes(), 0);
        let mut render = crate::render::world::RenderWorld::new();
        let static_index = world.set_sprite(tile_sprite(0, 1), false).unwrap();
        assert_eq!(world.dynamic_sprite_storage_bytes(), 0);
        for _ in 0..1000 {
            let index = world.set_sprite(tile_sprite(1, 2), true).unwrap();
            render
                .set_sprite_model(&world, index, None)
                .expect("unscoped sprite clear stays within its render budget");
            assert_eq!(world.last_sprite_index(), Some(index));
            render.remove_sprites(&mut world);
            assert!(world.sprites[static_index].is_some());
            assert_eq!(world.square(0, 1, 1).unwrap().sprite_count, 0);
            assert_eq!(world.dynamic_count(), 0);
            assert_eq!(
                world.dynamic_sprite_storage_bytes(),
                MAX_DYNAMIC_SPRITES * std::mem::size_of::<Option<usize>>()
            );
        }
        assert_eq!(
            world.sprites.len(),
            2,
            "one static and one reusable dynamic slot"
        );
        // Repeated teardown cannot enqueue the same free index twice.
        render.remove_sprites(&mut world);
        assert_eq!(world.free_dynamic_sprites.len(), 1);
        world.reset_map();
        assert!(world.free_dynamic_sprites.is_empty());
        assert_eq!(world.last_sprite_index(), None);
        assert_eq!(world.set_sprite(tile_sprite(0, 3), true), Some(0));
        let independent = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        assert!(independent.sprites.is_empty());
        assert!(independent.free_dynamic_sprites.is_empty());
    }

    #[test]
    fn detach_releases_draw_storage_and_keeps_static_scene_for_reattach() {
        let mut world = World::new(vec![vec![vec![0; 5]; 5]], 4, 1, 4);
        let static_index = world.set_sprite(tile_sprite(0, 1), false).unwrap();
        let dynamic = world.set_sprite(tile_sprite(1, 2), true).unwrap();
        let generation = world.static_loc_generation();
        assert_eq!(world.dynamic_count(), 1);
        assert!(world.dynamic_sprite_storage_bytes() > 0);
        world.dematerialize_overlay();
        world.dematerialize_overlay();
        assert_eq!(world.dynamic_sprite_storage_bytes(), 0);
        assert_eq!(world.dynamic_count(), 0);
        assert_eq!(world.static_loc_generation(), generation);
        assert!(world.sprites[static_index].is_some());
        assert!(world.sprites[dynamic].is_none());
        assert_eq!(world.square(0, 1, 1).unwrap().sprite_count, 0);
        assert_eq!(world.free_dynamic_sprites, [dynamic]);
        let reattached = world.set_sprite(tile_sprite(1, 2), true).unwrap();
        assert_eq!(reattached, dynamic);
        // A map reset discards old render indices before arena indices can
        // be reused by the replacement scene.
        world.reset_map();
        let replacement = world.set_sprite(tile_sprite(0, 3), false).unwrap();
        world.dematerialize_overlay();
        assert_eq!(world.dynamic_sprite_storage_bytes(), 0);
        assert!(world.sprites[replacement].is_some());
    }
}
