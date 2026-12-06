//! Frozen Karamja boat-fare recovery and `Traversal.walkTo`, the `walk-to`
//! family's core.
//!
//! Frozen `Traversal.walkTo` (`Traversal.ts:80–95`): one `WalkExecutor`
//! walk; on a `failed`/`unreachable` outcome `recoverBoatFare`
//! (`karamjaRecovery.ts`), then one more walk. The baked leg of
//! `walkResilient` is the same `Traversal.walkTo` (`Traversal.ts:160–170`),
//! so [`super::walk::Resilient`] embeds [`Recover`] too.
//!
//! `WalkOptions` (`WalkExecutor.ts:113–139, 226–245`): `radius` defaults to
//! 2 and `timeoutMs` to 300 s; teleports are `resolveWalkUseTeleports` (an
//! explicit false wins) gated on `policy.distanceBeforeTeleport`;
//! `maxExpansions` is accepted: it bounds the frozen PathFinder, and the host
//! router searches to its own bound (4,000,000 expansions), never less;
//! `bankItemCounts` is not a host input (the BankBudget fetch reads the live
//! bank). `avoidZones` rectangles ride the walk request and every host
//! search of the walk keeps out of them; a catalog zone id is refused.
//! Teleport id lists, `useShips`/`useShortcuts` false, `pathFollow` and
//! `forceRepath` have no host wire and are refused loud.
//! The caller's `Sustain.run()` runs once a tick while walking, as frozen
//! runs it every follow pass (`WalkExecutor.ts:844–853`).
//!
//! `missingBoatFare` (`karamjaRecovery.ts:16–20`) only applies on Karamja
//! when walking off the island and the route reports exactly one missing
//! coins row whose required count equals the selected full-crate payout and
//! exceeds the amount held. Frozen names the shortfall (`bankPlan.ts:98–113`);
//! the host gets the required total from `walk_missing_carry`
//! (`nav_planner::router::missing_item_reqs`). These rows are only posted for a
//! `NoPath` failure, as frozen only explains an `unreachable` one
//! (`WalkExecutor.ts:466–490`).
//!
//! Karamja facts come from the selected Luthas and banana-crate scripts,
//! plantation/tree configs, identity packs and map placements. The frozen
//! `karamja.ts` orchestration is ported here: talk to Luthas, fill the
//! configured crate from fruiting placements, then talk again. Native talk
//! stages select an untried, walkable, reachable orthogonal stand for every
//! approach, then retry failures within a bounded budget. If Luthas has not
//! been posted yet, a non-interacting staging walk precedes that selection.
//! Frozen primitives ported here: `openDialogue` / `talkChoosingBy` with no rules
//! (`primitives.ts:227–253, 276–318`), `driveChoice` / `driveUntil` /
//! `useOnLoc` / `settleScene` (`prompts.ts:30–93, 316–345`), `pickBananas`
//! (`karamja.ts:45–74`) and `searchBananaCrate` / `readCrateMessages`
//! (`crate.ts:16–60`). `openDialogue`'s `Reach.entityOp` is the host's
//! [`NpcLeg`] ([`Host::open_dialogue`]).
//! `driveUntil`'s `prayerUpkeep` has no host quest-prayer state and is not
//! called; `Sustain.run` is the embedding family's per-tick `sustain` pump.
//! The host posts no chat-modal text, so the strict talk's no-match line cannot
//! quote what the NPC said.

mod facts;
mod crate_dialog;
mod harvest;
mod recover;
mod walk_to;
use facts::*;
use crate_dialog::*;
use harvest::*;
pub use recover::Recover;
pub use walk_to::{WalkTo, WalkToArgs};

use super::hook::{LOG, SUSTAIN};
use super::walk::{
    avoid_refusal, here, interrupted, last_outcome, ours, outcome_for_walk, WalkStop, reset_executor_status,
    resolve_teleports, set_last_outcome, teleport_span_allows, Resilient, Walk,
    WalkExecutorOutcome, WalkOptions,
};
use super::{with_reach_view, Host, NpcLeg, Poll, TileArg};
use crate::hunt::scene::{with_scene, LocRef, Pages};
use crate::interact::{InspectAvoidWire, InteractReq};
use crate::quester::families::dialogue::DRIVE_STEPS;
use crate::reach_rules::StandSearch;
use crate::task::dialog::PAGE_ACK_MS;
use crate::task::Start;
use api::snapshot::WorldTile;
use serde::Deserialize;
use std::cell::Cell;
use std::collections::VecDeque;
use std::ops::ControlFlow;
use std::rc::Rc;
use std::time::Duration;

/// Frozen talk walk bound (`karamjaRecovery.ts:37`).
const TALK_WALK_MS: u64 = 120_000;
/// Frozen `walkResilient(..., { attempts: 3, timeoutMs: 180_000 })` legs.
const LEG_ATTEMPTS: u32 = 3;
const LEG_MS: u64 = 180_000;
/// The frozen three-approach limit. Staging failures use the same budget.
const TALK_ATTEMPTS: u32 = LEG_ATTEMPTS;
/// Frozen `settleScene` (`prompts.ts:30–32`).
const SETTLE_TICKS: u32 = 2;
/// Frozen `searchBananaCrate` message wait (`crate.ts:52`).
const CRATE_READ_MS: u64 = 8_000;
/// Frozen `pickBananas` loop bound and per-pick wait (`karamja.ts:53, 69`).
const PICK_ATTEMPTS: u32 = 40;
const PICK_MS: u64 = 4_000;
/// Frozen `driveUntil` default bound (`prompts.ts:77`).
const DRIVE_UNTIL_MS: u64 = 30_000;
/// Frozen `driveChoice` / `talkChoosingBy` loop bounds.
const CHOICE_PAGES: u32 = 60;
const TALK_PAGES: u32 = DRIVE_STEPS;

thread_local! {
    /// Frozen module-level `recovering` (`karamjaRecovery.ts:22`).
    static RECOVERING: Cell<bool> = const { Cell::new(false) };
}
