//! Rust-owned Bank isolate step machine.
//!
//! JS marshals the site row and dispatches the effect table. The kept order,
//! key arm, and completion stay here. Own map and token counter. Do not call
//! the other hunt machines. A supplied leave is a continuation, not lever ops.

mod effects;
mod inventory;
mod ops;
mod plan;
mod replies;
mod scene;
mod state;
mod supplies;
mod trip;

pub use plan::BankProj;
use plan::*;

use super::{hook, names, number, text, Ended, Host, Kind as HuntKind};
use crate::hunt::fight::Area;
use effects::{alloc_token, with_bank};
use ops::next_effect;
use replies::token_of;
pub use scene::{BankObservation, BankRow};

use serde_json::{json, Value};
use state::BankRuntime;
use std::cell::RefCell;
use std::collections::HashMap;

pub const WITHDRAW_MS: u64 = 2_500;
pub const CLOSE_MS: u64 = 3_000;
pub const OPEN_MS: u64 = 5_000;
pub const WALK_LEG_MS: u64 = 300_000;
pub const APPROACH_RADIUS: i32 = 3;

const SHIELD: &str = "Dragonfire shield";
const HEAL_BITES: u32 = 24;
const HEAL_MISSES: u32 = 3;
const FOOD_GUARD: u32 = 12;
/// Frozen `BankOpts` defaults (`supply.ts` `RUNE_CASTS` … `ESCAPE_STOCK`).
const RUNE_CASTS: i32 = 150;
const RUNE_BUFFER: i32 = 300;
const AMMO_WITHDRAW: i32 = 500;
const ESCAPE_STOCK: i32 = 2;

thread_local! {
    static BANK_RUNTIMES: RefCell<HashMap<u64, BankRuntime>> = RefCell::new(HashMap::new());
    static NEXT_TOKEN: RefCell<u64> = const { RefCell::new(1) };
}

fn each_runtime(f: impl Fn(&mut BankRuntime)) {
    BANK_RUNTIMES.with(|m| {
        for rt in m.borrow_mut().values_mut() {
            f(rt);
        }
    });
}

fn ensure_runtime(runtimes: &mut HashMap<u64, BankRuntime>, token: u64) {
    runtimes
        .entry(token)
        .or_insert_with(|| BankRuntime::new(token));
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
    BANK_RUNTIMES.with(|m| m.borrow_mut().clear());
}

pub fn dispatch(input: &Value) -> Value {
    match input.get("op").and_then(Value::as_str).unwrap_or("") {
        "begin" => {
            let token = alloc_token();
            BANK_RUNTIMES.with(|m| {
                m.borrow_mut().insert(token, BankRuntime::new(token));
            });
            json!({ "kind": "started", "token": token })
        }
        "next" => {
            let token = token_of(input);
            let proj = parse_proj(input);
            let reply = input.get("reply");
            match with_bank(token, |rt| next_effect(rt, &proj, reply)) {
                Some(v) => v,
                None => json!({ "kind": "aborted", "reason": "unknown token", "token": token }),
            }
        }
        "end" => {
            // The invocation is over: drop the row. Unknown token is a no-op —
            // JS ends on every return, including one after a session reset
            // already cleared the map.
            let token = token_of(input);
            let _ = BANK_RUNTIMES.with(|m| m.borrow_mut().remove(&token));
            json!({ "kind": "ok", "token": token })
        }
        _ => json!({ "kind": "notImpl", "reason": "unknown op" }),
    }
}

pub fn bank_token_alive(token: u64) -> bool {
    BANK_RUNTIMES.with(|m| m.borrow().contains_key(&token))
}

pub fn bank_deadline_remaining_ms(token: u64) -> Option<i64> {
    with_bank(token, deadline_remaining).flatten()
}

/// The deadline's remaining milliseconds, or zero once it has passed.
fn deadline_remaining(rt: &mut BankRuntime) -> Option<i64> {
    rt.clock.deadline.map(|d| {
        if d > rt.clock.now() {
            d.saturating_duration_since(rt.clock.now()).as_millis() as i64
        } else {
            0
        }
    })
}

pub fn bank_force_bound_reached(token: u64) -> bool {
    with_bank(token, force_bound).unwrap_or(false)
}

/// Force the token's clock to its bound.
fn force_bound(rt: &mut BankRuntime) -> bool {
    rt.clock.deadline = Some(rt.clock.now());
    true
}

/// `bankRoutine`.
pub struct Bank;

impl HuntKind for Bank {
    const NAME: &'static str = "hunt-bank";
    const SESSION: bool = false;
    const BOOLEAN: bool = true;
    type Proj = BankProj;

    fn parse(site: &Value) -> BankProj {
        parse_proj(site)
    }

    fn area(proj: &mut BankProj) -> &mut Area {
        &mut proj.area
    }
    /// The JiveHost loadout reads the old projection made each step.
    fn refresh(proj: &mut BankProj, host: &mut dyn Host) -> Result<(), Ended> {
        proj.has_pick_weapon = host.has(hook::PICK_WEAPON);
        proj.food_name = text(host, hook::FOOD_NAME, "")?;
        proj.food_want = number(host, hook::FOOD_WITHDRAW, 0.0)? as i32;
        proj.style = text(host, hook::STYLE, "")?;
        proj.weapon = text(host, hook::WEAPON_NAME, "")?;
        proj.ammo = text(host, hook::AMMO_NAME, "")?;
        proj.spell = text(host, hook::SPELL_NAME, "")?;
        proj.keep_extra = names(host, hook::KEEP_EXTRA)?;
        Ok(())
    }

    fn mint() -> u64 {
        let token = alloc_token();
        BANK_RUNTIMES.with(|m| m.borrow_mut().insert(token, BankRuntime::new(token)));
        token
    }

    fn ensure(token: u64) {
        BANK_RUNTIMES.with(|m| ensure_runtime(&mut m.borrow_mut(), token));
    }

    fn renew(token: u64) {
        BANK_RUNTIMES.with(|m| m.borrow_mut().insert(token, BankRuntime::new(token)));
    }

    fn next(token: u64, proj: &BankProj, reply: Option<&Value>) -> Value {
        with_bank(token, |rt| next_effect(rt, proj, reply))
            .unwrap_or_else(|| json!({ "kind": "aborted", "reason": "unknown token" }))
    }

    fn end(token: u64) {
        BANK_RUNTIMES.with(|m| m.borrow_mut().remove(&token));
    }
}
