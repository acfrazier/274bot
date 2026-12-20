//! Loc queries the simulation asks: wall/decor/scene/gd types, loc words,
//! sprites, and layer sweeps. Reads the 3D world when resident, otherwise
//! the shared region plus this client's loc overlay.
use super::*;
use crate::core::region_cache::{for_each_loc_on_level, LocWord, SceneSprite, TileView};

impl Client {
    pub(super) fn tile_view(&self, level: i32, x: i32, z: i32) -> TileView<'_> {
        TileView::new(&self.region, &self.loc_overlay, level, x, z)
    }

    /// `World.wallType`: the wall typecode on a tile, or 0.
    pub fn wall_type(&self, level: i32, x: i32, z: i32) -> i32 {
        match self.world.as_deref() {
            Some(world) => world.wall_type(level, x, z),
            None => self.tile_view(level, x, z).wall().map_or(0, |w| w.typecode),
        }
    }

    /// `World.decorType`.
    pub fn decor_type(&self, level: i32, x: i32, z: i32) -> i32 {
        match self.world.as_deref() {
            Some(world) => world.decor_type(level, x, z),
            None => self
                .tile_view(level, x, z)
                .decor()
                .map_or(0, |w| w.typecode),
        }
    }

    /// `World.sceneType`: the first scenery sprite anchored on the tile.
    pub fn scene_type(&self, level: i32, x: i32, z: i32) -> i32 {
        match self.world.as_deref() {
            Some(world) => world.scene_type(level, x, z),
            None => self
                .tile_view(level, x, z)
                .scene()
                .map_or(0, |w| w.typecode),
        }
    }

    /// `World.gdType`.
    pub fn gd_type(&self, level: i32, x: i32, z: i32) -> i32 {
        match self.world.as_deref() {
            Some(world) => world.gd_type(level, x, z),
            None => self
                .tile_view(level, x, z)
                .ground_decor()
                .map_or(0, |w| w.typecode),
        }
    }

    /// `World.typeCode2`: the `(angle << 6) | shape` byte of the layer
    /// carrying `typecode` on a tile, or -1.
    pub fn type_code2(&self, level: i32, x: i32, z: i32, typecode: i32) -> i32 {
        match self.world.as_deref() {
            Some(world) => world.type_code2(level, x, z, typecode),
            None => self.tile_view(level, x, z).type_code2(typecode),
        }
    }

    /// The typecode and info byte on one tile layer (`LocLayer` constant).
    pub fn loc_word(&self, level: i32, x: i32, z: i32, layer: i32) -> Option<LocWord> {
        let word = |typecode: i32, typecode2: i32| LocWord {
            typecode,
            info: typecode2 as u8,
        };
        if let Some(world) = self.world.as_deref() {
            return match layer {
                LocLayer::WALL => world
                    .get_wall(level, x, z)
                    .map(|w| word(w.typecode, w.typecode2)),
                LocLayer::WALL_DECOR => world
                    .get_decor(level, x, z)
                    .map(|w| word(w.typecode, w.typecode2)),
                LocLayer::GROUND => world
                    .get_scene(level, x, z)
                    .map(|w| word(w.typecode, w.typecode2)),
                _ => world
                    .get_gd(level, x, z)
                    .map(|w| word(w.typecode, w.typecode2)),
            };
        }
        let view = self.tile_view(level, x, z);
        match layer {
            LocLayer::WALL => view.wall(),
            LocLayer::WALL_DECOR => view.decor(),
            LocLayer::GROUND => view.scene(),
            _ => view.ground_decor(),
        }
    }

    /// The scenery sprite `scene_type` reads, with its footprint.
    pub fn scene_sprite(&self, level: i32, x: i32, z: i32) -> Option<SceneSprite> {
        if let Some(world) = self.world.as_deref() {
            return world.get_scene(level, x, z).map(|s| SceneSprite {
                typecode: s.typecode,
                info: s.typecode2 as u8,
                level: s.level as i8,
                min_x: s.min_tile_x as u8,
                min_z: s.min_tile_z as u8,
                max_x: s.max_tile_x as u8,
                max_z: s.max_tile_z as u8,
            });
        }
        self.tile_view(level, x, z).scene_sprite()
    }

    /// Every occupied loc layer of `level` in sweep order (x, z, then wall,
    /// scenery, ground decoration, wall decoration): `f(x, z, layer, word)`.
    pub fn for_each_loc_on_level(&self, level: i32, mut f: impl FnMut(i32, i32, i32, LocWord)) {
        if self.world.is_none() {
            for_each_loc_on_level(&self.region, &self.loc_overlay, level, f);
            return;
        }
        if !(0..BuildArea::LEVELS).contains(&level) {
            return;
        }
        for x in 0..BuildArea::SIZE {
            for z in 0..BuildArea::SIZE {
                for layer in [
                    LocLayer::WALL,
                    LocLayer::GROUND,
                    LocLayer::GROUND_DECOR,
                    LocLayer::WALL_DECOR,
                ] {
                    if let Some(word) = self.loc_word(level, x, z, layer) {
                        f(x, z, layer, word);
                    }
                }
            }
        }
    }

    pub(super) fn layer_type(&self, level: i32, x: i32, z: i32, layer: i32) -> i32 {
        match layer {
            LocLayer::WALL => self.wall_type(level, x, z),
            // TS `decorType(level, z, x)` swaps its parameter names but
            // indexes `squares[level][x][z]`; call with tile x, z.
            LocLayer::WALL_DECOR => self.decor_type(level, x, z),
            LocLayer::GROUND => self.scene_type(level, x, z),
            LocLayer::GROUND_DECOR => self.gd_type(level, x, z),
            _ => 0,
        }
    }
}
