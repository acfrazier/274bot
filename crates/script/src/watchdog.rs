//! Progress watchdog shared by Load isolates and compiled cards: scheduler,
//! game-input and gameplay clocks, freeze, and fenced plane-aware recovery.
//! Host `Instant` is the only clock; scripts never stamp policy.

use std::time::{Duration, Instant};
mod observe;
mod progress;
mod recovery;

/// Warning window for local scheduler stalls and silent game-packet input.
pub const SCHEDULER_WARN: Duration = Duration::from_secs(10);
/// Hard scheduler stall: recreate the isolate.
pub const HARD_STALL: Duration = Duration::from_secs(15 * 60);
/// Gameplay wedge: sample recoveryAnchor / walk / restart.
pub const WEDGE: Duration = Duration::from_secs(10 * 60);
/// Minimum gap between completed recovery attempts.
pub const RECOVERY_COOLDOWN: Duration = Duration::from_secs(15 * 60);
/// Chebyshev xz distance treated as "near anchor" (no walk).
pub const ANCHOR_NEAR: i32 = 8;
/// Native walk-near radius (one attempt, no teleports).
pub const WALK_RADIUS: i32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tile {
    pub x: i32,
    pub z: i32,
    pub level: i32,
}

impl Tile {
    pub fn xz(self) -> (i32, i32) {
        (self.x, self.z)
    }
}

/// One tick's liveness facts for the progress watchdog: whether the script is
/// running, and whether the admitted pair waiter is waiting on its peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairObservation {
    pub running: bool,
    pub waiting: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartReason {
    Stall,
    Wedge,
    WedgeWalk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchdogState {
    Idle,
    Armed,
    SamplingAnchor,
    Recovering { anchor: Tile, started: Instant },
    HeldInFightPen { anchor: Tile },
    RestartPending { reason: RestartReason },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchdogAction {
    None,
    WarnHungLoop,
    WarnNoGamePackets,
    HoldInFightPen,
    RequestAnchor,
    ArmWalk { x: i32, z: i32, level: i32 },
    AbortWalk,
    Restart { reason: RestartReason },
}

/// Skill slots in the client's stat table.
pub const SKILL_SLOTS: usize = 25;

/// What the Fleet window shows about one run: how long it has run, how long
/// since gameplay last progressed, and the levels gained since Start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptProgress {
    pub running_for: Duration,
    /// Time since the watchdog's gameplay clock last moved (tile change, XP
    /// gain, script progress note). `None` while the clock is frozen (Pause,
    /// not in game) and while no run is armed.
    pub idle_for: Option<Duration>,
    /// Levels gained per skill slot since the run's first in-game
    /// observation.
    pub gained: [u8; SKILL_SLOTS],
}

impl ScriptProgress {
    /// Total levels gained across every skill.
    pub fn levels_gained(&self) -> u32 {
        self.gained.iter().map(|g| u32::from(*g)).sum()
    }
}

/// The per-run copy of the levels taken at Start. Allocated by a fresh
/// Start only (a stopped or never-started slot holds none) and kept across
/// relogs and watchdog restarts within the run.
#[derive(Debug)]
struct RunProgress {
    started: Instant,
    baseline: [u8; SKILL_SLOTS],
    latest: [u8; SKILL_SLOTS],
    /// The baseline is copied from the first in-game observation, not from
    /// the pre-login all-zero table.
    seen: bool,
}

#[derive(Debug)]
pub struct ProgressWatchdog {
    state: WatchdogState,
    last_scheduler: Option<Instant>,
    scheduler_warn_from: Option<Instant>,
    last_game_packet_tick: Option<Instant>,
    last_gameplay: Option<Instant>,
    pair_wait_since: Option<Instant>,
    last_recovery: Option<Instant>,
    last_tile: Option<Tile>,
    last_xp: Vec<i32>,
    wait_inflight: u32,
    warned: bool,
    warned_no_game_packets: bool,
    frozen: bool,
    /// The recovery an operator Pause interrupted: re-armed on Resume
    /// instead of waiting out a fresh [`WEDGE`] ([`Self::defer_recovery`]).
    deferred: Option<Tile>,
    /// The re-armed recovery's walk is owed on the next [`Self::observe`].
    rearm_walk: bool,
    /// Present while a run is armed; see [`RunProgress`].
    progress: Option<Box<RunProgress>>,
}

impl Default for ProgressWatchdog {
    fn default() -> Self {
        Self::new()
    }
}

impl ProgressWatchdog {
    pub fn new() -> Self {
        Self {
            state: WatchdogState::Idle,
            last_scheduler: None,
            scheduler_warn_from: None,
            last_game_packet_tick: None,
            last_gameplay: None,
            pair_wait_since: None,
            last_recovery: None,
            last_tile: None,
            last_xp: Vec::new(),
            wait_inflight: 0,
            warned: false,
            warned_no_game_packets: false,
            frozen: false,
            deferred: None,
            rearm_walk: false,
            progress: None,
        }
    }

    pub fn state(&self) -> WatchdogState {
        self.state
    }

    pub fn last_recovery(&self) -> Option<Instant> {
        self.last_recovery
    }

    pub fn recovering_anchor(&self) -> Option<Tile> {
        match self.state {
            WatchdogState::Recovering { anchor, .. } => Some(anchor),
            _ => None,
        }
    }

    /// Host-owned recovery is live: suspend ordinary script action
    /// dispatch/continuation. Distinct from guardian hold.
    pub fn holds_script_actions(&self) -> bool {
        matches!(
            self.state,
            WatchdogState::SamplingAnchor
                | WatchdogState::Recovering { .. }
                | WatchdogState::RestartPending { .. }
        )
    }

    pub fn wait_active(&self) -> bool {
        self.wait_inflight > 0
    }

    /// Test-only count used to compare held-fold and direct event ordering.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn wait_inflight(&self) -> u32 {
        self.wait_inflight
    }

    pub fn frozen(&self) -> bool {
        self.frozen
    }

    /// [`WatchdogAction::WarnNoGamePackets`] fired and no game packet has
    /// arrived since: the server is quiet, not the local scheduler.
    pub fn no_game_packets(&self) -> bool {
        self.warned_no_game_packets
    }

    /// Fresh Load start: both clocks now, cooldown history cleared.
    pub fn arm_fresh(&mut self, now: Instant) {
        self.deferred = None;
        self.rearm_walk = false;
        self.state = WatchdogState::Armed;
        self.last_scheduler = Some(now);
        self.scheduler_warn_from = Some(now);
        self.last_game_packet_tick = Some(now);
        self.last_gameplay = Some(now);
        self.pair_wait_since = None;
        self.progress = Some(Box::new(RunProgress {
            started: now,
            baseline: [0; SKILL_SLOTS],
            latest: [0; SKILL_SLOTS],
            seen: false,
        }));
        self.last_recovery = None;
        self.last_tile = None;
        self.last_xp.clear();
        self.wait_inflight = 0;
        self.warned = false;
        self.warned_no_game_packets = false;
        self.frozen = false;
    }

    /// Isolate recreated after a completed watchdog restart: clocks now,
    /// cooldown history kept.
    pub fn arm_after_restart(&mut self, now: Instant) {
        self.deferred = None;
        self.rearm_walk = false;
        self.state = WatchdogState::Armed;
        self.last_scheduler = Some(now);
        self.scheduler_warn_from = Some(now);
        self.last_game_packet_tick = Some(now);
        self.last_gameplay = Some(now);
        self.pair_wait_since = None;
        self.last_tile = None;
        self.last_xp.clear();
        self.wait_inflight = 0;
        self.warned = false;
        self.warned_no_game_packets = false;
        self.frozen = false;
    }

    /// Operator Stop / new manual Start / Drop: Idle and forget cooldown.
    pub fn cancel_clear(&mut self) {
        *self = Self::new();
    }

    /// Session reset / generation bump: drop in-flight recovery, restamp,
    /// keep cooldown history. Returns AbortWalk when a recovery walk was live.
    pub fn on_session_reset(&mut self, now: Instant) -> WatchdogAction {
        self.deferred = None;
        self.rearm_walk = false;
        let abort = matches!(self.state, WatchdogState::Recovering { .. });
        self.state = match self.state {
            WatchdogState::Idle => WatchdogState::Idle,
            WatchdogState::HeldInFightPen { anchor } => WatchdogState::HeldInFightPen { anchor },
            _ => WatchdogState::Armed,
        };
        self.wait_inflight = 0;
        self.pair_wait_since = None;
        self.warned = false;
        if self.state != WatchdogState::Idle {
            self.restamp(now);
        }
        if abort {
            WatchdogAction::AbortWalk
        } else {
            WatchdogAction::None
        }
    }

    pub fn set_frozen(&mut self, frozen: bool, now: Instant) -> WatchdogAction {
        if frozen == self.frozen {
            return WatchdogAction::None;
        }
        if frozen {
            self.frozen = true;
            let abort = matches!(self.state, WatchdogState::Recovering { .. });
            if matches!(
                self.state,
                WatchdogState::Recovering { .. } | WatchdogState::SamplingAnchor
            ) {
                self.state = WatchdogState::Armed;
            }
            if abort {
                WatchdogAction::AbortWalk
            } else {
                WatchdogAction::None
            }
        } else {
            self.frozen = false;
            self.warned = false;
            if self.state != WatchdogState::Idle {
                self.restamp(now);
            }
            if let Some(anchor) = self.deferred.take() {
                if self.state == WatchdogState::Armed {
                    self.state = WatchdogState::Recovering {
                        anchor,
                        started: now,
                    };
                    self.rearm_walk = true;
                }
            }
            WatchdogAction::None
        }
    }

    pub fn stamp_scheduler(&mut self, now: Instant) {
        if self.state == WatchdogState::Idle {
            return;
        }
        self.last_scheduler = Some(now);
        self.scheduler_warn_from = Some(now);
        self.warned = false;
    }

    /// Record a fresh server `PLAYER_INFO` tick. After a quiet interval, give
    /// the local scheduler a fresh warning window without changing the
    /// hard-stall clock.
    pub fn stamp_game_packet_tick(&mut self, now: Instant) {
        if self.state == WatchdogState::Idle {
            return;
        }
        if self.game_packet_elapsed(now) >= SCHEDULER_WARN {
            self.scheduler_warn_from = Some(now);
            self.warned = false;
        }
        self.last_game_packet_tick = Some(now);
        self.warned_no_game_packets = false;
    }

    /// Refresh freshness only for actual server packets. This timestamp does
    /// not spend a semantic tick budget or reconstruct batched states.
    pub fn observe_tick_health(
        &mut self,
        receipt: &api::tick_health::TickHealthReceipt,
        now: Instant,
    ) {
        if receipt.packet_delta != 0 {
            self.stamp_game_packet_tick(now);
        }
    }

    pub fn stamp_gameplay(&mut self, now: Instant) {
        if self.state == WatchdogState::Idle {
            return;
        }
        self.last_gameplay = Some(now);
    }

    pub(crate) fn gameplay_stamp(&self) -> Option<Instant> {
        self.last_gameplay
    }

    pub fn stamp_note_progress(&mut self, now: Instant) {
        self.stamp_scheduler(now);
        self.stamp_gameplay(now);
    }

    pub fn on_wait_enqueued(&mut self, now: Instant) {
        self.wait_inflight = self.wait_inflight.saturating_add(1);
        self.stamp_scheduler(now);
    }

    pub fn on_wait_settled(&mut self, now: Instant) {
        self.wait_inflight = self.wait_inflight.saturating_sub(1);
        self.stamp_scheduler(now);
    }

    pub fn on_tile(&mut self, now: Instant, tile: Tile) -> WatchdogAction {
        if self.state == WatchdogState::Idle {
            self.last_tile = Some(tile);
            return WatchdogAction::None;
        }
        if self.last_tile != Some(tile) {
            self.last_tile = Some(tile);
            self.stamp_gameplay(now);
        }
        if let WatchdogState::Recovering { anchor, .. } = self.state {
            if tile.level == anchor.level && chebyshev_xz(tile.xz(), anchor.xz()) <= WALK_RADIUS {
                return self.on_walk_arrived(now);
            }
        }
        WatchdogAction::None
    }

    /// Restart was actually applied (isolate recreated). Consumes cooldown.
    pub fn on_restart_applied(&mut self, now: Instant) {
        self.last_recovery = Some(now);
        self.arm_after_restart(now);
    }

    fn enter_restart(&mut self, _now: Instant, reason: RestartReason) -> WatchdogAction {
        self.rearm_walk = false;
        self.state = WatchdogState::RestartPending { reason };
        WatchdogAction::Restart { reason }
    }

    fn restamp(&mut self, now: Instant) {
        self.last_scheduler = Some(now);
        self.scheduler_warn_from = Some(now);
        self.last_game_packet_tick = Some(now);
        self.last_gameplay = Some(now);
        self.warned = false;
        self.warned_no_game_packets = false;
    }

    fn scheduler_elapsed(&self, now: Instant) -> Duration {
        self.last_scheduler
            .map(|t| now.saturating_duration_since(t))
            .unwrap_or(Duration::ZERO)
    }

    fn scheduler_warning_elapsed(&self, now: Instant) -> Duration {
        self.scheduler_warn_from
            .map(|t| now.saturating_duration_since(t))
            .unwrap_or(Duration::ZERO)
    }

    fn gameplay_elapsed(&self, now: Instant) -> Duration {
        self.last_gameplay
            .map(|t| now.saturating_duration_since(t))
            .unwrap_or(Duration::ZERO)
    }

    fn game_packet_elapsed(&self, now: Instant) -> Duration {
        self.last_game_packet_tick
            .map(|t| now.saturating_duration_since(t))
            .unwrap_or(Duration::ZERO)
    }

    fn warn_scheduler_stall(&mut self, now: Instant) -> WatchdogAction {
        if !self.wait_active()
            && !self.warned
            && self.game_packet_elapsed(now) < SCHEDULER_WARN
            && self.scheduler_warning_elapsed(now) >= SCHEDULER_WARN
        {
            self.warned = true;
            WatchdogAction::WarnHungLoop
        } else {
            WatchdogAction::None
        }
    }

    fn cooldown_ok(&self, now: Instant) -> bool {
        match self.last_recovery {
            None => true,
            Some(t) => now.saturating_duration_since(t) >= RECOVERY_COOLDOWN,
        }
    }
}

pub fn chebyshev_xz(a: (i32, i32), b: (i32, i32)) -> i32 {
    api::snapshot::WorldTile::new(a.0, a.1, 0)
        .chebyshev_xz(api::snapshot::WorldTile::new(b.0, b.1, 0))
}
