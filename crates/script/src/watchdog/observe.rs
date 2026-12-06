//! The per-tick observation of [`ProgressWatchdog`]: each tick decides whether
//! the run is healthy, warns, requests an anchor, or restarts it.
use super::*;

impl ProgressWatchdog {
    /// Only the admitted waiter's gameplay clock is suspended. Scheduler
    /// failure and the peer's active-action watchdog remain fully live.
    pub fn observe_with_pair_wait(
        &mut self,
        now: Instant,
        observed: PairObservation,
    ) -> WatchdogAction {
        self.note_pair_wait(now, observed.waiting);
        if self.state == WatchdogState::Idle || self.frozen || !observed.running {
            return WatchdogAction::None;
        }
        if let Some(action) = self.pending_action(now) {
            return action;
        }
        match self.state {
            WatchdogState::Armed => self.armed_action(now, observed.waiting),
            WatchdogState::HeldInFightPen { .. } => self.warn_scheduler_stall(now),
            WatchdogState::SamplingAnchor | WatchdogState::Recovering { .. } => {
                WatchdogAction::None
            }
            WatchdogState::Idle | WatchdogState::RestartPending { .. } => WatchdogAction::None,
        }
    }

    /// Suspends the gameplay clock while the admitted waiter holds the wait.
    fn note_pair_wait(&mut self, now: Instant, waiting: bool) {
        if waiting {
            self.pair_wait_since.get_or_insert(now);
        } else if let Some(since) = self.pair_wait_since.take() {
            if let Some(last) = self.last_gameplay.as_mut() {
                *last += now.saturating_duration_since(since.max(*last));
            }
        }
    }

    /// The observation that takes priority over the state machine: a pending
    /// restart, the owed recovery walk, a hard stall, or the first missing
    /// game-packet warning.
    fn pending_action(&mut self, now: Instant) -> Option<WatchdogAction> {
        if let WatchdogState::RestartPending { reason } = self.state {
            return Some(WatchdogAction::Restart { reason });
        }
        if let WatchdogState::Recovering { anchor, .. } = self.state {
            if std::mem::take(&mut self.rearm_walk) {
                return Some(WatchdogAction::ArmWalk {
                    x: anchor.x,
                    z: anchor.z,
                    level: anchor.level,
                });
            }
        }
        if self.scheduler_elapsed(now) >= HARD_STALL {
            return Some(self.enter_restart(now, RestartReason::Stall));
        }
        if !self.warned_no_game_packets && self.game_packet_elapsed(now) >= SCHEDULER_WARN {
            self.warned_no_game_packets = true;
            return Some(WatchdogAction::WarnNoGamePackets);
        }
        None
    }

    /// An armed run requests an anchor once the gameplay wedge is due, unless
    /// the admitted waiter holds the wait; otherwise it may warn of a stall.
    fn armed_action(&mut self, now: Instant, waiting: bool) -> WatchdogAction {
        if !waiting && self.gameplay_elapsed(now) >= WEDGE && self.cooldown_ok(now) {
            self.state = WatchdogState::SamplingAnchor;
            return WatchdogAction::RequestAnchor;
        }
        self.warn_scheduler_stall(now)
    }
    pub fn observe(&mut self, now: Instant, running: bool) -> WatchdogAction {
        self.observe_with_pair_wait(
            now,
            PairObservation {
                running,
                waiting: false,
            },
        )
    }
}
