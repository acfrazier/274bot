use super::*;

use crate::dash3d::LocLayer;

/// Visit every occupied layer of `level` in snapshot sweep order: x, then
/// z, then wall, scene sprite, ground decoration, wall decoration. `f`
/// receives `(x, z, layer, word)` with `layer` a `LocLayer` constant.
pub fn for_each_loc_on_level(
    base: &SharedRegionBase,
    overlay: &LocOverlay,
    level: i32,
    mut f: impl FnMut(i32, i32, i32, LocWord),
) {
    if !(0..LEVELS as i32).contains(&level) {
        return;
    }
    let column = level_column(base, level);
    if overlay.is_empty() {
        sweep_base(base, column, &mut f);
    } else {
        sweep_overlay(base, overlay, column, level, &mut f);
    }
}

fn level_column(base: &SharedRegionBase, level: i32) -> &[PackedStaticLoc] {
    let start = base.row_offsets[level as usize * SIZE] as usize;
    let end = base.row_offsets[(level as usize + 1) * SIZE] as usize;
    &base.static_locs[start..end]
}

fn emit_tile<F: FnMut(i32, i32, i32, LocWord)>(x: i32, z: i32, tile: &TileLocs, f: &mut F) {
    if let Some(word) = tile.wall {
        f(x, z, LocLayer::WALL, word);
    }
    if let Some(sprite) = tile.sprites.iter().find(|s| s.anchored_at(x, z)) {
        f(x, z, LocLayer::GROUND, sprite.word());
    }
    if let Some(word) = tile.ground_decor {
        f(x, z, LocLayer::GROUND_DECOR, word);
    }
    if let Some(word) = tile.decor {
        f(x, z, LocLayer::WALL_DECOR, word);
    }
}

fn emit_word<F: FnMut(i32, i32, i32, LocWord)>(x: i32, z: i32, loc: PackedStaticLoc, f: &mut F) {
    let layer = match loc.slot() {
        slot::WALL => LocLayer::WALL,
        slot::GROUND_DECOR => LocLayer::GROUND_DECOR,
        _ => LocLayer::WALL_DECOR,
    };
    f(
        x,
        z,
        layer,
        LocWord {
            typecode: loc.value,
            info: loc.info,
        },
    );
}

fn sweep_base<F: FnMut(i32, i32, i32, LocWord)>(
    base: &SharedRegionBase,
    column: &[PackedStaticLoc],
    f: &mut F,
) {
    let mut i = 0;
    while i < column.len() {
        let (x, z) = (column[i].x, column[i].z);
        let (xi, zi) = (i32::from(x), i32::from(z));
        let mut scene_done = false;
        while i < column.len() && column[i].x == x && column[i].z == z {
            let loc = column[i];
            if loc.slot() == slot::SPRITE {
                let sprite = &base.sprites[loc.value as usize];
                if !scene_done && sprite.anchored_at(xi, zi) {
                    scene_done = true;
                    f(xi, zi, LocLayer::GROUND, sprite.word());
                }
            } else {
                emit_word(xi, zi, loc, f);
            }
            i += 1;
        }
    }
}

fn changed_columns(overlay: &LocOverlay, level: i32) -> Vec<(u8, u8)> {
    let mut changed: Vec<(u8, u8)> = overlay
        .tiles
        .keys()
        .filter(|(l, _, _)| i32::from(*l) == level)
        .map(|&(_, x, z)| (x, z))
        .collect();
    changed.sort_unstable();
    changed
}

fn sweep_overlay<F: FnMut(i32, i32, i32, LocWord)>(
    base: &SharedRegionBase,
    overlay: &LocOverlay,
    column: &[PackedStaticLoc],
    level: i32,
    f: &mut F,
) {
    let changed = changed_columns(overlay, level);
    let mut next_changed = changed.iter().peekable();
    let mut i = 0;
    loop {
        let base_tile = column.get(i).map(|loc| (loc.x, loc.z));
        let changed_tile = next_changed.peek().map(|c| **c);
        let tile = match (base_tile, changed_tile) {
            (None, None) => break,
            (Some(b), Some(c)) if c <= b => c,
            (Some(b), _) => b,
            (None, Some(c)) => c,
        };
        let (xi, zi) = (i32::from(tile.0), i32::from(tile.1));
        while i < column.len() && (column[i].x, column[i].z) == tile {
            i += 1;
        }
        if changed_tile == Some(tile) {
            next_changed.next();
            let locs = overlay
                .tiles
                .get(&(level as u8, tile.0, tile.1))
                .expect("changed key is present");
            emit_tile(xi, zi, locs, f);
        } else {
            let locs = base.tile_locs(level, xi, zi);
            emit_tile(xi, zi, &locs, f);
        }
    }
}
