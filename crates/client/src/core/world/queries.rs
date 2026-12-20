use super::*;

impl World {
    /// Observation generation for static scenery add/remove/reset. Render
    /// stamps and dynamic sprite reuse do not use this counter.
    pub fn static_loc_generation(&self) -> u64 {
        self.static_loc_generation
    }

    pub(super) fn bump_static_loc_generation(&mut self) {
        self.static_loc_generation = self.static_loc_generation.wrapping_add(1);
    }

    /// Read access to one tile (`squares` is private; the scene tests and
    /// `mapBuild`-adjacent queries read through this).
    #[inline]
    pub fn square(&self, level: i32, x: i32, z: i32) -> Option<&Square> {
        self.squares
            .slot(level as usize, x as usize, z as usize)
            .as_deref()
    }

    /// `groundh[level][x][z]` read (guarded like `ground_h`; the field is
    /// `pub(crate)` for `Client::map_build`, external tests read through
    /// this).
    pub fn groundh_at(&self, level: i32, x: i32, z: i32) -> i32 {
        ground_h(self, level, x, z)
    }

    /// Number of live dynamic sprites (`dynamic_sprites` is private).
    pub fn dynamic_count(&self) -> i32 {
        self.dynamic_count
    }

    /// Bytes reserved for transient draw-sprite indices, excluding allocator overhead.
    /// This diagnostic does not count the simulation's shared sprite arena.
    pub fn dynamic_sprite_storage_bytes(&self) -> usize {
        self.dynamic_sprites.capacity() * std::mem::size_of::<Option<usize>>()
    }

    pub fn get_wall(&self, level: i32, x: i32, z: i32) -> Option<&Wall> {
        self.squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()
            .and_then(|tile| tile.wall.as_deref())
    }

    pub fn get_wall_mut(&mut self, level: i32, x: i32, z: i32) -> Option<&mut Wall> {
        self.squares
            .slot_mut(level as usize, x as usize, z as usize)
            .as_mut()
            .and_then(|tile| tile.wall.as_deref_mut())
    }

    pub fn get_decor(&self, level: i32, x: i32, z: i32) -> Option<&Decor> {
        self.squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()
            .and_then(|tile| tile.decor.as_deref())
    }

    pub fn get_decor_mut(&mut self, level: i32, x: i32, z: i32) -> Option<&mut Decor> {
        self.squares
            .slot_mut(level as usize, x as usize, z as usize)
            .as_mut()
            .and_then(|tile| tile.decor.as_deref_mut())
    }

    pub fn get_scene(&self, level: i32, x: i32, z: i32) -> Option<&Sprite> {
        let tile = self
            .squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()?;
        for l in 0..tile.sprite_count as usize {
            if let Some(idx) = tile.sprite(l) {
                if let Some(sprite) = &self.sprites[idx] {
                    if (sprite.typecode >> 29) & 0x3 == 2
                        && sprite.min_tile_x == x
                        && sprite.min_tile_z == z
                    {
                        return Some(sprite);
                    }
                }
            }
        }
        None
    }

    pub fn get_scene_mut(&mut self, level: i32, x: i32, z: i32) -> Option<&mut Sprite> {
        let tile = self
            .squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()?;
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
        self.sprites[found?].as_mut()
    }

    pub fn get_gd(&self, level: i32, x: i32, z: i32) -> Option<&GroundDecor> {
        self.squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()
            .and_then(|tile| tile.ground_decor.as_deref())
    }

    pub fn get_gd_mut(&mut self, level: i32, x: i32, z: i32) -> Option<&mut GroundDecor> {
        self.squares
            .slot_mut(level as usize, x as usize, z as usize)
            .as_mut()
            .and_then(|tile| tile.ground_decor.as_deref_mut())
    }

    pub fn wall_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()
            .and_then(|tile| tile.wall.as_deref())
            .map_or(0, |wall| wall.typecode)
    }

    pub fn decor_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()
            .and_then(|tile| tile.decor.as_deref())
            .map_or(0, |decor| decor.typecode)
    }

    /// `Client.groundObj[level][x][z]` presence for the minimap dots (TS
    /// minimapDraw 11317-11325). Bounds-checked like `tile_at`.
    pub fn ground_object_at(&self, level: i32, x: i32, z: i32) -> Option<&GroundObject> {
        tile_at(&self.squares, level, x, z).and_then(|tile| tile.ground_object.as_deref())
    }

    pub fn scene_type(&self, level: i32, x: i32, z: i32) -> i32 {
        let Some(tile) = self
            .squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()
        else {
            return 0;
        };
        for l in 0..tile.sprite_count as usize {
            if let Some(idx) = tile.sprite(l) {
                if let Some(sprite) = &self.sprites[idx] {
                    if (sprite.typecode >> 29) & 0x3 == 2
                        && sprite.min_tile_x == x
                        && sprite.min_tile_z == z
                    {
                        return sprite.typecode;
                    }
                }
            }
        }
        0
    }

    pub fn gd_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()
            .and_then(|tile| tile.ground_decor.as_deref())
            .map_or(0, |gd| gd.typecode)
    }

    pub fn type_code2(&self, level: i32, x: i32, z: i32, typecode: i32) -> i32 {
        let Some(tile) = self
            .squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()
        else {
            return -1;
        };
        if let Some(wall) = &tile.wall {
            if wall.typecode == typecode {
                return wall.typecode2 & 0xff;
            }
        }
        if let Some(decor) = &tile.decor {
            if decor.typecode == typecode {
                return decor.typecode2 & 0xff;
            }
        }
        if let Some(gd) = &tile.ground_decor {
            if gd.typecode == typecode {
                return gd.typecode2 & 0xff;
            }
        }
        for i in 0..tile.sprite_count as usize {
            if let Some(idx) = tile.sprite(i) {
                if let Some(sprite) = &self.sprites[idx] {
                    if sprite.typecode == typecode {
                        return sprite.typecode2 & 0xff;
                    }
                }
            }
        }
        -1
    }

    /// The arena index of the scene sprite on a tile (`get_scene`'s
    /// match), for the render side / tests to attach the sprite's model to
    /// the parallel `sprite_models` arena.
    pub fn scene_sprite_index(&self, level: i32, x: i32, z: i32) -> Option<usize> {
        let tile = self
            .squares
            .slot(level as usize, x as usize, z as usize)
            .as_ref()?;
        for l in 0..tile.sprite_count as usize {
            if let Some(idx) = tile.sprite(l) {
                if let Some(sprite) = &self.sprites[idx] {
                    if (sprite.typecode >> 29) & 0x3 == 2
                        && sprite.min_tile_x == x
                        && sprite.min_tile_z == z
                    {
                        return Some(idx);
                    }
                }
            }
        }
        None
    }

    /// The most recently inserted sprite index, including a reused dynamic
    /// slot. Render-side models attach through this or add_dynamic's result.
    pub fn last_sprite_index(&self) -> Option<usize> {
        self.last_sprite
    }

    /// Generation of a tile loc layer for the renderer's lazy model cache.
    /// Scene sprites carry their generation on the sprite instead.
    pub fn loc_model_stamp(&self, level: i32, x: i32, z: i32, layer: i32) -> i32 {
        tile_at(&self.squares, level, x, z)
            .map(|t| match layer {
                LocLayer::WALL => t.wall_model_stamp,
                LocLayer::WALL_DECOR => t.decor_model_stamp,
                LocLayer::GROUND_DECOR => t.gd_model_stamp,
                _ => unreachable!("scene sprite stamps live on the sprite"),
            })
            .unwrap_or(i32::MIN)
    }
}
