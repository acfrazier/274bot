//! Runner state vocabulary: the pollable status and the private phase,
//! terminal-outcome, and cleanup state the runner machine moves through.
use std::time::Instant;

/// The runner's pollable status (the UI and the headless test read it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunnerStatus {
    /// Waiting for `ingame && scene_state == 2` on a mainland build base.
    Seeding,
    /// Executing run step `step` of `total` (or proving when
    /// `step == total`).
    Running { step: usize, total: usize },
    /// A terminal outcome is decided but owned retirement (Stop, cleanup,
    /// logout or receipt output) is still in progress. Never a pass: a
    /// caller reports PASS only on [`RunnerStatus::Passed`].
    Retiring,
    /// The proof predicate held; evidence recorded.
    Passed,
    /// A step, proof, or the deadline failed; evidence recorded.
    Failed(String),
}

pub(super) enum Phase {
    Seeding,
    Running,
    Proving,
    /// The PASS candidate held. The next observation joins any planned Stop
    /// still settling and takes the last look before PASS is published.
    Retiring,
    Cleaning,
    Done,
}

pub(super) enum TerminalOutcome {
    Pass,
    Fail(String),
    Unavailable(String),
    Invalid(String),
}

pub(super) struct TerminalCleanup {
    pub(super) speed_ms: u32,
    pub(super) baseline: Option<i32>,
    pub(super) started: Instant,
    pub(super) outcome: TerminalOutcome,
}
