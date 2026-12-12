//! Per-slot rendering over the process render-head registry and shared budget.
//!
//! A drawing slot attaches a [`crate::render::HeadLease`] carrying
//! `(SlotKey, HeadGeneration)` and retires it on draw-off, backend changes, or
//! slot exit. Reattach preserves the `Client` and connection. Each attached
//! head renders its own scene directly (`SceneAdmission::Standalone` on GPU or
//! clean retained scene on CPU) and publishes frames into its slot's
//! identity-checked [`crate::FrameBuf`].

mod head;
mod process;
#[cfg(feature = "render-test-hooks")]
pub mod test_hooks;

#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
pub use head::HeadDrawStats;
pub use head::SlotRender;
pub use process::with_process_render_budget;

pub(crate) use head::{detach, Head, HeadBuild};
pub(crate) use process::slot_budget_scope;
