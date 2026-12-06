//! The one process render service, its pump, and the GPU scene counters.

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use api::host_log;
use api::hostlog::{Category, Level};
use api::identity::Deadline;

use crate::render::{RenderError, RenderPumpLease, RenderService};

use super::fair;
use super::stats::{WorkspaceCounters, WorkspaceStats};

/// Maximum lifetime of an unconsumed GPU scene grant.
pub const RENDER_GRANT_TTL: Duration = Duration::from_millis(100);

/// Maximum consumed scene duration before the pump reports an overrun.
pub const RENDER_SCENE_QUANTUM: Duration = Duration::from_millis(1000);

/// The one process service, its independent pump registration and the
/// counters of its GPU scene submissions.
pub(in crate::render_head) struct ProcessRender {
    pub(in crate::render_head) service: RenderService,
    pub(in crate::render_head) pump: RenderPumpLease,
    pub(in crate::render_head) counters: WorkspaceCounters,
}

/// The process service, independent pump and GPU scene-submission counters.
fn build_process_render() -> ProcessRender {
    let config = fair::initialize();
    client::render::backend::gpu::set_scene_admission_hook(fair::admission);
    client::render::backend::cpu::set_cpu_host_overlay_hook(fair::host_active);
    client::render::backend::gpu::set_scene_workspace_hook(super::head::scene_workspace);
    let service =
        RenderService::new(config.grant_ttl).expect("the grant lifetime is positive and finite");
    service
        .set_consumed_quantum(config.scene_quantum)
        .expect("the scene quantum is positive and finite");
    let pump = service
        .register_pump()
        .expect("a new service registers its one pump");
    ProcessRender {
        service,
        pump,
        counters: WorkspaceCounters::default(),
    }
}

pub(in crate::render_head) static PROCESS: LazyLock<ProcessRender> =
    LazyLock::new(build_process_render);

/// Run the process render pump at `now` and return its next deadline. The
/// headed composition calls it from its own loop (the panel window), so a
/// grant whose head stopped consuming expires at its deadline even when no
/// slot asks for a frame.
pub fn pump(now: Instant) -> Option<Deadline> {
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    {
        let entered_at = Instant::now();
        PROCESS.counters.record_pump(entered_at);
    }
    match PROCESS.service.pump(&PROCESS.pump, now) {
        Ok(deadline) => fair::heartbeat(now, deadline),
        Err(error) => {
            host_log!(Category::Lifecycle, Level::Warn, "render pump: {error}");
            None
        }
    }
}

/// What GPU scene submissions in this process have cost in workspace
/// admission so far: the evidence for the wrap's retained wait.
pub fn workspace_stats() -> WorkspaceStats {
    let mut stats = PROCESS.counters.stats();
    stats.faults = PROCESS.service.fault_stats();
    stats
}

/// Acknowledge an incident without clearing its totals or live ownership.
pub fn acknowledge_fault(sequence: u64) -> Result<(), RenderError> {
    PROCESS.service.acknowledge_fault(sequence)
}

pub(crate) fn slot_budget_scope(
    head: Option<&super::head::Head>,
) -> Option<client::render::budget::RenderBudgetScope> {
    LazyLock::force(&PROCESS);
    head.and_then(super::head::Head::budget_scope)
        .or_else(fair::process_budget_scope)
}
