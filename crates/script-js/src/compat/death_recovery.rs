//! Rust-owned DeathRecovery: the death latch and the recovery run.
//!
//! - The latch reads the posted game chat from the isolate scene: only a
//!   *new* death line (a seq past the first observation) latches; seeded,
//!   old and duplicate chat does not.
//! - `validate` is one typed helper (`load/bank_tasks_v8.rs`): it observes
//!   ([`observe`]), fires the caller's `onDeath` for each new death line, and, as
//!   frozen `validate` on every pass while the death is latched (and no
//!   run is live), clears the latch and fires `onRecovered` when the posted
//!   tile is within Chebyshev `radius` of the anchor ([`near`],
//!   [`recover`]); otherwise it answers due and `execute` runs (again). A
//!   death beside the anchor therefore recovers at once, with no run.
//! - The `death_recovery` [`crate::machine`] family is frozen `execute`:
//!   wait for the respawn (bounded 20 s), three ticks, then the caller's
//!   `walkBack` or a walk to the anchor. Neither result is read.

use crate::machine::{self, Begin, Call, Cx, Family, Reply, Step};
use crate::materialize::reach_query::arrived;
use crate::scene::observed::{self, ChatLine};
use api::snapshot::WorldTile as Tile;
use script::interact::InteractReq;
use serde::Deserialize;
use serde_json::Value;
use std::cell::RefCell;

pub const WALK_BOUND_MS: u64 = 60_000;
pub const RESPAWN_WAIT_MS: u64 = 20_000;
pub const RESPAWN_TICKS: u64 = 3;
pub const DEFAULT_RADIUS: i32 = 6;

/// One DeathRecovery instance's death cursor and recovery flag.
struct Latch {
    cursor: script::native::death::DeathLatch,
    latched: bool,
}

impl Latch {
    fn new() -> Self {
        Self {
            cursor: script::native::death::DeathLatch::default(),
            latched: false,
        }
    }

    /// Observe a new death event, including while recovery is already latched.
    fn observe(&mut self, lines: &[ChatLine]) -> bool {
        let died = self
            .cursor
            .observe_lines(|| lines.iter().map(|line| (line.seq, line.text.as_ref())));
        self.latched |= died;
        died
    }
}

struct InstanceLatch {
    instance: v8::Global<v8::Object>,
    latch: Latch,
}

thread_local! {
    static LATCHES: RefCell<Vec<InstanceLatch>> = const { RefCell::new(Vec::new()) };
}

fn with_latch<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Object>,
    f: impl FnOnce(&mut Latch) -> R,
) -> R {
    LATCHES.with(|latches| {
        let mut latches = latches.borrow_mut();
        let index = latches.iter().position(|entry| {
            v8::Local::new(scope, &entry.instance).strict_equals(instance.into())
        });
        let index = index.unwrap_or_else(|| {
            latches.push(InstanceLatch {
                instance: v8::Global::new(scope, instance),
                latch: Latch::new(),
            });
            latches.len() - 1
        });
        f(&mut latches[index].latch)
    })
}

/// What `validate` read: whether a new death arrived, and the posted tile to
/// check against the anchor (latched, no run live, a tile posted).
pub(crate) struct Observed {
    pub(crate) died: bool,
    pub(crate) check_from: Option<Tile>,
}

/// `DeathRecovery.validate`'s first half: observe the posted chat for one task.
pub(crate) fn observe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Object>,
) -> Observed {
    let (died, here, latched) = observed::with(|scene| {
        let session = scene.since_login();
        let lines = session.chat_lines().map(Vec::as_slice).unwrap_or_default();
        let (died, latched) = with_latch(scope, instance, |latch| {
            let died = latch.observe(lines);
            (died, latch.latched)
        });
        let here = session.here().map(|t| Tile {
            x: t.x,
            z: t.z,
            level: t.level,
        });
        (died, here, latched)
    });
    Observed {
        died,
        check_from: check_from(latched, here),
    }
}

fn check_from(latched: bool, here: Option<Tile>) -> Option<Tile> {
    here.filter(|_| latched && !machine::live(DeathRecovery::NAME))
}

fn due_while_idle(latched: bool) -> bool {
    latched && !machine::live(DeathRecovery::NAME)
}

/// Frozen `near(home, anchor, radius)`: the anchor's level strictly equal,
/// then `Math.abs(home.x - anchor.x) <= r` and the same for `z`, over the
/// caller's numbers (`None` level: not a number, never equal).
pub(crate) fn near(home: Tile, level: Option<f64>, x: f64, z: f64, radius: f64) -> bool {
    level == Some(f64::from(home.level))
        && (f64::from(home.x) - x).abs() <= radius
        && (f64::from(home.z) - z).abs() <= radius
}

pub(crate) fn normalized_radius(radius: Option<f64>) -> i32 {
    radius
        .filter(|radius| {
            radius.is_finite()
                && radius.fract() == 0.0
                && *radius >= f64::from(i32::MIN)
                && *radius <= f64::from(i32::MAX)
        })
        .map(|radius| radius as i32)
        .unwrap_or(DEFAULT_RADIUS)
}

/// Frozen `this.died = false` (the caller then fires `onRecovered`).
pub(crate) fn recover<'s>(scope: &mut v8::PinScope<'s, '_>, instance: v8::Local<'s, v8::Object>) {
    with_latch(scope, instance, |latch| latch.latched = false);
}

/// `return this.died`, while no recovery run is live.
pub(crate) fn due<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Object>,
) -> bool {
    due_while_idle(with_latch(scope, instance, |latch| latch.latched))
}

pub fn on_reset() {
    LATCHES.with(|latches| latches.borrow_mut().clear());
}
#[derive(Deserialize)]
pub(crate) struct RecoveryArgs {
    #[serde(default)]
    anchor: Value,
    #[serde(default)]
    radius: Value,
}

const WALK_BACK: usize = 0;

enum Phase {
    Respawn,
    Ticks(u64),
    WalkBack { asked: bool },
    Walk,
    Walking,
}

/// One awaited frozen `DeathRecovery.execute`.
pub(crate) struct DeathRecovery {
    anchor: Option<Tile>,
    radius: i32,
    phase: Phase,
}

fn posted_tick() -> u64 {
    observed::with(|scene| scene.tick().unwrap_or(0))
}

fn read_anchor(value: &Value) -> Option<Tile> {
    let tile = value.get("tile").unwrap_or(value);
    Some(Tile {
        x: i32::try_from(tile.get("x")?.as_i64()?).ok()?,
        z: i32::try_from(tile.get("z")?.as_i64()?).ok()?,
        level: i32::try_from(tile.get("level")?.as_i64()?).ok()?,
    })
}

impl Family for DeathRecovery {
    const NAME: &'static str = "death_recovery";
    /// Frozen awaits `walkBack`. `onRecovered` belongs to `validate`.
    const CALLBACKS: &'static [&'static str] = &["walkBack"];
    type Args = RecoveryArgs;
    type Output = Value;

    fn begin(args: RecoveryArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        let anchor = read_anchor(&args.anchor);
        if anchor.is_none() && !cx.has(WALK_BACK) {
            return Begin::Done(Value::Null);
        }
        cx.clock().arm(RESPAWN_WAIT_MS);
        Begin::Run(Self {
            anchor,
            radius: normalized_radius(args.radius.as_f64()),
            phase: Phase::Respawn,
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        loop {
            match self.phase {
                Phase::Respawn => {
                    let respawned = observed::with(|scene| {
                        let session = scene.since_login();
                        session.ingame().unwrap_or(false) && session.here().is_some()
                    });
                    if !respawned && !cx.clock().bound_reached() {
                        return Step::Wait;
                    }
                    // Frozen: the respawn wait's result is not read.
                    self.phase = Phase::Ticks(posted_tick().saturating_add(RESPAWN_TICKS));
                }
                Phase::Ticks(due) => {
                    if posted_tick() < due {
                        return Step::Wait;
                    }
                    self.phase = if cx.has(WALK_BACK) {
                        Phase::WalkBack { asked: false }
                    } else {
                        Phase::Walk
                    };
                }
                Phase::WalkBack { asked: false } => {
                    self.phase = Phase::WalkBack { asked: true };
                    return Step::Call(Call {
                        hook: WALK_BACK,
                        args: Vec::new(),
                    });
                }
                Phase::WalkBack { asked: true } => {
                    if let Some(Reply::Threw(thrown)) = cx.reply() {
                        return Step::Fail(thrown);
                    }
                    // Frozen ignores walkBack's result: validate decides.
                    return Step::Done(Value::Null);
                }
                Phase::Walk => {
                    let Some(anchor) = self.anchor else {
                        return Step::Done(Value::Null);
                    };
                    // Frozen `walkResilient` returns at once when arrived.
                    if arrived(anchor, self.radius) {
                        return Step::Done(Value::Null);
                    }
                    cx.clock().arm(WALK_BOUND_MS);
                    cx.emit(InteractReq::WalkNear {
                        x: anchor.x,
                        z: anchor.z,
                        level: anchor.level,
                        radius: self.radius,
                        compat_tile_intent: true,
                        allow_teleports: false,
                        allow_wilderness: true,
                        allow_bank_fetch: true,
                        request_id: 0,
                        track_door_crossing: false,
                        avoid: Vec::new(),
                        cross: Vec::new(),
                        allow_prereq_dialogue: None,
                        allow_quest_start: None,
                    });
                    self.phase = Phase::Walking;
                    return Step::Wait;
                }
                Phase::Walking => {
                    let Some(anchor) = self.anchor else {
                        return Step::Done(Value::Null);
                    };
                    // The walk's own result is not read: validate decides.
                    if arrived(anchor, self.radius) || cx.clock().bound_reached() {
                        return Step::Done(Value::Null);
                    }
                    return Step::Wait;
                }
            }
        }
    }
}
