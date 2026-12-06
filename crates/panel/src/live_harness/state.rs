//! Headed harness state: the per-watch state structs and the bounded soak
//! capture state machine shared by the script watch.

use std::time::Instant;

/// Headed `null_raster` harness state. `started` is the 120s login clock.
pub(in crate::app) struct LiveNull {
    pub(super) started: Instant,
    pub(super) saw_scene2: bool,
    pub(super) passed: bool,
}

/// Headed `stress50` / `stress50_full` harness. `started` is the 600s
/// login clock. `name` is the `--live` token used in PASS/FAIL lines.
pub(in crate::app) struct LiveStress {
    pub(super) started: Instant,
    pub(super) last_announced: u8,
    pub(super) passed: bool,
    pub(super) name: &'static str,
    pub(super) host: String,
    pub(super) port: u16,
}

/// Headed `script_<name>` watch. The shared `ScenarioRunner` lives on the
/// `Session` (the slot thread ticks it); this struct only mirrors the
/// last-reported step for progress lines and latches the terminal state.
/// PASS → the caller exits 0; FAIL → exit 1. A terminal shot holds either
/// exit until the capture writes (or [`TERMINAL_SHOT_DRAIN`] lapses).
/// `BUDGET_S` soak: print PASS but do not latch `passed` until the budget
/// elapses, so the window stays up.
pub(in crate::app) struct LiveScript {
    pub(super) name: String,
    pub(super) passed: bool,
    pub(super) failed: Option<String>,
    pub(super) last_step: Option<(usize, usize)>,
    /// Terminal-shot drain: the instant the runner first reported a
    /// terminal status while a shot was armed. The watch keeps pumping
    /// (returning `None`) until the shot writes or [`TERMINAL_SHOT_DRAIN`]
    /// lapses, so the screenshot lands before the process exits.
    pub(super) drain_started: Option<Instant>,
    /// `BUDGET_S` set: keep the window after proof PASS until `soak_until`.
    pub(super) soak: bool,
    pub(super) soak_until: Option<Instant>,
    pub(super) announced_pass: bool,
    /// A native-core terminal decision has issued its one current capture.
    /// This prevents the write frame from re-arming the same label again.
    pub(super) native_failure_capture_requested: bool,
    /// Headed clean-stop recapture has issued its one post-Idle request.
    /// Later frames must observe Requested → Written without re-enqueueing.
    pub(super) clean_stop_capture_requested: bool,
    /// Separate wall-clock ceiling when scenario PASS arrives before the
    /// full shared core qualifies. `None` for every ordinary panel run.
    pub(super) core_deadline: Option<Instant>,
    /// Bounded post-PASS evidence. Soak runs take one fresh checkpoint after
    /// the initial proof and one final readback at the budget deadline.
    pub(super) soak_capture: SoakCapture,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SoakCapture {
    NotNeeded,
    PostPass {
        label: String,
        started: Option<Instant>,
    },
    WaitingForFinal,
    Final {
        label: String,
        started: Option<Instant>,
    },
    Complete,
}

pub(super) const SOAK_POSTPASS_SUFFIX: &str = "-postpass";
pub(super) const SOAK_FINAL_SUFFIX: &str = "-soak-final";
