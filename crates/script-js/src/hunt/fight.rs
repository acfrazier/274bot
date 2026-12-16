//! The `hunt-fight` stepper: policy, clocks, field pick and the Taverley
//! `site.key` branches (fence F09). One effect per [`Kind::next`]; the
//! script-js `Hunt` row marshals the CombatHost hooks and carries the
//! emitted ops. Tokens are per Task instance; session reset drops the map.

mod effect;
mod field;
mod mode;
mod observation;
mod projection;
mod protect;
mod step;

mod hold;
mod retreat;
mod walk_spot;

pub use effect::dispatch;
pub use hold::HoldKind;
pub use hold::{
    hold_deadline_remaining_ms, hold_dispatch, hold_force_bound_reached, hold_token_alive,
};
pub use observation::{FightNpc, FightObservation};
pub use projection::{gap_sw, in_area_body, Area, Projection, Site, SiteBox, Style};
pub use retreat::RetreatKind;
pub use retreat::{
    retreat_deadline_remaining_ms, retreat_dispatch, retreat_force_bound_reached,
    retreat_token_alive,
};
pub use walk_spot::WalkSpotKind;
pub use walk_spot::{
    walk_deadline_remaining_ms, walk_dispatch, walk_force_bound_reached, walk_token_alive,
};

use super::{Ended, Host, Kind as HuntKind};
use crate::hunt::scene;
use effect::{begin, next_effect};
use field::{blocks_loot_inner, validate_inner};
use hold::HoldRuntime;
use mode::{FightRuntime, Freeze};
use observation::observation;
use projection::{parse_projection, refresh_projection};
use protect::HuntAntifire;
use retreat::RetreatRuntime;
use script::combat::tables::CombatTables;
use script::native::ActionError;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;
use walk_spot::WalkRuntime;

pub const FIGHT_MS: u64 = 120_000;
pub const FIGHT_PASSES: u32 = 600;
pub const FIELD_RADIUS: i32 = 10;
pub const HOLD_GAP_MS: u64 = 10_000;
pub const SAFESPOT_BLIND_MS: u64 = 20_000;
pub const ENGAGE_SETTLE_MS: u64 = 1_200;
pub const SETTLE_MS: u64 = 1_200;
pub const REFUSED_SKIP_MS: u64 = 5_000;
pub const RE_ENGAGE_MS: u64 = 4_000;
pub const KILL_GRACE_MS: u64 = 6_000;
pub const TAKEN_SKIP_MS: u64 = 15_000;
pub const LEASH_SKIP_MS: u64 = 20_000;
pub const PULL_SKIP_MS: u64 = 8_000;
pub const CHASE_STALL_MS: u64 = 90_000;
pub const CHASE_SKIP_MS: u64 = 90_000;
pub const HOP_ATTEMPTS: u32 = 4;
pub const HOP_MS: u64 = 2_000;
pub const FIELD_DIAG_MS: u64 = 10_000;
pub const TAVERLEY_BLUE: &str = "taverley-blue";
pub const TAVERLEY_BLACK: &str = "taverley-black";
/// Frozen HoldSafespot `RETURN_MS`. Arm the Hold clock with this so thaw
/// shifts the only Instant that matters.
pub const RETURN_MS: u64 = 60_000;
/// Frozen Retreat hop budget. Scene `walk-to` attempts, not Fight `HOP_MS`.
pub const RETREAT_HOPS: u32 = 4;
pub const RETREAT_HOP_MS: u64 = 3_000;
pub const RETREAT_RETRY_MS: u64 = 5_000;
/// Frozen WalkToSpot `APPROACH_RADIUS`. Chebyshev 12 is Hold's walk-back.
pub const APPROACH_RADIUS: i32 = 12;
/// Frozen approach / dest leg window. Not `RETURN_MS`. Not `HOP_MS`.
pub const APPROACH_MS: u64 = 120_000;

thread_local! {
    static RUNTIMES: RefCell<HashMap<u64, FightRuntime>> = RefCell::new(HashMap::new());
    static HOLD_RUNTIMES: RefCell<HashMap<u64, HoldRuntime>> = RefCell::new(HashMap::new());
    static RETREAT_RUNTIMES: RefCell<HashMap<u64, RetreatRuntime>> = RefCell::new(HashMap::new());
    static WALK_RUNTIMES: RefCell<HashMap<u64, WalkRuntime>> = RefCell::new(HashMap::new());
    static NEXT_TOKEN: RefCell<u64> = const { RefCell::new(1) };
    static ANTIFIRE: RefCell<HuntAntifire> = RefCell::new(HuntAntifire::default());
}
fn hunt_combat_tables() -> Result<Arc<CombatTables>, ActionError> {
    scene::combat_tables()
}

/// A world tile, in the pages' own coordinates ([`crate::hunt::scene`]).
pub use crate::hunt::scene::Tile;

fn token_of(input: &Value) -> u64 {
    input.get("token").and_then(token_u64).unwrap_or(0)
}

fn token_u64(t: &Value) -> Option<u64> {
    if let Some(u) = t.as_u64() {
        return Some(u);
    }
    t.as_i64().map(|i| i as u64)
}

fn alloc_token() -> u64 {
    NEXT_TOKEN.with(|n| {
        let mut n = n.borrow_mut();
        let t = *n;
        *n = t.wrapping_add(1).max(1);
        t
    })
}

fn with_runtime<T>(token: u64, f: impl FnOnce(&mut FightRuntime) -> T) -> Option<T> {
    RUNTIMES.with(|m| m.borrow_mut().get_mut(&token).map(f))
}

fn ensure_runtime(runtimes: &mut HashMap<u64, FightRuntime>, token: u64) {
    runtimes
        .entry(token)
        .or_insert_with(|| FightRuntime::new(token, Instant::now()));
}

fn each_runtime(f: impl Fn(&mut FightRuntime)) {
    RUNTIMES.with(|m| {
        for rt in m.borrow_mut().values_mut() {
            f(rt);
        }
    });
}

fn each_hold_runtime(f: impl Fn(&mut HoldRuntime)) {
    HOLD_RUNTIMES.with(|m| {
        for rt in m.borrow_mut().values_mut() {
            f(rt);
        }
    });
}

fn each_retreat_runtime(f: impl Fn(&mut RetreatRuntime)) {
    RETREAT_RUNTIMES.with(|m| {
        for rt in m.borrow_mut().values_mut() {
            f(rt);
        }
    });
}

fn each_walk_runtime(f: impl Fn(&mut WalkRuntime)) {
    WALK_RUNTIMES.with(|m| {
        for rt in m.borrow_mut().values_mut() {
            f(rt);
        }
    });
}

pub fn on_pause() {
    each_runtime(|rt| {
        let held = rt.clock.held;
        rt.apply_freeze(Freeze { paused: true, held });
    });
    each_hold_runtime(|rt| {
        let held = rt.clock.held;
        rt.apply_freeze(Freeze { paused: true, held });
    });
    each_retreat_runtime(|rt| {
        let held = rt.clock.held;
        rt.apply_freeze(Freeze { paused: true, held });
    });
    each_walk_runtime(|rt| {
        let held = rt.clock.held;
        rt.apply_freeze(Freeze { paused: true, held });
    });
}

pub fn on_resume() {
    each_runtime(|rt| {
        let held = rt.clock.held;
        rt.apply_freeze(Freeze {
            paused: false,
            held,
        });
    });
    each_hold_runtime(|rt| {
        let held = rt.clock.held;
        rt.apply_freeze(Freeze {
            paused: false,
            held,
        });
    });
    each_retreat_runtime(|rt| {
        let held = rt.clock.held;
        rt.apply_freeze(Freeze {
            paused: false,
            held,
        });
    });
    each_walk_runtime(|rt| {
        let held = rt.clock.held;
        rt.apply_freeze(Freeze {
            paused: false,
            held,
        });
    });
}

pub fn on_hold(held: bool) {
    each_runtime(|rt| {
        let paused = rt.clock.paused;
        rt.apply_freeze(Freeze { paused, held });
    });
    each_hold_runtime(|rt| {
        let paused = rt.clock.paused;
        rt.apply_freeze(Freeze { paused, held });
    });
    each_retreat_runtime(|rt| {
        let paused = rt.clock.paused;
        rt.apply_freeze(Freeze { paused, held });
    });
    each_walk_runtime(|rt| {
        let paused = rt.clock.paused;
        rt.apply_freeze(Freeze { paused, held });
    });
}

pub fn on_reset() {
    RUNTIMES.with(|m| m.borrow_mut().clear());
    HOLD_RUNTIMES.with(|m| m.borrow_mut().clear());
    RETREAT_RUNTIMES.with(|m| m.borrow_mut().clear());
    WALK_RUNTIMES.with(|m| m.borrow_mut().clear());
    ANTIFIRE.with(|state| *state.borrow_mut() = HuntAntifire::default());
}

fn unknown_token() -> Value {
    json!({ "kind": "aborted", "reason": "unknown token" })
}

/// The frozen deadline remainder: the milliseconds left on `deadline`, or
/// `0` once it has passed.
fn remaining_from(deadline: Option<Instant>, now: Instant) -> Option<i64> {
    deadline.map(|d| {
        if d > now {
            d.saturating_duration_since(now).as_millis() as i64
        } else {
            0
        }
    })
}

pub fn skip_remaining_ms(token: u64, index: i32) -> Option<i64> {
    with_runtime(token, |rt| skip_remaining_at(rt, index)).flatten()
}

fn skip_remaining_at(rt: &FightRuntime, index: i32) -> Option<i64> {
    rt.skip
        .get(&index)
        .and_then(|until| remaining_from(Some(*until), rt.now()))
}

pub fn sighting_since_age_ms(token: u64, index: i32) -> Option<u64> {
    with_runtime(token, |rt| sighting_age_at(rt, index)).flatten()
}

fn sighting_age_at(rt: &FightRuntime, index: i32) -> Option<u64> {
    rt.seen
        .get(&index)
        .map(|s| rt.now().saturating_duration_since(s.since).as_millis() as u64)
}

pub fn fight_deadline_remaining_ms(token: u64) -> Option<i64> {
    with_runtime(token, |rt| remaining_from(rt.clock.deadline, rt.now())).flatten()
}

pub fn last_hp(token: u64) -> Option<i32> {
    with_runtime(token, |rt| rt.last_hp)
}

pub fn skip_contains(token: u64, index: i32) -> bool {
    with_runtime(token, |rt| rt.skip.contains_key(&index)).unwrap_or(false)
}

pub fn seen_contains(token: u64, index: i32) -> bool {
    with_runtime(token, |rt| rt.seen.contains_key(&index)).unwrap_or(false)
}

pub fn engaged(token: u64) -> Option<i32> {
    with_runtime(token, |rt| rt.engaged).flatten()
}

pub fn loot_target(token: u64) -> Option<i32> {
    with_runtime(token, |rt| rt.loot_target).flatten()
}

pub fn token_alive(token: u64) -> bool {
    RUNTIMES.with(|m| m.borrow().contains_key(&token))
}

/// `Fight`: the frozen Task class.
pub struct FightKind;

impl HuntKind for FightKind {
    const NAME: &'static str = "hunt-fight";
    const SESSION: bool = true;
    const BOOLEAN: bool = false;
    const NPC_AREA: bool = true;
    type Proj = Projection;

    fn parse(site: &Value) -> Projection {
        parse_projection(site)
    }

    fn area(proj: &mut Projection) -> &mut Area {
        &mut proj.site.area
    }

    fn refresh(proj: &mut Projection, host: &mut dyn Host) -> Result<(), Ended> {
        refresh_projection(proj, host)
    }

    fn mint() -> u64 {
        token_of(&begin())
    }

    fn ensure(token: u64) {
        RUNTIMES.with(|m| ensure_runtime(&mut m.borrow_mut(), token));
    }

    fn renew(token: u64) {
        RUNTIMES.with(|m| {
            m.borrow_mut()
                .insert(token, FightRuntime::new(token, Instant::now()));
        });
    }

    fn next(token: u64, proj: &Projection, reply: Option<&Value>) -> Value {
        with_runtime(token, |rt| next_effect(rt, proj, reply)).unwrap_or_else(unknown_token)
    }

    fn validate(token: u64, proj: &Projection) -> bool {
        let obs = observation();
        with_runtime(token, |rt| validate_inner(rt, proj, &obs)).unwrap_or(false)
    }
}

/// `Fight.blocksLoot()`.
pub fn blocks_loot(token: u64, proj: &Projection) -> bool {
    let obs = observation();
    with_runtime(token, |rt| blocks_loot_inner(rt, proj, &obs)).unwrap_or(false)
}

/// `Fight.reset()`.
pub fn reset(token: u64) {
    FightKind::ensure(token);
    with_runtime(token, FightRuntime::reset_task);
}

/// `Fight.interruptWatch()`.
pub fn interrupt_watch(token: u64) {
    FightKind::ensure(token);
    with_runtime(token, FightRuntime::interrupt_watch);
}
