use super::observe::*;
use super::*;
use std::time::Instant;

/// The pause and hold state a freeze call sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Freeze {
    pub(super) paused: bool,
    pub(super) held: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Idle,
    /// The loop head: waiting for the callback and lockout observe.
    Head,
    /// `delayUntil(tick >= until || abort(), 12_000)`.
    WaitLockout {
        until: i64,
    },
    /// `walkTo(stand, { radius: 0, timeoutMs: CLAIM_TIMEOUT_MS })`.
    WaitStand,
    /// `delayTicks(1)` after a claim fell short.
    WaitTick {
        until: i64,
    },
    /// `delayUntil(stockedStall() !== null || abort(), RESTOCK_WAIT_MS)`.
    WaitRestock,
    /// `delayUntil(gained || inCombat || lockoutSeen, RESOLVE_MS)`.
    WaitSteal,
    /// `onSteal` was handed out; back to the head next.
    AfterSteal,
    /// `onReset` was handed out; back to the head next.
    AfterReset,
}

/// One frozen `stealCakes` call at a time. Everything but the freeze state
/// belongs to the current call and is cleared when a new one begins.
pub(super) struct CakeStallRuntime {
    pub(super) paused: bool,
    pub(super) held: bool,
    pub(super) frozen_at: Option<Instant>,
    pub(super) token: u64,
    pub(super) phase: Phase,
    pub(super) fill_to: Option<i32>,
    /// Stall food carried when the current steal was sent.
    pub(super) before: i32,
    /// Bound of the current wait.
    pub(super) deadline: Option<Instant>,
    /// Frozen `DEADLINE_MS` bound of the whole call.
    pub(super) call_deadline: Option<Instant>,
    /// Frozen `stand`: `false` is the main stand, `true` the alternate.
    pub(super) alt_stand: bool,
    /// Frozen `refusals`: consecutive refused steals from this stand.
    pub(super) refusals: u32,
    /// Frozen `selfLockout`: the tick a steal refused for recent combat may
    /// be retried from.
    pub(super) self_lockout_until: i64,
    /// Newest chat seq when the current steal was sent; only later lines
    /// resolve it.
    pub(super) mark_seq: i32,
}

impl CakeStallRuntime {
    pub(super) const fn new() -> Self {
        Self {
            paused: false,
            held: false,
            frozen_at: None,
            token: 0,
            phase: Phase::Idle,
            fill_to: None,
            before: 0,
            deadline: None,
            call_deadline: None,
            alt_stand: false,
            refusals: 0,
            self_lockout_until: 0,
            mark_seq: -1,
        }
    }

    pub(super) fn frozen(&self) -> bool {
        self.paused || self.held
    }

    pub(super) fn now(&self) -> Instant {
        self.frozen_at.unwrap_or_else(Instant::now)
    }

    pub(super) fn set_freeze(&mut self, freeze: Freeze) {
        let was_frozen = self.frozen();
        self.paused = freeze.paused;
        self.held = freeze.held;
        let frozen = self.frozen();
        if !was_frozen && frozen {
            self.frozen_at = Some(Instant::now());
        } else if was_frozen && !frozen {
            if let Some(at) = self.frozen_at.take() {
                let gap = Instant::now().saturating_duration_since(at);
                for deadline in [self.deadline.as_mut(), self.call_deadline.as_mut()]
                    .into_iter()
                    .flatten()
                {
                    *deadline += gap;
                }
            }
        }
    }

    /// Drop the current call: a new token, and none of its state survives.
    pub(super) fn abort_runtime(&mut self) {
        self.token = self.token.wrapping_add(1);
        self.phase = Phase::Idle;
        self.fill_to = None;
        self.before = 0;
        self.deadline = None;
        self.call_deadline = None;
        self.alt_stand = false;
        self.refusals = 0;
        self.self_lockout_until = 0;
        self.mark_seq = -1;
    }

    pub(super) fn stand(&self) -> Tile {
        let stand = if self.alt_stand {
            BAKER_STALL.stand_alt
        } else {
            BAKER_STALL.stand
        };
        Tile {
            x: stand.x,
            z: stand.z,
            level: stand.level,
        }
    }

    pub(super) fn done(&mut self, result: &str, log: Option<String>) -> Value {
        self.phase = Phase::Idle;
        self.deadline = None;
        self.call_deadline = None;
        let mut step = json!({
            "kind": "done",
            "token": self.token,
            "result": result,
        });
        if let Some(log) = log {
            step["log"] = json!(log);
        }
        step
    }

    pub(super) fn begin(&mut self, fill_to: Option<i32>) -> Value {
        self.abort_runtime();
        self.fill_to = fill_to;
        self.call_deadline = Some(self.now() + Duration::from_millis(DEADLINE_MS));
        self.head_observe()
    }

    /// Back to the loop head: it needs the caller's `abort`, `shouldEat` and
    /// `lockedOutUntil` answers.
    pub(super) fn head_observe(&mut self) -> Value {
        self.phase = Phase::Head;
        self.deadline = None;
        json!({
            "kind": "observe",
            "token": self.token,
            "callbacks": true,
            "lockout": true,
        })
    }

    /// Enter a bounded wait. `callbacks` asks the pump to answer `abort` and
    /// `shouldEat` on every poll.
    pub(super) fn pause(
        &mut self,
        phase: Phase,
        bound_ms: Option<u64>,
        callbacks: bool,
        status: Option<&str>,
        log: Option<String>,
    ) -> Value {
        self.phase = phase;
        self.deadline = bound_ms.map(|ms| self.now() + Duration::from_millis(ms));
        let mut step = json!({
            "kind": "pause",
            "token": self.token,
            "callbacks": callbacks,
        });
        if let Some(status) = status {
            step["status"] = json!(status);
        }
        if let Some(log) = log {
            step["log"] = json!(log);
        }
        step
    }

    /// The frozen loop head, in its order: deadline, abort / eat, combat,
    /// filled, lockout, walk to the stand, then the stall.
    pub(super) fn head(&mut self, obs: &Observation) -> Value {
        if self
            .call_deadline
            .is_some_and(|deadline| self.now() >= deadline)
        {
            return self.done("no-progress", None);
        }
        if let Some(exit) = self.head_exit(obs) {
            return exit;
        }
        let until = obs
            .locked_out_until
            .unwrap_or(0)
            .max(self.self_lockout_until);
        if obs.tick < until {
            return self.pause(
                Phase::WaitLockout { until },
                Some(LOCKOUT_WAIT_MS),
                true,
                Some("waiting out the post-combat steal lockout"),
                None,
            );
        }
        self.head_stand(obs)
    }

    /// The head's exits in their order: `aborted`, `combat`, `stocked`.
    fn head_exit(&mut self, obs: &Observation) -> Option<Value> {
        if !obs.ingame || obs.abort || obs.should_eat {
            return Some(self.done("aborted", None));
        }
        if obs.in_combat {
            return Some(self.done("combat", None));
        }
        if at_goal(obs, self.fill_to) {
            let log = format!("stocked {} stall food ({} slots)", obs.carried, obs.inv_len);
            return Some(self.done("stocked", Some(log)));
        }
        None
    }

    /// The walk to the stand, or the steal once the bot stands on it.
    fn head_stand(&mut self, obs: &Observation) -> Value {
        let stand = self.stand();
        if obs.here.is_some_and(|here| here != stand) {
            self.phase = Phase::WaitStand;
            self.deadline = Some(self.now() + Duration::from_millis(CLAIM_TIMEOUT_MS));
            return json!({
                "kind": "walk-to",
                "token": self.token,
                "x": stand.x,
                "z": stand.z,
                "level": stand.level,
            });
        }
        self.try_steal(obs)
    }

    /// After the walk: steal only from the stall side of the market.
    pub(super) fn claim(&mut self, obs: &Observation) -> Value {
        let stall = BAKER_STALL.stall;
        let near = obs.here.is_some_and(|here| {
            here.level == stall.level
                && (here.x - stall.x).abs().max((here.z - stall.z).abs()) <= NEAR_STALL
        });
        if !near {
            let at = obs
                .here
                .map(|here| format!(" at ({},{})", here.x, here.z))
                .unwrap_or_default();
            return self.pause(
                Phase::WaitTick {
                    until: obs.tick.saturating_add(1),
                },
                None,
                false,
                None,
                Some(format!(
                    "claim fell short{at} — not stealing from the market side"
                )),
            );
        }
        self.try_steal(obs)
    }

    pub(super) fn try_steal(&mut self, obs: &Observation) -> Value {
        let Some(loc) = obs.stall else {
            return self.pause(
                Phase::WaitRestock,
                Some(RESTOCK_WAIT_MS),
                true,
                None,
                Some("stall emptied — waiting for the restock".to_string()),
            );
        };
        self.before = obs.carried;
        self.mark_seq = obs.chat_max_seq;
        self.phase = Phase::WaitSteal;
        self.deadline = Some(self.now() + Duration::from_millis(RESOLVE_MS));
        let status = match self.fill_to {
            Some(fill_to) => format!("stealing cake ({}/{fill_to})", obs.carried),
            None => format!("stealing cake ({}/{} slots)", obs.inv_len, obs.inv_size),
        };
        json!({
            "kind": "loc",
            "token": self.token,
            "x": loc.x,
            "z": loc.z,
            "level": loc.level,
            "id": loc.id,
            "action": BAKER_STALL.op,
            "status": status,
        })
    }

    /// Frozen `classifySteal`: success, caught, lockout, else refused.
    pub(super) fn classify(&mut self, obs: &Observation) -> Value {
        if obs.carried > self.before {
            self.refusals = 0;
            self.phase = Phase::AfterSteal;
            self.deadline = None;
            return json!({"kind": "on-steal", "token": self.token});
        }
        if obs.in_combat {
            return self.done("combat", None);
        }
        if self.lockout_seen(obs) {
            self.self_lockout_until = obs.tick.saturating_add(LOCKOUT_TICKS);
            return self.head_observe();
        }
        self.refusals += 1;
        if self.refusals >= RESET_AFTER_REFUSALS {
            let refusals = self.refusals;
            self.alt_stand = !self.alt_stand;
            self.refusals = 0;
            self.phase = Phase::AfterReset;
            self.deadline = None;
            let stand = self.stand();
            return json!({
                "kind": "on-reset",
                "token": self.token,
                "status": "watched — swapping stands",
                "log": format!(
                    "{refusals} refused steals — swapping to the stand at ({},{})",
                    stand.x, stand.z
                ),
            });
        }
        self.head_observe()
    }

    pub(super) fn next(&mut self, token: u64, obs: &Observation) -> Value {
        if token != self.token || self.phase == Phase::Idle {
            return json!({"kind": "aborted", "token": self.token});
        }
        if self.frozen() {
            return self.wait();
        }
        if !obs.ingame && self.phase != Phase::Head {
            return self.done("aborted", None);
        }
        self.advance(obs)
    }

    fn advance(&mut self, obs: &Observation) -> Value {
        match self.phase {
            Phase::Idle => json!({"kind": "aborted", "token": self.token}),
            Phase::Head => self.head(obs),
            Phase::WaitLockout { until } => self.await_lockout(obs, until),
            Phase::WaitStand => self.await_stand(obs),
            Phase::WaitTick { until } => self.await_tick(obs, until),
            Phase::WaitRestock => self.await_restock(obs),
            Phase::WaitSteal => self.await_steal(obs),
            Phase::AfterSteal | Phase::AfterReset => self.head_observe(),
        }
    }

    fn await_lockout(&mut self, obs: &Observation, until: i64) -> Value {
        if obs.abort || obs.tick >= until || self.expired() {
            self.head_observe()
        } else {
            self.wait()
        }
    }

    fn await_stand(&mut self, obs: &Observation) -> Value {
        if obs.here == Some(self.stand()) || self.expired() {
            self.claim(obs)
        } else {
            self.wait()
        }
    }

    fn await_tick(&mut self, obs: &Observation, until: i64) -> Value {
        if obs.tick >= until {
            self.head_observe()
        } else {
            self.wait()
        }
    }

    fn await_restock(&mut self, obs: &Observation) -> Value {
        if obs.abort || obs.stall.is_some() || self.expired() {
            self.head_observe()
        } else {
            self.wait()
        }
    }

    fn await_steal(&mut self, obs: &Observation) -> Value {
        if obs.carried > self.before || obs.in_combat || self.lockout_seen(obs) || self.expired() {
            self.classify(obs)
        } else {
            self.wait()
        }
    }

    pub(super) fn wait(&self) -> Value {
        json!({"kind": "wait", "token": self.token})
    }

    pub(super) fn expired(&self) -> bool {
        self.deadline.is_some_and(|deadline| self.now() >= deadline)
    }

    pub(super) fn lockout_seen(&self, obs: &Observation) -> bool {
        obs.lockout_seq.is_some_and(|seq| seq > self.mark_seq)
    }
}
