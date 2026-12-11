//! Pack capacity: how many units of the request fit on one trip.
//!
//! The simulation walks the steps in order, tracking what the pack holds once
//! each step has used its inputs and added its outputs: the engine deletes a
//! recipe's inputs before it adds the product. A plan that peaks above the
//! working slots is re-planned for fewer units, so lumpy recipes (two nails
//! per bar, two coal per steel bar) are counted exactly, and the largest
//! request that fits becomes the trip.

use super::search::{RawStep, State};
use crate::acquire::BlockReason;
use std::collections::BTreeMap;

/// Slots in a pack.
pub(super) const PACK_SLOTS: u32 = 28;

/// How the request splits across trips.
pub(super) struct Fit {
    pub trips: u32,
    /// Working slots one trip holds at its fullest.
    pub peak: u32,
    /// The plan for one trip.
    pub trip: State,
    /// The plan for the whole request.
    pub full: State,
}

fn slots(live: &BTreeMap<i32, i32>, stackable: &dyn Fn(i32) -> bool) -> u32 {
    live.iter()
        .map(|(item, count)| {
            if stackable(*item) {
                1
            } else {
                u32::try_from(*count).unwrap_or(u32::MAX)
            }
        })
        .fold(0u32, u32::saturating_add)
}

fn apply(live: &mut BTreeMap<i32, i32>, changes: &[(i32, i32)], sign: i32) {
    for (item, count) in changes {
        let entry = live.entry(*item).or_insert(0);
        *entry += sign * count;
        if *entry <= 0 {
            live.remove(item);
        }
    }
}

/// The most slots the plan holds at once.
pub(super) fn peak(steps: &[RawStep], stackable: &dyn Fn(i32) -> bool) -> u32 {
    let mut live = BTreeMap::new();
    let mut most = 0;
    for step in steps {
        apply(&mut live, &step.consumes, -1);
        apply(&mut live, &step.produces, 1);
        most = most.max(slots(&live, stackable));
    }
    most
}

type Replan<'a> = &'a dyn Fn(i32) -> Result<State, BlockReason>;

/// Split `total` units into the fewest trips the working slots allow.
pub(super) fn fit(
    total: i32,
    working: u32,
    stackable: &dyn Fn(i32) -> bool,
    plan: Replan<'_>,
) -> Result<Fit, BlockReason> {
    let full = plan(total)?;
    let full_peak = peak(&full.steps, stackable);
    if full_peak <= working {
        return Ok(Fit {
            trips: 1,
            peak: full_peak,
            trip: full.clone(),
            full,
        });
    }
    let one = plan(1)?;
    let one_peak = peak(&one.steps, stackable);
    if one_peak > working {
        return Err(BlockReason::NoSpace {
            slots_needed: i32::try_from(one_peak).unwrap_or(i32::MAX),
        });
    }
    let mut best = (1, one, one_peak);
    let (mut low, mut high) = (2, total - 1);
    while low <= high {
        let middle = low + (high - low) / 2;
        match plan(middle) {
            Ok(state) if peak(&state.steps, stackable) <= working => {
                let held = peak(&state.steps, stackable);
                best = (middle, state, held);
                low = middle + 1;
            }
            _ => high = middle - 1,
        }
    }
    let (batch, trip, held) = best;
    Ok(Fit {
        trips: u32::try_from((total + batch - 1) / batch).unwrap_or(u32::MAX),
        peak: held,
        trip,
        full,
    })
}
