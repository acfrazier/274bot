//! Surface-neutral hunt cores (ADR 0009, ADR 0016 item 5, fence F09).
//!
//! Each hunt module ([`fight`], [`lair`], [`leave`], [`key`], [`cell`],
//! [`bank`]) owns its policy as an effect stepper: given the site, the
//! script's current host values and the last reply, [`Kind::next`] returns
//! one effect. A surface (the script-js `machine::Family` rows over
//! [`crate::hunt`]) decodes the arguments, lends the stepper a [`Host`],
//! maps each effect onto its own step result and runs nested hunts,
//! teleports and bank opens as its own children. Hook indices are
//! positions in [`HOOKS`], which the surface publishes unchanged.
//!
//! The isolate services the steppers read — the posted scene, the selected
//! content, the walk-wait table — are named by [`scene::Surface`] and
//! installed once per isolate thread; [`scene`] holds the lens itself.
//!
//! - **Sessions** (`hunt-fight`, `hunt-hold`, `hunt-retreat`,
//!   `hunt-walkspot`, `hunt-enter`): the Task classes. The site crosses
//!   once, at [`begin_session`], and the class keeps the token; `validate`
//!   is a synchronous helper and each `execute` is one machine run on the
//!   token. After ResetSession the token's policy state starts fresh on
//!   its next use (no JS re-bind); a run the stepper aborts leaves a fresh
//!   token behind the same way.
//! - **Runs** (`hunt-leave`, `hunt-key`, `hunt-cell`, `hunt-bank`): one
//!   token per run, ended with it.

#[macro_use]
mod effect;
mod geometry;
mod token;
mod wire;

pub mod bank;
pub mod catalog;
pub mod cell;
pub mod clock;
pub mod fight;
pub mod key;
pub mod lair;
pub mod leave;
pub mod scene;
pub mod teleport_out;

pub use clock::{Freeze, InstantTaskClock};
pub use scene::{install_surface, Pages, PagesRows, PagesState, Scene, Surface, Tile};

pub use crate::economy::js::truthy;
use crate::hunt::fight::Area;
use serde_json::{json, Value};
use std::any::Any;
use std::cell::RefCell;
use std::{collections::HashMap, ops::ControlFlow};

/// The script hooks every hunt family holds, by `hooks` key.
pub const HOOKS: &[&str] = &[
    "log",
    "vlog",
    "setStatus",
    "eatOnce",
    "armSpecial",
    "countBurial",
    "setSafespotIndex",
    "setTarget",
    "sustain",
    "pickWeapon",
    "parkFor",
    "countBankTrip",
    "leave",
    "died",
    "targetIdx",
    "hpFraction",
    "panicHp",
    "retreatHp",
    "hasFood",
    "needEat",
    "style",
    "safespotIndex",
    "buryBones",
    "boneName",
    "shieldReady",
    "parked",
    "leaveByWalk",
    "foodName",
    "foodWithdraw",
    "weaponName",
    "ammoName",
    "spellName",
    "keepExtra",
    "inArea",
    "cond",
    "countKill",
];

/// Indices into [`HOOKS`].
pub mod hook {
    pub const LOG: usize = 0;
    pub const VLOG: usize = 1;
    pub const SET_STATUS: usize = 2;
    pub const EAT_ONCE: usize = 3;
    pub const ARM_SPECIAL: usize = 4;
    pub const COUNT_BURIAL: usize = 5;
    pub const SET_SAFESPOT: usize = 6;
    pub const SET_TARGET: usize = 7;
    pub const SUSTAIN: usize = 8;
    pub const PICK_WEAPON: usize = 9;
    pub const PARK_FOR: usize = 10;
    pub const COUNT_BANK_TRIP: usize = 11;
    pub const LEAVE: usize = 12;
    pub const DIED: usize = 13;
    pub const TARGET_IDX: usize = 14;
    pub const HP_FRACTION: usize = 15;
    pub const PANIC_HP: usize = 16;
    pub const RETREAT_HP: usize = 17;
    pub const HAS_FOOD: usize = 18;
    pub const NEED_EAT: usize = 19;
    pub const STYLE: usize = 20;
    pub const SAFESPOT_INDEX: usize = 21;
    pub const BURY_BONES: usize = 22;
    pub const BONE_NAME: usize = 23;
    pub const SHIELD_READY: usize = 24;
    pub const PARKED: usize = 25;
    pub const LEAVE_BY_WALK: usize = 26;
    pub const FOOD_NAME: usize = 27;
    pub const FOOD_WITHDRAW: usize = 28;
    pub const WEAPON_NAME: usize = 29;
    pub const AMMO_NAME: usize = 30;
    pub const SPELL_NAME: usize = 31;
    pub const KEEP_EXTRA: usize = 32;
    pub const IN_AREA: usize = 33;
    pub const COND: usize = 34;
    pub const COUNT_KILL: usize = 35;
}

/// Effects one step may take before it yields the tick.
pub const EFFECTS_PER_STEP: usize = 64;

/// Predicate answers one site keeps; past this the cache starts over.
const AREA_CACHE: usize = 8192;

/// Frozen door wait shared by the hunt run machines.
pub const DOOR_MS: u64 = 8_000;
/// Frozen outer walk deadline shared by the hunt run machines.
pub const WALK_LEG_MS: u64 = 300_000;
const CELL: fight::SiteBox = fight::SiteBox {
    min_x: 2928,
    max_x: 2934,
    min_z: 9683,
    max_z: 9689,
    level: 0,
};
const DUSTY_KEY_ID: i32 = 1590;
const JAIL_KEY_ID: i32 = 1591;
const KBD_LOCS: [i32; 4] = [1765, 1766, 1816, 1817];

/// A [`Host::ask`] that ended its row; the surface returns at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ended;

/// The script side a hunt reads: a machine step or a synchronous helper
/// (`load/hunt_v8.rs`), by [`HOOKS`] index.
pub trait Host {
    /// The hook was present (not `undefined`/`null`).
    fn has(&mut self, hook: usize) -> bool;
    /// Call it now. `Err` has already recorded the throw or the stop.
    fn ask(&mut self, hook: usize, args: &[Value]) -> Result<Value, Ended>;
}

/// `!!hook()`, or `absent` when the script has no such hook.
pub fn flag(host: &mut dyn Host, hook: usize, absent: bool) -> Result<bool, Ended> {
    if !host.has(hook) {
        return Ok(absent);
    }
    host.ask(hook, &[]).map(|v| truthy(&v))
}

/// `hook() === true`, false when absent.
pub fn strict_true(host: &mut dyn Host, hook: usize) -> Result<bool, Ended> {
    if !host.has(hook) {
        return Ok(false);
    }
    host.ask(hook, &[]).map(|v| v == Value::Bool(true))
}

/// A number answer; `absent` when the hook is absent or not a number.
pub fn number(host: &mut dyn Host, hook: usize, absent: f64) -> Result<f64, Ended> {
    if !host.has(hook) {
        return Ok(absent);
    }
    host.ask(hook, &[]).map(|v| v.as_f64().unwrap_or(absent))
}

/// A string answer; `absent` when the hook is absent or not a string.
pub fn text(host: &mut dyn Host, hook: usize, absent: &str) -> Result<String, Ended> {
    if !host.has(hook) {
        return Ok(absent.to_string());
    }
    host.ask(hook, &[]).map(|v| string_or(v, absent))
}

/// A value as a string, `absent` when it is not one.
fn string_or(v: Value, absent: &str) -> String {
    v.as_str()
        .map_or_else(|| absent.to_string(), str::to_string)
}

/// A whole-number answer, `None` for `null`/absent/non-numbers.
pub fn index(host: &mut dyn Host, hook: usize) -> Result<Option<i32>, Ended> {
    if !host.has(hook) {
        return Ok(None);
    }
    host.ask(hook, &[]).map(whole_index)
}

/// A value as a whole-number i32, `None` for fractions or out-of-range.
fn whole_index(v: Value) -> Option<i32> {
    v.as_i64()
        .or_else(|| whole_from_float(v.as_f64()))
        .and_then(|n| i32::try_from(n).ok())
}

/// A float as an i64 when it carries no fraction.
fn whole_from_float(n: Option<f64>) -> Option<i64> {
    n.filter(|n| n.fract() == 0.0).map(|n| n as i64)
}

/// A list of strings (non-strings skipped), empty when absent.
pub fn names(host: &mut dyn Host, hook: usize) -> Result<Vec<String>, Ended> {
    if !host.has(hook) {
        return Ok(Vec::new());
    }
    host.ask(hook, &[]).map(string_list)
}

/// A value as a list of its string rows, empty when it is not an array.
fn string_list(v: Value) -> Vec<String> {
    v.as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// One hunt stepper.
pub trait Kind: 'static {
    const NAME: &'static str;
    /// A Task class: the token outlives each run.
    const SESSION: bool;
    /// A run settles `true`/`false` (else `undefined`).
    const BOOLEAN: bool;
    /// Scene `walk-to` is acknowledged `{ queued: true }`.
    const WALK_TO_ACK: bool = false;
    /// World walks allow the wilderness and bank fetch (Hold, WalkToSpot).
    const WORLD_WALK: bool = false;
    /// The area predicate is asked for every scene npc too (Fight).
    const NPC_AREA: bool = false;
    type Proj: 'static;

    fn parse(site: &Value) -> Self::Proj;
    fn area(proj: &mut Self::Proj) -> &mut Area;
    /// Read the script's current host values into `proj`.
    fn refresh(_proj: &mut Self::Proj, _host: &mut dyn Host) -> Result<(), Ended> {
        Ok(())
    }
    fn mint() -> u64;
    /// A token whose state ResetSession dropped starts fresh.
    fn ensure(token: u64);
    /// Replace the token's state with a fresh one.
    fn renew(token: u64);
    fn next(token: u64, proj: &Self::Proj, reply: Option<&Value>) -> Value;

    /// Propagate the machine's outer walk baseline into an independently
    /// stored stepper runtime, if that kind owns one.
    fn set_user_move_intent_baseline(_token: u64, _baseline: u64) {}
    fn end(_token: u64) {}
    fn validate(_token: u64, _proj: &Self::Proj) -> bool {
        false
    }
}

type SessionSites = HashMap<(&'static str, u64), Box<dyn Any>>;

thread_local! {
    /// Session sites by family and token, parsed once at begin. They
    /// outlive ResetSession, as the Task instances holding the tokens do.
    static SITES: RefCell<SessionSites> = RefCell::new(HashMap::new());
}

/// A Task class's begin: mint the token and keep its site.
pub fn begin_session<K: Kind>(site: &Value) -> u64 {
    let token = K::mint();
    let proj: Box<dyn Any> = Box::new(K::parse(site));
    SITES.with(|sites| sites.borrow_mut().insert((K::NAME, token), proj));
    token
}

/// Take the session's site out of the table (the row puts it back).
pub fn take_site<K: Kind>(token: u64) -> Option<K::Proj> {
    SITES
        .with(|sites| sites.borrow_mut().remove(&(K::NAME, token)))
        .and_then(|proj| proj.downcast::<K::Proj>().ok())
        .map(|proj| *proj)
}

pub fn put_site<K: Kind>(token: u64, proj: K::Proj) {
    let proj: Box<dyn Any> = Box::new(proj);
    SITES.with(|sites| sites.borrow_mut().insert((K::NAME, token), proj));
}

/// Stop: the sites and the fee proof go with the isolate thread's scripts.
pub fn on_stop() {
    SITES.with(|sites| sites.borrow_mut().clear());
    crate::hunt::lair::on_stop();
}

/// A session's synchronous read (`validate`, `blocksLoot`): refresh the
/// host values, then `read` the policy. `None`: no such token.
pub fn with_session<K: Kind, R>(
    token: u64,
    host: &mut dyn Host,
    read: impl FnOnce(u64, &K::Proj) -> R,
) -> Option<Result<R, Ended>> {
    let mut proj = take_site::<K>(token)?;
    K::ensure(token);
    let out = prepare::<K>(&mut proj, host).map(|()| read(token, &proj));
    put_site::<K>(token, proj);
    Some(out)
}

/// Host values, then the area answers for the tiles this step reads.
pub fn prepare<K: Kind>(proj: &mut K::Proj, host: &mut dyn Host) -> Result<(), Ended> {
    K::refresh(proj, host)?;
    fill_area(K::area(proj), host, K::NPC_AREA)
}

fn fill_area(area: &mut Area, host: &mut dyn Host, npcs: bool) -> Result<(), Ended> {
    if !host.has(hook::IN_AREA) {
        area.known = None;
        return Ok(());
    }
    let tiles: Vec<Tile> = scene::with_scene(|scene| {
        let session = scene.since_login();
        let mut tiles: Vec<Tile> = session.here().into_iter().collect();
        if npcs {
            push_npc_tiles(session, &mut tiles);
        }
        tiles
    });
    let known = area.known.get_or_insert_with(HashMap::new);
    if known.len() > AREA_CACHE {
        known.clear();
    }
    for tile in tiles {
        if known.contains_key(&tile) {
            continue;
        }
        let point = json!({ "x": tile.x, "z": tile.z, "level": tile.level });
        let inside = truthy(&host.ask(hook::IN_AREA, &[point])?);
        known.insert(tile, inside);
    }
    Ok(())
}

/// The tiles an npc occupies: its own tile and its south-west path head.
fn push_npc_tiles(session: &dyn Pages, tiles: &mut Vec<Tile>) {
    session.for_each_npc(&mut |npc| {
        tiles.push(Tile {
            x: npc.x,
            z: npc.z,
            level: npc.level,
        });
        tiles.push(Tile {
            x: npc.nx,
            z: npc.nz,
            level: npc.level,
        });
        ControlFlow::Continue(())
    });
}
