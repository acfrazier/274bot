//! Read-only world projections for the Luau `api.stat`, `api.npcs`,
//! `api.locs`, `api.ground` and `api.walkable` members. Each function reads
//! the lent snapshot and allocates at most [`MAX_ROWS`] borrowed rows; none
//! mutates anything or reaches the host.
use crate::native::snapshot_source::{
    GroundItemInput, ReachViewInput, SceneEntityInput, StatInput, TileInput,
};

/// Most rows one entity read returns.
pub const MAX_ROWS: usize = 64;

/// What an entity read keeps. A field left `None` keeps every row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EntityFilter<'a> {
    /// Display name, compared ignoring ASCII case.
    pub name: Option<&'a str>,
    pub id: Option<i32>,
    /// Largest Chebyshev distance from the player, in tiles.
    pub radius: Option<i32>,
}

/// The skill row whose client name is `skill`, ignoring ASCII case.
pub fn stat<'a>(stats: &'a [StatInput<'a>], skill: &str) -> Option<&'a StatInput<'a>> {
    stats
        .iter()
        .find(|row| row.name.eq_ignore_ascii_case(skill))
}

/// The tile a scene row stands on. An actor with a posted size reports its
/// path-head south-west tile (`nx`, `nz`), the tile its server position
/// matches; every other row reports its own tile.
pub fn entity_tile(row: &SceneEntityInput<'_>) -> TileInput {
    if row.size > 0 {
        TileInput {
            x: row.nx,
            z: row.nz,
            level: row.level,
        }
    } else {
        TileInput {
            x: row.x,
            z: row.z,
            level: row.level,
        }
    }
}

type Rank = (i32, i32, i32, i32);

/// Chebyshev distance, or `None` on another level.
fn distance(here: TileInput, tile: TileInput) -> Option<i32> {
    (here.level == tile.level).then(|| (here.x - tile.x).abs().max((here.z - tile.z).abs()))
}

fn named(wanted: Option<&str>, own: Option<&str>) -> bool {
    match (wanted, own) {
        (None, _) => true,
        (Some(wanted), Some(own)) => own.eq_ignore_ascii_case(wanted),
        (Some(_), None) => false,
    }
}

fn keeps(filter: &EntityFilter<'_>, row: &SceneEntityInput<'_>, distance: i32) -> bool {
    filter.id.is_none_or(|id| row.id == id)
        && named(filter.name, row.name)
        && filter.radius.is_none_or(|radius| distance <= radius)
}

/// Keep the [`MAX_ROWS`] smallest ranks in order, so a full scene costs one
/// bounded insertion per kept candidate and no sort of the scene.
fn insert_ranked<'a, R>(best: &mut Vec<(Rank, &'a R)>, rank: Rank, row: &'a R) {
    let at = best.partition_point(|(held, _)| *held <= rank);
    if at < MAX_ROWS {
        best.insert(at, (rank, row));
        best.truncate(MAX_ROWS);
    }
}

fn nearest<'a, R>(
    rows: &'a [R],
    entity: impl Fn(&R) -> &SceneEntityInput<'_>,
    here: Option<TileInput>,
    filter: &EntityFilter<'_>,
) -> Vec<&'a R> {
    let Some(here) = here else {
        return Vec::new();
    };
    let mut best: Vec<(Rank, &'a R)> = Vec::with_capacity(MAX_ROWS.min(rows.len()));
    for row in rows {
        let scene = entity(row);
        let tile = entity_tile(scene);
        let Some(away) = distance(here, tile) else {
            continue;
        };
        if keeps(filter, scene, away) {
            insert_ranked(&mut best, (away, scene.index, tile.x, tile.z), row);
        }
    }
    best.into_iter().map(|(_, row)| row).collect()
}

/// The nearest matching NPCs, at most [`MAX_ROWS`], nearest first. Empty
/// without a player tile.
pub fn nearest_npcs<'a>(
    rows: &'a [SceneEntityInput<'a>],
    here: Option<TileInput>,
    filter: &EntityFilter<'_>,
) -> Vec<&'a SceneEntityInput<'a>> {
    nearest(rows, |row| row, here, filter)
}

/// The nearest matching locs, at most [`MAX_ROWS`], nearest first.
pub fn nearest_locs<'a>(
    rows: &'a [SceneEntityInput<'a>],
    here: Option<TileInput>,
    filter: &EntityFilter<'_>,
) -> Vec<&'a SceneEntityInput<'a>> {
    nearest(rows, |row| row, here, filter)
}

/// The nearest matching ground stacks, at most [`MAX_ROWS`], nearest first.
pub fn nearest_ground<'a>(
    rows: &'a [GroundItemInput<'a>],
    here: Option<TileInput>,
    filter: &EntityFilter<'_>,
) -> Vec<&'a GroundItemInput<'a>> {
    nearest(rows, |row| &row.entity, here, filter)
}

/// Whether the posted scene marks the tile walkable. A tile outside the
/// posted scene, on another level, or with no posted scene is not.
pub fn walkable(view: &ReachViewInput<'_>, tile: TileInput) -> bool {
    if !view.available || view.width <= 0 || view.height <= 0 || tile.level != view.level {
        return false;
    }
    let dx = i64::from(tile.x) - i64::from(view.base_x);
    let dz = i64::from(tile.z) - i64::from(view.base_z);
    if dx < 0 || dz < 0 || dx >= i64::from(view.width) || dz >= i64::from(view.height) {
        return false;
    }
    let Ok(index) = usize::try_from(dx * i64::from(view.height) + dz) else {
        return false;
    };
    view.walkable
        .get(index / 32)
        .is_some_and(|word| word & (1 << (index % 32)) != 0)
}
