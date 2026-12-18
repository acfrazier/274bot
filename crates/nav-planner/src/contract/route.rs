//! Immutable identity-bound route plan and borrowed leg views. Does not
//! expose public router `Route`/`Leg` Vec/Box layouts or let script
//! construct/destructure storage.

use std::fmt;
use std::sync::Arc;

use api::identity::WorkIdentity;
use api::snapshot::WorldTile;
use api::work::InputRevision;

use crate::producer::OwnerResultReservation;
use crate::router::{CompactRoute, CompactRouteCursor, CompactRouteLeg, Leg, Route};
use crate::transport::OperateAction;

use super::transport::TransportView;
use super::{ContractError, NavLease, PackId};

/// Storage shared by route handles. It retains its immutable graph lease and
/// owner-result charge; it never clones transport edges.
struct RoutePlanStorage {
    route: CompactRoute,
    _charge: OwnerResultReservation,
}

/// Once-published plan ownership, shared by `Arc`. Identity-bound to the
/// originating pack and work request.
///
/// [`Clone`] clones the plan handle, not route storage. That is the
/// consumer justification (T5.1 publishes once; T1/T2 borrow the view).
#[derive(Clone)]
pub struct RoutePlanLease {
    pack: PackId,
    identity: WorkIdentity,
    revision: InputRevision,
    route: Arc<RoutePlanStorage>,
}

impl RoutePlanLease {
    /// Owner-boundary constructor for a compact route result.
    pub(crate) fn from_compact(
        pack: PackId,
        identity: WorkIdentity,
        revision: InputRevision,
        lease: NavLease,
        mut route: CompactRoute,
        charge: OwnerResultReservation,
    ) -> Self {
        route.retain_lease(lease);
        Self {
            pack,
            identity,
            revision,
            route: Arc::new(RoutePlanStorage {
                route,
                _charge: charge,
            }),
        }
    }
    pub(crate) fn compact_storage_bytes(route: &CompactRoute) -> Option<usize> {
        route
            .try_retained_bytes()?
            .checked_add(std::mem::size_of::<RoutePlanStorage>())?
            .checked_add(2 * std::mem::size_of::<usize>())
    }

    /// Originating pack.
    pub const fn pack(&self) -> PackId {
        self.pack
    }

    /// Work identity this plan answers.
    pub const fn identity(&self) -> WorkIdentity {
        self.identity
    }

    /// Input revision this plan was computed for.
    pub const fn revision(&self) -> InputRevision {
        self.revision
    }

    /// Exact destination tile.
    pub fn destination(&self) -> WorldTile {
        self.route.route.destination()
    }

    pub fn leg_count(&self) -> usize {
        self.route.route.leg_count()
    }

    /// Borrow a leg against the plan's own immutable graph.
    pub fn leg(&self, index: usize) -> Option<LegView<'_>> {
        let route = &self.route.route;
        route.leg_at(route.graph()?, index).map(LegView::compact)
    }

    /// Borrow a view through `lease`. Refused when `lease` is another pack.
    pub fn view<'a>(&'a self, lease: &'a NavLease) -> Result<RouteView<'a>, ContractError> {
        if lease.identity().pack() != self.pack {
            return Err(ContractError::PackMismatch);
        }
        Ok(RouteView {
            pack: self.pack,
            source: RouteSource::Plan(&self.route),
        })
    }

    pub(crate) fn compact_route(&self) -> &CompactRoute {
        &self.route.route
    }
}

impl Leg {
    /// Materialize just the active leg for the legacy phase callback or transport runner.
    pub fn from_plan(plan: &RoutePlanLease, index: usize) -> Option<Self> {
        let route = plan.compact_route();
        route.owned_leg(route.graph()?, index)
    }

    pub fn view(&self) -> LegView<'_> {
        LegView::legacy(self)
    }
}

impl fmt::Debug for RoutePlanLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoutePlanLease")
            .field("pack", &self.pack)
            .field("identity", &self.identity)
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy)]
enum RouteSource<'a> {
    Borrowed(&'a Route),
    Plan(&'a RoutePlanStorage),
    Compact(
        &'a crate::router::CompactRoute,
        &'a crate::transport::TransportGraph,
    ),
}

impl<'a> RouteSource<'a> {
    fn route_facts(&self) -> (WorldTile, f64, usize) {
        match self {
            Self::Borrowed(route) => (route.dest, route.ticks, route.legs.len()),
            Self::Plan(plan) => (
                plan.route.destination(),
                plan.route.ticks(),
                plan.route.leg_count(),
            ),
            Self::Compact(route, _) => (route.destination(), route.ticks(), route.leg_count()),
        }
    }

    fn compact(
        self,
    ) -> Option<(
        &'a crate::router::CompactRoute,
        &'a crate::transport::TransportGraph,
    )> {
        match self {
            Self::Plan(plan) => Some((
                &plan.route,
                plan.route
                    .graph()
                    .expect("published route retains its nav lease"),
            )),
            Self::Compact(route, graph) => Some((route, graph)),
            Self::Borrowed(_) => None,
        }
    }

    fn legacy(self) -> Option<&'a Route> {
        match self {
            Self::Borrowed(route) => Some(route),
            Self::Plan(_) | Self::Compact(_, _) => None,
        }
    }
}

/// Borrowed route: destination, exact f64 tick cost, bounded legs. Served
/// through [`RoutePlanLease::view`], from a live compact search completion
/// (`crate::router::SearchCompletion::route_view`), or from an owner's retained
/// legacy route (`crate::producer::route_view`).
#[derive(Clone, Copy)]
pub struct RouteView<'a> {
    pack: PackId,
    source: RouteSource<'a>,
}

impl<'a> RouteView<'a> {
    /// A view over a route the owner boundary retains for `pack`
    /// (`crate::producer::route_view`); the view cannot outlive it.
    pub(crate) const fn borrowed(pack: PackId, route: &'a Route) -> Self {
        Self {
            pack,
            source: RouteSource::Borrowed(route),
        }
    }

    /// A borrowed view over a compact result kept by the cooperative cursor
    /// owner until assessment and final publication complete.
    pub(crate) const fn borrowed_compact(
        pack: PackId,
        route: &'a crate::router::CompactRoute,
        graph: &'a crate::transport::TransportGraph,
    ) -> Self {
        Self {
            pack,
            source: RouteSource::Compact(route, graph),
        }
    }

    /// Originating pack.
    pub const fn pack(self) -> PackId {
        self.pack
    }

    /// Destination tile.
    pub fn destination(self) -> WorldTile {
        self.source.route_facts().0
    }

    /// Total tick cost, retaining f64 half-ticks. Never truncated.
    pub fn ticks(self) -> f64 {
        self.source.route_facts().1
    }

    /// Number of legs.
    pub fn leg_count(self) -> usize {
        self.source.route_facts().2
    }

    /// Bounded leg access. Out of range is [`ContractError::NoSuchLeg`].
    pub fn leg(self, index: usize) -> Result<LegView<'a>, ContractError> {
        if let Some(route) = self.source.legacy() {
            return route
                .legs
                .get(index)
                .map(LegView::legacy)
                .ok_or(ContractError::NoSuchLeg);
        }
        let (route, graph) = self.source.compact().expect("route source is valid");
        route
            .leg_at(graph, index)
            .map(LegView::compact)
            .ok_or(ContractError::NoSuchLeg)
    }

    /// Borrowed iterator over legs. Allocates/copies nothing.
    pub fn legs(self) -> impl Iterator<Item = LegView<'a>> + 'a {
        if let Some(route) = self.source.legacy() {
            RouteLegIter::Legacy(route.legs.iter())
        } else {
            let (route, graph) = self.source.compact().expect("route source is valid");
            RouteLegIter::Compact(route.cursor(graph))
        }
    }
}

enum RouteLegIter<'a> {
    Legacy(std::slice::Iter<'a, Leg>),
    Compact(CompactRouteCursor<'a>),
}

impl<'a> Iterator for RouteLegIter<'a> {
    type Item = LegView<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Legacy(legs) => legs.next().map(LegView::legacy),
            Self::Compact(legs) => legs.next_leg().map(LegView::compact),
        }
    }
}

impl fmt::Debug for RouteView<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RouteView")
            .field("pack", &self.pack)
            .field("dest", &self.source.route_facts().0)
            .field("ticks", &self.source.route_facts().1)
            .field("leg_count", &self.source.route_facts().2)
            .finish()
    }
}

/// One borrowed leg: walk tiles or transport facts.
#[derive(Clone, Copy, Debug)]
pub enum LegView<'a> {
    /// Consecutive walk tiles, borrowed from the plan.
    Walk(&'a [WorldTile]),
    /// One transport hop.
    Transport(TransportView<'a>),
    /// A loc interaction on a stand.
    Operate(OperateView<'a>),
}

impl<'a> LegView<'a> {
    fn legacy(leg: &'a Leg) -> Self {
        match leg {
            Leg::Walk { tiles } => Self::Walk(tiles),
            Leg::Transport { edge } => Self::Transport(TransportView::from_edge(edge)),
            Leg::Operate { action } => Self::Operate(OperateView(action, action.at)),
        }
    }

    fn compact(leg: CompactRouteLeg<'a>) -> Self {
        match leg {
            CompactRouteLeg::Walk(tiles) => Self::Walk(tiles),
            CompactRouteLeg::Transport(step) => {
                Self::Transport(TransportView::from_compact_step(step))
            }
            CompactRouteLeg::Operate(step) => Self::Operate(OperateView(step.action(), step.at())),
        }
    }

    /// Walk tiles, if this is a walk leg.
    pub const fn walk_tiles(self) -> Option<&'a [WorldTile]> {
        match self {
            Self::Walk(tiles) => Some(tiles),
            Self::Transport(_) | Self::Operate(_) => None,
        }
    }

    /// Transport facts, if this is a transport leg.
    pub const fn transport(self) -> Option<TransportView<'a>> {
        match self {
            Self::Walk(_) | Self::Operate(_) => None,
            Self::Transport(view) => Some(view),
        }
    }
}

/// Borrowed loc operation. The loc and the player's stand may differ.
#[derive(Clone, Copy, Debug)]
pub struct OperateView<'a>(&'a OperateAction, WorldTile);

impl OperateView<'_> {
    /// Route position reported while waiting (legacy routes only record the anchor).
    pub const fn wait_position(self) -> WorldTile {
        self.1
    }

    pub const fn loc_id(self) -> i32 {
        self.0.loc_id
    }

    pub const fn option(self) -> u8 {
        self.0.option
    }

    pub const fn anchor(self) -> WorldTile {
        self.0.at
    }

    pub const fn stand(self) -> WorldTile {
        self.0.stand
    }

    pub const fn ticks(self) -> i32 {
        self.0.ticks
    }
}
