//! Rust-owned Leave isolate step machine.
//!
//! JS marshals the site row and dispatches the effect table. Discriminator,
//! escape shortfall, and `!in_area_body` completion stay here, with the
//! frozen `leaveLair` status and log lines. Own map and token counter. Call
//! `hunt_fight::in_area_body` only.

mod machine;
mod projection;

pub use projection::{LeaveInv, LeaveLoc, LeaveObservation, LeaveProj};

use super::{hook, strict_true, Ended, Host, Kind as HuntKind};
use crate::hunt::fight::Area;
use crate::hunt::scene;
use api::game_data::SelectedGameData;
use machine::{next_effect, LeaveRuntime};
use projection::{parse_proj, token_of};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;

pub const DOOR_MS: u64 = 8_000;
pub const WALK_LEG_MS: u64 = 300_000;

thread_local! {
    static LEAVE_RUNTIMES: RefCell<HashMap<u64, LeaveRuntime>> = RefCell::new(HashMap::new());
    static NEXT_TOKEN: RefCell<u64> = const { RefCell::new(1) };
}

fn alloc_token() -> u64 {
    NEXT_TOKEN.with(|n| {
        let mut n = n.borrow_mut();
        let t = *n;
        *n = t.wrapping_add(1).max(1);
        t
    })
}

fn with_leave<T>(token: u64, f: impl FnOnce(&mut LeaveRuntime) -> T) -> Option<T> {
    LEAVE_RUNTIMES.with(|m| m.borrow_mut().get_mut(&token).map(f))
}

fn deadline_remaining_from(rt: &LeaveRuntime) -> Option<i64> {
    rt.clock.deadline.map(|d| {
        if d > rt.clock.now() {
            d.saturating_duration_since(rt.clock.now()).as_millis() as i64
        } else {
            0
        }
    })
}

fn each_runtime(f: impl Fn(&mut LeaveRuntime)) {
    LEAVE_RUNTIMES.with(|m| {
        for rt in m.borrow_mut().values_mut() {
            f(rt);
        }
    });
}

pub fn on_pause() {
    each_runtime(|rt| {
        let held = rt.clock.held;
        rt.clock.set_freeze(true, held);
    });
}

pub fn on_resume() {
    each_runtime(|rt| {
        let held = rt.clock.held;
        rt.clock.set_freeze(false, held);
    });
}

pub fn on_hold(held: bool) {
    each_runtime(|rt| {
        let paused = rt.clock.paused;
        rt.clock.set_freeze(paused, held);
    });
}

pub fn on_reset() {
    LEAVE_RUNTIMES.with(|m| m.borrow_mut().clear());
}

pub fn dispatch(data: Option<&SelectedGameData>, input: &Value) -> Value {
    match input.get("op").and_then(Value::as_str).unwrap_or("") {
        "begin" => {
            let token = alloc_token();
            LEAVE_RUNTIMES.with(|m| {
                m.borrow_mut().insert(token, LeaveRuntime::new(token));
            });
            json!({ "kind": "started", "token": token })
        }
        "next" => {
            let token = token_of(input);
            let proj = parse_proj(input);
            let reply = input.get("reply");
            match with_leave(token, |rt| next_effect(rt, &proj, data, reply)) {
                Some(v) => v,
                None => json!({ "kind": "aborted", "reason": "unknown token", "token": token }),
            }
        }
        "end" => {
            // The invocation is over: drop the row. Unknown token is a no-op —
            // JS ends on every return, including one after a session reset
            // already cleared the map.
            let token = token_of(input);
            let _ = LEAVE_RUNTIMES.with(|m| m.borrow_mut().remove(&token));
            json!({ "kind": "ok", "token": token })
        }
        _ => json!({ "kind": "notImpl", "reason": "unknown op" }),
    }
}

pub fn leave_token_alive(token: u64) -> bool {
    LEAVE_RUNTIMES.with(|m| m.borrow().contains_key(&token))
}

pub fn leave_deadline_remaining_ms(token: u64) -> Option<i64> {
    with_leave(token, |rt| deadline_remaining_from(rt)).flatten()
}

pub fn leave_force_bound_reached(token: u64) -> bool {
    with_leave(token, |rt| {
        rt.clock.deadline = Some(rt.clock.now());
        true
    })
    .unwrap_or(false)
}

/// `leaveLair`.
pub struct Leave;

impl HuntKind for Leave {
    const NAME: &'static str = "hunt-leave";
    const SESSION: bool = false;
    const BOOLEAN: bool = true;
    type Proj = LeaveProj;

    fn parse(site: &Value) -> LeaveProj {
        parse_proj(site)
    }

    fn area(proj: &mut LeaveProj) -> &mut Area {
        &mut proj.area
    }

    /// `leaveByWalk() === true` when the host has one.
    fn refresh(proj: &mut LeaveProj, host: &mut dyn Host) -> Result<(), Ended> {
        proj.leave_by_walk = if host.has(hook::LEAVE_BY_WALK) {
            Some(strict_true(host, hook::LEAVE_BY_WALK)?)
        } else {
            None
        };
        Ok(())
    }

    fn mint() -> u64 {
        let token = alloc_token();
        LEAVE_RUNTIMES.with(|m| m.borrow_mut().insert(token, LeaveRuntime::new(token)));
        token
    }

    fn ensure(token: u64) {
        LEAVE_RUNTIMES.with(|m| ensure_runtime(&mut m.borrow_mut(), token));
    }

    fn renew(token: u64) {
        LEAVE_RUNTIMES.with(|m| m.borrow_mut().insert(token, LeaveRuntime::new(token)));
    }

    fn next(token: u64, proj: &LeaveProj, reply: Option<&Value>) -> Value {
        with_leave(token, |rt| {
            next_effect(rt, proj, scene::selected_data().as_deref(), reply)
        })
        .unwrap_or_else(|| json!({ "kind": "aborted", "reason": "unknown token" }))
    }

    fn end(token: u64) {
        LEAVE_RUNTIMES.with(|m| m.borrow_mut().remove(&token));
    }
}

fn ensure_runtime(runtimes: &mut HashMap<u64, LeaveRuntime>, token: u64) {
    runtimes
        .entry(token)
        .or_insert_with(|| LeaveRuntime::new(token));
}
