//! Frozen `createReturnToAnchorTask(...).execute` (`Anchor.ts:101–127`): the
//! `return-to-anchor` family's core.
//!
//! JavaScript sets the status, resolves the camp tile and awaits one run.
//! Rust owns the order of the frozen legs:
//! - inside the arrive disk (`Tile.distanceTo <= arriveRadius`) nothing
//!   walks (`Anchor.ts:106–109`);
//! - past `longRangeTiles` (when positive) one `walkResilient(anchor,
//!   { radius: arriveRadius, timeoutMs })` leg runs first, and ends the task
//!   when it lands in the disk (`Anchor.ts:110–120`);
//! - with `obstacles` the approach is `walkOpening(anchor, arriveRadius,
//!   obstacles)` (`Anchor.ts:121–124`);
//! - otherwise one baked `Traversal.walkTo(anchor, { radius: arriveRadius,
//!   timeoutMs })` (`Anchor.ts:125`), `timeoutMs` defaulting to 90 s
//!   (`Anchor.ts:89`).
//!
//! The resilient and walkTo legs log with the frozen two-space prefix;
//! walkOpening logs bare (`Anchor.ts:103, 114, 122, 125`). Every walking
//! tick pumps the `sustain` hook, as frozen `WalkExecutor.followPath` and the
//! ladder run `Sustain.run()` each iteration (`WalkExecutor.ts:853`,
//! `Traversal.ts:130`). Frozen `execute` resolves `void`.

use super::hook::{LOG, SUSTAIN};
use super::walk::{here, interrupted, Resilient, Walk, WalkOpening, WalkOptions};
use super::{Host, Poll, TileArg};
use crate::task::Start;
use api::snapshot::WorldTile;
use serde::Deserialize;
use std::collections::VecDeque;

/// Frozen `opts.arriveRadius ?? 8` (`Anchor.ts:88`).
const ARRIVE_RADIUS: i32 = 8;
/// Frozen `opts.timeoutMs ?? 90_000` (`Anchor.ts:89`).
const TIMEOUT_MS: u64 = 90_000;

fn default_arrive_radius() -> i32 {
    ARRIVE_RADIUS
}

fn default_timeout_ms() -> u64 {
    TIMEOUT_MS
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReturnToAnchorArgs {
    anchor: TileArg,
    #[serde(default = "default_arrive_radius")]
    arrive_radius: i32,
    #[serde(default = "default_timeout_ms")]
    timeout_ms: u64,
    #[serde(default)]
    obstacles: Vec<String>,
    #[serde(default)]
    long_range_tiles: i32,
}

/// Frozen `Tile.distanceTo` (`Tile.ts:18–25`): Chebyshev, far off another
/// level.
fn distance_to(a: WorldTile, b: WorldTile) -> i32 {
    let xz = (a.x - b.x).abs().max((a.z - b.z).abs());
    if a.level == b.level {
        xz
    } else {
        1_000_000 + xz
    }
}

enum Leg {
    Start,
    Long(Resilient),
    Opening(WalkOpening),
    WalkTo(Walk),
}

/// One frozen return-to-anchor `execute`.
pub struct ReturnToAnchor {
    anchor: WorldTile,
    arrive_radius: i32,
    timeout_ms: u64,
    obstacles: Vec<String>,
    long_range_tiles: i32,
    leg: Leg,
    logs: VecDeque<String>,
    done: bool,
    /// This tick's advance already ended waiting (a log was written after).
    waiting: bool,
    pumped: bool,
}

impl ReturnToAnchor {
    pub fn begin(args: ReturnToAnchorArgs) -> Start<Self, ()> {
        let anchor = args.anchor.world();
        // Already inside the arrive disk: do not micro-walk the pin.
        if here().is_some_and(|me| distance_to(anchor, me) <= args.arrive_radius) {
            return Start::Done(());
        }
        Start::Run(Self {
            anchor,
            arrive_radius: args.arrive_radius,
            timeout_ms: args.timeout_ms,
            // Frozen `.map(s => s.trim().toLowerCase()).filter(Boolean)`.
            obstacles: args
                .obstacles
                .iter()
                .map(|name| name.trim().to_lowercase())
                .filter(|name| !name.is_empty())
                .collect(),
            long_range_tiles: args.long_range_tiles,
            leg: Leg::Start,
            logs: VecDeque::new(),
            done: false,
            waiting: false,
            pumped: false,
        })
    }

    /// One family step; `threw` is whether the hook this row last called
    /// rejected.
    pub fn poll(&mut self, host: &mut dyn Host, threw: bool) -> Poll<()> {
        if host.user_move_intent_interrupted() {
            self.abort_leg(host);
            return Poll::Done(());
        }
        if threw {
            return Poll::Fail;
        }
        loop {
            if let Some(poll) = self.next_step(host) {
                return poll;
            }
        }
    }

    /// Stops the leg in flight when the user's move intent interrupts the task.
    fn abort_leg(&self, host: &mut dyn Host) {
        match &self.leg {
            Leg::Start => {}
            Leg::Long(long) => {
                if let Some(stop) = long.release() {
                    host.emit(stop);
                }
            }
            Leg::Opening(opening) => opening.abort_walk(host),
            Leg::WalkTo(walk) => walk.abort(host),
        }
    }

    /// One pass of the poll loop: `Some` ends this poll with that result, `None`
    /// runs the loop again.
    fn next_step(&mut self, host: &mut dyn Host) -> Option<Poll<()>> {
        if let Some(line) = self.logs.pop_front() {
            return host.has(LOG).then_some(Poll::Log(line));
        }
        if self.done {
            return Some(Poll::Done(()));
        }
        if std::mem::take(&mut self.waiting) {
            self.pumped = false;
            return Some(Poll::Wait);
        }
        if !self.pumped && host.has(SUSTAIN) {
            self.pumped = true;
            return Some(Poll::Sustain);
        }
        if self.advance(host) {
            self.done = true;
            None
        } else if self.logs.is_empty() {
            self.pumped = false;
            Some(Poll::Wait)
        } else {
            self.waiting = true;
            None
        }
    }

    /// `true` once the frozen `execute` returned.
    fn advance(&mut self, host: &mut dyn Host) -> bool {
        match std::mem::replace(&mut self.leg, Leg::Start) {
            Leg::Start => self.advance_start(host),
            Leg::Long(long) => self.advance_long(long, host),
            Leg::Opening(opening) => self.advance_opening(opening, host),
            Leg::WalkTo(walk) => self.advance_walk(walk, host),
        }
    }

    /// The first leg: a long walk when the anchor is past `longRangeTiles`,
    /// otherwise the local approach.
    fn advance_start(&mut self, host: &mut dyn Host) -> bool {
        let far = here().is_some_and(|me| {
            self.long_range_tiles > 0 && distance_to(self.anchor, me) > self.long_range_tiles
        });
        if !far {
            return self.approach(host);
        }
        let long = Resilient::new(
            self.anchor,
            self.arrive_radius,
            self.timeout_ms,
            None,
            false,
        );
        match long.start(host) {
            Ok(long) => {
                self.leg = Leg::Long(long);
                false
            }
            Err(_) => self.after_long(host),
        }
    }

    fn advance_long(&mut self, mut long: Resilient, host: &mut dyn Host) -> bool {
        let out = long.step(host);
        while let Some(line) = long.pop_log() {
            self.logs.push_back(format!("  {line}"));
        }
        if out.is_none() {
            self.leg = Leg::Long(long);
            return false;
        }
        self.after_long(host)
    }

    fn advance_opening(&mut self, mut opening: WalkOpening, host: &mut dyn Host) -> bool {
        let out = opening.advance(host);
        while let Some(line) = opening.pop_log() {
            self.logs.push_back(line);
        }
        if out.is_none() {
            self.leg = Leg::Opening(opening);
            return false;
        }
        true
    }

    fn advance_walk(&mut self, walk: Walk, host: &mut dyn Host) -> bool {
        // Frozen `followPath` yields to a pending event
        // (`WalkExecutor.ts:845–847, 360–363`).
        if interrupted(host) {
            walk.abort(host);
            self.logs
                .push_back("  walk interrupted — a random event is being handled".into());
            return true;
        }
        if walk.step(host).is_none() {
            self.leg = Leg::WalkTo(walk);
            return false;
        }
        true
    }

    /// Frozen `Anchor.ts:116–119`: the long leg that landed in the disk ends
    /// the task; otherwise the local approach follows.
    fn after_long(&mut self, host: &mut dyn Host) -> bool {
        if interrupted(host) {
            return true;
        }
        if here().is_some_and(|me| distance_to(self.anchor, me) <= self.arrive_radius) {
            return true;
        }
        self.approach(host)
    }

    /// Frozen `Anchor.ts:121–125`.
    fn approach(&mut self, host: &mut dyn Host) -> bool {
        if interrupted(host) {
            return true;
        }
        if !self.obstacles.is_empty() {
            self.leg = Leg::Opening(WalkOpening::new(
                self.anchor,
                self.arrive_radius,
                std::mem::take(&mut self.obstacles),
            ));
            return self.advance(host);
        }
        match Walk::begin_compat_avoiding(
            self.anchor,
            self.arrive_radius,
            self.timeout_ms,
            false,
            WalkOptions::default(),
            host,
        ) {
            Ok(walk) => {
                self.leg = Leg::WalkTo(walk);
                false
            }
            Err(_) => true,
        }
    }
}
