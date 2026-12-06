//! The resilient walk machine: attempts, unsticking and the opening doors.

use super::*;

/// Frozen walkResilient ladder over baked [`Walk`]s. Shared by `walk-hops`.
pub struct Resilient {
    pub(in crate::travel) dest: WorldTile,
    pub(in crate::travel) radius: i32,
    pub(in crate::travel) scene_radius: i32,
    pub(in crate::travel) timeout_ms: u64,
    pub(in crate::travel) attempts: Option<u32>,
    pub(in crate::travel) allow_teleports: bool,
    pub(in crate::travel) teleport_min_span: i32,
    pub(in crate::travel) phase: Phase,
    pub(in crate::travel) best_dist: i32,
    pub(in crate::travel) no_progress: u32,
    pub(in crate::travel) delay_left: u32,
    pub(in crate::travel) unstick_dir: u8,
    /// Frozen `lastProbeTerminal` (`Traversal.ts:126, 196–198`).
    pub(in crate::travel) last_probe_terminal: Option<WorldTile>,
    /// The ladder ended on the frozen `unreachable` action.
    pub(in crate::travel) unreachable: bool,
    /// The baked leg may run the boat-fare recovery (frozen
    /// `Traversal.walkTo`); the recovery's own legs may not.
    pub(in crate::travel) recover: bool,
    /// Frozen `avoidZones` rectangles: every baked walk and the verify
    /// probe keep out of them (`WalkExecutor.ts:245, 701`).
    pub(in crate::travel) avoid: Vec<InspectAvoidWire>,
    /// Per-walk zone names are preserved across repaths, but apply only to
    /// this request.
    pub(in crate::travel) cross: Box<[String]>,
    pub(in crate::travel) allow_prereq_dialogue: Option<bool>,
    pub(in crate::travel) allow_quest_start: Option<bool>,
    pub(in crate::travel) logs: VecDeque<String>,
}

impl Resilient {
    pub fn new(
        dest: WorldTile,
        radius: i32,
        timeout_ms: u64,
        attempts: Option<u32>,
        allow_teleports: bool,
    ) -> Self {
        let best_dist = here().map(|h| walk_chebyshev(h, dest)).unwrap_or(i32::MAX);
        Self {
            dest,
            radius,
            scene_radius: radius.saturating_add(1),
            timeout_ms,
            attempts,
            allow_teleports,
            teleport_min_span: 0,
            phase: Phase::NeedWalk,
            best_dist,
            no_progress: 0,
            delay_left: 0,
            unstick_dir: 0,
            last_probe_terminal: None,
            unreachable: false,
            recover: true,
            avoid: Vec::new(),
            logs: VecDeque::new(),
            cross: Box::default(),
            allow_prereq_dialogue: None,
            allow_quest_start: None,
        }
    }

    /// The recovery's own legs: frozen `recovering` makes a nested
    /// `recoverBoatFare` answer false (`karamjaRecovery.ts:26`).
    pub fn without_boat_fare(mut self) -> Self {
        self.recover = false;
        self
    }

    /// Frozen `opts.avoidZones` (`Traversal.ts:34, 166`).
    pub fn with_avoid(mut self, avoid: Vec<InspectAvoidWire>) -> Self {
        self.avoid = avoid;
        self
    }
    pub fn with_cross(mut self, cross: Vec<String>) -> Self {
        self.cross = cross.into_boxed_slice();
        self
    }
    pub fn with_prereq_permissions(
        mut self,
        allow_prereq_dialogue: Option<bool>,
        allow_quest_start: Option<bool>,
    ) -> Self {
        self.allow_prereq_dialogue = allow_prereq_dialogue;
        self.allow_quest_start = allow_quest_start;
        self
    }

    /// Frozen `opts.sceneRadius` (`Traversal.ts:105`).
    pub(in crate::travel) fn with_scene_radius(mut self, scene_radius: i32) -> Self {
        self.scene_radius = scene_radius;
        self
    }

    /// Frozen `policy.distanceBeforeTeleport` (`policy.ts:61–67`).
    pub(in crate::travel) fn with_teleport_min_span(mut self, min_span: i32) -> Self {
        self.teleport_min_span = min_span;
        self
    }

    /// The host walk this ladder has armed, as the op that stops it: an
    /// owner that ends or is dropped before the ladder does sends it, so
    /// the host follow does not resume after a hold (as a returned frozen
    /// walk has stopped its walker).
    pub fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            Phase::Walking(walk) => Some(walk.release()),
            Phase::BoatFare(recover) => recover.release(),
            _ => None,
        }
    }

    /// Whether the ladder ended as frozen `WalkExecutor.lastOutcome ===
    /// 'unreachable'` (`Traversal.ts:201–204`): a dead verify probe.
    pub fn unreachable(&self) -> bool {
        self.unreachable
    }

    /// Issue the first baked walk. `Err(done)` if no walk was needed.
    pub fn start(mut self, host: &mut dyn Host) -> Result<Self, bool> {
        if interrupted(host) {
            self.logs
                .push_back("walk interrupted by a runtime event — yielding to the runtime".into());
            return Err(false);
        }
        let Some(_) = here() else {
            return Err(false);
        };
        if host.arrived(self.dest, self.radius) {
            return Err(true);
        }
        match self.kick_walk(host) {
            None => Ok(self),
            Some(done) => Err(done),
        }
    }

    pub fn pop_log(&mut self) -> Option<String> {
        self.logs.pop_front()
    }

    /// `Some(result)` once the ladder ended; `None` waits.
    pub fn step(&mut self, host: &mut dyn Host) -> Option<bool> {
        if let Some(ended) = self.stop_check(host) {
            return Some(ended);
        }
        match std::mem::replace(&mut self.phase, Phase::NeedWalk) {
            Phase::NeedWalk => self.kick_walk(host),
            Phase::Scene(scene) => self.scene_step(host, scene),
            Phase::UnstickDoor { tile, name } => self.unstick_door_step(host, tile, name),
            Phase::UnstickStep(step) => self.unstick_walk_step(host, step),
            Phase::Backoff => self.backoff_step(host),
            Phase::Walking(walk) => self.walking_step(host, walk),
            Phase::Verify { token } => self.verify_step(host, token),
            Phase::BoatFare(recover) => self.boat_fare_step(host, recover),
        }
    }

    /// The stops checked before every phase: an interrupt, arrival, and the
    /// no-progress budget. `Some(result)` ends the ladder.
    fn stop_check(&mut self, host: &mut dyn Host) -> Option<bool> {
        // Frozen: EventSignal.pending before isArrived (Traversal.ts:131,
        // walkLadder.ts:48–52).
        if interrupted(host) {
            set_last_outcome(Some(WalkExecutorOutcome::Interrupted));
            if let Some(stop) = self.release() {
                host.emit(stop);
            }
            self.logs
                .push_back("walk interrupted by a runtime event — yielding to the runtime".into());
            return Some(false);
        }
        if host.arrived(self.dest, self.radius) {
            set_last_outcome(Some(WalkExecutorOutcome::Arrived));
            return Some(true);
        }
        if let Some(max) = self.attempts {
            if self.no_progress >= max {
                set_last_outcome(Some(WalkExecutorOutcome::Budget));
                self.logs.push_back(format!(
                    "walkResilient: {max} passes made no progress — stopping (bounded caller)"
                ));
                return Some(false);
            }
        }
        None
    }

    fn scene_step(&mut self, host: &mut dyn Host, mut scene: SceneStep) -> Option<bool> {
        if host.arrived(self.dest, self.scene_radius) || host.clock().bound_reached() {
            self.after_scene(host)
        } else if scene.delay_left > 1 {
            scene.delay_left -= 1;
            self.phase = Phase::Scene(scene);
            None
        } else {
            let Some(current) = here() else {
                return Some(false);
            };
            let now = scene_now(host);
            if scene.should_reclick(current, now) {
                self.emit_scene_walk(current, host);
                scene.last_issued = now;
            }
            scene.last_tile = current;
            scene.delay_left = SCENE_CHECK_TICKS;
            self.phase = Phase::Scene(scene);
            None
        }
    }

    fn unstick_door_step(
        &mut self,
        host: &mut dyn Host,
        tile: WorldTile,
        name: String,
    ) -> Option<bool> {
        // Frozen ORs `canReach adjacent` (`doorCrossing.ts:369–380`).
        // A closed door the player already stands next to is adjacent-
        // reachable, so that clause would skip the wait and the Open
        // would not land. Wait for the shut leaf to leave, else the
        // 5000 ms bound.
        if !barrier_still_shut(tile, &name) || host.clock().bound_reached() {
            self.kick_unstick_step(host)
        } else {
            self.phase = Phase::UnstickDoor { tile, name };
            None
        }
    }

    fn unstick_walk_step(&mut self, host: &mut dyn Host, mut step: UnstickStep) -> Option<bool> {
        let Some(current) = here() else {
            return Some(false);
        };
        if current == step.target || host.clock().bound_reached() {
            self.after_unstick_step(host)
        } else if step.delay_left > 1 {
            step.delay_left -= 1;
            self.phase = Phase::UnstickStep(step);
            None
        } else {
            reissue_unstick_walk(host, &mut step, current);
            self.phase = Phase::UnstickStep(step);
            None
        }
    }

    fn backoff_step(&mut self, host: &mut dyn Host) -> Option<bool> {
        if self.delay_left > 1 {
            self.delay_left -= 1;
            self.phase = Phase::Backoff;
            None
        } else {
            self.delay_left = 0;
            self.kick_walk(host)
        }
    }

    fn walking_step(&mut self, host: &mut dyn Host, mut walk: Walk) -> Option<bool> {
        if host.take_repath() && !walk.repath(host) {
            host.request_repath();
        }
        let owns_wait = host.walk_wait_owns(walk.token);
        match walk.step(host) {
            None => {
                self.phase = Phase::Walking(walk);
                None
            }
            Some(value) if owns_wait => self.walk_finished(host, &walk, value),
            Some(_) => self.after_displaced_walk(host),
        }
    }

    /// The owned baked walk ended with `value`: record its outcome, then
    /// continue with the blocked or baked follow-up.
    fn walk_finished(&mut self, host: &mut dyn Host, walk: &Walk, value: bool) -> Option<bool> {
        let blocked = walk.blocked(host);
        let no_path = walk.no_path(host);
        set_last_outcome(Some(outcome_for_walk(
            WalkStop {
                result: value,
                blocked,
                no_path,
            },
            self.dest,
            self.radius,
            host,
        )));
        if blocked {
            Some(true)
        } else {
            self.after_baked(host)
        }
    }

    fn verify_step(&mut self, host: &mut dyn Host, token: u64) -> Option<bool> {
        let settled = host
            .inspect_wait(&json!({
                "op": "settled",
                "token": token,
            }))
            .as_bool()
            .unwrap_or(false);
        if !settled {
            self.phase = Phase::Verify { token };
            return None;
        }
        let routed = host
            .inspect_wait(&json!({
                "op": "value",
                "token": token,
            }))
            .get("ok")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.after_verify(routed, host)
    }

    fn boat_fare_step(
        &mut self,
        host: &mut dyn Host,
        mut recover: Box<crate::travel::boat_fare::Recover>,
    ) -> Option<bool> {
        match recover.step(host, &mut self.logs) {
            None => {
                self.phase = Phase::BoatFare(recover);
                None
            }
            // Frozen `return WalkExecutor.walkTo(dest, opts)`.
            Some(true) => self.kick_walk(host),
            Some(false) => self.after_baked_ladder(host),
        }
    }

    pub(in crate::travel) fn kick_walk(&mut self, host: &mut dyn Host) -> Option<bool> {
        let allow_teleports = self.allow_teleports
            && here().is_some_and(|me| teleport_span_allows(self.teleport_min_span, me, self.dest));
        match Walk::begin_compat_avoiding(
            self.dest,
            self.radius,
            self.timeout_ms,
            allow_teleports,
            WalkOptions {
                avoid: self.avoid.clone(),
                cross: self.cross.to_vec(),
                allow_prereq_dialogue: self.allow_prereq_dialogue,
                allow_quest_start: self.allow_quest_start,
            },
            host,
        ) {
            Ok(walk) => {
                self.phase = Phase::Walking(walk);
                None
            }
            Err(done) => {
                set_last_outcome(Some(if done {
                    WalkExecutorOutcome::Arrived
                } else {
                    WalkExecutorOutcome::Failed
                }));
                Some(done)
            }
        }
    }

    pub(in crate::travel) fn scene_walk_target(&self, current: WorldTile) -> WorldTile {
        let clamp = |value: i32, around: i32| {
            value.clamp(
                around.saturating_sub(SCENE_CLAMP_TILES),
                around.saturating_add(SCENE_CLAMP_TILES),
            )
        };
        WorldTile {
            x: clamp(self.dest.x, current.x),
            z: clamp(self.dest.z, current.z),
            level: current.level,
        }
    }

    pub(in crate::travel) fn emit_scene_walk(&self, current: WorldTile, host: &mut dyn Host) {
        let target = self.scene_walk_target(current);
        host.emit(InteractReq::WalkTo {
            x: target.x,
            z: target.z,
            level: target.level,
        });
    }

    pub(in crate::travel) fn kick_scene(&mut self, host: &mut dyn Host) -> Option<bool> {
        if host.arrived(self.dest, self.scene_radius) {
            return self.after_scene(host);
        }
        let Some(current) = here() else {
            return Some(false);
        };
        self.emit_scene_walk(current, host);
        let last_issued = scene_now(host);
        host.clock().arm(SCENE_TIMEOUT_MS);
        self.phase = Phase::Scene(SceneStep {
            last_issued,
            last_tile: current,
            delay_left: SCENE_CHECK_TICKS,
        });
        None
    }

    pub(in crate::travel) fn after_baked(&mut self, host: &mut dyn Host) -> Option<bool> {
        // Frozen next-loop order: pending, then withinRadius (N5/N6).
        if interrupted(host) {
            set_last_outcome(Some(WalkExecutorOutcome::Interrupted));
            self.logs
                .push_back("walk interrupted by a runtime event — yielding to the runtime".into());
            return Some(false);
        }
        if host.arrived(self.dest, self.radius) {
            set_last_outcome(Some(WalkExecutorOutcome::Arrived));
            return Some(true);
        }
        if self.recover {
            if let Ok(recover) =
                crate::travel::boat_fare::Recover::start(self.dest, host, &mut self.logs)
            {
                self.phase = Phase::BoatFare(Box::new(recover));
                return None;
            }
        }
        self.after_baked_ladder(host)
    }

    /// The ladder's next action after a baked pass that did not arrive.
    pub(in crate::travel) fn after_baked_ladder(&mut self, host: &mut dyn Host) -> Option<bool> {
        let Some(here) = here() else {
            return Some(false);
        };
        let cur = walk_chebyshev(here, self.dest);
        if cur < self.best_dist {
            self.best_dist = cur;
            self.no_progress = 0;
            return self.kick_walk(host);
        }
        // A low-level settled route may be frozen `'closest'`
        // (`WalkExecutor.ts:316–325`), but frozen resilient arrival is only
        // `isArrived` (`Traversal.ts:118–142`). With no progress,
        // `walkLadder.ts:73–77` advances baked → scene.
        self.kick_scene(host)
    }

    pub(in crate::travel) fn after_scene(&mut self, host: &mut dyn Host) -> Option<bool> {
        let Some(here) = here() else {
            return Some(false);
        };
        let cur = walk_chebyshev(here, self.dest);
        if cur < self.best_dist {
            self.best_dist = cur;
            self.no_progress = 0;
            return self.kick_walk(host);
        }

        // Frozen follows scene with a door / nearby-step unstick
        // (`Traversal.ts:179–189`, `walkLadder.ts:79–86`).
        self.kick_unstick(host)
    }

    pub(in crate::travel) fn kick_unstick(&mut self, host: &mut dyn Host) -> Option<bool> {
        let Some(me) = here() else {
            return Some(false);
        };
        if let Some(door) = pick_helpful_door(me, self.dest, self.radius, unstick_candidates(me)) {
            let Some(op) = door.open.as_deref() else {
                return self.kick_unstick_step(host);
            };
            self.logs.push_back(format!(
                "stalled next to closed '{}' at ({},{}) — opening it",
                door.name, door.tile.x, door.tile.z
            ));
            emit_loc_open(&door, op, host);
            host.clock().arm(UNSTICK_DOOR_MS);
            self.phase = Phase::UnstickDoor {
                tile: door.tile,
                name: door.name,
            };
            return None;
        }
        self.kick_unstick_step(host)
    }

    pub(in crate::travel) fn kick_unstick_step(&mut self, host: &mut dyn Host) -> Option<bool> {
        let Some(me) = here() else {
            return self.after_no_progress_pass(host);
        };
        let step = pick_unstick_step(host, me, self.unstick_dir);
        self.unstick_dir = (self.unstick_dir + 3) % 8;
        if let Some((dx, dz)) = step {
            let target = WorldTile {
                x: me.x + dx,
                z: me.z + dz,
                level: me.level,
            };
            host.emit(InteractReq::WalkTo {
                x: target.x,
                z: target.z,
                level: target.level,
            });
            let last_issued = scene_now(host);
            host.clock().arm(UNSTICK_STEP_MS);
            self.phase = Phase::UnstickStep(UnstickStep {
                target,
                last_issued,
                last_tile: me,
                delay_left: SCENE_CHECK_TICKS,
            });
            return None;
        }
        self.after_unstick_step(host)
    }

    pub(in crate::travel) fn after_unstick_step(&mut self, host: &mut dyn Host) -> Option<bool> {
        let Some(current) = here() else {
            return Some(false);
        };
        let distance = walk_chebyshev(current, self.dest);
        if distance < self.best_dist {
            self.best_dist = distance;
            self.no_progress = 0;
            self.kick_walk(host)
        } else {
            self.after_no_progress_pass(host)
        }
    }

    pub(in crate::travel) fn after_displaced_walk(&mut self, host: &mut dyn Host) -> Option<bool> {
        // Another native walk replaced this wait before its deadline. The
        // timed-out Walk emitted only its fenced AbortWalk; skip the unfenced
        // scene click for this pass. The legacy pass/backoff behavior below
        // may later re-arm, exactly as it did before this scene phase existed.
        self.after_no_progress_pass(host)
    }

    pub(in crate::travel) fn after_no_progress_pass(
        &mut self,
        host: &mut dyn Host,
    ) -> Option<bool> {
        self.no_progress += 1;
        if let Some(max) = self.attempts {
            if self.no_progress >= max {
                self.logs.push_back(format!(
                    "walkResilient: {max} passes made no progress — stopping (bounded caller)"
                ));
                return Some(false);
            }
        }
        if self.no_progress >= UNREACHABLE_PASSES {
            return self.kick_verify(host);
        }
        self.delay_left = backoff_ticks(self.no_progress);
        self.phase = Phase::Backoff;
        None
    }

    /// Frozen `WalkExecutor.probeDest(dest, maxBudget)`
    /// (`Traversal.ts:193–194`, `WalkExecutor.ts:799–816`): one path request
    /// from here with the default policy.
    pub(in crate::travel) fn kick_verify(&mut self, host: &mut dyn Host) -> Option<bool> {
        let Some(me) = here() else {
            return self.after_verify(false, host);
        };
        let token = host
            .inspect_wait(&json!({
                "op": "begin",
                "from": { "x": me.x, "z": me.z, "level": me.level },
                "to": { "x": self.dest.x, "z": self.dest.z, "level": self.dest.level },
                "allow_teleports": false,
                "allow_wilderness": true,
                "allow_bank_fetch": false,
                "avoid": self.avoid,
                "cross": self.cross.as_ref(),
                "timeout_ms": PROBE_TIMEOUT_MS,
            }))
            .as_u64()
            .unwrap_or(0);
        host.emit(InteractReq::InspectRoute {
            x: self.dest.x,
            z: self.dest.z,
            level: self.dest.level,
            from_x: me.x,
            from_z: me.z,
            from_level: me.level,
            allow_teleports: false,
            allow_wilderness: true,
            allow_bank_fetch: false,
            max_expansions: None,
            avoid: self.avoid.clone(),
            cross: self.cross.to_vec(),
            request_id: token,
        });
        self.phase = Phase::Verify { token };
        None
    }

    /// Frozen `judgeProbe` (`walkLadder.ts:111–119`), its log
    /// (`Traversal.ts:195–200`), then the next `advance` (`walkLadder.ts:
    /// 55–59, 66–70`): progress rebakes, a dead probe is unreachable, a
    /// fresh one backs off `backoffTicks(1)` with the passes reset.
    pub(in crate::travel) fn after_verify(
        &mut self,
        routed: bool,
        host: &mut dyn Host,
    ) -> Option<bool> {
        // The host router settles on `dest` itself: a routed probe's
        // terminal is `dest`.
        let terminal = routed.then_some(self.dest);
        let fresh = terminal.is_some() && terminal != self.last_probe_terminal;
        if let Some(terminal) = terminal {
            self.last_probe_terminal = Some(terminal);
        }
        self.logs.push_back(match terminal {
            Some(terminal) if fresh => format!(
                "walkResilient: verify probe fresh (terminal {},{})",
                terminal.x, terminal.z
            ),
            _ => "walkResilient: verify probe dead".to_string(),
        });
        if let Some(me) = here() {
            let cur = walk_chebyshev(me, self.dest);
            if cur < self.best_dist {
                self.best_dist = cur;
                self.no_progress = 0;
                return self.kick_walk(host);
            }
        }
        if !fresh {
            self.logs.push_back(format!(
                "walkResilient: ({},{},{}) unreachable from here — stopping (best {} tiles)",
                self.dest.x, self.dest.z, self.dest.level, self.best_dist
            ));
            set_last_outcome(Some(WalkExecutorOutcome::Unreachable));
            self.unreachable = true;
            return Some(false);
        }
        self.no_progress = 0;
        self.delay_left = backoff_ticks(1);
        self.phase = Phase::Backoff;
        None
    }
}

/// Re-issue the walk to an unstick step's target when the player stalled or
/// the reclick interval passed (`SCENE_RECLICK_MS`).
fn reissue_unstick_walk(host: &mut dyn Host, step: &mut UnstickStep, current: WorldTile) {
    let now = scene_now(host);
    if current == step.last_tile
        || now.saturating_duration_since(step.last_issued)
            >= Duration::from_millis(SCENE_RECLICK_MS)
    {
        host.emit(InteractReq::WalkTo {
            x: step.target.x,
            z: step.target.z,
            level: step.target.level,
        });
        step.last_issued = now;
    }
    step.last_tile = current;
    step.delay_left = SCENE_CHECK_TICKS;
}
