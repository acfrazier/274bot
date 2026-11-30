//! The reach capability: every decision "can the player operate this loc,
//! NPC or ground item from here, and where must it stand", in one place.
//!
//! A [`Target`] is the rectangle the engine measures against: a loc's rotated
//! footprint, an NPC's size, or one ground tile. Two engine triggers serve a
//! click on it, and [`Serve`] says which one applies:
//!
//! - the **operate** trigger (`[oploc…]`, `[opnpc…]`, `[opobj…]`) runs when the
//!   player stands at the target: a loc through the footprint and wall-side rule
//!   (`ReachStrategy.ts`, `PathingEntity.ts:407-414`), an NPC beside its whole
//!   rectangle across a wall-valid edge and never inside it (`reachedEntity`,
//!   shape `-2`, [`flood::npc_operable`]);
//! - the **approach** trigger (`[aploc…]`, `[apnpc…]`, `[apobj…]`) runs from inside
//!   the approach range with line of sight (`Player.ts:1185-1217`,
//!   `PathingEntity.ts:422-436`, `GameMap.ts:467-469`).
//!
//! The server never walks a player to a loc or ground item by itself, so a
//! caller that wants the click to land first brings the player to a tile the
//! trigger accepts: [`Target::walk`] says whether it must (a [`WalkRequest`]) or
//! whether the click can go out now. Everything after that (the click, its
//! settlement, retries) is the caller's.
//!
//! Callers: the Quester families (`Reach`, interact, use-on, dialogue), combat,
//! the Gatherer, banking and the rs2b0t compat reach members. The geometry the
//! rules read lives in `api::query` ([`api::query::loc_approach`], the frozen line
//! of sight, the reach flood); [`flood`] reads the posted flood. Nothing here
//! allocates, and nothing holds state.

pub mod flood;

use crate::native::{WalkEnd, WalkReceipt, WalkRefusal, WalkRequest};
use crate::quester::families::reach::walk_request;
use api::game_data::ApproachMode;
use api::query::loc_approach;
use api::query::ReachQueryView;
use api::quest_progress::EvidenceStamp;
use api::snapshot::{LocLayer, LocView, NpcView, SnapshotView};
use api::WorldTile;
use flood::{Footprint, RouteStand};

pub use api::query::loc_approach::APPROACH_RANGE;

/// What a reach decision measures against.
#[derive(Debug, Clone, Copy)]
pub struct Target<'a> {
    fp: Footprint,
    kind: Kind<'a>,
}

#[derive(Debug, Clone, Copy)]
enum Kind<'a> {
    Loc(&'a LocView),
    Npc,
    Ground,
}

impl<'a> Target<'a> {
    /// A placed loc: its rotated footprint.
    pub fn loc(loc: &'a LocView) -> Self {
        Self {
            fp: Footprint {
                tile: loc.tile,
                width: loc.footprint_width.max(1),
                length: loc.footprint_length.max(1),
            },
            kind: Kind::Loc(loc),
        }
    }

    /// An NPC: its `size` x `size` rectangle.
    pub fn npc(npc: &NpcView) -> Self {
        Self::npc_at(npc.network, npc.size)
    }

    /// An NPC of `size` whose south-west tile is `tile`.
    pub fn npc_at(tile: WorldTile, size: i32) -> Self {
        Self {
            fp: Footprint {
                tile,
                width: size.max(1),
                length: size.max(1),
            },
            kind: Kind::Npc,
        }
    }

    /// A ground item: one tile (`[apobjt,…]`, Telekinetic Grab).
    pub fn ground(tile: WorldTile) -> Self {
        Self {
            fp: Footprint {
                tile,
                width: 1,
                length: 1,
            },
            kind: Kind::Ground,
        }
    }

    /// The target's south-west tile.
    pub fn origin(self) -> WorldTile {
        self.fp.tile
    }

    /// The tiles the target covers.
    pub fn footprint(self) -> Footprint {
        self.fp
    }

    /// An NPC is a pathing entity: the engine never serves an approach trigger
    /// to a player standing under it (`PathingEntity.ts:426-429`). A loc or a
    /// ground item can be approached from its own tile.
    fn overlaps(self, from: WorldTile) -> bool {
        matches!(self.kind, Kind::Npc) && self.fp.contains(from)
    }

    fn distance(self, from: WorldTile) -> Option<i32> {
        loc_approach::approach_distance(self.fp.tile, self.fp.width, self.fp.length, from)
    }

    /// `from` is outside the rectangle and orthogonally against one of its sides,
    /// the straight-line form of the engine's exclusive-rectangle reach
    /// (`RectangleBoundary.ts:15-27`): a corner tile is not beside it.
    fn beside(self, from: WorldTile) -> bool {
        let Footprint {
            tile,
            width,
            length,
        } = self.fp;
        from.level == tile.level && {
            let dx = (from.x - from.x.clamp(tile.x, tile.x + width - 1)).abs();
            let dz = (from.z - from.z.clamp(tile.z, tile.z + length - 1)).abs();
            matches!((dx, dz), (1, 0) | (0, 1))
        }
    }

    fn sight(self, snapshot: SnapshotView<'_>, from: WorldTile) -> Option<bool> {
        snapshot.approach_sight(self.fp.tile, self.fp.width, self.fp.length, from)
    }
}

/// Which engine trigger serves a click, from the content's approach facts and
/// the target's reachability ([`ApproachMode::applies`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Serve {
    /// The operate trigger: the player stands at the target. `reachable` is the
    /// chooser's verdict that a stand exists (an unreachable NPC or ground item
    /// is approached, not clicked).
    Stand { reachable: bool },
    /// The approach trigger, served from inside this range with line of sight.
    Range(i32),
}

impl Serve {
    /// The trigger `mode` selects for a target with this reachability.
    pub fn of(mode: ApproachMode, reachable: bool) -> Self {
        if mode.applies(reachable) {
            Self::Range(mode.range())
        } else {
            Self::Stand { reachable }
        }
    }
}

/// The answer of [`Target::next_stand_in`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandSearch {
    /// No flood from the player's tile is posted: nothing is known.
    Unknown,
    /// The flood has no legal stand left that the caller has not ruled out.
    Exhausted,
    Found(WorldTile),
}

/// The answer of [`Target::stand_facts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StandFacts {
    /// The operate trigger is served from the player's tile.
    pub ready: bool,
    /// The exact stand to walk to, when the flood reaches one.
    pub stand: Option<WorldTile>,
}

/// The walk that brings the player to a tile its click can be served from.
#[derive(Clone)]
pub struct Approach {
    pub request: WalkRequest,
    /// A straight-wall approach that targets its facing tile may retry from the
    /// wall tile, once, when routing finds no path ([`loc_wall_route_failed`]).
    pub wall_fallback: Option<WorldTile>,
    /// Walking depth to the request's target in the live flood, when the flood
    /// knows it (an NPC's stand walk); `None` otherwise.
    pub steps: Option<u32>,
}

impl Target<'_> {
    /// The player's network tile once the scene and player are posted.
    fn here(snapshot: SnapshotView<'_>) -> Option<WorldTile> {
        snapshot
            .local_player()
            .map(|player| player.value.player.network)
    }

    /// The posted flood when it starts on the live player tile.
    fn flood<'s>(snapshot: SnapshotView<'s>) -> Option<&'s ReachQueryView> {
        flood::live(
            snapshot.reach().map(|reach| reach.value),
            Self::here(snapshot),
        )
    }

    /// Whether a live reach flood from the player's tile is posted.
    pub fn flood_known(snapshot: SnapshotView<'_>) -> bool {
        Self::flood(snapshot).is_some()
    }

    /// The best stand on, or wall-valid beside, the target in a flood that
    /// starts on the player's tile ([`flood::live`]), with its walking depth.
    pub fn route_stand_in(self, view: &ReachQueryView) -> Option<RouteStand> {
        flood::route_stand(view, self.fp)
    }

    /// Walking depth to the best stand in `view` ([`Self::route_stand_in`]).
    pub fn steps_in(self, view: &ReachQueryView) -> Option<u32> {
        self.route_stand_in(view).map(|stand| stand.steps)
    }

    /// [`Self::route_stand_in`] on the snapshot's live flood. `None` when the
    /// flood is not live or reaches no stand.
    pub fn route_stand(self, snapshot: SnapshotView<'_>) -> Option<RouteStand> {
        self.route_stand_in(Self::flood(snapshot)?)
    }

    /// Walking depth to the best stand ([`Self::route_stand`]).
    pub fn steps(self, snapshot: SnapshotView<'_>) -> Option<u32> {
        self.route_stand(snapshot).map(|stand| stand.steps)
    }

    /// The exact tile to walk to so the operate trigger is served: for a loc with a
    /// footprint model, the flood-reachable tile the footprint stand rule accepts
    /// that is nearest the player (a bank booth's counter tile; the rule
    /// [`Self::operable`] settles with); otherwise the best flood stand
    /// ([`Self::route_stand`]). `None` when no stand is reachable or no live
    /// flood is posted.
    pub fn stand(self, snapshot: SnapshotView<'_>) -> Option<WorldTile> {
        if let Kind::Loc(loc) = self.kind {
            if let Some(approach) = snapshot.booth_approach(loc) {
                return approach.value.dest;
            }
        }
        self.route_stand(snapshot).map(|stand| stand.tile)
    }

    /// Whether the live flood reaches a stand: `None` while no live flood is
    /// posted, which knows nothing.
    pub fn reachable(self, snapshot: SnapshotView<'_>) -> Option<bool> {
        self.reachable_in(
            snapshot.reach().map(|reach| reach.value),
            Self::here(snapshot)?,
        )
    }

    /// [`Self::reachable`] for a flood `view` that must start on `here`
    /// ([`flood::live`]); `None` when it does not.
    pub fn reachable_in(self, view: Option<&ReachQueryView>, here: WorldTile) -> Option<bool> {
        let view = flood::live(view, Some(here))?;
        Some(self.route_stand_in(view).is_some())
    }

    /// An NPC target's operate rule ([`flood::npc_operable`]) from `here` in
    /// `view`, for a caller with no snapshot (the rs2b0t compat rows). With no
    /// live flood the straight-line check stands: orthogonally beside the
    /// rectangle, never on a diagonal and never inside it. Always `false` for a
    /// target that is not an NPC.
    pub fn npc_operable_in(self, view: Option<&ReachQueryView>, here: WorldTile) -> bool {
        matches!(self.kind, Kind::Npc)
            && match view {
                Some(view) => flood::npc_operable(view, here, self.fp).unwrap_or(false),
                None => self.beside(here),
            }
    }

    /// The nearest legal stand beside an NPC target that `skip` does not rule
    /// out, for a caller that tries one stand per attempt and keeps its own
    /// list of the stands it has tried ([`flood::stand_beside`]). The flood must
    /// start on `here` ([`flood::live`]); a flood that does not knows nothing.
    /// Always [`StandSearch::Exhausted`] for a target that is not an NPC.
    pub fn next_stand_in(
        self,
        view: Option<&ReachQueryView>,
        here: WorldTile,
        skip: impl Fn(WorldTile) -> bool,
    ) -> StandSearch {
        let Some(view) = flood::live(view, Some(here)) else {
            return StandSearch::Unknown;
        };
        match self.kind {
            Kind::Npc => flood::stand_beside(view, self.fp, skip)
                .map_or(StandSearch::Exhausted, StandSearch::Found),
            Kind::Loc(_) | Kind::Ground => StandSearch::Exhausted,
        }
    }

    /// The operate trigger's reach: the player stands at the target.
    ///
    /// - A footprint loc: the shared stand rule (rotated footprint, force-approach
    ///   sides, live wall flags; `ReachStrategy.reachRectangle`).
    /// - A loc without a footprint model: a straight wall across its facing
    ///   side, else the plain tile arrival at radius one.
    /// - An NPC: beside its whole rectangle across a wall-valid edge, never
    ///   inside it ([`flood::npc_operable`]).
    /// - A ground item: on its tile (`reachedObj`, shape `-1`,
    ///   `GameMap.ts:436-438`).
    ///
    /// The engine's verdict for a straight wall it models ([`straight_wall_known`],
    /// [`wall_operable`]) is final, with or without a scene: the facing side and
    /// the wall's own tile need no collision flags, and an along-wall side whose
    /// step mask is not posted is not proven. Where the scene is otherwise
    /// unknown (the collision flags the loc rules read are not posted), a
    /// footprint loc is decided by the live flood's wall-valid adjacency, or is
    /// not proven without one, and any other loc by the straight line: within one
    /// tile of its rectangle. An NPC with no live flood takes the straight line
    /// too.
    pub fn operable(self, snapshot: SnapshotView<'_>) -> bool {
        let Some(here) = Self::here(snapshot) else {
            return false;
        };
        match self.kind {
            Kind::Loc(loc) => {
                let footprint = loc_walk_id(loc).is_some();
                if !footprint
                    && loc.layer == LocLayer::Wall
                    && straight_wall_known(loc.shape, loc.angle)
                {
                    // The engine's wall rule has a verdict for this wall and it
                    // is the whole answer (`ReachStrategy.reachWall1`,
                    // `ReachStrategy.ts:98-128`): a tile beside the wall on the
                    // refused side is not an operating tile, however near.
                    wall_operable(
                        snapshot.reach().map(|reach| reach.value),
                        here,
                        loc.tile,
                        loc.shape,
                        loc.angle,
                    )
                } else if self.sight(snapshot, here).is_none() {
                    // No scene posted around both tiles: the collision flags the
                    // footprint rule reads are unknown.
                    if footprint {
                        Self::flood(snapshot).is_some_and(|view| {
                            self.fp.contains(here)
                                || flood::npc_operable(view, here, self.fp) == Some(true)
                        })
                    } else {
                        self.distance(here).is_some_and(|d| d <= 1)
                    }
                } else {
                    arrived(snapshot, here, loc.tile, 1, footprint.then_some(loc.id))
                }
            }
            Kind::Npc => self.npc_operable_in(snapshot.reach().map(|reach| reach.value), here),
            Kind::Ground => here == self.fp.tile,
        }
    }

    /// [`Self::operable`] for a loc the footprint stand rule models
    /// ([`loc_walk_id`]) once the scene around the player is posted; `None`
    /// otherwise (no model, no scene, no player tile, or not a loc). For a
    /// caller that posts the verdict rather than acting on it (the rs2b0t clue
    /// pages), so an unknown is never posted as a refusal.
    pub fn footprint_operable(self, snapshot: SnapshotView<'_>) -> Option<bool> {
        let Kind::Loc(loc) = self.kind else {
            return None;
        };
        let here = Self::here(snapshot)?;
        (loc_walk_id(loc).is_some() && self.sight(snapshot, here).is_some())
            .then(|| self.operable(snapshot))
    }

    /// The operate verdict and stand of a footprint loc for a caller that posts
    /// them (the rs2b0t clue bank page): whether the click is served from here
    /// ([`Self::footprint_operable`]) and the exact tile to walk to otherwise
    /// ([`Self::stand`]). `None` until both the scene and a live flood from the
    /// player's tile are posted.
    pub fn stand_facts(self, snapshot: SnapshotView<'_>) -> Option<StandFacts> {
        if !Self::flood_known(snapshot) {
            return None;
        }
        Some(StandFacts {
            ready: self.footprint_operable(snapshot)?,
            stand: self.stand(snapshot),
        })
    }

    /// A short loc approach the client can perform while the caller keeps enough
    /// of its settlement window for the operation. Straight-wall facing remains
    /// native-walk owned; a force-approach loc needs its actual footprint stand.
    pub fn client_approach_ready(self, snapshot: SnapshotView<'_>, max_steps: u32) -> bool {
        if self.operable(snapshot) {
            return true;
        }
        let Kind::Loc(loc) = self.kind else {
            return false;
        };
        if loc.layer == LocLayer::Wall && loc.shape == 0 {
            return false;
        }
        let Some(view) = Self::flood(snapshot) else {
            return false;
        };
        let steps = if loc.force_approach == 0 {
            self.steps_in(view)
        } else {
            snapshot
                .booth_approach(loc)
                .and_then(|approach| approach.value.dest)
                .and_then(|stand| flood::route_to(view, stand))
                .map(|route| route.steps)
        };
        steps.is_some_and(|steps| steps <= max_steps)
    }

    /// The player is within `range` of the target: the distance half of the
    /// condition for `Player.tryInteract` to run its approach script
    /// (`Player.ts:1185-1186`, `PathingEntity.ts:422-436`). An NPC the player
    /// stands under is never in range. A player tile not yet posted is out of
    /// range.
    pub fn in_range(self, snapshot: SnapshotView<'_>, range: i32) -> bool {
        Self::here(snapshot).is_some_and(|here| {
            !self.overlaps(here) && self.distance(here).is_some_and(|d| d <= range)
        })
    }

    /// The approach script runs on the server's next tick: in range and, where
    /// the scene shows it, with a clear line of sight (`Player.ts:1185-1186`). A
    /// click without sight is still sent and the server decides, but it is not
    /// an in-range click for settlement. The server never walks a player to its
    /// target by itself (`Player.pathToPathingTarget` returns for a non-pathing
    /// target, `Player.ts:1054-1057`; an NPC target follows the client's path),
    /// so range is the bot's to reach before the click.
    pub fn range_ready(self, snapshot: SnapshotView<'_>, range: i32) -> bool {
        Self::here(snapshot).is_some_and(|here| {
            !self.overlaps(here)
                && self.distance(here).is_some_and(|d| d <= range)
                && self.sight(snapshot, here).unwrap_or(true)
        })
    }

    /// The reachable tile the player can be served from: inside `range` of the
    /// target with line of sight, at the fewest steps from the live flood. The
    /// player's own tile qualifies at zero steps. An NPC's own tiles never
    /// qualify. `None` without a live flood or a qualifying tile.
    pub fn range_stand(self, snapshot: SnapshotView<'_>, range: i32) -> Option<WorldTile> {
        let view = Self::flood(snapshot)?;
        let Footprint {
            tile: origin,
            width,
            length,
        } = self.fp;
        let mut best: Option<(u16, WorldTile)> = None;
        for x in origin.x - range..origin.x + width + range {
            for z in origin.z - range..origin.z + length + range {
                let tile = WorldTile {
                    x,
                    z,
                    level: origin.level,
                };
                let Some(rank) = flood::exact_rank_at(view, tile) else {
                    continue;
                };
                if best.is_some_and(|(best_rank, _)| rank >= best_rank)
                    || self.overlaps(tile)
                    || self.distance(tile).is_none_or(|d| d > range)
                    || !self.sight(snapshot, tile).unwrap_or(true)
                {
                    continue;
                }
                best = Some((rank, tile));
            }
        }
        best.map(|(_, tile)| tile)
    }

    /// The walk that brings the player into the approach range with sight, or
    /// `None` when the click can go out now. Outside the range or without sight,
    /// the walk goes to the exact [`Self::range_stand`]. With no stand known it
    /// goes to any standable tile within `range` of the target's tile (the
    /// planner's area arrival) when the player is outside the range, and the click
    /// goes out when the player is already inside it, so a blocked sight line
    /// never loops the walk. It never asks for a stand beside the target, so a
    /// target across water, blocked ground or a railing still has an arrival.
    pub fn range_walk(
        self,
        snapshot: SnapshotView<'_>,
        range: i32,
        required_after: EvidenceStamp,
    ) -> Option<WalkRequest> {
        if self.range_ready(snapshot, range) {
            return None;
        }
        if let Some(stand) = self.range_stand(snapshot, range) {
            return Some(walk_request(stand, 0, None, required_after));
        }
        if self.in_range(snapshot, range) {
            return None;
        }
        let mut request = walk_request(self.fp.tile, range as u16, None, required_after);
        request.arrival = nav_planner::contract::ArrivalKind::Area;
        Some(request)
    }

    /// Whether the click can go out now under `serve`.
    pub fn ready(self, snapshot: SnapshotView<'_>, serve: Serve) -> bool {
        match serve {
            Serve::Range(range) => self.range_ready(snapshot, range),
            Serve::Stand { reachable } => match self.kind {
                Kind::Loc(_) => self.operable(snapshot),
                Kind::Npc => reachable && self.operable(snapshot),
                Kind::Ground => reachable,
            },
        }
    }

    /// The walk the click needs first, or `None` when it can go out now.
    ///
    /// Under [`Serve::Range`] it is [`Self::range_walk`]. Under [`Serve::Stand`] a
    /// loc waits for its stand rule, then walks to its footprint stand, or to the
    /// facing tile of a straight wall ([`loc_walk_request`]); an NPC is walked to
    /// a stand beside it ([`Self::npc_stand_walk`]) until it is operable
    /// ([`Self::operable`]); an unreachable ground item is approached to radius
    /// one, and a reachable one is clicked where the player stands.
    pub fn walk(
        self,
        snapshot: SnapshotView<'_>,
        serve: Serve,
        required_after: EvidenceStamp,
    ) -> Option<Approach> {
        if self.ready(snapshot, serve) {
            return None;
        }
        match serve {
            Serve::Range(range) => {
                self.range_walk(snapshot, range, required_after)
                    .map(|request| Approach {
                        request,
                        wall_fallback: None,
                        steps: None,
                    })
            }
            Serve::Stand { reachable } => Some(match self.kind {
                Kind::Loc(loc) => {
                    let request = loc_walk_request(loc, Self::here(snapshot), required_after);
                    Approach {
                        wall_fallback: loc_wall_fallback_tile(loc, &request),
                        request,
                        steps: None,
                    }
                }
                Kind::Npc => self.npc_stand_walk(snapshot, reachable, required_after),
                Kind::Ground => Approach {
                    request: walk_request(self.fp.tile, 1, None, required_after),
                    wall_fallback: None,
                    steps: None,
                },
            }),
        }
    }

    /// The walk that ends where an NPC is operable ([`Self::operable`]): to the
    /// nearest legal stand beside it in the live flood ([`flood::stand_beside`])
    /// at radius 0, with its walking depth. The engine operates an NPC only from
    /// beside its rectangle (`reachedEntity`), so the NPC's tile at radius one is
    /// no stand: a player under the NPC or on its diagonal has already arrived
    /// there. With no live flood, or no legal stand in it, the walk goes to the
    /// NPC's tile for the router to plan, with the depth of the flood's best
    /// stand when known, and the flood posted on arrival names the stand: at
    /// radius one while the NPC counts as `reachable`, at radius 0 when the
    /// caller found it unreachable, so the route reaches the NPC's side of a
    /// barrier rather than ending on a tile within one of it across the
    /// barrier.
    fn npc_stand_walk(
        self,
        snapshot: SnapshotView<'_>,
        reachable: bool,
        required_after: EvidenceStamp,
    ) -> Approach {
        if let Some(view) = Self::flood(snapshot) {
            if let Some(stand) = flood::stand_beside(view, self.fp, |_| false) {
                return Approach {
                    request: walk_request(stand, 0, None, required_after),
                    wall_fallback: None,
                    steps: flood::nearest_depth(view, &[stand]),
                };
            }
        }
        Approach {
            request: walk_request(self.fp.tile, u16::from(reachable), None, required_after),
            wall_fallback: None,
            steps: self.steps(snapshot),
        }
    }
}

/// The loc id a footprint-model loc's walk carries, so its arrival is the
/// footprint stand rule; `None` for a loc the shared approach model does not
/// recognise (doors and other non-footprint shapes keep tile arrival).
pub fn loc_walk_id(loc: &LocView) -> Option<i32> {
    loc_approach::distance_from(loc, loc.tile).map(|_| loc.id)
}

/// Whether a player on `here` has arrived at `tile` for a walk of `radius`, the
/// stand predicate every native walk settles with: a request that names a loc
/// settles under the footprint stand rule ([`Target::operable`]'s rule, with
/// force-approach sides and live wall flags), any other under the plain anchor
/// arrival. A server-coordinate fact, never a rendered pose.
pub fn arrived(
    snapshot: SnapshotView<'_>,
    here: WorldTile,
    tile: WorldTile,
    radius: i32,
    loc_id: Option<i32>,
) -> bool {
    match loc_id {
        Some(id) => snapshot.walk_loc_arrived(here, tile, radius, id),
        None => snapshot.walk_arrived(here, tile, radius),
    }
}

/// Whether the engine's wall rule models this wall: a straight wall
/// (`WALL_STRAIGHT`) at a known angle. The step masks hold no model for another
/// shape, so [`wall_operable`] says nothing about one; its verdict is final only
/// for a wall this answers `true` for.
pub fn straight_wall_known(shape: i32, angle: i32) -> bool {
    let (Ok(shape), Ok(angle)) = (u8::try_from(shape), u8::try_from(angle)) else {
        return false;
    };
    let origin = WorldTile {
        x: 0,
        z: 0,
        level: 0,
    };
    api::query::straight_wall_facing(origin, shape, angle).is_some()
}

/// Whether `here` operates the straight wall (door or gate) of `shape` and
/// `angle` on `tile`: from its facing side across the wall, or along it through
/// an open step (engine `ReachStrategy.reachWall1`). `view` is the posted flood
/// whose step masks hold the walls for the along-wall sides; the facing side and
/// the wall's own tile need none.
pub fn wall_operable(
    view: Option<&ReachQueryView>,
    here: WorldTile,
    tile: WorldTile,
    shape: i32,
    angle: i32,
) -> bool {
    let (Ok(shape), Ok(angle)) = (u8::try_from(shape), u8::try_from(angle)) else {
        return false;
    };
    api::query::straight_wall_reachable(here, tile, shape, angle, |from, to| {
        view.is_some_and(|view| view.can_step(from, to))
    })
}

/// Whether a door or gate on `tile` has a legal operating tile in the flood: its
/// own tile or a neighbour, exactly reachable from the player's tile. A straight
/// wall ([`wall_operable`]) is operated only from the sides the engine accepts
/// (`ReachStrategy.reachWall1`); the step masks hold no model for another shape,
/// whose five tiles all count. A door nobody can stand beside is not worth
/// walking to.
pub fn wall_stand_reachable(
    view: &ReachQueryView,
    tile: WorldTile,
    shape: i32,
    angle: i32,
) -> bool {
    const SIDES: [(i32, i32); 5] = [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1)];
    const WALL_STRAIGHT: i32 = 0;
    SIDES.into_iter().any(|(dx, dz)| {
        let from = WorldTile {
            x: tile.x + dx,
            z: tile.z + dz,
            level: tile.level,
        };
        flood::exact_rank_at(view, from).is_some()
            && (shape != WALL_STRAIGHT || wall_operable(Some(view), from, tile, shape, angle))
    })
}

/// The approach walk for a chosen loc under the operate trigger. A footprint
/// loc keeps its own arrival rule. From the facing side of a straight wall (a
/// door or gate), the walk goes to the facing tile at radius 0: the loc's own
/// tile is across the wall, and nav's tile arrival drops the doorstep the wall
/// separates from it. From any other side of a straight wall the engine
/// operates only a player standing on the wall's own tile
/// (`ReachStrategy.reachWall`: the source tile is the destination), so the walk
/// goes there at radius 0; a wall tile one step away is not an operating tile
/// ([`wall_operable`]). A loc of another shape takes its tile at radius 1. An
/// unobserved player takes the facing tile.
pub fn loc_walk_request(
    loc: &LocView,
    here: Option<WorldTile>,
    required_after: EvidenceStamp,
) -> WalkRequest {
    if let Some(id) = loc_walk_id(loc) {
        return walk_request(loc.tile, 1, Some(id), required_after);
    }
    let wall = (loc.layer == LocLayer::Wall)
        .then(|| straight_wall_stand(loc.tile, loc.shape, loc.angle, here))
        .flatten();
    match wall {
        Some(stand) => walk_request(stand, 0, None, required_after),
        None => walk_request(loc.tile, 1, None, required_after),
    }
}

/// The exact operating tile [`loc_walk_request`] walks to for a straight wall
/// the engine models: the facing tile from the facing side (or for an
/// unobserved player), the wall's own tile from any other side. `None` for
/// another shape.
fn straight_wall_stand(
    tile: WorldTile,
    shape: i32,
    angle: i32,
    here: Option<WorldTile>,
) -> Option<WorldTile> {
    let facing = api::query::straight_wall_facing(
        tile,
        u8::try_from(shape).ok()?,
        u8::try_from(angle).ok()?,
    )?;
    let on_facing_side = here.is_none_or(|here| {
        let normal = (facing.x - tile.x, facing.z - tile.z);
        here.level != tile.level || (here.x - tile.x) * normal.0 + (here.z - tile.z) * normal.1 > 0
    });
    Some(if on_facing_side { facing } else { tile })
}

/// The door rule for a caller that holds a door's tile, shape and angle and the
/// posted flood but no loc row (the rs2b0t compat door crossing): `None` when
/// `here` operates it now, else the tile and radius to walk to first. A
/// straight wall the engine models takes [`wall_operable`] and the exact
/// operating tile of [`loc_walk_request`] at radius 0; another shape takes the
/// plain tile arrival at radius one, as [`Target::operable`] does for a loc
/// without a model (through the flood when one is posted, else the straight
/// line), and its own tile at radius one.
pub fn door_walk(
    view: Option<&ReachQueryView>,
    here: WorldTile,
    tile: WorldTile,
    shape: i32,
    angle: i32,
) -> Option<(WorldTile, u16)> {
    if straight_wall_known(shape, angle) {
        return (!wall_operable(view, here, tile, shape, angle))
            .then(|| straight_wall_stand(tile, shape, angle, Some(here)).map(|stand| (stand, 0)))
            .flatten();
    }
    let near = match view.filter(|view| view.available) {
        Some(view) => api::query::is_arrived(here, tile, 1, || view),
        None => {
            here.level == tile.level && (here.x - tile.x).abs().max((here.z - tile.z).abs()) <= 1
        }
    };
    (!near).then_some((tile, 1))
}

/// A straight-wall approach that targets its facing tile may retry from the
/// wall tile ([`loc_wall_fallback_request`]), once, when routing reports no path or
/// an incomplete search.
pub fn loc_wall_fallback_request(tile: WorldTile, required_after: EvidenceStamp) -> WalkRequest {
    walk_request(tile, 0, None, required_after)
}

/// The wall tile a failed facing-tile approach retries from, if it may.
pub fn loc_wall_fallback_tile(loc: &LocView, initial: &WalkRequest) -> Option<WorldTile> {
    (loc.layer == LocLayer::Wall
        && loc_walk_id(loc).is_none()
        && initial.radius == 0
        && initial.loc_id.is_none()
        && initial.target != loc.tile)
        .then_some(loc.tile)
}

/// Whether a wall approach's walk ended for want of a route, which entitles it
/// to its [`loc_wall_fallback_tile`] retry.
pub fn loc_wall_route_failed(receipt: &WalkReceipt) -> bool {
    receipt.end == WalkEnd::NoPath
        || (receipt.end == WalkEnd::Refused
            && matches!(receipt.refusal, Some(WalkRefusal::SearchIncomplete { .. })))
}

#[cfg(test)]
mod tests;
