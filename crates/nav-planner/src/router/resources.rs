//! Resource labels are shared by walk nodes and change only at paid hops.
//! Generous inventories keep the original tile-only search after a conservative
//! proof that no simple path can exhaust a stack.
//! World tiles hash their scalar identity in one write. Metered labels include
//! the balance in the same write, retaining the original scalar bytes.
mod budgets;
mod heap;
mod keys;
mod route;
mod slots;
mod table;

pub(in crate::router) use budgets::fixed_allowed;
pub(in crate::router) use budgets::Budget;
pub(in crate::router) use budgets::ResourceBudget;
pub(in crate::router) use budgets::Unmetered;
pub(in crate::router) use budgets::BALANCE_LIMIT;
pub(in crate::router) use budgets::RESOURCE_LIMIT;
pub(in crate::router) use heap::PackedMinMaxHeap;
pub(in crate::router) use keys::SearchKey;
pub(in crate::router) use route::BacktraceStep;
pub(crate) use route::Predecessors;
pub(crate) use slots::PackedLookup;
#[cfg(unix)]
pub(in crate::router) use slots::PackedSearchSlot;
pub(in crate::router) use slots::PackedSearchSlotExt;
pub(in crate::router) use slots::PACKED_ROOT_ID;
pub(in crate::router) use table::packed_predecessor_storage_bound;
pub(in crate::router) use table::packed_search_storage_bound;
pub(in crate::router) use table::PackedSearchTable;
