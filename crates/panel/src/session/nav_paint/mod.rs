//! Navigation debug paint: route projection, path tiles and hop labels. The
//! path camera, collision scan and paint commit live in their submodules.

use super::*;

mod camera;
mod collision;
mod publish;

pub(super) use camera::{apply_path_camera, camera_path_yaw};
use collision::visit_collision_facts;
pub(super) use publish::publish_nav_debug_paint;

/// The loaded scene's tile count per side (the client's `BUILD_AREA_SIZE`):
/// the collision paint only covers the region the client has built,
/// `[base_x, base_x+104) × [base_z, base_z+104)` in world tiles.
const SCENE_TILES: i32 = 104;

/// Transport hops up to this many remaining tiles ahead get hull strokes;
/// the client only projects the locs inside its loaded scene anyway.
const HULL_WINDOW: usize = 48;

/// One selected route for the scene painter. All route storage stays borrowed
/// while the painter builds its small output buffers.
pub(super) enum ScenePaintRoute<'a> {
    Legacy(&'a Route),
    Script(RouteProjectionView<'a>),
}

impl ScenePaintRoute<'_> {
    pub(super) fn projection(&self) -> WalkRoutePath<'_> {
        match self {
            Self::Legacy(route) => WalkRoutePath::Legacy(route),
            Self::Script(route) => route.route(),
        }
    }
}

/// Shared route-owner precedence with the map overlay: driven live, then
/// script, then manual WalkTo. Script routes stay borrowed through projection.
pub(super) fn live_or_walk_paint<'a>(
    driven: bool,
    live: (Option<&'a Route>, Option<WorldTile>),
    walk: (Option<&'a Route>, Option<WorldTile>),
    script: Option<RouteProjectionView<'a>>,
) -> (Option<ScenePaintRoute<'a>>, Option<WorldTile>) {
    match select_walk_route_source(frontend_core::walk_map::RouteSources {
        live: driven && live.0.is_some(),
        script: script.is_some(),
        manual: walk.0.is_some(),
    }) {
        Some(WalkRouteSource::Live) => (live.0.map(ScenePaintRoute::Legacy), live.1),
        Some(WalkRouteSource::Script) => (
            script.map(ScenePaintRoute::Script),
            script.and_then(RouteProjectionView::aim),
        ),
        _ => (walk.0.map(ScenePaintRoute::Legacy), walk.1),
    }
}

pub(super) fn scene_route_fingerprint(route: Option<&ScenePaintRoute<'_>>) -> u64 {
    match route {
        None => crate::nav_paint_cache::route_fingerprint(None),
        Some(ScenePaintRoute::Legacy(route)) => {
            crate::nav_paint_cache::route_fingerprint(Some(route))
        }
        Some(ScenePaintRoute::Script(route)) => {
            use std::hash::{Hash, Hasher};
            let mut state = std::collections::hash_map::DefaultHasher::new();
            let stamp = route.stamp();
            let source = match stamp.source() {
                WalkRouteSource::Manual => 0u8,
                WalkRouteSource::Script => 1,
                WalkRouteSource::Live => 2,
            };
            source.hash(&mut state);
            stamp.generation().hash(&mut state);
            let destination = stamp.destination();
            destination.x.hash(&mut state);
            destination.z.hash(&mut state);
            destination.level.hash(&mut state);
            state.finish()
        }
    }
}

/// Shared nav-paint settings and their content generation. Slot threads
/// clone the `Arc` cheaply; UI pumping advances the generation only when a
/// setting actually changes.
#[derive(Clone, Default)]
pub(crate) struct NavPublishCfg {
    pub(super) settings: Arc<NavSettings>,
    pub(super) generation: u64,
}

/// Retire the client trail after arrival or after leaving its route, even
/// while the slot is unfocused and no paint is being materialized.
pub(super) fn retire_client_trail(client: &mut Client, here: Option<WorldTile>) {
    let Some(here) = here else {
        return;
    };
    let base_x = client.map_build_base_x;
    let base_z = client.map_build_base_z;
    let position = client
        .try_move_path
        .iter()
        .position(|&(x, z)| base_x + x == here.x && base_z + z == here.z);
    if position.is_none() || position.is_some_and(|i| i + 1 == client.try_move_path.len()) {
        client.try_move_path.clear();
    }
}

/// What this slot wants from the shared flags sidecar this frame.
pub(super) struct NavFlagDemand {
    pub(super) flags_owner: bool,
    pub(super) drawing: bool,
}

pub(super) fn update_nav_debug_flags(demand: NavFlagDemand, settings: &NavSettings) {
    if !demand.flags_owner {
        return;
    }
    if demand.drawing && (settings.collision_fill || settings.nsew_labels) {
        crate::picker::ensure_flags_sidecar();
    } else {
        crate::picker::drop_flags_sidecar();
    }
}

/// The source facts one frame paints: route, position, trail, run state and click.
pub(super) struct NavPaintFacts<'a> {
    pub(super) route: Option<WalkRoutePath<'a>>,
    pub(super) here: Option<WorldTile>,
    pub(super) trail: &'a [(i32, i32)],
    pub(super) run_on: bool,
    pub(super) click: Option<WorldTile>,
}

/// The scene's south-west base tile.
#[derive(Clone, Copy)]
pub(super) struct SceneBounds {
    pub(super) base_x: i32,
    pub(super) base_z: i32,
}

/// Build one complete, scene-local nav paint candidate without copying
/// route facts that the client cannot draw.
pub(super) fn try_build_nav_debug_paint(
    world: &NavWorld,
    facts: NavPaintFacts<'_>,
    settings: &NavSettings,
    scene: SceneBounds,
) -> Result<(NavDebugPaint, Option<BudgetCharge>), RenderLimit> {
    let SceneBounds { base_x, base_z } = scene;
    let route = facts
        .route
        .and_then(|route| route_view_for_paint(world, route));
    let first_leg = route.map_or(0, |route| first_remaining_leg(route, facts.here));
    let path_len = count_path_len(route, facts.here, first_leg, settings.show_nav_path)?;
    let show_trail = settings.show_nav_path && settings.client_trail;
    let (trail_start, trail_end) = if show_trail {
        trail_bounds(facts.trail, facts.here, base_x, base_z)
    } else {
        (0, 0)
    };
    let colors = nav_debug_colors(settings);
    let (sidecar, reach_bits) = flags_sidecar_data(world, settings);
    let side = sidecar.as_deref().map(Vec::as_slice);
    let hop_route = route.filter(|_| settings.show_nav_path && settings.hop_labels);
    let (label_count, label_bytes) = count_label_cells(hop_route, first_leg, base_x, base_z);
    let mut builder = NavDebugPaintBuilder::with_capacity(
        count_collision_cells(world, base_x, base_z, settings, side, reach_bits.as_deref()),
        count_path_cells(route, facts.here, first_leg, path_len, base_x, base_z),
        count_trail_cells(facts.trail, trail_start, trail_end, base_x, base_z),
        count_hull_cells(hop_route, facts.here, first_leg, base_x, base_z),
        label_count,
        label_bytes,
    )?;
    builder.set_colors(colors);
    builder.set_visibility(
        settings.collision_fill,
        settings.nsew_labels,
        settings.show_nav_path,
        show_trail,
        settings.show_nav_path && settings.hop_labels,
    );
    builder.set_click(if settings.show_nav_path {
        facts
            .click
            .and_then(|tile| scene_coordinates(tile, base_x, base_z))
    } else {
        None
    });
    push_collision_cells(
        world,
        scene,
        settings,
        side,
        reach_bits.as_deref(),
        &mut builder,
    )?;
    push_path_cells(route, facts.here, first_leg, path_len, scene, &mut builder)?;
    push_trail_cells(
        facts.trail,
        trail_start,
        trail_end,
        scene,
        facts.run_on,
        &mut builder,
    )?;
    push_hull_cells(
        hop_route,
        facts.here,
        first_leg,
        base_x,
        base_z,
        &mut builder,
    )?;
    push_label_cells(hop_route, first_leg, base_x, base_z, &mut builder)?;
    builder.finish()
}

/// The full sampled path length before density selection.
fn count_path_len(
    route: Option<RouteView<'_>>,
    here: Option<WorldTile>,
    first_leg: usize,
    show_path: bool,
) -> Result<usize, RenderLimit> {
    if !show_path {
        return Ok(0);
    }
    let Some(route) = route else {
        return Ok(0);
    };
    visit_remaining_path_tiles(route, here, first_leg, |_, _, _| Ok(()))
}

/// Parse the configured nav-debug palette over the defaults.
fn nav_debug_colors(settings: &NavSettings) -> NavDebugColors {
    let defaults = NavDebugColors::default();
    NavDebugColors {
        collision: parse_html_color(&settings.color_collision, defaults.collision),
        nsew: parse_html_color(&settings.color_text, defaults.nsew),
        path: parse_html_color(&settings.color_path, defaults.path),
        path_hop: parse_html_color(&settings.color_transport, defaults.path_hop),
        trail: parse_html_color(&settings.color_client, defaults.trail),
        trail_run: parse_html_color(&settings.color_client_run_alt, defaults.trail_run),
        hull: parse_html_color(&settings.color_transport, defaults.hull),
        click: parse_html_color(&settings.color_click, defaults.click),
        ..defaults
    }
}

/// The collision flags sidecar and reach bitset, when either paint is on.
type FlagsSidecarData = (Option<Arc<Vec<u32>>>, Option<Arc<[u64]>>);

/// The flags sidecar and reach bitset when collision or NSEW paint is on.
fn flags_sidecar_data(world: &NavWorld, settings: &NavSettings) -> FlagsSidecarData {
    if settings.collision_fill || settings.nsew_labels {
        (
            crate::picker::flags_sidecar_for(
                world.collision.origin,
                world.collision.width,
                world.collision.height,
            ),
            crate::picker::reach_bitset(world),
        )
    } else {
        (None, None)
    }
}

/// Collision cells the paint would emit: built-region tiles with a painted
/// face or an NSEW label demand.
fn count_collision_cells(
    world: &NavWorld,
    base_x: i32,
    base_z: i32,
    settings: &NavSettings,
    side: Option<&[u32]>,
    reach_bits: Option<&[u64]>,
) -> usize {
    let mut count = 0usize;
    visit_collision_facts(
        world,
        SceneBounds { base_x, base_z },
        settings,
        side,
        reach_bits,
        |_| {
            count = count.saturating_add(1);
            Ok(())
        },
    )
    .expect("collision scan never fails while counting");
    count
}

/// Push every collision cell into the builder.
fn push_collision_cells(
    world: &NavWorld,
    scene: SceneBounds,
    settings: &NavSettings,
    side: Option<&[u32]>,
    reach_bits: Option<&[u64]>,
    builder: &mut NavDebugPaintBuilder,
) -> Result<(), RenderLimit> {
    visit_collision_facts(world, scene, settings, side, reach_bits, |cell| {
        builder.push_collision(cell)
    })
}

/// Path cells the sampled route would emit inside the scene.
fn count_path_cells(
    route: Option<RouteView<'_>>,
    here: Option<WorldTile>,
    first_leg: usize,
    path_len: usize,
    base_x: i32,
    base_z: i32,
) -> usize {
    let Some(route) = route else {
        return 0;
    };
    let mut count = 0usize;
    visit_remaining_path_tiles(route, here, first_leg, |index, tile, transport| {
        if selected_path_index(index, path_len, transport)
            && scene_coordinates(tile, base_x, base_z).is_some()
        {
            count = count.saturating_add(1);
        }
        Ok(())
    })
    .expect("path scan never fails while counting");
    count
}

/// Push every sampled path cell into the builder.
fn push_path_cells(
    route: Option<RouteView<'_>>,
    here: Option<WorldTile>,
    first_leg: usize,
    path_len: usize,
    scene: SceneBounds,
    builder: &mut NavDebugPaintBuilder,
) -> Result<(), RenderLimit> {
    let Some(route) = route else {
        return Ok(());
    };
    visit_remaining_path_tiles(route, here, first_leg, |index, tile, transport| {
        if selected_path_index(index, path_len, transport) {
            if let Some((lx, lz)) = scene_coordinates(tile, scene.base_x, scene.base_z) {
                builder.push_path((lx, lz, transport))?;
            }
        }
        Ok(())
    })?;
    Ok(())
}

/// Trail cells the client trail would emit inside the scene.
fn count_trail_cells(
    trail: &[(i32, i32)],
    trail_start: usize,
    trail_end: usize,
    base_x: i32,
    base_z: i32,
) -> usize {
    let mut count = 0usize;
    for &(sx, sz) in &trail[trail_start..trail_end] {
        let Some(tile) = trail_world_tile(sx, sz, base_x, base_z) else {
            continue;
        };
        if scene_coordinates(tile, base_x, base_z).is_some() {
            count = count.saturating_add(1);
        }
    }
    count
}

/// Push every trail cell with its run-alternate shading.
fn push_trail_cells(
    trail: &[(i32, i32)],
    trail_start: usize,
    trail_end: usize,
    scene: SceneBounds,
    run_on: bool,
    builder: &mut NavDebugPaintBuilder,
) -> Result<(), RenderLimit> {
    for &(sx, sz) in &trail[trail_start..trail_end] {
        let Some(tile) = trail_world_tile(sx, sz, scene.base_x, scene.base_z) else {
            continue;
        };
        if let Some((lx, lz)) = scene_coordinates(tile, scene.base_x, scene.base_z) {
            let run_alt = run_on && ((tile.x as i64 + tile.z as i64) & 1) != 0;
            builder.push_trail((lx, lz, run_alt))?;
        }
    }
    Ok(())
}

/// Hull strokes the transport hops would emit.
fn count_hull_cells(
    route: Option<RouteView<'_>>,
    here: Option<WorldTile>,
    first_leg: usize,
    base_x: i32,
    base_z: i32,
) -> usize {
    let Some(route) = route else {
        return 0;
    };
    let mut count = 0usize;
    visit_hull_targets(route, here, first_leg, base_x, base_z, |_| {
        count = count.saturating_add(1);
        Ok(())
    })
    .expect("hull scan never fails while counting");
    count
}

/// Push every hull stroke, skipping locs already painted.
fn push_hull_cells(
    route: Option<RouteView<'_>>,
    here: Option<WorldTile>,
    first_leg: usize,
    base_x: i32,
    base_z: i32,
    builder: &mut NavDebugPaintBuilder,
) -> Result<(), RenderLimit> {
    let Some(route) = route else {
        return Ok(());
    };
    visit_hull_targets(route, here, first_leg, base_x, base_z, |hull| {
        if !builder.contains_hull(hull) {
            builder.push_hull(hull)?;
        }
        Ok(())
    })
}

/// Hop label cells and their caption bytes the transport legs would emit.
fn count_label_cells(
    route: Option<RouteView<'_>>,
    first_leg: usize,
    base_x: i32,
    base_z: i32,
) -> (usize, usize) {
    let Some(route) = route else {
        return (0, 0);
    };
    let mut count = 0usize;
    let mut bytes = 0usize;
    visit_hop_labels(route, first_leg, base_x, base_z, |_, _, text| {
        count = count.saturating_add(1);
        bytes = bytes.saturating_add(text.len());
        Ok(())
    })
    .expect("label scan never fails while counting");
    (count, bytes)
}

/// Push every hop label into the builder.
fn push_label_cells(
    route: Option<RouteView<'_>>,
    first_leg: usize,
    base_x: i32,
    base_z: i32,
    builder: &mut NavDebugPaintBuilder,
) -> Result<(), RenderLimit> {
    let Some(route) = route else {
        return Ok(());
    };
    visit_hop_labels(route, first_leg, base_x, base_z, |lx, lz, text| {
        builder.push_label(lx, lz, text)
    })
}

fn route_view_for_paint<'a>(world: &NavWorld, route: WalkRoutePath<'a>) -> Option<RouteView<'a>> {
    match route {
        WalkRoutePath::Legacy(route) => nav_planner::producer::route_view(world, route).ok(),
        WalkRoutePath::Compact(route) => Some(route),
    }
}

fn scene_coordinates(tile: WorldTile, base_x: i32, base_z: i32) -> Option<(i32, i32)> {
    let lx = tile.x.checked_sub(base_x)?;
    let lz = tile.z.checked_sub(base_z)?;
    ((0..SCENE_TILES).contains(&lx) && (0..SCENE_TILES).contains(&lz)).then_some((lx, lz))
}

fn trail_world_tile(sx: i32, sz: i32, base_x: i32, base_z: i32) -> Option<WorldTile> {
    Some(WorldTile {
        x: base_x.checked_add(sx)?,
        z: base_z.checked_add(sz)?,
        level: 0,
    })
}

fn first_remaining_leg(route: RouteView<'_>, here: Option<WorldTile>) -> usize {
    let Some(here) = here else {
        return 0;
    };
    route
        .legs()
        .take_while(|leg| leg_ends_at(leg, here))
        .count()
}

/// Whether one leg ends at the player's current tile.
fn leg_ends_at(leg: &LegView<'_>, here: WorldTile) -> bool {
    match *leg {
        LegView::Walk(tiles) => tiles.last().is_some_and(|last| *last == here),
        LegView::Transport(hop) => hop.landing() == here,
        LegView::Operate(_) => false,
    }
}

fn visit_remaining_path_tiles(
    route: RouteView<'_>,
    here: Option<WorldTile>,
    first_leg: usize,
    mut visit: impl FnMut(usize, WorldTile, bool) -> Result<(), RenderLimit>,
) -> Result<usize, RenderLimit> {
    let mut pending = None;
    let mut count = 0usize;
    for (index, leg) in route.legs().enumerate().skip(first_leg) {
        match leg {
            LegView::Walk(tiles) => {
                let tiles = first_leg_tiles(tiles, here, index == first_leg);
                for &tile in tiles {
                    queue_path_tile(&mut pending, tile, false, &mut count, &mut visit)?;
                }
            }
            LegView::Transport(hop) => {
                queue_path_tile(&mut pending, hop.anchor(), true, &mut count, &mut visit)?;
                queue_path_tile(&mut pending, hop.landing(), true, &mut count, &mut visit)?;
            }
            LegView::Operate(_) => {}
        }
    }
    flush_path_tile(&mut pending, &mut count, &mut visit)?;
    Ok(count)
}

/// The first leg's tiles start at `here` when the walk is still on it.
fn first_leg_tiles(tiles: &[WorldTile], here: Option<WorldTile>, is_first: bool) -> &[WorldTile] {
    if !is_first {
        return tiles;
    }
    let Some(here) = here else {
        return tiles;
    };
    match tiles.iter().position(|tile| *tile == here) {
        Some(position) => &tiles[position..],
        None => tiles,
    }
}

fn queue_path_tile(
    pending: &mut Option<(WorldTile, bool)>,
    tile: WorldTile,
    transport: bool,
    count: &mut usize,
    visit: &mut impl FnMut(usize, WorldTile, bool) -> Result<(), RenderLimit>,
) -> Result<(), RenderLimit> {
    if let Some((previous, previous_transport)) = pending.as_mut() {
        if *previous == tile {
            *previous_transport |= transport;
            return Ok(());
        }
    }
    flush_path_tile(pending, count, visit)?;
    *pending = Some((tile, transport));
    Ok(())
}

fn flush_path_tile(
    pending: &mut Option<(WorldTile, bool)>,
    count: &mut usize,
    visit: &mut impl FnMut(usize, WorldTile, bool) -> Result<(), RenderLimit>,
) -> Result<(), RenderLimit> {
    if let Some((tile, transport)) = pending.take() {
        visit(*count, tile, transport)?;
        *count = count.saturating_add(1);
    }
    Ok(())
}

fn selected_path_index(index: usize, path_len: usize, transport: bool) -> bool {
    if path_len == 0 || index >= path_len {
        return false;
    }
    let near_end = path_len.min(NEAR_FULL_DENSITY);
    if index < near_end || index == path_len - 1 || transport {
        return true;
    }
    let remaining = path_len - near_end;
    let sample_budget = MAX_DRAW_TILES.saturating_sub(near_end);
    if remaining == 0 || sample_budget == 0 {
        return false;
    }
    let stride = remaining.div_ceil(sample_budget).max(1);
    (index - near_end).is_multiple_of(stride)
}

fn visit_hull_targets(
    route: RouteView<'_>,
    here: Option<WorldTile>,
    first_leg: usize,
    base_x: i32,
    base_z: i32,
    mut visit: impl FnMut(NavDebugHull) -> Result<(), RenderLimit>,
) -> Result<(), RenderLimit> {
    let mut tile_index = 0usize;
    let mut seen_loc = false;
    for (index, leg) in route.legs().enumerate().skip(first_leg) {
        let (loc, advance) = match leg {
            LegView::Walk(tiles) => {
                let length = if index == first_leg {
                    first_leg_tile_length(tiles, here)
                } else {
                    tiles.len()
                };
                (None, length)
            }
            LegView::Transport(hop) => (
                is_loc_backed_hop(hop.kind()).then_some((hop.anchor(), hop.loc_id())),
                2,
            ),
            LegView::Operate(action) => (Some((action.anchor(), action.loc_id())), 0),
        };
        if let Some((at, loc_id)) = loc {
            let next = !seen_loc;
            seen_loc = true;
            if next || tile_index <= HULL_WINDOW {
                visit_hull_at(at, loc_id, base_x, base_z, &mut visit)?;
            }
        }
        tile_index = tile_index.saturating_add(advance);
    }
    Ok(())
}

/// The walk leg's remaining tile count from the player's current tile.
fn first_leg_tile_length(tiles: &[WorldTile], here: Option<WorldTile>) -> usize {
    let Some(here) = here else {
        return tiles.len();
    };
    match tiles.iter().position(|tile| *tile == here) {
        Some(position) => tiles.len() - position,
        None => tiles.len(),
    }
}

/// Visit one hull stroke when its loc projects inside the scene.
fn visit_hull_at(
    at: WorldTile,
    loc_id: i32,
    base_x: i32,
    base_z: i32,
    visit: &mut impl FnMut(NavDebugHull) -> Result<(), RenderLimit>,
) -> Result<(), RenderLimit> {
    let Some((scene_x, scene_z)) = scene_coordinates(at, base_x, base_z) else {
        return Ok(());
    };
    visit(NavDebugHull {
        loc_id,
        scene_x,
        scene_z,
    })
}

fn is_loc_backed_hop(kind: TransportKind) -> bool {
    matches!(
        kind,
        TransportKind::Door
            | TransportKind::Ladder
            | TransportKind::Stairs
            | TransportKind::AgilityShortcut
    )
}

fn hop_caption_text(loc_id: i32, kind: TransportKind) -> Option<&'static str> {
    if loc_id == 733 {
        return Some("Web");
    }
    match kind {
        TransportKind::Door => Some("Door"),
        TransportKind::Ladder => Some("Ladder"),
        TransportKind::Stairs => Some("Stairs"),
        TransportKind::Boat => Some("Boat"),
        TransportKind::AgilityShortcut => Some("Shortcut"),
        TransportKind::Glider => Some("Glider"),
        TransportKind::SpiritTree => Some("Spirit tree"),
        TransportKind::Npc => Some("Npc"),
        TransportKind::Teleport | TransportKind::EssenceExit => None,
    }
}

fn visit_hop_labels(
    route: RouteView<'_>,
    first_leg: usize,
    base_x: i32,
    base_z: i32,
    mut visit: impl FnMut(i32, i32, &'static str) -> Result<(), RenderLimit>,
) -> Result<(), RenderLimit> {
    let mut last_caption_at = None;
    for leg in route.legs().skip(first_leg) {
        let (at, text) = match leg {
            LegView::Walk(_) => continue,
            LegView::Transport(hop) => {
                let Some(text) = hop_caption_text(hop.loc_id(), hop.kind()) else {
                    continue;
                };
                (hop.anchor(), text)
            }
            LegView::Operate(action) => (action.anchor(), "Operate"),
        };
        if last_caption_at == Some(at) {
            continue;
        }
        last_caption_at = Some(at);
        if let Some((lx, lz)) = scene_coordinates(at, base_x, base_z) {
            visit(lx, lz, text)?;
        }
    }
    Ok(())
}

fn trail_bounds(
    trail: &[(i32, i32)],
    here: Option<WorldTile>,
    base_x: i32,
    base_z: i32,
) -> (usize, usize) {
    let Some(here) = here else {
        return (0, trail.len());
    };
    match trail.iter().position(|&(sx, sz)| {
        base_x.checked_add(sx) == Some(here.x) && base_z.checked_add(sz) == Some(here.z)
    }) {
        Some(index) if index + 1 < trail.len() => (index, trail.len()),
        _ => (trail.len(), trail.len()),
    }
}
