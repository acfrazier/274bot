//! Re-apply the loc overlay onto a freshly built world: walls and ground
//! decoration, removed sprites, added sprites, then wall decoration (whose
//! offset reads the wall).
use std::collections::HashSet;

use super::types::*;
use super::*;
use crate::core::build::{LocChangeSpec, LocInstance};
use crate::core::region_cache::{SceneSprite, TileLocs};

impl Client {
    /// Re-apply the loc overlay onto a freshly built world.
    pub(super) fn replay_overlay(&self, world: &mut World) {
        if self.loc_overlay.is_empty() {
            return;
        }
        let mut tiles: Vec<((i32, i32, i32), &TileLocs)> = self.loc_overlay.iter().collect();
        tiles.sort_unstable_by_key(|(key, _)| *key);

        self.replay_tiles(&tiles, world);
        self.replay_wall_decor(&tiles, world);
    }

    /// Place one loc word onto the world, adjusting the tile level for the
    /// LINK_BELOW flag.
    fn place_overlay_loc(&self, world: &mut World, level: i32, x: i32, z: i32, word: LocWord) {
        let (id, shape, angle) = loc_parts(word);
        let tile_level = if level < 3
            && self.mapl[1][x as usize][z as usize] as i32 & MapFlag::LINK_BELOW != 0
        {
            level + 1
        } else {
            level
        };
        ClientBuild::change_loc_unchecked(
            &self.cache,
            world,
            None,
            &self.groundh,
            LocChangeSpec {
                placed: LocInstance {
                    level,
                    x,
                    z,
                    id,
                    shape,
                    angle,
                },
                true_level: tile_level,
                loop_cycle: self.loop_cycle,
            },
        );
    }

    /// Read a loc word from a world tile layer.
    fn world_word(world: &World, level: i32, x: i32, z: i32, layer: i32) -> Option<LocWord> {
        let word = |typecode: i32, typecode2: i32| LocWord {
            typecode,
            info: typecode2 as u8,
        };
        match layer {
            LocLayer::WALL => world
                .get_wall(level, x, z)
                .map(|w| word(w.typecode, w.typecode2)),
            LocLayer::GROUND_DECOR => world
                .get_gd(level, x, z)
                .map(|w| word(w.typecode, w.typecode2)),
            LocLayer::WALL_DECOR => world
                .get_decor(level, x, z)
                .map(|w| word(w.typecode, w.typecode2)),
            _ => None,
        }
    }

    fn replay_tile(&self, level: i32, x: i32, z: i32, want: &TileLocs, world: &mut World) {
        let wall = Self::world_word(world, level, x, z, LocLayer::WALL);
        if wall != want.wall {
            world.del_wall(level, x, z);
            if let Some(w) = want.wall {
                self.place_overlay_loc(world, level, x, z, w);
            }
        }
        let gd = Self::world_word(world, level, x, z, LocLayer::GROUND_DECOR);
        if gd != want.ground_decor {
            world.del_ground_decor(level, x, z);
            if let Some(w) = want.ground_decor {
                self.place_overlay_loc(world, level, x, z, w);
            }
        }
        let mut wanted = want.sprites.clone();
        for index in world_tile_sprites(world, level, x, z) {
            let Some(sprite) = world.sprites[index].as_ref() else {
                continue;
            };
            let held = scene_sprite_of(sprite);
            match wanted.iter().position(|s| *s == held) {
                Some(at) => {
                    wanted.remove(at);
                }
                None => world.del_sprite(index),
            }
        }
    }

    fn replay_tiles(&self, tiles: &[((i32, i32, i32), &TileLocs)], world: &mut World) {
        for &((level, x, z), want) in tiles {
            self.replay_tile(level, x, z, want, world);
        }
        let mut placed = HashSet::new();
        for &((level, x, z), want) in tiles {
            let present: Vec<SceneSprite> = world_tile_sprites(world, level, x, z)
                .into_iter()
                .filter_map(|index| world.sprites[index].as_ref().map(scene_sprite_of))
                .collect();
            for sprite in &want.sprites {
                if !present.contains(sprite) && placed.insert(*sprite) {
                    self.place_overlay_loc(
                        world,
                        i32::from(sprite.level),
                        i32::from(sprite.min_x),
                        i32::from(sprite.min_z),
                        LocWord {
                            typecode: sprite.typecode,
                            info: sprite.info,
                        },
                    );
                }
            }
        }
    }

    /// Reconcile wall decoration last, since its offset reads the wall.
    fn replay_wall_decor(&self, tiles: &[((i32, i32, i32), &TileLocs)], world: &mut World) {
        for &((level, x, z), want) in tiles {
            let decor = Self::world_word(world, level, x, z, LocLayer::WALL_DECOR);
            if decor != want.decor {
                world.del_decor(level, x, z);
                if let Some(w) = want.decor {
                    self.place_overlay_loc(world, level, x, z, w);
                }
            }
        }
    }
}

/// Collect the sprite arena indices from one tile.
fn collect_tile_sprites(tile: &crate::dash3d::Square) -> Vec<usize> {
    (0..tile.sprite_count as usize)
        .filter_map(|i| tile.sprite(i))
        .collect()
}

/// The arena indices referenced from one primary tile, in slot order.
pub(super) fn world_tile_sprites(world: &World, level: i32, x: i32, z: i32) -> Vec<usize> {
    world
        .square(level, x, z)
        .map_or_else(Vec::new, collect_tile_sprites)
}

pub(super) fn scene_sprite_of(sprite: &crate::dash3d::Sprite) -> SceneSprite {
    SceneSprite {
        typecode: sprite.typecode,
        info: sprite.typecode2 as u8,
        level: sprite.level as i8,
        min_x: sprite.min_tile_x as u8,
        min_z: sprite.min_tile_z as u8,
        max_x: sprite.max_tile_x as u8,
        max_z: sprite.max_tile_z as u8,
    }
}
