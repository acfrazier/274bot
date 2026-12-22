//! Pause, hold, reset and release ops.

use crate::js_engine::Scope;
use script::interact::InteractReq;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use super::family::Machine;
use super::host::{
    Host, DEFERRED_BANK_CANCELS, HOST, IN_BEGIN, SESSION_HELD, START_CONTEXT, TERMINATED,
    WALK_BASELINE,
};
use super::host_walk::Freeze;
use super::walking::user_move_intent_seq;

/// Gameplay owns its thread. A pool instead lends the thread's machine dispatch
/// state to one context for the duration of a fenced entry.
pub(crate) struct PooledMachines {
    active: Cell<bool>,
    host: RefCell<Host>,
    in_begin: Cell<bool>,
    start: Cell<Option<super::seat_start::StartContext>>,
    held: Cell<bool>,
    terminated: Cell<bool>,
    walk: Cell<Option<u64>>,
    cancels: RefCell<Vec<api::identity::RequestId>>,
    #[cfg(feature = "test-hooks")]
    steps: RefCell<std::collections::HashMap<super::family::Handle, u64>>,
}

impl PooledMachines {
    pub(crate) fn new() -> Self {
        Self {
            active: Cell::new(false),
            host: RefCell::new(Host::new()),
            in_begin: Cell::default(),
            start: Cell::default(),
            held: Cell::default(),
            terminated: Cell::default(),
            walk: Cell::default(),
            cancels: RefCell::default(),
            #[cfg(feature = "test-hooks")]
            steps: RefCell::default(),
        }
    }

    fn swap(&self) {
        HOST.with(|slot| slot.swap(&self.host));
        IN_BEGIN.with(|slot| slot.swap(&self.in_begin));
        START_CONTEXT.with(|slot| slot.swap(&self.start));
        SESSION_HELD.with(|slot| slot.swap(&self.held));
        TERMINATED.with(|slot| slot.swap(&self.terminated));
        WALK_BASELINE.with(|slot| slot.swap(&self.walk));
        DEFERRED_BANK_CANCELS.with(|slot| slot.swap(&self.cancels));
        #[cfg(feature = "test-hooks")]
        super::host::TEST_STEPS.with(|slot| slot.swap(&self.steps));
    }

    pub(crate) fn enter(self: Rc<Self>) -> MachineEntry {
        self.swap();
        self.active.set(true);
        MachineEntry(self)
    }
}

pub(crate) struct MachineEntry(Rc<PooledMachines>);

impl Drop for MachineEntry {
    fn drop(&mut self) {
        self.0.active.set(false);
        self.0.swap();
    }
}

/// A shared engine can run another live context's jobs at this checkpoint.
/// They must not enter the active context's machine host or lineage.
pub(crate) fn callback_allowed(scope: &Scope<'_>) -> bool {
    scope
        .slot::<PooledMachines>()
        .is_none_or(|machines| machines.active.get())
}

pub(crate) fn on_pause() {
    let intent = user_move_intent_seq();
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        for row in &mut host.rows {
            row.rebaseline_on_resume = row.carries_walk_baseline && intent <= row.intent_baseline;
        }
        let held = host.held;
        host.set_freeze(Freeze { paused: true, held });
    });
}

pub(crate) fn clear_walk_rebaseline() {
    HOST.with(|host| {
        for row in &mut host.borrow_mut().rows {
            row.rebaseline_on_resume = false;
        }
    });
}

pub(crate) fn on_resume() {
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        let held = host.held;
        host.set_freeze(Freeze {
            paused: false,
            held,
        });
    });
}

pub(crate) fn on_hold(held: bool) {
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        let paused = host.paused;
        host.set_freeze(Freeze { paused, held });
    });
}

pub(crate) fn on_reset() {
    SESSION_HELD.with(|flag| flag.set(false));
    HOST.with(|host| host.borrow_mut().reset());
}

/// A reconnect began (`true`) or the relogged session's first tick ended
/// it (`false`). While held, the connection's queue was reset and the host
/// carry owns the held walk: [`Family::release`] ops are not sent.
pub(crate) fn on_session_hold(held: bool) {
    SESSION_HELD.with(|flag| flag.set(held));
    HOST.with(|host| host.borrow().publish_walking());
}

/// The row's [`Family::release`] op, unless a reconnect holds the session.
pub(super) fn release_op(machine: &dyn Machine) -> Option<InteractReq> {
    if SESSION_HELD.with(Cell::get) {
        return None;
    }
    machine.release()
}

pub(crate) fn on_stop() {
    SESSION_HELD.with(|flag| flag.set(false));
    HOST.with(|host| host.borrow_mut().stop());
}
