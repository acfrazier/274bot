//! Random walkable seed tiles for the 50-box wall (nav world, else Lumbridge).

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use api::snapshot::WorldTile;
use nav_planner::paint::{bake_reach, can_step_off, reached};
use nav_planner::world::NavWorld;

/// Lumbridge courtyard fallback when no nav pack is on disk.
const LUMBRIDGE: WorldTile = WorldTile {
    x: 3220,
    z: 3218,
    level: 0,
};

fn pack_path() -> PathBuf {
    match std::env::var("NAV_PACK") {
        Ok(p) => PathBuf::from(p),
        Err(_) => match client_adapter::transport::operator_home() {
            Ok(home) => PathBuf::from(format!("{home}/.274bot/274bot.navpack")),
            Err(_) => PathBuf::from(".274bot/274bot.navpack"),
        },
    }
}

/// Level-0 tiles a stress50 bot may `::tele` onto: standable, in the
/// transport-connected `step_ok` flood (reach overlay, paint-only for
/// `find`), and able to walk off. Open bbox zeros that are not in the
/// graph (mapsquare holes, ocean) are not seeds — those look walkable
/// in the pack and render as empty 104s.
fn walkable_seeds(world: &NavWorld) -> Vec<WorldTile> {
    let c = &world.collision;
    let bits = bake_reach(c, &world.graph);
    let o = c.origin;
    let mut seeds = Vec::new();
    for z in 0..c.height {
        for x in 0..c.width {
            let t = WorldTile {
                x: o.x + x as i32,
                z: o.z + z as i32,
                level: o.level,
            };
            if c.standable(t) && reached(&bits, c, t) && can_step_off(c, t) {
                seeds.push(t);
            }
        }
    }
    seeds
}

pub(crate) fn shuffled_for_world(world: Option<&NavWorld>) -> Vec<WorldTile> {
    let mut tiles = world.map(walkable_seeds).unwrap_or_default();
    if tiles.is_empty() {
        tiles.push(LUMBRIDGE);
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(1);
    let mut rng = nanos ^ 0x9e37_79b9_7f4a_7c15;
    for i in (1..tiles.len()).rev() {
        rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
        let j = (rng as usize) % (i + 1);
        tiles.swap(i, j);
    }
    tiles
}

fn shuffled_walkable() -> &'static [WorldTile] {
    static TILES: OnceLock<Vec<WorldTile>> = OnceLock::new();
    TILES.get_or_init(|| shuffled_for_world(NavWorld::load_pack(&pack_path()).ok().as_ref()))
}

/// A walkable tile for this uid (stable for the process, shuffled pack).
pub fn scatter_tile_for(uid: i32) -> WorldTile {
    let tiles = shuffled_walkable();
    tiles[(uid.unsigned_abs() as usize) % tiles.len()]
}

/// `::tele` payload for tests.
pub fn tele_args(tile: WorldTile) -> String {
    api::interact::tele_args(tile.level, tile.x, tile.z)
}
