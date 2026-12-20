use super::PROBE_RADIUS;
use crate::ground_take::GroundKey;
use crate::native::ActionContext;
use crate::reach_rules::{flood, Target};
use api::WorldTile;

/// Ticks a target that answered "I can't reach that!" stays out of the chooser.
pub const AVOID_TICKS: u64 = 10;
/// Opportunistic retargets allowed for one approach walk.
pub const RETARGET_LIMIT: u8 = 3;
/// A match found while walking replaces the walk only within this many route steps.
pub const RETARGET_STEPS: u32 = 12;

/// The chooser's search area: the authored anchor's area, or the player's
/// radius when no anchor was authored (`radius <= 0` means the whole scene).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub anchor: Option<WorldTile>,
    pub radius: i32,
}

impl Area {
    pub fn new(anchor: Option<WorldTile>, radius: i32) -> Self {
        Self { anchor, radius }
    }

    /// Whether a target at `tile` (`player_distance` from the player) is in the area.
    pub fn contains(&self, tile: WorldTile, player_distance: i32) -> bool {
        match self.anchor {
            Some(anchor) => anchor.chebyshev(tile) <= self.radius.max(PROBE_RADIUS),
            None => self.radius <= 0 || player_distance <= self.radius,
        }
    }

    pub(super) fn tie_break(&self, tile: WorldTile, player_distance: i32) -> i32 {
        self.anchor
            .map_or(player_distance, |anchor| anchor.chebyshev(tile))
    }
}

/// One chooser result. `Unreachable` is the best in-area match by anchor
/// distance when no match is route-reachable from the live player tile.
/// `Unverified` is the nearest straight-line match when no live reach flood
/// is posted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick<T> {
    Reachable(T),
    Unverified(T),
    Unreachable(T),
    None,
}

impl<T> Pick<T> {
    /// A match proven reachable by the live flood.
    pub fn reachable(self) -> Option<T> {
        match self {
            Pick::Reachable(value) => Some(value),
            _ => None,
        }
    }

    /// A match not known to be unreachable.
    pub fn usable(self) -> Option<T> {
        match self {
            Pick::Reachable(value) | Pick::Unverified(value) => Some(value),
            _ => None,
        }
    }

    pub fn any(self) -> Option<T> {
        match self {
            Pick::Reachable(value) | Pick::Unverified(value) | Pick::Unreachable(value) => {
                Some(value)
            }
            Pick::None => None,
        }
    }

    /// Strict selection only accepts a proven reachable match.
    pub fn select(self, strict: bool) -> Option<T> {
        if strict {
            self.reachable()
        } else {
            self.any()
        }
    }
}

/// Target identity the chooser can briefly avoid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvoidKey {
    Npc(usize),
    Tile(WorldTile),
    Ground(GroundKey),
}

/// A small, fixed set of recently unreachable targets, expiring by game tick.
#[derive(Debug, Clone, Copy, Default)]
pub struct Avoid {
    entries: [Option<(AvoidKey, u64)>; 4],
    next: usize,
    now: u64,
}

impl Avoid {
    /// Avoid `key` for [`AVOID_TICKS`] after `tick`.
    pub fn add(&mut self, key: AvoidKey, tick: u64) {
        self.entries[self.next] = Some((key, tick.saturating_add(AVOID_TICKS)));
        self.next = (self.next + 1) % self.entries.len();
    }

    /// Evaluate expiry against the current game tick.
    pub fn at(mut self, tick: u64) -> Self {
        self.now = tick;
        self
    }

    pub(super) fn contains(&self, key: AvoidKey) -> bool {
        self.entries
            .iter()
            .flatten()
            .any(|(entry, until)| *entry == key && self.now < *until)
    }
}

/// Distance between the player's and NPC's server path-head tiles.
/// An absent player or a different level cannot establish proximity.
pub(crate) fn npc_distance(cx: &ActionContext<'_>, npc: &api::snapshot::NpcView) -> i32 {
    cx.snapshot().local_player().map_or(i32::MAX, |player| {
        player.value.player.network.chebyshev(npc.network)
    })
}

/// Shared Quester target chooser. In-area matches that the player can reach
/// (footprint adjacency through wall-valid edges) rank by walking distance,
/// then by anchor distance (player distance without an anchor). Unknown
/// reachability keeps straight-line player distance as the walking estimate.
/// `target` names each row's rectangle and its observed distance from the player.
pub(super) fn choose<'a, T>(
    cx: &ActionContext<'_>,
    area: Area,
    rows: impl IntoIterator<Item = &'a T>,
    target: impl for<'r> Fn(&'r T) -> (Target<'r>, i32),
) -> Pick<&'a T> {
    let snapshot = cx.snapshot();
    let view = flood::live(
        snapshot.reach().map(|reach| reach.value),
        snapshot
            .local_player()
            .map(|player| player.value.player.network),
    );
    let mut reachable: Option<((u32, i32, u16), &'a T)> = None;
    let mut unreachable: Option<((i32, i32), &'a T)> = None;
    for row in rows {
        let (target, distance) = target(row);
        let tile = target.origin();
        if !area.contains(tile, distance) {
            continue;
        }
        let tie = area.tie_break(tile, distance);
        match walk_steps(view, target, distance) {
            Some((walk, rank)) => {
                let key = (walk, tie, rank);
                if reachable.is_none_or(|(best, _)| key < best) {
                    reachable = Some((key, row));
                }
            }
            None => {
                let key = (tie, distance);
                if unreachable.is_none_or(|(best, _)| key < best) {
                    unreachable = Some((key, row));
                }
            }
        }
    }
    match (reachable, unreachable) {
        (Some((_, row)), _) if view.is_some() => Pick::Reachable(row),
        (Some((_, row)), _) => Pick::Unverified(row),
        (None, Some((_, row))) => Pick::Unreachable(row),
        (None, None) => Pick::None,
    }
}

/// A row's walking steps and stand rank: the route stand when the live flood
/// proves one, else the straight-line distance at rank 0. `None` marks a row
/// with no route stand while the flood is posted.
fn walk_steps(
    view: Option<&api::query::ReachQueryView>,
    target: Target<'_>,
    distance: i32,
) -> Option<(u32, u16)> {
    match view {
        Some(view) => target
            .route_stand_in(view)
            .map(|stand| (stand.steps, stand.rank)),
        None => Some((u32::try_from(distance).unwrap_or(u32::MAX), 0)),
    }
}

pub fn choose_npc_matching<'a>(
    cx: &'a ActionContext<'_>,
    area: Area,
    avoid: &Avoid,
    matches: impl Fn(&api::snapshot::NpcView) -> bool,
) -> Pick<&'a api::snapshot::NpcView> {
    let Some(npcs) = cx.snapshot().npcs() else {
        return Pick::None;
    };
    choose(
        cx,
        area,
        npcs.value
            .iter()
            .filter(|npc| matches(npc) && !avoid.contains(AvoidKey::Npc(npc.index))),
        |npc| (Target::npc(npc), npc_distance(cx, npc)),
    )
}

/// The Quester's NPC chooser for `interact` and `use_on`: the NPC the last
/// click chose (`QuesterRetained::npc_pin`) while it is still that instance
/// ([`NpcSighting::admits`](crate::npc_pin::NpcSighting::admits): a
/// reused slot index does not count), matches, lies in `area`, is not avoided
/// and is reachable, else the nearest match. A Prod moves its sheep one tile
/// (`diseased_sheep.rs2:88`) and three sheep of a kind stand together
/// (`m40_52.jm2:7334-7345`), so the nearest match changes from one operation
/// to the next. An unreachable pin yields to a reachable match, and a gone
/// pin to the nearest.
pub fn choose_npc_sticky<'a>(
    cx: &'a ActionContext<'_>,
    area: Area,
    avoid: &Avoid,
    matches: impl Fn(&api::snapshot::NpcView) -> bool,
) -> Pick<&'a api::snapshot::NpcView> {
    if let Some(pin) = cx.quester_npc_pin() {
        let pinned = choose_npc_matching(cx, area, avoid, |npc| pin.admits(npc) && matches(npc));
        if matches!(pinned, Pick::Reachable(_) | Pick::Unverified(_)) {
            return pinned;
        }
    }
    choose_npc_matching(cx, area, avoid, matches)
}

pub fn choose_npc<'a>(
    cx: &'a ActionContext<'_>,
    id: i32,
    op: Option<&str>,
    area: Area,
    avoid: &Avoid,
) -> Pick<&'a api::snapshot::NpcView> {
    choose_npc_sticky(cx, area, avoid, |npc| npc_matches(npc, id, op))
}

/// The NPC of type `id` standing exactly on `tile`, wherever it is in the scene, since the tile
/// names it and the sticky pin must not swap it for a sibling; without a tile, `choose_npc`.
pub fn choose_npc_at<'a>(
    cx: &'a ActionContext<'_>,
    id: i32,
    op: Option<&str>,
    tile: Option<WorldTile>,
    area: Area,
    avoid: &Avoid,
) -> Pick<&'a api::snapshot::NpcView> {
    match tile {
        Some(tile) => choose_npc_matching(cx, Area::new(None, 0), avoid, |npc| {
            npc.network == tile && npc_matches(npc, id, op)
        }),
        None => choose_npc(cx, id, op, area, avoid),
    }
}

/// Whether `npc` is of type `id` and, when `op` is set, offers that operation.
fn npc_matches(npc: &api::snapshot::NpcView, id: i32, op: Option<&str>) -> bool {
    npc.r#type == Some(id as usize) && op.is_none_or(|op| npc_offers(npc, op))
}

fn npc_offers(npc: &api::snapshot::NpcView, op: &str) -> bool {
    npc.actions
        .iter()
        .flatten()
        .any(|action| action.eq_ignore_ascii_case(op))
}

/// The loc a pick wants: the loc of `id` (or of `name` when there is no `id`),
/// offering `op` when set and standing on `target_tile` when set.
#[derive(Clone, Copy, Debug)]
pub struct LocQuery<'a> {
    pub id: Option<i32>,
    pub name: Option<&'a str>,
    pub op: Option<&'a str>,
    pub target_tile: Option<WorldTile>,
}

/// An explicit `target_tile` selects that exact loc; without one any matching
/// loc in the area is fungible.
pub fn choose_loc<'a>(
    cx: &'a ActionContext<'_>,
    query: LocQuery<'_>,
    area: Area,
    avoid: &Avoid,
) -> Pick<&'a api::snapshot::LocView> {
    let Some(locs) = cx.snapshot().locs() else {
        return Pick::None;
    };
    let origin = cx.snapshot().here().map(|here| here.value);
    choose(
        cx,
        area,
        locs.value
            .iter()
            .filter(|loc| loc_matches(loc, query, avoid)),
        |loc| (Target::loc(loc), loc.distance_from(origin)),
    )
}

/// Whether `loc` is the wanted loc (by ID, or by name when no ID is given),
/// offers `op` when set, stands on `target_tile` when set, and is not avoided.
fn loc_matches(loc: &api::snapshot::LocView, query: LocQuery<'_>, avoid: &Avoid) -> bool {
    let identity = match query.id {
        Some(id) => loc.id == id,
        None => query.name.is_some_and(|want| loc_named(loc, want)),
    };
    identity
        && query.op.is_none_or(|op| loc_offers(loc, op))
        && query.target_tile.is_none_or(|tile| loc.tile == tile)
        && !avoid.contains(AvoidKey::Tile(loc.tile))
}

fn loc_named(loc: &api::snapshot::LocView, want: &str) -> bool {
    loc.name
        .as_deref()
        .is_some_and(|n| n.eq_ignore_ascii_case(want))
}

fn loc_offers(loc: &api::snapshot::LocView, op: &str) -> bool {
    loc.actions
        .iter()
        .flatten()
        .any(|a| a.eq_ignore_ascii_case(op))
}
