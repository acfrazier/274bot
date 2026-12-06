//! Split from the monolithic router; see [`super`] for the module docs.
use super::compact::CompactRoute;
use super::missing_diag::diagnostic_edge;
use super::reservations::compact_route_backing_bytes;
use super::route_errors::RouteError;
use super::route_errors::TargetError;
use super::target_costs::ReverseProof;
use super::target_costs::SearchCapacities;
use super::target_costs::TargetCost;
use super::*;

/// The zones a blocker diagnosis names, and how far that finding reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZoneCause {
    /// The strict search proved failure (it ended below its cap without a goal)
    /// and a route that lifts these zones reaches a goal. They block the walk.
    Proven(Box<[ZoneKey]>),
    /// A route that lifts these zones reaches a goal, but the strict search
    /// did not finish below its cap. A safe detour may exist, so these zones
    /// are a hint and never a cause.
    Witness(Box<[ZoneKey]>),
}

/// Result of one cooperative search, transferred exactly once at completion.
pub enum SearchOutcome {
    Single {
        route: Result<CompactRoute, RouteError>,
    },
    Many {
        results: Box<[Result<TargetCost, TargetError>]>,
        best: Option<(usize, CompactRoute)>,
    },
    First {
        search: CompactFirstRouteSearch,
    },
    MissingItemReqs(Option<MissingRequirements>),
    /// Return the exact input route with its carry/wear diagnosis.
    MissingItemReqsForRoute {
        route: CompactRoute,
        missing: MissingRequirements,
    },
    BlockingZones(Option<ZoneCause>),
    UnresolvedQuestGates(Option<Box<[QuestGate]>>),
    ActionableQuestGates(Option<Box<[ActionableGate]>>),
    /// First real exclusion on the relaxed route, if the route contains one.
    /// The diagnosis does not return or retain a route.
    EntranceRequirements(Option<crate::world_state::EntranceRequirement>),
}

/// A borrowed view of one missing requirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingReqView<'a> {
    /// The edge needs this carried stack.
    Carry { id: i32, count: i32 },
    /// The edge needs any one of these worn alternatives. A crossing that
    /// content also opens with one of them carried reports through
    /// [`MissingRequirements::carried_also_satisfies`].
    WearAny { ids: &'a [i32] },
}

#[derive(Clone, Copy)]
pub(crate) enum MissingReqEntry {
    Carry {
        id: i32,
        count: i32,
    },
    WearAny {
        packed_edge: u32,
        order: u32,
        carried_too: bool,
    },
}

/// Missing route requirements backed by their immutable source edges.
///
/// Carry rows are copied scalar facts. A worn alternative is resolved from
/// its packed source-edge reference through `lease`; its ID slice is not
/// copied into the result.
pub struct MissingRequirements {
    entries: Vec<MissingReqEntry>,
    lease: NavLease,
}

impl MissingRequirements {
    pub(crate) fn new(entries: Vec<MissingReqEntry>, lease: NavLease) -> Self {
        Self { entries, lease }
    }

    /// Number of requirements, in the legacy stable sort order.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether there are no missing requirements.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Borrow one requirement and, for `WearAny`, its original ordered IDs.
    pub fn requirement_at(&self, index: usize) -> Option<MissingReqView<'_>> {
        match *self.entries.get(index)? {
            MissingReqEntry::Carry { id, count } => Some(MissingReqView::Carry { id, count }),
            MissingReqEntry::WearAny { packed_edge, .. } => {
                let edge = diagnostic_edge(self.lease.graph(), packed_edge)?;
                Some(MissingReqView::WearAny {
                    ids: edge.worn_req(),
                })
            }
        }
    }

    /// Whether the `WearAny` requirement at `index` is also met by carrying
    /// one of its ids: the crossing has a carried form of the same worn
    /// alternatives ([`MissingReq::CarryOrWearAny`]). `false` for a carry
    /// row, an index past the end, and a worn-only requirement.
    pub fn carried_also_satisfies(&self, index: usize) -> bool {
        matches!(
            self.entries.get(index),
            Some(MissingReqEntry::WearAny {
                carried_too: true,
                ..
            })
        )
    }

    /// Checked bytes in the owned requirement-entry allocation.
    ///
    /// The immutable source graph held by the lease is charged separately.
    pub fn try_retained_bytes(&self) -> Option<usize> {
        self.entries
            .capacity()
            .checked_mul(std::mem::size_of::<MissingReqEntry>())
    }
}

impl std::fmt::Debug for MissingRequirements {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut list = f.debug_list();
        for index in 0..self.entries.len() {
            match self.requirement_at(index) {
                Some(requirement) => {
                    list.entry(&requirement);
                }
                None => {
                    list.entry(&"<invalid source edge>");
                }
            }
        }
        list.finish()
    }
}

/// Compact counterpart of [`FallbackRoute`].
#[expect(
    clippy::large_enum_variant,
    reason = "a completed route transfers inline without another result allocation"
)]
#[derive(Debug)]
pub enum CompactFallbackRoute {
    Routed(CompactRoute),
    Failed(RouteError),
    Undecided,
}

/// Compact preferred/fallback answer of a proof-carrying first-goal search.
pub struct CompactFirstRouteSearch {
    pub(crate) preferred: Result<CompactRoute, RouteError>,
    pub(crate) fallback: Option<CompactFallbackRoute>,
    pub(crate) settled: usize,
    pub(crate) capacities: SearchCapacities,
    pub(crate) proof: ReverseProof,
    pub(crate) completion_partitions: usize,
}

impl CompactFirstRouteSearch {
    /// Checked maximum bytes for this route-family result at `max_settles`.
    /// A successful preferred answer suppresses the fallback route, so at
    /// most one compact route backing is retained.
    pub fn storage_upper_bound(max_settles: usize) -> Option<usize> {
        std::mem::size_of::<Self>().checked_add(compact_route_backing_bytes(max_settles)?)
    }

    /// The preferred route or its domain failure.
    pub fn route(&self) -> Result<&CompactRoute, RouteError> {
        self.preferred.as_ref().map_err(|error| *error)
    }

    /// The fallback answer, if the search had a fallback goal set.
    pub fn fallback(&self) -> Option<&CompactFallbackRoute> {
        self.fallback.as_ref()
    }

    /// Transfer both route answers without cloning either compact result.
    pub fn into_routes(
        self,
    ) -> (
        Result<CompactRoute, RouteError>,
        Option<CompactFallbackRoute>,
    ) {
        (self.preferred, self.fallback)
    }

    /// Forward nodes settled; reverse proof nodes are not included.
    pub fn settled(&self) -> usize {
        self.settled
    }

    /// Peak scratch entry capacities at the point the search stopped.
    pub fn scratch_capacities(&self) -> SearchCapacities {
        self.capacities
    }

    /// The preferred goals' backward proof.
    pub fn proof(&self) -> ReverseProof {
        self.proof
    }

    /// Completion searches grouped by the selected endpoint's zone set.
    pub fn completion_partitions(&self) -> usize {
        self.completion_partitions
    }
}

/// Completed request result plus the shared world-state snapshot.
pub struct SearchCompletion {
    pub(crate) outcome: SearchOutcome,
    pub(crate) state: Arc<WorldState>,
    pub(crate) forward_settled: usize,
    pub(crate) pack: PackId,
}

impl SearchCompletion {
    /// Total forward-search labels settled across every request pass.
    pub const fn forward_settled(&self) -> usize {
        self.forward_settled
    }
    /// Borrow a view of a successful route while this completion owns it.
    ///
    /// `lease` must identify the same immutable pack used by the search. The
    /// view borrows compact storage and resolves its edge indexes through that
    /// lease without allocating or publishing a plan.
    pub fn route_view<'a>(
        &'a self,
        lease: &'a NavLease,
    ) -> Result<Option<RouteView<'a>>, ContractError> {
        if self.pack != lease.identity().pack() {
            return Err(ContractError::PackMismatch);
        }
        let route = match &self.outcome {
            SearchOutcome::Single { route: Ok(route) }
            | SearchOutcome::MissingItemReqsForRoute { route, .. } => Some(route),
            SearchOutcome::Many {
                best: Some((_, route)),
                ..
            } => Some(route),
            SearchOutcome::First { search } => {
                search.route().ok().or_else(|| match search.fallback() {
                    Some(CompactFallbackRoute::Routed(route)) => Some(route),
                    _ => None,
                })
            }
            _ => None,
        };
        Ok(route.map(|route| RouteView::borrowed_compact(self.pack, route, lease.graph())))
    }
    /// Transfer the outcome and shared state handle back to the owning job.
    pub fn into_parts(self) -> (SearchOutcome, Arc<WorldState>) {
        (self.outcome, self.state)
    }
}

/// Cooperative cursor step. `Complete` transfers the sole result owner.
#[expect(
    clippy::large_enum_variant,
    reason = "each cursor checkpoint returns inline without a completion allocation"
)]
pub enum CursorStep {
    Complete(SearchCompletion),
    Yielded,
    Cancelled(Cancellation),
    Failed(SearchCursorError),
}

/// Search cursor construction or execution failure.
#[derive(Debug, thiserror::Error)]
pub enum SearchCursorError {
    #[error("search request retained-byte arithmetic overflowed")]
    RetainedBytesOverflow,
    #[error("search request exceeds the compact cursor's representable settle cap")]
    SettleCapTooLarge,
    #[error("search cursor allocation failed")]
    Allocation,
    #[error("search cursor has already completed")]
    AlreadyCompleted,
    #[error("search result exceeds the compact cursor's representable layout")]
    ResultNotRepresentable,
    #[error("search request does not fit the preflighted reservation")]
    PreflightMismatch,
    #[error(transparent)]
    Contract(#[from] ContractError),
}

pub(crate) type SearchFuture =
    Pin<Box<dyn Future<Output = Result<SearchCompletion, SearchCursorError>> + Send + 'static>>;
