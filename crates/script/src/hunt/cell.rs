//! Rust-owned Cell isolate step machine.
//!
//! JS marshals the site row and dispatches the effect table. Discriminator,
//! inv proof, and the kept order stay here. Own map and token counter.
//! Call `hunt_fight::in_area_body` only. Do not call Key, Leave, Enter,
//! Fight, or dialog dispatch. Inside the cell is pump-start leave or Velrak,
//! not an abort copied from the key machine.

mod machine;
mod projection;
mod runtime;
mod scene;
mod velrak;

use super::Kind as HuntKind;
use crate::hunt::clock::deadline_ms;
use crate::hunt::fight::{Area, Tile};
use crate::hunt::token::alloc_token;
use crate::hunt::wire::token_of;
use machine::{next_effect, with_cell};
use projection::parse_proj;
use runtime::CellRuntime;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;

pub const DOOR_MS: u64 = 8_000;
pub const VELRAK_WALK_MS: u64 = 20_000;
pub const WALK_LEG_MS: u64 = 300_000;

const DUSTY_KEY_ID: i32 = 1590;
const JAIL_KEY_ID: i32 = 1591;
const VELRAK_NAME: &str = "Velrak the explorer";
const VELRAK_PREFER: [&str; 2] = ["So... do you know anywhere good to explore?", "Yes please!"];
const JAIL_DOOR: Tile = Tile {
    x: 2931,
    z: 9690,
    level: 0,
};
const JAIL_DOOR_INSIDE: Tile = Tile {
    x: 2931,
    z: 9689,
    level: 0,
};

thread_local! {
    static CELL_RUNTIMES: RefCell<HashMap<u64, CellRuntime>> = RefCell::new(HashMap::new());
}

#[derive(Clone, Debug)]
pub struct CellInv {
    pub id: i32,
    pub count: i32,
    pub name: String,
    pub slot: i32,
    pub has_slot: bool,
}

#[derive(Clone, Debug)]
pub struct CellLoc {
    pub id: i32,
    pub tile: Tile,
}

#[derive(Clone, Debug)]
pub struct CellNpc {
    pub index: i32,
    pub name: String,
    pub actions: Vec<String>,
    pub tile: Tile,
    /// The NPC's south-west path-head tile, absent when its size is unknown.
    pub network: Option<Tile>,
}

#[derive(Clone, Debug)]
pub struct CellObservation {
    pub here: Option<Tile>,
    pub ingame: bool,
    pub hold: bool,
    pub ours: bool,
    pub inv: Vec<CellInv>,
    pub locs: Vec<CellLoc>,
    pub npcs: Vec<CellNpc>,
    pub chat_modal_id: i32,
    pub chat_continue: bool,
    pub chat_options: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct CellProj {
    key: String,
    key_item_present: bool,
    area: Area,
    route_present: bool,
    loc_ids: Vec<i32>,
    leave_only: bool,
    /// Attempts at the Velrak leg; frozen `acquireKey` runs one
    /// `fetchFromVelrak` per attempt (`maxAttempts: 1`).
    max_attempts: u32,
}

pub fn on_pause() {
    freeze_paused!(CELL_RUNTIMES, true);
}

pub fn on_resume() {
    freeze_paused!(CELL_RUNTIMES, false);
}

pub fn on_hold(held: bool) {
    freeze_hold!(CELL_RUNTIMES, held);
}

pub fn on_reset() {
    CELL_RUNTIMES.with(|m| m.borrow_mut().clear());
}

pub fn dispatch(input: &Value) -> Value {
    match input.get("op").and_then(Value::as_str).unwrap_or("") {
        "begin" => {
            let token = alloc_token();
            CELL_RUNTIMES.with(|m| {
                m.borrow_mut().insert(token, CellRuntime::new(token));
            });
            json!({ "kind": "started", "token": token })
        }
        "next" => {
            let token = token_of(input);
            let proj = parse_proj(input);
            let reply = input.get("reply");
            match with_cell(token, |rt| next_effect(rt, &proj, reply)) {
                Some(v) => v,
                None => json!({ "kind": "aborted", "reason": "unknown token", "token": token }),
            }
        }
        "end" => {
            // The invocation is over: drop the row. Unknown token is a no-op —
            // JS ends on every return, including one after a session reset
            // already cleared the map.
            let token = token_of(input);
            let _ = CELL_RUNTIMES.with(|m| m.borrow_mut().remove(&token));
            json!({ "kind": "ok", "token": token })
        }
        _ => json!({ "kind": "notImpl", "reason": "unknown op" }),
    }
}

pub fn cell_token_alive(token: u64) -> bool {
    CELL_RUNTIMES.with(|m| m.borrow().contains_key(&token))
}

pub fn cell_deadline_remaining_ms(token: u64) -> Option<i64> {
    with_cell(token, deadline_remaining).flatten()
}

/// The deadline's remaining milliseconds, `0` once it has passed.
fn deadline_remaining(rt: &mut CellRuntime) -> Option<i64> {
    rt.clock.deadline.map(|d| deadline_ms(d, rt.clock.now()))
}

pub fn cell_force_bound_reached(token: u64) -> bool {
    with_cell(token, |rt| {
        rt.clock.deadline = Some(rt.clock.now());
        true
    })
    .unwrap_or(false)
}

/// `cell`: the jail cell.
pub struct Cell;

impl HuntKind for Cell {
    const NAME: &'static str = "hunt-cell";
    const SESSION: bool = false;
    const BOOLEAN: bool = true;
    const WALK_TO_ACK: bool = true;
    type Proj = CellProj;

    fn parse(site: &Value) -> CellProj {
        parse_proj(site)
    }

    fn area(proj: &mut CellProj) -> &mut Area {
        &mut proj.area
    }

    fn mint() -> u64 {
        let token = alloc_token();
        CELL_RUNTIMES.with(|m| m.borrow_mut().insert(token, CellRuntime::new(token)));
        token
    }

    fn ensure(token: u64) {
        CELL_RUNTIMES.with(|m| ensure_runtime(&mut m.borrow_mut(), token));
    }

    fn renew(token: u64) {
        CELL_RUNTIMES.with(|m| m.borrow_mut().insert(token, CellRuntime::new(token)));
    }

    fn next(token: u64, proj: &CellProj, reply: Option<&Value>) -> Value {
        with_cell(token, |rt| next_effect(rt, proj, reply))
            .unwrap_or_else(|| json!({ "kind": "aborted", "reason": "unknown token" }))
    }

    fn end(token: u64) {
        CELL_RUNTIMES.with(|m| m.borrow_mut().remove(&token));
    }
}

/// Insert a runtime for the token when none exists yet.
fn ensure_runtime(runtimes: &mut HashMap<u64, CellRuntime>, token: u64) {
    runtimes
        .entry(token)
        .or_insert_with(|| CellRuntime::new(token));
}
