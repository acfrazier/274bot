//! Pause, hold, reset and release ops.

use script::interact::InteractReq;
use std::cell::Cell;

use super::family::Machine;
use super::host::{HOST, SESSION_HELD};
use super::host_walk::Freeze;
use super::walking::user_move_intent_seq;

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
