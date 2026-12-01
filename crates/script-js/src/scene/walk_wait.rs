//! Isolate-owned matching for a single native walk wait.
//!
//! The host publishes a bounded walk outcome on the FlatBuffer snapshot.
//! This module decides whether that outcome, or actual arrival, settles the
//! wait. JavaScript only marshals arguments and awaits the callback.
//!
//! Correlation is the isolate-allocated request id (`Wait.token`), carried on
//! the existing FlatBuffer walk request and echoed in the host outcome. Tokens
//! are process-wide so a Stop/Start or watchdog restart cannot reuse token 1
//! against an uncleared host outcome or a late old worker. `route_generation`
//! stays the host worker / retained-route token and is not used to match waits.
//!
//! A late outcome from an earlier same-target request cannot settle a new
//! wait: request ids differ, and a leftover outcome observed before `begin`
//! cannot match even if ids collide after rollover. Host coalescing keeps the
//! in-flight id and fail-closes a distinct nonzero wait. Request id `0`
//! (old buffers / ctx.walk) never settles a wait.
//!
//! Mid-follow Stall / Refused / Blocked / GaveUp publish the armed request
//! id as failed. The end of the armed walk's route publishes it as not
//! failed: frozen `WalkExecutor` returns true at the path terminal even when
//! `isArrived` is false there (`WalkExecutor.ts:316-325`, `'closest'`).
//! Arrival is [`api::query::is_arrived`] over the posted reach view. This
//! isolate wait serves legacy/compat walks, which carry no loc identity and
//! intentionally keep tile-anchor semantics; native Walk requests select
//! their tile or explicit-loc predicate in the native Walk adapter. Genuinely
//! pending follow (`None`) keeps the caller timeout.

use crate::scene::observed::{self, Scene};
use crate::wire::Snapshot;
use api::snapshot::WorldTile;
use script::native::walk_wait::{HostOutcome, Observation, WalkKey, WalkSlot};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering};

/// JS `Number` cannot uniquely represent integers above this.
const JS_MAX_SAFE: u64 = (1 << 53) - 1;
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

pub(crate) fn alloc_token(avoid: u64) -> u64 {
    loop {
        let cur = NEXT_TOKEN.load(Ordering::Relaxed);
        let token = match cur {
            0 => 1,
            n if n > JS_MAX_SAFE => 1,
            n => n,
        };
        let next = if token >= JS_MAX_SAFE { 1 } else { token + 1 };
        if NEXT_TOKEN
            .compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            continue;
        }
        if token != avoid {
            return token;
        }
    }
}

thread_local! {
    static SLOT: RefCell<WalkSlot> = const { RefCell::new(WalkSlot::new()) };
    static INTENT_BASELINE: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
    /// The last queued walk discarded by a kept reconnect must be requested
    /// again by its live wait, not replayed from the old host queue.
    static REARM_DISCARDED: Cell<u64> = const { Cell::new(0) };
    static FORCE_REPATH: Cell<bool> = const { Cell::new(false) };
}

/// The host's last published outcome, or the empty one before any.
fn posted(scene: &Scene) -> HostOutcome {
    scene
        .latest()
        .walk_outcome()
        .map_or(HostOutcome::empty(), |o| HostOutcome {
            seq: o.seq,
            generation: o.generation,
            request_id: o.request_id,
            failed: o.failed,
            blocked: o.blocked,
            no_path: o.no_path,
            key: WalkKey {
                tile: WorldTile {
                    x: o.tile.x,
                    z: o.tile.z,
                    level: o.tile.level,
                },
                radius: o.radius,
                allow_teleports: Some(o.allow_teleports),
            },
        })
}

struct IsolateObservation {
    here: Option<WorldTile>,
    intent_baseline: u64,
    token: u64,
}

impl Observation for IsolateObservation {
    fn outcome(&self) -> HostOutcome {
        observed::with(posted)
    }

    fn cancelled(&self) -> bool {
        crate::scene::event_signal::pending()
            || crate::machine::user_move_intent_seq() > self.intent_baseline
            || observed::with(|scene| {
                let latest = scene.latest();
                latest
                    .walk_outcome()
                    .is_some_and(|outcome| outcome.request_id == self.token)
                    && latest.walk_outcome_cancel_reason()
                        == Some(crate::wire::WalkCancelReason::UserInput)
            })
    }

    fn arrived(&self, key: WalkKey) -> bool {
        self.here.is_some_and(|here| {
            crate::materialize::reach_query::with_view(|view| {
                api::query::is_arrived(here, key.tile, key.radius, || view)
            })
        })
    }
    fn moving(&self) -> Option<bool> {
        observed::with(|scene| match scene.latest().local_player_motion() {
            Some(crate::wire::LOCAL_PLAYER_MOTION_STATIONARY) => Some(false),
            Some(crate::wire::LOCAL_PLAYER_MOTION_MOVING) => Some(true),
            _ => None,
        })
    }
}

/// After the isolate applied `snap` to the scene.
pub(crate) fn on_snapshot(snap: &Snapshot<'_>) {
    if !snap.has_walk_outcome_seq() {
        return;
    }
    let outcome = observed::with(posted);
    SLOT.with(|slot| slot.borrow_mut().observe_outcome(outcome));
}

pub(crate) fn on_reset() {
    SLOT.with(|slot| slot.borrow_mut().reset());
    INTENT_BASELINE.with(|baseline| baseline.set((0, 0)));
    REARM_DISCARDED.with(|token| token.set(0));
    FORCE_REPATH.with(|pending| pending.set(false));
}

pub(crate) fn on_pause() {}

pub(crate) fn on_resume() {}

pub(crate) fn on_hold(_held: bool) {}
/// A reset discarded this pending request before host dispatch. The resumed
/// walk may issue the same wait's request on a fresh seat turn.
pub(crate) fn rearm_discarded(token: u64) {
    if owns(token) {
        REARM_DISCARDED.with(|pending| pending.set(token));
    }
}

pub(crate) fn take_rearm(token: u64) -> bool {
    REARM_DISCARDED.with(|pending| pending.get() == token && pending.replace(0) == token)
}

/// Whether `token` still owns the isolate's single native-walk wait.
///
/// This is an internal ownership probe, not a shim operation: a timed-out
/// resilient walk must not send a tokenless scene click after another walk
/// has replaced its wait.
pub(crate) fn owns(token: u64) -> bool {
    SLOT.with(|slot| slot.borrow().owns(token))
}
/// The remaining route tiles for this isolate's active walk, never a retained
/// count from a completed or replaced token.
pub(crate) fn remaining() -> u64 {
    let token = SLOT.with(|slot| {
        let slot = slot.borrow();
        slot.current_token().filter(|token| slot.pending(*token))
    });
    let Some(token) = token else {
        return 0;
    };
    observed::with(|scene| {
        scene
            .latest()
            .walk_outcome()
            .filter(|outcome| outcome.remaining_request_id == token)
            .map_or(0, |outcome| outcome.remaining)
    })
}

/// Mark the active walk for a native re-plan on its next family step.
pub(crate) fn request_repath() {
    FORCE_REPATH.with(|pending| pending.set(true));
}

/// Consume one forced re-plan request.
pub(crate) fn take_repath() -> bool {
    FORCE_REPATH.with(|pending| pending.replace(false))
}

/// Refresh the outer baseline after an uncancelled operator pause resumes.
pub(crate) fn update_baseline(token: u64, intent_baseline: u64) {
    INTENT_BASELINE.with(|baseline| {
        let (owner, _) = baseline.get();
        if owner == token {
            baseline.set((owner, intent_baseline));
        }
    });
}

pub(crate) fn dispatch(input: &Value) -> Value {
    let op = input.get("op").and_then(Value::as_str).unwrap_or("");
    SLOT.with(|slot| {
        let mut slot = slot.borrow_mut();
        match op {
            "begin" => {
                let key = WalkKey {
                    tile: WorldTile {
                        x: json_i32(input.get("x")),
                        z: json_i32(input.get("z")),
                        level: json_i32(input.get("level")),
                    },
                    radius: json_i32(input.get("radius")),
                    allow_teleports: Some(
                        input
                            .get("allow_teleports")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    ),
                };
                let outcome = observed::with(posted);
                let intent_baseline = input
                    .get("intent_baseline")
                    .and_then(Value::as_u64)
                    .unwrap_or_else(crate::machine::user_move_intent_seq);
                let token = alloc_token(outcome.request_id);
                INTENT_BASELINE.with(|baseline| baseline.set((token, intent_baseline)));
                slot.begin(
                    std::num::NonZeroU64::new(token).expect("nonzero walk token"),
                    key,
                    outcome,
                );
                json!(token)
            }
            "settled" => {
                let token = json_u64(input.get("token"));
                let intent_baseline = INTENT_BASELINE
                    .with(|baseline| {
                        let (owner, intent_baseline) = baseline.get();
                        (owner == token).then_some(intent_baseline)
                    })
                    .unwrap_or_else(crate::machine::user_move_intent_seq);
                json!(slot.poll(
                    token,
                    &IsolateObservation {
                        here: crate::materialize::reach_query::posted_here(),
                        token,
                        intent_baseline,
                    }
                ))
            }
            "value" => json!(slot.value(json_u64(input.get("token")))),
            "blocked" => json!(slot.blocked(json_u64(input.get("token")))),
            "no-path" => json!(slot.no_path(json_u64(input.get("token")))),
            _ => Value::Null,
        }
    })
}

fn json_i32(value: Option<&Value>) -> i32 {
    value
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(0)
}

fn json_u64(value: Option<&Value>) -> u64 {
    value
        .and_then(Value::as_u64)
        .or_else(|| {
            value
                .and_then(Value::as_i64)
                .and_then(|n| u64::try_from(n).ok())
        })
        .unwrap_or(0)
}
