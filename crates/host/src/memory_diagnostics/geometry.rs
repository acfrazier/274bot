use super::*;
use api::query::loc_approach::LocApproach;

/// A loc placement the gatherer can operate on, or why the sample failed.
pub(super) enum SampledPosition {
    Missing(&'static str),
    Allowed,
    Denied(DeniedSample),
}

pub(super) fn build_gatherer_geometry(
    c: &client_adapter::Client,
    world: &Arc<nav_planner::world::NavWorld>,
    catalog: &api::gather_methods::GatherCatalog,
    anchor: WorldTile,
    combat: i32,
    radius: i32,
) -> Result<Arc<GathererGeometry>, String> {
    let method = catalog
        .method("woodcutting.normal")
        .map_err(|error| format!("gatherer_method_unavailable:{error:?}"))?;
    let targets = match &method.targets {
        api::selected::Knowledge::Known(targets) => targets,
        _ => return Err("gatherer_method_targets_not_complete".to_owned()),
    };
    let target_ids = targets.iter().filter_map(|target| match target.entity {
        api::selected::EntityId::Loc(id)
            if target.class == api::gather_methods::TargetClass::Resource =>
        {
            Some(id)
        }
        _ => None,
    });
    if target_ids.clone().next().is_none() {
        return Err("gatherer_method_has_no_resource_loc_targets".to_owned());
    }
    let spots = catalog
        .spots(method, &scene_region(anchor, radius))
        .map_err(|error| format!("gatherer_method_spots_not_complete:{error:?}"))?;
    let zone_table = zone_table_of(world)?;
    let zone_filter = owned_zone_filter(zone_table, combat)?;
    let Some(filter) = zone_filter.view(zone_table) else {
        return Err("gatherer_zone_filter_unavailable".to_owned());
    };
    let (candidate_placements, trees) = collect_trees(c, world, &filter, spots, target_ids);
    Ok(Arc::new(GathererGeometry {
        candidate_placements,
        excluded_placements: candidate_placements.saturating_sub(trees.len()),
        trees,
        world: Some(Arc::clone(world)),
        filter: Some(zone_filter),
    }))
}

/// Walk the catalog's spots and keep each resource placement that has at
/// least one safe stand. Returns the candidate count and the kept trees.
fn collect_trees<'a>(
    c: &client_adapter::Client,
    world: &nav_planner::world::NavWorld,
    filter: &nav_planner::zones::ZoneFilter<'_>,
    spots: impl Iterator<Item = &'a api::gather_methods::GatherSpot>,
    target_ids: impl Iterator<Item = i32> + Clone,
) -> (usize, Vec<EligibleTree>) {
    let mut candidate_placements = 0usize;
    let mut trees = Vec::new();
    for spot in spots {
        let api::selected::EntityId::Loc(id) = spot.entity else {
            continue;
        };
        if !target_ids.clone().any(|target_id| target_id == id) {
            continue;
        }
        candidate_placements = candidate_placements.saturating_add(1);
        let Some(approach) = placed_loc_approach(c, id, spot) else {
            continue;
        };
        let safe_stands = safe_stands_for(world, filter, spot.origin, approach);
        if !safe_stands.is_empty() {
            trees.push(EligibleTree {
                id,
                origin: spot.origin,
                safe_stands,
            });
        }
    }
    (candidate_placements, trees)
}

/// The world's zone table, which the gatherer's zone filter reads.
fn zone_table_of(
    world: &nav_planner::world::NavWorld,
) -> Result<&nav_planner::zones::ZoneTable, String> {
    world
        .graph
        .zones
        .as_ref()
        .ok_or_else(|| "gatherer_zone_table_unavailable".to_owned())
}

/// The owned filter that blocks every zone except the gatherer's combat level allows.
fn owned_zone_filter(
    zone_table: &nav_planner::zones::ZoneTable,
    combat: i32,
) -> Result<nav_planner::zones::ZoneFilterOwned, String> {
    nav_planner::zones::ZoneFilterOwned::new(
        zone_table.zones().len(),
        Some(combat),
        &[],
        nav_planner::zones::ZoneExempt::NONE,
    )
    .map_err(|_| "gatherer_zone_filter_allocation_failed".to_owned())
}

/// The catalog scan rectangle around the anchor.
fn scene_region(anchor: WorldTile, radius: i32) -> api::gather_methods::SceneRegionInput {
    api::gather_methods::SceneRegionInput {
        min_x: anchor.x.saturating_sub(radius),
        min_z: anchor.z.saturating_sub(radius),
        max_x: anchor.x.saturating_add(radius),
        max_z: anchor.z.saturating_add(radius),
        level: anchor.level,
    }
}

/// The placed loc's approach geometry, when its footprint matches the spot.
fn placed_loc_approach(
    c: &client_adapter::Client,
    id: i32,
    spot: &api::gather_methods::GatherSpot,
) -> Option<LocApproach> {
    let loc = usize::try_from(id)
        .ok()
        .and_then(|loc_id| c.cache().locs.get(loc_id))?;
    let approach = LocApproach::from_loc_def(loc.width, loc.length, 0, loc.forceapproach)?;
    (u16::from(approach.width) == spot.width && u16::from(approach.length) == spot.length)
        .then_some(approach)
}

/// The tiles around a placed resource that a gatherer can operate from safely.
fn safe_stands_for(
    world: &nav_planner::world::NavWorld,
    filter: &nav_planner::zones::ZoneFilter<'_>,
    origin: WorldTile,
    approach: LocApproach,
) -> Vec<WorldTile> {
    let min_x = origin.x.saturating_sub(1);
    let min_z = origin.z.saturating_sub(1);
    let max_x = origin.x.saturating_add(i32::from(approach.width));
    let max_z = origin.z.saturating_add(i32::from(approach.length));
    let mut safe_stands = Vec::new();
    for x in min_x..=max_x {
        for z in min_z..=max_z {
            let stand = WorldTile {
                x,
                z,
                level: origin.level,
            };
            if world.collision.standable(stand)
                && approach.can_operate(
                    origin,
                    stand,
                    world.collision.walkable_word(x, z, stand.level) as i32,
                )
                && filter
                    .blocking_at(&world.graph.wilderness, stand)
                    .next()
                    .is_none()
            {
                safe_stands.push(stand);
            }
        }
    }
    safe_stands
}

pub(super) fn sample_position(
    geometry: Option<&Result<Arc<GathererGeometry>, String>>,
    tick: u64,
    tile: Option<WorldTile>,
) -> SampledPosition {
    let Some(tile) = tile else {
        return SampledPosition::Missing("coordinates_missing");
    };
    let geometry = match geometry {
        Some(Ok(geometry)) => geometry,
        Some(Err(_)) => return SampledPosition::Missing("geometry_error"),
        None => return SampledPosition::Missing("geometry_missing"),
    };
    let (Some(world), Some(zone_filter), Some(zone_table)) = (
        geometry.world.as_ref(),
        geometry.filter.as_ref(),
        geometry
            .world
            .as_ref()
            .and_then(|world| world.graph.zones.as_ref()),
    ) else {
        return SampledPosition::Missing("zone_data_missing");
    };
    let Some(filter) = zone_filter.view(zone_table) else {
        return SampledPosition::Missing("zone_filter_missing");
    };
    let blocking = filter.blocking_at(&world.graph.wilderness, tile).next();
    match blocking {
        Some(zone) => SampledPosition::Denied(DeniedSample { tick, tile, zone }),
        None => SampledPosition::Allowed,
    }
}
