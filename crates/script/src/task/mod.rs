//! Surface-neutral task cores: the vocabulary a surface's step-machine host
//! drives (ADR 0009, ADR 0016 item 5).
//!
//! A task core owns the order of one compatibility operation: every branch,
//! wait bound, op, log line and callback it asks. A surface adapter (the
//! script-js `machine::Family` rows) only decodes the arguments, lends the
//! core a [`Host`] and maps each [`Tick`] onto its own step result. Hook
//! indices are positions in the core's own `CALLBACKS` table, which the
//! adapter publishes unchanged.

pub mod autocast;
pub mod dialog;
pub mod ladder;
pub mod spinning;
pub mod teleport_door;

use crate::bank::ops::{BankRow, LocRow};
use crate::bank::request::BankSeatArgs;
use crate::interact::InteractReq;
use api::snapshot::WorldTile;
use serde_json::Value;
use std::time::Instant;

/// What `begin` decided.
pub enum Start<C, T> {
    /// A live run; it is stepped from the next eligible tick.
    Run(C),
    /// Settled without a run.
    Done(T),
    /// Nothing started (missing facts, missing callbacks, bad arguments).
    Refuse(String),
}

/// What one step decided.
pub enum Tick<T, X> {
    /// Nothing more this tick.
    Wait,
    /// Call one awaited callback; its settlement reaches the next step
    /// through [`Host::reply`].
    Call {
        hook: usize,
        args: Vec<Value>,
    },
    Done(T),
    /// End the run with this failure.
    Fail(Failure<X>),
}

/// How a run fails.
pub enum Failure<X> {
    /// An awaited callback threw: the run rejects with that value as is.
    Thrown(X),
    /// The core's own failure message.
    Error(String),
    /// A not-implemented failure with the shared not-implemented error kind.
    NotImplemented(String),
}

impl<T, X> Tick<T, X> {
    /// Call `hook` with `args`.
    pub fn call(hook: usize, args: Vec<Value>) -> Self {
        Self::Call { hook, args }
    }

    /// Fail with the core's own message.
    pub fn error(message: impl Into<String>) -> Self {
        Self::Fail(Failure::Error(message.into()))
    }

    /// Fail as not implemented.
    pub fn not_implemented(message: impl Into<String>) -> Self {
        Self::Fail(Failure::NotImplemented(message.into()))
    }

    /// Fail with the throw of an awaited callback.
    pub fn thrown(thrown: X) -> Self {
        Self::Fail(Failure::Thrown(thrown))
    }
}

/// One step's answer, or the halt of a synchronous callback that ended the
/// run (the adapter then returns at once).
pub type Ticked<T, H> = Result<Tick<T, <H as Host>::Thrown>, <H as Host>::Halt>;

/// The posted scene pages a task core reads. Reads are of the pages posted
/// since the current login, except the `latest_*` reads and [`bank`], which
/// also keep a page posted before it.
///
/// [`bank`]: SceneView::bank
pub trait SceneView {
    type Item: BankRow;
    type Loc: LocRow + Clone;

    /// The posted server tick.
    fn tick(&self) -> Option<u64>;
    /// The player tile posted since login.
    fn here(&self) -> Option<WorldTile>;
    /// The last posted player tile, from before the login too.
    fn latest_here(&self) -> Option<WorldTile>;
    /// Whether the session is in game.
    fn ingame(&self) -> Option<bool>;
    /// `(effective, base)` Hitpoints.
    fn hitpoints(&self) -> Option<(i32, i32)>;
    /// Effective Magic.
    fn magic(&self) -> Option<i32>;
    /// The status of the first journal quest named `quest`; `None` while the
    /// journal tab is not bound or no row has that name.
    fn quest_status(&self, quest: &str) -> Option<&str>;
    /// The backpack rows.
    fn inv(&self) -> Option<&[Self::Item]>;
    /// The backpack size.
    fn inv_size(&self) -> Option<i32>;
    /// The bank rows, from before the login too.
    fn bank(&self) -> Option<&[Self::Item]>;
    /// Whether the bank is open.
    fn bank_open(&self) -> Option<bool>;
    /// The bank's side pack rows.
    fn bank_side(&self) -> Option<&[Self::Item]>;
    /// The posted side modal (`-1` none).
    fn side_modal_id(&self) -> Option<i32>;
    /// The posted loc rows.
    fn locs(&self) -> Option<&[Self::Loc]>;
    /// Whether the chat box offers Continue.
    fn chat_continue(&self) -> Option<bool>;
    /// The chat box's options.
    fn chat_options(&self) -> Option<&[String]>;
    /// The posted chat modal (`-1` none).
    fn chat_modal_id(&self) -> Option<i32>;
    /// The posted main modal (`-1` none).
    fn main_modal_id(&self) -> Option<i32>;
    /// The host fingerprint of the chat page.
    fn chat_page_fingerprint(&self) -> Option<u64>;
}

/// What a task core asks of its surface while it begins or steps.
pub trait Host {
    /// A synchronous callback ended the run; the adapter returns at once.
    type Halt;
    /// What an awaited callback threw, kept as is.
    type Thrown;
    /// The posted scene.
    type Scene: SceneView;

    /// Read the posted scene.
    fn observe<R>(&self, read: impl FnOnce(&Self::Scene) -> R) -> R;
    /// Whether the callback at `hook` was present when the run started.
    fn has(&self, hook: usize) -> bool;
    /// Call the callback at `hook` now; promises are never awaited.
    fn ask(&mut self, hook: usize, args: &[Value]) -> Result<Value, Self::Halt>;
    /// The settlement of the callback the previous step asked for.
    fn reply(&mut self) -> Option<Result<Value, Self::Thrown>>;
    /// Append one game op to this tick's batch.
    fn emit(&mut self, op: InteractReq);
    /// Arm the run's pause-aware deadline `ms` from now.
    fn arm(&mut self, ms: u64);
    /// Whether the armed deadline has passed.
    fn bound_reached(&self) -> bool;
    /// The run clock's now (frozen while paused or held).
    fn now(&self) -> Instant;
    /// The script's game-message mark now.
    fn game_messages_mark(&mut self) -> f64;
    /// Whether a scene event is pending for the script.
    fn event_pending(&self) -> bool;
}

/// A `Traversal.walkResilient(to, { radius, attempts, timeoutMs })` the
/// surface runs for a core.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResilientWalk {
    pub to: WorldTile,
    pub radius: i32,
    pub timeout_ms: u64,
    pub attempts: Option<u32>,
    pub allow_teleports: bool,
}

/// The surface operations a core composes: the resilient walk ladder and
/// `Modals.close()`. At most one of each runs at a time.
pub trait Children<H: Host> {
    /// Ready `walk` without issuing anything; [`Children::step_walk`] issues
    /// its first leg.
    fn prepare_walk(&mut self, walk: ResilientWalk);
    /// Ready `walk` and issue its first leg. `Err(arrived)` when it settled
    /// at once.
    fn start_walk(&mut self, host: &mut H, walk: ResilientWalk) -> Result<(), bool>;
    /// Step the walk: `Some(arrived)` once it settled.
    fn step_walk(&mut self, host: &mut H) -> Option<bool>;
    /// The next log line the walk produced.
    fn walk_log(&mut self) -> Option<String>;
    /// Start `Modals.close()`. `Err(closed)` when it settled at once.
    fn start_close(&mut self, host: &mut H) -> Result<(), bool>;
    /// Step the close: `Some(closed)` once it settled.
    fn step_close(&mut self, host: &mut H) -> Option<bool>;
}

/// One native bank request the surface runs for a core under the core's own
/// lineage. At most one runs at a time.
pub trait BankChild<H: Host> {
    /// Start `args`; `Err` names why it was refused.
    fn start(&mut self, host: &mut H, args: BankSeatArgs) -> Result<(), String>;
    /// Step the request in flight; `Done` carries its result.
    fn step(&mut self, host: &mut H) -> Tick<Value, H::Thrown>;
}

/// The posted tick, 0 before the first.
pub fn posted_tick<H: Host>(host: &H) -> u64 {
    host.observe(|scene| scene.tick().unwrap_or(0))
}

/// Frozen `Tile.distanceTo` (`Tile.ts:18-25`): Chebyshev, `1_000_000 + xz`
/// off another level.
pub fn distance_to(a: WorldTile, b: WorldTile) -> i32 {
    let xz = (a.x - b.x).abs().max((a.z - b.z).abs());
    if a.level == b.level {
        xz
    } else {
        1_000_000 + xz
    }
}

/// Whether a loc lists `op` (lower-cased by the caller) among its present
/// ops, the empty and `hidden` slots no ops (`Query.ts:58-64`).
pub fn loc_offers<L: LocRow>(loc: &L, lowered_op: &str) -> bool {
    for slot in 1..=loc.op_len() {
        if loc.op_label(slot).is_some_and(|have| {
            !have.is_empty() && have != "hidden" && have.to_lowercase() == lowered_op
        }) {
            return true;
        }
    }
    false
}

/// Whether an item row lists `op`, case-insensitively.
pub fn item_offers<R: BankRow>(row: &R, op: &str) -> bool {
    for slot in 1..=row.op_len() {
        if row
            .op_label(slot)
            .is_some_and(|have| have.eq_ignore_ascii_case(op))
        {
            return true;
        }
    }
    false
}

/// `Locs.query().name(name).action(op)` within `within` tiles, with the id
/// when given: the nearest match, the first of equals (`Query.ts`). The name
/// is compared trimmed and case-insensitively.
pub fn find_loc<L: LocRow + Clone>(
    locs: &[L],
    name: &str,
    op: &str,
    within: f64,
    id: Option<i32>,
) -> Option<L> {
    let want_name = name.trim().to_lowercase();
    let want_op = op.to_lowercase();
    locs.iter()
        .filter(|loc| is_candidate(*loc, within, id, &want_name, &want_op))
        .min_by_key(|loc| loc.distance())
        .cloned()
}

/// Whether `loc` is within `within` tiles, carries `id` when one is given,
/// names `want_name` (trimmed, lowercased) and offers `want_op`.
fn is_candidate<L: LocRow>(
    loc: &L,
    within: f64,
    id: Option<i32>,
    want_name: &str,
    want_op: &str,
) -> bool {
    f64::from(loc.distance()) <= within
        && id.is_none_or(|id| loc.id() == id)
        && loc
            .name()
            .is_some_and(|have| have.trim().to_lowercase() == want_name)
        && loc_offers(loc, want_op)
}
