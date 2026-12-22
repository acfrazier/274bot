//! Captured inputs of one route inspection.

use api::bank_memory::Origin;
use api::obj_names::ObjNames;
use api::snapshot::WorldTile;
use client_adapter::config::Cache;
use nav_planner::contract::AvoidRect;
use nav_planner::router::FindOptions;
use nav_planner::world::NavWorld;
use nav_planner::world_state::WorldState;
use std::sync::Arc;

pub(crate) struct InspectCapture {
    pub request_id: u64,
    pub generation: u64,
    pub revision: api::work::InputRevision,
    pub world: Arc<NavWorld>,
    pub lease: nav_planner::contract::NavLease,
    pub state: Arc<WorldState>,
    /// The bank memory's origin beside its rows ([`BankRows`] flattened, so
    /// the byte packs into this capture's own padding).
    pub bank_origin: Origin,
    pub bank: Vec<(i32, i32)>,
    pub from: WorldTile,
    pub to: WorldTile,
    pub max_expansions: usize,
    pub opts: FindOptions,
    pub avoid: Vec<AvoidRect>,
    pub cache: Option<Arc<Cache>>,
    pub obj_names: Option<Arc<ObjNames>>,
    /// Injectable node budgets for the cfg(test) reference calculation.
    #[cfg(test)]
    pub search_budget_strict: Option<usize>,
    #[cfg(test)]
    pub search_budget_stand: Option<usize>,
    #[cfg(test)]
    pub search_budget_post: Option<usize>,
}

impl InspectCapture {
    pub(in crate::script_runtime::route_inspect) fn input_bytes(&self) -> Option<usize> {
        let mut bytes = 0;
        add_bytes(
            &mut bytes,
            self.bank
                .capacity()
                .checked_mul(std::mem::size_of::<(i32, i32)>())?,
        )?;
        add_bytes(
            &mut bytes,
            self.avoid
                .capacity()
                .checked_mul(std::mem::size_of::<AvoidRect>())?,
        )?;
        add_bytes(&mut bytes, self.state_heap_bytes()?)?;
        Some(bytes)
    }

    pub(in crate::script_runtime::route_inspect) fn state_heap_bytes(&self) -> Option<usize> {
        self.state.try_shared_retained_bytes()
    }
}

pub(super) fn add_bytes(total: &mut usize, bytes: usize) -> Option<()> {
    *total = total.checked_add(bytes)?;
    Some(())
}
