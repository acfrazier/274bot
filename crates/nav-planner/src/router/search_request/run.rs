//! Dispatch of one cooperative route request to its cursor search, and the
//! request enum the producers hand to the router.
use super::shape::SearchRequestShape;
use super::shape::SearchReservation;

use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::Arc;

use super::quest_gates::{
    actionable_quest_cursor_search, unresolved_quest_cursor_search, ActionableReservation,
};
use crate::collision::WorldCollision;
use crate::contract::{NavLease, PackId};
use crate::router::blocking::{blocking_cursor_search, BlockingCursorRun};
use crate::router::compact::CompactRoute;
use crate::router::compact_result::transport_row;
use crate::router::edge_relax::Relax;
use crate::router::first_pass::first_cursor_search;
use crate::router::many_cursor::many_cursor_search;
use crate::router::missing_search::{missing_cursor_search, missing_item_reqs_compact_route};
use crate::router::outcome::{
    CompactFallbackRoute, MissingRequirements, SearchCompletion, SearchCursorError, SearchOutcome,
};
use crate::router::route_trace::single_cursor_search;
use crate::router::search_options::{
    AvoidRect, BlockerDiagnosis, CursorLimits, FindOptions, FirstLimits, GateRelaxation,
    MissingCaps, SearchEnv, TargetQuery,
};
use crate::router::sync::work_unit;
use crate::router::target_costs::FIRST_TARGET_BUDGET;
use crate::transport::{EdgeFacts, TransportGraph};
use crate::world_state::{EntranceRequirement, WorldState};
use crate::zones::ZoneFilterOwned;
use api::snapshot::WorldTile;

/// Owned request for one cooperative route search or route diagnosis. Input
/// arrays and compact routes move into the cursor without cloning.
pub enum SearchRequest {
    Single {
        from: WorldTile,
        to: WorldTile,
        options: FindOptions,
        avoid: Box<[AvoidRect]>,
        max_settles: usize,
    },
    Many {
        from: WorldTile,
        targets: Box<[WorldTile]>,
        options: FindOptions,
        avoid: Box<[AvoidRect]>,
        max_settles: usize,
        reconstruct_best: bool,
    },
    First {
        from: WorldTile,
        targets: Box<[WorldTile]>,
        fallback: Box<[WorldTile]>,
        options: FindOptions,
        avoid: Box<[AvoidRect]>,
        max_settles: usize,
    },
    MissingItemReqs {
        from: WorldTile,
        targets: Box<[WorldTile]>,
        fallback: Box<[WorldTile]>,
        options: FindOptions,
        avoid: Box<[AvoidRect]>,
        max_settles: usize,
    },
    /// Diagnose carry/wear requirements on this exact owned route, without
    /// running another route search.
    MissingItemReqsForRoute { route: CompactRoute },
    BlockingZones {
        diagnosis: BlockerDiagnosis,
        from: WorldTile,
        targets: Box<[WorldTile]>,
        options: FindOptions,
        avoid: Box<[AvoidRect]>,
        max_settles: usize,
        zone_filter: ZoneFilterOwned,
    },
    UnresolvedQuestGates {
        from: WorldTile,
        targets: Box<[WorldTile]>,
        options: FindOptions,
        avoid: Box<[AvoidRect]>,
        max_settles: usize,
    },
    ActionableQuestGates {
        from: WorldTile,
        targets: Box<[WorldTile]>,
        options: FindOptions,
        avoid: Box<[AvoidRect]>,
        max_settles: usize,
        relaxation: GateRelaxation,
    },
    EntranceRequirements {
        from: WorldTile,
        targets: Box<[WorldTile]>,
        options: FindOptions,
        avoid: Box<[AvoidRect]>,
        max_settles: usize,
    },
}

impl SearchRequest {
    /// Heap bytes owned by the request, excluding its inline enum storage.
    /// This is checked because admission must fail closed on arithmetic
    /// overflow rather than silently undercharge an input buffer.
    pub fn retained_input_bytes(&self) -> Option<usize> {
        self.preflight_shape()?.retained_input_bytes()
    }

    /// Exact input shape, including the route's owned compact storage.
    pub fn preflight_shape(&self) -> Option<SearchRequestShape> {
        SearchRequestShape::from_request(self)
    }

    pub const fn max_settles(&self) -> usize {
        match self {
            Self::Single { max_settles, .. }
            | Self::Many { max_settles, .. }
            | Self::First { max_settles, .. }
            | Self::MissingItemReqs { max_settles, .. }
            | Self::BlockingZones { max_settles, .. }
            | Self::UnresolvedQuestGates { max_settles, .. }
            | Self::ActionableQuestGates { max_settles, .. }
            | Self::EntranceRequirements { max_settles, .. } => *max_settles,
            Self::MissingItemReqsForRoute { .. } => 0,
        }
    }
}

pub(crate) async fn run_search_request(
    request: SearchRequest,
    lease: NavLease,
    state: Arc<WorldState>,
    reservation: SearchReservation,
    progress_counter: Option<Arc<AtomicUsize>>,
) -> Result<SearchCompletion, SearchCursorError> {
    let pack = lease.identity().pack();
    let ctx = RunContext {
        collision: lease.collision_world(),
        graph: lease.graph(),
        state: &state,
        progress: progress_counter.as_deref(),
        pack,
    };
    let (mut outcome, forward_settled) =
        dispatch_search(request, &ctx, &lease, &reservation).await?;
    retain_outcome_lease(&mut outcome, &lease);
    let forward_settled = progress_counter
        .as_deref()
        .map_or(forward_settled, |progress| {
            progress.load(AtomicOrdering::Relaxed)
        });
    Ok(SearchCompletion {
        outcome,
        state,
        forward_settled,
        pack,
    })
}

/// The world borrow every cursor search reads, plus the progress counter and
/// the lease pack the request must match.
struct RunContext<'a> {
    collision: &'a WorldCollision,
    graph: &'a TransportGraph,
    state: &'a WorldState,
    progress: Option<&'a AtomicUsize>,
    pack: PackId,
}

/// The target-set inputs shared by the multi-target request searches.
struct SearchInputs<'a> {
    from: WorldTile,
    targets: &'a [WorldTile],
    options: FindOptions,
    avoid: &'a [AvoidRect],
    max_settles: usize,
}

/// Run the search the request names and keep the forward pass's settled count.
async fn dispatch_search(
    request: SearchRequest,
    ctx: &RunContext<'_>,
    lease: &NavLease,
    reservation: &SearchReservation,
) -> Result<(SearchOutcome, usize), SearchCursorError> {
    match request {
        SearchRequest::Single {
            from,
            to,
            options,
            avoid,
            max_settles,
        } => run_single(ctx, from, to, options, &avoid, max_settles).await,
        SearchRequest::Many {
            from,
            targets,
            options,
            avoid,
            max_settles,
            reconstruct_best,
        } => {
            run_many(
                ctx,
                SearchInputs {
                    from,
                    targets: &targets,
                    options,
                    avoid: &avoid,
                    max_settles,
                },
                reconstruct_best,
            )
            .await
        }
        SearchRequest::First {
            from,
            targets,
            fallback,
            options,
            avoid,
            max_settles,
        } => {
            run_first(
                ctx,
                SearchInputs {
                    from,
                    targets: &targets,
                    options,
                    avoid: &avoid,
                    max_settles,
                },
                &fallback,
            )
            .await
        }
        SearchRequest::MissingItemReqs {
            from,
            targets,
            fallback,
            options,
            avoid,
            max_settles,
        } => {
            run_missing_item_reqs(
                ctx,
                SearchInputs {
                    from,
                    targets: &targets,
                    options,
                    avoid: &avoid,
                    max_settles,
                },
                &fallback,
                lease,
                reservation,
            )
            .await
        }
        SearchRequest::MissingItemReqsForRoute { route } => {
            run_missing_item_reqs_for_route(ctx, route, lease, reservation).await
        }
        SearchRequest::BlockingZones {
            diagnosis,
            from,
            targets,
            options,
            avoid,
            max_settles,
            zone_filter,
        } => {
            run_blocking_zones(
                ctx,
                SearchInputs {
                    from,
                    targets: &targets,
                    options,
                    avoid: &avoid,
                    max_settles,
                },
                diagnosis,
                zone_filter,
            )
            .await
        }
        SearchRequest::UnresolvedQuestGates {
            from,
            targets,
            options,
            avoid,
            max_settles,
        } => {
            run_unresolved_quest_gates(
                ctx,
                SearchInputs {
                    from,
                    targets: &targets,
                    options,
                    avoid: &avoid,
                    max_settles,
                },
                reservation,
            )
            .await
        }
        SearchRequest::ActionableQuestGates {
            from,
            targets,
            options,
            avoid,
            max_settles,
            relaxation,
        } => {
            run_actionable_quest_gates(
                ctx,
                SearchInputs {
                    from,
                    targets: &targets,
                    options,
                    avoid: &avoid,
                    max_settles,
                },
                reservation,
                relaxation,
            )
            .await
        }
        SearchRequest::EntranceRequirements {
            from,
            targets,
            options,
            avoid,
            max_settles,
        } => {
            run_entrance_requirements(
                ctx,
                SearchInputs {
                    from,
                    targets: &targets,
                    options,
                    avoid: &avoid,
                    max_settles,
                },
            )
            .await
        }
    }
}

/// One origin/destination route search.
async fn run_single(
    ctx: &RunContext<'_>,
    from: WorldTile,
    to: WorldTile,
    options: FindOptions,
    avoid: &[AvoidRect],
    max_settles: usize,
) -> Result<(SearchOutcome, usize), SearchCursorError> {
    let (route, settled) = single_cursor_search(
        SearchEnv {
            collision: ctx.collision,
            graph: ctx.graph,
            state: ctx.state,
            avoid,
        },
        from,
        to,
        options,
        CursorLimits {
            budget: max_settles,
            progress: ctx.progress,
        },
    )
    .await?;
    Ok((SearchOutcome::Single { route }, settled))
}

/// A many-target search, optionally keeping the best route.
async fn run_many(
    ctx: &RunContext<'_>,
    inputs: SearchInputs<'_>,
    reconstruct_best: bool,
) -> Result<(SearchOutcome, usize), SearchCursorError> {
    let (results, best, settled) = many_cursor_search(
        SearchEnv {
            collision: ctx.collision,
            graph: ctx.graph,
            state: ctx.state,
            avoid: inputs.avoid,
        },
        inputs.from,
        inputs.targets,
        inputs.options,
        CursorLimits {
            budget: inputs.max_settles,
            progress: ctx.progress,
        },
        reconstruct_best,
    )
    .await?;
    Ok((
        SearchOutcome::Many {
            results: results.into_boxed_slice(),
            best,
        },
        settled,
    ))
}

/// A first-goal search with a strict relaxation and a fallback target set.
async fn run_first(
    ctx: &RunContext<'_>,
    inputs: SearchInputs<'_>,
    fallback: &[WorldTile],
) -> Result<(SearchOutcome, usize), SearchCursorError> {
    let search = first_cursor_search(
        SearchEnv {
            collision: ctx.collision,
            graph: ctx.graph,
            state: ctx.state,
            avoid: inputs.avoid,
        },
        TargetQuery {
            from: inputs.from,
            targets: inputs.targets,
            fallback,
        },
        inputs.options,
        Relax::Strict,
        FirstLimits {
            budget: FIRST_TARGET_BUDGET.min(inputs.max_settles),
            reachable_budget: inputs.max_settles,
            progress: ctx.progress,
        },
    )
    .await?;
    let settled = search.settled();
    Ok((SearchOutcome::First { search }, settled))
}

/// The carry/wear requirement diagnosis over a searched route.
async fn run_missing_item_reqs(
    ctx: &RunContext<'_>,
    inputs: SearchInputs<'_>,
    fallback: &[WorldTile],
    lease: &NavLease,
    reservation: &SearchReservation,
) -> Result<(SearchOutcome, usize), SearchCursorError> {
    let (missing, settled) = missing_cursor_search(
        SearchEnv {
            collision: ctx.collision,
            graph: ctx.graph,
            state: ctx.state,
            avoid: inputs.avoid,
        },
        TargetQuery {
            from: inputs.from,
            targets: inputs.targets,
            fallback,
        },
        inputs.options,
        CursorLimits {
            budget: inputs.max_settles,
            progress: ctx.progress,
        },
        MissingCaps {
            max_missing_requests: reservation.max_missing_requests,
            max_missing_carry_ids: reservation.max_missing_carry_ids,
            max_missing_worn_ids: reservation.max_missing_worn_ids,
        },
    )
    .await?;
    Ok((
        SearchOutcome::MissingItemReqs(
            missing.map(|entries| MissingRequirements::new(entries, lease.clone())),
        ),
        settled,
    ))
}

/// The carry/wear requirement diagnosis over one exact owned route.
async fn run_missing_item_reqs_for_route(
    ctx: &RunContext<'_>,
    route: CompactRoute,
    lease: &NavLease,
    reservation: &SearchReservation,
) -> Result<(SearchOutcome, usize), SearchCursorError> {
    if route
        .lease
        .as_ref()
        .map(|route_lease| route_lease.identity().pack())
        != Some(ctx.pack)
    {
        return Err(SearchCursorError::PreflightMismatch);
    }
    let missing = missing_item_reqs_compact_route(
        &route,
        ctx.graph,
        ctx.state,
        reservation.max_missing_requests,
        reservation.max_missing_carry_ids,
        reservation.max_missing_worn_ids,
    )
    .await?;
    Ok((
        SearchOutcome::MissingItemReqsForRoute {
            route,
            missing: MissingRequirements::new(missing, lease.clone()),
        },
        0,
    ))
}

/// The blocking-zone diagnosis over a searched target set.
async fn run_blocking_zones(
    ctx: &RunContext<'_>,
    inputs: SearchInputs<'_>,
    diagnosis: BlockerDiagnosis,
    zone_filter: ZoneFilterOwned,
) -> Result<(SearchOutcome, usize), SearchCursorError> {
    let (zones, settled) = blocking_cursor_search(BlockingCursorRun {
        env: SearchEnv {
            collision: ctx.collision,
            graph: ctx.graph,
            state: ctx.state,
            avoid: inputs.avoid,
        },
        from: inputs.from,
        targets: inputs.targets,
        diagnosis,
        options: inputs.options,
        filter: zone_filter,
        limits: CursorLimits {
            budget: inputs.max_settles,
            progress: ctx.progress,
        },
    })
    .await?;
    Ok((SearchOutcome::BlockingZones(zones), settled))
}

/// The unresolved quest-gate diagnosis over a searched route.
async fn run_unresolved_quest_gates(
    ctx: &RunContext<'_>,
    inputs: SearchInputs<'_>,
    reservation: &SearchReservation,
) -> Result<(SearchOutcome, usize), SearchCursorError> {
    let (gates, settled) = unresolved_quest_cursor_search(
        SearchEnv {
            collision: ctx.collision,
            graph: ctx.graph,
            state: ctx.state,
            avoid: inputs.avoid,
        },
        inputs.from,
        inputs.targets,
        inputs.options,
        CursorLimits {
            budget: inputs.max_settles,
            progress: ctx.progress,
        },
        reservation.max_quest_gates,
    )
    .await?;
    Ok((SearchOutcome::UnresolvedQuestGates(gates), settled))
}

/// The actionable quest-gate diagnosis over a searched route.
async fn run_actionable_quest_gates(
    ctx: &RunContext<'_>,
    inputs: SearchInputs<'_>,
    reservation: &SearchReservation,
    relaxation: GateRelaxation,
) -> Result<(SearchOutcome, usize), SearchCursorError> {
    let (gates, settled) = actionable_quest_cursor_search(
        SearchEnv {
            collision: ctx.collision,
            graph: ctx.graph,
            state: ctx.state,
            avoid: inputs.avoid,
        },
        inputs.from,
        inputs.targets,
        inputs.options,
        CursorLimits {
            budget: inputs.max_settles,
            progress: ctx.progress,
        },
        ActionableReservation {
            max_quest_gates: reservation.max_quest_gates,
            relaxation,
        },
    )
    .await?;
    Ok((SearchOutcome::ActionableQuestGates(gates), settled))
}

/// The entrance-exclusion diagnosis: the first real exclusion on the relaxed
/// route, if the route contains one. The diagnosis returns no route.
async fn run_entrance_requirements(
    ctx: &RunContext<'_>,
    inputs: SearchInputs<'_>,
) -> Result<(SearchOutcome, usize), SearchCursorError> {
    let search = first_cursor_search(
        SearchEnv {
            collision: ctx.collision,
            graph: ctx.graph,
            state: ctx.state,
            avoid: inputs.avoid,
        },
        TargetQuery {
            from: inputs.from,
            targets: inputs.targets,
            fallback: &[],
        },
        inputs.options,
        Relax::EntranceExclusions,
        FirstLimits {
            budget: FIRST_TARGET_BUDGET.min(inputs.max_settles),
            reachable_budget: inputs.max_settles,
            progress: ctx.progress,
        },
    )
    .await?;
    let settled = search.settled();
    let requirement = if let Ok(route) = search.route() {
        entrance_requirement(ctx, route).await?
    } else {
        None
    };
    Ok((SearchOutcome::EntranceRequirements(requirement), settled))
}

/// Walk the route's transitions and report the first entrance exclusion the
/// world rejects, if any.
async fn entrance_requirement(
    ctx: &RunContext<'_>,
    route: &CompactRoute,
) -> Result<Option<EntranceRequirement>, SearchCursorError> {
    let mut edge_position = 0usize;
    let mut first_failure = None;
    for transition in 0..route.transition_count as usize {
        work_unit().await;
        let tag = route.tag(transition);
        if tag == 0 {
            continue;
        }
        let index = *route
            .edge_ids
            .get(edge_position)
            .ok_or(SearchCursorError::ResultNotRepresentable)?;
        edge_position += 1;
        if tag == 3 {
            continue;
        }
        let edge = transport_row(ctx.graph, tag, index as usize)
            .ok_or(SearchCursorError::ResultNotRepresentable)?;
        if edge.sequence().is_some() {
            continue;
        }
        let failure = match ctx.state.exclusion_failure(edge) {
            Some(failure) => Some(failure),
            None => edge
                .worn_all_req()
                .iter()
                .find(|id| !ctx.state.worn.contains(id))
                .map(|&id| EntranceRequirement::MissingWorn { id, at: edge.at() }),
        };
        if let Some(failure) = failure {
            first_failure = Some(failure);
            break;
        }
    }
    Ok(first_failure)
}

/// Retain the request lease on every route the outcome carries, so the
/// returned routes keep their pack alive.
fn retain_outcome_lease(outcome: &mut SearchOutcome, lease: &NavLease) {
    match outcome {
        SearchOutcome::Single { route: Ok(route) } => route.retain_lease(lease.clone()),
        SearchOutcome::Many {
            best: Some((_, route)),
            ..
        } => route.retain_lease(lease.clone()),
        SearchOutcome::First { search } => {
            if let Ok(route) = &mut search.preferred {
                route.retain_lease(lease.clone());
            }
            if let Some(CompactFallbackRoute::Routed(route)) = &mut search.fallback {
                route.as_mut().retain_lease(lease.clone());
            }
        }
        _ => {}
    }
}
