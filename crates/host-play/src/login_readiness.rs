//! Shared host login-readiness: settle the native welcome modal before
//! ordinary script work.
//!
//! Identity is the client's public `welcome_interface_id` matching its current
//! main modal (274/289) or fullscreen layer (377). The layer id is never guessed.
//! Dismissal uses the native CLOSE_BUTTON path; unrelated bank/trade/quest
//! dialogs are left alone. Scripts stay held until the
//! closed state is observed. Operator Pause/Stop/Logout are not resumed
//! here.

use api::interact::{Driver, Interactions, SendReason, SendResult};
use api::snapshot::GameSnapshot;
use client::client::{Client, MiniMenuAction};
use std::time::{Duration, Instant};

/// Normalize the revision-specific presentation without changing welcome identity.
pub fn observed_welcome_interfaces(client: &Client) -> (i32, i32) {
    let visible = if client.revision().is_377() {
        client.fullscreen_interface_id()
    } else {
        client.main_modal_id
    };
    (client.welcome_interface_id, visible)
}

/// The 377 welcome play graphic is a Close button, not an IF_BUTTON.
pub fn try_close_client_welcome(snapshot: &GameSnapshot, client: &mut Client) -> CloseAttempt {
    if !client.revision().is_377() {
        return try_close_welcome(snapshot, client);
    }
    if !client.ingame {
        return CloseAttempt::Refused(SendReason::NotIngame);
    }
    if client.scene_state != 2 {
        return CloseAttempt::Refused(SendReason::SceneUnavailable);
    }
    let (welcome, visible) = observed_welcome_interfaces(client);
    if !welcome_is_open(welcome, visible) {
        return CloseAttempt::Refused(SendReason::NoModalOpen);
    }
    // Snapshot modal fields cannot represent fullscreen. Use its native Close row.
    client.set_menu(0, MiniMenuAction::CLOSE_BUTTON, 0, 0, 0);
    if Driver::do_action(client, 0) {
        client.note_input_activity();
        CloseAttempt::Sent
    } else {
        CloseAttempt::Refused(SendReason::DriverRejected)
    }
}

/// Native welcome is showing when the LAST_LOGIN_INFO-selected interface
/// is the current main modal.
pub fn welcome_is_open(welcome_interface_id: i32, main_modal_id: i32) -> bool {
    welcome_interface_id != -1 && main_modal_id == welcome_interface_id
}

/// Bound the dismiss loop: a few spaced attempts, then a visible stop.
const MAX_CLOSE_ATTEMPTS: u8 = 3;
const RETRY_TICKS: u64 = 2;
const WELCOME_DISMISS_TIMEOUT: Duration = Duration::from_secs(10);

/// Facts the slot pump already has; no extra snapshot/FlatBuffer field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WelcomeObservation {
    /// Bumped on logout/reconnect so a pending close cannot cross sessions.
    pub session_epoch: u64,
    pub tick: u64,
    /// Monotonic clock sampled once by the host observe frame.
    pub now: Instant,
    pub ingame: bool,
    pub scene_state: i32,
    /// `Client::welcome_interface_id`, not a hardcoded layer.
    pub welcome_interface_id: i32,
    pub main_modal_id: i32,
    /// Close only after `ingame && scene_state == 2` and not on the
    /// session-boundary frame (stale snapshot / producer gate closed).
    pub allow_close: bool,
}

impl WelcomeObservation {
    pub fn welcome_open(self) -> bool {
        welcome_is_open(self.welcome_interface_id, self.main_modal_id)
    }
}

/// Result of one attempted close (the caller owns `Interactions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseAttempt {
    Sent,
    Refused(SendReason),
}

/// Existing supported close: `CLOSE_BUTTON` → `Client::close_modal`.
pub fn try_close_welcome(snapshot: &GameSnapshot, driver: &mut dyn Driver) -> CloseAttempt {
    match Interactions::new(snapshot, driver).close_modal() {
        SendResult::Sent { .. } => CloseAttempt::Sent,
        SendResult::Refused { reason, .. } => CloseAttempt::Refused(reason),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WelcomeAction {
    None,
    Close,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WelcomeStep {
    /// Freeze ordinary script ticks / nav follow until ack or a bounded fail.
    pub hold: bool,
    pub action: WelcomeAction,
    pub failure: Option<String>,
    /// Operator-visible phase line (panel/TUI log), if it changed.
    pub notice: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Open,
    Dismissing,
    Settled,
    Failed,
}

#[derive(Debug, Clone)]
pub struct LoginReadiness {
    session_epoch: u64,
    phase: Phase,
    close_attempts: u8,
    last_close_tick: Option<u64>,
    close_epoch: Option<u64>,
    episode_started: Option<Instant>,
    failure: Option<String>,
    last_notice: Option<String>,
}

impl Default for LoginReadiness {
    fn default() -> Self {
        Self {
            session_epoch: 0,
            phase: Phase::Idle,
            close_attempts: 0,
            last_close_tick: None,
            close_epoch: None,
            episode_started: None,
            failure: None,
            last_notice: None,
        }
    }
}

impl LoginReadiness {
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    pub fn session_epoch(&self) -> u64 {
        self.session_epoch
    }

    pub fn hold(&self) -> bool {
        matches!(self.phase, Phase::Open | Phase::Dismissing | Phase::Failed)
    }

    /// Drop any in-flight close. The next [`Self::step`] sees a new epoch.
    pub fn on_session_boundary(&mut self) {
        let epoch = self.session_epoch.wrapping_add(1);
        *self = Self {
            session_epoch: epoch,
            ..Self::default()
        };
        self.session_epoch = epoch;
    }

    pub fn step(
        &mut self,
        obs: &WelcomeObservation,
        mut attempt: impl FnMut() -> CloseAttempt,
    ) -> WelcomeStep {
        if obs.session_epoch != self.session_epoch {
            let epoch = obs.session_epoch;
            *self = Self {
                session_epoch: epoch,
                ..Self::default()
            };
        }
        if !obs.ingame {
            *self = Self {
                session_epoch: obs.session_epoch,
                ..Self::default()
            };
            return self.emit(false, WelcomeAction::None, None);
        }

        if !obs.welcome_open() {
            return self.settle();
        }
        self.observe_open(obs, &mut attempt)
    }

    /// The welcome is closed: a live episode reports settled once, then rests.
    fn settle(&mut self) -> WelcomeStep {
        if matches!(
            self.phase,
            Phase::Open | Phase::Dismissing | Phase::Failed | Phase::Settled
        ) {
            self.phase = Phase::Settled;
            self.reset_episode();
            return self.emit(
                false,
                WelcomeAction::None,
                Some("welcome: settled".to_string()),
            );
        }
        self.emit(false, WelcomeAction::None, None)
    }

    /// The welcome is open: start an episode if none is live, then try to dismiss it.
    fn observe_open(
        &mut self,
        obs: &WelcomeObservation,
        attempt: &mut impl FnMut() -> CloseAttempt,
    ) -> WelcomeStep {
        // Welcome is the live main modal. Hold script work; never close an
        // unrelated dialog that happens to share a numeric layer.
        if self.phase == Phase::Failed {
            return self.emit(true, WelcomeAction::None, None);
        }
        if self.phase == Phase::Idle || self.phase == Phase::Settled {
            self.phase = Phase::Open;
            self.reset_episode();
        }

        if !obs.allow_close {
            // Scene/session rebuilding is outside the elapsed close window.
            // Keep the attempt count so eligibility flapping cannot bypass
            // the independent MAX_CLOSE_ATTEMPTS bound.
            self.episode_started = None;
            return self.emit(
                true,
                WelcomeAction::None,
                Some(format!(
                    "welcome: waiting to dismiss interface {}",
                    obs.welcome_interface_id
                )),
            );
        }

        let episode_started = self.episode_started.get_or_insert(obs.now);
        if obs.now.saturating_duration_since(*episode_started) >= WELCOME_DISMISS_TIMEOUT {
            return self.fail_with(format!(
                "welcome: dismissal timed out after {}s for interface {}; close it manually or reconnect",
                WELCOME_DISMISS_TIMEOUT.as_secs(),
                obs.welcome_interface_id,
            ));
        }

        let can_try = match self.last_close_tick {
            None => true,
            Some(tick) if obs.tick.wrapping_sub(tick) >= RETRY_TICKS => true,
            Some(_) => false,
        };
        if !can_try {
            return self.emit(true, WelcomeAction::None, None);
        }
        if self.close_attempts >= MAX_CLOSE_ATTEMPTS {
            return self.fail(obs.welcome_interface_id);
        }

        self.forget_stale_close(obs);
        let result = attempt();
        self.record_close(obs, result)
    }

    /// A close queued on a prior epoch is invalid.
    fn forget_stale_close(&mut self, obs: &WelcomeObservation) {
        if self
            .close_epoch
            .is_some_and(|epoch| epoch != obs.session_epoch)
        {
            self.close_attempts = 0;
            self.last_close_tick = None;
            self.close_epoch = None;
        }
    }

    /// Records the result of one close send and returns the step it earns.
    fn record_close(&mut self, obs: &WelcomeObservation, result: CloseAttempt) -> WelcomeStep {
        match result {
            CloseAttempt::Sent => {
                self.close_attempts = self.close_attempts.saturating_add(1);
                self.last_close_tick = Some(obs.tick);
                self.close_epoch = Some(obs.session_epoch);
                self.phase = Phase::Dismissing;
                if self.close_attempts >= MAX_CLOSE_ATTEMPTS {
                    // Last send: wait one more observe for ack before failing.
                    return self.emit(
                        true,
                        WelcomeAction::Close,
                        Some(format!(
                            "welcome: dismissing interface {}",
                            obs.welcome_interface_id
                        )),
                    );
                }
                self.emit(
                    true,
                    WelcomeAction::Close,
                    Some(format!(
                        "welcome: dismissing interface {}",
                        obs.welcome_interface_id
                    )),
                )
            }
            CloseAttempt::Refused(reason) => {
                self.close_attempts = self.close_attempts.saturating_add(1);
                self.last_close_tick = Some(obs.tick);
                self.close_epoch = Some(obs.session_epoch);
                if self.close_attempts >= MAX_CLOSE_ATTEMPTS {
                    self.fail_with(format!(
                        "welcome: close refused ({reason:?}) for interface {} after {} attempts",
                        obs.welcome_interface_id, self.close_attempts
                    ))
                } else {
                    self.emit(
                        true,
                        WelcomeAction::None,
                        Some(format!(
                            "welcome: close refused ({reason:?}) for interface {}",
                            obs.welcome_interface_id
                        )),
                    )
                }
            }
        }
    }

    /// Clears the close bookkeeping of the current welcome episode.
    fn reset_episode(&mut self) {
        self.close_attempts = 0;
        self.last_close_tick = None;
        self.close_epoch = None;
        self.episode_started = None;
        self.failure = None;
    }

    fn fail(&mut self, interface_id: i32) -> WelcomeStep {
        self.fail_with(format!(
            "welcome: close not acknowledged for interface {interface_id} after {MAX_CLOSE_ATTEMPTS} attempts"
        ))
    }

    fn fail_with(&mut self, reason: String) -> WelcomeStep {
        self.phase = Phase::Failed;
        self.failure = Some(reason.clone());
        self.emit(true, WelcomeAction::None, Some(reason))
    }

    fn emit(&mut self, hold: bool, action: WelcomeAction, notice: Option<String>) -> WelcomeStep {
        let notice = match notice {
            Some(line) if self.last_notice.as_deref() != Some(line.as_str()) => {
                self.last_notice = Some(line.clone());
                Some(line)
            }
            _ => None,
        };
        WelcomeStep {
            hold,
            action,
            failure: self.failure.clone(),
            notice,
        }
    }
}
