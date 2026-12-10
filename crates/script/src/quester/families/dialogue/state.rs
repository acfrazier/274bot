//! Dialogue phase, surface and wait-bound state.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::quester::families) enum Surface {
    Unselected,
    Chat,
    Main,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::quester::families) enum ChatTransitionAck {
    Accepted,
    Pending,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::quester::families) enum Phase {
    Approach,
    /// Waiting for the router's route length before the walk starts, or for the
    /// tick on which a fresh plan follows a walk failure.
    Plan,
    Open,
    Drive,
    WaitContinueAck,
    WaitContinueTick,
    WaitChoiceAck,
    WaitChoiceTicks,
    WaitMainForwardAck,
    WaitMainForwardTick,
    WaitMainCloseAck,
    WaitMainCloseTick,
    WaitGap,
    /// Waiting for an in-flight tabs-hidden travel/cutscene main modal (`sail.rs2:5-26`) to close.
    WaitCutscene,
    Failed,
}

impl Phase {
    /// Wait for this dialogue's own send: the Talk's first or continuation page, a Continue or
    /// choice acknowledgement, a Main forward or close, or the end gap. The host holds auto-run
    /// meanwhile; the approach and an open page wait for none of these.
    pub(super) fn awaits_page(self) -> bool {
        matches!(
            self,
            Phase::Open
                | Phase::WaitContinueAck
                | Phase::WaitChoiceAck
                | Phase::WaitMainForwardAck
                | Phase::WaitMainCloseAck
                | Phase::WaitGap
                | Phase::WaitCutscene
        )
    }
}

/// The deadline of the current page wait, as this machine checks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::quester::families) enum WaitBound {
    /// The host has not accepted the Talk, so its page budget has not begun.
    AwaitingDispatch,
    /// Open, Continue acknowledgement and end-gap waits use observed ticks.
    Tick(u64),
    /// Choice and Main acknowledgements use the owner's active clock
    /// (`now >= self.deadline_ms`).
    ActiveMs(u64),
}

impl WaitBound {
    /// Bound in this machine's own clock (`ActiveMs` against `cx.active_now()`), so a paused
    /// machine's bound is not spent.
    pub(super) fn deadline(self) -> WaitDeadline {
        match self {
            WaitBound::AwaitingDispatch => WaitDeadline::AwaitingDispatch,
            WaitBound::Tick(tick) => WaitDeadline::Tick(tick),
            WaitBound::ActiveMs(ms) => WaitDeadline::Active(std::time::Duration::from_millis(ms)),
        }
    }
}
