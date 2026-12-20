//! Explicit byte budgets for render-owned memory.
//!
//! The host installs a process-owned scope for every production paint.
//! Calibration overrides use the same byte budgets without test controls.
//! Renderers outside a host scope retain unscoped allocation behavior.

use std::error::Error;
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

mod bytes;
#[cfg(feature = "render-diagnostics")]
mod diagnostics;
mod reserve;
mod scope;

pub(crate) use self::bytes::vec_capacity_bytes;
pub use self::bytes::RenderBytes;
#[cfg(feature = "render-diagnostics")]
pub use self::diagnostics::{diagnostic_static_storage_bytes, RenderBudgetSnapshot};
pub(crate) use self::reserve::{reserve_deque, reserve_vec};
#[cfg(any(test, feature = "render-test-hooks"))]
pub use self::scope::RenderBudgetScalarReceipt;
pub use self::scope::{RenderBudget, RenderBudgetLimits, RenderBudgetScope};

const RESOURCE_DISPLAY_NAMES: [&str; 14] = [
    "capture",
    "nav vertices",
    "nav quads",
    "nav edges",
    "nav input",
    "head models",
    "head misc",
    "temporary models",
    "shared models",
    "shared sprites",
    "vertex storage",
    "compact vertex coordinates",
    "CPU context",
    "GPU context",
];

/// A bounded render-memory owner or fixed representation limit.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RenderResource {
    Capture,
    NavVertices,
    NavQuads,
    NavEdges,
    NavInput,
    HeadModels,
    HeadMisc,
    TempModels,
    SharedModels,
    SharedSprites,
    Vertex,
    /// Fixed compact-position range; this identity has no separate byte budget.
    VertexCoordinates,
    ContextCpu,
    ContextGpu,
}

impl fmt::Display for RenderResource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(RESOURCE_DISPLAY_NAMES[*self as usize])
    }
}

/// A failed request against a finite render resource or representation limit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RenderLimit {
    resource: RenderResource,
    requested: usize,
    maximum: usize,
}

impl RenderLimit {
    pub const fn new(resource: RenderResource, requested: usize, maximum: usize) -> Self {
        Self {
            resource,
            requested,
            maximum,
        }
    }

    pub const fn resource(self) -> RenderResource {
        self.resource
    }

    pub const fn requested(self) -> usize {
        self.requested
    }

    pub const fn maximum(self) -> usize {
        self.maximum
    }
}

impl fmt::Display for RenderLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.resource == RenderResource::VertexCoordinates {
            return write!(
                f,
                "compact vertex coordinate magnitude {} exceeds signed 16-bit bound {}",
                self.requested, self.maximum
            );
        }
        write!(
            f,
            "{} budget exceeded: requested {} bytes, maximum {} bytes",
            self.resource, self.requested, self.maximum
        )
    }
}

impl Error for RenderLimit {}

struct ByteBudgetState {
    limit: usize,
    live: AtomicUsize,
    peak: AtomicUsize,
    #[cfg(feature = "render-diagnostics")]
    diagnostic_id: usize,
    #[cfg(feature = "render-diagnostics")]
    limit_actions: AtomicUsize,
    #[cfg(feature = "render-diagnostics")]
    maximum_failed_request: AtomicUsize,
}

/// A cheap, cloneable handle to one byte ceiling. Clones reserve against the
/// same atomics.
#[derive(Clone)]
pub struct ByteBudget {
    resource: RenderResource,
    state: Arc<ByteBudgetState>,
}

impl ByteBudget {
    /// Create an explicit finite budget. This is intended for fixtures and
    /// owners configured by the render process; it has no implicit default.
    pub fn new(resource: RenderResource, limit: usize) -> Self {
        Self {
            resource,
            state: Arc::new(ByteBudgetState {
                limit,
                live: AtomicUsize::new(0),
                peak: AtomicUsize::new(0),
                #[cfg(feature = "render-diagnostics")]
                diagnostic_id: diagnostics::next_budget_id(),
                #[cfg(feature = "render-diagnostics")]
                limit_actions: AtomicUsize::new(0),
                #[cfg(feature = "render-diagnostics")]
                maximum_failed_request: AtomicUsize::new(0),
            }),
        }
    }

    pub const fn resource(&self) -> RenderResource {
        self.resource
    }

    pub fn maximum(&self) -> usize {
        self.state.limit
    }

    pub(crate) fn same_budget(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }

    pub fn live(&self) -> usize {
        self.state.live.load(Ordering::Acquire)
    }

    pub fn peak(&self) -> usize {
        self.state.peak.load(Ordering::Acquire)
    }

    #[cfg(feature = "render-diagnostics")]
    pub fn diagnostic_snapshot(&self) -> RenderBudgetSnapshot {
        let live = self.live();
        let peak = self.peak();
        let maximum = self.maximum();
        let limit_actions = self.state.limit_actions.load(Ordering::Acquire);
        let maximum_failed_request = self.state.maximum_failed_request.load(Ordering::Acquire);
        let event_order = diagnostics::next_observation_order();
        let (elapsed_ns, clock_origin_unix_ns) = diagnostics::clock_elapsed_and_origin();
        RenderBudgetSnapshot {
            budget_id: self.state.diagnostic_id,
            resource: self.resource,
            live,
            peak,
            maximum,
            limit_actions,
            maximum_failed_request,
            event_order,
            elapsed_ns,
            clock_origin_unix_ns,
        }
    }

    #[cfg(feature = "render-diagnostics")]
    fn note_limit(&self, requested: usize, observed_live_at_refusal: usize) {
        let before = self.diagnostic_snapshot();
        let _ =
            self.state
                .limit_actions
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                    Some(value.saturating_add(1))
                });
        self.state
            .maximum_failed_request
            .fetch_max(requested, Ordering::Relaxed);
        let after = self.diagnostic_snapshot();
        diagnostics::emit_limit_event(requested, observed_live_at_refusal, &before, &after);
    }

    fn record_peak(&self, next: usize) {
        let mut peak = self.state.peak.load(Ordering::Relaxed);
        while next > peak {
            match self.state.peak.compare_exchange_weak(
                peak,
                next,
                Ordering::Release,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(observed) => peak = observed,
            }
        }
    }

    /// Reserve before allocating. The returned owner releases these bytes on
    /// drop, including during unwinding.
    pub fn reserve(&self, bytes: usize) -> Result<BudgetCharge, RenderLimit> {
        let mut live = self.state.live.load(Ordering::Relaxed);
        loop {
            let Some(next) = live.checked_add(bytes) else {
                #[cfg(feature = "render-diagnostics")]
                self.note_limit(usize::MAX, live);
                return Err(RenderLimit::new(
                    self.resource,
                    usize::MAX,
                    self.state.limit,
                ));
            };
            if next > self.state.limit {
                #[cfg(feature = "render-diagnostics")]
                self.note_limit(next, live);
                return Err(RenderLimit::new(self.resource, next, self.state.limit));
            }
            match self.state.live.compare_exchange_weak(
                live,
                next,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    self.record_peak(next);
                    return Ok(BudgetCharge {
                        resource: self.resource,
                        state: Arc::clone(&self.state),
                        bytes,
                    });
                }
                Err(observed) => live = observed,
            }
        }
    }
}

/// The non-Clone lifetime owner for one reservation.
pub struct BudgetCharge {
    resource: RenderResource,
    state: Arc<ByteBudgetState>,
    bytes: usize,
}

impl BudgetCharge {
    pub const fn resource(&self) -> RenderResource {
        self.resource
    }

    pub const fn bytes(&self) -> usize {
        self.bytes
    }

    pub(crate) fn belongs_to(&self, budget: &ByteBudget) -> bool {
        Arc::ptr_eq(&self.state, &budget.state)
    }

    /// Split bytes from this reservation without changing the budget total.
    /// The returned charge may be dropped or absorbed back into this owner.
    pub(crate) fn split(&mut self, bytes: usize) -> Self {
        assert!(
            bytes <= self.bytes,
            "cannot split more than the reserved bytes"
        );
        self.bytes -= bytes;
        Self {
            resource: self.resource,
            state: Arc::clone(&self.state),
            bytes,
        }
    }

    /// Transfer another reservation for this same owner without a second
    /// admission or a change to the live-byte total.
    pub(crate) fn absorb(&mut self, mut other: Self) {
        assert_eq!(self.resource, other.resource);
        assert!(Arc::ptr_eq(&self.state, &other.state));
        self.bytes = self
            .bytes
            .checked_add(other.bytes)
            .expect("absorbed budget charges fit their shared live total");
        other.bytes = 0;
    }

    /// Grow or shrink a live reservation before changing its allocation.
    pub fn resize(&mut self, bytes: usize) -> Result<(), RenderLimit> {
        if bytes > self.bytes {
            let additional = bytes - self.bytes;
            let budget = ByteBudget {
                resource: self.resource,
                state: Arc::clone(&self.state),
            };
            let mut extra = budget.reserve(additional)?;
            self.bytes = bytes;
            extra.bytes = 0;
        } else if bytes < self.bytes {
            let released = self.bytes - bytes;
            self.state.live.fetch_sub(released, Ordering::AcqRel);
            self.bytes = bytes;
        }
        Ok(())
    }
}

impl Drop for BudgetCharge {
    fn drop(&mut self) {
        self.state.live.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    #[cfg(feature = "render-diagnostics")]
    use super::diagnostics::TEST_LIMIT_EVENTS;
    use super::scope::{
        arc_allocation_bytes, HEAD_RENDER_BUDGET_RESOURCES, PROCESS_RENDER_BUDGET_RESOURCES,
    };
    use super::*;

    fn fixture(base: usize) -> RenderBudget {
        RenderBudget::new(RenderBudgetLimits {
            capture: base,
            nav_vertices: base + 1,
            nav_quads: base + 2,
            nav_edges: base + 3,
            nav_input: base + 4,
            head_models: base + 5,
            head_misc: base + 6,
            temp_models: base + 7,
            shared_models: base + 8,
            shared_sprites: base + 9,
            vertex: base + 10,
            context_cpu: base + 11,
            context_gpu: base + 12,
        })
    }

    #[cfg(feature = "render-diagnostics")]
    #[test]
    fn diagnostics_observe_reservation_resize_refusal_and_drop() {
        let budget = ByteBudget::new(RenderResource::Capture, 10);
        let clone = budget.clone();
        let initial = budget.diagnostic_snapshot();
        TEST_LIMIT_EVENTS.with_borrow_mut(|events| *events = Some(Vec::new()));
        let mut charge = clone.reserve(6).unwrap();
        charge.resize(10).unwrap();
        assert!(charge.resize(11).is_err());
        assert!(budget.reserve(usize::MAX).is_err());
        let full = budget.diagnostic_snapshot();
        assert_ne!(full.budget_id, 0);
        assert_eq!(full.budget_id, initial.budget_id);
        let cloned = clone.diagnostic_snapshot();
        assert_eq!(cloned.budget_id, full.budget_id);
        assert_eq!(cloned.live, full.live);
        assert_eq!(cloned.peak, full.peak);
        assert!(cloned.event_order > full.event_order);
        assert!(cloned.elapsed_ns >= full.elapsed_ns);
        assert_eq!(cloned.clock_origin_unix_ns, initial.clock_origin_unix_ns);
        assert_eq!((full.live, full.peak, full.maximum), (10, 10, 10));
        assert_eq!(full.limit_actions, 2);
        assert_eq!(full.maximum_failed_request, usize::MAX);
        charge.resize(3).unwrap();
        assert_eq!(budget.diagnostic_snapshot().live, 3);
        drop(charge);
        let drained = budget.diagnostic_snapshot();
        assert_eq!(drained.live, 0);
        assert_eq!(drained.peak, full.peak);
        assert_eq!(drained.limit_actions, full.limit_actions);
        let row: serde_json::Value = serde_json::from_str(&drained.to_string()).unwrap();
        assert_eq!(row["budget_id"], initial.budget_id);
        assert_eq!(row["live"], budget.live());
        assert_eq!(row["peak"], budget.peak());
        assert_eq!(row["maximum"], budget.maximum());
        assert_eq!(row["limit_actions"], 2);
        assert_eq!(row["maximum_failed_request"], usize::MAX);
        assert!(drained.event_order > full.event_order);
        assert!(drained.elapsed_ns >= full.elapsed_ns);
        assert!(drained.clock_origin_unix_ns > 0);
        let failures = TEST_LIMIT_EVENTS.with_borrow_mut(|events| events.take().unwrap());
        assert_eq!(failures.len(), full.limit_actions);
        for raw in failures {
            let event: serde_json::Value = serde_json::from_str(&raw).unwrap();
            let before = &event["before"];
            let after = &event["after"];
            assert_eq!(before["budget_id"], initial.budget_id);
            assert_eq!(after["budget_id"], initial.budget_id);
            assert_eq!(before["live"], full.live);
            assert_eq!(after["live"], before["live"]);
            assert_eq!(event["observed_live_at_refusal"], full.live);
            assert!(event["requested"].as_u64() > before["maximum"].as_u64());
            assert_eq!(
                after["limit_actions"].as_u64().unwrap(),
                before["limit_actions"].as_u64().unwrap() + 1
            );
            assert!(after["event_order"].as_u64() > before["event_order"].as_u64());
            assert!(after["elapsed_ns"].as_u64() >= before["elapsed_ns"].as_u64());
        }
    }

    #[cfg(feature = "render-diagnostics")]
    #[test]
    fn diagnostics_distinguish_real_head_owners_and_deduplicate_shared_pools() {
        let process = fixture(64);
        let head = process.for_head();
        let second_head = process.for_head();
        let mut charges = Vec::new();
        let initial = head.diagnostic_snapshots();
        let ids: std::collections::HashSet<_> =
            initial.iter().map(|sample| sample.budget_id).collect();
        assert_eq!(ids.len(), initial.len());
        for (index, sample) in initial.into_iter().enumerate() {
            let owner = head.for_resource(sample.resource).unwrap();
            charges.push(owner.reserve(index + 1).unwrap());
            let observed = owner.diagnostic_snapshot();
            assert_eq!(observed.resource, sample.resource);
            assert_eq!(observed.budget_id, sample.budget_id);
            assert_eq!(observed.live, index + 1);
            let shared = PROCESS_RENDER_BUDGET_RESOURCES.contains(&sample.resource);
            let process_observed = process
                .for_resource(sample.resource)
                .unwrap()
                .diagnostic_snapshot();
            let second_observed = second_head
                .for_resource(sample.resource)
                .unwrap()
                .diagnostic_snapshot();
            assert_eq!(process_observed.budget_id == sample.budget_id, shared);
            assert_eq!(second_observed.budget_id == sample.budget_id, shared);
            assert_eq!(process_observed.live, if shared { index + 1 } else { 0 });
            assert_eq!(second_observed.live, if shared { index + 1 } else { 0 });
        }
        drop(charges);
        for sample in head.diagnostic_snapshots() {
            assert_eq!(sample.live, 0);
            assert!(sample.peak > 0);
            assert_eq!(sample.limit_actions, 0);
            assert_eq!(sample.maximum_failed_request, 0);
        }
    }

    #[test]
    fn fleet_totals_count_process_storage_once() {
        let first = RenderBytes {
            cpu_surfaces: 1,
            cpu_retained_3d: 2,
            output_pixels: 3,
            capture: 4,
            nav_vertices: 5,
            nav_quads: 6,
            nav_edges: 7,
            nav_input: 8,
            head_models: 9,
            head_misc: 10,
            temp_models: 11,
            shared_models: 12,
            shared_sprites: 13,
            gpu_fixed_textures: 14,
            gpu_fixed_buffers: 15,
            gpu_vertex_live: 16,
            gpu_vertex_retired: 17,
            gpu_nav_target: 18,
            gpu_nav_vertices: 19,
            gpu_retained_present: 20,
            gpu_upload_scratch: 21,
            context_cpu: 22,
            context_gpu: 23,
            scalar_state: 24,
        };
        let second = RenderBytes {
            cpu_surfaces: 101,
            ..first
        };
        let process = 12 + 13 + 16 + 17 + 22 + 23;
        let first_head =
            1 + 2 + 3 + 4 + 5 + 6 + 7 + 8 + 9 + 10 + 11 + 14 + 15 + 18 + 19 + 20 + 21 + 24;
        assert_eq!(first.head_total(), first_head);
        assert_eq!(second.head_total(), first_head + 100);
        assert_eq!(first.process_total(), process);
        assert_eq!(second.process_total(), process);
        assert_eq!(
            first.head_total() + second.head_total() + first.process_total(),
            2 * first_head + 100 + process,
            "the shared scene buffer and context are counted once for two heads"
        );
        let saturated = RenderBytes {
            cpu_surfaces: usize::MAX,
            shared_models: usize::MAX,
            ..first
        };
        assert_eq!(saturated.head_total(), usize::MAX);
        assert_eq!(saturated.process_total(), usize::MAX);
    }

    #[test]
    fn head_budgets_share_process_owners_and_reset_scene_owners() {
        let process = fixture(101);
        let first = process.for_head();
        let second = process.for_head();

        let _capture = first
            .for_resource(RenderResource::Capture)
            .expect("Capture is a byte-budget resource")
            .reserve(7)
            .unwrap();
        assert_eq!(
            second
                .for_resource(RenderResource::Capture)
                .expect("Capture is a byte-budget resource")
                .live(),
            7
        );
        let _scene_vertices = first
            .for_resource(RenderResource::Vertex)
            .expect("Vertex is a byte-budget resource")
            .reserve(13)
            .unwrap();
        assert_eq!(
            second
                .for_resource(RenderResource::Vertex)
                .expect("Vertex is a byte-budget resource")
                .live(),
            13,
            "scene vertex storage belongs to the process, not a head"
        );

        let _vertices = first
            .for_resource(RenderResource::NavVertices)
            .expect("NavVertices is a byte-budget resource")
            .reserve(11)
            .unwrap();
        assert_eq!(
            second
                .for_resource(RenderResource::NavVertices)
                .expect("NavVertices is a byte-budget resource")
                .live(),
            0
        );
        assert_eq!(
            second
                .for_resource(RenderResource::NavVertices)
                .expect("NavVertices is a byte-budget resource")
                .maximum(),
            102
        );
    }

    #[test]
    fn coordinate_resource_has_no_byte_budget() {
        let budget = fixture(101);
        assert!(budget
            .for_resource(RenderResource::VertexCoordinates)
            .is_none());

        let vertex = budget
            .for_resource(RenderResource::Vertex)
            .expect("Vertex is a byte-budget resource")
            .clone();
        let _scope = budget.scope();
        assert!(RenderBudget::current_resource(RenderResource::VertexCoordinates).is_none());

        let current_vertex = RenderBudget::current_resource(RenderResource::Vertex)
            .expect("Vertex is a byte-budget resource in the active scope");
        assert!(vertex.same_budget(&current_vertex));
        assert_eq!(current_vertex.maximum(), vertex.maximum());
        assert_eq!(current_vertex.maximum(), 111);
    }

    #[test]
    fn scalar_budget_layout_and_owner_counts_are_receipted() {
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(std::mem::size_of::<RenderResource>(), 1);
            #[cfg(not(feature = "render-diagnostics"))]
            assert_eq!(
                std::mem::size_of::<ByteBudgetState>(),
                3 * std::mem::size_of::<usize>()
            );
            assert_eq!(
                std::mem::size_of::<ByteBudget>(),
                2 * std::mem::size_of::<usize>()
            );
            assert_eq!(
                std::mem::size_of::<BudgetCharge>(),
                3 * std::mem::size_of::<usize>()
            );
            assert_eq!(
                std::mem::size_of::<RenderLimit>(),
                3 * std::mem::size_of::<usize>()
            );
            assert_eq!(
                std::mem::size_of::<Option<BudgetCharge>>(),
                std::mem::size_of::<BudgetCharge>()
            );
            assert_eq!(
                std::mem::size_of::<Option<RenderLimit>>(),
                std::mem::size_of::<RenderLimit>()
            );
            assert_eq!(
                std::mem::size_of::<RenderBytes>(),
                24 * std::mem::size_of::<usize>()
            );
            assert_eq!(
                std::mem::size_of::<RenderBudget>(),
                13 * std::mem::size_of::<ByteBudget>()
            );
        }

        assert_eq!(RenderBudget::resource_count(), 13);
        assert_eq!(RenderBudget::head_local_state_count(), 7);
        assert_eq!(RenderBudget::process_shared_state_count(), 6);

        let process = fixture(101);
        let head = process.for_head();
        for resource in PROCESS_RENDER_BUDGET_RESOURCES {
            let process_budget = process
                .for_resource(resource)
                .expect("process resource list contains only byte resources");
            let head_budget = head
                .for_resource(resource)
                .expect("process resource list contains only byte resources");
            assert!(process_budget.same_budget(head_budget));
        }
        for resource in HEAD_RENDER_BUDGET_RESOURCES {
            let process_budget = process
                .for_resource(resource)
                .expect("head resource list contains only byte resources");
            let head_budget = head
                .for_resource(resource)
                .expect("head resource list contains only byte resources");
            assert!(!process_budget.same_budget(head_budget));
        }

        let process_receipt = process.scalar_allocation_receipt(None);
        let head_receipt = head.scalar_allocation_receipt(Some(&process));
        assert_eq!(
            process_receipt.inline_bytes,
            std::mem::size_of::<RenderBudget>()
        );
        assert_eq!(process_receipt.state_allocation_count, 13);
        assert_eq!(
            process_receipt.state_allocation_bytes,
            13 * arc_allocation_bytes::<ByteBudgetState>()
        );
        assert_eq!(process_receipt.shared_state_handle_count, 0);
        assert_eq!(
            head_receipt.inline_bytes,
            std::mem::size_of::<RenderBudget>()
        );
        assert_eq!(head_receipt.state_allocation_count, 7);
        assert_eq!(
            head_receipt.state_allocation_bytes,
            7 * arc_allocation_bytes::<ByteBudgetState>()
        );
        assert_eq!(head_receipt.shared_state_handle_count, 6);
        assert_eq!(
            RenderBudget::head_local_state_allocation_bytes(),
            7 * arc_allocation_bytes::<ByteBudgetState>()
        );
        assert_eq!(
            RenderBudget::thread_local_storage_bytes(),
            std::mem::size_of::<RefCell<Option<RenderBudget>>>()
        );

        println!(
            "T4.4 RenderBudget scalar receipt: resource={} byte_budget_state={} byte_budget={} budget_charge={} render_limit={} option_budget_charge={} option_render_limit={} render_bytes={} render_budget={} process_states={} process_state_bytes={} head_local_states={} head_local_state_bytes={} shared_state_handles={}",
            std::mem::size_of::<RenderResource>(),
            std::mem::size_of::<ByteBudgetState>(),
            std::mem::size_of::<ByteBudget>(),
            std::mem::size_of::<BudgetCharge>(),
            std::mem::size_of::<RenderLimit>(),
            std::mem::size_of::<Option<BudgetCharge>>(),
            std::mem::size_of::<Option<RenderLimit>>(),
            std::mem::size_of::<RenderBytes>(),
            std::mem::size_of::<RenderBudget>(),
            process_receipt.state_allocation_count,
            process_receipt.state_allocation_bytes,
            head_receipt.state_allocation_count,
            head_receipt.state_allocation_bytes,
            head_receipt.shared_state_handle_count,
        );
    }

    #[test]
    fn nested_scope_restores_the_previous_budget() {
        let outer = fixture(101);
        let inner = fixture(201);
        {
            let _outer_scope = outer.scope();
            assert_eq!(
                RenderBudget::current()
                    .unwrap()
                    .for_resource(RenderResource::TempModels)
                    .expect("TempModels is a byte-budget resource")
                    .maximum(),
                108
            );
            {
                let _inner_scope = inner.scope();
                assert_eq!(
                    RenderBudget::current()
                        .unwrap()
                        .for_resource(RenderResource::TempModels)
                        .expect("TempModels is a byte-budget resource")
                        .maximum(),
                    208
                );
            }
            assert_eq!(
                RenderBudget::current()
                    .unwrap()
                    .for_resource(RenderResource::ContextGpu)
                    .expect("ContextGpu is a byte-budget resource")
                    .maximum(),
                113
            );
        }
        assert!(RenderBudget::current().is_none());
    }

    #[test]
    fn failed_growth_preserves_live_charge_and_drop_releases_it() {
        let budget = ByteBudget::new(RenderResource::TempModels, 8);
        let mut charge = budget.reserve(6).unwrap();
        let error = charge.resize(9).unwrap_err();
        assert_eq!(error, RenderLimit::new(RenderResource::TempModels, 9, 8));
        assert_eq!(budget.live(), 6);
        assert_eq!(budget.peak(), 6);

        charge.resize(3).unwrap();
        assert_eq!(budget.live(), 3);
        drop(charge);
        assert_eq!(budget.live(), 0);
    }

    #[test]
    fn deque_growth_charges_old_and_new_capacity_before_replacement() {
        let mut values = VecDeque::with_capacity(2);
        values.extend([11u32, 22]);
        let old_capacity = values.capacity();
        let old_bytes = old_capacity * std::mem::size_of::<u32>();
        let additional = old_capacity + 1 - values.len();
        let required_bytes = (values.len() + additional) * std::mem::size_of::<u32>();

        let failing_budget =
            ByteBudget::new(RenderResource::NavInput, old_bytes + required_bytes - 1);
        let mut failing_charge = Some(failing_budget.reserve(old_bytes).unwrap());
        let error = reserve_deque(
            &mut values,
            additional,
            &mut failing_charge,
            Some(&failing_budget),
        )
        .unwrap_err();
        assert_eq!(error.resource(), RenderResource::NavInput);
        assert_eq!(values.capacity(), old_capacity);
        assert!(values.iter().copied().eq([11, 22]));
        assert_eq!(failing_budget.live(), old_bytes);
        drop(failing_charge);
        assert_eq!(failing_budget.live(), 0);

        let doubled_capacity = old_capacity * 2;
        let growing_budget = ByteBudget::new(
            RenderResource::NavInput,
            old_bytes + doubled_capacity * std::mem::size_of::<u32>(),
        );
        let mut growing_charge = Some(growing_budget.reserve(old_bytes).unwrap());
        reserve_deque(
            &mut values,
            additional,
            &mut growing_charge,
            Some(&growing_budget),
        )
        .unwrap();
        assert!(values.iter().copied().eq([11, 22]));
        assert!(values.capacity() >= values.len() + additional);
        assert_eq!(
            growing_charge.as_ref().unwrap().bytes(),
            values.capacity() * std::mem::size_of::<u32>()
        );
        assert_eq!(
            growing_budget.live(),
            values.capacity() * std::mem::size_of::<u32>()
        );
    }

    #[test]
    fn unscoped_vector_growth_rounds_to_push_capacity() {
        let mut initial = Vec::<u8>::new();
        let mut charge = None;
        reserve_vec(&mut initial, 1, &mut charge, None).unwrap();
        assert_eq!(initial.capacity(), 8);

        let mut values = vec![0u8; 570];
        reserve_vec(&mut values, 1, &mut charge, None).unwrap();
        assert_eq!(values.capacity(), 1024);
    }
}
