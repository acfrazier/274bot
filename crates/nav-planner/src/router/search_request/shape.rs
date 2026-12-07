//! Allocation shape and reservation metadata for one cooperative request.
//! The shape is what producers reserve against before target arrays are
//! materialized; the reservation is the phase-aware static bound the cursor
//! construction checks it against.
use super::run::SearchRequest;

use crate::contract::PackId;
use crate::router::search_options::{AvoidRect, BlockerDiagnosis, FindOptions, GateRelaxation};
use api_read::snapshot::WorldTile;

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
