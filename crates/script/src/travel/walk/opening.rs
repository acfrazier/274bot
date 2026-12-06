//! `walkOpening` and the direct click walk.

use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkOpeningArgs {
    pub(in crate::travel) dest: TileArg,
    #[serde(default)]
    pub(in crate::travel) radius: i32,
    #[serde(default)]
    pub(in crate::travel) obstacles: Vec<String>,
    pub(in crate::travel) opts: Option<WalkOpeningOptions>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::travel) struct WalkOpeningOptions {
    pub(in crate::travel) door_step_ticks: Option<f64>,
}

pub(in crate::travel) enum OpeningPhase {
    NeedWalk,
    Walking(Walk),
    Approach { door: WorldTile, walk: Walk },
    Open { door: WorldTile },
    Wait { door: WorldTile },
}

/// What one phase handler of [`WalkOpening::advance`] decides.
enum OpeningFlow {
    /// `advance` returns this result.
    Done(bool),
    /// `advance` returns `None`: the phase is waiting on the host.
    Wait,
    /// The phase finished; `advance` runs the next phase.
    Next,
}

/// Frozen `walkOpening` (`walkOpening.ts:101–161`): eight baked segments,
/// then an openable obstacle within 14. Frozen prefers toward-dest
/// (`walkOpening.ts:127–136`); operator refinement uses the same
/// path-relevant counterfactual as unstick (toward-dest is weaker).
/// The route-less fallback leaves the opened passage to the next segment.
/// Positive `doorStepTicks` requests are refused: the native traveller does not delay the step.
pub struct WalkOpening {
    pub(in crate::travel) dest: WorldTile,
    pub(in crate::travel) radius: i32,
    pub(in crate::travel) obstacles: Vec<String>,
    pub(in crate::travel) segment: u32,
    pub(in crate::travel) phase: OpeningPhase,
    pub(in crate::travel) logs: VecDeque<String>,
    pub(in crate::travel) last_crossing: Option<(u64, u64)>,
    pub(in crate::travel) result: Option<bool>,
    pub(in crate::travel) waiting: bool,
}

impl WalkOpening {
    /// A walk-opening leg another family drives (frozen `Anchor.ts:121–124`).
    pub fn new(dest: WorldTile, radius: i32, obstacles: Vec<String>) -> Self {
        Self {
            dest,
            radius,
            obstacles,
            segment: 0,
            phase: OpeningPhase::NeedWalk,
            logs: VecDeque::new(),
            last_crossing: None,
            result: None,
            waiting: false,
        }
    }

    /// The `walk-opening` family's begin.
    pub fn begin(args: WalkOpeningArgs, host: &mut dyn Host) -> Start<Self, bool> {
        if args
            .opts
            .and_then(|opts| opts.door_step_ticks)
            .is_some_and(|ticks| ticks > 0.0)
        {
            return Start::Refuse(
                "positive doorStepTicks is not supported by the native traveller".into(),
            );
        }
        if interrupted(host) {
            return Start::Done(false);
        }
        let dest = args.dest.world();
        let Some(_) = here() else {
            return Start::Done(false);
        };
        if host.arrived(dest, args.radius) {
            return Start::Done(true);
        }
        Start::Run(Self::new(dest, args.radius, args.obstacles))
    }

    pub fn abort_walk(&self, host: &mut dyn Host) {
        match &self.phase {
            OpeningPhase::Walking(walk) | OpeningPhase::Approach { walk, .. } => walk.abort(host),
            _ => {}
        }
    }

    pub fn pop_log(&mut self) -> Option<String> {
        self.logs.pop_front()
    }

    pub(in crate::travel) fn queue_measured_crossing(&mut self) {
        let token = match &self.phase {
            OpeningPhase::Walking(walk) | OpeningPhase::Approach { walk, .. } => walk.token,
            _ => return,
        };
        with_scene(|scene| {
            let Some(row) = scene.since_login().door_crossing() else {
                return;
            };
            let key = (row.request_id, row.open_sent);
            if row.request_id != token || self.last_crossing == Some(key) {
                return;
            }
            let (Some(opened), Some(stepped), Some(crossed)) = (
                row.opened.checked_sub(row.open_sent),
                row.stepped.checked_sub(row.open_sent),
                row.crossed.checked_sub(row.open_sent),
            ) else {
                return;
            };
            self.last_crossing = Some(key);
            self.logs.push_back(format!(
                "  crossed '{}' at ({},{}) (Open sent tick {}, open +{opened}, stepped +{stepped}, crossed +{crossed})",
                row.name, row.tile.x, row.tile.z, row.open_sent,
            ));
        });
    }

    /// `Some(result)` once the frozen `walkOpening` returned; `None` waits.
    pub fn advance(&mut self, host: &mut dyn Host) -> Option<bool> {
        if interrupted(host) {
            self.abort_walk(host);
            self.logs
                .push_back("walk interrupted by a runtime event — yielding to the runtime".into());
            return Some(false);
        }
        // The arrival page can also carry the crossing that finished this segment.
        if host.has(LOG) {
            self.queue_measured_crossing();
        }
        if host.arrived(self.dest, self.radius) {
            return Some(true);
        }
        loop {
            match self.step_phase(host) {
                OpeningFlow::Done(result) => return Some(result),
                OpeningFlow::Wait => return None,
                OpeningFlow::Next => {}
            }
        }
    }

    /// Take the current phase and run its handler, which restores or replaces it.
    fn step_phase(&mut self, host: &mut dyn Host) -> OpeningFlow {
        match std::mem::replace(&mut self.phase, OpeningPhase::NeedWalk) {
            OpeningPhase::NeedWalk => self.begin_segment(host),
            OpeningPhase::Walking(walk) => self.walking(host, walk),
            OpeningPhase::Approach { door, walk } => self.approach(host, door, walk),
            OpeningPhase::Open { door } => self.open_door(host, door),
            OpeningPhase::Wait { door } => self.wait_open(host, door),
        }
    }

    fn begin_segment(&mut self, host: &mut dyn Host) -> OpeningFlow {
        if self.segment >= OPENING_SEGMENTS {
            return OpeningFlow::Done(host.arrived(self.dest, self.radius));
        }
        match Walk::begin_opening_segment(
            self.dest,
            self.radius,
            BAKED_TIMEOUT_MS,
            true,
            host,
        ) {
            Ok(walk) => {
                self.phase = OpeningPhase::Walking(walk);
                OpeningFlow::Wait
            }
            Err(done) => OpeningFlow::Done(done),
        }
    }

    fn walking(&mut self, host: &mut dyn Host, walk: Walk) -> OpeningFlow {
        if walk.step(host).is_none() {
            self.phase = OpeningPhase::Walking(walk);
            return OpeningFlow::Wait;
        }
        if host.arrived(self.dest, self.radius) {
            return OpeningFlow::Done(true);
        }
        let Some(me) = here() else {
            return OpeningFlow::Done(false);
        };
        let Some(door) = pick_opening_door(host, me, self.dest, self.radius, &self.obstacles)
        else {
            return OpeningFlow::Done(false);
        };
        let tile = door.tile;
        let Some((stand, radius)) = door_walk(host, &door) else {
            self.phase = OpeningPhase::Open { door: tile };
            return OpeningFlow::Next;
        };
        self.logs.push_back(format!(
            "walking to {} at {},{} to open it",
            door.name, tile.x, tile.z
        ));
        match Walk::begin_opening_segment(stand, radius, OPENING_DOOR_WALK_MS, false, host) {
            Ok(walk) => {
                self.phase = OpeningPhase::Approach { door: tile, walk };
                OpeningFlow::Wait
            }
            Err(true) => {
                self.phase = OpeningPhase::Open { door: tile };
                OpeningFlow::Next
            }
            Err(false) => OpeningFlow::Done(false),
        }
    }

    fn approach(&mut self, host: &mut dyn Host, door: WorldTile, walk: Walk) -> OpeningFlow {
        if walk.step(host).is_none() {
            self.phase = OpeningPhase::Approach { door, walk };
            return OpeningFlow::Wait;
        }
        self.phase = OpeningPhase::Open { door };
        OpeningFlow::Next
    }

    fn open_door(&mut self, host: &mut dyn Host, door: WorldTile) -> OpeningFlow {
        let Some(shut) = shut_obstacle_at(door, &self.obstacles) else {
            self.segment += 1;
            return OpeningFlow::Next;
        };
        let Some(op) = shut.open.as_deref() else {
            self.segment += 1;
            return OpeningFlow::Next;
        };
        self.logs
            .push_back(format!("opening {} at {},{}", shut.name, door.x, door.z));
        emit_loc_open(&shut, op, host);
        host.clock().arm(OPEN_WAIT_MS);
        self.phase = OpeningPhase::Wait { door };
        OpeningFlow::Wait
    }

    fn wait_open(&mut self, host: &mut dyn Host, door: WorldTile) -> OpeningFlow {
        if !obstacle_still_shut(door, &self.obstacles) || host.clock().bound_reached() {
            self.segment += 1;
            return OpeningFlow::Next;
        }
        self.phase = OpeningPhase::Wait { door };
        OpeningFlow::Wait
    }

    /// One `walk-opening` family step.
    pub fn poll(&mut self, host: &mut dyn Host, threw: bool) -> Poll<bool> {
        if host.user_move_intent_interrupted() {
            self.abort_walk(host);
            return Poll::Done(false);
        }
        if threw {
            return Poll::Fail;
        }
        self.drain_polls(host)
    }

    fn drain_polls(&mut self, host: &mut dyn Host) -> Poll<bool> {
        loop {
            if let Some(line) = self.pop_log() {
                if host.has(LOG) {
                    return Poll::Log(line);
                }
                continue;
            }
            if let Some(result) = self.result {
                return Poll::Done(result);
            }
            if std::mem::take(&mut self.waiting) {
                return Poll::Wait;
            }
            match self.advance(host) {
                Some(result) => self.result = Some(result),
                None if self.logs.is_empty() => return Poll::Wait,
                None => self.waiting = true,
            }
        }
    }
}

/// Frozen `DirectNavigator.walk` (`DirectNavigator.ts:9–26`): clamp the
/// target to 48 tiles around the player, `toLocal` it against the posted
/// scene window (false when there is no player tile or it falls outside),
/// and one scene click on the player's plane (`Input.walk(lx, lz)`).
pub(in crate::travel) fn scene_click(dest: WorldTile, host: &mut dyn Host) -> bool {
    let Some(me) = here() else {
        return false;
    };
    let clamp = |value: i32, around: i32| {
        value.clamp(
            around.saturating_sub(SCENE_CLAMP_TILES),
            around.saturating_add(SCENE_CLAMP_TILES),
        )
    };
    let target = WorldTile {
        x: clamp(dest.x, me.x),
        z: clamp(dest.z, me.z),
        level: me.level,
    };
    let in_scene = with_reach_view(host, |view| {
        let lx = target.x - view.base_x;
        let lz = target.z - view.base_z;
        view.available && lx >= 0 && lz >= 0 && lx < view.width && lz < view.height
    });
    if !in_scene {
        return false;
    }
    host.emit(InteractReq::WalkTo {
        x: target.x,
        z: target.z,
        level: target.level,
    });
    true
}

#[derive(Deserialize)]
pub struct DirectClickArgs {
    pub(in crate::travel) dest: TileArg,
}

/// Frozen synchronous `DirectNavigator.walk(dest)`: the
/// `direct-walk-click` family, settled in its begin.
pub fn direct_click(args: DirectClickArgs, host: &mut dyn Host) -> bool {
    scene_click(args.dest.world(), host)
}

/// Frozen `DirectNavigator.walkTo` positional defaults (`DirectNavigator.ts:28`).
pub(in crate::travel) fn direct_radius() -> i32 {
    2
}

pub(in crate::travel) fn direct_timeout_ms() -> u64 {
    45_000
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectWalkArgs {
    pub(in crate::travel) dest: TileArg,
    #[serde(default = "direct_radius")]
    pub(in crate::travel) radius: i32,
    #[serde(default = "direct_timeout_ms")]
    pub(in crate::travel) timeout_ms: u64,
}

/// Frozen `DirectNavigator.walkTo(dest, radius, timeoutMs)`
/// (`DirectNavigator.ts:28–54`): until the deadline, every two ticks,
/// arrival (`isArrived`) ends true; otherwise the scene click is reissued
/// when 2400 ms passed or the player did not move.
pub struct DirectWalk {
    pub(in crate::travel) dest: WorldTile,
    pub(in crate::travel) radius: i32,
    pub(in crate::travel) last_issued: Option<Instant>,
    pub(in crate::travel) last_tile: Option<WorldTile>,
    pub(in crate::travel) delay_left: u8,
}

impl DirectWalk {
    /// One frozen loop body after the deadline check.
    pub(in crate::travel) fn iterate(&mut self, host: &mut dyn Host) -> Option<bool> {
        let Some(me) = here() else {
            return Some(false);
        };
        if host.arrived(self.dest, self.radius) {
            return Some(true);
        }
        let now = scene_now(host);
        let stalled = self
            .last_tile
            .is_some_and(|last| last.x == me.x && last.z == me.z);
        let due = self.last_issued.is_none_or(|at| {
            now.saturating_duration_since(at) > Duration::from_millis(SCENE_RECLICK_MS)
        });
        if due || stalled {
            scene_click(self.dest, host);
            self.last_issued = Some(now);
        }
        self.last_tile = Some(me);
        self.delay_left = SCENE_CHECK_TICKS;
        None
    }

    pub fn begin(args: DirectWalkArgs, host: &mut dyn Host) -> Start<Self, bool> {
        if interrupted(host) {
            return Start::Done(false);
        }
        // `while (performance.now() < deadline)` never runs a zero bound.
        if args.timeout_ms == 0 {
            return Start::Done(false);
        }
        host.clock().arm(args.timeout_ms);
        let mut walk = Self {
            dest: args.dest.world(),
            radius: args.radius,
            last_issued: None,
            last_tile: here(),
            delay_left: 0,
        };
        match walk.iterate(host) {
            Some(done) => Start::Done(done),
            None => Start::Run(walk),
        }
    }

    pub fn poll(&mut self, host: &mut dyn Host) -> Poll<bool> {
        if interrupted(host) {
            return Poll::Done(false);
        }
        if self.delay_left > 1 {
            self.delay_left -= 1;
            return Poll::Wait;
        }
        if host.clock().bound_reached() {
            return Poll::Done(false);
        }
        match self.iterate(host) {
            Some(done) => Poll::Done(done),
            None => Poll::Wait,
        }
    }
}
