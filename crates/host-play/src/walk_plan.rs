use std::any::Any;
use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

use api::bank_memory::Origin;
use api::snapshot::WorldTile;
use nav_planner::bank_fetch::{
    fetchable_state, plan_bank_fetch, planning_rows, BankFetch, BankFetchRequest, BankStep,
};
use nav_planner::contract::{LegView, NavLease, RoutePlanLease, RouteView};
use nav_planner::router::{
    find_missing_item_reqs_with_avoid, find_with_avoid, missing_item_reqs, AvoidRect, FindOptions,
    Route, SearchEnv,
};
use nav_planner::world::NavWorld;
use nav_planner::WorldState;

/// One route without expanding compact plans into legacy leg vectors.
#[derive(Clone)]
pub(crate) enum RoutePath {
    Legacy(Arc<Route>),
    Compact {
        plan: RoutePlanLease,
        lease: NavLease,
        _custody: Arc<dyn Any + Send + Sync>,
        prereq_content: Option<Arc<crate::script_runtime::RoutePrereqContent>>,
    },
}

impl RoutePath {
    pub(crate) fn legacy(route: Arc<Route>) -> Self {
        Self::Legacy(route)
    }

    pub(crate) fn compact(
        plan: RoutePlanLease,
        lease: NavLease,
        _custody: Arc<dyn Any + Send + Sync>,
        prereq_content: Option<Arc<crate::script_runtime::RoutePrereqContent>>,
    ) -> Self {
        Self::Compact {
            plan,
            lease,
            _custody,
            prereq_content,
        }
    }

    pub(crate) fn destination(&self) -> WorldTile {
        match self {
            Self::Legacy(route) => route.dest,
            Self::Compact { plan, .. } => plan.destination(),
        }
    }

    pub(crate) fn legacy_route(&self) -> Option<&Arc<Route>> {
        match self {
            Self::Legacy(route) => Some(route),
            Self::Compact { .. } => None,
        }
    }

    pub(crate) fn plan(&self) -> Option<&RoutePlanLease> {
        match self {
            Self::Legacy(_) => None,
            Self::Compact { plan, .. } => Some(plan),
        }
    }

    pub(crate) fn plan_for_follow(&self) -> Option<RoutePlanLease> {
        self.plan().cloned()
    }

    pub(crate) fn prereq_content(&self) -> Option<&Arc<crate::script_runtime::RoutePrereqContent>> {
        match self {
            Self::Legacy(_) => None,
            Self::Compact { prereq_content, .. } => prereq_content.as_ref(),
        }
    }

    pub(crate) fn view(&self) -> Option<RouteView<'_>> {
        match self {
            Self::Legacy(_) => None,
            Self::Compact { plan, lease, .. } => plan.view(lease).ok(),
        }
    }

    /// A route view for either plan shape: a legacy route
    /// borrows its own legs under `world`'s pack identity, and a compact plan
    /// resolves theirs through its lease. The bank final-route step assesses
    /// the route this way (`crate::admission::assess_route_path`).
    pub(crate) fn view_in(&self, world: &NavWorld) -> Option<RouteView<'_>> {
        match self {
            Self::Legacy(route) => nav_planner::producer::route_view(world, route).ok(),
            Self::Compact { .. } => self.view(),
        }
    }

    pub(crate) fn projection(&self) -> crate::walk_map::RouteProjectionPath<'_> {
        match self {
            Self::Legacy(route) => crate::walk_map::RouteProjectionPath::Legacy(route),
            Self::Compact { .. } => crate::walk_map::RouteProjectionPath::Compact(
                self.view().expect("compact route keeps its bound lease"),
            ),
        }
    }

    pub(crate) fn first_tile(&self) -> Option<WorldTile> {
        match self {
            Self::Legacy(route) => match route.legs.first()? {
                nav_planner::router::Leg::Walk { tiles } => tiles.first().copied(),
                nav_planner::router::Leg::Transport { edge } => Some(edge.at),
                nav_planner::router::Leg::Operate { action } => Some(action.stand),
            },
            Self::Compact { plan, lease, .. } => match plan.view(lease).ok()?.leg(0).ok()? {
                LegView::Walk(tiles) => tiles.first().copied(),
                LegView::Transport(edge) => Some(edge.anchor()),
                LegView::Operate(action) => Some(action.stand()),
            },
        }
    }
}

impl fmt::Debug for RoutePath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Legacy(route) => formatter.debug_tuple("Legacy").field(route).finish(),
            Self::Compact { plan, .. } => formatter
                .debug_struct("Compact")
                .field("identity", &plan.identity())
                .field("revision", &plan.revision())
                .field("destination", &plan.destination())
                .finish(),
        }
    }
}

impl PartialEq for RoutePath {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Legacy(left), Self::Legacy(right)) => Arc::ptr_eq(left, right),
            (Self::Compact { plan: left, .. }, Self::Compact { plan: right, .. }) => {
                left.identity() == right.identity()
                    && left.revision() == right.revision()
                    && left.destination() == right.destination()
            }
            _ => false,
        }
    }
}

impl Eq for RoutePath {}
impl From<Arc<Route>> for RoutePath {
    fn from(route: Arc<Route>) -> Self {
        Self::legacy(route)
    }
}

/// A latched BankBudget session: remaining [`BankStep`]s plus the dest
/// the arm re-finds after the session lands. Follow freezes only for
/// Open / Withdraw / Withdraw-X / Wear / Close; [`BankStep::Walk`] follows
/// the access-tile sub-route. Wear-from-inventory and bank-trip withdrawals
/// pump through the same path. `final_route` is the post-session route
/// (status row + follow once steps clear); a Walk-to-access may temporarily
/// replace `WalkArm::route` / `NavBot::route`. The front step's
/// [`StepProgress`] lives here too, so the script pump (`NavBot`) and the
/// panel/TUI pump (`WalkArm`) share one budget and one in-flight latch
/// across pumps.
#[derive(Debug, Clone)]
pub struct PendingBankFetch {
    pub steps: VecDeque<BankStep>,
    pub dest: WorldTile,
    pub opts: FindOptions,
    pub(crate) final_route: RoutePath,
    /// The walk's avoidance rectangles: the access sub-route keeps out of
    /// them as the walk does.
    pub avoid: Vec<AvoidRect>,
    /// The front step's pump budget and in-flight send.
    pub progress: StepProgress,
}

impl PendingBankFetch {
    /// Build a legacy-route fixture without exposing the private route backing.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test_with_route(
        steps: VecDeque<BankStep>,
        dest: WorldTile,
        opts: FindOptions,
        final_route: Arc<Route>,
    ) -> Self {
        Self {
            steps,
            dest,
            opts,
            final_route: RoutePath::legacy(final_route),
            avoid: Vec::new(),
            progress: StepProgress::default(),
        }
    }

    /// Pop the front step: the next one starts with a fresh budget and no
    /// send in flight.
    pub(crate) fn pop_step(&mut self) {
        self.steps.pop_front();
        self.progress = StepProgress::default();
    }
}

/// The front non-Walk step's progress: pumps spent waiting for it to land,
/// and the snapshot facts its last send latched (boxed: most pumps have no
/// send in flight, and every planned session carries it).
#[derive(Debug, Clone, Default)]
pub struct StepProgress {
    pub(crate) attempts: u32,
    pub(crate) flight: Option<Box<BankFetchFlight>>,
}

/// The snapshot facts that a BankBudget send captured. A withdrawal stays
/// in flight for its bank session until the bank debit and pack credit arrive.
/// Wear ignores bank identity because its bank close belongs to the interaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BankFetchFlight {
    pub(crate) bank_gen: u64,
    pub(crate) bank_com: i32,
    pub(crate) target: FlightTarget,
}

/// What a sent step moves, based on the snapshot at send time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FlightTarget {
    /// Open / Close: the bank session alone.
    Bank,
    /// Withdraw / Withdraw-X: source count, bank packet generation and carried total.
    Obj {
        id: i32,
        carried: i32,
        banked: i32,
        bank_packet_generation: Option<u64>,
    },
    /// Wear: the inventory rows targeted by `Interactions::wear` and worn
    /// state, independent of the bank session it closes.
    Wear { id: i32, carried: i32, worn: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RouteSearchResultKind {
    NoPath,
    BudgetExhausted { settled: Option<usize> },
    Refusal,
    Danger,
    Supply,
}

impl std::fmt::Display for RouteSearchResultKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoPath => formatter.write_str("NoPath"),
            Self::BudgetExhausted {
                settled: Some(settled),
            } => {
                write!(
                    formatter,
                    "BudgetExhausted nodes_settled={settled} (incomplete search)"
                )
            }
            Self::BudgetExhausted { settled: None } => {
                formatter.write_str("BudgetExhausted nodes_settled=unavailable (incomplete search)")
            }
            Self::Refusal => formatter.write_str("Refusal"),
            Self::Danger => formatter.write_str("Danger"),
            Self::Supply => formatter.write_str("Supply"),
        }
    }
}

#[expect(
    clippy::large_enum_variant,
    reason = "The route result retains both bank routes inline without an extra result allocation."
)]
/// Outcome of a walk-arm route attempt: a direct route, a BankBudget
/// session plus the post-session route, an incomplete search, or no path.
pub(super) enum RouteOutcome {
    Routed(Route),
    BankSession {
        pending: PendingBankFetch,
        route: Route,
    },
    IncompleteSearch {
        search_result: RouteSearchResultKind,
    },
    NoPath,
}

/// One route leg: its endpoints and the search options it is planned with.
#[derive(Clone, Copy)]
pub(super) struct RouteLeg {
    pub(super) from: WorldTile,
    pub(super) to: WorldTile,
    pub(super) opts: FindOptions,
}

/// Only probe a bank-detour shortcut when the direct walk is at least this long.
const BANK_DETOUR_MIN_DIRECT_TICKS: f64 = 45.0;
/// Fixed tick allowance for opening a bank, withdrawing runes/coins, and closing.
const BANK_DETOUR_OVERHEAD_TICKS: f64 = 12.0;
/// Minimum tick savings required to choose a bank-detour over a direct walk.
const BANK_DETOUR_MIN_SAVINGS_TICKS: f64 = 20.0;

/// Strict `find_with`, then — when `allow_bank_fetch` is on:
/// - on `NoPath` due to missing item/worn reqs, plans a BankBudget session to unblock;
/// - on a long `Ok(route)` with a known bank, checks whether fetching banked teleport
///   runes or transport fares yields a strictly shorter total trip.
///
/// Never inserts a virtual bank edge into Dijkstra. Every search keeps out of `avoid`.
pub(super) fn route_or_bank_fetch(
    world: &NavWorld,
    leg: RouteLeg,
    state: &WorldState,
    bank: &nav_planner::bank_fetch::BankRows,
    avoid: &[AvoidRect],
) -> RouteOutcome {
    match find_with_avoid(
        SearchEnv {
            collision: &world.collision,
            graph: &world.graph,
            state,
            avoid,
        },
        leg.from,
        leg.to,
        leg.opts,
    ) {
        Ok(route) => {
            if leg.opts.allow_bank_fetch {
                if let Some(shorter) =
                    shorter_bank_fetch_route(world, leg, state, bank, avoid, &route)
                {
                    return shorter;
                }
            }
            RouteOutcome::Routed(route)
        }
        Err(error) => {
            let incomplete = error == nav_planner::router::RouteError::BudgetExhausted;
            let fetched = leg
                .opts
                .allow_bank_fetch
                .then(|| bank_fetch_route(world, leg, state, bank, avoid))
                .flatten();
            fetched.unwrap_or_else(|| {
                if incomplete {
                    RouteOutcome::IncompleteSearch {
                        search_result: RouteSearchResultKind::BudgetExhausted { settled: None },
                    }
                } else {
                    RouteOutcome::NoPath
                }
            })
        }
    }
}

/// Checks whether detouring to a known bank for teleport runes / fares beats `direct`.
fn shorter_bank_fetch_route(
    world: &NavWorld,
    leg: RouteLeg,
    state: &WorldState,
    bank: &nav_planner::bank_fetch::BankRows,
    avoid: &[AvoidRect],
    direct: &Route,
) -> Option<RouteOutcome> {
    if bank.origin == Origin::Unknown
        || bank.rows.is_empty()
        || direct.ticks < BANK_DETOUR_MIN_DIRECT_TICKS
    {
        return None;
    }
    let strict_opts = FindOptions {
        allow_bank_fetch: false,
        ..leg.opts
    };
    let fetchable = fetchable_state(state, &bank.rows, world.banks());
    let candidate = find_with_avoid(
        SearchEnv {
            collision: &world.collision,
            graph: &world.graph,
            state: &fetchable,
            avoid,
        },
        leg.from,
        leg.to,
        strict_opts,
    )
    .ok()?;
    if candidate.ticks + BANK_DETOUR_MIN_SAVINGS_TICKS >= direct.ticks {
        return None;
    }
    let missing = missing_item_reqs(&candidate, state);
    if missing.is_empty() {
        return None;
    }
    let fetch = plan_bank_fetch(
        BankFetchRequest {
            missing: &missing,
            bank: &bank.rows,
            stands: world.banks(),
            from: leg.from,
            options: strict_opts,
        },
        SearchEnv {
            collision: &world.collision,
            graph: &world.graph,
            state,
            avoid,
        },
    )
    .ok()?;
    let (bank_tile, bank_ticks) =
        bank_approach_cost(world, leg.from, &fetch, state, strict_opts, avoid)?;
    let post = find_with_avoid(
        SearchEnv {
            collision: &world.collision,
            graph: &world.graph,
            state: &fetch.state,
            avoid,
        },
        bank_tile,
        leg.to,
        strict_opts,
    )
    .ok()?;
    let total_ticks = bank_ticks + BANK_DETOUR_OVERHEAD_TICKS + post.ticks;
    if total_ticks + BANK_DETOUR_MIN_SAVINGS_TICKS >= direct.ticks {
        return None;
    }
    let final_route = RoutePath::legacy(Arc::new(post.clone()));
    Some(RouteOutcome::BankSession {
        pending: PendingBankFetch {
            steps: fetch.steps.into(),
            dest: leg.to,
            opts: strict_opts,
            final_route,
            avoid: avoid.to_vec(),
            progress: StepProgress::default(),
        },
        route: post,
    })
}

fn bank_approach_cost(
    world: &NavWorld,
    from: WorldTile,
    fetch: &BankFetch,
    state: &WorldState,
    opts: FindOptions,
    avoid: &[AvoidRect],
) -> Option<(WorldTile, f64)> {
    let Some(&BankStep::Walk { x, z, level }) = fetch.steps.first() else {
        return Some((from, 0.0));
    };
    let bank_tile = WorldTile { x, z, level };
    let approach = find_with_avoid(
        SearchEnv {
            collision: &world.collision,
            graph: &world.graph,
            state,
            avoid,
        },
        from,
        bank_tile,
        opts,
    )
    .ok()?;
    Some((bank_tile, approach.ticks))
}

/// Plans the bank-fetch session for the missing item and worn reqs, then
/// re-finds the leg against the session's post state.
fn bank_fetch_route(
    world: &NavWorld,
    leg: RouteLeg,
    state: &WorldState,
    bank: &nav_planner::bank_fetch::BankRows,
    avoid: &[AvoidRect],
) -> Option<RouteOutcome> {
    let RouteLeg { from, to, opts } = leg;
    find_missing_item_reqs_with_avoid(
        SearchEnv {
            collision: &world.collision,
            graph: &world.graph,
            state,
            avoid,
        },
        from,
        to,
        opts,
    )
    .and_then(|missing| {
        plan_bank_fetch(
            BankFetchRequest {
                missing: &missing,
                bank: &planning_rows(bank.origin, &bank.rows, &missing),
                stands: world.banks(),
                from,
                options: opts,
            },
            SearchEnv {
                collision: &world.collision,
                graph: &world.graph,
                state,
                avoid,
            },
        )
        .ok()
    })
    .and_then(|fetch| session_route(world, from, to, fetch, opts, avoid))
}
/// Re-find `to` against a planned session's post state (ADR 0005: find
/// itself stays fail-closed; the session is what unblocks).
fn session_route(
    world: &NavWorld,
    from: WorldTile,
    to: WorldTile,
    fetch: BankFetch,
    opts: FindOptions,
    avoid: &[AvoidRect],
) -> Option<RouteOutcome> {
    let opts = FindOptions {
        allow_bank_fetch: false,
        ..opts
    };
    let route = match find_with_avoid(
        SearchEnv {
            collision: &world.collision,
            graph: &world.graph,
            state: &fetch.state,
            avoid,
        },
        from,
        to,
        opts,
    ) {
        Ok(route) => route,
        Err(nav_planner::router::RouteError::BudgetExhausted) => {
            return Some(RouteOutcome::IncompleteSearch {
                search_result: RouteSearchResultKind::BudgetExhausted { settled: None },
            });
        }
        Err(nav_planner::router::RouteError::NoPath) => return None,
    };
    let final_route = RoutePath::legacy(Arc::new(route.clone()));
    Some(RouteOutcome::BankSession {
        pending: PendingBankFetch {
            steps: fetch.steps.into(),
            dest: to,
            opts,
            final_route,
            avoid: avoid.to_vec(),
            progress: StepProgress::default(),
        },
        route,
    })
}
