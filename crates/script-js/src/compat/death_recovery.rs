//! The isolate side of DeathRecovery: one [`RecoveryLatch`] per JS task
//! instance, and the `death_recovery` row over
//! [`script::native::death::DeathRecovery`].
//!
//! `validate` is one typed helper (`materialize/bank_tasks_v8.rs`): it
//! observes ([`observe`]), fires the caller's `onDeath` for each new death
//! line, and, as frozen `validate` on every pass while the death is latched
//! (and no run is live), clears the latch and fires `onRecovered` when the
//! posted tile is within Chebyshev `radius` of the anchor ([`near`],
//! [`recover`]); otherwise it answers due and `execute` runs (again). A death
//! beside the anchor therefore recovers at once, with no run.

use crate::compat::task_host;
use crate::machine::{self, Begin, Cx, Family, Step};
use crate::materialize::reach_query::arrived;
use crate::scene::observed;
use api::snapshot::WorldTile as Tile;
use script::native::death::{self, RecoveryArgs, RecoveryLatch};
use serde_json::Value;
use std::cell::RefCell;

pub(crate) use script::native::death::{near, normalized_radius};

struct InstanceLatch {
    instance: v8::Global<v8::Object>,
    latch: RecoveryLatch,
}

thread_local! {
    static LATCHES: RefCell<Vec<InstanceLatch>> = const { RefCell::new(Vec::new()) };
}

fn with_latch<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Object>,
    f: impl FnOnce(&mut RecoveryLatch) -> R,
) -> R {
    LATCHES.with(|latches| {
        let mut latches = latches.borrow_mut();
        let index = latches.iter().position(|entry| {
            v8::Local::new(scope, &entry.instance).strict_equals(instance.into())
        });
        let index = index.unwrap_or_else(|| {
            latches.push(InstanceLatch {
                instance: v8::Global::new(scope, instance),
                latch: RecoveryLatch::default(),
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
            let died = latch.observe(|| lines.iter().map(|line| (line.seq, line.text.as_ref())));
            (died, latch.latched())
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
        check_from: here.filter(|_| due_while_idle(latched)),
    }
}

fn due_while_idle(latched: bool) -> bool {
    latched && !machine::live(DeathRecovery::NAME)
}

/// Frozen `this.died = false` (the caller then fires `onRecovered`).
pub(crate) fn recover<'s>(scope: &mut v8::PinScope<'s, '_>, instance: v8::Local<'s, v8::Object>) {
    with_latch(scope, instance, RecoveryLatch::recover);
}

/// `return this.died`, while no recovery run is live.
pub(crate) fn due<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: v8::Local<'s, v8::Object>,
) -> bool {
    due_while_idle(with_latch(scope, instance, |latch| latch.latched()))
}

pub fn on_reset() {
    LATCHES.with(|latches| latches.borrow_mut().clear());
}

/// One awaited frozen `DeathRecovery.execute`.
pub(crate) struct DeathRecovery(death::DeathRecovery);

impl Family for DeathRecovery {
    const NAME: &'static str = "death_recovery";
    const CALLBACKS: &'static [&'static str] = death::RECOVERY_CALLBACKS;
    type Args = RecoveryArgs;
    type Output = Value;

    fn begin(args: RecoveryArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        task_host::begin(death::DeathRecovery::begin(args, cx), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        task_host::step(self.0.step(cx, arrived))
    }
}
