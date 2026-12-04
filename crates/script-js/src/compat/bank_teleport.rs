//! Native `api/bank/BankTeleport.ts` (rs2b0t `2fb49e8`): the spellbook-teleport spec built from the
//! selected content, `unlocked`, and the `stock`, `cast` and `depart` step machines.
//!
//! Upstream writes its seven spells out in `teleportCatalog.ts:50-137`. Here the selected
//! `teleports` carry the Magic level, members flag, runes and landing; only what the content does
//! not carry stays policy ([`CATALOG`]): which spells the catalog has, their label and cast name,
//! and the quest each spell script gates on.
//!
//! `depart` stops where upstream asks `Navigator.findPath` for a route limited to the affordable
//! teleport ids (`BankTeleport.ts:43-48`). The host router has no teleport id filter, so that step
//! is refused rather than walked, as `boat_fare.rs` refuses `policy.allowTeleportIds`.

use crate::compat::teleport::Teleport;
use crate::compat::walk::{here, Resilient};
use crate::machine::{Begin, Call, Cx, Family, NativeBankChild, Reply, Step, Thrown};
use crate::scene::observed::{self, ItemRow, QuestTab, Scene};
use crate::scene::selected_data::{selected_data, GAME_DATA_UNAVAILABLE};
use api::game_data::{SelectedGameData, TeleportSpell};
use api::snapshot::WorldTile;
use script::bank::ops::same_name;
use script::bank::request::{BankSeatArgs, BankSeatOperation};
use script::interact::InteractReq;
use script::surface::WildernessLevels;
use serde::Deserialize;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::sync::Arc;

/// `BANK_TELEPORT_OPTIONS` (`BankTeleport.ts:17`).
pub(crate) const OPTIONS: [&str; 5] = ["Off", "Varrock", "Falador", "Camelot", "Ardougne"];

/// `SPELL_MAX_WILDERNESS` (`wilderness.ts:28`), every catalog spell's `origin.maxWildernessLevel`:
/// the spell script blocks a cast above wilderness level 20 (content
/// `scripts/skill_magic/scripts/spells/teleport.rs2:17`).
pub(crate) const MAX_WILDERNESS: i32 = 20;
/// `BankTeleport.ts:81`: on the landing's level, a cast this close is pointless.
const NEAR_LANDING_TILES: i32 = 40;
/// `BankTeleport.ts:83`: the surface wilderness rows `leaveDeepWilderness` walks out of.
const DEEP_WILDERNESS_Z: std::ops::Range<i32> = 3520..4000;
/// `BankTeleport.ts:84`: the exit walk's row, radius, attempts and bound (`NAV_PURE_WALK`:
/// teleports off).
const EXIT_Z: i32 = 3660;
const EXIT_RADIUS: i32 = 3;
const EXIT_ATTEMPTS: u32 = 3;
const EXIT_TIMEOUT_MS: u64 = 120_000;
/// `teleportExecute.ts:26,38,70`: the landing wait, the landing radius and the settle ticks.
const LAND_WAIT_MS: u64 = 8_000;
const LAND_RADIUS: i32 = 3;
const SETTLE_TICKS: u64 = 2;
/// `BankTeleport.ts:30`: `depart` casts nothing below Magic 25 and walks a destination this close.
const DEPART_MIN_MAGIC: i32 = 25;
const DEPART_WALK_TILES: i32 = 12;
/// `BankTeleport.ts:32`: the runes `depart` tracks (`available[item]`).
const TRACKED_RUNES: [&str; 5] = [
    "Law rune",
    "Air rune",
    "Earth rune",
    "Water rune",
    "Fire rune",
];
/// Why `depart` cannot take its route step.
const NO_TELEPORT_FILTER: &str =
    "policy.allowTeleportIds: the host router has no teleport id filter";
/// `Skills.effective` throws while the stats page is not posted.
const MAGIC_UNPOSTED: &str = "Skills.effective";

const LOG: usize = 0;
const SUSTAIN: usize = 1;

/// One spell of upstream's `SPELL_TELEPORTS`: what the content does not carry.
struct Entry {
    /// `teleportId`.
    id: &'static str,
    /// `label` is `{name} teleport`; `SPELL_CAST_NAMES` (`teleportExecute.ts:16-24`) is `name`.
    name: &'static str,
    /// `source`: the content row (`magic_spells.dbrow`).
    source: &'static str,
    /// `requires.quests`: the journal quest the spell script gates on (`teleport.rs2:21-30`).
    quest: Option<&'static str>,
}

/// `teleportCatalog.ts:50-137`, in catalog order.
const CATALOG: [Entry; 7] = [
    Entry {
        id: "varrock",
        name: "Varrock",
        source: "magic_spell_teleport_varrock",
        quest: None,
    },
    Entry {
        id: "lumbridge",
        name: "Lumbridge",
        source: "magic_spell_teleport_lumbridge",
        quest: None,
    },
    Entry {
        id: "falador",
        name: "Falador",
        source: "magic_spell_teleport_falador",
        quest: None,
    },
    Entry {
        id: "camelot",
        name: "Camelot",
        source: "magic_spell_teleport_camelot",
        quest: None,
    },
    Entry {
        id: "ardougne",
        name: "Ardougne",
        source: "magic_spell_teleport_ardougne",
        quest: Some("Plague City"),
    },
    Entry {
        id: "watchtower",
        name: "Watchtower",
        source: "magic_spell_teleport_watchtower",
        quest: Some("Watch Tower"),
    },
    Entry {
        id: "trollheim",
        name: "Trollheim",
        source: "magic_spell_teleport_trollheim",
        quest: Some("Eadgar's Ruse"),
    },
];

/// A catalog spell on the selected content.
pub(crate) struct Spell<'a> {
    entry: &'static Entry,
    row: &'a TeleportSpell,
}

impl<'a> Spell<'a> {
    /// `None` when the content has no row for the catalog spell (Trollheim on revision 377).
    fn of(data: &'a SelectedGameData, entry: &'static Entry) -> Option<Self> {
        data.teleports()
            .iter()
            .find(|row| row.source_row == entry.source)
            .map(|row| Self { entry, row })
    }

    pub(crate) fn id(&self) -> &'static str {
        self.entry.id
    }

    pub(crate) fn name(&self) -> &'static str {
        self.entry.name
    }

    pub(crate) fn source(&self) -> &'static str {
        self.entry.source
    }

    pub(crate) fn quest(&self) -> Option<&'static str> {
        self.entry.quest
    }

    pub(crate) fn members(&self) -> bool {
        self.row.members
    }

    pub(crate) fn level(&self) -> i32 {
        self.row.level
    }

    /// The landing (`to`); `plane` is its level.
    pub(crate) fn to(&self) -> WorldTile {
        WorldTile {
            x: self.row.x,
            z: self.row.z,
            level: self.row.plane,
        }
    }

    /// `requires.items`: the runes of one cast, in content order.
    pub(crate) fn needs(&self) -> impl Iterator<Item = (&str, i32)> {
        self.row
            .runes
            .iter()
            .map(|rune| (rune.name.as_str(), rune.count))
    }

    fn gate(&self) -> Gate {
        Gate {
            level: self.row.level,
            quest: self.entry.quest,
        }
    }

    fn pick(&self) -> Pick {
        Pick {
            entry: self.entry,
            to: self.to(),
            gate: self.gate(),
            needs: self
                .needs()
                .map(|(item, count)| Need {
                    item: item.to_owned(),
                    count,
                })
                .collect(),
        }
    }
}

/// `bankTeleportSpec(name)` on the selected content, handed to `with`. `Ok(None)`: `name` is not a
/// catalog spell or the content has no row for it. `Err`: no content is selected.
///
/// `name` is compared as JS `teleportId === name.toLowerCase()`.
pub(crate) fn with_spell<R>(
    name: &str,
    with: impl FnOnce(&Spell<'_>) -> R,
) -> Result<Option<R>, &'static str> {
    let Some(entry) = CATALOG.iter().find(|entry| same_name(entry.id, name)) else {
        return Ok(None);
    };
    let data = selected_data().ok_or(GAME_DATA_UNAVAILABLE)?;
    Ok(Spell::of(&data, entry).map(|spell| with(&spell)))
}

/// The requirements `unlocked` reads: the Magic level and the quest.
#[derive(Clone, Copy)]
struct Gate {
    level: i32,
    quest: Option<&'static str>,
}

/// An owned spell, for a machine that outlives the content borrow.
struct Pick {
    entry: &'static Entry,
    to: WorldTile,
    gate: Gate,
    needs: Vec<Need>,
}

struct Need {
    item: String,
    count: i32,
}

/// `Skills.effective('magic')` threw: no stats page is posted.
pub(crate) struct MagicUnposted;

/// `Skills.effective('magic')`.
fn magic(scene: &Scene) -> Option<i32> {
    scene
        .since_login()
        .stats()
        .and_then(|skills| skills.magic)
        .map(|skill| skill.effective)
}

/// `Quests.status(quest) === 'complete'` (`Quests.ts:28-31`: the first row of that name).
fn quest_complete(scene: &Scene, quest: &str) -> bool {
    let Some(QuestTab::Bound(rows)) = scene.since_login().quest_statuses() else {
        return false;
    };
    rows.iter()
        .find(|row| same_name(&row.name, quest))
        .is_some_and(|row| &*row.status == "complete")
}

/// `BankTeleport.unlocked` (`BankTeleport.ts:22-26`): Magic first, then the quest. Members is not
/// checked, as upstream.
fn gate_open(scene: &Scene, gate: Gate) -> Result<bool, MagicUnposted> {
    let magic = magic(scene).ok_or(MagicUnposted)?;
    Ok(magic >= gate.level && gate.quest.is_none_or(|quest| quest_complete(scene, quest)))
}

/// `BankTeleport.unlocked` for a catalog spell.
pub(crate) fn unlocked(scene: &Scene, spell: &Spell<'_>) -> Result<bool, MagicUnposted> {
    gate_open(scene, spell.gate())
}

thread_local! {
    /// The Play's shared wilderness rules, the rule behind `wildernessLevelAt`.
    static WILDERNESS: RefCell<Option<Arc<dyn WildernessLevels>>> = const { RefCell::new(None) };
}

/// Use `rules` for this isolate's wilderness checks.
pub(crate) fn configure(rules: Arc<dyn WildernessLevels>) {
    WILDERNESS.with(|slot| *slot.borrow_mut() = Some(rules));
}

fn wilderness_level(tile: WorldTile) -> i32 {
    WILDERNESS.with(|slot| slot.borrow().as_ref().map_or(0, |rules| rules.level(tile)))
}

/// `teleportAllowedFromOrigin(spell, tile).ok` (`teleportCatalog.ts:270-287`): every catalog spell
/// carries `origin.maxWildernessLevel`.
fn allowed_from(tile: WorldTile) -> bool {
    wilderness_level(tile) <= MAX_WILDERNESS
}

/// `Tile.distanceTo` (`Tile.ts:18-25`): Chebyshev, far off another level.
fn distance_to(a: WorldTile, b: WorldTile) -> i32 {
    let xz = (a.x - b.x).abs().max((a.z - b.z).abs());
    if a.level == b.level {
        xz
    } else {
        1_000_000 + xz
    }
}

/// Total count of the rows named `item`: `Inventory.count` / `Bank.count`.
fn count_named(rows: &[ItemRow], item: &str) -> i64 {
    rows.iter()
        .filter(|row| {
            row.name
                .as_deref()
                .is_some_and(|name| same_name(name, item))
        })
        .map(|row| i64::from(row.count))
        .sum()
}

fn inventory_count(scene: &Scene, item: &str) -> i64 {
    scene
        .since_login()
        .inv()
        .map_or(0, |rows| count_named(rows, item))
}

fn bank_count(scene: &Scene, item: &str) -> i64 {
    scene
        .latest()
        .bank()
        .map_or(0, |rows| count_named(rows, item))
}

/// `Inventory.free()` (`Inventory.ts:129-132`): 0 until the pack's size is posted.
fn free_slots(scene: &Scene) -> i64 {
    let view = scene.since_login();
    let size = i64::from(view.inv_size().unwrap_or(0));
    let used = view.inv().map_or(0, |rows| {
        rows.iter()
            .filter(|row| row.name.as_deref().is_some_and(|name| !name.is_empty()))
            .count()
    });
    if size > 0 {
        (size - tally(used)).max(0)
    } else {
        0
    }
}

/// The posted tick, for `Execution.delayTicks`.
fn posted_tick() -> u64 {
    observed::with(|scene| scene.tick().unwrap_or(0))
}

/// A slot count as the `i64` the pack counts use.
fn tally(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

/// `Inventory.count(item) < need.count` for any need.
fn short_of(scene: &Scene, needs: &[Need]) -> bool {
    needs
        .iter()
        .any(|need| inventory_count(scene, &need.item) < i64::from(need.count))
}

/// Close the bank: upstream's `Bank.close()` result.
fn close_bank(cx: &mut Cx<'_>) -> Result<NativeBankChild, Thrown> {
    NativeBankChild::start(BankSeatArgs::new(BankSeatOperation::Close), &[], cx)
        .map_err(Thrown::new)
}

#[derive(Clone, Copy, Deserialize)]
struct Tile {
    x: i32,
    z: i32,
    #[serde(default)]
    level: i32,
}

impl Tile {
    fn world(self) -> WorldTile {
        WorldTile {
            x: self.x,
            z: self.z,
            level: self.level,
        }
    }
}

// ---- stock ----

#[derive(Deserialize)]
pub(crate) struct StockArgs {
    name: String,
}

/// `BankTeleport.stock(name)` (`BankTeleport.ts:66-75`): withdraw what one cast still lacks, rune
/// by rune, ignoring each withdraw's result.
pub(crate) struct Stock {
    needs: Vec<Need>,
    next: usize,
    withdrawing: Option<NativeBankChild>,
}

impl Family for Stock {
    const NAME: &'static str = "bank-teleport-stock";
    /// The bank children settle on posted evidence, like `bank_withdraw_to`.
    const SNAPSHOT_SENSITIVE: bool = true;
    const KICK_ON_START: bool = true;
    type Args = StockArgs;
    type Output = ();

    fn begin(args: StockArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        let pick = match with_spell(&args.name, |spell| spell.pick()) {
            Err(reason) => return Begin::Refuse(reason.into()),
            Ok(None) => return Begin::Done(()),
            Ok(Some(pick)) => pick,
        };
        let stockable = observed::with(|scene| {
            if !gate_open(scene, pick.gate)? {
                return Ok(false);
            }
            let supplied = pick.needs.iter().all(|need| {
                inventory_count(scene, &need.item) + bank_count(scene, &need.item)
                    >= i64::from(need.count)
            });
            let stacks = pick
                .needs
                .iter()
                .filter(|need| inventory_count(scene, &need.item) == 0)
                .count();
            Ok(supplied && tally(stacks) <= free_slots(scene))
        });
        match stockable {
            Err(MagicUnposted) => Begin::Refuse(MAGIC_UNPOSTED.into()),
            Ok(false) => Begin::Done(()),
            Ok(true) => Begin::Run(Self {
                needs: pick.needs,
                next: 0,
                withdrawing: None,
            }),
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<()> {
        loop {
            if let Some(child) = self.withdrawing.as_mut() {
                match child.step(cx) {
                    Step::Wait => return Step::Wait,
                    Step::Call(call) => return Step::Call(call),
                    Step::Fail(thrown) => return Step::Fail(thrown),
                    Step::Done(_) => self.withdrawing = None,
                }
            }
            let Some(need) = self.needs.get(self.next) else {
                return Step::Done(());
            };
            self.next += 1;
            // Each rune's shortfall is read after the previous withdraw was awaited.
            let missing =
                i64::from(need.count) - observed::with(|scene| inventory_count(scene, &need.item));
            if missing > 0 {
                let mut args = BankSeatArgs::new(BankSeatOperation::WithdrawDelta);
                args.set_item_name(Some(need.item.clone()));
                args.set_quantity(Some(missing));
                match NativeBankChild::start(args, &[], cx) {
                    Ok(child) => self.withdrawing = Some(child),
                    Err(error) => return Step::Fail(Thrown::new(error)),
                }
            }
        }
    }
}

// ---- cast ----

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CastArgs {
    name: String,
    #[serde(default)]
    leave_deep_wilderness: bool,
}

enum CastPhase {
    /// `Traversal.walkResilient` to the exit row (`BankTeleport.ts:83-86`).
    Exit { walk: Box<Resilient>, pumped: bool },
    /// `executeTeleportHop`: the first log and the cast.
    Hop,
    /// `Game.teleport` is in flight.
    Cast(Teleport),
    /// `delayUntil(nearLanding, 8000)`: the first check is the next tick.
    Landing,
    /// `delayTicks(2)` from the tick the landing was seen.
    Settle { from: u64 },
}

/// `BankTeleport.cast(name, log, leaveDeepWilderness)` (`BankTeleport.ts:77-92`) with
/// `executeTeleportHop`'s spell branch (`teleportExecute.ts:57-75`).
pub(crate) struct Cast {
    /// The caller's `name`, as the final log prints it.
    name: String,
    entry: &'static Entry,
    to: WorldTile,
    phase: CastPhase,
}

impl Cast {
    /// The failed hop: its log, then the cast's own (`BankTeleport.ts:90`); `landed` is false.
    fn missed(&self, outcome: &str, cx: &mut Cx<'_>) -> Step<bool> {
        let lines = [
            format!("{} teleport {outcome}", self.entry.name),
            format!("{} teleport unavailable; walking to the bank", self.name),
        ];
        for line in lines {
            if cx.ask(LOG, &[json!(line)]).is_err() {
                return Step::Wait;
            }
        }
        Step::Done(false)
    }
}

impl Family for Cast {
    const NAME: &'static str = "bank-teleport-cast";
    const CALLBACKS: &'static [&'static str] = &["log", "sustain"];
    const KICK_ON_START: bool = true;
    type Args = CastArgs;
    type Output = bool;

    fn begin(args: CastArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        let pick = match with_spell(&args.name, |spell| spell.pick()) {
            Err(reason) => return Begin::Refuse(reason.into()),
            Ok(None) => return Begin::Done(false),
            Ok(Some(pick)) => pick,
        };
        let Some(tile) = here() else {
            return Begin::Done(false);
        };
        match observed::with(|scene| gate_open(scene, pick.gate)) {
            Err(MagicUnposted) => return Begin::Refuse(MAGIC_UNPOSTED.into()),
            Ok(false) => return Begin::Done(false),
            Ok(true) => {}
        }
        if tile.level == pick.to.level && distance_to(tile, pick.to) < NEAR_LANDING_TILES {
            return Begin::Done(false);
        }
        if observed::with(|scene| short_of(scene, &pick.needs)) {
            return Begin::Done(false);
        }
        let phase = if allowed_from(tile) {
            CastPhase::Hop
        } else if args.leave_deep_wilderness
            && tile.level == 0
            && DEEP_WILDERNESS_Z.contains(&tile.z)
        {
            let exit = WorldTile {
                x: tile.x,
                z: EXIT_Z,
                level: 0,
            };
            CastPhase::Exit {
                walk: Box::new(Resilient::new(
                    exit,
                    EXIT_RADIUS,
                    EXIT_TIMEOUT_MS,
                    Some(EXIT_ATTEMPTS),
                    false,
                )),
                pumped: false,
            }
        } else {
            return Begin::Done(false);
        };
        Begin::Run(Self {
            name: args.name,
            entry: pick.entry,
            to: pick.to,
            phase,
        })
    }

    fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            CastPhase::Exit { walk, .. } => walk.release(),
            _ => None,
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        if let Some(Reply::Threw(thrown)) = cx.reply() {
            return Step::Fail(thrown);
        }
        loop {
            match &mut self.phase {
                CastPhase::Exit { walk, pumped } => {
                    // The ladder pumps `Sustain.run()` each iteration (`Traversal.ts:130`).
                    if !*pumped && cx.has(SUSTAIN) {
                        *pumped = true;
                        return Step::Call(Call {
                            hook: SUSTAIN,
                            args: Vec::new(),
                        });
                    }
                    let settled = walk.step(cx);
                    while let Some(line) = walk.pop_log() {
                        if cx.has(LOG) && cx.ask(LOG, &[json!(line)]).is_err() {
                            return Step::Wait;
                        }
                    }
                    match settled {
                        None => {
                            *pumped = false;
                            return Step::Wait;
                        }
                        Some(false) => return Step::Done(false),
                        Some(true) => {}
                    }
                    // `here = Game.tile(); if (!here || !allowed) return false`.
                    if !here().is_some_and(allowed_from) {
                        return Step::Done(false);
                    }
                    self.phase = CastPhase::Hop;
                }
                CastPhase::Hop => {
                    let line = format!("casting {} teleport…", self.entry.name);
                    if cx.ask(LOG, &[json!(line)]).is_err() {
                        return Step::Wait;
                    }
                    let args = serde_json::from_value(json!({ "name": self.entry.name }))
                        .expect("teleport arguments are a name");
                    match <Teleport as Family>::begin(args, cx) {
                        Begin::Run(teleport) => {
                            self.phase = CastPhase::Cast(teleport);
                            return Step::Wait;
                        }
                        Begin::Done(_) => return self.missed("cast failed", cx),
                        Begin::Refuse(reason) => {
                            return Step::Fail(Thrown::not_implemented(format!(
                                "not impl: Game.teleport: {reason}"
                            )))
                        }
                    }
                }
                CastPhase::Cast(teleport) => match teleport.step(cx) {
                    Step::Wait => return Step::Wait,
                    Step::Call(call) => return Step::Call(call),
                    Step::Fail(thrown) => return Step::Fail(thrown),
                    Step::Done(true) => {
                        cx.clock().arm(LAND_WAIT_MS);
                        self.phase = CastPhase::Landing;
                        return Step::Wait;
                    }
                    Step::Done(false) => return self.missed("cast failed", cx),
                },
                CastPhase::Landing => {
                    if near_landing(self.to) {
                        self.phase = CastPhase::Settle {
                            from: posted_tick(),
                        };
                        return Step::Wait;
                    }
                    if cx.clock().bound_reached() {
                        return self.missed("did not land", cx);
                    }
                    return Step::Wait;
                }
                CastPhase::Settle { from } => {
                    if posted_tick() < *from + SETTLE_TICKS {
                        return Step::Wait;
                    }
                    let line = format!("{} teleport ok", self.entry.name);
                    if cx.ask(LOG, &[json!(line)]).is_err() {
                        return Step::Wait;
                    }
                    return Step::Done(true);
                }
            }
        }
    }
}

/// `nearLanding` for a transport with a `toTile` (`teleportExecute.ts:29-40`): on the landing's
/// level, within three tiles.
fn near_landing(to: WorldTile) -> bool {
    here().is_some_and(|tile| tile.level == to.level && distance_to(tile, to) <= LAND_RADIUS)
}

// ---- depart ----

#[derive(Deserialize)]
pub(crate) struct DepartArgs {
    to: Tile,
    keep: Option<Vec<Keep>>,
}

/// One `keep` row: `{ item, count }`.
#[derive(Deserialize)]
struct Keep {
    item: String,
    count: f64,
}

/// `BankTeleport.depart(to, keep, zones, log)` (`BankTeleport.ts:28-64`) up to its route: the early
/// returns close the bank; a spell the pack could cast refuses at the route.
pub(crate) struct Depart {
    closing: Option<NativeBankChild>,
}

/// `available[item]`: the bank's count less what `keep` still needs from the bank after the pack
/// (`BankTeleport.ts:32-35`). `None` for an item `depart` does not track.
fn available(scene: &Scene, keep: &[Keep], item: &str) -> Option<f64> {
    TRACKED_RUNES.contains(&item).then(|| {
        let required = keep
            .iter()
            .filter(|need| same_name(&need.item, item))
            .fold(0.0_f64, |most, need| most.max(need.count));
        bank_count(scene, item) as f64 - (required - inventory_count(scene, item) as f64).max(0.0)
    })
}

/// Whether the pack and bank afford `spell` from `tile` (`BankTeleport.ts:36-41`).
fn affordable(scene: &Scene, keep: &[Keep], tile: WorldTile, spell: &Spell<'_>) -> bool {
    unlocked(scene, spell).unwrap_or(false)
        && allowed_from(tile)
        && spell.needs().all(|(item, count)| {
            available(scene, keep, item).is_some_and(|have| have >= f64::from(count))
        })
        && tally(
            spell
                .needs()
                .filter(|(item, _)| inventory_count(scene, item) == 0)
                .count(),
        ) <= free_slots(scene)
}

/// What `depart` does before its route step: `Ok(true)` closes the bank, `Ok(false)` has a spell to
/// route with, `Err` cannot be decided.
fn closes_bank(args: &DepartArgs) -> Result<bool, String> {
    let Some(tile) = here() else {
        return Ok(true);
    };
    let magic = observed::with(magic).ok_or(MAGIC_UNPOSTED)?;
    if magic < DEPART_MIN_MAGIC
        || observed::with(|scene| bank_count(scene, "Law rune")) == 0
        || distance_to(tile, args.to.world()) <= DEPART_WALK_TILES
    {
        return Ok(true);
    }
    let keep = args
        .keep
        .as_deref()
        .ok_or("BankTeleport.depart: keep is not an array")?;
    let data = selected_data().ok_or(GAME_DATA_UNAVAILABLE)?;
    let route = observed::with(|scene| {
        CATALOG
            .iter()
            .filter_map(|entry| Spell::of(&data, entry))
            .any(|spell| affordable(scene, keep, tile, &spell))
    });
    Ok(!route)
}

impl Family for Depart {
    const NAME: &'static str = "bank-teleport-depart";
    const SNAPSHOT_SENSITIVE: bool = true;
    const KICK_ON_START: bool = true;
    type Args = DepartArgs;
    type Output = bool;

    fn begin(args: DepartArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        match closes_bank(&args) {
            Ok(true) => Begin::Run(Self { closing: None }),
            Ok(false) => Begin::Refuse(NO_TELEPORT_FILTER.into()),
            Err(reason) => Begin::Refuse(reason),
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        if self.closing.is_none() {
            match close_bank(cx) {
                Ok(closing) => self.closing = Some(closing),
                Err(thrown) => return Step::Fail(thrown),
            }
        }
        let Some(closing) = self.closing.as_mut() else {
            return Step::Wait;
        };
        match closing.step(cx) {
            Step::Done(closed) => Step::Done(matches!(closed, Value::Bool(true))),
            Step::Wait => Step::Wait,
            Step::Call(call) => Step::Call(call),
            Step::Fail(thrown) => Step::Fail(thrown),
        }
    }
}

#[cfg(test)]
#[path = "bank_teleport_tests.rs"]
mod tests;
