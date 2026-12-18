//! `api/bank/BankTeleport.ts` (rs2b0t `2fb49e8`): the spellbook-teleport spec built from the
//! selected content, `unlocked`, and the `stock`, `cast` and `depart` tasks.
//!
//! Upstream writes its seven spells out in `teleportCatalog.ts:50-137`. Here the selected
//! `teleports` carry the Magic level, members flag, runes and landing; `script::bank::teleport`
//! supplies the catalog's spell labels, cast names and quest gates.
//!
//! `depart` stops where upstream asks `Navigator.findPath` for a route limited to the affordable
//! teleport ids (`BankTeleport.ts:43-48`). The host router has no teleport id filter, so that step
//! is refused rather than walked, as the boat fare refuses `policy.allowTeleportIds`.

use crate::task::{
    distance_to, posted_tick, BankChild, Children, Host, ResilientWalk, SceneView, Start, Tick,
    Ticked,
};
use api::game_data::SelectedGameData;
use api::snapshot::WorldTile;
use script::bank::request::{BankSeatArgs, BankSeatOperation};
use script::bank::teleport as policy;
pub use script::bank::teleport::{
    Keep, MagicUnposted, Need, Spell, SpellDefinition, SpellPick, DEPART_MIN_MAGIC,
    DEPART_WALK_TILES, JEWELLERY_IDS, MAGIC_UNPOSTED, MAX_WILDERNESS, NEAR_LANDING_TILES, OPTIONS,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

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
/// Why `depart` cannot take its route step.
const NO_TELEPORT_FILTER: &str =
    "policy.allowTeleportIds: the host router has no teleport id filter";

/// `cast`'s callbacks: `log` is called, `sustain` awaited.
pub const CAST_CALLBACKS: &[&str] = &["log", "sustain"];
/// `executeTeleportHop`'s callback: `log` is called synchronously.
pub const HOP_CALLBACKS: &[&str] = &["log"];
const LOG: usize = 0;
const SUSTAIN: usize = 1;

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
    let Some(id) = policy::catalog_id(name) else {
        return Ok(None);
    };
    let data = data().ok_or(NoContent)?;
    Ok(policy::spell_by_id(&data, id).map(|spell| with(&spell)))
}

fn quest_complete<S: SceneView>(scene: &S, quest: &str) -> bool {
    scene.quest_status(quest) == Some("complete")
}

/// `BankTeleport.unlocked`: Magic first, then the quest; members is not checked upstream.
pub fn unlocked<S: SceneView>(scene: &S, spell: &Spell<'_>) -> Result<bool, MagicUnposted> {
    policy::unlocked(scene.magic(), spell.level(), spell.quest(), |quest| {
        quest_complete(scene, quest)
    })
}

fn allowed_from(wilderness: &dyn Fn(WorldTile) -> i32, tile: WorldTile) -> bool {
    policy::allowed_from(wilderness(tile))
}

fn inventory_count<S: SceneView>(scene: &S, item: &str) -> i64 {
    policy::count_named(scene.inv(), item)
}

fn bank_count<S: SceneView>(scene: &S, item: &str) -> i64 {
    policy::count_named(scene.bank(), item)
}

fn stock_possible<S: SceneView>(scene: &S, pick: &SpellPick) -> Result<bool, MagicUnposted> {
    policy::stock_possible(
        pick,
        scene.magic(),
        |quest| quest_complete(scene, quest),
        policy::Stock {
            inventory: scene.inv(),
            inventory_size: scene.inv_size(),
            bank: scene.bank(),
        },
    )
}
fn short_of<S: SceneView>(scene: &S, needs: &[Need]) -> bool {
    policy::short_of(scene.inv(), needs)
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
        script::reach_rules::world_tile(self.x, self.z, self.level)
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
