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

use super::hook::{LOG, SUSTAIN};
use super::walk::{
    avoid_refusal, here, interrupted, last_outcome, ours, outcome_for_walk, reset_executor_status,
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

/// Holds [`RECOVERING`] for one recovery's life, however it ends.
struct Guard;

impl Guard {
    fn take() -> Option<Self> {
        RECOVERING.with(|flag| (!flag.replace(true)).then_some(Self))
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        RECOVERING.with(|flag| flag.set(false));
    }
}

/// Frozen `onIsland` (`karamjaRecovery.ts:12–14`).
fn on_island(tile: WorldTile) -> bool {
    tile.level == 0 && (2700..3000).contains(&tile.x) && (2880..=3255).contains(&tile.z)
}
/// The frozen grove center is a free tile; anchor on its nearest content tree.
const FROZEN_GROVE_ANCHOR: WorldTile = WorldTile {
    x: 2926,
    z: 3160,
    level: 0,
};

/// Choose the content tree nearest the frozen grove center in Chebyshev tile
/// distance, with plane, z, then x as deterministic tie-breakers.
fn grove_anchor(spawns: &[api::game_data::KaramjaSpawn]) -> Option<WorldTile> {
    spawns
        .iter()
        .min_by_key(|spawn| {
            let dx = (i64::from(spawn.x) - i64::from(FROZEN_GROVE_ANCHOR.x)).abs();
            let dz = (i64::from(spawn.z) - i64::from(FROZEN_GROVE_ANCHOR.z)).abs();
            (
                dx.max(dz),
                (spawn.plane - FROZEN_GROVE_ANCHOR.level).abs(),
                spawn.plane,
                spawn.z,
                spawn.x,
            )
        })
        .map(|spawn| WorldTile {
            x: spawn.x,
            z: spawn.z,
            level: spawn.plane,
        })
}

struct TreeAction {
    id: i32,
    action: String,
}

struct BoatFacts {
    coins: i32,
    banana: i32,
    crate_loc: i32,
    tree_actions: Vec<TreeAction>,
    luthas_name: String,
    luthas_anchor: WorldTile,
    crate_tile: WorldTile,
    grove_tile: WorldTile,
    crate_capacity: i32,
    coin_payout: i32,
    crate_search: String,
    preferences: [String; 3],
}

impl BoatFacts {
    fn selected(host: &dyn Host) -> Result<Rc<Self>, String> {
        let data = host.selected_data().map_err(str::to_string)?;
        let facts = data.karamja().ok_or_else(|| {
            "Karamja recovery facts are unavailable for selected content".to_string()
        })?;
        let coins = data
            .item_by_alias("coins")
            .ok_or_else(|| "selected content has no coins item".to_string())?
            .id;
        let banana = data
            .item_by_alias("banana")
            .ok_or_else(|| "selected content has no banana item".to_string())?
            .id;
        let luthas = data
            .npc_by_config(&facts.luthas_spawn.config)
            .ok_or_else(|| "selected content has no Karamja plantation NPC".to_string())?;
        if !luthas
            .ops
            .iter()
            .any(|action| action.eq_ignore_ascii_case("Talk-to"))
        {
            return Err("selected Luthas has no Talk-to operation".to_string());
        }
        let luthas_name = luthas
            .display
            .as_deref()
            .filter(|name| !name.is_empty())
            .ok_or_else(|| "selected Luthas has no display name".to_string())?
            .to_string();
        let crate_loc = data
            .loc_by_config(&facts.crate_spawn.config)
            .ok_or_else(|| "selected content has no Karamja crate loc".to_string())?;
        let crate_search = crate_loc
            .ops
            .first()
            .cloned()
            .ok_or_else(|| "selected Karamja crate has no operation".to_string())?;
        let mut tree_actions: Vec<TreeAction> = Vec::with_capacity(facts.banana_tree_configs.len());
        for config in &facts.banana_tree_configs {
            let loc = data
                .loc_by_config(config)
                .ok_or_else(|| format!("selected content has no banana tree loc {config}"))?;
            let action = loc
                .ops
                .first()
                .cloned()
                .ok_or_else(|| format!("selected banana tree {config} has no operation"))?;
            if let Some(existing) = tree_actions.iter().find(|tree| tree.id == loc.id) {
                if existing.action != action {
                    return Err(
                        "selected banana tree states disagree on their operation".to_string()
                    );
                }
            } else {
                tree_actions.push(TreeAction { id: loc.id, action });
            }
        }
        let tile = |spawn: &api::game_data::KaramjaSpawn| WorldTile {
            x: spawn.x,
            z: spawn.z,
            level: spawn.plane,
        };
        let grove_tile = grove_anchor(&facts.banana_tree_spawns)
            .ok_or_else(|| "selected content has no banana tree placement".to_string())?;
        Ok(Rc::new(Self {
            coins,
            banana,
            crate_loc: crate_loc.id,
            tree_actions,
            luthas_name,
            luthas_anchor: tile(&facts.luthas_spawn),
            crate_tile: tile(&facts.crate_spawn),
            grove_tile,
            crate_capacity: facts.crate_capacity,
            coin_payout: facts.coin_payout,
            crate_search,
            preferences: [
                facts.dialogue.employment.clone(),
                facts.dialogue.paid.clone(),
                facts.dialogue.incomplete.clone(),
            ],
        }))
    }

    fn is_fruiting_tree(&self, row: &LocRef<'_>) -> bool {
        self.tree_actions
            .iter()
            .any(|tree| row.id == tree.id && has_op(row, &tree.action))
    }

    fn tree_action(&self, id: i32) -> Option<&str> {
        self.tree_actions
            .iter()
            .find(|tree| tree.id == id)
            .map(|tree| tree.action.as_str())
    }
}

/// Frozen `Inventory.countById(id)` from the posted backpack.
fn held(id: i32) -> i32 {
    with_scene(|scene| {
        let mut count = 0;
        scene.since_login().for_each_inv(&mut |row| {
            if row.id == id {
                count += row.count;
            }
            ControlFlow::Continue(())
        });
        count
    })
}

/// Frozen `Inventory.isFull()`.
fn inventory_full() -> bool {
    with_scene(|scene| {
        let session = scene.since_login();
        let size = session.inv_size().unwrap_or(0);
        let mut used = 0usize;
        session.for_each_inv(&mut |row| {
            if row.name.is_some_and(|name| !name.is_empty()) {
                used += 1;
            }
            ControlFlow::Continue(())
        });
        size > 0 && used >= usize::try_from(size).unwrap_or(usize::MAX)
    })
}

/// Whether the current failed walk reports the exact selected boat fare.
fn missing_boat_fare(facts: &BoatFacts) -> bool {
    let coins_held = held(facts.coins);
    with_scene(|scene| {
        let mut rows = 0usize;
        let mut only = None;
        scene.since_login().for_each_walk_missing_carry(&mut |row| {
            rows += 1;
            only = Some(row);
            if rows > 1 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        rows == 1
            && only.is_some_and(|row| {
                row.id == facts.coins && row.count == facts.coin_payout && row.count > coins_held
            })
    })
}

/// Cheap frozen island gate, checked before resolving selected game facts.
fn is_island_exit(dest: WorldTile) -> bool {
    here().is_some_and(|from| on_island(from) && !on_island(dest))
}
fn recovery_facts(
    dest: WorldTile,
    host: &dyn Host,
    logs: &mut VecDeque<String>,
) -> Result<Option<Rc<BoatFacts>>, bool> {
    if !is_island_exit(dest) {
        return Ok(None);
    }
    let facts = BoatFacts::selected(host).map_err(|error| {
        logs.push_back(format!("boat fare recovery facts unavailable: {error}"));
        false
    })?;
    Ok(missing_boat_fare(&facts).then_some(facts))
}

/// One posted loc the frozen query picked: its op target.
struct LocHit {
    id: i32,
    name: String,
    x: i32,
    z: i32,
    level: i32,
}

/// Frozen `Locs.query()...within(within).nearest()` over the posted locs.
fn nearest_loc(within: i32, keep: impl Fn(&LocRef<'_>) -> bool) -> Option<LocHit> {
    with_scene(|scene| {
        let mut nearest: Option<(i32, LocHit)> = None;
        scene.since_login().for_each_loc(&mut |row| {
            if row.distance <= within
                && keep(&row)
                && nearest
                    .as_ref()
                    .is_none_or(|(distance, _)| row.distance < *distance)
            {
                nearest = Some((
                    row.distance,
                    LocHit {
                        id: row.id,
                        name: row.name_or_empty().to_string(),
                        x: row.x,
                        z: row.z,
                        level: row.level,
                    },
                ));
            }
            ControlFlow::Continue(())
        });
        nearest.map(|(_, hit)| hit)
    })
}

fn has_op(row: &LocRef<'_>, op: &str) -> bool {
    row.actions.iter().any(|have| have.eq_ignore_ascii_case(op))
}

/// Frozen `loc.interact` against the operation exposed by selected loc data.
fn search(loc: &LocHit, action: &str, host: &mut dyn Host) {
    host.emit(InteractReq::Loc {
        x: loc.x,
        z: loc.z,
        level: loc.level,
        action: action.into(),
        id: Some(loc.id),
    });
}

/// Frozen `crate.ts` `CrateState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CrateState {
    rum: bool,
    bananas: i32,
}

/// Frozen `readCrateMessages` (`crate.ts:16–33`).
fn read_crate_messages(text: &str, capacity: i32) -> Option<CrateState> {
    let text = text.to_lowercase();
    let rum = text.contains("there is some rum in here")
        || text.contains("there is also some rum stashed in here");
    if text.contains("the crate is completely empty") {
        return Some(CrateState {
            rum: false,
            bananas: 0,
        });
    }
    if text.contains("the crate is full of bananas") {
        return Some(CrateState {
            rum,
            bananas: capacity,
        });
    }
    // `/the crate has (\d+) bananas? inside/`
    let mut rest = text.as_str();
    while let Some(at) = rest.find("the crate has ") {
        let after = &rest[at + "the crate has ".len()..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 {
            let tail = &after[digits..];
            if tail.starts_with(" bananas inside") || tail.starts_with(" banana inside") {
                if let Ok(bananas) = after[..digits].parse() {
                    return Some(CrateState { rum, bananas });
                }
            }
        }
        rest = after;
    }
    rum.then_some(CrateState { rum, bananas: 0 })
}

/// The game lines since `mark`, joined by `separator` (frozen
/// `said().join(' ')`).
fn said_since(mark: i32, separator: &str) -> String {
    with_scene(|scene| {
        let mut said = String::new();
        let mut first = true;
        scene.since_login().for_each_chat_line(&mut |line| {
            if line.seq > mark {
                if !first {
                    said.push_str(separator);
                }
                first = false;
                said.push_str(line.text);
            }
            ControlFlow::Continue(())
        });
        said
    })
}

/// The highest posted chat-line sequence (frozen `GameMessages.mark()`).
fn chat_mark() -> i32 {
    with_scene(|scene| {
        let mut mark: Option<i32> = None;
        scene.since_login().for_each_chat_line(&mut |line| {
            mark = Some(mark.map_or(line.seq, |have| have.max(line.seq)));
            ControlFlow::Continue(())
        });
        mark.unwrap_or(0)
    })
}

/// The posted chat modal id and Continue flag.
fn chat_state() -> (i32, bool) {
    with_scene(|scene| {
        let session = scene.since_login();
        (
            session.chat_modal_id().unwrap_or(-1),
            session.chat_continue().unwrap_or(false),
        )
    })
}

/// Frozen `pickPreferred` (`script::task::dialog::pick_preferred`) over
/// the borrowed option page: the first fragment (in order) that some
/// option contains, case-insensitively; a matched empty option is no pick.
fn pick_preferred(pages: &dyn Pages, prefer: &[String]) -> Option<usize> {
    prefer.iter().find_map(|fragment| {
        let want = fragment.to_lowercase();
        let mut index = 0usize;
        let mut found = None;
        pages.for_each_chat_option(&mut |option| {
            if option.to_lowercase().contains(&want) {
                found = (!option.is_empty()).then_some(index);
                return ControlFlow::Break(());
            }
            index += 1;
            ControlFlow::Continue(())
        });
        found
    })
}

/// A resilient leg of the recovery: its own walks never recover again.
fn leg(dest: WorldTile, radius: i32, host: &mut dyn Host) -> Result<Resilient, bool> {
    Resilient::new(dest, radius, LEG_MS, Some(LEG_ATTEMPTS), false)
        .without_boat_fare()
        .start(host)
}

/// Step a resilient leg, moving its log lines to `logs`.
fn step_leg(
    walk: &mut Resilient,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> Option<bool> {
    let done = walk.step(host);
    while let Some(line) = walk.pop_log() {
        logs.push_back(line);
    }
    done
}

/// Page phases shared by [`DialogPages`].
enum PagePhase {
    Head,
    /// Frozen `ChatDialog.continue` / `chooseOption` ack wait, then the
    /// frozen `delayTicks(then)`.
    Ack {
        before: i32,
        then: u32,
    },
    Ticks(u32),
}

/// Frozen `talkChoosingBy(npc, [], prefer)`'s page loop (`strict`) or
/// `driveChoice(prefer)` (`prompts.ts:40–64`).
struct DialogPages {
    strict: bool,
    prefer: Vec<String>,
    pages: u32,
    phase: PagePhase,
}

impl DialogPages {
    fn new(strict: bool, prefer: &[String]) -> Self {
        Self {
            strict,
            prefer: prefer.to_vec(),
            pages: 0,
            phase: PagePhase::Head,
        }
    }

    fn step(&mut self, host: &mut dyn Host, logs: &mut VecDeque<String>) -> Option<bool> {
        loop {
            match std::mem::replace(&mut self.phase, PagePhase::Head) {
                PagePhase::Ack { before, then } => {
                    let (modal, cont) = chat_state();
                    self.phase = if modal != before || cont || host.clock().bound_reached() {
                        host.clock().deadline = None;
                        PagePhase::Ticks(then)
                    } else {
                        PagePhase::Ack { before, then }
                    };
                    return None;
                }
                PagePhase::Ticks(left) if left > 1 => {
                    self.phase = PagePhase::Ticks(left - 1);
                    return None;
                }
                PagePhase::Ticks(_) => {}
                PagePhase::Head => return self.head(host, logs),
            }
        }
    }

    fn head(&mut self, host: &mut dyn Host, logs: &mut VecDeque<String>) -> Option<bool> {
        let (modal, cont) = chat_state();
        let limit = if self.strict {
            TALK_PAGES
        } else {
            CHOICE_PAGES
        };
        if self.pages >= limit {
            return Some(modal == -1);
        }
        self.pages += 1;
        if self.strict && interrupted(host) {
            return Some(false);
        }
        if cont {
            host.emit(InteractReq::ContinueDialog { component_id: None });
            host.clock().arm(PAGE_ACK_MS);
            self.phase = PagePhase::Ack {
                before: modal,
                then: 1,
            };
            return None;
        }
        let pick = with_scene(|scene| {
            let session = scene.since_login();
            let mut posted = false;
            session.for_each_chat_option(&mut |_| {
                posted = true;
                ControlFlow::Break(())
            });
            if !posted {
                return None;
            }
            Some(
                pick_preferred(session, &self.prefer)
                    .ok_or_else(|| session.chat_options().join(" | ")),
            )
        });
        match pick {
            Some(Ok(index)) => {
                host.emit(InteractReq::Answer {
                    option: i32::try_from(index + 1).unwrap_or(i32::MAX),
                });
                host.clock().arm(PAGE_ACK_MS);
                self.phase = PagePhase::Ack {
                    before: modal,
                    then: 2,
                };
                None
            }
            Some(Err(options)) => {
                logs.push_back(if self.strict {
                    format!("no rule or preference matched [{options}] after \"\"")
                } else {
                    format!("no preferred option in [{options}]")
                });
                Some(false)
            }
            None if modal == -1 => Some(true),
            None => {
                self.phase = PagePhase::Ticks(1);
                None
            }
        }
    }
}

/// Frozen strict Luthas dialogue using selected NPC identity and choices.
enum Talk {
    Open(Box<dyn NpcLeg>),
    Drive(DialogPages),
}

impl Talk {
    /// Frozen `openDialogue`'s synchronous head (`primitives.ts:228–237`).
    fn start(
        facts: &BoatFacts,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Result<Self, bool> {
        let (modal, cont) = chat_state();
        if modal != -1 || cont {
            return Ok(Self::Drive(DialogPages::new(true, &facts.preferences)));
        }
        if host.talk_target(&facts.luthas_name).is_none() {
            logs.push_back(format!("no '{}' nearby to talk to", facts.luthas_name));
            return Err(false);
        }
        Ok(Self::Open(host.open_dialogue(&facts.luthas_name)))
    }

    fn step(
        &mut self,
        facts: &BoatFacts,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> TalkProgress {
        match self {
            Self::Open(reach) => {
                let status = host.step_npc_leg(&mut **reach);
                while let Some(line) = reach.pop_log() {
                    logs.push_back(line);
                }
                match status {
                    None => TalkProgress::Pending,
                    Some("done") => {
                        *self = Self::Drive(DialogPages::new(true, &facts.preferences));
                        self.step(facts, host, logs)
                    }
                    Some("unreachable") => TalkProgress::Failed(ApproachFailure::Reach),
                    Some("retry") => {
                        logs.push_back(format!("'{}' never opened a dialogue", facts.luthas_name));
                        TalkProgress::Failed(ApproachFailure::DialogueTimeout)
                    }
                    Some(_) => {
                        logs.push_back(format!("'{}' never opened a dialogue", facts.luthas_name));
                        TalkProgress::Done(false)
                    }
                }
            }
            Self::Drive(pages) => pages
                .step(host, logs)
                .map_or(TalkProgress::Pending, TalkProgress::Done),
        }
    }
}

#[derive(Clone, Copy)]
enum ApproachFailure {
    Walk,
    Reach,
    DialogueTimeout,
    Dialogue,
}

impl ApproachFailure {
    const fn label(self) -> &'static str {
        match self {
            Self::Walk => "walk",
            Self::Reach => "reach",
            Self::DialogueTimeout => "dialogue-timeout",
            Self::Dialogue => "dialogue",
        }
    }

    const fn fallback(self) -> &'static str {
        match self {
            Self::Walk => "the host walk did not reach the selected stand",
            Self::Reach => "the server reported that Luthas was unreachable",
            Self::DialogueTimeout => "Luthas did not open a dialogue",
            Self::Dialogue => "the dialogue did not complete",
        }
    }
}

enum TalkProgress {
    Pending,
    Failed(ApproachFailure),
    Done(bool),
}

/// Frozen `searchBananaCrate` (`crate.ts:36–60`).
struct SearchCrate {
    phase: SearchCratePhase,
    walk: Option<Resilient>,
}

#[derive(Clone, Copy)]
enum SearchCratePhase {
    Walk,
    Settle(u32),
    Read { mark: i32 },
}

impl SearchCrate {
    fn start(
        facts: &BoatFacts,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Result<Self, Option<CrateState>> {
        match leg(facts.crate_tile, 2, host) {
            Ok(walk) => Ok(Self {
                phase: SearchCratePhase::Walk,
                walk: Some(walk),
            }),
            Err(true) => Ok(Self {
                phase: SearchCratePhase::Settle(SETTLE_TICKS),
                walk: None,
            }),
            Err(false) => {
                logs.push_back("could not reach the plantation crate".into());
                Err(None)
            }
        }
    }

    fn step(
        &mut self,
        facts: &BoatFacts,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<Option<CrateState>> {
        match self.phase {
            SearchCratePhase::Walk => {
                let reached = step_leg(
                    self.walk
                        .as_mut()
                        .expect("walking crate search retains its resilient walk"),
                    host,
                    logs,
                )?;
                match reached {
                    true => {
                        self.walk = None;
                        self.phase = SearchCratePhase::Settle(SETTLE_TICKS);
                        None
                    }
                    false => {
                        logs.push_back("could not reach the plantation crate".into());
                        Some(None)
                    }
                }
            }
            SearchCratePhase::Settle(left) if left > 1 => {
                self.phase = SearchCratePhase::Settle(left - 1);
                None
            }
            SearchCratePhase::Settle(_) => {
                let Some(crate_loc) = nearest_loc(6, |row| {
                    row.id == facts.crate_loc && has_op(row, &facts.crate_search)
                }) else {
                    logs.push_back("no searchable Crate at the plantation".into());
                    return Some(None);
                };
                let mark = chat_mark();
                search(&crate_loc, &facts.crate_search, host);
                host.clock().arm(CRATE_READ_MS);
                self.phase = SearchCratePhase::Read { mark };
                None
            }
            SearchCratePhase::Read { mark } => {
                let said = said_since(mark, " ");
                let state = read_crate_messages(&said, facts.crate_capacity);
                if state.is_none() && !host.clock().bound_reached() {
                    return None;
                }
                logs.push_back(match state {
                    Some(state) => format!(
                        "plantation crate: rum={} bananas={}",
                        state.rum, state.bananas
                    ),
                    None => format!(
                        "plantation crate said nothing readable: [{}]",
                        said_since(mark, " | ")
                    ),
                });
                Some(state)
            }
        }
    }
}

/// Frozen `pickBananas(want)` (`karamja.ts:45–74`).
struct Pick {
    want: i32,
    attempt: u32,
    phase: PickPhase,
    walk: Option<Resilient>,
}

#[derive(Clone, Copy)]
enum PickPhase {
    Walk,
    Settle(u32),
    Wait { before: i32 },
}

impl Pick {
    fn start(
        facts: &BoatFacts,
        want: i32,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Result<Self, i32> {
        if held(facts.banana) >= want {
            return Err(held(facts.banana));
        }
        let (phase, walk) = match leg(facts.grove_tile, 4, host) {
            Ok(walk) => (PickPhase::Walk, Some(walk)),
            Err(true) => (PickPhase::Settle(SETTLE_TICKS), None),
            Err(false) => {
                logs.push_back("could not reach the banana grove".into());
                return Err(held(facts.banana));
            }
        };
        let mut pick = Self {
            want,
            attempt: 0,
            phase,
            walk,
        };
        if matches!(pick.phase, PickPhase::Settle(_)) {
            if let Some(done) = pick.next(facts, logs) {
                return Err(done);
            }
        }
        Ok(pick)
    }

    /// The loop head: `Some(picked)` once the loop ends.
    fn next(&mut self, facts: &BoatFacts, logs: &mut VecDeque<String>) -> Option<i32> {
        if self.attempt >= PICK_ATTEMPTS || held(facts.banana) >= self.want || inventory_full() {
            return Some(self.finish(facts, logs));
        }
        self.walk = None;
        self.phase = PickPhase::Settle(SETTLE_TICKS);
        None
    }

    fn finish(&self, facts: &BoatFacts, logs: &mut VecDeque<String>) -> i32 {
        let picked = held(facts.banana);
        logs.push_back(format!("picked {picked} bananas"));
        picked
    }

    fn step(
        &mut self,
        facts: &BoatFacts,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<i32> {
        match self.phase {
            PickPhase::Walk => {
                let reached = step_leg(
                    self.walk
                        .as_mut()
                        .expect("banana picker retains its resilient walk"),
                    host,
                    logs,
                )?;
                match reached {
                    true => {
                        self.walk = None;
                        self.next(facts, logs)
                    }
                    false => {
                        logs.push_back("could not reach the banana grove".into());
                        Some(held(facts.banana))
                    }
                }
            }
            PickPhase::Settle(left) if left > 1 => {
                self.phase = PickPhase::Settle(left - 1);
                None
            }
            PickPhase::Settle(_) => {
                let Some(tree) = nearest_loc(20, |row| facts.is_fruiting_tree(row)) else {
                    logs.push_back("no bearing Banana Tree in range of the grove anchor".into());
                    return Some(self.finish(facts, logs));
                };
                let Some(action) = facts.tree_action(tree.id) else {
                    logs.push_back("selected banana tree has no content operation".into());
                    return Some(self.finish(facts, logs));
                };
                let before = held(facts.banana);
                search(&tree, action, host);
                host.clock().arm(PICK_MS);
                self.phase = PickPhase::Wait { before };
                None
            }
            PickPhase::Wait { before } => {
                if held(facts.banana) <= before && !host.clock().bound_reached() {
                    return None;
                }
                host.clock().deadline = None;
                self.attempt += 1;
                self.next(facts, logs)
            }
        }
    }
}

/// Frozen `driveUntil(expect, [], log)` (`prompts.ts:73–93`) with the
/// selected banana item as its `useOnLoc` goal.
struct DriveUntil {
    before: i32,
    deadline: std::time::Instant,
    choice: Option<DialogPages>,
}

impl DriveUntil {
    fn expect(&self, facts: &BoatFacts) -> bool {
        held(facts.banana) < self.before
    }

    fn step(
        &mut self,
        facts: &BoatFacts,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<bool> {
        if let Some(choice) = self.choice.as_mut() {
            if !choice.step(host, logs)? {
                return Some(self.expect(facts));
            }
            self.choice = None;
            return None;
        }
        if host.clock().now() >= self.deadline {
            return Some(self.expect(facts));
        }
        if self.expect(facts) {
            return Some(true);
        }
        let (modal, cont) = chat_state();
        if modal != -1 || cont {
            self.choice = Some(DialogPages::new(false, &[]));
            return self.step(facts, host, logs);
        }
        None
    }
}

/// Frozen `useOnLoc` over selected banana and crate facts (`prompts.ts:316–345`).
enum PackOne {
    Walk { before: i32, walk: Resilient },
    Settle { before: i32, left: u32 },
    Drive(DriveUntil),
}

impl PackOne {
    fn start(facts: &BoatFacts, host: &mut dyn Host) -> Result<Self, bool> {
        let before = held(facts.banana);
        match leg(facts.crate_tile, 2, host) {
            Ok(walk) => Ok(Self::Walk { before, walk }),
            Err(true) => Ok(Self::Settle {
                before,
                left: SETTLE_TICKS,
            }),
            Err(false) => Err(false),
        }
    }

    fn step(
        &mut self,
        facts: &BoatFacts,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<bool> {
        match self {
            Self::Walk { before, walk } => {
                if !step_leg(walk, host, logs)? {
                    return Some(false);
                }
                *self = Self::Settle {
                    before: *before,
                    left: SETTLE_TICKS,
                };
                None
            }
            Self::Settle { left, .. } if *left > 1 => {
                *left -= 1;
                None
            }
            Self::Settle { before, .. } => {
                let before = *before;
                let target = nearest_loc(6, |row| row.id == facts.crate_loc);
                let item = with_scene(|scene| {
                    let mut item = None;
                    scene.since_login().for_each_inv(&mut |row| {
                        if row.id == facts.banana {
                            item = Some((row.name_or_empty().to_string(), row.slot));
                            return ControlFlow::Break(());
                        }
                        ControlFlow::Continue(())
                    });
                    item
                });
                let (Some(target), Some((name, slot))) = (target, item) else {
                    logs.push_back(format!(
                        "no crate id {} or item {} near ({},{})",
                        facts.crate_loc, facts.banana, facts.crate_tile.x, facts.crate_tile.z
                    ));
                    return Some(false);
                };
                host.emit(InteractReq::UseOn {
                    name,
                    kind: "loc".into(),
                    target_name: Some(target.name),
                    x: target.x,
                    z: target.z,
                    level: target.level,
                    index: None,
                    source_item_id: Some(facts.banana),
                    source_item_slot: slot,
                    target_item_id: None,
                    target_item_slot: None,
                });
                *self = Self::Drive(DriveUntil {
                    before,
                    deadline: host.clock().now() + Duration::from_millis(DRIVE_UNTIL_MS),
                    choice: None,
                });
                None
            }
            Self::Drive(drive) => drive.step(facts, host, logs),
        }
    }
}

/// Frozen `fillCrate` (`karamja.ts:79–113`).
struct Fill {
    facts: Rc<BoatFacts>,
    pass: i32,
    want: i32,
    packed: i32,
    phase: FillPhase,
}

enum FillPhase {
    Search(SearchCrate),
    Pick(Pick),
    WalkCrate(Resilient),
    Settle(u32),
    Pack(PackOne),
    Final(SearchCrate),
}

impl Fill {
    fn start(
        facts: Rc<BoatFacts>,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Result<Self, bool> {
        let mut fill = Self {
            facts,
            pass: 0,
            want: 0,
            packed: 0,
            phase: FillPhase::Settle(0),
        };
        match fill.pass_head(host, logs) {
            Some(done) => Err(done),
            None => Ok(fill),
        }
    }

    /// The `for (pass < crate_capacity)` head, else the closing read.
    fn pass_head(&mut self, host: &mut dyn Host, logs: &mut VecDeque<String>) -> Option<bool> {
        let start = SearchCrate::start(&self.facts, host, logs);
        if self.pass >= self.facts.crate_capacity {
            return match start {
                Ok(search) => {
                    self.phase = FillPhase::Final(search);
                    None
                }
                Err(_) => Some(false),
            };
        }
        match start {
            Ok(search) => {
                self.phase = FillPhase::Search(search);
                None
            }
            Err(_) => Some(false),
        }
    }

    fn after_read(
        &mut self,
        state: CrateState,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<bool> {
        if state.bananas >= self.facts.crate_capacity {
            return Some(true);
        }
        self.want = self.facts.crate_capacity - state.bananas;
        match Pick::start(&self.facts, self.want, host, logs) {
            Ok(pick) => {
                self.phase = FillPhase::Pick(pick);
                None
            }
            Err(picked) => self.after_pick(picked, host, logs),
        }
    }

    fn after_pick(
        &mut self,
        picked: i32,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<bool> {
        if picked == 0 {
            logs.push_back("the grove gave up no bananas".into());
            return Some(false);
        }
        match leg(self.facts.crate_tile, 2, host) {
            Ok(walk) => {
                self.phase = FillPhase::WalkCrate(walk);
                None
            }
            Err(true) => {
                self.phase = FillPhase::Settle(SETTLE_TICKS);
                None
            }
            Err(false) => Some(false),
        }
    }

    /// The pack loop head (`packed < want && held(banana) > 0`).
    fn pack_head(&mut self, host: &mut dyn Host, logs: &mut VecDeque<String>) -> Option<bool> {
        if self.packed < self.want && held(self.facts.banana) > 0 {
            if let Ok(pack) = PackOne::start(&self.facts, host) {
                self.phase = FillPhase::Pack(pack);
                return None;
            }
        }
        self.pass += 1;
        self.pass_head(host, logs)
    }

    fn step(&mut self, host: &mut dyn Host, logs: &mut VecDeque<String>) -> Option<bool> {
        match &mut self.phase {
            FillPhase::Search(search) => match search.step(&self.facts, host, logs)? {
                None => Some(false),
                Some(state) => self.after_read(state, host, logs),
            },
            FillPhase::Final(search) => Some(
                search
                    .step(&self.facts, host, logs)?
                    .is_some_and(|state| state.bananas >= self.facts.crate_capacity),
            ),
            FillPhase::Pick(pick) => {
                let picked = pick.step(&self.facts, host, logs)?;
                self.after_pick(picked, host, logs)
            }
            FillPhase::WalkCrate(walk) => {
                if !step_leg(walk, host, logs)? {
                    return Some(false);
                }
                self.phase = FillPhase::Settle(SETTLE_TICKS);
                None
            }
            FillPhase::Settle(left) if *left > 1 => {
                *left -= 1;
                None
            }
            FillPhase::Settle(_) => {
                self.packed = 0;
                self.pack_head(host, logs)
            }
            FillPhase::Pack(pack) => {
                if !pack.step(&self.facts, host, logs)? {
                    self.packed = self.want;
                } else {
                    self.packed += 1;
                }
                self.pack_head(host, logs)
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct TriedStands {
    tiles: [Option<WorldTile>; TALK_ATTEMPTS as usize * 2],
}

impl TriedStands {
    fn contains(&self, tile: WorldTile) -> bool {
        self.tiles.contains(&Some(tile))
    }

    fn insert(&mut self, tile: WorldTile) {
        if self.contains(tile) {
            return;
        }
        if let Some(slot) = self.tiles.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(tile);
        }
    }
}

fn next_talk_stand(
    host: &dyn Host,
    npc: &str,
    tried: &TriedStands,
) -> Result<WorldTile, &'static str> {
    let Some(target) = host.talk_target(npc) else {
        return Err("no posted talkable Luthas row");
    };
    let Some(from) = here() else {
        return Err("the observed player tile is unavailable");
    };
    let search = with_reach_view(host, |view| {
        target.next_stand_in(Some(view), from, |stand| tried.contains(stand))
    });
    match search {
        StandSearch::Found(stand) => Ok(stand),
        StandSearch::Unknown => Err("the posted reach flood does not start on the player"),
        StandSearch::Exhausted => Err("no untried reachable stand beside Luthas is available"),
    }
}

fn record_recovery_log(logs: &mut VecDeque<String>, line: String) {
    api::host_log!(
        api::hostlog::Category::ScriptLifecycle,
        api::hostlog::Level::Warn,
        "{}",
        line
    );
    logs.push_back(line);
}

fn log_approach_failure(
    logs: &mut VecDeque<String>,
    attempt: u32,
    cause: ApproachFailure,
    stand: WorldTile,
    detail: &str,
) {
    let line = format!(
        "boat fare Luthas approach {attempt}/{TALK_ATTEMPTS} failed cause={} stand=({},{},{}) detail={detail}",
        cause.label(),
        stand.x, stand.z, stand.level
    );
    record_recovery_log(logs, line);
}

fn log_staging_failure(logs: &mut VecDeque<String>, attempt: u32, tile: WorldTile, detail: &str) {
    record_recovery_log(
        logs,
        format!(
            "boat fare Luthas staging attempt {attempt}/{TALK_ATTEMPTS} failed tile=({},{},{}) detail={detail}",
            tile.x, tile.z, tile.level
        ),
    );
}

fn log_terminal_failure(logs: &mut VecDeque<String>, attempt: u32, detail: &str) {
    let line = format!(
        "boat fare Luthas recovery ended after attempt {attempt}/{TALK_ATTEMPTS}: {detail}"
    );
    record_recovery_log(logs, line);
}

enum Stage {
    LocateLuthas {
        second: bool,
        attempt: u32,
        tried_stands: TriedStands,
        staging_tile: WorldTile,
        walk: Walk,
    },
    WaitLuthas {
        second: bool,
        attempt: u32,
        tried_stands: TriedStands,
    },
    TalkWalk {
        second: bool,
        attempt: u32,
        tried_stands: TriedStands,
        stand: WorldTile,
        walk: Walk,
    },
    Talk {
        second: bool,
        attempt: u32,
        tried_stands: TriedStands,
        stand: WorldTile,
        talk: Talk,
    },
    Fill(Fill),
}

/// Frozen `recoverBoatFare(dest, missing, log)` (`karamjaRecovery.ts:24–58`).
/// `Some(true)` once the pack holds the fare.
pub struct Recover {
    facts: Rc<BoatFacts>,
    stage: Stage,
    _guard: Guard,
}

impl Recover {
    /// Frozen `recoverBoatFare`'s gate and first talk leg. `Err(false)` when
    /// no recovery applies or it cannot start; log lines go to `logs`.
    pub fn start(
        dest: WorldTile,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Result<Self, bool> {
        if RECOVERING.with(Cell::get) || interrupted(host) {
            return Err(false);
        }
        let Some(facts) = recovery_facts(dest, host, logs)? else {
            return Err(false);
        };
        if inventory_full() && held(facts.banana) == 0 {
            logs.push_back("boat fare recovery needs one free inventory slot".into());
            return Err(false);
        }
        let guard = Guard::take().ok_or(false)?;
        logs.push_back(format!(
            "no boat fare: earning {} coins at {}'s plantation",
            facts.coin_payout, facts.luthas_name
        ));
        let stage = Self::talk(&facts, false, 1, TriedStands::default(), host, logs)?;
        Ok(Self {
            facts,
            stage,
            _guard: guard,
        })
    }

    /// The first route to Luthas. Each failure spends the shared retry budget.
    fn talk(
        facts: &BoatFacts,
        second: bool,
        attempt: u32,
        tried_stands: TriedStands,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Result<Stage, bool> {
        if host.talk_target(&facts.luthas_name).is_none() {
            return Self::locate_luthas(facts, second, attempt, tried_stands, host, logs);
        }
        Self::talk_posted(facts, second, attempt, tried_stands, host, logs)
    }

    /// Walk to Luthas's spawn tile without interacting.
    fn locate_luthas(
        facts: &BoatFacts,
        second: bool,
        mut attempt: u32,
        tried_stands: TriedStands,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Result<Stage, bool> {
        let staging_tile = facts.luthas_anchor;
        loop {
            if interrupted(host) {
                return Err(false);
            }
            match Walk::begin_compat_avoiding(
                staging_tile,
                2,
                TALK_WALK_MS,
                false,
                WalkOptions::default(),
                host,
            ) {
                Ok(walk) => {
                    return Ok(Stage::LocateLuthas {
                        second,
                        attempt,
                        tried_stands,
                        staging_tile,
                        walk,
                    });
                }
                Err(true) => {
                    if host.talk_target(&facts.luthas_name).is_some() {
                        return Self::talk_posted(facts, second, attempt, tried_stands, host, logs);
                    }
                    let detail = "the staging walk ended without Luthas in view";
                    log_staging_failure(logs, attempt, staging_tile, detail);
                    return Ok(Stage::WaitLuthas {
                        second,
                        attempt,
                        tried_stands,
                    });
                }
                Err(false) => {
                    let detail = "the host could not start the walk to Luthas's spawn tile";
                    log_staging_failure(logs, attempt, staging_tile, detail);
                    if attempt >= TALK_ATTEMPTS {
                        log_terminal_failure(logs, attempt, detail);
                        return Err(false);
                    }
                    attempt += 1;
                }
            }
        }
    }

    /// Frozen `talk()` after a talkable scene row has been observed.
    fn talk_posted(
        facts: &BoatFacts,
        second: bool,
        mut attempt: u32,
        mut tried_stands: TriedStands,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Result<Stage, bool> {
        while attempt <= TALK_ATTEMPTS {
            if interrupted(host) {
                return Err(false);
            }
            let stand = match next_talk_stand(host, &facts.luthas_name, &tried_stands) {
                Ok(stand) => stand,
                Err(reason) => {
                    let detail = format!("no reachable stand: {reason}");
                    if attempt == 1 {
                        record_recovery_log(
                            logs,
                            format!("boat fare Luthas recovery could not start: {detail}"),
                        );
                    } else {
                        log_terminal_failure(logs, attempt - 1, &detail);
                    }
                    return Err(false);
                }
            };
            tried_stands.insert(stand);
            match Walk::begin_compat_avoiding(
                stand,
                0,
                TALK_WALK_MS,
                false,
                WalkOptions::default(),
                host,
            ) {
                Ok(walk) => {
                    return Ok(Stage::TalkWalk {
                        second,
                        attempt,
                        tried_stands,
                        stand,
                        walk,
                    });
                }
                Err(true) => {
                    return Ok(Stage::Talk {
                        second,
                        attempt,
                        tried_stands,
                        stand,
                        talk: Talk::start(facts, host, logs)?,
                    });
                }
                Err(false) => {
                    let detail = "the host could not start a walk to the stand";
                    log_approach_failure(logs, attempt, ApproachFailure::Walk, stand, detail);
                    if let Some(current) = here() {
                        tried_stands.insert(current);
                    }
                    if attempt >= TALK_ATTEMPTS {
                        log_terminal_failure(logs, attempt, detail);
                        return Err(false);
                    }
                    attempt += 1;
                }
            }
        }
        Err(false)
    }

    /// The op that stops the native walk this recovery has in flight.
    pub fn release(&self) -> Option<InteractReq> {
        match &self.stage {
            Stage::TalkWalk { walk, .. } | Stage::LocateLuthas { walk, .. } => Some(walk.release()),
            Stage::WaitLuthas { .. } => None,
            Stage::Fill(fill) => match &fill.phase {
                FillPhase::Search(SearchCrate {
                    phase: SearchCratePhase::Walk,
                    walk: Some(walk),
                })
                | FillPhase::Final(SearchCrate {
                    phase: SearchCratePhase::Walk,
                    walk: Some(walk),
                })
                | FillPhase::WalkCrate(walk)
                | FillPhase::Pick(Pick {
                    phase: PickPhase::Walk,
                    walk: Some(walk),
                    ..
                })
                | FillPhase::Pack(PackOne::Walk { walk, .. }) => walk.release(),
                _ => None,
            },
            Stage::Talk {
                talk: Talk::Open(reach),
                ..
            } => reach.release(),
            Stage::Talk { .. } => None,
        }
    }

    /// `Some(fare_held)` once the recovery ended.
    pub fn step(&mut self, host: &mut dyn Host, logs: &mut VecDeque<String>) -> Option<bool> {
        if interrupted(host) {
            if let Some(stop) = self.release() {
                host.emit(stop);
            }
            return Some(false);
        }
        let next = match &mut self.stage {
            Stage::LocateLuthas {
                second,
                attempt,
                tried_stands,
                staging_tile,
                walk,
            } => {
                let settled = walk.step(host)?;
                if host.talk_target(&self.facts.luthas_name).is_some() {
                    match Self::talk_posted(
                        &self.facts,
                        *second,
                        *attempt,
                        *tried_stands,
                        host,
                        logs,
                    ) {
                        Ok(stage) => stage,
                        Err(done) => return Some(done),
                    }
                } else if settled && host.arrived(*staging_tile, 2) {
                    let detail = "the staging walk ended without Luthas in view";
                    log_staging_failure(logs, *attempt, *staging_tile, detail);
                    Stage::WaitLuthas {
                        second: *second,
                        attempt: *attempt,
                        tried_stands: *tried_stands,
                    }
                } else {
                    let detail = "the host walk did not reach Luthas's spawn tile";
                    log_staging_failure(logs, *attempt, *staging_tile, detail);
                    if *attempt >= TALK_ATTEMPTS {
                        log_terminal_failure(logs, *attempt, detail);
                        return Some(false);
                    }
                    match Self::locate_luthas(
                        &self.facts,
                        *second,
                        *attempt + 1,
                        *tried_stands,
                        host,
                        logs,
                    ) {
                        Ok(stage) => stage,
                        Err(done) => return Some(done),
                    }
                }
            }
            Stage::WaitLuthas {
                second,
                attempt,
                tried_stands,
            } => {
                if host.talk_target(&self.facts.luthas_name).is_some() {
                    if *attempt >= TALK_ATTEMPTS {
                        log_terminal_failure(
                            logs,
                            *attempt,
                            "the staging walk ended without Luthas in view",
                        );
                        return Some(false);
                    }
                    match Self::talk_posted(
                        &self.facts,
                        *second,
                        *attempt + 1,
                        *tried_stands,
                        host,
                        logs,
                    ) {
                        Ok(stage) => stage,
                        Err(done) => return Some(done),
                    }
                } else {
                    let detail = "the staging walk ended without Luthas in view";
                    if *attempt >= TALK_ATTEMPTS {
                        log_terminal_failure(logs, *attempt, detail);
                        return Some(false);
                    }
                    match Self::locate_luthas(
                        &self.facts,
                        *second,
                        *attempt + 1,
                        *tried_stands,
                        host,
                        logs,
                    ) {
                        Ok(stage) => stage,
                        Err(done) => return Some(done),
                    }
                }
            }
            Stage::TalkWalk {
                second,
                attempt,
                tried_stands,
                stand,
                walk,
            } => {
                let arrived = walk.step(host)?;
                if !arrived {
                    let detail = "the host walk did not reach the selected stand";
                    log_approach_failure(logs, *attempt, ApproachFailure::Walk, *stand, detail);
                    let mut tried = *tried_stands;
                    if let Some(current) = here() {
                        tried.insert(current);
                    }
                    if *attempt >= TALK_ATTEMPTS {
                        log_terminal_failure(logs, *attempt, detail);
                        return Some(false);
                    }
                    match Self::talk(&self.facts, *second, *attempt + 1, tried, host, logs) {
                        Ok(stage) => stage,
                        Err(done) => return Some(done),
                    }
                } else {
                    Stage::Talk {
                        second: *second,
                        attempt: *attempt,
                        tried_stands: *tried_stands,
                        stand: *stand,
                        talk: match Talk::start(&self.facts, host, logs) {
                            Ok(talk) => talk,
                            Err(done) => return Some(done),
                        },
                    }
                }
            }
            Stage::Talk {
                second,
                attempt,
                tried_stands,
                stand,
                talk,
            } => {
                let log_start = logs.len();
                match talk.step(&self.facts, host, logs) {
                    TalkProgress::Pending => return None,
                    TalkProgress::Failed(cause) => {
                        let fallback = cause.fallback();
                        let detail = logs
                            .iter()
                            .skip(log_start)
                            .last()
                            .cloned()
                            .unwrap_or_else(|| fallback.to_string());
                        let failed_stand = here().unwrap_or(*stand);
                        log_approach_failure(logs, *attempt, cause, failed_stand, &detail);
                        let mut tried = *tried_stands;
                        tried.insert(failed_stand);
                        if *attempt >= TALK_ATTEMPTS {
                            log_terminal_failure(logs, *attempt, &detail);
                            return Some(false);
                        }
                        match Self::talk(&self.facts, *second, *attempt + 1, tried, host, logs) {
                            Ok(stage) => stage,
                            Err(done) => return Some(done),
                        }
                    }
                    TalkProgress::Done(false) => {
                        let detail = logs
                            .iter()
                            .skip(log_start)
                            .last()
                            .cloned()
                            .unwrap_or_else(|| "the dialogue did not complete".to_string());
                        let failed_stand = here().unwrap_or(*stand);
                        log_approach_failure(
                            logs,
                            *attempt,
                            ApproachFailure::Dialogue,
                            failed_stand,
                            &detail,
                        );
                        log_terminal_failure(logs, *attempt, &detail);
                        return Some(false);
                    }
                    TalkProgress::Done(true) => {
                        let coins = held(self.facts.coins);
                        if *second || coins >= self.facts.coin_payout {
                            return Some(coins >= self.facts.coin_payout);
                        }
                        if interrupted(host) {
                            return Some(false);
                        }
                        match Fill::start(self.facts.clone(), host, logs) {
                            Ok(fill) => Stage::Fill(fill),
                            Err(_) => return Some(false),
                        }
                    }
                }
            }
            Stage::Fill(fill) => {
                if !fill.step(host, logs)? {
                    return Some(false);
                }
                match Self::talk(&self.facts, true, 1, TriedStands::default(), host, logs) {
                    Ok(stage) => stage,
                    Err(done) => return Some(done),
                }
            }
        };
        self.stage = next;
        None
    }
}

/// Frozen `PathPolicy` (`types.ts:147–161`) as the shim marshals it:
/// the id lists as their lengths.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WalkToPolicy {
    #[serde(default)]
    use_teleports: Option<bool>,
    #[serde(default)]
    distance_before_teleport: Option<i32>,
    #[serde(default)]
    allow_teleport_ids: usize,
    #[serde(default)]
    deny_teleport_ids: usize,
    #[serde(default)]
    use_ships: Option<bool>,
    #[serde(default)]
    use_shortcuts: Option<bool>,
}

/// Frozen `WalkOptions` (`WalkExecutor.ts:113–139`). `log` is the hook.
/// `bankItemCounts` is only the bank planner's input: the host BankBudget
/// fetch reads the live bank itself (FENCE 2026-09-18), so it is not a
/// host input.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkToArgs {
    tile: TileArg,
    #[serde(default)]
    radius: Option<i32>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    use_teleport_catalog: Option<bool>,
    #[serde(default)]
    policy: WalkToPolicy,
    /// Frozen `avoidZones`: rectangles and known catalog ids are resolved
    /// at the host arm site with the endpoints and combat level.
    #[serde(default)]
    avoid_zones: Vec<InspectAvoidWire>,
    /// Per-walk named danger-zone exemptions.
    #[serde(default)]
    cross_zones: Vec<String>,
    /// Additive prerequisite grants; an explicit false narrows global allow.
    #[serde(default)]
    allow_prereq_dialogue: Option<bool>,
    #[serde(default)]
    allow_quest_start: Option<bool>,
    /// Whether the caller passed `pathFollow` overrides.
    #[serde(default)]
    path_follow: bool,
    #[serde(default)]
    force_repath: bool,
}

/// Frozen `opts?.radius ?? 2` (`WalkExecutor.ts:227`).
const WALK_TO_RADIUS: i32 = 2;
/// Frozen `opts?.timeoutMs ?? 300_000` (`WalkExecutor.ts:228`).
const WALK_TO_MS: u64 = 300_000;

impl WalkToArgs {
    /// Options the host walk cannot honor are refused, never dropped.
    fn refusal(&self) -> Option<String> {
        if let Some(reason) = avoid_refusal(&self.avoid_zones) {
            return Some(reason);
        }
        if self.policy.allow_teleport_ids > 0 || self.policy.deny_teleport_ids > 0 {
            return Some("policy.allowTeleportIds/denyTeleportIds: the host router has no teleport id filter".into());
        }
        if self.policy.use_ships == Some(false) || self.policy.use_shortcuts == Some(false) {
            return Some("policy.useShips/useShortcuts false: the host router cannot exclude ships or shortcuts".into());
        }
        if self.path_follow {
            return Some("pathFollow: the host follow has no stall/deviation overrides".into());
        }
        if self.force_repath {
            return Some("forceRepath: the host walk has no request-repath wire".into());
        }
        None
    }

    /// Frozen `resolveWalkUseTeleports` (`WalkExecutor.ts:165–177`) gated on
    /// `policy.distanceBeforeTeleport` over the planar span from here
    /// (`policy.ts:61–74`; frozen default 0).
    fn allow_teleports(&self, dest: WorldTile) -> bool {
        resolve_teleports(self.use_teleport_catalog, self.policy.use_teleports)
            && here().is_some_and(|me| {
                teleport_span_allows(self.policy.distance_before_teleport.unwrap_or(0), me, dest)
            })
    }
}

enum WalkToPhase {
    Walking { walk: Walk, retried: bool },
    Recover(Box<Recover>),
}

/// Frozen `Traversal.walkTo(dest, opts)` (`Traversal.ts:80–95`): the
/// `walk-to` family's core.
pub struct WalkTo {
    dest: WorldTile,
    radius: i32,
    timeout_ms: u64,
    allow_teleports: bool,
    avoid: Vec<InspectAvoidWire>,
    cross: Vec<String>,
    allow_prereq_dialogue: Option<bool>,
    allow_quest_start: Option<bool>,
    phase: WalkToPhase,
    logs: VecDeque<String>,
    result: Option<bool>,
    pumped: bool,
    waiting: bool,
}

impl WalkTo {
    pub fn begin(args: WalkToArgs, host: &mut dyn Host) -> Start<Self, bool> {
        reset_executor_status();
        if let Some(reason) = args.refusal() {
            set_last_outcome(Some(WalkExecutorOutcome::Failed));
            return Start::Refuse(reason);
        }
        let dest = args.tile.world();
        let radius = args.radius.unwrap_or(WALK_TO_RADIUS);
        let timeout_ms = args.timeout_ms.unwrap_or(WALK_TO_MS);
        let allow_teleports = args.allow_teleports(dest);
        let avoid = args.avoid_zones;
        let cross = args.cross_zones;
        match Walk::begin_compat_avoiding(
            dest,
            radius,
            timeout_ms,
            allow_teleports,
            WalkOptions {
                avoid: avoid.clone(),
                cross: cross.clone(),
                allow_prereq_dialogue: args.allow_prereq_dialogue,
                allow_quest_start: args.allow_quest_start,
            },
            host,
        ) {
            Ok(walk) => Start::Run(Self {
                dest,
                radius,
                timeout_ms,
                allow_teleports,
                avoid,
                cross,
                allow_prereq_dialogue: args.allow_prereq_dialogue,
                allow_quest_start: args.allow_quest_start,
                phase: WalkToPhase::Walking {
                    walk,
                    retried: false,
                },
                logs: VecDeque::new(),
                result: None,
                pumped: false,
                waiting: false,
            }),
            Err(arrived) => {
                set_last_outcome(Some(if arrived {
                    WalkExecutorOutcome::Arrived
                } else {
                    WalkExecutorOutcome::Failed
                }));
                Start::Done(arrived)
            }
        }
    }

    /// One `walk-to` family step; `threw` is whether the hook this row last
    /// called rejected.
    pub fn poll(&mut self, host: &mut dyn Host, threw: bool) -> Poll<bool> {
        if host.user_move_intent_interrupted() {
            set_last_outcome(Some(WalkExecutorOutcome::Interrupted));
            if let Some(stop) = self.release() {
                host.emit(stop);
            }
            return Poll::Done(false);
        }
        if threw {
            set_last_outcome(Some(WalkExecutorOutcome::Failed));
            return Poll::Fail;
        }
        loop {
            if let Some(line) = self.logs.pop_front() {
                if host.has(LOG) {
                    return Poll::Log(line);
                }
                continue;
            }
            if let Some(result) = self.result {
                return Poll::Done(result);
            }
            if std::mem::take(&mut self.waiting) {
                self.pumped = false;
                return Poll::Wait;
            }
            // Frozen follow pass: `EventSignal.pending()` ends the walk
            // before `Sustain.run()` (`WalkExecutor.ts:844–853, 359–362`),
            // the re-walk and the recovery included; the host route stops.
            if interrupted(host) {
                self.interrupt(host);
                continue;
            }
            // Frozen `await Sustain.run()` on every follow pass
            // (`WalkExecutor.ts:844–853`) and at the recovery's points
            // (`karamja.ts:55, 91`; `Traversal.ts:130` in its resilient
            // legs), once a tick in every phase.
            if !self.pumped && host.has(SUSTAIN) {
                self.pumped = true;
                return Poll::Sustain;
            }
            self.advance(host);
            if self.result.is_none() && self.logs.is_empty() {
                self.pumped = false;
                return Poll::Wait;
            }
            if self.result.is_none() {
                self.waiting = true;
            }
        }
    }

    pub fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            WalkToPhase::Walking { walk, .. } => Some(walk.release()),
            WalkToPhase::Recover(recover) => recover.release(),
        }
    }

    /// Frozen `'interrupted'`: the walk returns false and stops its walker.
    fn interrupt(&mut self, host: &mut dyn Host) {
        if let Some(stop) = self.release() {
            host.emit(stop);
        }
        if matches!(self.phase, WalkToPhase::Walking { .. }) {
            self.logs
                .push_back(format!("walk interrupted — {}", interrupt_cause(host)));
        }
        set_last_outcome(Some(WalkExecutorOutcome::Interrupted));
        self.result = Some(false);
    }

    fn advance(&mut self, host: &mut dyn Host) {
        match &mut self.phase {
            WalkToPhase::Walking { walk, retried } => {
                if host.take_repath() && !walk.repath(host) {
                    host.request_repath();
                }
                let Some(value) = walk.step(host) else {
                    return;
                };
                let blocked = walk.blocked(host);
                let no_path = walk.no_path(host);
                set_last_outcome(Some(outcome_for_walk(
                    value,
                    blocked,
                    no_path,
                    self.dest,
                    self.radius,
                    host,
                )));
                if value || *retried {
                    self.result = Some(value);
                    return;
                }
                match Recover::start(self.dest, host, &mut self.logs) {
                    Ok(recover) => self.phase = WalkToPhase::Recover(Box::new(recover)),
                    Err(_) => {
                        if no_path {
                            set_last_outcome(Some(WalkExecutorOutcome::Unreachable));
                        } else {
                            set_last_outcome(Some(WalkExecutorOutcome::Failed));
                        }
                        self.result = Some(false);
                    }
                }
            }
            WalkToPhase::Recover(recover) => match recover.step(host, &mut self.logs) {
                None => {}
                Some(false) => {
                    if last_outcome() != Some("unreachable") {
                        set_last_outcome(Some(WalkExecutorOutcome::Failed));
                    }
                    self.result = Some(false);
                }
                Some(true) => match Walk::begin_compat_avoiding(
                    self.dest,
                    self.radius,
                    self.timeout_ms,
                    self.allow_teleports,
                    WalkOptions {
                        avoid: self.avoid.clone(),
                        cross: self.cross.clone(),
                        allow_prereq_dialogue: self.allow_prereq_dialogue,
                        allow_quest_start: self.allow_quest_start,
                    },
                    host,
                ) {
                    Ok(walk) => {
                        self.phase = WalkToPhase::Walking {
                            walk,
                            retried: true,
                        }
                    }
                    Err(arrived) => {
                        set_last_outcome(Some(if arrived {
                            WalkExecutorOutcome::Arrived
                        } else {
                            WalkExecutorOutcome::Failed
                        }));
                        self.result = Some(arrived);
                    }
                },
            },
        }
    }
}

/// Why frozen `'interrupted'` ended the walk, in the terms this machine can
/// see: the player's own move, an owned random event, or the script's
/// `EventSignal.pending()` / `setInterrupt` callback.
fn interrupt_cause(host: &dyn Host) -> &'static str {
    if ours() {
        "a random event is being handled"
    } else if host.user_move_intent_interrupted() {
        "the player moved"
    } else {
        "the script's interrupt callback"
    }
}
