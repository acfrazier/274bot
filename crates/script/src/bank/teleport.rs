//! `api/bank/BankTeleport.ts` (rs2b0t `2fb49e8`): the spellbook-teleport spec built from the
//! selected content, `unlocked`, and the `stock`, `cast` and `depart` tasks.
//!
//! Upstream writes its seven spells out in `teleportCatalog.ts:50-137`. Here the selected
//! `teleports` carry the Magic level, members flag, runes and landing; only what the content does
//! not carry stays policy ([`CATALOG`]): which spells the catalog has, their label and cast name,
//! and the quest each spell script gates on.
//!
//! `depart` stops where upstream asks `Navigator.findPath` for a route limited to the affordable
//! teleport ids (`BankTeleport.ts:43-48`). The host router has no teleport id filter, so that step
//! is refused rather than walked, as the boat fare refuses `policy.allowTeleportIds`.

use super::ops::{same_name, BankRow};
use super::request::{BankSeatArgs, BankSeatOperation};
use crate::task::{
    distance_to, posted_tick, BankChild, Children, Host, ResilientWalk, SceneView, Start, Tick,
    Ticked,
};
use api::game_data::{SelectedGameData, TeleportSpell};
use api::snapshot::WorldTile;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

/// `BANK_TELEPORT_OPTIONS` (`BankTeleport.ts:17`).
pub const OPTIONS: [&str; 5] = ["Off", "Varrock", "Falador", "Camelot", "Ardougne"];

/// `SPELL_MAX_WILDERNESS` (`wilderness.ts:28`), every catalog spell's `origin.maxWildernessLevel`:
/// the spell script blocks a cast above wilderness level 20 (content
/// `scripts/skill_magic/scripts/spells/teleport.rs2:17`).
pub const MAX_WILDERNESS: i32 = 20;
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
pub const MAGIC_UNPOSTED: &str = "Skills.effective";

/// `cast`'s callbacks: `log` is called, `sustain` awaited.
pub const CAST_CALLBACKS: &[&str] = &["log", "sustain"];
/// `executeTeleportHop`'s callback: `log` is called synchronously.
pub const HOP_CALLBACKS: &[&str] = &["log"];
/// Jewellery ids in upstream `teleportCatalog.ts:141-206`: refused until jewellery hops are native.
const JEWELLERY_IDS: [&str; 6] = [
    "dueling_arena",
    "games_burthorpe",
    "glory_edgeville",
    "glory_karamja",
    "glory_draynor",
    "glory_alkharid",
];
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
pub struct Spell<'a> {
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

    pub fn id(&self) -> &'static str {
        self.entry.id
    }

    pub fn name(&self) -> &'static str {
        self.entry.name
    }

    pub fn source(&self) -> &'static str {
        self.entry.source
    }

    pub fn quest(&self) -> Option<&'static str> {
        self.entry.quest
    }

    pub fn members(&self) -> bool {
        self.row.members
    }

    pub fn level(&self) -> i32 {
        self.row.level
    }

    /// The landing (`to`); `plane` is its level.
    pub fn to(&self) -> WorldTile {
        WorldTile {
            x: self.row.x,
            z: self.row.z,
            level: self.row.plane,
        }
    }

    /// `requires.items`: the runes of one cast, in content order.
    pub fn needs(&self) -> impl Iterator<Item = (&str, i32)> {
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

/// No selected content: the spell rows cannot be read.
pub struct NoContent;

/// `bankTeleportSpec(name)` on the selected content, handed to `with`. `Ok(None)`: `name` is not a
/// catalog spell or the content has no row for it. `Err`: no content is selected; `data` is read
/// only for a catalog spell.
///
/// `name` is compared as JS `teleportId === name.toLowerCase()`.
pub fn with_spell<R>(
    name: &str,
    data: impl FnOnce() -> Option<Arc<SelectedGameData>>,
    with: impl FnOnce(&Spell<'_>) -> R,
) -> Result<Option<R>, NoContent> {
    let Some(entry) = CATALOG.iter().find(|entry| same_name(entry.id, name)) else {
        return Ok(None);
    };
    let data = data().ok_or(NoContent)?;
    Ok(Spell::of(&data, entry).map(|spell| with(&spell)))
}

/// The requirements `unlocked` reads: the Magic level and the quest.
#[derive(Clone, Copy)]
struct Gate {
    level: i32,
    quest: Option<&'static str>,
}

/// An owned spell, for a task that outlives the content borrow.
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
pub struct MagicUnposted;

/// `Quests.status(quest) === 'complete'` (`Quests.ts:28-31`: the first row of that name).
fn quest_complete<S: SceneView>(scene: &S, quest: &str) -> bool {
    scene.quest_status(quest) == Some("complete")
}

/// `BankTeleport.unlocked` (`BankTeleport.ts:22-26`): Magic first, then the quest. Members is not
/// checked, as upstream.
fn gate_open<S: SceneView>(scene: &S, gate: Gate) -> Result<bool, MagicUnposted> {
    let magic = scene.magic().ok_or(MagicUnposted)?;
    Ok(magic >= gate.level && gate.quest.is_none_or(|quest| quest_complete(scene, quest)))
}

/// `BankTeleport.unlocked` for a catalog spell.
pub fn unlocked<S: SceneView>(scene: &S, spell: &Spell<'_>) -> Result<bool, MagicUnposted> {
    gate_open(scene, spell.gate())
}

/// `teleportAllowedFromOrigin(spell, tile).ok` (`teleportCatalog.ts:270-287`): every catalog spell
/// carries `origin.maxWildernessLevel`. `wilderness` is `wildernessLevelAt`.
fn allowed_from(wilderness: &dyn Fn(WorldTile) -> i32, tile: WorldTile) -> bool {
    wilderness(tile) <= MAX_WILDERNESS
}

/// Total count of the rows named `item`: `Inventory.count` / `Bank.count`.
fn count_named<R: BankRow>(rows: &[R], item: &str) -> i64 {
    rows.iter()
        .filter(|row| row.name().is_some_and(|name| same_name(name, item)))
        .map(|row| i64::from(row.count()))
        .sum()
}

fn inventory_count<S: SceneView>(scene: &S, item: &str) -> i64 {
    scene.inv().map_or(0, |rows| count_named(rows, item))
}

fn bank_count<S: SceneView>(scene: &S, item: &str) -> i64 {
    scene.bank().map_or(0, |rows| count_named(rows, item))
}

/// `Inventory.free()` (`Inventory.ts:129-132`): 0 until the pack's size is posted.
fn free_slots<S: SceneView>(scene: &S) -> i64 {
    let size = i64::from(scene.inv_size().unwrap_or(0));
    let used = scene.inv().map_or(0, |rows| {
        rows.iter()
            .filter(|row| row.name().is_some_and(|name| !name.is_empty()))
            .count()
    });
    if size > 0 {
        (size - tally(used)).max(0)
    } else {
        0
    }
}

/// A slot count as the `i64` the pack counts use.
fn tally(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

/// `Inventory.count(item) < need.count` for any need.
fn short_of<S: SceneView>(scene: &S, needs: &[Need]) -> bool {
    needs
        .iter()
        .any(|need| inventory_count(scene, &need.item) < i64::from(need.count))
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
pub struct StockArgs {
    name: String,
}

/// `BankTeleport.stock(name)` (`BankTeleport.ts:66-75`): withdraw what one cast still lacks, rune
/// by rune, ignoring each withdraw's result.
pub struct Stock {
    needs: Vec<Need>,
    next: usize,
    withdrawing: bool,
}

impl Stock {
    /// `no_content` is the refusal text when no content is selected.
    pub fn begin<H: Host>(
        args: StockArgs,
        host: &H,
        data: impl FnOnce() -> Option<Arc<SelectedGameData>>,
        no_content: &str,
    ) -> Start<Self, ()> {
        let pick = match with_spell(&args.name, data, |spell| spell.pick()) {
            Err(NoContent) => return Start::Refuse(no_content.into()),
            Ok(None) => return Start::Done(()),
            Ok(Some(pick)) => pick,
        };
        let stockable = host.observe(|scene| {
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
            Err(MagicUnposted) => Start::Refuse(MAGIC_UNPOSTED.into()),
            Ok(false) => Start::Done(()),
            Ok(true) => Start::Run(Self {
                needs: pick.needs,
                next: 0,
                withdrawing: false,
            }),
        }
    }

    pub fn step<H: Host, B: BankChild<H>>(&mut self, host: &mut H, bank: &mut B) -> Ticked<(), H> {
        loop {
            if self.withdrawing {
                match bank.step(host) {
                    Tick::Done(_) => self.withdrawing = false,
                    Tick::Wait => return Ok(Tick::Wait),
                    Tick::Call { hook, args } => return Ok(Tick::Call { hook, args }),
                    Tick::Fail(failure) => return Ok(Tick::Fail(failure)),
                }
            }
            let Some(need) = self.needs.get(self.next) else {
                return Ok(Tick::Done(()));
            };
            self.next += 1;
            // Each rune's shortfall is read after the previous withdraw was awaited.
            let missing =
                i64::from(need.count) - host.observe(|scene| inventory_count(scene, &need.item));
            if missing > 0 {
                let mut args = BankSeatArgs::new(BankSeatOperation::WithdrawDelta);
                args.set_item_name(Some(need.item.clone()));
                args.set_quantity(Some(missing));
                match bank.start(host, args) {
                    Ok(()) => self.withdrawing = true,
                    Err(error) => return Ok(Tick::error(error)),
                }
            }
        }
    }
}

// ---- cast ----

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CastArgs {
    name: String,
    #[serde(default)]
    leave_deep_wilderness: bool,
}

/// `Game.teleport(name)`, which the surface runs for [`Cast`].
pub trait TeleportChild<H: Host> {
    /// Cast `name`: `Run` in flight, `Done` settled at once, `Refuse` not started.
    fn start(&mut self, host: &mut H, name: &str) -> Start<(), bool>;
    /// Step the cast in flight.
    fn step(&mut self, host: &mut H) -> Tick<bool, H::Thrown>;
}

enum CastPhase {
    /// `Traversal.walkResilient` to the exit row (`BankTeleport.ts:83-86`); `pumped` once this
    /// ladder pass ran `await Sustain.run()` (`Traversal.ts:130`).
    Exit { pumped: bool },
    /// `executeTeleportHop`: the first log and the cast.
    Hop,
    /// `Game.teleport` is in flight.
    Cast,
    /// `delayUntil(nearLanding, 8000)`: the first check is the next tick.
    Landing,
    /// `delayTicks(2)` from the tick the landing was seen.
    Settle { from: u64 },
}

/// `BankTeleport.cast(name, log, leaveDeepWilderness)` (`BankTeleport.ts:77-92`) with
/// `executeTeleportHop`'s spell branch (`teleportExecute.ts:57-75`).
pub struct Cast {
    /// The caller's `name`, as the final log prints it.
    name: String,
    entry: &'static Entry,
    to: WorldTile,
    phase: CastPhase,
}

impl Cast {
    /// `wilderness` is `wildernessLevelAt`; `no_content` is the refusal text when no content is
    /// selected.
    pub fn begin<H: Host, C: Children<H>>(
        args: CastArgs,
        host: &H,
        kids: &mut C,
        wilderness: &dyn Fn(WorldTile) -> i32,
        data: impl FnOnce() -> Option<Arc<SelectedGameData>>,
        no_content: &str,
    ) -> Start<Self, bool> {
        let pick = match with_spell(&args.name, data, |spell| spell.pick()) {
            Err(NoContent) => return Start::Refuse(no_content.into()),
            Ok(None) => return Start::Done(false),
            Ok(Some(pick)) => pick,
        };
        let Some(tile) = host.observe(SceneView::here) else {
            return Start::Done(false);
        };
        match host.observe(|scene| gate_open(scene, pick.gate)) {
            Err(MagicUnposted) => return Start::Refuse(MAGIC_UNPOSTED.into()),
            Ok(false) => return Start::Done(false),
            Ok(true) => {}
        }
        if tile.level == pick.to.level && distance_to(tile, pick.to) < NEAR_LANDING_TILES {
            return Start::Done(false);
        }
        if host.observe(|scene| short_of(scene, &pick.needs)) {
            return Start::Done(false);
        }
        let phase = if allowed_from(wilderness, tile) {
            CastPhase::Hop
        } else if args.leave_deep_wilderness
            && tile.level == 0
            && DEEP_WILDERNESS_Z.contains(&tile.z)
        {
            kids.prepare_walk(ResilientWalk {
                to: WorldTile {
                    x: tile.x,
                    z: EXIT_Z,
                    level: 0,
                },
                radius: EXIT_RADIUS,
                timeout_ms: EXIT_TIMEOUT_MS,
                attempts: Some(EXIT_ATTEMPTS),
                allow_teleports: false,
            });
            CastPhase::Exit { pumped: false }
        } else {
            return Start::Done(false);
        };
        Start::Run(Self {
            name: args.name,
            entry: pick.entry,
            to: pick.to,
            phase,
        })
    }

    /// Whether the exit walk is in flight: the surface stops it when the run ends first.
    pub fn walking(&self) -> bool {
        matches!(self.phase, CastPhase::Exit { .. })
    }

    /// The failed hop: its log, then the cast's own (`BankTeleport.ts:90`); `landed` is false.
    fn missed<H: Host>(&self, outcome: &str, host: &mut H) -> Ticked<bool, H> {
        host.ask(
            LOG,
            &[json!(format!("{} teleport {outcome}", self.entry.name))],
        )?;
        host.ask(
            LOG,
            &[json!(format!(
                "{} teleport unavailable; walking to the bank",
                self.name
            ))],
        )?;
        Ok(Tick::Done(false))
    }

    /// `nearLanding` for a transport with a `toTile` (`teleportExecute.ts:29-40`): on the
    /// landing's level, within three tiles.
    fn near_landing<H: Host>(&self, host: &H) -> bool {
        host.observe(SceneView::here).is_some_and(|tile| {
            tile.level == self.to.level && distance_to(tile, self.to) <= LAND_RADIUS
        })
    }

    pub fn step<H: Host, C: Children<H>, T: TeleportChild<H>>(
        &mut self,
        host: &mut H,
        kids: &mut C,
        teleport: &mut T,
        wilderness: &dyn Fn(WorldTile) -> i32,
    ) -> Ticked<bool, H> {
        if let Some(Err(thrown)) = host.reply() {
            return Ok(Tick::thrown(thrown));
        }
        loop {
            match &mut self.phase {
                CastPhase::Exit { pumped } => {
                    if !*pumped && host.has(SUSTAIN) {
                        *pumped = true;
                        return Ok(Tick::call(SUSTAIN, Vec::new()));
                    }
                    let settled = kids.step_walk(host);
                    while let Some(line) = kids.walk_log() {
                        if host.has(LOG) {
                            host.ask(LOG, &[json!(line)])?;
                        }
                    }
                    match settled {
                        None => {
                            *pumped = false;
                            return Ok(Tick::Wait);
                        }
                        Some(false) => return Ok(Tick::Done(false)),
                        Some(true) => {}
                    }
                    // `here = Game.tile(); if (!here || !allowed) return false`.
                    if !host
                        .observe(SceneView::here)
                        .is_some_and(|tile| allowed_from(wilderness, tile))
                    {
                        return Ok(Tick::Done(false));
                    }
                    self.phase = CastPhase::Hop;
                }
                CastPhase::Hop => {
                    host.ask(
                        LOG,
                        &[json!(format!("casting {} teleport…", self.entry.name))],
                    )?;
                    match teleport.start(host, self.entry.name) {
                        Start::Run(()) => {
                            self.phase = CastPhase::Cast;
                            return Ok(Tick::Wait);
                        }
                        Start::Done(_) => return self.missed("cast failed", host),
                        Start::Refuse(reason) => {
                            return Ok(Tick::not_implemented(format!(
                                "not impl: Game.teleport: {reason}"
                            )))
                        }
                    }
                }
                CastPhase::Cast => match teleport.step(host) {
                    Tick::Done(true) => {
                        host.arm(LAND_WAIT_MS);
                        self.phase = CastPhase::Landing;
                        return Ok(Tick::Wait);
                    }
                    Tick::Done(false) => return self.missed("cast failed", host),
                    Tick::Wait => return Ok(Tick::Wait),
                    Tick::Call { hook, args } => return Ok(Tick::Call { hook, args }),
                    Tick::Fail(failure) => return Ok(Tick::Fail(failure)),
                },
                CastPhase::Landing => {
                    if self.near_landing(host) {
                        self.phase = CastPhase::Settle {
                            from: posted_tick(host),
                        };
                        return Ok(Tick::Wait);
                    }
                    if host.bound_reached() {
                        return self.missed("did not land", host);
                    }
                    return Ok(Tick::Wait);
                }
                CastPhase::Settle { from } => {
                    if posted_tick(host) < *from + SETTLE_TICKS {
                        return Ok(Tick::Wait);
                    }
                    host.ask(LOG, &[json!(format!("{} teleport ok", self.entry.name))])?;
                    return Ok(Tick::Done(true));
                }
            }
        }
    }
}

// ---- hop (event/webwalk/teleportExecute.ts) ----

#[derive(Clone, Copy, Deserialize)]
struct HopTile {
    x: i32,
    z: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HopArgs {
    #[serde(default)]
    teleport_id: Option<String>,
    #[serde(default)]
    loc_name: Option<String>,
    #[serde(default)]
    to_tile: Option<HopTile>,
    #[serde(default)]
    to_level: Option<i32>,
}

enum HopPhase {
    CastStart,
    Cast,
    Landing,
    Settle { from: u64 },
}

enum HopKind {
    Spell {
        entry: &'static Entry,
        before: Option<WorldTile>,
        to_tile: Option<HopTile>,
        to_level: Option<i32>,
        phase: HopPhase,
    },
    Unknown {
        label: String,
    },
}

/// `executeTeleportHop(transport, log)` (`teleportExecute.ts:52-131`): native spell branch,
/// honest refusal on jewellery ids, and upstream's unknown-id log/false return.
pub struct Hop {
    kind: HopKind,
}

impl Hop {
    pub fn begin<H: Host>(args: HopArgs, host: &H) -> Start<Self, bool> {
        let id = args.teleport_id.as_deref().unwrap_or("");
        if let Some(entry) = CATALOG.iter().find(|entry| entry.id == id) {
            return Start::Run(Self {
                kind: HopKind::Spell {
                    entry,
                    before: host.observe(SceneView::here),
                    to_tile: args.to_tile,
                    to_level: args.to_level,
                    phase: HopPhase::CastStart,
                },
            });
        }
        if JEWELLERY_IDS.contains(&id) {
            return Start::Refuse("jewellery teleport hops are not implemented".into());
        }
        let label = if !id.is_empty() {
            id.to_owned()
        } else {
            args.loc_name.unwrap_or_else(|| "undefined".to_owned())
        };
        Start::Run(Self {
            kind: HopKind::Unknown { label },
        })
    }

    fn near_landing<H: Host>(
        host: &H,
        before: Option<WorldTile>,
        to_tile: Option<HopTile>,
        to_level: Option<i32>,
    ) -> bool {
        let Some(tile) = host.observe(SceneView::here) else {
            return false;
        };
        if let Some(dest) = to_tile {
            let level_ok = to_level.is_none_or(|level| tile.level == level);
            return level_ok && (tile.x - dest.x).abs().max((tile.z - dest.z).abs()) <= LAND_RADIUS;
        }
        before.is_some_and(|prev| tile != prev)
    }

    fn emit_log<H: Host>(host: &mut H, msg: String) -> Result<(), H::Halt> {
        if host.has(LOG) {
            host.ask(LOG, &[json!(msg)])?;
        }
        Ok(())
    }

    pub fn step<H: Host, T: TeleportChild<H>>(
        &mut self,
        host: &mut H,
        teleport: &mut T,
    ) -> Ticked<bool, H> {
        if let Some(Err(thrown)) = host.reply() {
            return Ok(Tick::thrown(thrown));
        }
        match &mut self.kind {
            HopKind::Unknown { label } => {
                Self::emit_log(host, format!("teleport hop {label}: unknown id — repath"))?;
                Ok(Tick::Done(false))
            }
            HopKind::Spell {
                entry,
                before,
                to_tile,
                to_level,
                phase,
            } => match phase {
                HopPhase::CastStart => {
                    Self::emit_log(host, format!("casting {} teleport…", entry.name))?;
                    match teleport.start(host, entry.name) {
                        Start::Run(()) => {
                            *phase = HopPhase::Cast;
                            Ok(Tick::Wait)
                        }
                        Start::Done(_) => {
                            Self::emit_log(host, format!("{} teleport cast failed", entry.name))?;
                            Ok(Tick::Done(false))
                        }
                        Start::Refuse(reason) => Ok(Tick::not_implemented(format!(
                            "not impl: Game.teleport: {reason}"
                        ))),
                    }
                }
                HopPhase::Cast => match teleport.step(host) {
                    Tick::Done(true) => {
                        host.arm(LAND_WAIT_MS);
                        *phase = HopPhase::Landing;
                        Ok(Tick::Wait)
                    }
                    Tick::Done(false) => {
                        Self::emit_log(host, format!("{} teleport cast failed", entry.name))?;
                        Ok(Tick::Done(false))
                    }
                    Tick::Wait => Ok(Tick::Wait),
                    Tick::Call { hook, args } => Ok(Tick::Call { hook, args }),
                    Tick::Fail(failure) => Ok(Tick::Fail(failure)),
                },
                HopPhase::Landing => {
                    if Self::near_landing(host, *before, *to_tile, *to_level) {
                        *phase = HopPhase::Settle {
                            from: posted_tick(host),
                        };
                        return Ok(Tick::Wait);
                    }
                    if host.bound_reached() {
                        Self::emit_log(host, format!("{} teleport did not land", entry.name))?;
                        return Ok(Tick::Done(false));
                    }
                    Ok(Tick::Wait)
                }
                HopPhase::Settle { from } => {
                    if posted_tick(host) < *from + SETTLE_TICKS {
                        return Ok(Tick::Wait);
                    }
                    Self::emit_log(host, format!("{} teleport ok", entry.name))?;
                    Ok(Tick::Done(true))
                }
            },
        }
    }
}

// ---- depart ----

#[derive(Deserialize)]
pub struct DepartArgs {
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
pub struct Depart {
    closing: bool,
}

/// `available[item]`: the bank's count less what `keep` still needs from the bank after the pack
/// (`BankTeleport.ts:32-35`). `None` for an item `depart` does not track.
fn available<S: SceneView>(scene: &S, keep: &[Keep], item: &str) -> Option<f64> {
    TRACKED_RUNES.contains(&item).then(|| {
        let required = keep
            .iter()
            .filter(|need| same_name(&need.item, item))
            .fold(0.0_f64, |most, need| most.max(need.count));
        bank_count(scene, item) as f64 - (required - inventory_count(scene, item) as f64).max(0.0)
    })
}

/// Whether the pack and bank afford `spell` from `tile` (`BankTeleport.ts:36-41`).
fn affordable<S: SceneView>(
    scene: &S,
    keep: &[Keep],
    tile: WorldTile,
    spell: &Spell<'_>,
    wilderness: &dyn Fn(WorldTile) -> i32,
) -> bool {
    unlocked(scene, spell).unwrap_or(false)
        && allowed_from(wilderness, tile)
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

impl Depart {
    /// What `depart` does before its route step: the early returns run and close the bank; a
    /// spell to route with refuses. `no_content` is the refusal text when no content is selected.
    pub fn begin<H: Host>(
        args: DepartArgs,
        host: &H,
        wilderness: &dyn Fn(WorldTile) -> i32,
        data: impl FnOnce() -> Option<Arc<SelectedGameData>>,
        no_content: &str,
    ) -> Start<Self, bool> {
        match Self::closes_bank(&args, host, wilderness, data, no_content) {
            Ok(true) => Start::Run(Self { closing: false }),
            Ok(false) => Start::Refuse(NO_TELEPORT_FILTER.into()),
            Err(reason) => Start::Refuse(reason),
        }
    }

    /// `Ok(true)` closes the bank, `Ok(false)` has a spell to route with, `Err` cannot be decided.
    fn closes_bank<H: Host>(
        args: &DepartArgs,
        host: &H,
        wilderness: &dyn Fn(WorldTile) -> i32,
        data: impl FnOnce() -> Option<Arc<SelectedGameData>>,
        no_content: &str,
    ) -> Result<bool, String> {
        let Some(tile) = host.observe(SceneView::here) else {
            return Ok(true);
        };
        let magic = host.observe(SceneView::magic).ok_or(MAGIC_UNPOSTED)?;
        if magic < DEPART_MIN_MAGIC
            || host.observe(|scene| bank_count(scene, "Law rune")) == 0
            || distance_to(tile, args.to.world()) <= DEPART_WALK_TILES
        {
            return Ok(true);
        }
        let keep = args
            .keep
            .as_deref()
            .ok_or("BankTeleport.depart: keep is not an array")?;
        let data = data().ok_or_else(|| no_content.to_owned())?;
        let route = host.observe(|scene| {
            CATALOG
                .iter()
                .filter_map(|entry| Spell::of(&data, entry))
                .any(|spell| affordable(scene, keep, tile, &spell, wilderness))
        });
        Ok(!route)
    }

    pub fn step<H: Host, B: BankChild<H>>(
        &mut self,
        host: &mut H,
        bank: &mut B,
    ) -> Ticked<bool, H> {
        if !self.closing {
            match bank.start(host, BankSeatArgs::new(BankSeatOperation::Close)) {
                Ok(()) => self.closing = true,
                Err(error) => return Ok(Tick::error(error)),
            }
        }
        Ok(match bank.step(host) {
            Tick::Done(closed) => Tick::Done(matches!(closed, Value::Bool(true))),
            Tick::Wait => Tick::Wait,
            Tick::Call { hook, args } => Tick::Call { hook, args },
            Tick::Fail(failure) => Tick::Fail(failure),
        })
    }
}
