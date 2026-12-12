//! Revision-289 station, harvest, shopkeeper, and ground-spawn placement resolution.

use std::sync::Arc;

use api::cook_locations::{CookSurface, CookSurfaceKind};
use api::game_data::SelectedGameData;
use api::recipes::{shop_offers, Harvest, RecipeCatalog, Station};
use api::snapshot::{NpcView, SnapshotView, WorldTile};

#[derive(Clone)]
pub(crate) struct ShopCandidate {
    pub npc_id: i32,
    pub npc_name: Arc<str>,
    pub tile: WorldTile,
}

pub(crate) struct PlacementQuery<'a> {
    pub data: &'a SelectedGameData,
    pub recipes: &'a RecipeCatalog,
    pub snapshot: SnapshotView<'a>,
    pub here: WorldTile,
    pub excluded: &'a [WorldTile],
}

const FURNACE_IDS: &[i32] = &[2781, 2785, 4304, 4305];
const ANVIL_IDS: &[i32] = &[2783, 4306];
const SPIN_WHEEL_IDS: &[i32] = &[2644, 4309];
const POTTER_WHEEL_IDS: &[i32] = &[2642, 4310];
const POTTERY_OVEN_IDS: &[i32] = &[2643, 4308];
const HOPPER_IDS: &[i32] = &[2714, 2715, 2716, 2717];
const COOKING_RANGE_IDS: &[i32] = &[114, 2728, 2729, 2730, 2731, 2859, 3039, 4172];
const COOKING_FIRE_IDS: &[i32] = &[2732, 4265, 4266];

const FURNACE_SITES: &[WorldTile] = &[
    WorldTile::new(3226, 3255, 0),
    WorldTile::new(2974, 3369, 0),
    WorldTile::new(3275, 3186, 0),
    WorldTile::new(3108, 3500, 0),
    WorldTile::new(2647, 3328, 0),
];
const ANVIL_SITES: &[WorldTile] = &[
    WorldTile::new(3187, 3425, 0),
    WorldTile::new(3229, 3435, 0),
    WorldTile::new(2712, 3495, 0),
    WorldTile::new(2613, 3081, 0),
];
const SPIN_WHEEL_SITES: &[WorldTile] = &[
    WorldTile::new(2982, 3315, 0),
    WorldTile::new(3209, 3213, 1),
    WorldTile::new(2715, 3471, 1),
];
const POTTER_WHEEL_SITES: &[WorldTile] =
    &[WorldTile::new(3086, 3410, 0), WorldTile::new(2932, 3288, 0)];
const POTTERY_OVEN_SITES: &[WorldTile] =
    &[WorldTile::new(3085, 3407, 0), WorldTile::new(2930, 3288, 0)];
const WINDMILL_HOPPER_SITES: &[WorldTile] =
    &[WorldTile::new(3166, 3306, 2), WorldTile::new(3142, 3452, 2)];

pub(crate) fn tile_dist_sq(a: WorldTile, b: WorldTile) -> i64 {
    let dx = i64::from(a.x - b.x);
    let dz = i64::from(a.z - b.z);
    let plane_penalty = if a.level == b.level { 0 } else { 400 };
    dx * dx + dz * dz + plane_penalty
}

fn world_members(snapshot: SnapshotView<'_>) -> bool {
    snapshot.world().is_some_and(|w| w.value.members)
}

fn tile_allowed(query: &PlacementQuery<'_>, tile: WorldTile) -> bool {
    (world_members(query.snapshot) || query.recipes.free_tile(tile.x, tile.z))
        && !query.excluded.contains(&tile)
}

pub(crate) fn nearest_station(
    query: &PlacementQuery<'_>,
    station: Station,
) -> Option<(WorldTile, Vec<i32>)> {
    if matches!(
        station,
        Station::CookingSurface | Station::CookingRange | Station::CookingFire
    ) {
        return nearest_cook_surface(query, station);
    }
    let (sites, ids) = station_table(station);
    if let Some(live) = live_loc_near(query, ids, 144) {
        return Some((live, ids.to_vec()));
    }
    let best = sites
        .iter()
        .copied()
        .filter(|tile| tile_allowed(query, *tile))
        .min_by_key(|tile| tile_dist_sq(query.here, *tile))?;
    Some((best, ids.to_vec()))
}

fn station_table(station: Station) -> (&'static [WorldTile], &'static [i32]) {
    match station {
        Station::Furnace => (FURNACE_SITES, FURNACE_IDS),
        Station::Anvil => (ANVIL_SITES, ANVIL_IDS),
        Station::SpinningWheel => (SPIN_WHEEL_SITES, SPIN_WHEEL_IDS),
        Station::PottersWheel => (POTTER_WHEEL_SITES, POTTER_WHEEL_IDS),
        Station::PotteryOven => (POTTERY_OVEN_SITES, POTTERY_OVEN_IDS),
        Station::Windmill => (WINDMILL_HOPPER_SITES, HOPPER_IDS),
        Station::CookingSurface | Station::CookingRange | Station::CookingFire => (&[], &[]),
    }
}

fn live_loc_near(query: &PlacementQuery<'_>, ids: &[i32], max_dist_sq: i64) -> Option<WorldTile> {
    let locs = query.snapshot.locs()?;
    let best = locs
        .value
        .iter()
        .filter(|loc| ids.contains(&loc.id) && !query.excluded.contains(&loc.tile))
        .min_by_key(|loc| tile_dist_sq(query.here, loc.tile))?;
    (tile_dist_sq(query.here, best.tile) <= max_dist_sq).then_some(best.tile)
}

fn nearest_cook_surface(
    query: &PlacementQuery<'_>,
    station: Station,
) -> Option<(WorldTile, Vec<i32>)> {
    let facts = query.data.cook_surfaces().ok()?;
    let preferred = if station == Station::CookingFire {
        CookSurfaceKind::Fire
    } else {
        CookSurfaceKind::Oven
    };
    let mut chosen = pick_cook_row(query, facts, preferred);
    if chosen.is_none() && station == Station::CookingSurface {
        chosen = pick_cook_row(query, facts, CookSurfaceKind::Fire);
    }
    let chosen = chosen?;
    let ids: Vec<i32> = if chosen.kind == CookSurfaceKind::Fire {
        COOKING_FIRE_IDS.to_vec()
    } else {
        COOKING_RANGE_IDS.to_vec()
    };
    if let Some(live) = live_loc_near(query, &ids, 144) {
        return Some((live, ids));
    }
    Some((WorldTile::new(chosen.x, chosen.z, chosen.level), ids))
}

fn pick_cook_row<'a>(
    query: &PlacementQuery<'_>,
    facts: &'a [CookSurface],
    kind: CookSurfaceKind,
) -> Option<&'a CookSurface> {
    facts
        .iter()
        .filter(|row| {
            row.kind == kind && tile_allowed(query, WorldTile::new(row.x, row.z, row.level))
        })
        .min_by_key(|row| tile_dist_sq(query.here, WorldTile::new(row.x, row.z, row.level)))
}

pub(crate) fn shop_candidates(query: &PlacementQuery<'_>, item_id: i32) -> Vec<ShopCandidate> {
    let keepers = eligible_shop_npcs(query, item_id);
    if keepers.is_empty() {
        return Vec::new();
    }
    let mut out = live_shop_candidates(query, &keepers);
    append_static_shop_candidates(query, &keepers, &mut out);
    out.sort_by_key(|c| tile_dist_sq(query.here, c.tile));
    out
}

fn eligible_shop_npcs(query: &PlacementQuery<'_>, item_id: i32) -> Vec<(i32, Arc<str>)> {
    let members = world_members(query.snapshot);
    let Some(npc_names) = query.data.npc_names() else {
        return Vec::new();
    };
    let mut out: Vec<(i32, Arc<str>)> = Vec::new();
    for offer in shop_offers(query.data, query.recipes, item_id) {
        if offer.baseline <= 0 || (!members && offer.members) {
            continue;
        }
        collect_offer_keeper(offer.keeper, &npc_names.rows, &mut out);
    }
    out
}

fn collect_offer_keeper(
    keeper: &str,
    rows: &[api::game_data::NpcNameRow],
    out: &mut Vec<(i32, Arc<str>)>,
) {
    for row in rows.iter() {
        if row.config == keeper
            && row.ops.iter().any(|op| op.eq_ignore_ascii_case("Trade"))
            && !out.iter().any(|(id, _)| *id == row.id)
        {
            let label = row
                .display
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(row.config.as_str());
            out.push((row.id, Arc::from(label)));
        }
    }
}

fn live_shop_candidates(
    query: &PlacementQuery<'_>,
    keepers: &[(i32, Arc<str>)],
) -> Vec<ShopCandidate> {
    let Some(npcs) = query.snapshot.npcs() else {
        return Vec::new();
    };
    npcs.value
        .iter()
        .filter_map(|live| match_live_shop_npc(query, keepers, live))
        .collect()
}

fn match_live_shop_npc(
    query: &PlacementQuery<'_>,
    keepers: &[(i32, Arc<str>)],
    live: &NpcView,
) -> Option<ShopCandidate> {
    if query.excluded.contains(&live.network) {
        return None;
    }
    let npc_id = i32::try_from(live.r#type?).ok()?;
    let (_, name) = keepers.iter().find(|(id, _)| *id == npc_id)?;
    Some(ShopCandidate {
        npc_id,
        npc_name: Arc::clone(name),
        tile: live.network,
    })
}

fn append_static_shop_candidates(
    query: &PlacementQuery<'_>,
    keepers: &[(i32, Arc<str>)],
    out: &mut Vec<ShopCandidate>,
) {
    let Some(placements) = query.data.npc_placements() else {
        return;
    };
    for p in placements.rows.iter() {
        let tile = WorldTile::new(p.x, p.z, p.plane);
        if !tile_allowed(query, tile) {
            continue;
        }
        if let Some((_, name)) = keepers.iter().find(|(id, _)| *id == p.npc_id) {
            out.push(ShopCandidate {
                npc_id: p.npc_id,
                npc_name: Arc::clone(name),
                tile,
            });
        }
    }
}

pub(crate) fn nearest_harvest_tile(
    query: &PlacementQuery<'_>,
    harvest: &Harvest,
) -> Option<WorldTile> {
    if !harvest.locs.is_empty() {
        if let Some(live) = live_loc_near(query, &harvest.locs, 196) {
            return Some(live);
        }
        return static_harvest_sites(&harvest.id)
            .iter()
            .copied()
            .filter(|t| tile_allowed(query, *t))
            .min_by_key(|t| tile_dist_sq(query.here, *t));
    }
    nearest_harvest_npc(query, &harvest.npcs)
}

fn nearest_harvest_npc(query: &PlacementQuery<'_>, npc_ids: &[i32]) -> Option<WorldTile> {
    if let Some(npcs) = query.snapshot.npcs() {
        if let Some(live) = npcs
            .value
            .iter()
            .filter(|n| is_harvest_npc(n, npc_ids) && !query.excluded.contains(&n.network))
            .min_by_key(|n| tile_dist_sq(query.here, n.network))
        {
            if tile_dist_sq(query.here, live.network) <= 196 {
                return Some(live.network);
            }
        }
    }
    query
        .data
        .npc_placements()?
        .rows
        .iter()
        .filter(|p| npc_ids.contains(&p.npc_id))
        .map(|p| WorldTile::new(p.x, p.z, p.plane))
        .filter(|t| tile_allowed(query, *t))
        .min_by_key(|t| tile_dist_sq(query.here, *t))
}

fn is_harvest_npc(npc: &NpcView, npc_ids: &[i32]) -> bool {
    npc.r#type.is_some_and(|t| npc_ids.contains(&(t as i32)))
}

fn static_harvest_sites(harvest_id: &str) -> &'static [WorldTile] {
    const WATERSOURCES: &[WorldTile] = &[
        WorldTile::new(3205, 3215, 0),
        WorldTile::new(3212, 3428, 0),
        WorldTile::new(2989, 3383, 0),
        WorldTile::new(2891, 3438, 0),
    ];
    const WELLS: &[WorldTile] = &[WorldTile::new(2956, 3211, 0), WorldTile::new(3084, 3500, 0)];
    const SAND_PITS: &[WorldTile] = &[WorldTile::new(2543, 3104, 0), WorldTile::new(2816, 3341, 0)];
    const FLAX_FIELDS: &[WorldTile] =
        &[WorldTile::new(2741, 3444, 0), WorldTile::new(2486, 3409, 0)];
    const WHEAT_FIELDS: &[WorldTile] =
        &[WorldTile::new(3158, 3300, 0), WorldTile::new(2642, 3341, 0)];
    const CABBAGES: &[WorldTile] = &[WorldTile::new(3046, 3287, 0)];
    const ONIONS: &[WorldTile] = &[WorldTile::new(3189, 3267, 0)];
    const POTATOES: &[WorldTile] = &[WorldTile::new(3146, 3280, 0)];
    const TABLE: &[(&str, &[WorldTile])] = &[
        ("well", WELLS),
        ("sand", SAND_PITS),
        ("water", WATERSOURCES),
        ("flax", FLAX_FIELDS),
        ("grain", WHEAT_FIELDS),
        ("cabbage", CABBAGES),
        ("onion", ONIONS),
        ("potato", POTATOES),
    ];
    TABLE
        .iter()
        .find(|(key, _)| harvest_id.contains(key))
        .map_or(&[], |(_, sites)| *sites)
}

pub(crate) fn nearest_ground_spawn(query: &PlacementQuery<'_>, item_id: i32) -> Option<WorldTile> {
    let members = world_members(query.snapshot);
    if let Some(items) = query.snapshot.ground_items() {
        if let Some(live) = items
            .value
            .iter()
            .filter(|g| g.def.id == item_id && !query.excluded.contains(&g.tile))
            .min_by_key(|g| tile_dist_sq(query.here, g.tile))
        {
            return Some(live.tile);
        }
    }
    api::service_pick::ground_rows_for(query.data, item_id, members)
        .map(|(_, row)| WorldTile::new(row.x, row.z, row.plane))
        .filter(|tile| !query.excluded.contains(tile))
        .min_by_key(|tile| tile_dist_sq(query.here, *tile))
}
