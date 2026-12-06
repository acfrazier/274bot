//! Split from the monolithic router; see [`super`] for the module docs.
use super::blocking::blocking_cursor_search;
use super::entry_points::crossing_id;
use super::first_pass::first_cursor_search;
use super::many_cursor::many_cursor_search;
use super::missing_search::missing_cursor_search;
use super::missing_search::missing_item_reqs_compact_route;
use super::route_trace::single_cursor_search;
use super::search_options::CursorLimits;
use super::search_options::FirstLimits;
use super::search_options::MissingCaps;
use super::search_options::TargetQuery;
use super::*;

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
/// Allocation shape used by router producers before materializing target
/// arrays. This is an implementation helper, not part of `nav::contract`.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchRequestShape {
    Single {
        options: FindOptions,
        avoid_capacity: usize,
        max_settles: usize,
    },
    Many {
        target_capacity: usize,
        options: FindOptions,
        avoid_capacity: usize,
        max_settles: usize,
        reconstruct_best: bool,
    },
    First {
        target_capacity: usize,
        fallback_capacity: usize,
        options: FindOptions,
        avoid_capacity: usize,
        max_settles: usize,
    },
    MissingItemReqs {
        target_capacity: usize,
        fallback_capacity: usize,
        options: FindOptions,
        avoid_capacity: usize,
        max_settles: usize,
    },
    MissingItemReqsForRoute {
        route_bytes: usize,
        edge_capacity: usize,
        route_pack: PackId,
    },
    BlockingZones {
        diagnosis: BlockerDiagnosis,
        target_capacity: usize,
        options: FindOptions,
        avoid_capacity: usize,
        zone_filter_bytes: usize,
        max_settles: usize,
    },
    UnresolvedQuestGates {
        target_capacity: usize,
        options: FindOptions,
        avoid_capacity: usize,
        max_settles: usize,
    },
    ActionableQuestGates {
        target_capacity: usize,
        options: FindOptions,
        avoid_capacity: usize,
        max_settles: usize,
        relaxation: GateRelaxation,
    },
    EntranceRequirements {
        target_capacity: usize,
        options: FindOptions,
        avoid_capacity: usize,
        max_settles: usize,
    },
}

impl SearchRequestShape {
    pub(crate) fn from_request(request: &SearchRequest) -> Option<Self> {
        let shape = match request {
            SearchRequest::Single {
                options,
                avoid,
                max_settles,
                ..
            } => Self::Single {
                options: *options,
                avoid_capacity: avoid.len(),
                max_settles: *max_settles,
            },
            SearchRequest::Many {
                targets,
                options,
                avoid,
                max_settles,
                reconstruct_best,
                ..
            } => Self::Many {
                target_capacity: targets.len(),
                options: *options,
                avoid_capacity: avoid.len(),
                max_settles: *max_settles,
                reconstruct_best: *reconstruct_best,
            },
            SearchRequest::First {
                targets,
                fallback,
                options,
                avoid,
                max_settles,
                ..
            } => Self::First {
                target_capacity: targets.len(),
                fallback_capacity: fallback.len(),
                options: *options,
                avoid_capacity: avoid.len(),
                max_settles: *max_settles,
            },
            SearchRequest::MissingItemReqs {
                targets,
                fallback,
                options,
                avoid,
                max_settles,
                ..
            } => Self::MissingItemReqs {
                target_capacity: targets.len(),
                fallback_capacity: fallback.len(),
                options: *options,
                avoid_capacity: avoid.len(),
                max_settles: *max_settles,
            },
            SearchRequest::MissingItemReqsForRoute { route } => Self::MissingItemReqsForRoute {
                route_bytes: route.try_retained_bytes()?,
                edge_capacity: route.edge_ids.len(),
                route_pack: route.lease.as_ref()?.identity().pack(),
            },
            SearchRequest::BlockingZones {
                diagnosis,
                targets,
                options,
                avoid,
                max_settles,
                zone_filter,
                ..
            } => Self::BlockingZones {
                diagnosis: *diagnosis,
                target_capacity: targets.len(),
                options: *options,
                avoid_capacity: avoid.len(),
                zone_filter_bytes: zone_filter.retained_bytes()?,
                max_settles: *max_settles,
            },
            SearchRequest::UnresolvedQuestGates {
                targets,
                options,
                avoid,
                max_settles,
                ..
            } => Self::UnresolvedQuestGates {
                target_capacity: targets.len(),
                options: *options,
                avoid_capacity: avoid.len(),
                max_settles: *max_settles,
            },
            SearchRequest::ActionableQuestGates {
                targets,
                options,
                avoid,
                max_settles,
                relaxation,
                ..
            } => Self::ActionableQuestGates {
                target_capacity: targets.len(),
                options: *options,
                avoid_capacity: avoid.len(),
                max_settles: *max_settles,
                relaxation: *relaxation,
            },
            SearchRequest::EntranceRequirements {
                targets,
                options,
                avoid,
                max_settles,
                ..
            } => Self::EntranceRequirements {
                target_capacity: targets.len(),
                options: *options,
                avoid_capacity: avoid.len(),
                max_settles: *max_settles,
            },
        };
        shape.is_consistent().then_some(shape)
    }

    pub(crate) fn is_consistent(self) -> bool {
        !matches!(
            self,
            Self::BlockingZones {
                diagnosis: BlockerDiagnosis::SingleTarget,
                target_capacity,
                ..
            } if target_capacity != 1
        )
    }

    pub(crate) fn options(self) -> FindOptions {
        match self {
            Self::MissingItemReqsForRoute { .. } => FindOptions::default(),
            Self::Single { options, .. }
            | Self::Many { options, .. }
            | Self::First { options, .. }
            | Self::MissingItemReqs { options, .. }
            | Self::BlockingZones { options, .. }
            | Self::UnresolvedQuestGates { options, .. }
            | Self::ActionableQuestGates { options, .. }
            | Self::EntranceRequirements { options, .. } => options,
        }
    }

    pub(crate) const fn max_settles(self) -> usize {
        match self {
            Self::Single { max_settles, .. }
            | Self::Many { max_settles, .. }
            | Self::First { max_settles, .. }
            | Self::MissingItemReqs { max_settles, .. }
            | Self::BlockingZones { max_settles, .. }
            | Self::UnresolvedQuestGates { max_settles, .. }
            | Self::ActionableQuestGates { max_settles, .. }
            | Self::EntranceRequirements { max_settles, .. } => max_settles,
            Self::MissingItemReqsForRoute { .. } => 0,
        }
    }

    pub(crate) fn covers(self, actual: Self) -> bool {
        match (self, actual) {
            (
                Self::Single {
                    options,
                    avoid_capacity,
                    max_settles,
                },
                Self::Single {
                    options: actual_options,
                    avoid_capacity: actual_avoid,
                    max_settles: actual_settles,
                },
            ) => {
                options == actual_options
                    && avoid_capacity >= actual_avoid
                    && max_settles >= actual_settles
            }
            (
                Self::Many {
                    target_capacity,
                    options,
                    avoid_capacity,
                    max_settles,
                    reconstruct_best,
                },
                Self::Many {
                    target_capacity: actual_targets,
                    options: actual_options,
                    avoid_capacity: actual_avoid,
                    max_settles: actual_settles,
                    reconstruct_best: actual_reconstruct_best,
                },
            ) => {
                options == actual_options
                    && target_capacity >= actual_targets
                    && avoid_capacity >= actual_avoid
                    && max_settles >= actual_settles
                    && reconstruct_best == actual_reconstruct_best
            }
            (
                Self::First {
                    target_capacity,
                    fallback_capacity,
                    options,
                    avoid_capacity,
                    max_settles,
                },
                Self::First {
                    target_capacity: actual_targets,
                    fallback_capacity: actual_fallback,
                    options: actual_options,
                    avoid_capacity: actual_avoid,
                    max_settles: actual_settles,
                },
            )
            | (
                Self::MissingItemReqs {
                    target_capacity,
                    fallback_capacity,
                    options,
                    avoid_capacity,
                    max_settles,
                },
                Self::MissingItemReqs {
                    target_capacity: actual_targets,
                    fallback_capacity: actual_fallback,
                    options: actual_options,
                    avoid_capacity: actual_avoid,
                    max_settles: actual_settles,
                },
            ) => {
                options == actual_options
                    && target_capacity >= actual_targets
                    && fallback_capacity >= actual_fallback
                    && avoid_capacity >= actual_avoid
                    && max_settles >= actual_settles
            }
            (
                Self::BlockingZones {
                    diagnosis,
                    target_capacity,
                    options,
                    avoid_capacity,
                    zone_filter_bytes,
                    max_settles,
                },
                Self::BlockingZones {
                    diagnosis: actual_diagnosis,
                    target_capacity: actual_targets,
                    options: actual_options,
                    avoid_capacity: actual_avoid,
                    zone_filter_bytes: actual_zone_filter_bytes,
                    max_settles: actual_settles,
                },
            ) => {
                diagnosis == actual_diagnosis
                    && options == actual_options
                    && target_capacity >= actual_targets
                    && avoid_capacity >= actual_avoid
                    && zone_filter_bytes >= actual_zone_filter_bytes
                    && max_settles >= actual_settles
            }
            (
                Self::UnresolvedQuestGates {
                    target_capacity,
                    options,
                    avoid_capacity,
                    max_settles,
                },
                Self::UnresolvedQuestGates {
                    target_capacity: actual_targets,
                    options: actual_options,
                    avoid_capacity: actual_avoid,
                    max_settles: actual_settles,
                },
            ) => {
                options == actual_options
                    && target_capacity >= actual_targets
                    && avoid_capacity >= actual_avoid
                    && max_settles >= actual_settles
            }
            (
                Self::ActionableQuestGates {
                    target_capacity,
                    options,
                    avoid_capacity,
                    max_settles,
                    relaxation,
                },
                Self::ActionableQuestGates {
                    target_capacity: actual_targets,
                    options: actual_options,
                    avoid_capacity: actual_avoid,
                    max_settles: actual_settles,
                    relaxation: actual_relaxation,
                },
            ) => {
                options == actual_options
                    && relaxation == actual_relaxation
                    && target_capacity >= actual_targets
                    && avoid_capacity >= actual_avoid
                    && max_settles >= actual_settles
            }
            (
                Self::EntranceRequirements {
                    target_capacity,
                    options,
                    avoid_capacity,
                    max_settles,
                },
                Self::EntranceRequirements {
                    target_capacity: actual_targets,
                    options: actual_options,
                    avoid_capacity: actual_avoid,
                    max_settles: actual_settles,
                },
            ) => {
                options == actual_options
                    && target_capacity >= actual_targets
                    && avoid_capacity >= actual_avoid
                    && max_settles >= actual_settles
            }
            (
                Self::MissingItemReqsForRoute {
                    route_bytes,
                    edge_capacity,
                    route_pack,
                },
                Self::MissingItemReqsForRoute {
                    route_bytes: actual_route_bytes,
                    edge_capacity: actual_edges,
                    route_pack: actual_route_pack,
                },
            ) => {
                route_pack == actual_route_pack
                    && route_bytes >= actual_route_bytes
                    && edge_capacity >= actual_edges
            }
            _ => false,
        }
    }

    pub(crate) fn matches_pack(self, pack: PackId) -> bool {
        match self {
            Self::MissingItemReqsForRoute { route_pack, .. } => route_pack == pack,
            _ => true,
        }
    }

    pub(crate) fn target_count(self) -> Option<usize> {
        match self {
            Self::Single { .. } => Some(1),
            Self::Many {
                target_capacity, ..
            }
            | Self::BlockingZones {
                target_capacity, ..
            }
            | Self::UnresolvedQuestGates {
                target_capacity, ..
            }
            | Self::ActionableQuestGates {
                target_capacity, ..
            }
            | Self::EntranceRequirements {
                target_capacity, ..
            } => Some(target_capacity),
            Self::First {
                target_capacity,
                fallback_capacity,
                ..
            }
            | Self::MissingItemReqs {
                target_capacity,
                fallback_capacity,
                ..
            } => target_capacity.checked_add(fallback_capacity),
            Self::MissingItemReqsForRoute { .. } => Some(0),
        }
    }

    pub(crate) fn retained_input_bytes(self) -> Option<usize> {
        let (targets, fallback, avoid, zone_filter) = match self {
            Self::Single { avoid_capacity, .. } => (0, 0, avoid_capacity, 0),
            Self::Many {
                target_capacity,
                avoid_capacity,
                ..
            }
            | Self::UnresolvedQuestGates {
                target_capacity,
                avoid_capacity,
                ..
            }
            | Self::ActionableQuestGates {
                target_capacity,
                avoid_capacity,
                ..
            }
            | Self::EntranceRequirements {
                target_capacity,
                avoid_capacity,
                ..
            } => (target_capacity, 0, avoid_capacity, 0),
            Self::First {
                target_capacity,
                fallback_capacity,
                avoid_capacity,
                ..
            }
            | Self::MissingItemReqs {
                target_capacity,
                fallback_capacity,
                avoid_capacity,
                ..
            } => (target_capacity, fallback_capacity, avoid_capacity, 0),
            Self::BlockingZones {
                target_capacity,
                avoid_capacity,
                zone_filter_bytes,
                ..
            } => (target_capacity, 0, avoid_capacity, zone_filter_bytes),
            Self::MissingItemReqsForRoute { .. } => (0, 0, 0, 0),
        };

        if let Self::MissingItemReqsForRoute { route_bytes, .. } = self {
            return Some(route_bytes);
        }

        let mut bytes = 0usize;
        add_input_bound(&mut bytes, targets, std::mem::size_of::<WorldTile>())?;
        add_input_bound(&mut bytes, fallback, std::mem::size_of::<WorldTile>())?;
        add_input_bound(&mut bytes, avoid, std::mem::size_of::<AvoidRect>())?;
        bytes = bytes.checked_add(zone_filter)?;
        Some(bytes)
    }
}

pub(crate) fn add_input_bound(
    total: &mut usize,
    capacity: usize,
    element_bytes: usize,
) -> Option<()> {
    *total = total.checked_add(capacity.checked_mul(element_bytes)?)?;
    Some(())
}

/// Checked, allocation-free input and scratch/result reservation returned
/// before the request's target arrays are materialized.
///
/// This is reusable size metadata, not an issued work or ledger permit. Each
/// cursor construction still checks its pack, input shape, and future layout.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchPreflight {
    pub(crate) shape: SearchRequestShape,
    pub(crate) pack: crate::contract::PackId,
    pub(crate) input_bytes: usize,
    pub(crate) reservation: SearchReservation,
}

impl SearchPreflight {
    /// Exact boxed input bytes for the supplied shape capacities.
    pub const fn input_bytes(&self) -> usize {
        self.input_bytes
    }

    /// Static scratch, result, and future-layout bounds.
    pub const fn reservation(&self) -> SearchReservation {
        self.reservation
    }

    pub(crate) fn covers(&self, pack: crate::contract::PackId, actual: SearchRequestShape) -> bool {
        self.pack == pack && self.shape.matches_pack(pack) && self.shape.covers(actual)
    }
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

/// Phase-aware static reservation for one cooperative request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SearchReservation {
    /// Maximum simultaneous owned heap across search, reconstruction and
    /// result folding. Includes `result_bytes`; do not add that bound again.
    pub peak_bytes: usize,
    /// Maximum retained terminal payload, already covered by `peak_bytes`.
    pub result_bytes: usize,
    pub future_layout_bytes: usize,
    pub max_missing_requests: usize,
    pub max_missing_carry_ids: usize,
    pub max_missing_worn_ids: usize,
    /// Maximum unique item rows that a plan may retain, derived from the
    /// loaded graph's carry and worn rows and capped by the diagnosis bound.
    pub max_plan_item_rows: usize,
    pub max_quest_gates: usize,
    /// Informational subset of `peak_bytes`; do not add it a second time.
    pub zone_filter_bytes: usize,
}

pub(crate) async fn run_search_request(
    request: SearchRequest,
    lease: NavLease,
    state: Arc<WorldState>,
    reservation: SearchReservation,
    progress_counter: Option<Arc<AtomicUsize>>,
) -> Result<SearchCompletion, SearchCursorError> {
    let pack = lease.identity().pack();
    let collision = lease.collision_world();
    let graph = lease.graph();
    let progress = progress_counter.as_deref();
    let (mut outcome, forward_settled) = match request {
        SearchRequest::Single {
            from,
            to,
            options,
            avoid,
            max_settles,
        } => {
            let (route, settled) = single_cursor_search(
                SearchEnv {
                    collision,
                    graph,
                    state: &state,
                    avoid: &avoid,
                },
                from,
                to,
                options,
                CursorLimits {
                    budget: max_settles,
                    progress,
                },
            )
            .await?;
            (SearchOutcome::Single { route }, settled)
        }
        SearchRequest::Many {
            from,
            targets,
            options,
            avoid,
            max_settles,
            reconstruct_best,
        } => {
            let (results, best, settled) = many_cursor_search(
                SearchEnv {
                    collision,
                    graph,
                    state: &state,
                    avoid: &avoid,
                },
                from,
                &targets,
                options,
                CursorLimits {
                    budget: max_settles,
                    progress,
                },
                reconstruct_best,
            )
            .await?;
            (
                SearchOutcome::Many {
                    results: results.into_boxed_slice(),
                    best,
                },
                settled,
            )
        }
        SearchRequest::First {
            from,
            targets,
            fallback,
            options,
            avoid,
            max_settles,
        } => {
            let search = first_cursor_search(
                SearchEnv {
                    collision,
                    graph,
                    state: &state,
                    avoid: &avoid,
                },
                TargetQuery {
                    from,
                    targets: &targets,
                    fallback: &fallback,
                },
                options,
                Relax::Strict,
                FirstLimits {
                    budget: FIRST_TARGET_BUDGET.min(max_settles),
                    reachable_budget: max_settles,
                    progress,
                },
            )
            .await?;
            let settled = search.settled();
            (SearchOutcome::First { search }, settled)
        }
        SearchRequest::MissingItemReqs {
            from,
            targets,
            fallback,
            options,
            avoid,
            max_settles,
        } => {
            let (missing, settled) = missing_cursor_search(
                SearchEnv {
                    collision,
                    graph,
                    state: &state,
                    avoid: &avoid,
                },
                TargetQuery {
                    from,
                    targets: &targets,
                    fallback: &fallback,
                },
                options,
                CursorLimits {
                    budget: max_settles,
                    progress,
                },
                MissingCaps {
                    max_missing_requests: reservation.max_missing_requests,
                    max_missing_carry_ids: reservation.max_missing_carry_ids,
                    max_missing_worn_ids: reservation.max_missing_worn_ids,
                },
            )
            .await?;
            (
                SearchOutcome::MissingItemReqs(
                    missing.map(|entries| MissingRequirements::new(entries, lease.clone())),
                ),
                settled,
            )
        }
        SearchRequest::MissingItemReqsForRoute { route } => {
            if route
                .lease
                .as_ref()
                .map(|route_lease| route_lease.identity().pack())
                != Some(pack)
            {
                return Err(SearchCursorError::PreflightMismatch);
            }
            let missing = missing_item_reqs_compact_route(
                &route,
                graph,
                &state,
                reservation.max_missing_requests,
                reservation.max_missing_carry_ids,
                reservation.max_missing_worn_ids,
            )
            .await?;
            (
                SearchOutcome::MissingItemReqsForRoute {
                    route,
                    missing: MissingRequirements::new(missing, lease.clone()),
                },
                0,
            )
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
            let (zones, settled) = blocking_cursor_search(
                SearchEnv {
                    collision,
                    graph,
                    state: &state,
                    avoid: &avoid,
                },
                from,
                &targets,
                diagnosis,
                options,
                zone_filter,
                CursorLimits {
                    budget: max_settles,
                    progress,
                },
            )
            .await?;
            (SearchOutcome::BlockingZones(zones), settled)
        }
        SearchRequest::UnresolvedQuestGates {
            from,
            targets,
            options,
            avoid,
            max_settles,
        } => {
            let (gates, settled) = unresolved_quest_cursor_search(
                SearchEnv {
                    collision,
                    graph,
                    state: &state,
                    avoid: &avoid,
                },
                from,
                &targets,
                options,
                CursorLimits {
                    budget: max_settles,
                    progress,
                },
                reservation.max_quest_gates,
            )
            .await?;
            (SearchOutcome::UnresolvedQuestGates(gates), settled)
        }
        SearchRequest::ActionableQuestGates {
            from,
            targets,
            options,
            avoid,
            max_settles,
            relaxation,
        } => {
            let (gates, settled) = actionable_quest_cursor_search(
                SearchEnv {
                    collision,
                    graph,
                    state: &state,
                    avoid: &avoid,
                },
                from,
                &targets,
                options,
                CursorLimits {
                    budget: max_settles,
                    progress,
                },
                reservation.max_quest_gates,
                relaxation,
            )
            .await?;
            (SearchOutcome::ActionableQuestGates(gates), settled)
        }
        SearchRequest::EntranceRequirements {
            from,
            targets,
            options,
            avoid,
            max_settles,
        } => {
            let search = first_cursor_search(
                SearchEnv {
                    collision,
                    graph,
                    state: &state,
                    avoid: &avoid,
                },
                TargetQuery {
                    from,
                    targets: &targets,
                    fallback: &[],
                },
                options,
                Relax::EntranceExclusions,
                FirstLimits {
                    budget: FIRST_TARGET_BUDGET.min(max_settles),
                    reachable_budget: max_settles,
                    progress,
                },
            )
            .await?;
            let settled = search.settled();
            let requirement = if let Ok(route) = search.route() {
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
                    let edge = transport_row(graph, tag, index as usize)
                        .ok_or(SearchCursorError::ResultNotRepresentable)?;
                    if edge.sequence().is_some() {
                        continue;
                    }
                    let failure = match state.exclusion_failure(edge) {
                        Some(failure) => Some(failure),
                        None => edge
                            .worn_all_req()
                            .iter()
                            .find(|id| !state.worn.contains(id))
                            .map(|&id| crate::world_state::EntranceRequirement::MissingWorn {
                                id,
                                at: edge.at(),
                            }),
                    };
                    if let Some(failure) = failure {
                        first_failure = Some(failure);
                        break;
                    }
                }
                first_failure
            } else {
                None
            };
            (SearchOutcome::EntranceRequirements(requirement), settled)
        }
    };
    match &mut outcome {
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
                route.retain_lease(lease.clone());
            }
        }
        _ => {}
    }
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

pub(crate) async fn unresolved_quest_cursor_search(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    targets: &[WorldTile],
    options: FindOptions,
    limits: CursorLimits<'_>,
    max_quest_gates: usize,
) -> Result<(Option<Box<[QuestGate]>>, usize), SearchCursorError> {
    let SearchEnv { graph, state, .. } = env;
    let CursorLimits { budget, progress } = limits;
    let mut forward_settled = 0usize;
    let mut selected = None;
    for relax in [Relax::UnknownQuest, Relax::CarryWornUnknownQuest] {
        let search = first_cursor_search(
            env,
            TargetQuery {
                from,
                targets,
                fallback: &[],
            },
            options,
            relax,
            FirstLimits {
                budget: FIRST_TARGET_BUDGET.min(budget),
                reachable_budget: budget,
                progress,
            },
        )
        .await?;
        forward_settled = forward_settled
            .checked_add(search.settled())
            .ok_or(SearchCursorError::ResultNotRepresentable)?;
        let (preferred, _) = search.into_routes();
        if let Ok(route) = preferred {
            selected = Some(route);
            break;
        }
    }
    let Some(route) = selected else {
        return Ok((None, forward_settled));
    };
    let mut unresolved = Vec::new();
    unresolved
        .try_reserve_exact(max_quest_gates)
        .map_err(|_| SearchCursorError::Allocation)?;
    for leg in route.cursor(graph) {
        work_unit().await;
        let CompactRouteLeg::Transport(step) = leg else {
            continue;
        };
        let Some(edge) = step.source() else {
            continue;
        };
        let gates = edge.quest_gates();
        if gates.is_empty() {
            continue;
        }
        let evidence = state.quest_evidence.as_ref();
        for gate in gates {
            work_unit().await;
            let truth = evidence.map_or(Truth::Unknown, |evidence| evidence.test(gate));
            if truth != Truth::Unknown {
                continue;
            }
            let mut duplicate = false;
            for previous in &unresolved {
                work_unit().await;
                if previous == gate {
                    duplicate = true;
                    break;
                }
            }
            if !duplicate {
                if unresolved.len() == max_quest_gates {
                    return Err(SearchCursorError::ResultNotRepresentable);
                }
                unresolved.push(gate.clone());
            }
        }
    }
    Ok((
        (!unresolved.is_empty()).then(|| unresolved.into_boxed_slice()),
        forward_settled,
    ))
}
pub(crate) async fn actionable_quest_cursor_search(
    env: SearchEnv<'_, '_>,
    from: WorldTile,
    targets: &[WorldTile],
    options: FindOptions,
    limits: CursorLimits<'_>,
    max_quest_gates: usize,
    relaxation: GateRelaxation,
) -> Result<(Option<Box<[ActionableGate]>>, usize), SearchCursorError> {
    let SearchEnv { graph, state, .. } = env;
    let CursorLimits { budget, progress } = limits;
    let search = first_cursor_search(
        env,
        TargetQuery {
            from,
            targets,
            fallback: &[],
        },
        options,
        Relax::ActionableQuest(relaxation),
        FirstLimits {
            budget: FIRST_TARGET_BUDGET.min(budget),
            reachable_budget: budget,
            progress,
        },
    )
    .await?;
    let forward_settled = search.settled();
    let (preferred, _) = search.into_routes();
    let Ok(route) = preferred else {
        return Ok((None, forward_settled));
    };
    let mut actionable = Vec::new();
    actionable
        .try_reserve_exact(max_quest_gates)
        .map_err(|_| SearchCursorError::Allocation)?;
    for (leg_index, leg) in route.cursor(graph).enumerate() {
        work_unit().await;
        let CompactRouteLeg::Transport(step) = leg else {
            continue;
        };
        let Some(edge) = step.source() else {
            continue;
        };
        let gates = edge.quest_gates();
        if gates.is_empty() {
            continue;
        }
        let evidence = state.quest_evidence.as_ref();
        for gate in gates {
            work_unit().await;
            let truth = evidence.map_or(Truth::Unknown, |evidence| evidence.test(gate));
            if truth == Truth::True
                || (relaxation == GateRelaxation::UnknownOnly && truth == Truth::False)
                || !state.gate_actionable(gate)
            {
                continue;
            }
            let leg =
                u16::try_from(leg_index).map_err(|_| SearchCursorError::ResultNotRepresentable)?;
            let crossing = crossing_id(edge).ok_or(SearchCursorError::ResultNotRepresentable)?;
            if actionable.len() == max_quest_gates {
                return Err(SearchCursorError::ResultNotRepresentable);
            }
            actionable.push(ActionableGate {
                gate: gate.clone(),
                truth,
                leg,
                crossing,
            });
        }
    }
    Ok((
        (!actionable.is_empty()).then(|| actionable.into_boxed_slice()),
        forward_settled,
    ))
}
