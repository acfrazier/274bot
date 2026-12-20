use std::cell::RefCell;
use std::marker::PhantomData;
use std::rc::Rc;
#[cfg(any(test, feature = "render-test-hooks"))]
use std::sync::atomic::AtomicUsize;

#[cfg(any(test, feature = "render-test-hooks"))]
use super::ByteBudgetState;
#[cfg(feature = "render-diagnostics")]
use super::RenderBudgetSnapshot;
use super::{ByteBudget, RenderResource};

const RESOURCE_BUDGET_INDEX: [Option<usize>; 14] = [
    Some(0),
    Some(1),
    Some(2),
    Some(3),
    Some(4),
    Some(5),
    Some(6),
    Some(7),
    Some(8),
    Some(9),
    Some(10),
    None,
    Some(11),
    Some(12),
];

const IS_PROCESS_SHARED: [bool; 13] = [
    true, false, false, false, false, false, false, false, true, true, true, true, true,
];

#[cfg(any(test, feature = "render-test-hooks"))]
const RENDER_BUDGET_RESOURCES: [RenderResource; 13] = [
    RenderResource::Capture,
    RenderResource::NavVertices,
    RenderResource::NavQuads,
    RenderResource::NavEdges,
    RenderResource::NavInput,
    RenderResource::HeadModels,
    RenderResource::HeadMisc,
    RenderResource::TempModels,
    RenderResource::SharedModels,
    RenderResource::SharedSprites,
    RenderResource::Vertex,
    RenderResource::ContextCpu,
    RenderResource::ContextGpu,
];

#[cfg(any(test, feature = "render-test-hooks"))]
pub(super) const PROCESS_RENDER_BUDGET_RESOURCES: [RenderResource; 6] = [
    RenderResource::Capture,
    RenderResource::SharedModels,
    RenderResource::SharedSprites,
    RenderResource::Vertex,
    RenderResource::ContextCpu,
    RenderResource::ContextGpu,
];

#[cfg(any(test, feature = "render-test-hooks"))]
pub(super) const HEAD_RENDER_BUDGET_RESOURCES: [RenderResource; 7] = [
    RenderResource::NavVertices,
    RenderResource::NavQuads,
    RenderResource::NavEdges,
    RenderResource::NavInput,
    RenderResource::HeadModels,
    RenderResource::HeadMisc,
    RenderResource::TempModels,
];

#[cfg(any(test, feature = "render-test-hooks"))]
pub(super) fn arc_allocation_bytes<T>() -> usize {
    // `ArcInner<T>` stores its strong and weak counters before `T`. The
    // budget states are inspected off the frame path, so construct the exact
    // allocation layout from the actual field types rather than an ABI value.
    let (layout, _) = std::alloc::Layout::new::<[AtomicUsize; 2]>()
        .extend(std::alloc::Layout::new::<T>())
        .expect("Arc allocation layout is representable");
    layout.pad_to_align().size()
}

#[cfg(any(test, feature = "render-test-hooks"))]
fn contains_budget_state(budgets: &[ByteBudget], target: &ByteBudget) -> bool {
    budgets
        .iter()
        .any(|candidate| candidate.same_budget(target))
}

/// Scalar allocation totals for one render-budget owner.
///
/// `state_allocation_bytes` counts distinct Arc allocation blocks newly owned
/// by this budget relative to `shared_with`. `inline_bytes` is the budget
/// descriptor only; a containing owner that already reports its `size_of`
/// must not add it again. Live render-byte reservations are not consulted.
#[cfg(any(test, feature = "render-test-hooks"))]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RenderBudgetScalarReceipt {
    /// Inline `RenderBudget` descriptor bytes, counted by its containing owner.
    pub inline_bytes: usize,
    /// Distinct `ByteBudgetState` Arc allocations owned beyond `shared_with`.
    pub state_allocation_count: usize,
    /// Complete Arc allocation blocks for those distinct states.
    pub state_allocation_bytes: usize,
    /// Budget handles that refer to a state already owned by `shared_with`.
    pub shared_state_handle_count: usize,
}

/// Explicit ceilings for the resources participating in one render process.
/// Each ceiling bounds simultaneously live bytes, including old-plus-new
/// replacement. In particular `vertex` is one process-wide growth-peak budget,
/// not a per-head budget. Its separate retained-buffer cap is 128 MiB:
/// admitting the largest replacement needs 64 + 128 = 192 MiB once.
pub struct RenderBudgetLimits {
    pub capture: usize,
    pub nav_vertices: usize,
    pub nav_quads: usize,
    pub nav_edges: usize,
    pub nav_input: usize,
    pub head_models: usize,
    pub head_misc: usize,
    pub temp_models: usize,
    pub shared_models: usize,
    pub shared_sprites: usize,
    pub vertex: usize,
    pub context_cpu: usize,
    pub context_gpu: usize,
}

impl Default for RenderBudgetLimits {
    fn default() -> Self {
        Self {
            capture: 76_300_612_864,
            nav_vertices: 20_792_847_043_780_096,
            nav_quads: 1_347_661_312,
            nav_edges: 2_076_672,
            nav_input: 536_523_776,
            head_models: 3_373_670_400,
            head_misc: 513_295_872,
            temp_models: 3_866_880,
            shared_models: 423_304_448,
            shared_sprites: 17_781_248,
            vertex: 201_326_592,
            context_cpu: 2_284_924_672,
            context_gpu: 306_359_040,
        }
    }
}

impl RenderBudgetLimits {
    /// The same `limit` for every resource: the base a struct update
    /// (`..RenderBudgetLimits::uniform(0)`) overrides per resource.
    pub const fn uniform(limit: usize) -> Self {
        Self {
            capture: limit,
            nav_vertices: limit,
            nav_quads: limit,
            nav_edges: limit,
            nav_input: limit,
            head_models: limit,
            head_misc: limit,
            temp_models: limit,
            shared_models: limit,
            shared_sprites: limit,
            vertex: limit,
            context_cpu: limit,
            context_gpu: limit,
        }
    }
}

/// A collection of independently enforced render byte budgets.
#[derive(Clone)]
pub struct RenderBudget {
    budgets: [ByteBudget; 13],
}

impl RenderBudget {
    /// Construct process/head budgets only from explicit limits. Activation
    /// requires `scope()` at the configured paint.
    pub fn new(limits: RenderBudgetLimits) -> Self {
        Self {
            budgets: [
                ByteBudget::new(RenderResource::Capture, limits.capture),
                ByteBudget::new(RenderResource::NavVertices, limits.nav_vertices),
                ByteBudget::new(RenderResource::NavQuads, limits.nav_quads),
                ByteBudget::new(RenderResource::NavEdges, limits.nav_edges),
                ByteBudget::new(RenderResource::NavInput, limits.nav_input),
                ByteBudget::new(RenderResource::HeadModels, limits.head_models),
                ByteBudget::new(RenderResource::HeadMisc, limits.head_misc),
                ByteBudget::new(RenderResource::TempModels, limits.temp_models),
                ByteBudget::new(RenderResource::SharedModels, limits.shared_models),
                ByteBudget::new(RenderResource::SharedSprites, limits.shared_sprites),
                ByteBudget::new(RenderResource::Vertex, limits.vertex),
                ByteBudget::new(RenderResource::ContextCpu, limits.context_cpu),
                ByteBudget::new(RenderResource::ContextGpu, limits.context_gpu),
            ],
        }
    }

    /// Create a head-local view of the configured limits. Process-wide
    /// resources retain shared counters; scene-local resources get fresh
    /// counters with the same explicitly supplied ceilings.
    pub fn for_head(&self) -> Self {
        Self {
            budgets: std::array::from_fn(|index| {
                let budget = &self.budgets[index];
                if IS_PROCESS_SHARED[index] {
                    budget.clone()
                } else {
                    ByteBudget::new(budget.resource(), budget.maximum())
                }
            }),
        }
    }

    /// Reconcile this budget's scalar owner allocations without consulting its
    /// logical reservation counters.
    ///
    /// Pass the process template when measuring a head: its six process-wide
    /// handles are reported as shared, while only this head's seven distinct
    /// local Arc allocations contribute new bytes. With `None`, all distinct
    /// states held by this value are reported, including the seven local-state
    /// prototypes retained by the process template.
    #[cfg(any(test, feature = "render-test-hooks"))]
    pub fn scalar_allocation_receipt(
        &self,
        shared_with: Option<&Self>,
    ) -> RenderBudgetScalarReceipt {
        let shared_slice = shared_with.map(|shared| shared.budgets.as_slice());
        let mut state_allocation_count = 0;
        let mut shared_state_handle_count = 0;
        for (index, budget) in self.budgets.iter().enumerate() {
            if shared_slice.is_some_and(|shared| contains_budget_state(shared, budget)) {
                shared_state_handle_count += 1;
            } else if !contains_budget_state(&self.budgets[..index], budget) {
                state_allocation_count += 1;
            }
        }
        RenderBudgetScalarReceipt {
            inline_bytes: std::mem::size_of::<Self>(),
            state_allocation_count,
            state_allocation_bytes: state_allocation_count
                * arc_allocation_bytes::<ByteBudgetState>(),
            shared_state_handle_count,
        }
    }

    /// Number of render-budget fields assigned to this head's fresh state.
    #[cfg(any(test, feature = "render-test-hooks"))]
    pub const fn head_local_state_count() -> usize {
        HEAD_RENDER_BUDGET_RESOURCES.len()
    }

    /// Number of render-budget fields shared by all configured heads.
    #[cfg(any(test, feature = "render-test-hooks"))]
    pub const fn process_shared_state_count() -> usize {
        PROCESS_RENDER_BUDGET_RESOURCES.len()
    }

    /// Number of byte-budget fields in the public render-budget descriptor.
    #[cfg(any(test, feature = "render-test-hooks"))]
    pub const fn resource_count() -> usize {
        RENDER_BUDGET_RESOURCES.len()
    }

    /// Arc allocation bytes created for the seven head-local budget states.
    #[cfg(any(test, feature = "render-test-hooks"))]
    pub fn head_local_state_allocation_bytes() -> usize {
        HEAD_RENDER_BUDGET_RESOURCES.len() * arc_allocation_bytes::<ByteBudgetState>()
    }

    /// Inline storage for the active render-budget thread-local.
    #[cfg(any(test, feature = "render-test-hooks"))]
    pub fn thread_local_storage_bytes() -> usize {
        std::mem::size_of::<RefCell<Option<Self>>>()
    }

    /// Return the byte budget for a byte-backed render resource.
    ///
    /// Representation limits such as compact vertex coordinates do not own a
    /// byte budget and return `None`.
    pub fn for_resource(&self, resource: RenderResource) -> Option<&ByteBudget> {
        let index = RESOURCE_BUDGET_INDEX[resource as usize]?;
        Some(&self.budgets[index])
    }

    #[cfg(feature = "render-diagnostics")]
    pub fn diagnostic_snapshots(&self) -> [RenderBudgetSnapshot; 13] {
        std::array::from_fn(|index| self.budgets[index].diagnostic_snapshot())
    }

    /// Install this budget for the current thread and
    /// restore any enclosing scope when the returned guard is dropped.
    pub fn scope(&self) -> RenderBudgetScope {
        let previous = ACTIVE_RENDER_BUDGET.with(|active| active.replace(Some(self.clone())));
        RenderBudgetScope {
            previous,
            _thread_bound: PhantomData,
        }
    }

    /// Snapshot the current thread's explicit budget handles, if any.
    pub fn current() -> Option<Self> {
        ACTIVE_RENDER_BUDGET.with(|active| active.borrow().clone())
    }

    pub(crate) fn current_resource(resource: RenderResource) -> Option<ByteBudget> {
        ACTIVE_RENDER_BUDGET.with(|active| {
            let active = active.borrow();
            let budget = active.as_ref()?;
            budget.for_resource(resource).cloned()
        })
    }

    /// Whether the current thread has an active render budget scope.
    pub fn is_scoped() -> bool {
        ACTIVE_RENDER_BUDGET.with(|active| active.borrow().is_some())
    }
}

thread_local! {
    static ACTIVE_RENDER_BUDGET: RefCell<Option<RenderBudget>> = const { RefCell::new(None) };
}

/// Thread-bound RAII render budget scope. It restores nested state on unwind.
pub struct RenderBudgetScope {
    previous: Option<RenderBudget>,
    _thread_bound: PhantomData<Rc<()>>,
}

impl Drop for RenderBudgetScope {
    fn drop(&mut self) {
        let previous = self.previous.take();
        ACTIVE_RENDER_BUDGET.with(|active| {
            let _ = active.replace(previous);
        });
    }
}
