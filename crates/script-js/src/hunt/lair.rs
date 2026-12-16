//! Rust-owned EnterLair isolate step machine.
//!
//! JS marshals the site row and dispatches the effect table. Discriminator,
//! fee proof, choose match, and `in_area_body` completion stay here. Own map
//! and token counter. Call `hunt_fight::in_area_body` only.

use super::{hook, number, strict_true, Ended, Host, Kind as HuntKind};
use crate::hunt::fight::{Area, Tile};
use crate::hunt::token::alloc_token;
use crate::hunt::wire::token_of;
use machine::{next_effect, with_enter};
use projection::parse_proj;
use runtime::EnterRuntime;
use scene::observation;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;

mod machine;
mod projection;
mod runtime;
mod scene;

pub use projection::EnterProj;

pub const STAND_MS: u64 = 300_000;
pub const PAY_MS: u64 = 20_000;
pub const DOOR_MS: u64 = 8_000;
pub const APPROACH_LEG_MS: u64 = 120_000;
const KBD_LOCS: [i32; 4] = [1765, 1816, 1817, 1766];
const TALK_ATTEMPTS: u32 = 3;

thread_local! {
    static ENTER_RUNTIMES: RefCell<HashMap<u64, EnterRuntime>> = RefCell::new(HashMap::new());
    /// Frozen module-level `feePaidFor`: the site whose fee was paid on an
    /// attempt the entrance did not follow. It lives with the script, not
    /// with a session, so ResetSession keeps it; Stop drops it.
    static FEE_PAID_FOR: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn set_fee_paid(key: Option<String>) {
    FEE_PAID_FOR.with(|paid| *paid.borrow_mut() = key);
}

#[derive(Clone, Debug)]
pub struct EnterChatLine {
    pub seq: i32,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct EnterNpc {
    pub index: i32,
    pub name: String,
    pub actions: Vec<String>,
    pub distance: i32,
    /// The NPC's south-west path-head tile, absent when its size is unknown.
    pub network: Option<Tile>,
}

#[derive(Clone, Debug)]
pub struct EnterLoc {
    pub id: i32,
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub distance: i32,
}

#[derive(Clone, Debug)]
pub struct EnterInv {
    pub id: i32,
    pub count: i32,
    pub slot: i32,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct EnterObservation {
    pub here: Option<Tile>,
    pub ingame: bool,
    pub hold: bool,
    pub ours: bool,
    pub chat_continue: bool,
    pub chat_open: bool,
    pub chat_lines: Vec<EnterChatLine>,
    pub chat_options: Vec<String>,
    pub main_modal_id: i32,
    pub npcs: Vec<EnterNpc>,
    pub locs: Vec<EnterLoc>,
    pub inv: Vec<EnterInv>,
    pub tick: u64,
}

pub fn on_pause() {
    freeze_paused!(ENTER_RUNTIMES, true);
}

pub fn on_resume() {
    freeze_paused!(ENTER_RUNTIMES, false);
}

pub fn on_hold(held: bool) {
    freeze_hold!(ENTER_RUNTIMES, held);
}

pub fn on_reset() {
    ENTER_RUNTIMES.with(|m| m.borrow_mut().clear());
}

pub fn dispatch(input: &Value) -> Value {
    match input.get("op").and_then(Value::as_str).unwrap_or("") {
        "begin" => {
            let token = alloc_token();
            ENTER_RUNTIMES.with(|m| {
                m.borrow_mut().insert(token, EnterRuntime::new(token));
            });
            json!({ "kind": "started", "token": token })
        }
        "validate" => {
            let token = token_of(input);
            let proj = parse_proj(input);
            let obs = observation();
            match with_enter(
                token,
                |rt| json!({ "value": scene::validate_inner(rt, &proj, &obs), "token": token }),
            ) {
                Some(v) => v,
                None => json!({ "kind": "aborted", "reason": "unknown token", "value": false }),
            }
        }
        "next" => {
            let token = token_of(input);
            let proj = parse_proj(input);
            let reply = input.get("reply");
            match with_enter(token, |rt| next_effect(rt, &proj, reply)) {
                Some(v) => v,
                None => json!({ "kind": "aborted", "reason": "unknown token" }),
            }
        }
        _ => json!({ "kind": "notImpl", "reason": "unknown op" }),
    }
}

/// Frozen `feePrepaid(site)`.
pub fn fee_paid_for(key: &str) -> bool {
    FEE_PAID_FOR.with(|paid| paid.borrow().as_deref() == Some(key))
}

/// Stop: the fee proof goes with the script.
pub fn on_stop() {
    set_fee_paid(None);
}

pub fn enter_token_alive(token: u64) -> bool {
    ENTER_RUNTIMES.with(|m| m.borrow().contains_key(&token))
}

pub fn enter_deadline_remaining_ms(token: u64) -> Option<i64> {
    with_enter(token, deadline_remaining).flatten()
}

/// The deadline still to run, `0` once it has passed.
fn deadline_remaining(rt: &mut EnterRuntime) -> Option<i64> {
    rt.clock.deadline.map(|d| {
        if d > rt.clock.now() {
            d.saturating_duration_since(rt.clock.now()).as_millis() as i64
        } else {
            0
        }
    })
}

pub fn enter_force_bound_reached(token: u64) -> bool {
    with_enter(token, |rt| {
        rt.clock.deadline = Some(rt.clock.now());
        true
    })
    .unwrap_or(false)
}

/// `EnterLair` / `enterLair`.
pub struct Enter;

impl HuntKind for Enter {
    const NAME: &'static str = "hunt-enter";
    const SESSION: bool = true;
    const BOOLEAN: bool = true;
    type Proj = EnterProj;

    fn parse(site: &Value) -> EnterProj {
        parse_proj(site)
    }

    fn area(proj: &mut EnterProj) -> &mut Area {
        &mut proj.area
    }

    /// The old projection's reads; absent hooks keep its defaults.
    fn refresh(proj: &mut EnterProj, host: &mut dyn Host) -> Result<(), Ended> {
        proj.parked = strict_true(host, hook::PARKED)?;
        proj.shield_ready = strict_true(host, hook::SHIELD_READY)?;
        proj.hp_fraction = number(host, hook::HP_FRACTION, 1.0)?;
        proj.panic_hp = number(host, hook::PANIC_HP, 0.2)?;
        Ok(())
    }

    fn mint() -> u64 {
        let token = alloc_token();
        ENTER_RUNTIMES.with(|m| m.borrow_mut().insert(token, EnterRuntime::new(token)));
        token
    }

    fn ensure(token: u64) {
        ENTER_RUNTIMES.with(|m| ensure_runtime(&mut m.borrow_mut(), token));
    }

    fn renew(token: u64) {
        ENTER_RUNTIMES.with(|m| m.borrow_mut().insert(token, EnterRuntime::new(token)));
    }

    fn next(token: u64, proj: &EnterProj, reply: Option<&Value>) -> Value {
        with_enter(token, |rt| next_effect(rt, proj, reply))
            .unwrap_or_else(|| json!({ "kind": "aborted", "reason": "unknown token" }))
    }

    fn end(token: u64) {
        ENTER_RUNTIMES.with(|m| m.borrow_mut().remove(&token));
    }

    fn validate(token: u64, proj: &EnterProj) -> bool {
        let obs = observation();
        with_enter(token, |rt| scene::validate_inner(rt, proj, &obs)).unwrap_or(false)
    }
}

/// Insert a runtime for the token when none exists yet.
fn ensure_runtime(runtimes: &mut HashMap<u64, EnterRuntime>, token: u64) {
    runtimes
        .entry(token)
        .or_insert_with(|| EnterRuntime::new(token));
}
