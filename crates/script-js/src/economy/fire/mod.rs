//! Fire lighting and next-tile selection.
//!
//! Frozen `lightFire` uses tinderbox on logs, then Firemaking XP or the
//! cannot-light game-chat line, with `FIRE_START_TICKS` / `FIRE_LIGHT_TICKS`
//! from identical `Firemaking.ts`. Burn lanes are ranked inside the posted
//! plot using native walkability and step masks, excluding Fire locs and
//! refused tiles ([`lanes`]) and the shim's row-less ops answered
//! ([`service`]). JavaScript marshals inputs and dispatches the returned
//! use-on; it does not rank lanes or poll XP. The `NoLightTiles` refused
//! set and the `localFirePlot` half-width live here too ([`plots`]); the
//! isolate's `fire_v8` loader walks the caller's own `runInDir` callbacks.

pub mod lanes;
pub mod plots;
pub mod service;

use super::scene::{Pages, Scene};
use super::{with_scene, Host, Poll};
use crate::hunt::scene::{ItemRef, Tile};
use crate::task::{Start, Tick};
use script::interact::InteractReq;
use serde::Deserialize;
use serde_json::Value;
use std::ops::ControlFlow;

/// Frozen `FIRE_START_TICKS`: wait this many game ticks for the attempt to start.
pub const FIRE_START_TICKS: u64 = 14;
/// Frozen `FIRE_LIGHT_TICKS`: wait this many game ticks for Firemaking XP after start.
pub const FIRE_LIGHT_TICKS: u64 = 150;

const TINDERBOX: &str = "Tinderbox";
const CANT_LIGHT: &str = "can't light a fire here";
const FIRE_LOC: &str = "fire";
/// The posted scene state of a loaded scene.
const SCENE_LOADED: i32 = 2;

fn is_fire(name: &str) -> bool {
    name.eq_ignore_ascii_case(FIRE_LOC)
}

/// The posted Fire locs since login.
fn fire_tiles(pages: &dyn Pages) -> Vec<Tile> {
    let mut fires = Vec::new();
    pages.for_each_loc(&mut |loc| {
        if loc.name.is_some_and(is_fire) {
            fires.push(loc.tile());
        }
        ControlFlow::Continue(())
    });
    fires
}

/// Whether a Fire loc is posted on `tile`.
fn fire_at(pages: &dyn Pages, tile: Tile) -> bool {
    let mut burning = false;
    pages.for_each_loc(&mut |loc| {
        burning = loc.name.is_some_and(is_fire) && loc.tile() == tile;
        if burning {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    burning
}

/// `hay.to_ascii_lowercase().contains(needle)` for a lowercase ASCII
/// needle, without the copy.
fn contains_ascii_ci(hay: &str, needle: &str) -> bool {
    hay.as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

/// A named pack row's identity, kept only for the use-on.
struct Item {
    name: String,
    id: i32,
    slot: i32,
}

/// The first named pack row called `name` with a positive count.
fn first_named(pages: &dyn Pages, name: &str) -> Option<Item> {
    let mut found = None;
    pages.for_each_inv(&mut |row| {
        if !named(row, name) || row.count <= 0 {
            return ControlFlow::Continue(());
        }
        found = Some(Item {
            name: row.name_or_empty().to_string(),
            id: row.id,
            slot: row.slot_or_unset(),
        });
        ControlFlow::Break(())
    });
    found
}

fn named(row: ItemRef<'_>, name: &str) -> bool {
    let have = row.name_or_empty();
    !have.is_empty() && have.eq_ignore_ascii_case(name)
}

/// The summed count of named pack rows called `name`.
fn named_count(pages: &dyn Pages, name: &str) -> i32 {
    let mut total = 0;
    pages.for_each_inv(&mut |row| {
        if named(row, name) {
            total += row.count;
        }
        ControlFlow::Continue(())
    });
    total
}

/// The posted facts the light machine decides from. A logout forgets the
/// session: only pages posted since login count. The tick is always the
/// last posted one.
struct Facts {
    ingame: bool,
    tick: u64,
    here: Option<crate::hunt::scene::Tile>,
    animating: bool,
    firemaking_xp: Option<i32>,
    /// The pack count of the machine's logs.
    logs: i32,
    chat_max_seq: i32,
    cant_light_seq: Option<i32>,
}

impl Facts {
    fn read(scene: &dyn Scene, log_name: &str) -> Self {
        let pages = scene.since_login();
        let (chat_max_seq, cant_light_seq) = chat_marks(pages);
        Self {
            ingame: pages.ingame().unwrap_or(false),
            tick: scene.tick().unwrap_or(0),
            here: pages.here(),
            animating: pages.self_anim().unwrap_or(-1) != -1,
            firemaking_xp: pages.firemaking_xp(),
            logs: named_count(pages, log_name),
            chat_max_seq,
            cant_light_seq,
        }
    }

    fn blocked(&self, mark_seq: i32) -> bool {
        self.cant_light_seq.is_some_and(|seq| seq > mark_seq)
    }

    fn lit(&self, start_xp: Option<i32>) -> bool {
        matches!((start_xp, self.firemaking_xp), (Some(start), Some(now)) if now > start)
    }
}

/// The highest chat seq (`-1` for none) and the highest cannot-light seq.
fn chat_marks(pages: &dyn Pages) -> (i32, Option<i32>) {
    let mut max = -1;
    let mut cant_light = None;
    pages.for_each_chat_line(&mut |line| {
        max = max.max(line.seq);
        if contains_ascii_ci(line.text, CANT_LIGHT) {
            cant_light = Some(cant_light.unwrap_or(line.seq).max(line.seq));
        }
        ControlFlow::Continue(())
    });
    (max, cant_light)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// use-on sent; waiting log drop, cannot-light, or animation.
    WaitStart,
    /// Attempt started; waiting Firemaking XP or cannot-light.
    WaitLight,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LightArgs {
    log_name: String,
}

/// One frozen `lightFire`: the use-on went out at begin; each step reads
/// the scene for the start, the XP or the cannot-light line. Deadlines
/// count this row's steps (one per eligible tick), so paused and held
/// ticks never count toward them.
pub struct LightFire {
    phase: Phase,
    log_name: String,
    start_xp: Option<i32>,
    start_logs: i32,
    mark_seq: i32,
    ticks_left: u64,
}

/// The tinderbox and the first `log_name` logs in the pack.
fn light_items(pages: &dyn Pages, log_name: &str) -> Option<(Item, Item)> {
    if log_name.is_empty() {
        return None;
    }
    first_named(pages, TINDERBOX).zip(first_named(pages, log_name))
}

/// The frozen use-on of `tinder` on `logs`.
fn use_on(tinder: Item, logs: Item) -> InteractReq {
    InteractReq::UseOn {
        kind: "inv".into(),
        x: 0,
        z: 0,
        level: 0,
        index: None,
        source_item_id: (tinder.slot >= 0).then_some(tinder.id),
        source_item_slot: (tinder.slot >= 0).then_some(tinder.slot),
        target_item_id: (logs.slot >= 0).then_some(logs.id),
        target_item_slot: (logs.slot >= 0).then_some(logs.slot),
        name: tinder.name,
        target_name: Some(logs.name),
    }
}

impl LightFire {
    /// The verdict is `lit`, `blocked` or `stalled`.
    pub fn begin(args: LightArgs, host: &mut dyn Host) -> Start<Self, &'static str> {
        let log_name = args.log_name.trim().to_string();
        let (facts, items) = with_scene(host, |scene| {
            let items = light_items(scene.since_login(), &log_name);
            (Facts::read(scene, &log_name), items)
        });
        if log_name.is_empty() {
            trace("begin", "no-match", None, &facts);
            return Start::Done("stalled");
        }
        if !facts.ingame {
            return Start::Done("stalled");
        }
        let Some((tinder, logs)) = items else {
            trace("begin", "missing-items", None, &facts);
            return Start::Done("stalled");
        };
        host.emit(use_on(tinder, logs));
        let machine = Self {
            phase: Phase::WaitStart,
            start_logs: facts.logs,
            log_name,
            start_xp: facts.firemaking_xp,
            mark_seq: facts.chat_max_seq,
            ticks_left: FIRE_START_TICKS,
        };
        trace("begin", "use-on", Some(&machine), &facts);
        Start::Run(machine)
    }

    pub fn step(&mut self, host: &mut dyn Host) -> Poll<&'static str> {
        let facts = with_scene(host, |scene| Facts::read(scene, &self.log_name));
        let step = if facts.ingame {
            self.light_step(&facts)
        } else {
            Tick::Done("stalled")
        };
        if let Tick::Done(result) = &step {
            trace("step", result, Some(self), &facts);
        }
        step
    }

    /// Spend one step of the armed window; true once it has run out.
    fn bound_reached(&mut self) -> bool {
        self.ticks_left = self.ticks_left.saturating_sub(1);
        self.ticks_left == 0
    }

    fn started(&self, facts: &Facts) -> bool {
        facts.logs < self.start_logs || facts.blocked(self.mark_seq) || facts.animating
    }

    fn light_step(&mut self, facts: &Facts) -> Poll<&'static str> {
        if facts.blocked(self.mark_seq) {
            return Tick::Done("blocked");
        }
        if self.phase == Phase::WaitStart && self.started(facts) {
            self.phase = Phase::WaitLight;
            self.ticks_left = FIRE_LIGHT_TICKS;
            return if facts.lit(self.start_xp) {
                Tick::Done("lit")
            } else {
                Tick::Wait
            };
        }
        if self.phase == Phase::WaitLight && facts.lit(self.start_xp) {
            return Tick::Done("lit");
        }
        if self.bound_reached() {
            Tick::Done("stalled")
        } else {
            Tick::Wait
        }
    }
}

/// `BOT_DEBUG=1` diagnostic only: never polls, changes a deadline, or sends
/// an op.
fn trace(at: &str, outcome: &str, machine: Option<&LightFire>, facts: &Facts) {
    if !api::hostlog::debug_enabled() {
        return;
    }
    api::host_log!(
        api::hostlog::Category::ScriptTrace,
        api::hostlog::Level::Debug,
        "fire at={at} tick={} outcome={outcome} phase={:?} logs={} xp={:?} observed_animating={} tile={:?} ticks_left={:?}",
        facts.tick,
        machine.map(|m| m.phase),
        machine.map_or(0, |_| facts.logs),
        facts.firemaking_xp,
        facts.animating,
        facts.here,
        machine.map(|m| m.ticks_left),
    );
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FireSpaceArgs {
    plot: Value,
    max_ticks: u64,
}

/// Frozen `waitForFireSpace`: wait for a fire burning in the plot to clear.
pub struct WaitForFireSpace {
    burning: Vec<Tile>,
    ticks_left: u64,
}

impl WaitForFireSpace {
    pub fn begin(args: FireSpaceArgs, host: &mut dyn Host) -> Start<Self, Value> {
        let Some(plot) = service::plot_from(&args.plot) else {
            return Start::Refuse("invalid fire plot".into());
        };
        if args.max_ticks == 0 || host.event_pending() {
            return Start::Done(Value::Null);
        }
        let mut burning = with_scene(host, |scene| fire_tiles(scene.since_login()));
        burning.retain(|&tile| plot.contains(tile));
        Start::Run(Self {
            burning,
            ticks_left: args.max_ticks,
        })
    }

    /// The server removes the temporary Fire loc after its own lifetime. A
    /// loading scene is not evidence that a previously burning tile cleared.
    pub fn step(&mut self, host: &mut dyn Host) -> Poll<Value> {
        let cleared = !self.burning.is_empty()
            && with_scene(host, |scene| self.any_cleared(scene.since_login()));
        self.ticks_left -= 1;
        if cleared || self.ticks_left == 0 || host.event_pending() {
            Tick::Done(Value::Null)
        } else {
            Tick::Wait
        }
    }

    fn any_cleared(&self, pages: &dyn Pages) -> bool {
        pages.ingame() == Some(true)
            && pages.scene_state() == Some(SCENE_LOADED)
            && pages.has_locs()
            && self.burning.iter().any(|&tile| !fire_at(pages, tile))
    }
}
