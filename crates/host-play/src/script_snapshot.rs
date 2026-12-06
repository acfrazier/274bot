//! Live-frame snapshot packing and posting short circuit. Split into domain
//! modules: `reach` (reach packing), `inventory` (item/entity action rows),
//! `stores` (owned backing stores and scene builders), `facts` (precomputed
//! scalar and native facts) and `shorts` (the posting short circuit). The
//! root keeps the `PackedReach` handle the runtime reads and re-exports the
//! runtime's entry points.

use std::sync::Arc;

#[cfg(any(feature = "js", feature = "luau"))]
use super::route_inspect;
#[cfg(any(feature = "js", feature = "luau"))]
use super::PostedWalkOutcome;
use super::{script_slot, ScriptWall};

#[path = "script_snapshot_facts.rs"]
#[cfg(any(feature = "js", feature = "luau"))]
mod facts;
#[path = "script_snapshot_inventory.rs"]
mod inventory;
#[path = "script_snapshot_reach.rs"]
mod reach;
#[path = "script_snapshot_shorts.rs"]
#[cfg(any(feature = "js", feature = "luau"))]
mod shorts;
#[path = "script_snapshot_stores.rs"]
mod stores;

pub(super) use reach::pack_cached_reach;
pub(crate) use reach::slot_arrival_reach;
#[cfg(any(feature = "js", feature = "luau"))]
pub(crate) use shorts::{with_script_snapshot_input_shorts, SnapshotShortsInput};
pub(super) struct PackedReach {
    pub(super) view: Arc<api::query::ReachQueryView>,
    pub(super) flood: Option<Arc<api::query::ReachFlood>>,
    #[cfg(any(feature = "js", feature = "luau"))]
    pub(super) stamp: u64,
}
