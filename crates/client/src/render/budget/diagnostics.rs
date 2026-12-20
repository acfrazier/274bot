use std::fmt;
use std::io::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::LazyLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use super::RenderResource;

static NEXT_DIAGNOSTIC_BUDGET: AtomicUsize = AtomicUsize::new(1);
static NEXT_DIAGNOSTIC_OBSERVATION: AtomicUsize = AtomicUsize::new(1);
static DIAGNOSTIC_CLOCK: LazyLock<(Instant, u128)> = LazyLock::new(|| {
    (
        Instant::now(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    )
});

#[cfg(test)]
thread_local! {
    pub(super) static TEST_LIMIT_EVENTS: std::cell::RefCell<Option<Vec<String>>> =
        const { std::cell::RefCell::new(None) };
}

const RESOURCE_DIAGNOSTIC_NAMES: [&str; 14] = [
    "capture",
    "nav_vertices",
    "nav_quads",
    "nav_edges",
    "nav_input",
    "head_models",
    "head_misc",
    "temp_models",
    "shared_models",
    "shared_sprites",
    "vertex",
    "vertex_coordinates",
    "context_cpu",
    "context_gpu",
];

/// Independent atomic observations of one real budget owner, not an allocation census.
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

impl RenderBudgetSnapshot {
    pub fn emit(self, stage: &'static str, slot: u64, head_generation: u64) {
        writeln!(
            std::io::stderr().lock(),
            "render_budget_sample={{\"schema\":\"render-budget-sample-v1\",\"stage\":\"{stage}\",\"slot\":{slot},\"head_generation\":{head_generation},\"budget\":{self}}}"
        )
        .expect("write render budget sample");
    }
}

impl fmt::Display for RenderBudgetSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let resource = RESOURCE_DIAGNOSTIC_NAMES[self.resource as usize];
        write!(
            f,
            "{{\"budget_id\":{},\"resource\":\"{resource}\",\"live\":{},\"peak\":{},\"maximum\":{},\"limit_actions\":{},\"maximum_failed_request\":{},\"event_order\":{},\"elapsed_ns\":{},\"clock_origin_unix_ns\":{}}}",
            self.budget_id,
            self.live,
            self.peak,
            self.maximum,
            self.limit_actions,
            self.maximum_failed_request,
            self.event_order,
            self.elapsed_ns,
            self.clock_origin_unix_ns,
        )
    }
}

pub const fn diagnostic_static_storage_bytes() -> usize {
    2 * std::mem::size_of::<AtomicUsize>() + std::mem::size_of::<LazyLock<(Instant, u128)>>()
}

pub(super) fn next_budget_id() -> usize {
    NEXT_DIAGNOSTIC_BUDGET
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
            value.checked_add(1)
        })
        .unwrap_or(0)
}

pub(super) fn next_observation_order() -> usize {
    NEXT_DIAGNOSTIC_OBSERVATION
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
            value.checked_add(1)
        })
        .unwrap_or(0)
}

pub(super) fn clock_elapsed_and_origin() -> (u128, u128) {
    let clock = &*DIAGNOSTIC_CLOCK;
    (clock.0.elapsed().as_nanos(), clock.1)
}

pub(super) fn emit_limit_event(
    requested: usize,
    observed_live_at_refusal: usize,
    before: &RenderBudgetSnapshot,
    after: &RenderBudgetSnapshot,
) {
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
