//! Per-slot production fair rendering over one process render service.
//!
//! A drawing slot attaches a [`crate::render::HeadLease`] carrying
//! `(SlotKey, head_generation)` and retires it on draw-off, backend changes
//! or slot exit. Reattach preserves the Client and connection. GPU scene
//! admission never waits for another head: Busy paints reuse the retained
//! scene and continue overlays. CPU heads own their clean retained scene
//! without reserving the GPU workspace. The independent pump expires
//! unconsumed grants and reports consumed overruns without reclaiming a
//! workspace that is still in use.
//!
//! A head publishes frames only into its slot's output mailbox while it is
//! that mailbox's attached head ([`crate::FrameBuf`] checks the identity),
//! and a GPU head publishes its retained scene only through its live frame
//! lease.

mod fair;
mod head;
mod process;
mod stats;
mod wake;

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
pub use fair::calibration_configured;
#[cfg(feature = "render-test-hooks")]
pub use fair::test_hooks;
pub use fair::with_process_render_budget;
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
pub use fair::{
    configure_calibration, configure_calibration_limits, CalibrationConfig, DueOpportunity,
    GrantLatency, HeadFairStats,
};

pub use head::SlotRender;
pub use process::{
    acknowledge_fault, pump, workspace_stats, RENDER_GRANT_TTL, RENDER_SCENE_QUANTUM,
};
pub use stats::WorkspaceStats;

pub(crate) use head::{detach, Head, HeadBuild};
pub(crate) use process::slot_budget_scope;
