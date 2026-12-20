use super::*;

/// Applies `World`'s loc mutations to a bot's overlay.
pub struct OverlaySink<'a> {
    pub base: &'a SharedRegionBase,
    pub overlay: &'a mut LocOverlay,
}

impl OverlaySink<'_> {
    fn view(&self, level: i32, x: i32, z: i32) -> TileView<'_> {
        TileView::new(self.base, self.overlay, level, x, z)
    }

    fn edit(&mut self, level: i32, x: i32, z: i32, f: impl FnOnce(&mut TileLocs)) {
        if !in_area(level, x, z) {
            return;
        }
        let key = (level as u8, x as u8, z as u8);
        let base = self.base;
        let tile = self
            .overlay
            .tiles
            .entry(key)
            .or_insert_with(|| base.tile_locs(level, x, z));
        f(tile);
        if *tile == base.tile_locs(level, x, z) {
            self.overlay.tiles.remove(&key);
        }
    }

    pub fn wall_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.view(level, x, z).wall().map_or(0, |w| w.typecode)
    }

    pub fn decor_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.view(level, x, z).decor().map_or(0, |w| w.typecode)
    }

    pub fn scene_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.view(level, x, z).scene().map_or(0, |w| w.typecode)
    }

    pub fn gd_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.view(level, x, z)
            .ground_decor()
            .map_or(0, |w| w.typecode)
    }

    pub fn type_code2(&self, level: i32, x: i32, z: i32, typecode: i32) -> i32 {
        self.view(level, x, z).type_code2(typecode)
    }

    pub fn del_wall(&mut self, level: i32, x: i32, z: i32) {
        self.edit(level, x, z, |tile| tile.wall = None);
    }

    pub fn del_decor(&mut self, level: i32, x: i32, z: i32) {
        self.edit(level, x, z, |tile| tile.decor = None);
    }

    pub fn del_ground_decor(&mut self, level: i32, x: i32, z: i32) {
        self.edit(level, x, z, |tile| tile.ground_decor = None);
    }

    /// `World::del_loc` + `del_sprite`: remove the first sprite anchored on
    /// the tile from every tile of its footprint on the sprite's own level.
    pub fn del_loc(&mut self, level: i32, x: i32, z: i32) {
        let Some(sprite) = self.view(level, x, z).scene_sprite() else {
            return;
        };
        for tx in i32::from(sprite.min_x)..=i32::from(sprite.max_x) {
            for tz in i32::from(sprite.min_z)..=i32::from(sprite.max_z) {
                self.delete_sprite_at(sprite, tx, tz);
            }
        }
    }

    fn delete_sprite_at(&mut self, sprite: SceneSprite, tx: i32, tz: i32) {
        if !self.sprite_present(sprite, tx, tz) {
            return;
        }
        self.edit(i32::from(sprite.level), tx, tz, |tile| {
            remove_sprite(tile, sprite);
        });
    }

    fn sprite_present(&self, sprite: SceneSprite, tx: i32, tz: i32) -> bool {
        match self.overlay.tile(i32::from(sprite.level), tx, tz) {
            Some(tile) => tile.sprites.contains(&sprite),
            None => self
                .base
                .tile_sprites(i32::from(sprite.level), tx, tz)
                .any(|s| *s == sprite),
        }
    }
}

fn remove_sprite(tile: &mut TileLocs, sprite: SceneSprite) {
    if let Some(at) = tile.sprites.iter().position(|s| *s == sprite) {
        tile.sprites.remove(at);
    }
}

impl LocPlacer for OverlaySink<'_> {
    fn placed_wall_type(&self, level: i32, x: i32, z: i32) -> i32 {
        self.wall_type(level, x, z)
    }

    fn place_wall(&mut self, level: i32, x: i32, z: i32, _: i32, _: i32, p: &Placement) {
        let word = p.word();
        self.edit(level, x, z, |tile| tile.wall = Some(word));
    }

    fn place_decor(&mut self, level: i32, x: i32, z: i32, _: DecorGeometry, p: &Placement) {
        let word = p.word();
        self.edit(level, x, z, |tile| tile.decor = Some(word));
    }

    fn place_ground_decor(&mut self, level: i32, x: i32, z: i32, p: &Placement) {
        let word = p.word();
        self.edit(level, x, z, |tile| tile.ground_decor = Some(word));
    }

    fn place_scenery(
        &mut self,
        level: i32,
        x: i32,
        z: i32,
        footprint: SceneryFootprint,
        p: &Placement,
    ) -> bool {
        let SceneryFootprint { width, length, .. } = footprint;
        for tx in x..x + width {
            for tz in z..z + length {
                if tx < 0 || tz < 0 || tx >= SIZE as i32 || tz >= SIZE as i32 {
                    return false;
                }
                if self.view(level, tx, tz).sprite_count() >= MAX_TILE_SPRITES {
                    return false;
                }
            }
        }
        let sprite = SceneSprite {
            typecode: p.typecode,
            info: p.typecode2 as u8,
            level: level as i8,
            min_x: x as u8,
            min_z: z as u8,
            max_x: (x + width - 1) as u8,
            max_z: (z + length - 1) as u8,
        };
        for tx in x..x + width {
            for tz in z..z + length {
                self.edit(level, tx, tz, |tile| tile.sprites.push(sprite));
            }
        }
        true
    }
}
