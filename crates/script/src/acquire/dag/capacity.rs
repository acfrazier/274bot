//! Pack capacity: how the request splits across trips.
//!
//! The simulation walks a trip's steps in order, tracking what the pack holds
//! once each step has used its inputs and added its outputs: the engine deletes
//! a recipe's inputs before it adds the product. Carried stock, bank
//! withdrawals and coins are in the pack from the first step, so they count
//! from the start. A trip that peaks above the working slots is re-planned for
//! fewer units, so lumpy recipes (two nails per bar, two coal per steel bar)
//! are counted exactly.
//!
//! Trips are planned one after another against one shared ledger: what a trip
//! uses up, buys or leaves over is what the next trip starts from, so a later
//! trip's own production is planned too, never assumed away.

use super::ledger::COINS;
use super::search::{RawStep, State};
use crate::acquire::BlockReason;
use std::collections::BTreeMap;

/// Slots in a pack.
pub(super) const PACK_SLOTS: u32 = 28;

/// Trips a request may take before it is refused as out of reach.
const MAX_TRIPS: usize = 512;

/// The placeholder item of burnt and spoilt leftovers: one slot each.
const JUNK: i32 = i32::MIN;

/// How the request splits across trips.
pub(super) struct Fit {
    /// Every trip in order; the first one's bank claims are the withdrawals.
    pub trips: Vec<State>,
    /// Working slots the fullest trip holds at once.
    pub peak: u32,
}

/// Slots taken by `live`. Coins are a stack whatever `stackable` says of them.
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

fn is_leaf_stock(step: &RawStep) -> bool {
    matches!(
        step.op,
        super::model::DagNodeOp::InPack | super::model::DagNodeOp::InBank
    )
}

/// The most slots the trip holds at once.
///
/// `carried` is what the pack holds before the first step. Pack and bank
/// leaves are in the pack from the start as well: carried stock is there, and
/// the bank is opened once, up front. A step that the script refuses with a
/// full pack needs one free slot before it starts.
pub(super) fn peak(trip: &State, carried: &[(i32, i32)], stackable: &dyn Fn(i32) -> bool) -> u32 {
    let mut live = BTreeMap::new();
    apply(&mut live, carried, 1);
    for step in trip.steps.iter().filter(|step| is_leaf_stock(step)) {
        apply(&mut live, &step.produces, 1);
    }
    if trip.coins_carried {
        apply(&mut live, &[(COINS, 1)], 1);
    }
    let mut most = slots(&live, stackable);
    for step in trip.steps.iter().filter(|step| !is_leaf_stock(step)) {
        if step.needs_free_slot {
            most = most.max(slots(&live, stackable).saturating_add(1));
        }
        apply(&mut live, &step.consumes, -1);
        apply(&mut live, &step.produces, 1);
        apply(&mut live, &[(JUNK, step.junk)], 1);
        most = most.max(slots(&live, stackable));
    }
    most
}

/// What the plan closure is given: the state a trip starts from and the units
/// to plan for.
type Replan<'a> = &'a dyn Fn(&State, i32) -> Result<State, BlockReason>;

/// What a request starts from.
pub(super) struct Opening<'a> {
    /// The units of the item the pack already carries, which stay in it on
    /// every trip.
    pub request: &'a [(i32, i32)],
    /// The state the first trip plans against.
    pub start: State,
    /// Whether the bank may be visited between trips.
    pub bank_ok: bool,
}

/// Split `total` units into the fewest trips the working slots allow. Trips
/// after the first need the bank between them, so without it a plan that does
/// not fit one trip is refused.
pub(super) fn fit(
    total: i32,
    working: u32,
    stackable: &dyn Fn(i32) -> bool,
    opening: Opening<'_>,
    plan: Replan<'_>,
) -> Result<Fit, BlockReason> {
    let Opening {
        request,
        start,
        bank_ok,
    } = opening;
    let whole = plan(&start, total)?;
    let held = peak(&whole, request, stackable);
    if held <= working {
        return Ok(Fit {
            trips: vec![whole],
            peak: held,
        });
    }
    if !bank_ok {
        return Err(BlockReason::NoSpace {
            slots_needed: i32::try_from(held).unwrap_or(i32::MAX),
        });
    }
    let mut base = start;
    let mut left = total;
    let mut steady = total;
    let mut trips = Vec::new();
    let mut most = 0;
    while left > 0 {
        if trips.len() >= MAX_TRIPS {
            return Err(BlockReason::NoSpace {
                slots_needed: i32::try_from(working.saturating_add(1)).unwrap_or(i32::MAX),
            });
        }
        let carried = carried_now(request, &base);
        let measure = |state: &State| peak(state, &carried, stackable);
        let sizes = Sizes {
            left,
            steady,
            tried_left: trips.is_empty(),
        };
        let (units, trip, trip_peak) = size_trip(sizes, working, &base, plan, &measure)?;
        most = most.max(trip_peak);
        steady = units;
        left -= units;
        base = next_base(&trip);
        trips.push(trip);
    }
    Ok(Fit { trips, peak: most })
}

/// The request's carried units and the tools earlier trips left in the pack.
fn carried_now(request: &[(i32, i32)], base: &State) -> Vec<(i32, i32)> {
    let mut carried = request.to_vec();
    carried.extend(base.ledger.carried_tools().map(|tool| (tool, 1)));
    carried
}

/// The state the next trip starts from: the ledger, and nothing planned yet.
/// The bank is visited between trips, so what a trip leaves in the pack
/// (surplus, returned empties) is banked and the next trip claims it from
/// there; coins stay in the pack.
fn next_base(trip: &State) -> State {
    let mut ledger = trip.ledger.clone();
    ledger.bank_between_trips();
    State {
        ledger,
        ..State::default()
    }
}

/// Units still to make, the last trip's size, and whether the whole remainder
/// is already known not to fit.
#[derive(Clone, Copy)]
struct Sizes {
    left: i32,
    steady: i32,
    tried_left: bool,
}

/// The largest trip that fits, trying the whole remainder and then the last
/// trip's size before searching. The peak of a plan is not monotone in its
/// units (a shop can beat a gather method for a few units and lose for many),
/// so the search only claims a trip it has measured.
fn size_trip(
    Sizes {
        left,
        steady,
        tried_left,
    }: Sizes,
    working: u32,
    base: &State,
    plan: Replan<'_>,
    measure: &dyn Fn(&State) -> u32,
) -> Result<(i32, State, u32), BlockReason> {
    let fits = |units: i32| -> Option<(State, u32)> {
        let state = plan(base, units).ok()?;
        let held = measure(&state);
        (held <= working).then_some((state, held))
    };
    let steady = steady.min(left);
    let direct = [
        (!tried_left).then_some(left),
        (steady < left).then_some(steady),
    ];
    for units in direct.into_iter().flatten() {
        if let Some((state, held)) = fits(units) {
            return Ok((units, state, held));
        }
    }
    let one = plan(base, 1)?;
    let one_peak = measure(&one);
    if one_peak > working {
        return Err(BlockReason::NoSpace {
            slots_needed: i32::try_from(one_peak).unwrap_or(i32::MAX),
        });
    }
    let mut best = (1, one, one_peak);
    let (mut low, mut high) = (2, steady - 1);
    while low <= high {
        let middle = low + (high - low) / 2;
        match fits(middle) {
            Some((state, held)) => {
                best = (middle, state, held);
                low = middle + 1;
            }
            None => high = middle - 1,
        }
    }
    Ok(best)
}
