//! Rust-owned AcquireKey isolate step machine.
//!
//! JS marshals the site row and dispatches the effect table. Discriminator,
//! inv proof, and the kept order stay here. Own map and token counter.
//! Call `hunt_fight::in_area_body` only. Do not call Leave or Fight dispatch.

mod machine;
mod scene;

use super::Kind as HuntKind;
use crate::hunt::fight::{Area, SiteBox, Tile};
use machine::{next_effect, KeyRuntime};
use scene::{parse_proj, token_of, KeyProj};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;

pub const KILL_MS: u64 = 90_000;
pub const DOOR_MS: u64 = 8_000;
pub const JAILER_RESPAWN_MS: u64 = 75_000;
pub const WALK_LEG_MS: u64 = 300_000;

const JAIL_KEY_ID: i32 = 1591;
const DROP_RADIUS: i32 = 12;
const JAILER_RADIUS: i32 = 14;
const PICKUP_RADIUS: i32 = 1;
const TAKE_CAP: u32 = 3;
const KBD_LOCS: [i32; 4] = [1765, 1766, 1816, 1817];
const CORRIDOR: Tile = Tile {
    x: 2931,
    z: 9690,
    level: 0,
};
const CELL: SiteBox = SiteBox {
    min_x: 2928,
    max_x: 2934,
    min_z: 9683,
    max_z: 9689,
    level: 0,
};

thread_local! {
    static KEY_RUNTIMES: RefCell<HashMap<u64, KeyRuntime>> = RefCell::new(HashMap::new());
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

fn with_key<T>(token: u64, f: impl FnOnce(&mut KeyRuntime) -> T) -> Option<T> {
    KEY_RUNTIMES.with(|m| m.borrow_mut().get_mut(&token).map(f))
}

fn each_runtime(f: impl Fn(&mut KeyRuntime)) {
    KEY_RUNTIMES.with(|m| {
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
    KEY_RUNTIMES.with(|m| m.borrow_mut().clear());
}

pub fn dispatch(input: &Value) -> Value {
    match input.get("op").and_then(Value::as_str).unwrap_or("") {
        "begin" => {
            let token = alloc_token();
            KEY_RUNTIMES.with(|m| {
                m.borrow_mut().insert(token, KeyRuntime::new(token));
            });
            json!({ "kind": "started", "token": token })
        }
        "next" => {
            let token = token_of(input);
            let proj = parse_proj(input);
            let reply = input.get("reply");
            match with_key(token, |rt| next_effect(rt, &proj, reply)) {
                Some(v) => v,
                None => json!({ "kind": "aborted", "reason": "unknown token", "token": token }),
            }
        }
        "end" => {
            // The invocation is over: drop the row. Unknown token is a no-op —
            // JS ends on every return, including one after a session reset
            // already cleared the map.
            let token = token_of(input);
            let _ = KEY_RUNTIMES.with(|m| m.borrow_mut().remove(&token));
            json!({ "kind": "ok", "token": token })
        }
        _ => json!({ "kind": "notImpl", "reason": "unknown op" }),
    }
}

pub fn key_token_alive(token: u64) -> bool {
    KEY_RUNTIMES.with(|m| m.borrow().contains_key(&token))
}

pub fn key_deadline_remaining_ms(token: u64) -> Option<i64> {
    with_key(token, deadline_remaining).flatten()
}

/// The deadline's remaining milliseconds, `0` once it has passed.
fn deadline_remaining(rt: &mut KeyRuntime) -> Option<i64> {
    rt.clock.deadline.map(|d| deadline_ms(d, rt.clock.now()))
}

/// A deadline as remaining milliseconds, clamped at zero.
fn deadline_ms(d: std::time::Instant, now: std::time::Instant) -> i64 {
    if d > now {
        d.saturating_duration_since(now).as_millis() as i64
    } else {
        0
    }
}

pub fn key_force_bound_reached(token: u64) -> bool {
    with_key(token, |rt| {
        rt.clock.deadline = Some(rt.clock.now());
        true
    })
    .unwrap_or(false)
}

/// `acquireKey`.
pub struct Key;

impl HuntKind for Key {
    const NAME: &'static str = "hunt-key";
    const SESSION: bool = false;
    const BOOLEAN: bool = true;
    type Proj = KeyProj;

    fn parse(site: &Value) -> KeyProj {
        parse_proj(site)
    }

    fn area(proj: &mut KeyProj) -> &mut Area {
        &mut proj.area
    }

    fn mint() -> u64 {
        let token = alloc_token();
        KEY_RUNTIMES.with(|m| m.borrow_mut().insert(token, KeyRuntime::new(token)));
        token
    }

    fn ensure(token: u64) {
        KEY_RUNTIMES.with(|m| ensure_runtime(&mut m.borrow_mut(), token));
    }

    fn renew(token: u64) {
        KEY_RUNTIMES.with(|m| m.borrow_mut().insert(token, KeyRuntime::new(token)));
    }

    fn next(token: u64, proj: &KeyProj, reply: Option<&Value>) -> Value {
        with_key(token, |rt| next_effect(rt, proj, reply))
            .unwrap_or_else(|| json!({ "kind": "aborted", "reason": "unknown token" }))
    }

    fn end(token: u64) {
        KEY_RUNTIMES.with(|m| m.borrow_mut().remove(&token));
    }
}

/// Insert a runtime for the token when none exists yet.
fn ensure_runtime(runtimes: &mut HashMap<u64, KeyRuntime>, token: u64) {
    runtimes
        .entry(token)
        .or_insert_with(|| KeyRuntime::new(token));
}
