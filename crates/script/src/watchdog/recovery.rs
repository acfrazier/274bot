//! Recovery and fight-pen transitions of [`ProgressWatchdog`]: the anchor a
//! recovery walks back to, deferred recoveries, and walk outcomes.
use super::*;

impl ProgressWatchdog {
    /// Guardian hold (or pause) while a recovery walk is in flight: defer,
    /// do not consume cooldown.
    pub fn on_hold_during_walk(&mut self) -> WatchdogAction {
        if !matches!(self.state, WatchdogState::Recovering { .. }) {
            return WatchdogAction::None;
        }
        self.rearm_walk = false;
        self.state = WatchdogState::Armed;
        WatchdogAction::AbortWalk
    }
    pub fn on_walk_failed(&mut self, now: Instant) -> WatchdogAction {
        if !matches!(self.state, WatchdogState::Recovering { .. }) {
            return WatchdogAction::None;
        }
        self.enter_restart(now, RestartReason::WedgeWalk)
    }
    pub fn on_walk_arrived(&mut self, now: Instant) -> WatchdogAction {
        if !matches!(self.state, WatchdogState::Recovering { .. }) {
            return WatchdogAction::None;
        }
        self.last_recovery = Some(now);
        self.stamp_gameplay(now);
        self.rearm_walk = false;
        self.state = WatchdogState::Armed;
        WatchdogAction::None
    }
    /// Leaving the pen starts a fresh watchdog window and restores the
    /// ordinary gameplay recovery policy.
    pub fn resume_after_fight_pen(&mut self, now: Instant) {
        if self.held_fight_pen_anchor().is_some() {
            self.state = WatchdogState::Armed;
            self.restamp(now);
        }
    }
    pub fn held_fight_pen_anchor(&self) -> Option<Tile> {
        match self.state {
            WatchdogState::HeldInFightPen { anchor } => Some(anchor),
            _ => None,
        }
    }
    /// Hold a Load run's gameplay recovery while its anchor is beyond a
    /// walled Duel Arena fight pen. The script continues to receive ticks.
    pub fn hold_in_fight_pen(&mut self, anchor: Tile) -> WatchdogAction {
        if self.state != WatchdogState::SamplingAnchor || self.frozen {
            return WatchdogAction::None;
        }
        self.rearm_walk = false;
        self.state = WatchdogState::HeldInFightPen { anchor };
        WatchdogAction::HoldInFightPen
    }
    pub fn on_anchor(
        &mut self,
        now: Instant,
        player: Option<Tile>,
        anchor: Option<Tile>,
    ) -> WatchdogAction {
        if self.state != WatchdogState::SamplingAnchor || self.frozen {
            return WatchdogAction::None;
        }
        let Some(anchor) = anchor else {
            return self.enter_restart(now, RestartReason::Wedge);
        };
        let far = player
            .map(|p| p.level != anchor.level || chebyshev_xz(p.xz(), anchor.xz()) > ANCHOR_NEAR)
            .unwrap_or(true);
        if far {
            self.rearm_walk = false;
            self.state = WatchdogState::Recovering {
                anchor,
                started: now,
            };
            WatchdogAction::ArmWalk {
                x: anchor.x,
                z: anchor.z,
                level: anchor.level,
            }
        } else {
            self.enter_restart(now, RestartReason::Wedge)
        }
    }
    /// Operator Pause: the recovery walk stops with the script (the host
    /// ends its route) but is not abandoned. Resume re-enters it with a
    /// fresh walk to the same anchor. Without a live recovery this is
    /// [`Self::abort_owned_recovery`].
    pub fn defer_recovery(&mut self) -> WatchdogAction {
        if let WatchdogState::Recovering { anchor, .. } = self.state {
            self.deferred = Some(anchor);
        }
        self.abort_owned_recovery()
    }
    /// A recovery Resume re-entered still owes its walk ([`Self::observe`]
    /// returns it): the route is idle because it has not been re-armed yet,
    /// not because it failed.
    pub fn rearm_pending(&self) -> bool {
        self.rearm_walk
    }
    /// Drop in-flight recovery without consuming cooldown. AbortWalk when a
    /// recovery walk was live, even if clocks are already frozen.
    pub fn abort_owned_recovery(&mut self) -> WatchdogAction {
        self.rearm_walk = false;
        match self.state {
            WatchdogState::Recovering { .. } => {
                self.state = WatchdogState::Armed;
                WatchdogAction::AbortWalk
            }
            WatchdogState::SamplingAnchor | WatchdogState::RestartPending { .. } => {
                self.state = WatchdogState::Armed;
                WatchdogAction::None
            }
            _ => WatchdogAction::None,
        }
    }
}
