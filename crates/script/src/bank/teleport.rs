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
        .filter(|row| names_item(*row, item))
        .map(|row| i64::from(row.count()))
        .sum()
}

/// Whether a row's posted name matches `item`.
fn names_item<R: BankRow>(row: &R, item: &str) -> bool {
    row.name().is_some_and(|name| same_name(name, item))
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
    let used = scene.inv().map_or(0, occupied_count);
    if size > 0 {
        (size - tally(used)).max(0)
    } else {
        0
    }
}

/// The pack rows that hold an item.
fn occupied_count<R: BankRow>(rows: &[R]) -> usize {
    rows.iter().filter(|row| is_occupied(*row)).count()
}

/// Whether a pack or bank row holds an item, rather than an empty slot.
fn is_occupied<R: BankRow>(row: &R) -> bool {
    row.name().is_some_and(|name| !name.is_empty())
}

/// Whether the scene opens the gate, holds every needed item between pack and
/// bank, and has room for the stacks the pack lacks.
fn stock_possible<S: SceneView>(scene: &S, pick: &Pick) -> Result<bool, MagicUnposted> {
    if !gate_open(scene, pick.gate)? {
        return Ok(false);
    }
    let supplied = pick.needs.iter().all(|need| {
        inventory_count(scene, &need.item) + bank_count(scene, &need.item) >= i64::from(need.count)
    });
    let stacks = pick
        .needs
        .iter()
        .filter(|need| inventory_count(scene, &need.item) == 0)
        .count();
    Ok(supplied && tally(stacks) <= free_slots(scene))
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

mod cast;
mod depart;
mod hop;
mod stock;

pub use cast::*;
pub use depart::*;
pub use hop::*;
pub use stock::*;
