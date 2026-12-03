//! Navigation debug paint: route projection, path tiles, hop labels and the path camera.

use super::*;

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
    match select_walk_route_source(
        driven && live.0.is_some(),
        script.is_some(),
        walk.0.is_some(),
    ) {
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
pub(super) struct NavPublishCfg {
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

pub(super) fn update_nav_debug_flags(flags_owner: bool, drawing: bool, settings: &NavSettings) {
    if !flags_owner {
        return;
    }
    if drawing && (settings.collision_fill || settings.nsew_labels) {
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
    let NavPaintFacts {
        route,
        here,
        trail,
        run_on,
        click,
    } = facts;
    let SceneBounds { base_x, base_z } = scene;
    let route = route.and_then(|route| route_view_for_paint(world, route));
    let first_leg = route.map_or(0, |route| first_remaining_leg(route, here));
    let show_collision = settings.collision_fill;
    let show_nsew = settings.nsew_labels;
    let show_path = settings.show_nav_path;
    let show_trail = show_path && settings.client_trail;
    let show_hulls = show_path && settings.hop_labels;
    let show_labels = show_hulls;

    let defaults = NavDebugColors::default();
    let colors = NavDebugColors {
        collision: parse_html_color(&settings.color_collision, defaults.collision),
        nsew: parse_html_color(&settings.color_text, defaults.nsew),
        path: parse_html_color(&settings.color_path, defaults.path),
        path_hop: parse_html_color(&settings.color_transport, defaults.path_hop),
        trail: parse_html_color(&settings.color_client, defaults.trail),
        trail_run: parse_html_color(&settings.color_client_run_alt, defaults.trail_run),
        hull: parse_html_color(&settings.color_transport, defaults.hull),
        click: parse_html_color(&settings.color_click, defaults.click),
        ..defaults
    };

    let sidecar = if show_collision || show_nsew {
        crate::picker::flags_sidecar_for(
            world.collision.origin,
            world.collision.width,
            world.collision.height,
        )
    } else {
        None
    };
    let side = sidecar.as_deref().map(Vec::as_slice);
    let reach_bits = if show_collision || show_nsew {
        crate::picker::reach_bitset(world)
    } else {
        None
    };

    let mut collision_count = 0usize;
    visit_collision_facts(
        world,
        base_x,
        base_z,
        settings,
        side,
        reach_bits.as_deref(),
        |_| {
            collision_count = collision_count.saturating_add(1);
            Ok(())
        },
    )?;

    let path_len = if show_path {
        route.map_or(Ok(0), |route| {
            visit_remaining_path_tiles(route, here, first_leg, |_, _, _| Ok(()))
        })?
    } else {
        0
    };
    let mut path_count = 0usize;
    if show_path {
        if let Some(route) = route {
            visit_remaining_path_tiles(route, here, first_leg, |index, tile, transport| {
                if selected_path_index(index, path_len, transport)
                    && scene_coordinates(tile, base_x, base_z).is_some()
                {
                    path_count = path_count.saturating_add(1);
                }
                Ok(())
            })?;
        }
    }

    let mut hull_count = 0usize;
    if show_hulls {
        if let Some(route) = route {
            visit_hull_targets(route, here, first_leg, base_x, base_z, |_| {
                hull_count = hull_count.saturating_add(1);
                Ok(())
            })?;
        }
    }
    let mut label_count = 0usize;
    let mut label_bytes = 0usize;
    if show_labels {
        if let Some(route) = route {
            visit_hop_labels(route, first_leg, base_x, base_z, |_, _, text| {
                label_count = label_count.saturating_add(1);
                label_bytes = label_bytes.saturating_add(text.len());
                Ok(())
            })?;
        }
    }

    let (trail_start, trail_end) = if show_trail {
        trail_bounds(trail, here, base_x, base_z)
    } else {
        (0, 0)
    };
    let mut trail_count = 0usize;
    for &(sx, sz) in &trail[trail_start..trail_end] {
        let Some(tile) = trail_world_tile(sx, sz, base_x, base_z) else {
            continue;
        };
        if scene_coordinates(tile, base_x, base_z).is_some() {
            trail_count = trail_count.saturating_add(1);
        }
    }

    let mut builder = NavDebugPaintBuilder::with_capacity(
        collision_count,
        path_count,
        trail_count,
        hull_count,
        label_count,
        label_bytes,
    )?;
    builder.set_colors(colors);
    builder.set_visibility(show_collision, show_nsew, show_path, show_trail, show_hulls);
    builder.set_click(if show_path {
        click.and_then(|tile| scene_coordinates(tile, base_x, base_z))
    } else {
        None
    });

    visit_collision_facts(
        world,
        base_x,
        base_z,
        settings,
        side,
        reach_bits.as_deref(),
        |cell| builder.push_collision(cell),
    )?;
    if show_path {
        if let Some(route) = route {
            visit_remaining_path_tiles(route, here, first_leg, |index, tile, transport| {
                if selected_path_index(index, path_len, transport) {
                    if let Some((lx, lz)) = scene_coordinates(tile, base_x, base_z) {
                        builder.push_path((lx, lz, transport))?;
                    }
                }
                Ok(())
            })?;
        }
    }
    if show_hulls {
        if let Some(route) = route {
            visit_hull_targets(route, here, first_leg, base_x, base_z, |hull| {
                if !builder.contains_hull(hull) {
                    builder.push_hull(hull)?;
                }
                Ok(())
            })?;
        }
    }
    if show_labels {
        if let Some(route) = route {
            visit_hop_labels(route, first_leg, base_x, base_z, |lx, lz, text| {
                builder.push_label(lx, lz, text)
            })?;
        }
    }
    for &(sx, sz) in &trail[trail_start..trail_end] {
        let Some(tile) = trail_world_tile(sx, sz, base_x, base_z) else {
            continue;
        };
        if let Some((lx, lz)) = scene_coordinates(tile, base_x, base_z) {
            let run_alt = run_on && ((tile.x as i64 + tile.z as i64) & 1) != 0;
            builder.push_trail((lx, lz, run_alt))?;
        }
    }
    builder.finish()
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
        .take_while(|leg| match *leg {
            LegView::Walk(tiles) => tiles.last().is_some_and(|last| *last == here),
            LegView::Transport(hop) => hop.landing() == here,
            LegView::Operate(_) => false,
        })
        .count()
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
                let tiles = if index == first_leg {
                    if let Some(here) = here {
                        if let Some(position) = tiles.iter().position(|tile| *tile == here) {
                            &tiles[position..]
                        } else {
                            tiles
                        }
                    } else {
                        tiles
                    }
                } else {
                    tiles
                };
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
                let mut length = tiles.len();
                if index == first_leg {
                    if let Some(here) = here {
                        if let Some(position) = tiles.iter().position(|tile| *tile == here) {
                            length = tiles.len() - position;
                        }
                    }
                }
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
                if let Some((scene_x, scene_z)) = scene_coordinates(at, base_x, base_z) {
                    visit(NavDebugHull {
                        loc_id,
                        scene_x,
                        scene_z,
                    })?;
                }
            }
        }
        tile_index = tile_index.saturating_add(advance);
    }
    Ok(())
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

fn visit_collision_facts(
    world: &NavWorld,
    base_x: i32,
    base_z: i32,
    settings: &NavSettings,
    side: Option<&[u32]>,
    reach_bits: Option<&[u64]>,
    mut visit: impl FnMut(NavDebugCell) -> Result<(), RenderLimit>,
) -> Result<(), RenderLimit> {
    if !settings.collision_fill && !settings.nsew_labels {
        return Ok(());
    }
    let (Ok(width), Ok(height)) = (
        i32::try_from(world.collision.width),
        i32::try_from(world.collision.height),
    ) else {
        return Ok(());
    };
    let origin = world.collision.origin;
    for lz in 0..SCENE_TILES {
        for lx in 0..SCENE_TILES {
            let Some(x) = base_x.checked_add(lx) else {
                continue;
            };
            let Some(z) = base_z.checked_add(lz) else {
                continue;
            };
            if !x
                .checked_sub(origin.x)
                .is_some_and(|delta| delta >= 0 && delta < width)
                || !z
                    .checked_sub(origin.z)
                    .is_some_and(|delta| delta >= 0 && delta < height)
            {
                continue;
            }
            let tile = WorldTile {
                x,
                z,
                level: origin.level,
            };
            let facts = collision_at_with(&world.collision, tile, side);
            let mut bits = 0u8;
            if facts.n {
                bits |= FACE_N;
            }
            if facts.s {
                bits |= FACE_S;
            }
            if facts.e {
                bits |= FACE_E;
            }
            if facts.w {
                bits |= FACE_W;
            }
            if facts.ne {
                bits |= CORNER_NE;
            }
            if facts.se {
                bits |= CORNER_SE;
            }
            if facts.nw {
                bits |= CORNER_NW;
            }
            if facts.sw {
                bits |= CORNER_SW;
            }
            if (settings.collision_fill && (facts.blocked || bits != 0))
                || (settings.nsew_labels && bits != 0)
            {
                visit(NavDebugCell {
                    lx,
                    lz,
                    bits,
                    blocked: facts.blocked,
                    reach: reach_bits.is_none_or(|bits| reached(bits, &world.collision, tile)),
                })?;
            }
            // The checked offsets above bound this tile to the baked grid.
        }
    }
    Ok(())
}

pub(super) fn camera_path_yaw(
    world: &NavWorld,
    route: Option<WalkRoutePath<'_>>,
    here: Option<WorldTile>,
) -> Option<i32> {
    const LOOK_AHEAD: usize = 12;
    let here = here?;
    let route = route.and_then(|route| route_view_for_paint(world, route))?;
    let first_leg = first_remaining_leg(route, Some(here));
    let mut tiles = [here; LOOK_AHEAD + 1];
    let mut transport = [false; LOOK_AHEAD + 1];
    let mut length = 0usize;
    let mut found_here = false;
    visit_remaining_path_tiles(route, Some(here), first_leg, |_, tile, hop| {
        if !found_here {
            if tile == here {
                found_here = true;
                tiles[0] = tile;
                transport[0] = hop;
                length = 1;
            }
        } else if length < tiles.len() {
            tiles[length] = tile;
            transport[length] = hop;
            length += 1;
        }
        Ok(())
    })
    .ok()?;
    found_here.then(|| {
        nav_planner::camera::path_facing_yaw(
            here,
            &tiles[..length],
            &transport[..length],
            LOOK_AHEAD,
        )
    })?
}

/// Ease orbit yaw toward the remaining path (host-write, no client opcode).
/// Desired heading is held until it moves ≥ `TARGET_RETARGET_MIN` so a
/// corridor does not twitch; ease velocity is ours, not the keycam field
/// (`follow_camera` would double-integrate it).
pub(super) fn apply_path_camera(client: &mut Client, sampled: Option<i32>) {
    if client.shell.key_held[1] == 1 || client.shell.key_held[2] == 1 {
        return;
    }
    let Some(sampled) = sampled else {
        return;
    };
    let mut hold = PATH_CAM.lock().expect("PATH_CAM lock is never poisoned");
    hold.desired = Some(nav_planner::camera::hold_desired(hold.desired, sampled));
    let Some(target) = hold.desired else {
        return;
    };
    let (yaw, v) = nav_planner::camera::ease_yaw(client.orbit_camera_yaw, target, hold.vel);
    hold.vel = v;
    client.orbit_camera_yaw = yaw;
    // Keycam must not also integrate our ease velocity.
    client.orbit_camera_yaw_velocity = 0;
}

struct PathCamHold {
    desired: Option<i32>,
    vel: f32,
}

static PATH_CAM: Mutex<PathCamHold> = Mutex::new(PathCamHold {
    desired: None,
    vel: 0.0,
});

/// Commit a candidate only if this slot still owns focused GPU nav paint.
///
/// Candidate construction does not hold the focus lock. Recheck the owner
/// while publishing so an old frame cannot restore paint after focus moves.
pub(super) fn publish_nav_debug_paint(
    client: &mut Client,
    name: &str,
    focus: &Mutex<crate::focus::Focus>,
    nav_paint_cache: &Mutex<crate::nav_paint_cache::Cache>,
    facts: crate::nav_paint_cache::Facts,
    candidate: Option<Result<(NavDebugPaint, Option<BudgetCharge>), RenderLimit>>,
) -> bool {
    let focus = focus.lock().expect("focus lock is never poisoned");
    let active = focus.focused.as_deref() == Some(name)
        && draw_for_slot(&focus, name)
        && client.nav_debug_drawable();
    let facts = crate::nav_paint_cache::Facts { active, ..facts };
    let changed = nav_paint_cache
        .lock()
        .expect("nav_paint_cache lock is never poisoned")
        .last_frame(name)
        != Some(facts);

    if !active {
        if changed || client.nav_debug_paint().is_some() {
            client.set_nav_debug_paint(None);
        }
        nav_paint_cache
            .lock()
            .expect("nav_paint_cache lock is never poisoned")
            .record(
                name,
                crate::nav_paint_cache::Facts {
                    trail: crate::nav_paint_cache::trail_fingerprint(&client.try_move_path),
                    ..facts
                },
            );
        return false;
    }
    if !changed {
        return false;
    }
    let Some(candidate) = candidate else {
        client.set_nav_debug_paint(None);
        nav_paint_cache
            .lock()
            .expect("nav_paint_cache lock is never poisoned")
            .invalidate(name);
        return false;
    };
    if client.set_budgeted_nav_debug_paint(candidate).is_ok() {
        nav_paint_cache
            .lock()
            .expect("nav_paint_cache lock is never poisoned")
            .record(
                name,
                crate::nav_paint_cache::Facts {
                    trail: crate::nav_paint_cache::trail_fingerprint(&client.try_move_path),
                    ..facts
                },
            );
        true
    } else {
        false
    }
}
