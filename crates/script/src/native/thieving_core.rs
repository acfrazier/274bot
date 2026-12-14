use std::time::Duration;

pub const PICKPOCKET: &str = "Pickpocket";
pub const STEAL_FROM: &str = "Steal-from";

pub fn level_ready(effective: Option<i32>, required: i32) -> Option<bool> {
    effective.map(|level| level >= required)
}

const ATTEMPT_WINDOW: Duration = Duration::from_millis(2_500);
const RETRY_GAP: Duration = Duration::from_millis(600);
// `289/content/scripts/skill_thieving/scripts/thieving.rs2:48-50` sets
// `%stunned` from `map_clock`; `289/content/scripts/skill_thieving/scripts/pickpocketing/pickpocket.rs2:130-131`
// blocks while it is greater than `map_clock`. Standard 289 targets use 8
// ticks (`289/content/scripts/skill_thieving/configs/pickpocking/pickpocket.dbrow:10-172`);
// Hero uses 10 (`:145-146`). The 377 rows use 8 for ordinary targets
// (`377/content/scripts/skill_thieving/configs/pickpocking/pickpocket.dbrow:22-173`)
// and 10 for Hero (`:190-191`); beta/master farmer use 8 (`beta.dbrow:18`,
// `master_farmer.dbrow:11`).
pub(crate) const STANDARD_STUN_TICKS: u64 = 8;
pub(crate) const HERO_STUN_TICKS: u64 = 10;
const RECEIPT_DEADLINE: Duration = Duration::from_millis(2_500);

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ChatEvidence {
    pub response: bool,
    pub failure: bool,
    pub stunned: bool,
    pub level_refusal: bool,
    pub through_sequence: i32,
}

impl ChatEvidence {
    pub(crate) fn observe(&mut self, action: &str, text: &str, sequence: i32) {
        self.through_sequence = self.through_sequence.max(sequence);
        if contains_ascii(text, "attempt to pick")
            || contains_ascii(text, "attempt to steal")
            || contains_ascii(text, "can't reach")
            || contains_ascii(text, "cannot reach")
        {
            return;
        }
        if contains_ascii(text, "stunned") {
            self.stunned = true;
            return;
        }
        if contains_ascii(text, "need to be at level") || contains_ascii(text, "need to be a level")
        {
            self.level_refusal = true;
            self.failure = true;
            return;
        }
        if contains_ascii(text, "fail")
            || contains_ascii(text, "cannot")
            || contains_ascii(text, "can't")
        {
            self.failure = true;
            return;
        }
        let pickpocket = action.eq_ignore_ascii_case(PICKPOCKET)
            && (contains_ascii(text, "you pick the")
                || contains_ascii(text, "you steal")
                || contains_ascii(text, "you find"));
        let steal = action.eq_ignore_ascii_case(STEAL_FROM) && contains_ascii(text, "you steal");
        self.response |= pickpocket || steal;
    }
}

fn contains_ascii(text: &str, needle: &str) -> bool {
    text.as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Observation {
    /// Observed game tick from PLAYER_INFO; independent of host wall-clock time.
    pub tick: u64,
    /// Content tick duration for the target responsible for a stun.
    pub stun_ticks: u64,
    pub effective_thieving: Option<i32>,
    pub required_level: Option<i32>,
    pub experience: Option<i32>,
    pub inventory_used: Option<i32>,
    pub target_count: Option<i32>,
    pub inventory_ready: bool,
    pub chat: ChatEvidence,
    pub chat_dialog_open: bool,
    pub chat_dialog_fingerprint: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    InvalidConfiguration,
    Level,
    Deadline,
    Attempts,
    DispatchRejected,
    ReceiptTimeout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    Wait,
    Dispatch,
    Complete { held: i32 },
    AttemptResolved,
    AttemptFailed,
    AttemptTimedOut,
    Stunned,
    Dialogue,
    Failed(Failure),
}

#[derive(Clone, Copy)]
struct Attempt {
    started: Duration,
    request_id: Option<u64>,
    accepted: Option<bool>,
    before_experience: Option<i32>,
    before_inventory_used: Option<i32>,
    before_target_count: Option<i32>,
    before_chat_dialog_open: bool,
    before_chat_dialog_fingerprint: Option<u64>,
    failure_observed: bool,
}

#[derive(Clone, Copy)]
struct StunLock {
    started_at_tick: u64,
    eligible_at_tick: u64,
}

pub(crate) struct ThieveCore {
    goal_qty: Option<i32>,
    attempts_left: Option<u8>,
    require_receipt: bool,
    deadline_window: Duration,
    deadline: Duration,
    next_attempt: Duration,
    stun_lock: Option<StunLock>,
    pending: Option<Attempt>,
    chat_since: i32,
}

impl ThieveCore {
    pub(crate) fn new(
        now: Duration,
        deadline_after: Duration,
        goal_qty: Option<i32>,
        max_attempts: Option<u8>,
        require_receipt: bool,
        chat_since: i32,
    ) -> Result<Self, Failure> {
        if deadline_after.is_zero()
            || goal_qty.is_some_and(|qty| qty < 0)
            || max_attempts == Some(0)
        {
            return Err(Failure::InvalidConfiguration);
        }
        Ok(Self {
            goal_qty,
            attempts_left: max_attempts,
            require_receipt,
            deadline_window: deadline_after,
            deadline: now.saturating_add(deadline_after),
            next_attempt: now,
            stun_lock: None,
            pending: None,
            chat_since,
        })
    }

    pub(crate) fn chat_since(&self) -> i32 {
        self.chat_since
    }

    pub(crate) fn pending_request_id(&self) -> Option<u64> {
        self.pending?.request_id
    }

    pub(crate) fn has_pending_attempt(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn waiting_for_receipt(&self) -> bool {
        self.pending
            .is_some_and(|attempt| attempt.request_id.is_some() && attempt.accepted.is_none())
    }

    /// The pending attempt never reached the server (the host dropped its
    /// request unsent): forget it, refund it and let the next poll dispatch
    /// again at once. Nothing was tried, so nothing is retried or counted.
    pub(crate) fn abandon_attempt(&mut self, now: Duration) {
        if self.pending.take().is_some() {
            if let Some(left) = self.attempts_left.as_mut() {
                *left = left.saturating_add(1);
            }
            self.next_attempt = now;
        }
    }

    pub(crate) fn stun_active(&mut self, tick: u64) -> bool {
        let Some(stun) = self.stun_lock else {
            return false;
        };
        if tick < stun.started_at_tick {
            self.stun_lock = None;
            return false;
        }
        tick < stun.eligible_at_tick
    }

    pub(crate) fn receipt(&mut self, request_id: u64, accepted: bool, chat_since: i32) {
        let Some(attempt) = self.pending.as_mut() else {
            return;
        };
        if attempt.request_id != Some(request_id) || attempt.accepted.is_some() {
            return;
        }
        attempt.accepted = Some(accepted);
        self.chat_since = self.chat_since.max(chat_since);
    }

    pub(crate) fn start_attempt(
        &mut self,
        now: Duration,
        request_id: Option<u64>,
        observation: &Observation,
        chat_since: i32,
    ) -> Result<(), Failure> {
        if self.pending.is_some()
            || self.attempts_left == Some(0)
            || self.require_receipt != request_id.is_some()
        {
            return Err(Failure::InvalidConfiguration);
        }
        if let Some(remaining) = self.attempts_left.as_mut() {
            *remaining -= 1;
        }
        self.chat_since = self.chat_since.max(chat_since);
        self.pending = Some(Attempt {
            started: now,
            request_id,
            accepted: (!self.require_receipt).then_some(true),
            before_experience: observation.experience,
            before_inventory_used: observation.inventory_used,
            before_target_count: observation.target_count,
            before_chat_dialog_open: observation.chat_dialog_open,
            before_chat_dialog_fingerprint: observation.chat_dialog_fingerprint,
            failure_observed: false,
        });
        Ok(())
    }

    /// Poll with the overall deadline enforced.
    pub(crate) fn poll(&mut self, now: Duration, observation: Observation) -> Decision {
        self.poll_inner(now, observation, true)
    }

    /// Poll with the overall wall-clock deadline suspended.
    ///
    /// The thieve action's empty-anchor wait is a content wait: the selected
    /// NPC's own `respawn_ticks` bounds it, and the attempt that wait produces
    /// must not be killed by a deadline that elapsed while the target was
    /// missing. The action still enforces the deadline on its approach walk
    /// and on later attempts.
    pub(crate) fn poll_without_deadline(
        &mut self,
        now: Duration,
        observation: Observation,
    ) -> Decision {
        self.poll_inner(now, observation, false)
    }

    fn poll_inner(
        &mut self,
        now: Duration,
        observation: Observation,
        enforce_deadline: bool,
    ) -> Decision {
        self.chat_since = self.chat_since.max(observation.chat.through_sequence);
        if enforce_deadline && now >= self.deadline {
            return Decision::Failed(Failure::Deadline);
        }
        if let Some(decision) = self.pending_receipt_decision(now) {
            return decision;
        }
        if let Some(decision) = self.observed_terminal(now, &observation) {
            return decision;
        }
        match self.pending {
            Some(attempt) => self.poll_pending(now, &observation, attempt),
            None => self.poll_idle(now, &observation),
        }
    }

    /// A pending attempt whose receipt is missing or refused decides before anything else.
    fn pending_receipt_decision(&self, now: Duration) -> Option<Decision> {
        let attempt = self.pending?;
        if self.require_receipt && attempt.accepted.is_none() {
            return Some(if now.saturating_sub(attempt.started) >= RECEIPT_DEADLINE {
                Decision::Failed(Failure::ReceiptTimeout)
            } else {
                Decision::Wait
            });
        }
        if attempt.accepted == Some(false) {
            return Some(Decision::Failed(Failure::DispatchRejected));
        }
        None
    }

    /// Goal reached, a level refusal, or a stun: the observation settles the run or the attempt.
    fn observed_terminal(&mut self, now: Duration, observation: &Observation) -> Option<Decision> {
        let goal_met = match (self.goal_qty, observation.target_count) {
            (Some(qty), Some(count)) => count >= qty,
            _ => false,
        };
        if goal_met {
            return Some(Decision::Complete {
                held: observation.target_count.unwrap_or_default(),
            });
        }
        if observation.chat.level_refusal {
            self.pending = None;
            return Some(Decision::Failed(Failure::Level));
        }
        if observation.chat.stunned {
            self.touch_deadline(now);
            self.stun_lock = Some(StunLock {
                started_at_tick: observation.tick,
                eligible_at_tick: observation.tick.saturating_add(observation.stun_ticks),
            });
            self.next_attempt = now;
            self.pending = None;
            return Some(Decision::Stunned);
        }
        None
    }

    fn touch_deadline(&mut self, now: Duration) {
        self.deadline = now.saturating_add(self.deadline_window);
    }

    fn poll_pending(
        &mut self,
        now: Duration,
        observation: &Observation,
        attempt: Attempt,
    ) -> Decision {
        if observation.chat.failure && !attempt.failure_observed {
            return self.generic_failure(now, attempt);
        }
        if attempt.failure_observed {
            return self.failure_window(now, attempt);
        }
        let new_dialogue = observation.chat_dialog_open
            && (!attempt.before_chat_dialog_open
                || observation.chat_dialog_fingerprint != attempt.before_chat_dialog_fingerprint);
        if new_dialogue {
            self.touch_deadline(now);
            self.pending = None;
            self.next_attempt = now.saturating_add(RETRY_GAP);
            return Decision::Dialogue;
        }
        if progress_made(observation, &attempt) {
            self.touch_deadline(now);
            self.pending = None;
            self.next_attempt = now.saturating_add(RETRY_GAP);
            return Decision::AttemptResolved;
        }
        if now.saturating_sub(attempt.started) >= ATTEMPT_WINDOW {
            self.pending = None;
            self.next_attempt = now.saturating_add(RETRY_GAP);
            return if self.attempts_left == Some(0) {
                Decision::Failed(Failure::Attempts)
            } else {
                Decision::AttemptTimedOut
            };
        }
        Decision::Wait
    }

    /// The first real failure line: keep the attempt pending until its stun line arrives.
    fn generic_failure(&mut self, now: Duration, attempt: Attempt) -> Decision {
        self.touch_deadline(now);
        self.pending = Some(Attempt {
            started: now,
            failure_observed: true,
            ..attempt
        });
        if self.attempts_left == Some(0) {
            Decision::Failed(Failure::Attempts)
        } else {
            Decision::AttemptFailed
        }
    }

    fn failure_window(&mut self, now: Duration, attempt: Attempt) -> Decision {
        if now.saturating_sub(attempt.started) < ATTEMPT_WINDOW {
            return Decision::Wait;
        }
        self.pending = None;
        self.next_attempt = now.saturating_add(RETRY_GAP);
        Decision::AttemptTimedOut
    }

    fn poll_idle(&mut self, now: Duration, observation: &Observation) -> Decision {
        if self.stun_active(observation.tick) || observation.chat_dialog_open {
            return Decision::Wait;
        }
        let (Some(effective), Some(required)) =
            (observation.effective_thieving, observation.required_level)
        else {
            return Decision::Wait;
        };
        if level_ready(Some(effective), required) == Some(false) {
            return Decision::Failed(Failure::Level);
        }
        if !observation.inventory_ready || now < self.next_attempt {
            return Decision::Wait;
        }
        if self.attempts_left == Some(0) {
            return Decision::Failed(Failure::Attempts);
        }
        Decision::Dispatch
    }
}

/// Whether the observed experience, used inventory slots or target count rose past the attempt's
/// baseline, or the chat answered it.
fn progress_made(observation: &Observation, attempt: &Attempt) -> bool {
    let experience_changed = observation
        .experience
        .zip(attempt.before_experience)
        .is_some_and(|(after, before)| after > before);
    let inventory_changed = observation
        .inventory_used
        .zip(attempt.before_inventory_used)
        .is_some_and(|(after, before)| after > before);
    let target_changed = observation
        .target_count
        .zip(attempt.before_target_count)
        .is_some_and(|(after, before)| after > before);
    experience_changed || inventory_changed || target_changed || observation.chat.response
}

#[cfg(test)]
#[path = "thieving_core_tests.rs"]
mod tests;
