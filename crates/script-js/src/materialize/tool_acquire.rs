//! Frozen `bot/api/acquisition/ToolAcquire.ts` for the gathering tools: the vendors, shop prices, smithing
//! table and the buy / repair / smith planners.
//!
//! The tiers are the native selected-revision gather-tool rows (`script::gather_tools`), the facts `Tools.js`
//! publishes as `AXES` and `PICKAXES`: a tier's `level` is its use level, and `1` where the row has no use
//! gate. Vendors, prices, stock and smithing levels are the upstream tables; each cites the R289 content it
//! was checked against (`scripts/...` paths are relative to the content root). A planner reads the caller's
//! world only through [`World`], in the frozen order, so the V8 adapter (`tool_acquire_v8`) calls the script's
//! own callbacks exactly where the frozen code does. Everything here is pure: it waits for nothing and sends
//! nothing.

use api::gather_tools::GatherTool;
use api::snapshot::WorldTile;
use script::gather_tools::ToolKind;

pub(crate) use api::gather_methods::BROKEN_PICKAXE;

/// Coins stack name (`COINS`, `ToolAcquire.ts:13`).
pub(crate) const COINS: &str = "Coins";

/// `BROKEN_AXE` (`ToolAcquire.ts:16`); the R289 item is `macro_broken_*_axe`,
/// `scripts/macro events/configs/antimacro.obj:339-517`.
pub(crate) const BROKEN_AXE: &str = "Broken axe";

/// `HAMMER` (`Tools.ts`), re-exported by `ToolAcquire.ts:10`.
pub(crate) const HAMMER: &str = "Hammer";

/// `FORGETFUL_BANK_ODDS` (`ToolAcquire.ts:48`).
pub(crate) const FORGETFUL_BANK_ODDS: i32 = 100;

/// `TOOL_ACQUIRE_OPTIONS` (`ToolAcquire.ts:34`); the first is the default.
pub(crate) const TOOL_ACQUIRE_OPTIONS: [&str; 2] = ["Off", "Buy / repair"];

/// Frozen help text of `TOOL_ACQUIRE_SETTING` (`ToolAcquire.ts:41-44`).
pub(crate) const TOOL_ACQUIRE_HELP: &str = "Off = only use tools already in the bank/pack. Buy / repair = when a usable tool is missing (or a better shop tier is affordable), withdraw coins and buy/repair at Bob (axes), Nurmof (pickaxes), Gerrant/Harry (fishing gear). Broken picks/axes prefer repair at Nurmof/Bob. Mithril+ axes can be smithed when a matching bar + hammer are in the bank.";

/// The repair dialogue options the executor prefers (`ToolAcquire.ts:309,318`).
pub(crate) const REPAIR_PREFER: [&str; 4] = ["repair", "fix", "fix my", "yes"];

/// `TOOL_ACQUIRE_SETTING.label` / `.group` (`ToolAcquire.ts:41-43`).
pub(crate) const TOOL_ACQUIRE_LABEL: &str = "Acquire tools";
pub(crate) const TOOL_ACQUIRE_GROUP: &str = "Tools";

/// `FORGETFUL_BANK_SETTING.label` / `.group` (`ToolAcquire.ts:52-53`).
pub(crate) const FORGETFUL_BANK_LABEL: &str = "Forgetful bank exits";

/// Frozen help text of `FORGETFUL_BANK_SETTING` (`ToolAcquire.ts:54-56`).
pub(crate) fn forgetful_bank_help() -> String {
    format!(
        "Rare humanization after closing the bank: about 1 in {FORGETFUL_BANK_ODDS} chance to walk a few tiles away, re-open the bank as if you forgot something, then leave again. Off by default."
    )
}

const fn tile(x: i32, z: i32, level: i32) -> WorldTile {
    WorldTile { x, z, level }
}

/// The surface hop an underground vendor needs (`hopFrom`, `hopLoc`, `hopAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Hop {
    pub(crate) from: WorldTile,
    pub(crate) loc: &'static str,
    pub(crate) action: &'static str,
}

/// One tool shopkeeper (`ToolVendor`, `ToolAcquire.ts:59-67`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Vendor {
    pub(crate) keeper: &'static str,
    pub(crate) stand: WorldTile,
    pub(crate) bank_stand: WorldTile,
    pub(crate) hop: Option<Hop>,
}

/// Bob, Lumbridge (`ToolAcquire.ts:75-80`): `bob` runs `axeshop` (`areas/area_lumbridge/configs/lumbridge.npc:98-129`),
/// spawned at (3232, 3203) (`maps/m50_50.jm2:9693`). The bank stand is Draynor.
pub(crate) const BOB_VENDOR: Vendor = Vendor {
    keeper: "Bob",
    stand: tile(3231, 3203, 0),
    bank_stand: tile(3093, 3243, 0),
    hop: None,
};

/// Nurmof, Dwarven Mine (`ToolAcquire.ts:82-90`): `nurmof` runs `pickaxeshop`
/// (`areas/area_falador/configs/dwarven_mine.npc:61-83`), spawned at (2998, 9844) (`maps/m46_153.jm2:8532`). The bank
/// stand is Falador East. The mine is entered by the Falador trapdoor, `trapdoor_open` ("Trapdoor", op1 "Climb-down",
/// `scripts/_unpack/225/all.loc:8659-8666`) placed at (3019, 3450) (`maps/m47_53.jm2:4470`) whose script lifts the
/// player by 6400 in z (`scripts/general_use/scripts/trapdoors.rs2:9-11`); the hop starts on the tile south of it.
pub(crate) const NURMOF_VENDOR: Vendor = Vendor {
    keeper: "Nurmof",
    stand: tile(2997, 9844, 0),
    bank_stand: tile(3013, 3355, 0),
    hop: Some(Hop {
        from: tile(3019, 3449, 0),
        loc: "Trapdoor",
        action: "Climb-down",
    }),
};

/// Varrock West anvil for mithril and better axes (`ToolAcquire.ts:109-111`); the anvil loc stands at
/// (3188, 3425) in the Varrock West smithy.
pub(crate) const VARROCK_ANVIL_STAND: WorldTile = tile(3188, 3425, 0);
pub(crate) const VARROCK_ANVIL_BANK: WorldTile = tile(3185, 3440, 0);

/// `PICKAXE_SHOP_COSTS` (`ToolAcquire.ts:113-121`), in table order: the ObjType `cost` of each pickaxe in
/// Nurmof's `pickaxeshop` (`areas/area_falador/configs/dwarven_mine.inv:34-47`), `scripts/skill_mining/configs/pickaxes.obj`
/// lines 2, 37, 72, 140, 105, 175.
pub(crate) const PICKAXE_SHOP_COSTS: [(&str, i32); 6] = [
    ("Bronze pickaxe", 1),
    ("Iron pickaxe", 140),
    ("Steel pickaxe", 500),
    ("Mithril pickaxe", 1300),
    ("Adamant pickaxe", 3200),
    ("Rune pickaxe", 32000),
];

/// `AXE_SHOP_COSTS` (`ToolAcquire.ts:123-127`): the ObjType `cost` of the axes Bob's `axeshop` stocks
/// (`areas/area_lumbridge/configs/lumbridge.inv:1-12`), `scripts/skill_woodcutting/configs/axes/axes.obj` lines 38, 4, 71.
pub(crate) const AXE_SHOP_COSTS: [(&str, i32); 3] =
    [("Bronze axe", 16), ("Iron axe", 56), ("Steel axe", 200)];

/// `AXE_SMITH_LEVEL` (`ToolAcquire.ts:140-148`): `levelrequired` of each axe row in
/// `scripts/skill_smithing/configs/smithing/smithing.dbrow` lines 336, 347, 358, 369, 380, 391.
pub(crate) const AXE_SMITH_LEVEL: [(&str, i32); 6] = [
    ("Bronze axe", 1),
    ("Iron axe", 16),
    ("Steel axe", 31),
    ("Mithril axe", 51),
    ("Adamant axe", 71),
    ("Rune axe", 86),
];

/// `AXE_BAR_FOR` (`ToolAcquire.ts:150-157`): the `bar` of each axe row (`smithing.dbrow` lines 339, 350, 361, 372, 383, 394),
/// named by `scripts/skill_smithing/configs/smelting/smelting.obj`.
pub(crate) const AXE_BAR_FOR: [(&str, &str); 6] = [
    ("Bronze axe", "Bronze bar"),
    ("Iron axe", "Iron bar"),
    ("Steel axe", "Steel bar"),
    ("Mithril axe", "Mithril bar"),
    ("Adamant axe", "Adamantite bar"),
    ("Rune axe", "Runite bar"),
];

/// The shop a plan sends the player to; [`Shopkeeper::vendor`] is its `ToolVendor` record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shopkeeper {
    Bob,
    Nurmof,
}

impl Shopkeeper {
    pub(crate) const fn vendor(self) -> &'static Vendor {
        match self {
            Self::Bob => &BOB_VENDOR,
            Self::Nurmof => &NURMOF_VENDOR,
        }
    }
}

/// Which gathering tool a repair is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gear {
    Pickaxe,
    Axe,
}

impl Gear {
    /// The plan's `label`.
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Pickaxe => "pickaxe",
            Self::Axe => "axe",
        }
    }
}

/// `Extract<ToolAcquirePlan, { kind: 'repair' }>` (`ToolAcquire.ts:159-166`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Repair {
    pub(crate) broken_name: &'static str,
    pub(crate) gear: Gear,
    pub(crate) vendor: Shopkeeper,
}

/// A planner's `ToolAcquirePlan` (`ToolAcquire.ts:159-185`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Plan {
    Repair(Repair),
    /// `qty` is 1 and `equip` true for every gathering-tool buy.
    Buy {
        name: &'static str,
        cost: i32,
        vendor: Shopkeeper,
        reason: String,
    },
    /// `equip` is true; the bank and anvil stands are the Varrock West ones.
    Smith {
        name: &'static str,
        bar: &'static str,
        smith_level: i32,
        reason: String,
    },
}

/// The caller's `AcquireWorld` (`ToolAcquire.ts:187-194`) as a planner reads it. A read is asked exactly where
/// the frozen planner asks it; the counts and levels are the callbacks' numbers.
pub(crate) trait World {
    type Error;

    /// `w.skillLevel(skill)`.
    fn skill_level(&mut self, skill: &'static str) -> Result<f64, Self::Error>;
    /// `w.heldCount(name)`: inventory plus worn.
    fn held_count(&mut self, name: &str) -> Result<f64, Self::Error>;
    /// `w.invCount(name)`.
    fn inv_count(&mut self, name: &str) -> Result<f64, Self::Error>;
    /// `w.bankCount(name)`.
    fn bank_count(&mut self, name: &str) -> Result<f64, Self::Error>;
    /// `opts.upgrade`, read where the frozen planner reads it.
    fn upgrade(&mut self) -> Result<bool, Self::Error>;
}

/// `totalCoins` (`ToolAcquire.ts:196-198`).
fn total_coins<W: World>(w: &mut W) -> Result<f64, W::Error> {
    Ok(w.inv_count(COINS)? + w.bank_count(COINS)?)
}

/// `w.heldCount(name) + w.bankCount(name)`, the count the planners give `bestOwnedTier`.
fn held_and_banked<W: World>(w: &mut W, name: &str) -> Result<f64, W::Error> {
    Ok(w.held_count(name)? + w.bank_count(name)?)
}

/// A tier's `level` as `Tools.js` publishes it (`tools_v8::project_tool_tier_iteration`).
fn tier_level(tool: &GatherTool) -> f64 {
    f64::from(tool.use_level.unwrap_or(1))
}

/// `tierRank(tiers, name)` (`ToolAcquire.ts:200-203`) for the native tiers: the index of the tier whose name
/// lowercases to `lowered`. Tier names are unique, so the first match is the only one.
fn tier_rank(kind: ToolKind, lowered: &str) -> Option<usize> {
    kind.candidates()
        .iter()
        .position(|tool| tool.name.eq_ignore_ascii_case(lowered))
}

/// `bestOwnedTier(level, tiers, count)` (`ToolAcquire.ts:205-217`): the best usable tier the player owns.
pub(crate) fn best_owned_tier<E>(
    level: f64,
    kind: ToolKind,
    mut count: impl FnMut(&'static str) -> Result<f64, E>,
) -> Result<Option<&'static str>, E> {
    for tool in kind.candidates() {
        if level >= tier_level(tool) && count(tool.name)? > 0.0 {
            return Ok(Some(tool.name));
        }
    }
    Ok(None)
}

/// A shop line: the item name and its list price.
pub(crate) type Offer = (&'static str, i32);

/// `bestAffordableShopTier(level, tiers, offers, coins, owned)` (`ToolAcquire.ts:235-265`): the best usable,
/// affordable offer above `owned` (`owned_lowered` is its lowercase name; any usable tier when none).
pub(crate) fn best_affordable_shop_tier(
    level: f64,
    kind: ToolKind,
    offers: &[Offer],
    coins: f64,
    owned_lowered: Option<&str>,
) -> Option<Offer> {
    let owned_rank = owned_lowered.and_then(|owned| tier_rank(kind, owned));
    let mut best: Option<Offer> = None;
    let mut best_rank: Option<usize> = None;
    for (rank, tool) in kind.candidates().iter().enumerate() {
        if level < tier_level(tool) {
            continue;
        }
        if owned_rank.is_some_and(|owned| rank >= owned) {
            continue;
        }
        let Some(&(name, cost)) = offers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(tool.name))
        else {
            continue;
        };
        if f64::from(cost) > coins {
            continue;
        }
        if best_rank.is_none_or(|best| rank < best) {
            best = Some((name, cost));
            best_rank = Some(rank);
        }
    }
    best
}

/// `bestSmithableAxe`'s result (`ToolAcquire.ts:273`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Smithable {
    pub(crate) name: &'static str,
    pub(crate) bar: &'static str,
    pub(crate) smith_level: i32,
}

fn lookup<T: Copy>(table: &[(&'static str, T)], name: &str) -> Option<T> {
    table
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| *value)
}

/// `bestSmithableAxe(woodcuttingLevel, smithingLevel, owned, barCount, hasHammer)` (`ToolAcquire.ts:267-298`):
/// the best axe above `owned_lowered` that the smithing level, one bar and the hammer allow. A bar is asked
/// about only once its axe passed the level gates.
pub(crate) fn best_smithable_axe<E>(
    woodcutting_level: f64,
    smithing_level: f64,
    owned_lowered: Option<&str>,
    has_hammer: bool,
    mut bar_count: impl FnMut(&'static str) -> Result<f64, E>,
) -> Result<Option<Smithable>, E> {
    if !has_hammer {
        return Ok(None);
    }
    let owned_rank = owned_lowered.and_then(|owned| tier_rank(ToolKind::Axe, owned));
    for (rank, tool) in ToolKind::Axe.candidates().iter().enumerate() {
        if woodcutting_level < tier_level(tool) {
            continue;
        }
        if owned_rank.is_some_and(|owned| rank >= owned) {
            continue;
        }
        let need = lookup(&AXE_SMITH_LEVEL, tool.name);
        let bar = lookup(&AXE_BAR_FOR, tool.name);
        let (Some(need), Some(bar)) = (need, bar) else {
            continue;
        };
        if smithing_level < f64::from(need) {
            continue;
        }
        if bar_count(bar)? < 1.0 {
            continue;
        }
        return Ok(Some(Smithable {
            name: tool.name,
            bar,
            smith_level: need,
        }));
    }
    Ok(None)
}

/// `planBrokenToolRepair(heldOrWorn)` (`ToolAcquire.ts:300-322`): the broken pickaxe is checked before the broken axe.
pub(crate) fn broken_tool_repair<E>(
    mut held_or_worn: impl FnMut(&'static str) -> Result<bool, E>,
) -> Result<Option<Repair>, E> {
    if held_or_worn(BROKEN_PICKAXE)? {
        return Ok(Some(Repair {
            broken_name: BROKEN_PICKAXE,
            gear: Gear::Pickaxe,
            vendor: Shopkeeper::Nurmof,
        }));
    }
    if held_or_worn(BROKEN_AXE)? {
        return Ok(Some(Repair {
            broken_name: BROKEN_AXE,
            gear: Gear::Axe,
            vendor: Shopkeeper::Bob,
        }));
    }
    Ok(None)
}

/// `n => w.heldCount(n) > 0`, the check the planners give `planBrokenToolRepair`.
pub(crate) fn world_repair<W: World>(w: &mut W) -> Result<Option<Repair>, W::Error> {
    broken_tool_repair(|name| Ok(w.held_count(name)? > 0.0))
}

fn buy_plan(
    offer: Offer,
    vendor: Shopkeeper,
    owned: Option<&'static str>,
    reason_prefix: &str,
) -> Plan {
    let (name, cost) = offer;
    let reason = match owned {
        Some(owned) => format!("{reason_prefix}upgrade {owned} → {name}"),
        None => format!("{reason_prefix}buy {name}"),
    };
    Plan::Buy {
        name,
        cost,
        vendor,
        reason,
    }
}

/// `planPickaxeAcquire(w, opts)` (`ToolAcquire.ts:324-352`): a repair for a broken pickaxe, else a buy at
/// Nurmof when none is owned (or, with `opts.upgrade`, when a better tier is affordable).
pub(crate) fn plan_pickaxe_acquire<W: World>(w: &mut W) -> Result<Option<Plan>, W::Error> {
    if let Some(repair) = world_repair(w)? {
        if repair.gear == Gear::Pickaxe {
            return Ok(Some(Plan::Repair(repair)));
        }
    }
    let level = w.skill_level("mining")?;
    let owned = best_owned_tier(level, ToolKind::Pickaxe, |name| held_and_banked(w, name))?;
    if owned.is_some() && !w.upgrade()? {
        return Ok(None);
    }
    if owned.is_none() || w.upgrade()? {
        let coins = total_coins(w)?;
        let offer = best_affordable_shop_tier(
            level,
            ToolKind::Pickaxe,
            &PICKAXE_SHOP_COSTS,
            coins,
            owned.map(str::to_ascii_lowercase).as_deref(),
        );
        if let Some(offer) = offer {
            return Ok(Some(buy_plan(offer, Shopkeeper::Nurmof, owned, "")));
        }
    }
    Ok(None)
}

/// `planAxeAcquire(w, opts)` (`ToolAcquire.ts:354-415`): a repair for a broken axe, else the better of a
/// Bob buy and a Varrock smith (a lower tier rank wins; a tie goes to the shop).
pub(crate) fn plan_axe_acquire<W: World>(w: &mut W) -> Result<Option<Plan>, W::Error> {
    if let Some(repair) = world_repair(w)? {
        if repair.gear == Gear::Axe {
            return Ok(Some(Plan::Repair(repair)));
        }
    }
    let wc = w.skill_level("woodcutting")?;
    let owned = best_owned_tier(wc, ToolKind::Axe, |name| held_and_banked(w, name))?;
    if owned.is_some() && !w.upgrade()? {
        return Ok(None);
    }
    let owned_lowered = owned.map(str::to_ascii_lowercase);
    let coins = total_coins(w)?;
    let shop = best_affordable_shop_tier(
        wc,
        ToolKind::Axe,
        &AXE_SHOP_COSTS,
        coins,
        owned_lowered.as_deref(),
    );
    let smithing = w.skill_level("smithing")?;
    let has_hammer = held_and_banked(w, HAMMER)? > 0.0;
    let smith = best_smithable_axe(wc, smithing, owned_lowered.as_deref(), has_hammer, |bar| {
        held_and_banked(w, bar)
    })?;
    let rank = |name: &str| tier_rank(ToolKind::Axe, &name.to_ascii_lowercase());
    // Better of shop vs smith (lower tier rank wins); a tie keeps the shop first.
    let shop_plan = shop.map(|offer| (rank(offer.0), buy_plan(offer, Shopkeeper::Bob, owned, "")));
    let smith_plan = smith.map(|smith| {
        let reason = match owned {
            Some(owned) => format!("smith upgrade {owned} → {}", smith.name),
            None => format!("smith {}", smith.name),
        };
        (
            rank(smith.name),
            Plan::Smith {
                name: smith.name,
                bar: smith.bar,
                smith_level: smith.smith_level,
                reason,
            },
        )
    });
    Ok(match (shop_plan, smith_plan) {
        (Some(shop), Some(smith)) => Some(if smith.0 < shop.0 { smith.1 } else { shop.1 }),
        (Some(only), None) | (None, Some(only)) => Some(only.1),
        (None, None) => None,
    })
}

/// `parseToolAcquireMode`'s string cases (`ToolAcquire.ts:25-30`) over the trimmed, lowercased text.
pub(crate) fn tool_acquire_text_is_on(lowered: &str) -> bool {
    matches!(
        lowered,
        "on" | "buy / repair" | "buy/repair" | "true" | "yes"
    )
}

