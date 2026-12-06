//! Allocation and seeding of the kernel run: the record table, heap, reached
//! map and teleport gates the search loop starts from.
use std::collections::HashMap;

use api::snapshot::WorldTile;

use crate::router::edge_relax::Relax;
use crate::router::goals::Goals;
use crate::router::goals::SearchStop;
use crate::router::resources::Budget;
use crate::router::resources::PackedLookup;
use crate::router::resources::PackedMinMaxHeap;
use crate::router::resources::PackedSearchTable;
use crate::router::resources::SearchKey;
use crate::router::resources::PACKED_ROOT_ID;
use crate::router::route_errors::SYNC_FIRST_TABLE_INITIAL_SETTLES;
use crate::router::sync::work_unit;
use crate::transport::TransportGraph;
use crate::world_state::WorldState;

/// The record table, heap, reached map and teleport gates a kernel run seeds
/// before its search loop begins.
pub(super) struct KernelSeed {
    pub(super) table: PackedSearchTable,
    pub(super) heap: PackedMinMaxHeap,
    pub(super) reached: HashMap<WorldTile, u32>,
    pub(super) allowed_teleports: Vec<usize>,
    pub(super) maximum_table_capacity: usize,
}

/// The knobs and inputs `init_kernel_seed` needs to allocate and seed the
/// kernel's record table, heap, reached map and teleport gates.
pub(super) struct SeedInput<'a, 'b, 'c, B: Budget> {
    pub(super) budget: usize,
    pub(super) cooperative_table_init: bool,
    pub(super) goals: &'b Goals<'c>,
    pub(super) graph: &'a TransportGraph,
    pub(super) state: &'a WorldState,
    pub(super) resources: &'b B,
    pub(super) relax: Relax,
    pub(super) use_teleports: bool,
    pub(super) from: WorldTile,
}

/// Allocate and seed the kernel's record table, heap, reached map and
/// teleport gates. `Err(stop)` is the stop reason when allocation or sizing
/// failed; no search happens until this succeeds.
pub(super) async fn init_kernel_seed<B: Budget>(
    input: SeedInput<'_, '_, '_, B>,
) -> Result<KernelSeed, SearchStop> {
    let SeedInput {
        budget,
        cooperative_table_init,
        goals,
        graph,
        state,
        resources,
        relax,
        use_teleports,
        from,
    } = input;
    let AllocatedSeed {
        mut table,
        mut heap,
        maximum_table_capacity,
    } = allocate_seed(budget, cooperative_table_init)?;
    let mut reached = HashMap::new();
    if B::METERED {
        reserve_reached(&mut reached, goals)?;
    }
    // Teleports leave from every settled tile. Resolve their immutable gates
    // once, keeping original indexes for reconstruction; metered carried
    // requirements are checked against each label before the hop is debited.
    let allowed_teleports =
        resolve_allowed_teleports(graph, state, resources, relax, use_teleports)
            .await
            .map_err(|_| SearchStop::Budget)?;
    seed_origin(&mut table, &mut heap, resources, from)
        .await
        .ok_or(SearchStop::Budget)?;
    Ok(KernelSeed {
        table,
        heap,
        reached,
        allowed_teleports,
        maximum_table_capacity,
    })
}

/// The record table, heap and capacity `allocate_seed` produces for a
/// kernel run.
struct AllocatedSeed {
    table: PackedSearchTable,
    heap: PackedMinMaxHeap,
    maximum_table_capacity: usize,
}

/// Allocate the record table and heap sized for the budget. `Err` is the
/// stop reason when allocation or sizing failed.
fn allocate_seed(budget: usize, cooperative_table_init: bool) -> Result<AllocatedSeed, SearchStop> {
    let Some(maximum_table_capacity) = PackedSearchTable::capacity_for(budget) else {
        return Err(SearchStop::Budget);
    };
    let initial_settle_budget = if cooperative_table_init {
        budget
    } else {
        budget.min(SYNC_FIRST_TABLE_INITIAL_SETTLES)
    };
    let table = match PackedSearchTable::try_new(initial_settle_budget) {
        Ok(table) => table,
        Err(_) => return Err(SearchStop::Allocation),
    };
    // Start the heap at the record table's initial capacity.
    let Some(heap) = PackedMinMaxHeap::try_new(table.capacity()) else {
        return Err(SearchStop::Budget);
    };
    Ok(AllocatedSeed {
        table,
        heap,
        maximum_table_capacity,
    })
}

/// Reserve the reached map for the goal shape's target count. `Err` is the
/// stop reason when the reservation failed.
fn reserve_reached(
    reached: &mut HashMap<WorldTile, u32>,
    goals: &Goals<'_>,
) -> Result<(), SearchStop> {
    let Some(target_count) = goals.target_count() else {
        return Err(SearchStop::Budget);
    };
    if reached.try_reserve(target_count).is_err() {
        return Err(SearchStop::Budget);
    }
    Ok(())
}

/// Resolve the teleport indexes whose gates the state currently allows.
/// `Err(())` means the index list could not be reserved.
async fn resolve_allowed_teleports<B: Budget>(
    graph: &TransportGraph,
    state: &WorldState,
    resources: &B,
    relax: Relax,
    use_teleports: bool,
) -> Result<Vec<usize>, ()> {
    let mut allowed_teleports = Vec::new();
    if !use_teleports {
        return Ok(allowed_teleports);
    }
    if allowed_teleports
        .try_reserve_exact(graph.teleport_count())
        .is_err()
    {
        return Err(());
    }
    // Teleports leave from every settled tile. Resolve their immutable gates
    // once, keeping original indexes for reconstruction; metered carried
    // requirements are checked against each label before the hop is debited.
    for (index, edge) in graph.teleports().enumerate() {
        work_unit().await;
        if resources.allowed(state, edge, relax) {
            allowed_teleports.push(index);
        }
    }
    Ok(allowed_teleports)
}

/// Seed the origin label into the record table and heap. `None` means the
/// origin could not be seated.
async fn seed_origin<B: Budget>(
    table: &mut PackedSearchTable,
    heap: &mut PackedMinMaxHeap,
    resources: &B,
    from: WorldTile,
) -> Option<()> {
    let origin = resources.start(from);
    let origin_id = match table.locate(origin.tile(), origin.tie()).await {
        Ok(PackedLookup::Vacant(id)) => id,
        _ => return None,
    };
    table.insert(origin_id, from, origin.tie(), 0, 0, 0.0);
    heap.push(table, origin_id, PACKED_ROOT_ID);
    Some(())
}
