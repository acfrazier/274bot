use super::*;

/// Per-bot tile states that differ from the shared base. Empty (and
/// allocation-free) until the first loc change.
#[derive(Default)]
pub struct LocOverlay {
    pub(super) tiles: HashMap<(u8, u8, u8), TileLocs>,
}

impl LocOverlay {
    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tiles.len()
    }

    pub fn clear(&mut self) {
        self.tiles = HashMap::new();
    }

    pub fn tile(&self, level: i32, x: i32, z: i32) -> Option<&TileLocs> {
        if !in_area(level, x, z) {
            return None;
        }
        self.tiles.get(&(level as u8, x as u8, z as u8))
    }

    /// Changed tiles, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = ((i32, i32, i32), &TileLocs)> {
        self.tiles
            .iter()
            .map(|(&(l, x, z), tile)| ((i32::from(l), i32::from(x), i32::from(z)), tile))
    }
}

/// One tile's effective loc state: the overlay copy when the tile changed,
/// else the shared base.
#[derive(Clone, Copy)]
pub struct TileView<'a> {
    base: &'a SharedRegionBase,
    overlay: Option<&'a TileLocs>,
    level: i32,
    x: i32,
    z: i32,
}

impl<'a> TileView<'a> {
    pub fn new(
        base: &'a SharedRegionBase,
        overlay: &'a LocOverlay,
        level: i32,
        x: i32,
        z: i32,
    ) -> Self {
        TileView {
            base,
            overlay: overlay.tile(level, x, z),
            level,
            x,
            z,
        }
    }

    pub fn wall(&self) -> Option<LocWord> {
        match self.overlay {
            Some(tile) => tile.wall,
            None => self.base.word(self.level, self.x, self.z, slot::WALL),
        }
    }

    pub fn decor(&self) -> Option<LocWord> {
        match self.overlay {
            Some(tile) => tile.decor,
            None => self.base.word(self.level, self.x, self.z, slot::WALL_DECOR),
        }
    }

    pub fn ground_decor(&self) -> Option<LocWord> {
        match self.overlay {
            Some(tile) => tile.ground_decor,
            None => self
                .base
                .word(self.level, self.x, self.z, slot::GROUND_DECOR),
        }
    }

    /// `World::get_scene`: the first loc sprite anchored on this tile.
    pub fn scene_sprite(&self) -> Option<SceneSprite> {
        let (x, z) = (self.x, self.z);
        match self.overlay {
            Some(tile) => tile.sprites.iter().find(|s| s.anchored_at(x, z)).copied(),
            None => self
                .base
                .tile_sprites(self.level, x, z)
                .find(|s| s.anchored_at(x, z))
                .copied(),
        }
    }

    pub fn scene(&self) -> Option<LocWord> {
        self.scene_sprite().map(|s| s.word())
    }

    /// `World::type_code2`: the info byte of the layer carrying `typecode`,
    /// or -1.
    pub fn type_code2(&self, typecode: i32) -> i32 {
        for word in [self.wall(), self.decor(), self.ground_decor()]
            .into_iter()
            .flatten()
        {
            if word.typecode == typecode {
                return i32::from(word.info);
            }
        }
        let info = match self.overlay {
            Some(tile) => tile
                .sprites
                .iter()
                .find(|s| s.typecode == typecode)
                .map(|s| s.info),
            None => self
                .base
                .tile_sprites(self.level, self.x, self.z)
                .find(|s| s.typecode == typecode)
                .map(|s| s.info),
        };
        info.map_or(-1, i32::from)
    }

    pub(super) fn sprite_count(&self) -> usize {
        match self.overlay {
            Some(tile) => tile.sprites.len(),
            None => self.base.tile_sprites(self.level, self.x, self.z).count(),
        }
    }
}
