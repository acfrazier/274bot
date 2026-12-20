use super::super::*;
use crate::dash3d::Square;

impl Client {
    pub fn scene_model_ids(&self, model_count: usize) -> Vec<bool> {
        let mut used = vec![false; model_count];
        let Some(world) = self.world.as_deref() else {
            return used;
        };
        for level in 0..BuildArea::LEVELS {
            for x in 0..BuildArea::SIZE {
                for z in 0..BuildArea::SIZE {
                    mark_square_models(world, &self.cache, &mut used, level, x, z);
                }
            }
        }
        used
    }
}

fn mark_square_models(world: &World, cache: &Cache, used: &mut [bool], level: i32, x: i32, z: i32) {
    let mut cursor = world.square(level, x, z);
    while let Some(tile) = cursor {
        mark_tile_models(world, cache, used, tile);
        cursor = tile.linked_square.as_deref();
    }
}

fn mark_tile_models(world: &World, cache: &Cache, used: &mut [bool], tile: &Square) {
    if let Some(wall) = tile.wall.as_deref() {
        mark_loc_models(cache, used, wall.typecode);
    }
    if let Some(decor) = tile.decor.as_deref() {
        mark_loc_models(cache, used, decor.typecode);
    }
    if let Some(ground) = tile.ground_decor.as_deref() {
        mark_loc_models(cache, used, ground.typecode);
    }
    mark_tile_sprites(world, cache, used, tile);
}

fn mark_tile_sprites(world: &World, cache: &Cache, used: &mut [bool], tile: &Square) {
    for i in 0..tile.sprite_count as usize {
        let Some(index) = tile.sprite(i) else {
            continue;
        };
        let Some(sprite) = world.sprites.get(index).and_then(|s| s.as_ref()) else {
            continue;
        };
        if (sprite.typecode >> 29) & 0x3 == 2 {
            mark_loc_models(cache, used, sprite.typecode);
        }
    }
}

fn mark_loc_models(cache: &Cache, used: &mut [bool], typecode: i32) {
    let loc_id = (typecode >> 14) & 0x7fff;
    if (loc_id as usize) >= cache.locs.len() {
        return;
    }
    let loc = cache.loc(loc_id as usize);
    let Some(models) = &loc.model else {
        return;
    };
    for &model in models {
        let id = (model & 0xffff) as usize;
        if id < used.len() {
            used[id] = true;
        }
    }
}
