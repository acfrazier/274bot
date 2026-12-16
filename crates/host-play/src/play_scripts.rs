//! Script control for a `Play`: the slot-start admission handles, the
//! Play-side Start/control/observation surfaces and the test-support hooks.
#[cfg(feature = "test-support")]
mod guard_actions;
mod nav_paint;
mod play_admission;
mod play_control;
mod play_observation;
#[cfg(any(test, feature = "test-support"))]
mod play_test_hooks;
mod prepared_config;
mod slot_lifecycle;
mod start_handle;

#[cfg(feature = "test-support")]
pub(crate) use guard_actions::notify_guard_action_for_test;
#[cfg(feature = "test-support")]
pub use guard_actions::{
    register_guard_action_observer_for_test, GuardActionObserver, GuardDrinkAction,
};
pub use nav_paint::ScriptNavPaint;
pub use prepared_config::PreparedScriptConfig;
pub(crate) use slot_lifecycle::retire_script_run_status;
pub use start_handle::ScriptStartHandle;
#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
pub(crate) use start_handle::StartRequest;
