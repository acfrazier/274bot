#[path = "play_slots/catalog.rs"]
mod catalog;
#[path = "play_slots/frame.rs"]
mod frame;
#[path = "play_slots/frame_facts.rs"]
mod frame_facts;
#[path = "play_slots/handshake.rs"]
mod handshake;
#[path = "play_slots/lifecycle.rs"]
mod lifecycle;
#[path = "play_slots/observe_ctx.rs"]
mod observe_ctx;
#[path = "play_slots/random.rs"]
mod random;
#[path = "play_slots/runner.rs"]
mod runner;
#[path = "play_slots/session.rs"]
mod session;
#[path = "play_slots/status_row.rs"]
mod status_row;
#[path = "play_slots/title.rs"]
mod title;
#[path = "play_slots/worker.rs"]
mod worker;

pub use frame::SlotFrameInput;

#[cfg(any(test, feature = "test-support"))]
pub(crate) use frame::PostFrameObserver;
pub(crate) use frame::SlotFrame;
