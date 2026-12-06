//! The `walkTo` family core with its Karamja recovery.

use super::*;

/// Frozen `PathPolicy` (`types.ts:147–161`) as the shim marshals it:
/// the id lists as their lengths.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WalkToPolicy {
    #[serde(default)]
    pub(super) use_teleports: Option<bool>,
    #[serde(default)]
    pub(super) distance_before_teleport: Option<i32>,
    #[serde(default)]
    pub(super) allow_teleport_ids: usize,
    #[serde(default)]
    pub(super) deny_teleport_ids: usize,
    #[serde(default)]
    pub(super) use_ships: Option<bool>,
    #[serde(default)]
    pub(super) use_shortcuts: Option<bool>,
}

/// Frozen `WalkOptions` (`WalkExecutor.ts:113–139`). `log` is the hook.
/// `bankItemCounts` is only the bank planner's input: the host BankBudget
/// fetch reads the live bank itself (FENCE 2026-09-18), so it is not a
/// host input.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkToArgs {
    pub(super) tile: TileArg,
    #[serde(default)]
    pub(super) radius: Option<i32>,
    #[serde(default)]
    pub(super) timeout_ms: Option<u64>,
    #[serde(default)]
    pub(super) use_teleport_catalog: Option<bool>,
    #[serde(default)]
    pub(super) policy: WalkToPolicy,
    /// Frozen `avoidZones`: rectangles and known catalog ids are resolved
    /// at the host arm site with the endpoints and combat level.
    #[serde(default)]
    pub(super) avoid_zones: Vec<InspectAvoidWire>,
    /// Per-walk named danger-zone exemptions.
    #[serde(default)]
    pub(super) cross_zones: Vec<String>,
    /// Additive prerequisite grants; an explicit false narrows global allow.
    #[serde(default)]
    pub(super) allow_prereq_dialogue: Option<bool>,
    #[serde(default)]
    pub(super) allow_quest_start: Option<bool>,
    /// Whether the caller passed `pathFollow` overrides.
    #[serde(default)]
    pub(super) path_follow: bool,
    #[serde(default)]
    pub(super) force_repath: bool,
}

/// Frozen `opts?.radius ?? 2` (`WalkExecutor.ts:227`).
pub(super) const WALK_TO_RADIUS: i32 = 2;
/// Frozen `opts?.timeoutMs ?? 300_000` (`WalkExecutor.ts:228`).
pub(super) const WALK_TO_MS: u64 = 300_000;

impl WalkToArgs {
    /// Options the host walk cannot honor are refused, never dropped.
    pub(super) fn refusal(&self) -> Option<String> {
        if let Some(reason) = avoid_refusal(&self.avoid_zones) {
            return Some(reason);
        }
        if self.policy.allow_teleport_ids > 0 || self.policy.deny_teleport_ids > 0 {
            return Some("policy.allowTeleportIds/denyTeleportIds: the host router has no teleport id filter".into());
        }
        if self.policy.use_ships == Some(false) || self.policy.use_shortcuts == Some(false) {
            return Some("policy.useShips/useShortcuts false: the host router cannot exclude ships or shortcuts".into());
        }
        if self.path_follow {
            return Some("pathFollow: the host follow has no stall/deviation overrides".into());
        }
        if self.force_repath {
            return Some("forceRepath: the host walk has no request-repath wire".into());
        }
        None
    }

    /// Frozen `resolveWalkUseTeleports` (`WalkExecutor.ts:165–177`) gated on
    /// `policy.distanceBeforeTeleport` over the planar span from here
    /// (`policy.ts:61–74`; frozen default 0).
    pub(super) fn allow_teleports(&self, dest: WorldTile) -> bool {
        resolve_teleports(self.use_teleport_catalog, self.policy.use_teleports)
            && here().is_some_and(|me| {
                teleport_span_allows(self.policy.distance_before_teleport.unwrap_or(0), me, dest)
            })
    }
}

pub(super) enum WalkToPhase {
    Walking { walk: Walk, retried: bool },
    Recover(Box<Recover>),
}

/// How one walk stopped: its result and the signals the outcome reads.
struct WalkEnd {
    value: bool,
    blocked: bool,
    no_path: bool,
    retried: bool,
}

/// Frozen `Traversal.walkTo(dest, opts)` (`Traversal.ts:80–95`): the
/// `walk-to` family's core.
pub struct WalkTo {
    pub(super) dest: WorldTile,
    pub(super) radius: i32,
    pub(super) timeout_ms: u64,
    pub(super) allow_teleports: bool,
    pub(super) avoid: Vec<InspectAvoidWire>,
    pub(super) cross: Vec<String>,
    pub(super) allow_prereq_dialogue: Option<bool>,
    pub(super) allow_quest_start: Option<bool>,
    pub(super) phase: WalkToPhase,
    pub(super) logs: VecDeque<String>,
    pub(super) result: Option<bool>,
    pub(super) pumped: bool,
    pub(super) waiting: bool,
}

impl WalkTo {
    pub fn begin(args: WalkToArgs, host: &mut dyn Host) -> Start<Self, bool> {
        reset_executor_status();
        if let Some(reason) = args.refusal() {
            set_last_outcome(Some(WalkExecutorOutcome::Failed));
            return Start::Refuse(reason);
        }
        let dest = args.tile.world();
        let radius = args.radius.unwrap_or(WALK_TO_RADIUS);
        let timeout_ms = args.timeout_ms.unwrap_or(WALK_TO_MS);
        let allow_teleports = args.allow_teleports(dest);
        let avoid = args.avoid_zones;
        let cross = args.cross_zones;
        match Walk::begin_compat_avoiding(
            dest,
            radius,
            timeout_ms,
            allow_teleports,
            WalkOptions {
                avoid: avoid.clone(),
                cross: cross.clone(),
                allow_prereq_dialogue: args.allow_prereq_dialogue,
                allow_quest_start: args.allow_quest_start,
            },
            host,
        ) {
            Ok(walk) => Start::Run(Self {
                dest,
                radius,
                timeout_ms,
                allow_teleports,
                avoid,
                cross,
                allow_prereq_dialogue: args.allow_prereq_dialogue,
                allow_quest_start: args.allow_quest_start,
                phase: WalkToPhase::Walking {
                    walk,
                    retried: false,
                },
                logs: VecDeque::new(),
                result: None,
                pumped: false,
                waiting: false,
            }),
            Err(arrived) => {
                set_last_outcome(Some(if arrived {
                    WalkExecutorOutcome::Arrived
                } else {
                    WalkExecutorOutcome::Failed
                }));
                Start::Done(arrived)
            }
        }
    }

    /// One `walk-to` family step; `threw` is whether the hook this row last
    /// called rejected.
    pub fn poll(&mut self, host: &mut dyn Host, threw: bool) -> Poll<bool> {
        if host.user_move_intent_interrupted() {
            set_last_outcome(Some(WalkExecutorOutcome::Interrupted));
            if let Some(stop) = self.release() {
                host.emit(stop);
            }
            return Poll::Done(false);
        }
        if threw {
            set_last_outcome(Some(WalkExecutorOutcome::Failed));
            return Poll::Fail;
        }
        loop {
            if let Some(step) = self.poll_step(host) {
                return step;
            }
        }
    }

    /// One pass of the follow loop: `Some` ends the poll with that step, `None`
    /// goes round again.
    fn poll_step(&mut self, host: &mut dyn Host) -> Option<Poll<bool>> {
        if let Some(line) = self.logs.pop_front() {
            return host.has(LOG).then_some(Poll::Log(line));
        }
        if let Some(result) = self.result {
            return Some(Poll::Done(result));
        }
        if std::mem::take(&mut self.waiting) {
            self.pumped = false;
            return Some(Poll::Wait);
        }
        // Frozen follow pass: `EventSignal.pending()` ends the walk
        // before `Sustain.run()` (`WalkExecutor.ts:844–853, 359–362`),
        // the re-walk and the recovery included; the host route stops.
        if interrupted(host) {
            self.interrupt(host);
            return None;
        }
        // Frozen `await Sustain.run()` on every follow pass
        // (`WalkExecutor.ts:844–853`) and at the recovery's points
        // (`karamja.ts:55, 91`; `Traversal.ts:130` in its resilient
        // legs), once a tick in every phase.
        if !self.pumped && host.has(SUSTAIN) {
            self.pumped = true;
            return Some(Poll::Sustain);
        }
        self.advance_or_wait(host)
    }

    /// Advances the walk once; `Some(Wait)` when nothing more can happen this tick.
    fn advance_or_wait(&mut self, host: &mut dyn Host) -> Option<Poll<bool>> {
        self.advance(host);
        if self.result.is_none() && self.logs.is_empty() {
            self.pumped = false;
            return Some(Poll::Wait);
        }
        if self.result.is_none() {
            self.waiting = true;
        }
        None
    }

    pub fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            WalkToPhase::Walking { walk, .. } => Some(walk.release()),
            WalkToPhase::Recover(recover) => recover.release(),
        }
    }

    /// Frozen `'interrupted'`: the walk returns false and stops its walker.
    pub(super) fn interrupt(&mut self, host: &mut dyn Host) {
        if let Some(stop) = self.release() {
            host.emit(stop);
        }
        if matches!(self.phase, WalkToPhase::Walking { .. }) {
            self.logs
                .push_back(format!("walk interrupted — {}", interrupt_cause(host)));
        }
        set_last_outcome(Some(WalkExecutorOutcome::Interrupted));
        self.result = Some(false);
    }

    pub(super) fn advance(&mut self, host: &mut dyn Host) {
        match &mut self.phase {
            WalkToPhase::Walking { walk, retried } => {
                if host.take_repath() && !walk.repath(host) {
                    host.request_repath();
                }
                let Some(value) = walk.step(host) else {
                    return;
                };
                let blocked = walk.blocked(host);
                let no_path = walk.no_path(host);
                let end = WalkEnd {
                    value,
                    blocked,
                    no_path,
                    retried: *retried,
                };
                self.walk_ended(host, end);
            }
            WalkToPhase::Recover(recover) => {
                let Some(done) = recover.step(host, &mut self.logs) else {
                    return;
                };
                self.recovery_ended(host, done);
            }
        }
    }

    /// The walk stopped with `value`: it is the result, or the recovery starts.
    fn walk_ended(&mut self, host: &mut dyn Host, end: WalkEnd) {
        set_last_outcome(Some(outcome_for_walk(
            WalkStop {
                result: end.value,
                blocked: end.blocked,
                no_path: end.no_path,
            },
            self.dest,
            self.radius,
            host,
        )));
        if end.value || end.retried {
            self.result = Some(end.value);
            return;
        }
        match Recover::start(self.dest, host, &mut self.logs) {
            Ok(recover) => self.phase = WalkToPhase::Recover(Box::new(recover)),
            Err(_) => {
                if end.no_path {
                    set_last_outcome(Some(WalkExecutorOutcome::Unreachable));
                } else {
                    set_last_outcome(Some(WalkExecutorOutcome::Failed));
                }
                self.result = Some(false);
            }
        }
    }

    /// The recovery ended: a failed one ends the walk, a fare held starts the re-walk.
    fn recovery_ended(&mut self, host: &mut dyn Host, done: bool) {
        if !done {
            if last_outcome() != Some("unreachable") {
                set_last_outcome(Some(WalkExecutorOutcome::Failed));
            }
            self.result = Some(false);
            return;
        }
        match Walk::begin_compat_avoiding(
            self.dest,
            self.radius,
            self.timeout_ms,
            self.allow_teleports,
            WalkOptions {
                avoid: self.avoid.clone(),
                cross: self.cross.clone(),
                allow_prereq_dialogue: self.allow_prereq_dialogue,
                allow_quest_start: self.allow_quest_start,
            },
            host,
        ) {
            Ok(walk) => {
                self.phase = WalkToPhase::Walking {
                    walk,
                    retried: true,
                }
            }
            Err(arrived) => {
                set_last_outcome(Some(if arrived {
                    WalkExecutorOutcome::Arrived
                } else {
                    WalkExecutorOutcome::Failed
                }));
                self.result = Some(arrived);
            }
        }
    }
}

/// Why frozen `'interrupted'` ended the walk, in the terms this machine can
/// see: the player's own move, an owned random event, or the script's
/// `EventSignal.pending()` / `setInterrupt` callback.
pub(super) fn interrupt_cause(host: &dyn Host) -> &'static str {
    if ours() {
        "a random event is being handled"
    } else if host.user_move_intent_interrupted() {
        "the player moved"
    } else {
        "the script's interrupt callback"
    }
}
