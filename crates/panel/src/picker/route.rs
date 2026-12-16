//! Remaining-route tile cache: flattens the focused slot's route path into
//! `(tile, transport)` runs with leg spans, advances a monotonic start index,
//! and hands the canvas a lock-ordered borrow (`RoutePathGuard`).

use std::sync::Mutex;

use api::snapshot::WorldTile;
use frontend_core::walk_map::{RouteProjectionView, WalkRoutePath, WalkRouteSource};
use nav_planner::contract::LegView;
use nav_planner::router::Leg;

use super::flood::release_flood_leases;
use super::locks::{lock_data, lock_nav_statics, DataGuard, NavStaticsGuard};
use crate::session::Session;

type RouteTiles = Vec<(WorldTile, bool)>;

#[derive(Clone, Copy, Eq, PartialEq)]
enum SpanKind {
    Walk,
    Transport,
    Operate,
}

struct LegSpan {
    kind: SpanKind,
    start: usize,
    end: usize,
}

struct RouteTileCache {
    source: WalkRouteSource,
    generation: u64,
    tiles: RouteTiles,
    operates: Vec<(usize, WorldTile)>,
    legs: Vec<LegSpan>,
    start: usize,
}

static ROUTE_TILES: Mutex<Option<RouteTileCache>> = Mutex::new(None);

/// Drop this consumer's flood cache. Reach stays bound to its pack
/// until pack detach clears `REACH_BINDING`.
pub fn release_map_leases() {
    let _nav = lock_nav_statics();
    release_flood_leases();
    *lock_data(&ROUTE_TILES) = None;
}

fn push_flat(tiles: &mut RouteTiles, tile: WorldTile, transport: bool) {
    if let Some(last) = tiles.last_mut() {
        if last.0 == tile {
            last.1 |= transport;
            return;
        }
    }
    tiles.push((tile, transport));
}

fn flatten_route(cache: &mut RouteTileCache, route: WalkRoutePath<'_>) {
    let RouteTileCache {
        tiles,
        legs,
        operates,
        ..
    } = cache;
    match route {
        WalkRoutePath::Legacy(route) => {
            for leg in &route.legs {
                match leg {
                    Leg::Walk { tiles: walk } => push_walk_leg(tiles, legs, walk),
                    Leg::Transport { edge } => push_transport_leg(tiles, legs, edge.at, edge.to),
                    Leg::Operate { action } => {
                        push_operate_leg(tiles, legs, operates, action.stand, action.at)
                    }
                }
            }
        }
        WalkRoutePath::Compact(view) => {
            for leg in view.legs() {
                match leg {
                    LegView::Walk(walk) => push_walk_leg(tiles, legs, walk),
                    LegView::Transport(hop) => {
                        push_transport_leg(tiles, legs, hop.anchor(), hop.landing())
                    }
                    LegView::Operate(action) => {
                        push_operate_leg(tiles, legs, operates, action.stand(), action.anchor())
                    }
                }
            }
        }
    }
}

fn push_walk_leg(tiles: &mut RouteTiles, legs: &mut Vec<LegSpan>, walk: &[WorldTile]) {
    if walk.is_empty() {
        return;
    }
    let start_len = tiles.len();
    for tile in walk {
        push_flat(tiles, *tile, false);
    }
    let start = if tiles.len() > start_len {
        start_len
    } else {
        start_len.saturating_sub(1)
    };
    if !tiles.is_empty() {
        legs.push(LegSpan {
            kind: SpanKind::Walk,
            start,
            end: tiles.len() - 1,
        });
    }
}

fn push_transport_leg(
    tiles: &mut RouteTiles,
    legs: &mut Vec<LegSpan>,
    at: WorldTile,
    to: WorldTile,
) {
    push_flat(tiles, at, true);
    let at_idx = tiles.len() - 1;
    push_flat(tiles, to, true);
    legs.push(LegSpan {
        kind: SpanKind::Transport,
        start: at_idx,
        end: tiles.len() - 1,
    });
}

fn push_operate_leg(
    tiles: &mut RouteTiles,
    legs: &mut Vec<LegSpan>,
    operates: &mut Vec<(usize, WorldTile)>,
    stand: WorldTile,
    at: WorldTile,
) {
    push_flat(tiles, stand, false);
    let index = tiles.len() - 1;
    operates.push((index, at));
    legs.push(LegSpan {
        kind: SpanKind::Operate,
        start: index,
        end: index,
    });
}

fn remaining_start(
    tiles: &[(WorldTile, bool)],
    legs: &[LegSpan],
    here: Option<WorldTile>,
    floor: usize,
) -> usize {
    let Some(here) = here else {
        return floor;
    };
    if tiles.is_empty() {
        return 0;
    }
    let mut index = 0;
    while index < legs.len() {
        let span = &legs[index];
        if span.kind != SpanKind::Operate && tiles.get(span.end).is_some_and(|tile| tile.0 == here)
        {
            index += 1;
            continue;
        }
        break;
    }
    let computed = match legs.get(index) {
        Some(span) if span.kind == SpanKind::Walk => tiles[span.start..=span.end]
            .iter()
            .position(|tile| tile.0 == here)
            .map(|pos| span.start + pos)
            .unwrap_or(span.start),
        Some(span) => span.start,
        None => tiles.len(),
    };
    computed.max(floor)
}

fn update_route_cache(
    computed: Option<(WalkRouteSource, u64, WalkRoutePath<'_>)>,
    here: Option<WorldTile>,
) {
    let _nav = lock_nav_statics();
    let mut cache = lock_data(&ROUTE_TILES);
    let Some((source, generation, route)) = computed else {
        *cache = None;
        return;
    };
    if let Some(row) = cache
        .as_mut()
        .filter(|row| row.source == source && row.generation == generation)
    {
        let start = remaining_start(&row.tiles, &row.legs, here, row.start);
        row.start = start;
        return;
    }
    let mut row = RouteTileCache {
        source,
        generation,
        tiles: Vec::new(),
        operates: Vec::new(),
        legs: Vec::new(),
        start: 0,
    };
    flatten_route(&mut row, route);
    row.start = remaining_start(&row.tiles, &row.legs, here, 0);
    *cache = Some(row);
}

/// Remaining route tiles for the focused slot, cached by `(source, generation)`. `here`
/// advances a monotonic start index. Source precedence lives in `Play::with_map_route`.
pub(crate) fn bind_focused_route_cache(session: &Session, here: Option<WorldTile>) {
    let Some(name) = session.focused_name() else {
        update_route_cache(None, here);
        return;
    };
    let read = |projection: Option<RouteProjectionView<'_>>| {
        update_route_cache(projection.map(route_computation), here);
    };
    #[cfg(feature = "live-harness")]
    let has_live_route = session
        .core
        .live_runner()
        .with_route_for(&name, |_, route, _| {
            if let Some(route) = route {
                let live = Some(RouteProjectionView::legacy(
                    route,
                    WalkRouteSource::Live,
                    session.route_gen(),
                    None,
                ));
                session.core.with_walk_route(&name, live, read);
                true
            } else {
                false
            }
        });
    #[cfg(feature = "live-harness")]
    if has_live_route {
        return;
    }
    session.core.with_walk_route(&name, None, read);
}

fn route_computation(
    projection: RouteProjectionView<'_>,
) -> (WalkRouteSource, u64, WalkRoutePath<'_>) {
    let stamp = projection.stamp();
    (stamp.source(), stamp.generation(), projection.route())
}

/// Borrowed remaining route tiles for the canvas draw. Lock order: nav statics, then
/// `ROUTE_TILES`; fields drop in declaration order so the path unlocks first.
pub(crate) struct RoutePathGuard {
    path: DataGuard<'static, Option<RouteTileCache>>,
    _nav: NavStaticsGuard,
}

impl RoutePathGuard {
    pub(crate) fn as_slice(&self) -> &[(WorldTile, bool)] {
        match &*self.path {
            Some(cache) => {
                let start = cache.start.min(cache.tiles.len());
                &cache.tiles[start..]
            }
            None => &[],
        }
    }

    pub(crate) fn operate_markers(&self) -> &[(usize, WorldTile)] {
        self.path.as_ref().map_or(&[], operate_markers_from_row)
    }
}

fn operate_markers_from_row(row: &RouteTileCache) -> &[(usize, WorldTile)] {
    &row.operates[row
        .operates
        .partition_point(|&(index, _)| index < row.start)..]
}

pub(crate) fn lock_route_path() -> RoutePathGuard {
    let nav = lock_nav_statics();
    RoutePathGuard {
        path: lock_data(&ROUTE_TILES),
        _nav: nav,
    }
}
