//! Explicit byte budgets for render-owned memory.
//!
//! The host installs a process-owned scope for every production paint.
//! Calibration overrides use the same byte budgets without test controls.
//! Renderers outside a host scope retain unscoped allocation behavior.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::error::Error;
use std::fmt;
#[cfg(feature = "render-diagnostics")]
use std::io::Write as _;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

#[cfg(feature = "render-diagnostics")]
static NEXT_DIAGNOSTIC_BUDGET: AtomicUsize = AtomicUsize::new(1);
#[cfg(feature = "render-diagnostics")]
static NEXT_DIAGNOSTIC_OBSERVATION: AtomicUsize = AtomicUsize::new(1);
#[cfg(feature = "render-diagnostics")]
static DIAGNOSTIC_CLOCK: std::sync::LazyLock<(std::time::Instant, u128)> =
    std::sync::LazyLock::new(|| {
        (
            std::time::Instant::now(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
        )
    });

#[cfg(all(test, feature = "render-diagnostics"))]
thread_local! {
    static TEST_LIMIT_EVENTS: std::cell::RefCell<Option<Vec<String>>> =
        const { std::cell::RefCell::new(None) };
}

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
        f.write_str(match self {
            Self::Capture => "capture",
            Self::NavVertices => "nav vertices",
            Self::NavQuads => "nav quads",
            Self::NavEdges => "nav edges",
            Self::NavInput => "nav input",
            Self::HeadModels => "head models",
            Self::HeadMisc => "head misc",
            Self::TempModels => "temporary models",
            Self::SharedModels => "shared models",
            Self::SharedSprites => "shared sprites",
            Self::Vertex => "vertex storage",
            Self::VertexCoordinates => "compact vertex coordinates",
            Self::ContextCpu => "CPU context",
            Self::ContextGpu => "GPU context",
        })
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

#[cfg(any(test, feature = "render-test-hooks"))]
fn arc_allocation_bytes<T>() -> usize {
    // `ArcInner<T>` stores its strong and weak counters before `T`. The
    // budget states are inspected off the frame path, so construct the exact
    // allocation layout from the actual field types rather than an ABI value.
    let (layout, _) = std::alloc::Layout::new::<[AtomicUsize; 2]>()
        .extend(std::alloc::Layout::new::<T>())
        .expect("Arc allocation layout is representable");
    layout.pad_to_align().size()
}

#[cfg(any(test, feature = "render-test-hooks", feature = "render-diagnostics"))]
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
const PROCESS_RENDER_BUDGET_RESOURCES: [RenderResource; 6] = [
    RenderResource::Capture,
    RenderResource::SharedModels,
    RenderResource::SharedSprites,
    RenderResource::Vertex,
    RenderResource::ContextCpu,
    RenderResource::ContextGpu,
];

#[cfg(any(test, feature = "render-test-hooks"))]
const HEAD_RENDER_BUDGET_RESOURCES: [RenderResource; 7] = [
    RenderResource::NavVertices,
    RenderResource::NavQuads,
    RenderResource::NavEdges,
    RenderResource::NavInput,
    RenderResource::HeadModels,
    RenderResource::HeadMisc,
    RenderResource::TempModels,
];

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

/// Independent atomic observations of one real budget owner, not an allocation census.
#[cfg(feature = "render-diagnostics")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RenderBudgetSnapshot {
    pub budget_id: usize,
    pub resource: RenderResource,
    pub live: usize,
    pub peak: usize,
    pub maximum: usize,
    pub limit_actions: usize,
    pub maximum_failed_request: usize,
    pub event_order: usize,
    pub elapsed_ns: u128,
    pub clock_origin_unix_ns: u128,
}

#[cfg(feature = "render-diagnostics")]
impl RenderBudgetSnapshot {
    pub fn emit(self, stage: &'static str, slot: u64, head_generation: u64) {
        writeln!(
            std::io::stderr().lock(),
            "render_budget_sample={{\"schema\":\"render-budget-sample-v1\",\"stage\":\"{stage}\",\"slot\":{slot},\"head_generation\":{head_generation},\"budget\":{self}}}"
        )
        .expect("write render budget sample");
    }
}

#[cfg(feature = "render-diagnostics")]
impl fmt::Display for RenderBudgetSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let resource = match self.resource {
            RenderResource::Capture => "capture",
            RenderResource::NavVertices => "nav_vertices",
            RenderResource::NavQuads => "nav_quads",
            RenderResource::NavEdges => "nav_edges",
            RenderResource::NavInput => "nav_input",
            RenderResource::HeadModels => "head_models",
            RenderResource::HeadMisc => "head_misc",
            RenderResource::TempModels => "temp_models",
            RenderResource::SharedModels => "shared_models",
            RenderResource::SharedSprites => "shared_sprites",
            RenderResource::Vertex => "vertex",
            RenderResource::VertexCoordinates => "vertex_coordinates",
            RenderResource::ContextCpu => "context_cpu",
            RenderResource::ContextGpu => "context_gpu",
        };
        write!(
            f,
            "{{\"budget_id\":{},\"resource\":\"{resource}\",\"live\":{},\"peak\":{},\"maximum\":{},\"limit_actions\":{},\"maximum_failed_request\":{},\"event_order\":{},\"elapsed_ns\":{},\"clock_origin_unix_ns\":{}}}",
            self.budget_id, self.live, self.peak, self.maximum,
            self.limit_actions, self.maximum_failed_request,
            self.event_order, self.elapsed_ns, self.clock_origin_unix_ns,
        )
    }
}

#[cfg(feature = "render-diagnostics")]
pub const fn diagnostic_static_storage_bytes() -> usize {
    2 * std::mem::size_of::<AtomicUsize>()
        + std::mem::size_of::<std::sync::LazyLock<(std::time::Instant, u128)>>()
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
                diagnostic_id: NEXT_DIAGNOSTIC_BUDGET
                    .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                        value.checked_add(1)
                    })
                    .unwrap_or(0),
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
        let clock = &*DIAGNOSTIC_CLOCK;
        RenderBudgetSnapshot {
            budget_id: self.state.diagnostic_id,
            resource: self.resource,
            live: self.live(),
            peak: self.peak(),
            maximum: self.maximum(),
            limit_actions: self.state.limit_actions.load(Ordering::Acquire),
            maximum_failed_request: self.state.maximum_failed_request.load(Ordering::Acquire),
            event_order: NEXT_DIAGNOSTIC_OBSERVATION
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                    value.checked_add(1)
                })
                .unwrap_or(0),
            elapsed_ns: clock.0.elapsed().as_nanos(),
            clock_origin_unix_ns: clock.1,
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
        let event = format_args!(
            "{{\"schema\":\"render-budget-limit-v1\",\"requested\":{requested},\"observed_live_at_refusal\":{observed_live_at_refusal},\"before\":{before},\"after\":{after}}}"
        );
        // Write to the real diagnostic stream without libtest's allocating
        // thread-local output capture on an otherwise allocation-free refusal.
        writeln!(std::io::stderr().lock(), "render_budget_limit={event}")
            .expect("write render budget limit");
        #[cfg(test)]
        TEST_LIMIT_EVENTS.with_borrow_mut(|events| {
            if let Some(events) = events {
                events.push(event.to_string());
            }
        });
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

fn reserve_replacement(
    budget: &ByteBudget,
    required_len: usize,
    current_capacity: usize,
    element_size: usize,
) -> Result<(usize, BudgetCharge), RenderLimit> {
    let unrepresentable = || RenderLimit::new(budget.resource(), usize::MAX, budget.maximum());
    let required_bytes = required_len
        .checked_mul(element_size)
        .ok_or_else(unrepresentable)?;
    let available_bytes = budget.maximum().saturating_sub(budget.live());
    let affordable_capacity = available_bytes / element_size;
    let geometric_capacity = current_capacity.max(1).saturating_mul(2).max(required_len);
    let candidate_capacity = geometric_capacity
        .min(affordable_capacity)
        .max(required_len);
    let candidate_bytes = candidate_capacity.checked_mul(element_size);
    match candidate_bytes {
        Some(bytes) => match budget.reserve(bytes) {
            Ok(charge) => Ok((candidate_capacity, charge)),
            Err(_) if candidate_capacity > required_len => {
                Ok((required_len, budget.reserve(required_bytes)?))
            }
            Err(error) => Err(error),
        },
        None if candidate_capacity > required_len => {
            Ok((required_len, budget.reserve(required_bytes)?))
        }
        None => Err(unrepresentable()),
    }
}

/// Ensure vector capacity while keeping its charged allocation paired with
/// the vector. Scoped growth admits old and replacement capacity together.
pub(crate) fn reserve_vec<T>(
    values: &mut Vec<T>,
    additional: usize,
    charge: &mut Option<BudgetCharge>,
    budget: Option<&ByteBudget>,
) -> Result<(), RenderLimit> {
    let Some(budget) = budget else {
        let Some(required_len) = values.len().checked_add(additional) else {
            values.reserve(additional);
            return Ok(());
        };
        if required_len <= values.capacity() {
            return Ok(());
        }
        let target_capacity = required_len
            .checked_next_power_of_two()
            .unwrap_or(required_len);
        let additional = target_capacity - values.len();
        if values.capacity() == 0 {
            // Keep Vec's initial minimum allocation for small element types.
            values.reserve(additional);
        } else {
            values.reserve_exact(additional);
        }
        return Ok(());
    };

    let unrepresentable = || RenderLimit::new(budget.resource(), usize::MAX, budget.maximum());
    let required_len = values
        .len()
        .checked_add(additional)
        .ok_or_else(unrepresentable)?;
    let element_size = std::mem::size_of::<T>();
    let old_bytes = values
        .capacity()
        .checked_mul(element_size)
        .ok_or_else(unrepresentable)?;

    match charge.as_mut() {
        Some(existing) if !existing.belongs_to(budget) => return Err(unrepresentable()),
        Some(existing) => existing.resize(old_bytes)?,
        None => *charge = Some(budget.reserve(old_bytes)?),
    }

    if required_len <= values.capacity() {
        return Ok(());
    }
    if element_size == 0 {
        values
            .try_reserve_exact(additional)
            .map_err(|_| unrepresentable())?;
        return Ok(());
    }

    let (target_capacity, mut new_charge) =
        reserve_replacement(budget, required_len, values.capacity(), element_size)?;

    let mut replacement = Vec::new();
    replacement
        .try_reserve_exact(target_capacity)
        .map_err(|_| unrepresentable())?;
    if replacement.capacity() < target_capacity {
        return Err(unrepresentable());
    }
    let replacement_bytes = replacement
        .capacity()
        .checked_mul(element_size)
        .ok_or_else(unrepresentable)?;
    new_charge.resize(replacement_bytes)?;

    replacement.append(values);
    let old_values = std::mem::replace(values, replacement);
    drop(old_values);
    let old_charge = charge.replace(new_charge);
    drop(old_charge);
    Ok(())
}

/// Ensure deque capacity while keeping its charged allocation paired with
/// the deque. Scoped growth admits old and replacement capacity together.
pub(crate) fn reserve_deque<T>(
    values: &mut VecDeque<T>,
    additional: usize,
    charge: &mut Option<BudgetCharge>,
    budget: Option<&ByteBudget>,
) -> Result<(), RenderLimit> {
    let Some(budget) = budget else {
        values.reserve(additional);
        return Ok(());
    };

    let unrepresentable = || RenderLimit::new(budget.resource(), usize::MAX, budget.maximum());
    let required_len = values
        .len()
        .checked_add(additional)
        .ok_or_else(unrepresentable)?;
    let element_size = std::mem::size_of::<T>();
    let old_bytes = values
        .capacity()
        .checked_mul(element_size)
        .ok_or_else(unrepresentable)?;

    match charge.as_mut() {
        Some(existing) if !existing.belongs_to(budget) => return Err(unrepresentable()),
        Some(existing) => existing.resize(old_bytes)?,
        None => *charge = Some(budget.reserve(old_bytes)?),
    }

    if required_len <= values.capacity() {
        return Ok(());
    }
    if element_size == 0 {
        values
            .try_reserve_exact(additional)
            .map_err(|_| unrepresentable())?;
        return Ok(());
    }

    let (target_capacity, mut new_charge) =
        reserve_replacement(budget, required_len, values.capacity(), element_size)?;
    let mut replacement = VecDeque::new();
    replacement
        .try_reserve_exact(target_capacity)
        .map_err(|_| unrepresentable())?;
    if replacement.capacity() < target_capacity {
        return Err(unrepresentable());
    }
    let replacement_bytes = replacement
        .capacity()
        .checked_mul(element_size)
        .ok_or_else(unrepresentable)?;
    new_charge.resize(replacement_bytes)?;

    replacement.append(values);
    let old_values = std::mem::replace(values, replacement);
    drop(old_values);
    let old_charge = charge.replace(new_charge);
    drop(old_charge);
    Ok(())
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
    capture: ByteBudget,
    nav_vertices: ByteBudget,
    nav_quads: ByteBudget,
    nav_edges: ByteBudget,
    nav_input: ByteBudget,
    head_models: ByteBudget,
    head_misc: ByteBudget,
    temp_models: ByteBudget,
    shared_models: ByteBudget,
    shared_sprites: ByteBudget,
    vertex: ByteBudget,
    context_cpu: ByteBudget,
    context_gpu: ByteBudget,
}

impl RenderBudget {
    /// Construct process/head budgets only from explicit limits. Activation
    /// requires `scope()` at the configured paint.
    pub fn new(limits: RenderBudgetLimits) -> Self {
        Self {
            capture: ByteBudget::new(RenderResource::Capture, limits.capture),
            nav_vertices: ByteBudget::new(RenderResource::NavVertices, limits.nav_vertices),
            nav_quads: ByteBudget::new(RenderResource::NavQuads, limits.nav_quads),
            nav_edges: ByteBudget::new(RenderResource::NavEdges, limits.nav_edges),
            nav_input: ByteBudget::new(RenderResource::NavInput, limits.nav_input),
            head_models: ByteBudget::new(RenderResource::HeadModels, limits.head_models),
            head_misc: ByteBudget::new(RenderResource::HeadMisc, limits.head_misc),
            temp_models: ByteBudget::new(RenderResource::TempModels, limits.temp_models),
            shared_models: ByteBudget::new(RenderResource::SharedModels, limits.shared_models),
            shared_sprites: ByteBudget::new(RenderResource::SharedSprites, limits.shared_sprites),
            vertex: ByteBudget::new(RenderResource::Vertex, limits.vertex),
            context_cpu: ByteBudget::new(RenderResource::ContextCpu, limits.context_cpu),
            context_gpu: ByteBudget::new(RenderResource::ContextGpu, limits.context_gpu),
        }
    }

    /// Create a head-local view of the configured limits. Process-wide
    /// resources retain shared counters; scene-local resources get fresh
    /// counters with the same explicitly supplied ceilings.
    pub fn for_head(&self) -> Self {
        Self {
            capture: self.capture.clone(),
            nav_vertices: ByteBudget::new(RenderResource::NavVertices, self.nav_vertices.maximum()),
            nav_quads: ByteBudget::new(RenderResource::NavQuads, self.nav_quads.maximum()),
            nav_edges: ByteBudget::new(RenderResource::NavEdges, self.nav_edges.maximum()),
            nav_input: ByteBudget::new(RenderResource::NavInput, self.nav_input.maximum()),
            head_models: ByteBudget::new(RenderResource::HeadModels, self.head_models.maximum()),
            head_misc: ByteBudget::new(RenderResource::HeadMisc, self.head_misc.maximum()),
            temp_models: ByteBudget::new(RenderResource::TempModels, self.temp_models.maximum()),
            shared_models: self.shared_models.clone(),
            shared_sprites: self.shared_sprites.clone(),
            vertex: self.vertex.clone(),
            context_cpu: self.context_cpu.clone(),
            context_gpu: self.context_gpu.clone(),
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
        let budgets = RENDER_BUDGET_RESOURCES.map(|resource| {
            self.for_resource(resource)
                .expect("render budget resource list contains only byte resources")
        });
        let shared_budgets = shared_with.map(|shared| {
            RENDER_BUDGET_RESOURCES.map(|resource| {
                shared
                    .for_resource(resource)
                    .expect("render budget resource list contains only byte resources")
            })
        });
        let mut state_allocation_count = 0;
        let mut shared_state_handle_count = 0;
        for (index, budget) in budgets.iter().enumerate() {
            if shared_budgets.is_some_and(|shared| {
                shared
                    .iter()
                    .any(|candidate| Arc::ptr_eq(&budget.state, &candidate.state))
            }) {
                shared_state_handle_count += 1;
            } else if !budgets[..index]
                .iter()
                .any(|previous| Arc::ptr_eq(&budget.state, &previous.state))
            {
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
        match resource {
            RenderResource::Capture => Some(&self.capture),
            RenderResource::NavVertices => Some(&self.nav_vertices),
            RenderResource::NavQuads => Some(&self.nav_quads),
            RenderResource::NavEdges => Some(&self.nav_edges),
            RenderResource::NavInput => Some(&self.nav_input),
            RenderResource::HeadModels => Some(&self.head_models),
            RenderResource::HeadMisc => Some(&self.head_misc),
            RenderResource::TempModels => Some(&self.temp_models),
            RenderResource::SharedModels => Some(&self.shared_models),
            RenderResource::SharedSprites => Some(&self.shared_sprites),
            RenderResource::Vertex => Some(&self.vertex),
            RenderResource::VertexCoordinates => None,
            RenderResource::ContextCpu => Some(&self.context_cpu),
            RenderResource::ContextGpu => Some(&self.context_gpu),
        }
    }

    #[cfg(feature = "render-diagnostics")]
    pub fn diagnostic_snapshots(&self) -> [RenderBudgetSnapshot; 13] {
        RENDER_BUDGET_RESOURCES.map(|resource| {
            self.for_resource(resource)
                .expect("the enumerated byte resource has a real owner")
                .diagnostic_snapshot()
        })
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
            active
                .borrow()
                .as_ref()
                .and_then(|budget| budget.for_resource(resource).cloned())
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

/// Logical byte-owner totals used by the on-demand reconciliation census.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RenderBytes {
    pub(crate) cpu_surfaces: usize,
    pub(crate) cpu_retained_3d: usize,
    pub(crate) output_pixels: usize,
    pub(crate) capture: usize,
    pub(crate) nav_vertices: usize,
    pub(crate) nav_quads: usize,
    pub(crate) nav_edges: usize,
    pub(crate) nav_input: usize,
    pub(crate) head_models: usize,
    pub(crate) head_misc: usize,
    pub(crate) temp_models: usize,
    pub(crate) shared_models: usize,
    pub(crate) shared_sprites: usize,
    pub(crate) gpu_fixed_textures: usize,
    pub(crate) gpu_fixed_buffers: usize,
    pub(crate) gpu_vertex_live: usize,
    pub(crate) gpu_vertex_retired: usize,
    pub(crate) gpu_nav_target: usize,
    pub(crate) gpu_nav_vertices: usize,
    pub(crate) gpu_retained_present: usize,
    pub(crate) gpu_upload_scratch: usize,
    pub(crate) context_cpu: usize,
    pub(crate) context_gpu: usize,
    pub(crate) scalar_state: usize,
}

impl RenderBytes {
    pub const fn cpu_surfaces(self) -> usize {
        self.cpu_surfaces
    }
    pub const fn cpu_retained_3d(self) -> usize {
        self.cpu_retained_3d
    }
    pub const fn output_pixels(self) -> usize {
        self.output_pixels
    }
    pub const fn capture(self) -> usize {
        self.capture
    }
    pub const fn nav_vertices(self) -> usize {
        self.nav_vertices
    }
    pub const fn nav_quads(self) -> usize {
        self.nav_quads
    }
    pub const fn nav_edges(self) -> usize {
        self.nav_edges
    }
    pub const fn nav_input(self) -> usize {
        self.nav_input
    }
    pub const fn head_models(self) -> usize {
        self.head_models
    }
    pub const fn head_misc(self) -> usize {
        self.head_misc
    }
    pub const fn temp_models(self) -> usize {
        self.temp_models
    }
    pub const fn shared_models(self) -> usize {
        self.shared_models
    }
    pub const fn shared_sprites(self) -> usize {
        self.shared_sprites
    }
    pub const fn gpu_fixed_textures(self) -> usize {
        self.gpu_fixed_textures
    }
    pub const fn gpu_fixed_buffers(self) -> usize {
        self.gpu_fixed_buffers
    }
    /// Process-wide scene vertex storage. Count this snapshot once per process,
    /// like the shared context/store rows, never once per GPU head.
    pub const fn gpu_vertex_live(self) -> usize {
        self.gpu_vertex_live
    }
    pub const fn gpu_vertex_retired(self) -> usize {
        self.gpu_vertex_retired
    }
    pub const fn gpu_nav_target(self) -> usize {
        self.gpu_nav_target
    }
    pub const fn gpu_nav_vertices(self) -> usize {
        self.gpu_nav_vertices
    }
    pub const fn gpu_retained_present(self) -> usize {
        self.gpu_retained_present
    }
    pub const fn gpu_upload_scratch(self) -> usize {
        self.gpu_upload_scratch
    }
    pub const fn context_cpu(self) -> usize {
        self.context_cpu
    }
    pub const fn context_gpu(self) -> usize {
        self.context_gpu
    }
    pub const fn scalar_state(self) -> usize {
        self.scalar_state
    }

    /// Add storage whose lifetime is owned by the slot, not the Renderer:
    /// the CPU image, host nav input and render-backed world allocations.
    pub fn with_host_storage(
        mut self,
        output_pixels: usize,
        nav_input: usize,
        world_storage: usize,
    ) -> Self {
        self.output_pixels = output_pixels;
        self.nav_input = nav_input;
        self.head_misc += world_storage;
        self
    }

    /// Head-owned bytes only. These totals can be summed across heads.
    /// Add one deduplicated process snapshot separately with [`Self::process_total`].
    pub const fn head_total(self) -> usize {
        self.cpu_surfaces
            .saturating_add(self.cpu_retained_3d)
            .saturating_add(self.output_pixels)
            .saturating_add(self.capture)
            .saturating_add(self.nav_vertices)
            .saturating_add(self.nav_quads)
            .saturating_add(self.nav_edges)
            .saturating_add(self.nav_input)
            .saturating_add(self.head_models)
            .saturating_add(self.head_misc)
            .saturating_add(self.temp_models)
            .saturating_add(self.gpu_fixed_textures)
            .saturating_add(self.gpu_fixed_buffers)
            .saturating_add(self.gpu_nav_target)
            .saturating_add(self.gpu_nav_vertices)
            .saturating_add(self.gpu_retained_present)
            .saturating_add(self.gpu_upload_scratch)
            .saturating_add(self.scalar_state)
    }

    /// Shared process bytes, repeated in each head's census for observation.
    /// Count these rows once per process, never once per head.
    pub const fn process_total(self) -> usize {
        self.shared_models
            .saturating_add(self.shared_sprites)
            .saturating_add(self.gpu_vertex_live)
            .saturating_add(self.gpu_vertex_retired)
            .saturating_add(self.context_cpu)
            .saturating_add(self.context_gpu)
    }
}

pub(crate) fn vec_capacity_bytes<T>(values: &Vec<T>) -> usize {
    values.capacity() * std::mem::size_of::<T>()
}

#[cfg(test)]
mod tests {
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
