//! Content-catalog station, windmill, harvest, shopkeeper, and ground-spawn placement resolution.
//!
//! Every loc id and world site comes from `RecipeCatalog` (`recipes.json`) or
//! `SelectedGameData` (`289.json`); no game ids or coordinates are hardcoded here.

use std::sync::Arc;

use crate::acquire::AcquireRequest;
use crate::native::{
    ActionContext, NativeTick, WalkBit, WalkOptions, WalkRequest, WildernessLevels,
};
use api::cook_locations::{CookSurface, CookSurfaceKind};
use api::game_data::SelectedGameData;
use api::recipes::{shop_offers, Harvest, RecipeCatalog, SiteTile, Station, Windmill};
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
    pub allow_wilderness: bool,
    pub wilderness: Option<&'a dyn WildernessLevels>,
}

pub(crate) fn effective_allow_wilderness(walk: WalkOptions, cx: &ActionContext<'_>) -> bool {
    match walk.allow_wilderness {
        WalkBit::Allow => true,
        WalkBit::Forbid => false,
        WalkBit::Inherit => cx.bank_preferences.use_mage_bank,
    }
}

pub(crate) fn wilderness_allowed(
    allow_wilderness: bool,
    wilderness: Option<&dyn WildernessLevels>,
    tile: WorldTile,
) -> bool {
    allow_wilderness || wilderness.is_none_or(|rules| rules.level(tile) <= 0)
}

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
        && wilderness_allowed(query.allow_wilderness, query.wilderness, tile)
        && !query.excluded.contains(&tile)
}

pub(crate) fn nearest_station(
    query: &PlacementQuery<'_>,
    station: Station,
) -> Option<(WorldTile, Vec<i32>)> {
    match station {
        Station::CookingSurface => nearest_station(query, Station::CookingRange)
            .or_else(|| nearest_station(query, Station::CookingFire)),
        Station::CookingRange | Station::CookingFire => nearest_cook_or_catalog(query, station),
        Station::Windmill => nearest_windmill(query)
            .map(|mill| (mill.hopper.to_world_tile(), mill.hopper_locs.to_vec())),
        other => nearest_catalog_station(query, other),
    }
}

fn nearest_catalog_station(
    query: &PlacementQuery<'_>,
    station: Station,
) -> Option<(WorldTile, Vec<i32>)> {
    let facts = query.recipes.station_facts(station)?;
    if let Some(live) = live_loc_near(query, &facts.locs, 144) {
        return Some((live, facts.locs.to_vec()));
    }
    let best = nearest_site(query, &facts.sites)?;
    Some((best, facts.locs.to_vec()))
}

fn nearest_cook_or_catalog(
    query: &PlacementQuery<'_>,
    station: Station,
) -> Option<(WorldTile, Vec<i32>)> {
    if let Some(found) = nearest_catalog_station(query, station) {
        return Some(found);
    }
    let facts = query.data.cook_surfaces().ok()?;
    let kind = if station == Station::CookingFire {
        CookSurfaceKind::Fire
    } else {
        CookSurfaceKind::Oven
    };
    let chosen = pick_cook_row(query, facts, kind)?;
    let ids = query
        .recipes
        .station_facts(station)
        .map_or_else(Vec::new, |row| row.locs.to_vec());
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

pub(crate) fn nearest_windmill<'a>(query: &PlacementQuery<'a>) -> Option<&'a Windmill> {
    let members = world_members(query.snapshot);
    query
        .recipes
        .windmills()
        .iter()
        .filter(|mill| {
            (members || mill.free)
                && !query.excluded.contains(&mill.hopper.to_world_tile())
                && !query.excluded.contains(&mill.controls.to_world_tile())
                && !query.excluded.contains(&mill.bin.to_world_tile())
        })
        .min_by_key(|mill| tile_dist_sq(query.here, mill.controls.to_world_tile()))
}

fn nearest_site(query: &PlacementQuery<'_>, sites: &[SiteTile]) -> Option<WorldTile> {
    sites
        .iter()
        .map(|site| site.to_world_tile())
        .filter(|tile| tile_allowed(query, *tile))
        .min_by_key(|tile| tile_dist_sq(query.here, *tile))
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
        return nearest_site(query, &harvest.sites);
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

/// The default acquisition walk to a station or shop target.
pub(crate) fn walk_request(
    request: &AcquireRequest,
    target: WorldTile,
    tick: &NativeTick<'_>,
) -> WalkRequest {
    WalkRequest {
        dialogue_prefer: None,
        target,
        candidate_goals: None,
        loc_id: None,
        radius: 4,
        arrival: nav_planner::contract::ArrivalKind::Area,
        options: request.walk,
        required_after: tick.cx.evidence(),
        evidence: None,
        cross: Box::default(),
        avoid: Box::new([]),
        protect: false,
        food_guard: false,
        cure_guard: false,
        allow: Default::default(),
    }
}

pub(crate) fn nearest_ground_spawn(query: &PlacementQuery<'_>, item_id: i32) -> Option<WorldTile> {
    let members = world_members(query.snapshot);
    if let Some(items) = query.snapshot.ground_items() {
        if let Some(live) = items
            .value
            .iter()
            .filter(|g| {
                g.def.id == item_id
                    && wilderness_allowed(query.allow_wilderness, query.wilderness, g.tile)
                    && !query.excluded.contains(&g.tile)
            })
            .min_by_key(|g| tile_dist_sq(query.here, g.tile))
        {
            return Some(live.tile);
        }
    }
    api::service_pick::ground_rows_for(query.data, item_id, members)
        .map(|(_, row)| WorldTile::new(row.x, row.z, row.plane))
        .filter(|tile| {
            wilderness_allowed(query.allow_wilderness, query.wilderness, *tile)
                && !query.excluded.contains(tile)
        })
        .min_by_key(|tile| tile_dist_sq(query.here, *tile))
}
