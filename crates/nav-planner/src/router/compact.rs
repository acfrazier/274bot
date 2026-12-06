//! Split from the monolithic router; see [`super`] for the module docs.
use super::outcome::SearchCursorError;
use super::reservations::route_result_bytes;
use super::sync::work_unit;
use super::*;

/// One leg of a route: a walk run or one transport crossing. Consecutive
/// walk tiles collapse into a single `Walk` leg; each transport edge is
/// its own `Transport` leg.
/// Transport payloads are boxed only when reconstructing a route, keeping
/// ordinary walk legs small as transport facts grow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Leg {
    Walk { tiles: Vec<WorldTile> },
    Transport { edge: Box<TransportEdge> },
    Operate { action: Box<OperateAction> },
}

/// A route from the `find` origin to `dest`. `ticks` is the total tick
/// cost of the whole route: walk steps at the search's run rate (0.5 per
/// tile, exact in f64) plus every transport edge's `ticks`. Half-ticks are
/// never truncated.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub legs: Vec<Leg>,
    pub dest: WorldTile,
    pub ticks: f64,
}
/// Route custody stored without a per-hop `TransportEdge` clone. Walk runs
/// borrow slices from `walk_tiles`; transport legs name one immutable graph
/// edge and resolve their actual landing from the preceding route tile.
pub struct CompactRoute {
    origin: WorldTile,
    dest: WorldTile,
    ticks: f64,
    walk_tiles: Box<[WorldTile]>,
    /// Two-bit transition tags: walk, transport, teleport, essence return.
    pub(crate) tags: Box<[u8]>,
    pub(crate) transition_count: u32,
    /// Legacy leg count (walk gaps and transports alternate).
    leg_count: u32,
    pub(crate) edge_ids: Box<[u32]>,
    essence: Option<EssenceSession>,
    checkpoints: Box<[CompactCheckpoint]>,
    pub(crate) lease: Option<crate::contract::NavLease>,
}

/// The private [`CompactRoute`] fields set by the route producers and by
/// paint tests outside this module.
pub(crate) struct CompactRouteParts {
    pub(crate) origin: WorldTile,
    pub(crate) dest: WorldTile,
    pub(crate) ticks: f64,
    pub(crate) walk_tiles: Box<[WorldTile]>,
    pub(crate) tags: Box<[u8]>,
    pub(crate) transition_count: u32,
    pub(crate) leg_count: u32,
    pub(crate) edge_ids: Box<[u32]>,
    pub(crate) essence: Option<EssenceSession>,
    pub(crate) checkpoints: Box<[CompactCheckpoint]>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct CompactCheckpoint {
    pub(crate) transition: u32,
    pub(crate) walk_tile: u32,
    pub(crate) edge: u32,
    pub(crate) tile: WorldTile,
}

/// One borrowed leg of a compact route.
#[derive(Clone, Copy, Debug)]
pub enum CompactRouteLeg<'a> {
    /// Consecutive walk tiles, including the run's starting tile.
    Walk(&'a [WorldTile]),
    /// A transport edge or session-only essence return.
    Transport(CompactTransportStep<'a>),
    /// A loc interaction that ends on its stand, without movement.
    Operate(CompactOperateStep<'a>),
}

/// The operate transition borrows its action from the route's graph lease.
#[derive(Clone, Copy, Debug)]
pub struct CompactOperateStep<'a> {
    row: u32,
    action: &'a OperateAction,
    at: WorldTile,
}

impl<'a> CompactOperateStep<'a> {
    pub const fn row(self) -> u32 {
        self.row
    }

    pub const fn action(self) -> &'a OperateAction {
        self.action
    }

    pub const fn at(self) -> WorldTile {
        self.at
    }
}

/// Borrowed transport facts plus the exact route-relative landing.
#[derive(Clone, Copy, Debug)]
pub struct CompactTransportStep<'a> {
    edge_index: Option<u32>,
    portal_index: Option<u8>,
    edge: Option<EdgeRef<'a>>,
    kind: crate::transport::TransportKind,
    loc_id: i32,
    anchor: WorldTile,
    from: WorldTile,
    to: WorldTile,
    option: i32,
    ticks: i32,
}

impl<'a> CompactTransportStep<'a> {
    /// Packed edge index; `None` only for the session-synthesized essence return.
    pub const fn edge_index(self) -> Option<u32> {
        self.edge_index
    }

    /// Borrowed packed edge, or `None` for the synthetic essence return.
    pub const fn source(self) -> Option<EdgeRef<'a>> {
        self.edge
    }

    /// Transport kind.
    pub const fn kind(self) -> crate::transport::TransportKind {
        self.kind
    }

    /// Interacted loc/NPC/object id.
    pub const fn loc_id(self) -> i32 {
        self.loc_id
    }

    /// Packed interaction anchor; for a teleport this is the packed value.
    pub const fn anchor(self) -> WorldTile {
        self.anchor
    }

    /// Actual tile the search departed from.
    pub const fn actual_from(self) -> WorldTile {
        self.from
    }

    /// Actual landing, including player-relative displacement.
    pub const fn actual_to(self) -> WorldTile {
        self.to
    }

    /// Interaction option.
    pub const fn option(self) -> i32 {
        self.option
    }

    /// Exact transport tick cost.
    pub const fn ticks(self) -> i32 {
        self.ticks
    }
}

impl CompactRoute {
    pub(crate) fn retain_lease(&mut self, lease: crate::contract::NavLease) {
        self.lease = Some(lease);
    }

    pub(crate) fn pack(&self) -> Option<PackId> {
        self.lease.as_ref().map(|lease| lease.identity().pack())
    }

    pub(crate) fn graph(&self) -> Option<&TransportGraph> {
        self.lease.as_ref().map(crate::contract::NavLease::graph)
    }
}

impl std::fmt::Debug for CompactRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Some(graph) = self.graph() else {
            return f
                .debug_struct("CompactRoute")
                .field("dest", &self.dest)
                .field("ticks", &self.ticks)
                .field("leg_count", &self.leg_count)
                .finish_non_exhaustive();
        };
        std::fmt::Debug::fmt(&CompactRouteDebug { route: self, graph }, f)
    }
}

pub(crate) struct CompactRouteDebug<'a> {
    route: &'a CompactRoute,
    graph: &'a TransportGraph,
}

impl std::fmt::Debug for CompactRouteDebug<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Route")
            .field(
                "legs",
                &CompactDebugLegs {
                    route: self.route,
                    graph: self.graph,
                },
            )
            .field("dest", &self.route.dest)
            .field("ticks", &self.route.ticks)
            .finish()
    }
}

pub(crate) struct CompactDebugLegs<'a> {
    route: &'a CompactRoute,
    graph: &'a TransportGraph,
}

impl std::fmt::Debug for CompactDebugLegs<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(CompactDebugIter {
                cursor: self.route.cursor(self.graph),
            })
            .finish()
    }
}

pub(crate) struct CompactDebugIter<'a> {
    cursor: CompactRouteCursor<'a>,
}

impl<'a> std::iter::Iterator for CompactDebugIter<'a> {
    type Item = CompactDebugLeg<'a>;
    fn next(&mut self) -> Option<Self::Item> {
        self.cursor.next_leg().map(|leg| match leg {
            CompactRouteLeg::Walk(tiles) => CompactDebugLeg::Walk(tiles),
            CompactRouteLeg::Transport(step) => CompactDebugLeg::Transport(step),
            CompactRouteLeg::Operate(step) => CompactDebugLeg::Operate(step),
        })
    }
}

pub(crate) enum CompactDebugLeg<'a> {
    Walk(&'a [WorldTile]),
    Transport(CompactTransportStep<'a>),
    Operate(CompactOperateStep<'a>),
}

impl std::fmt::Debug for CompactDebugLeg<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Walk(tiles) => f.debug_struct("Walk").field("tiles", tiles).finish(),
            Self::Transport(step) => f
                .debug_struct("Transport")
                .field("edge", &CompactEdgeDebug(*step))
                .finish(),
            Self::Operate(step) => f
                .debug_struct("Operate")
                .field("action", &step.action())
                .finish(),
        }
    }
}

pub(crate) struct CompactEdgeDebug<'a>(CompactTransportStep<'a>);

impl std::fmt::Debug for CompactEdgeDebug<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let step = self.0;
        if let Some(edge) = step.source() {
            let to = if edge.player_delta().is_some() {
                step.actual_to()
            } else {
                edge.to()
            };
            return crate::transport::fmt_edge(f, edge, to, edge.extra_debug());
        }
        let empty_pairs: &[(i32, i32)] = &[];
        let empty_quests: &[String] = &[];
        let empty_ids: &[i32] = &[];
        f.debug_struct("TransportEdge")
            .field("kind", &crate::transport::TransportKind::EssenceExit)
            .field("at", &step.anchor())
            .field("to", &step.actual_to())
            .field("takeoff", &Option::<WorldTile>::None)
            .field("player_delta", &Option::<WorldTile>::None)
            .field("loc_id", &crate::essence::ESSENCE_MINE_PORTAL_LOC_ID)
            .field("option", &1)
            .field("ticks", &ESSENCE_MINE_EXIT_TICKS)
            .field("dir", &Option::<crate::transport::DoorDir>::None)
            .field("open_loc_id", &Option::<i32>::None)
            .field("skill_req", &empty_pairs)
            .field("item_req", &empty_pairs)
            .field("consumed_req", &empty_pairs)
            .field("item_returns", &empty_pairs)
            .field("quest_req", &empty_quests)
            .field("varp_req", &empty_pairs)
            .field("worn_req", &empty_ids)
            .field("worn_all_req", &empty_ids)
            .field("forbidden_held", &empty_ids)
            .field("forbidden_worn", &empty_ids)
            .field("members_req", &false)
            .field("wildy_cap", &Option::<i32>::None)
            .field(
                "quest_gates",
                &Option::<crate::quest_gates::QuestGates>::None,
            )
            .finish()
    }
}

impl CompactRoute {
    /// Exact destination.
    pub const fn destination(&self) -> WorldTile {
        self.dest
    }

    /// Exact legacy route tick sum.
    pub const fn ticks(&self) -> f64 {
        self.ticks
    }

    /// Number of compact route legs.
    pub const fn leg_count(&self) -> usize {
        self.leg_count as usize
    }

    /// Total units an installed route consumes, replaying carried-count costs
    /// against its own packed transports. Returns `None` when transport
    /// facts cannot be read because the route has no lease.
    pub fn item_consumed(&self, item: i32, mut carried: i32) -> Option<i32> {
        if self.leg_count() <= 1 {
            return Some(0);
        }
        let mut spent = 0i32;
        for leg in self.cursor(self.graph()?) {
            let CompactRouteLeg::Transport(step) = leg else {
                continue;
            };
            let Some(edge) = step.source() else {
                continue;
            };
            for &(id, count) in edge.consumed_req() {
                if id == item {
                    let used = edge.consumption_count(id, count, carried);
                    carried = carried.saturating_sub(used);
                    spent = spent.saturating_add(used);
                }
            }
            for &(id, count) in edge.item_returns() {
                if id == item {
                    carried = carried.saturating_add(count);
                }
            }
        }
        Some(spent)
    }

    /// Checked retained bytes for the owned route buffers.
    pub fn try_retained_bytes(&self) -> Option<usize> {
        self.walk_tiles
            .len()
            .checked_mul(std::mem::size_of::<WorldTile>())?
            .checked_add(self.tags.len())?
            .checked_add(
                self.edge_ids
                    .len()
                    .checked_mul(std::mem::size_of::<u32>())?,
            )?
            .checked_add(
                self.checkpoints
                    .len()
                    .checked_mul(std::mem::size_of::<CompactCheckpoint>())?,
            )
    }
    /// Checked maximum retained bytes for an owned compact route built from
    /// at most `max_settles` predecessor transitions. Includes the inline
    /// route header and all backing buffers. Cursor reservations account
    /// separately for temporary materialization and conversion overlap.
    pub fn storage_upper_bound(max_settles: usize) -> Option<usize> {
        route_result_bytes(max_settles)
    }

    /// Bytes retained by this compact plan's owned buffers.
    ///
    /// Use [`Self::try_retained_bytes`] for admission and accounting.
    pub fn retained_bytes(&self) -> usize {
        self.try_retained_bytes().unwrap_or(usize::MAX)
    }

    /// Borrow the legs while resolving only the graph references they name.
    pub fn cursor<'a>(&'a self, graph: &'a TransportGraph) -> CompactRouteCursor<'a> {
        CompactRouteCursor {
            route: self,
            graph,
            leg: 0,
            transition: 0,
            walk_tile: 0,
            edge: 0,
            tile: self.origin,
        }
    }

    /// Bounded random-access view. The nearest checkpoint is at most 63 legs
    /// away; no route-wide or graph-wide scan is performed.
    pub fn leg_at<'a>(
        &'a self,
        graph: &'a TransportGraph,
        index: usize,
    ) -> Option<CompactRouteLeg<'a>> {
        if index >= self.leg_count as usize {
            return None;
        }
        let checkpoint_index = index / 64;
        let checkpoint = self.checkpoints.get(checkpoint_index)?;
        let checkpoint_leg = checkpoint_index * 64;
        let mut cursor = CompactRouteCursor {
            route: self,
            graph,
            leg: checkpoint_leg,
            transition: checkpoint.transition as usize,
            walk_tile: checkpoint.walk_tile as usize,
            edge: checkpoint.edge as usize,
            tile: checkpoint.tile,
        };
        while cursor.leg < index {
            cursor.next_leg()?;
        }
        cursor.next_leg()
    }

    /// Materialize one leg for the existing Traveller state machine or its
    /// legacy callback. Compact walk legs are otherwise borrowed directly.
    pub(crate) fn owned_leg(&self, graph: &TransportGraph, index: usize) -> Option<Leg> {
        self.materialize_leg(self.leg_at(graph, index)?)
    }

    pub(crate) fn materialize_leg(&self, leg: CompactRouteLeg<'_>) -> Option<Leg> {
        Some(match leg {
            CompactRouteLeg::Walk(tiles) => Leg::Walk {
                tiles: tiles.to_vec(),
            },
            CompactRouteLeg::Operate(step) => Leg::Operate {
                action: Box::new(step.action().clone()),
            },
            CompactRouteLeg::Transport(step) => {
                let edge = if let Some(edge) = step.source() {
                    let mut edge = edge.to_owned();
                    if edge.player_delta.is_some() {
                        edge.to = step.actual_to();
                    }
                    edge
                } else {
                    crate::essence::essence_return_edge(
                        *ESSENCE_MINE_PORTALS.get(usize::from(step.portal_index?))?,
                        self.essence.as_ref()?,
                    )
                };
                Leg::Transport {
                    edge: Box::new(edge),
                }
            }
        })
    }

    /// Materialize the legacy public Vec/Box route for synchronous callers.
    /// Native cooperative jobs must retain this compact representation.
    pub fn to_route(&self, graph: &TransportGraph) -> Route {
        let mut legs = Vec::with_capacity(self.leg_count as usize);
        for leg in self.cursor(graph) {
            legs.push(
                self.materialize_leg(leg)
                    .expect("compact route has valid leg sources"),
            );
        }
        Route {
            legs,
            dest: self.dest,
            ticks: self.ticks,
        }
    }

    pub(crate) fn tag(&self, index: usize) -> u8 {
        (self.tags[index >> 2] >> ((index & 3) * 2)) & 0b11
    }
}

/// Allocation-free sequential compact route traversal.
pub struct CompactRouteCursor<'a> {
    route: &'a CompactRoute,
    graph: &'a TransportGraph,
    leg: usize,
    transition: usize,
    walk_tile: usize,
    edge: usize,
    tile: WorldTile,
}

impl<'a> CompactRouteCursor<'a> {
    /// Advance exactly one compact leg without allocating.
    pub fn next_leg(&mut self) -> Option<CompactRouteLeg<'a>> {
        if self.leg >= self.route.leg_count as usize {
            return None;
        }
        if self.leg & 1 == 0 {
            let start = self.walk_tile;
            self.walk_tile += 1;
            while self.transition < self.route.transition_count as usize
                && self.route.tag(self.transition) == 0
            {
                self.transition += 1;
                self.walk_tile += 1;
            }
            let tiles = self.route.walk_tiles.get(start..self.walk_tile)?;
            self.tile = *tiles.last()?;
            self.leg += 1;
            return Some(CompactRouteLeg::Walk(tiles));
        }

        let tag = self.route.tag(self.transition);
        self.transition += 1;
        self.leg += 1;
        let index = *self.route.edge_ids.get(self.edge)?;
        self.edge += 1;
        match tag {
            1 | 2 => {
                let (edge_index, edge) = if tag == 1 {
                    let edge = self.graph.edge(index as usize)?;
                    if let Some((action, ..)) = self.graph.sequence_parts(edge) {
                        return Some(CompactRouteLeg::Operate(CompactOperateStep {
                            row: index,
                            action,
                            at: self.tile,
                        }));
                    }
                    (Some(index), edge)
                } else {
                    let edge = self.graph.teleport(index as usize)?;
                    (Some(index), edge)
                };
                let from = self.tile;
                let to = edge
                    .landing_from(from)
                    .expect("compact route records an admissible transport landing");
                self.tile = to;
                Some(CompactRouteLeg::Transport(CompactTransportStep {
                    edge_index,
                    portal_index: None,
                    edge: Some(edge),
                    kind: edge.kind(),
                    loc_id: edge.loc_id(),
                    anchor: edge.at(),
                    from,
                    to,
                    option: edge.option(),
                    ticks: edge.ticks(),
                }))
            }
            _ => {
                let portal = u8::try_from(index).ok()?;
                let at = *ESSENCE_MINE_PORTALS.get(usize::from(portal))?;
                let session = self.route.essence?;
                let from = self.tile;
                let to = session.return_tile;
                self.tile = to;
                Some(CompactRouteLeg::Transport(CompactTransportStep {
                    edge_index: None,
                    portal_index: Some(portal),
                    edge: None,
                    kind: crate::transport::TransportKind::EssenceExit,
                    loc_id: crate::essence::ESSENCE_MINE_PORTAL_LOC_ID,
                    anchor: at,
                    from,
                    to,
                    option: 1,
                    ticks: ESSENCE_MINE_EXIT_TICKS,
                }))
            }
        }
    }
}

impl<'a> Iterator for CompactRouteCursor<'a> {
    type Item = CompactRouteLeg<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        self.next_leg()
    }
}

impl CompactRoute {
    pub(crate) fn from_compact_parts(parts: CompactRouteParts) -> Self {
        let CompactRouteParts {
            origin,
            dest,
            ticks,
            walk_tiles,
            tags,
            transition_count,
            leg_count,
            edge_ids,
            essence,
            checkpoints,
        } = parts;
        Self {
            origin,
            dest,
            ticks,
            walk_tiles,
            tags,
            transition_count,
            leg_count,
            edge_ids,
            essence,
            checkpoints,
            lease: None,
        }
    }

    pub(crate) async fn build_checkpoints(
        &mut self,
        graph: &TransportGraph,
    ) -> Result<(), SearchCursorError> {
        let checkpoint_count = (self.leg_count as usize).div_ceil(64);
        let mut checkpoints = Vec::new();
        checkpoints
            .try_reserve_exact(checkpoint_count)
            .map_err(|_| SearchCursorError::Allocation)?;
        let mut cursor = self.cursor(graph);
        for leg in 0..self.leg_count as usize {
            if leg & 63 == 0 {
                checkpoints.push(CompactCheckpoint {
                    transition: u32::try_from(cursor.transition)
                        .map_err(|_| SearchCursorError::ResultNotRepresentable)?,
                    walk_tile: u32::try_from(cursor.walk_tile)
                        .map_err(|_| SearchCursorError::ResultNotRepresentable)?,
                    edge: u32::try_from(cursor.edge)
                        .map_err(|_| SearchCursorError::ResultNotRepresentable)?,
                    tile: cursor.tile,
                });
            }
            if leg & 1 == 0 {
                cursor.walk_tile = cursor
                    .walk_tile
                    .checked_add(1)
                    .ok_or(SearchCursorError::ResultNotRepresentable)?;
                while cursor.transition < self.transition_count as usize
                    && self.tag(cursor.transition) == 0
                {
                    work_unit().await;
                    cursor.transition += 1;
                    cursor.walk_tile += 1;
                }
                cursor.tile = *self
                    .walk_tiles
                    .get(
                        cursor
                            .walk_tile
                            .checked_sub(1)
                            .ok_or(SearchCursorError::ResultNotRepresentable)?,
                    )
                    .ok_or(SearchCursorError::ResultNotRepresentable)?;
            } else {
                work_unit().await;
                cursor
                    .next_leg()
                    .ok_or(SearchCursorError::ResultNotRepresentable)?;
            }
            if leg & 1 == 0 {
                cursor.leg += 1;
            }
        }
        if cursor.transition != self.transition_count as usize
            || cursor.walk_tile != self.walk_tiles.len()
            || cursor.edge != self.edge_ids.len()
            || checkpoints.len() != checkpoint_count
        {
            return Err(SearchCursorError::ResultNotRepresentable);
        }
        self.checkpoints = checkpoints.into_boxed_slice();
        Ok(())
    }
}
