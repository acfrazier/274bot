//! Route-measured poison-clock ticks for food sizing.

use nav_planner::contract::{BoundZoneKey, PackId};

mod measure;

/// Food-only geometry. Admission keeps its own conservative exposures.
#[derive(Debug)]
pub struct FoodRoute {
    pack: PackId,
    zones: Box<[FoodZoneTime]>,
}

#[derive(Debug)]
struct FoodZoneTime {
    zone: BoundZoneKey,
    walk: FoodTime,
    run: FoodTime,
}

#[derive(Debug, Default, Clone, Copy)]
struct FoodTime {
    ticks: u32,
    first: u32,
    last: u32,
    at_anchor: bool,
}

#[derive(Debug, Default, Clone, Copy)]
struct FoodTrack {
    clock: u32,
    engaged: Option<u32>,
    time: FoodTime,
}
