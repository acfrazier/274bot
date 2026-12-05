//! The walk and travel suite (fence F09): frozen `Traversal.walkResilient`,
//! `walkOpening`, `DirectNavigator`, `WalkExecutor.probeDest`,
//! `Traversal.walkTo` with the Karamja boat-fare recovery,
//! `walkToToolVendor` and `createReturnToAnchorTask`, surface-neutral.
//!
//! The policy, the state machines and the frozen constants live here. The
//! JS isolate runs each one as a machine family
//! (`crates/script-js/src/compat/travel.rs`) and lends a stepping row to it
//! as a [`Host`] (`crates/script-js/src/compat/travel_host.rs`): the row's
//! op batch, deadline clock and hooks, and the isolate's walk-wait,
//! inspect-wait and reach services. The posted scene is read through the
//! shared zero-copy lens ([`crate::hunt::scene`]): row scans borrow the
//! isolate's interned pages, so no per-tick read copies a page.
//!
//! A family core answers each step with a [`Poll`]: a `log` line or a
//! `sustain` pump for the script ([`hook`]), a wait, or its result.

pub mod anchor_return;
pub mod boat_fare;
pub mod tool_vendor;
pub mod walk;

use crate::hunt::clock::InstantTaskClock;
use crate::interact::InteractReq;
use crate::reach_rules::Target;
use api::game_data::SelectedGameData;
use api::query::ReachQueryView;
use api::snapshot::WorldTile;
use serde::Deserialize;
use serde_json::Value;
use std::any::Any;
use std::fmt;
use std::sync::Arc;

/// The script hooks every travel family names, in its `CALLBACKS` order.
pub mod hook {
    /// Frozen `log(...)`, not awaited.
    pub const LOG: usize = 0;
    /// Frozen `await Sustain.run()`.
    pub const SUSTAIN: usize = 1;
}

/// What one family step decided.
#[derive(Debug, PartialEq, Eq)]
pub enum Poll<T> {
    /// Call the script's `log` hook with this line, then step again.
    Log(String),
    /// Call the script's `sustain` hook, then step again.
    Sustain,
    /// Nothing more this tick.
    Wait,
    /// The family settled.
    Done(T),
    /// Reject with the thrown reply the step was given.
    Fail,
}

/// An NPC dialogue opener the host runs for a core (frozen `openDialogue`'s
/// `Reach.entityOp`). The core keeps it between steps and steps it through
/// [`Host::step_npc_leg`].
pub trait NpcLeg: Any {
    /// The next line the leg logged.
    fn pop_log(&mut self) -> Option<String>;
    /// The op that stops the walk the leg has in flight.
    fn release(&self) -> Option<InteractReq>;
}

/// A stepping row as the travel cores see it: its op batch, deadline clock
/// and hooks, and the isolate services the cores read besides the posted
/// scene.
pub trait Host {
    /// Append one game op to this tick's batch.
    fn emit(&mut self, op: InteractReq);
    /// The row's pause/hold-aware deadline clock.
    fn clock(&mut self) -> &mut InstantTaskClock;
    /// Whether the callback at `hook` was present when the row started.
    fn has(&self, hook: usize) -> bool;
    /// The outer operation's user-movement baseline.
    fn user_move_intent_baseline(&self) -> u64;
    /// Whether a user movement intent has taken over this operation.
    fn user_move_intent_interrupted(&self) -> bool;
    /// Whether the script's `EventSignal.pending()` / `setInterrupt` holds.
    fn event_pending(&self) -> bool;
    /// Frozen `isArrived` over the posted reach view.
    fn arrived(&self, dest: WorldTile, radius: i32) -> bool;
    /// Read the posted reach view.
    fn reach_view(&self, read: &mut dyn FnMut(&ReachQueryView));
    /// One walk-wait service call (`"begin"`, `"settled"`, ...).
    fn walk_wait(&self, input: &Value) -> Value;
    /// Re-arm a live wait's user-move-intent baseline.
    fn walk_wait_update_baseline(&self, token: u64, baseline: u64);
    /// Whether the walk wait `token` is still the one the host follows.
    fn walk_wait_owns(&self, token: u64) -> bool;
    /// Take the host's request to re-send walk `token`.
    fn walk_wait_take_rearm(&self, token: u64) -> bool;
    /// Take a pending repath request.
    fn take_repath(&self) -> bool;
    /// Leave a repath request for the next walk.
    fn request_repath(&self);
    /// One inspect-wait service call (`"begin"`, `"settled"`, ...).
    fn inspect_wait(&self, input: &Value) -> Value;
    /// The selected (verified) content, or why it is unavailable.
    fn selected_data(&self) -> Result<Arc<SelectedGameData>, &'static str>;
    /// The nearest posted talkable `npc` row as a reach target.
    fn talk_target(&self, npc: &str) -> Option<Target<'static>>;
    /// Frozen `openDialogue(npc)`'s `Reach.entityOp`, not yet stepped.
    fn open_dialogue(&mut self, npc: &str) -> Box<dyn NpcLeg>;
    /// Step a leg [`Host::open_dialogue`] made: `done`, `retry`,
    /// `unreachable` or another end, `None` while it runs.
    fn step_npc_leg(&mut self, leg: &mut dyn NpcLeg) -> Option<&'static str>;
}

/// Read the posted reach view through `host`.
pub fn with_reach_view<R>(host: &dyn Host, read: impl FnOnce(&ReachQueryView) -> R) -> R {
    let mut read = Some(read);
    let mut out = None;
    host.reach_view(&mut |view| {
        let read = read.take().expect("the reach view read runs once");
        out = Some(read(view));
    });
    out.expect("the host did not lend its reach view")
}

/// A tile argument as the shims marshal it (`level` defaults to 0).
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct TileArg {
    pub x: i32,
    pub z: i32,
    #[serde(default)]
    pub level: i32,
}

impl TileArg {
    pub fn world(self) -> WorldTile {
        WorldTile {
            x: self.x,
            z: self.z,
            level: self.level,
        }
    }
}

/// `Tile.toString()`: `(x, z, level)`.
impl fmt::Display for TileArg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({}, {}, {})", self.x, self.z, self.level)
    }
}
