//! The `Traversal.walkResilient` entry point over [`Resilient`].

use super::*;

/// Frozen `Traversal.walkResilient(dest, opts)`: the `walk-resilient`
/// family's core.
pub struct WalkResilient {
    pub(in crate::travel) drive: Resilient,
    pub(in crate::travel) pumped: bool,
    pub(in crate::travel) result: Option<bool>,
    pub(in crate::travel) waiting: bool,
}

impl WalkResilient {
    pub fn begin(args: WalkResilientArgs, host: &mut dyn Host) -> Start<Self, bool> {
        reset_executor_status();
        if let Some(reason) = avoid_refusal(&args.opts.avoid_zones) {
            set_last_outcome(Some(WalkExecutorOutcome::Failed));
            return Start::Refuse(reason);
        }
        match Self::open(args.tile.world(), args.opts, host) {
            Ok(walk) => Start::Run(walk),
            Err(done) => Start::Done(done),
        }
    }

    /// `walkResilient(dest, { radius, timeoutMs })`, begun the way
    /// `Traversal.walkResilient` starts the family: a leg another family
    /// drives.
    pub(in crate::travel) fn leg(
        dest: WorldTile,
        radius: i32,
        timeout_ms: u64,
        host: &mut dyn Host,
    ) -> Result<Self, bool> {
        reset_executor_status();
        Self::open(
            dest,
            WalkResilientOpts {
                radius,
                timeout_ms: Some(timeout_ms),
                ..WalkResilientOpts::default()
            },
            host,
        )
    }

    pub(in crate::travel) fn open(dest: WorldTile, opts: WalkResilientOpts, host: &mut dyn Host) -> Result<Self, bool> {
        if interrupted(host) {
            set_last_outcome(Some(WalkExecutorOutcome::Interrupted));
            return Err(false);
        }
        let radius = opts.radius;
        if here().is_none() {
            set_last_outcome(Some(WalkExecutorOutcome::Failed));
            return Err(false);
        }
        if host.arrived(dest, radius) {
            set_last_outcome(Some(WalkExecutorOutcome::Arrived));
            return Err(true);
        }
        let drive = Resilient::new(
            dest,
            radius,
            opts.timeout_ms.unwrap_or(BAKED_TIMEOUT_MS),
            opts.attempts,
            resolve_teleports(opts.use_teleport_catalog, opts.policy.use_teleports),
        )
        .with_scene_radius(opts.scene_radius.unwrap_or(radius.saturating_add(1)))
        .with_teleport_min_span(opts.policy.distance_before_teleport.unwrap_or(0))
        .with_cross(opts.cross_zones)
        .with_prereq_permissions(opts.allow_prereq_dialogue, opts.allow_quest_start)
        .with_avoid(opts.avoid_zones);
        Ok(Self {
            drive,
            pumped: false,
            result: None,
            waiting: false,
        })
    }

    pub fn release(&self) -> Option<InteractReq> {
        self.drive.release()
    }

    /// One family step; `threw` is whether the hook this row last called
    /// rejected.
    pub fn poll(&mut self, host: &mut dyn Host, threw: bool) -> Poll<bool> {
        if host.user_move_intent_interrupted() {
            set_last_outcome(Some(WalkExecutorOutcome::Interrupted));
            if let Some(stop) = self.drive.release() {
                host.emit(stop);
            }
            return Poll::Done(false);
        }
        if threw {
            set_last_outcome(Some(WalkExecutorOutcome::Failed));
            return Poll::Fail;
        }
        self.drain(host)
    }

    fn drain(&mut self, host: &mut dyn Host) -> Poll<bool> {
        loop {
            if let Some(line) = self.drive.pop_log() {
                if host.has(LOG) {
                    return Poll::Log(line);
                }
                continue;
            }
            if let Some(result) = self.result {
                return Poll::Done(result);
            }
            if std::mem::take(&mut self.waiting) {
                self.pumped = false;
                return Poll::Wait;
            }
            if self.take_sustain_pump(host) {
                return Poll::Sustain;
            }
            match self.drive.step(host) {
                Some(result) => {
                    self.record_drive_outcome(host, result);
                    self.result = Some(result);
                }
                None if self.drive.logs.is_empty() => {
                    self.pumped = false;
                    return Poll::Wait;
                }
                None => self.waiting = true,
            }
        }
    }

    /// Frozen `await Sustain.run()` (`Traversal.ts:130`); hunt-wait-fed
    /// pumps the same hook so cards that eat during walks keep eating.
    /// True when this step should pump, once per wait.
    fn take_sustain_pump(&mut self, host: &dyn Host) -> bool {
        if self.pumped || !host.has(SUSTAIN) {
            return false;
        }
        self.pumped = true;
        true
    }

    /// Set the last walk outcome for a finished drive whose result is `result`.
    fn record_drive_outcome(&self, host: &dyn Host, result: bool) {
        if result {
            if last_outcome() != Some("blocked") {
                set_last_outcome(Some(
                    if host.arrived(self.drive.dest, self.drive.radius) {
                        WalkExecutorOutcome::Arrived
                    } else {
                        WalkExecutorOutcome::Closest
                    },
                ));
            }
        } else if self.drive.unreachable {
            set_last_outcome(Some(WalkExecutorOutcome::Unreachable));
        } else if !matches!(last_outcome(), Some("interrupted" | "budget")) {
            set_last_outcome(Some(WalkExecutorOutcome::Failed));
        }
    }
}
