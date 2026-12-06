use super::{DeclaredExport, DeclaredKind};
use std::collections::HashSet;
use std::path::PathBuf;

/// `crates/script-js/src/shim/declared_surface.js` — generated from the fixture.
/// Regen: `cargo run -p script-js --example regen_checked_in -- declared-surface`
pub fn declared_surface_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/shim/declared_surface.js")
}

struct Reexport {
    names: &'static [&'static str],
    line: &'static str,
}

const REEXPORTS: &[Reexport] = &[
    Reexport {
        names: &["Game"],
        line: "export { Game } from '../../api/game/Game.js';",
    },
    Reexport {
        names: &["Inventory", "InvItem"],
        line: "export { Inventory, InvItem } from '../../api/inventory/Inventory.js';",
    },
    Reexport {
        names: &["Skills"],
        line: "export { Skills } from '../../api/skills/Skills.js';",
    },
    Reexport {
        names: &["Bank", "withdrawOp"],
        line: "export { Bank, withdrawOp } from '../../api/bank/Bank.js';",
    },
    Reexport {
        names: &[
            "Banking",
            "COMMON_BANK_LOOT",
            "depositAllExcept",
            "depositMatcher",
            "matchesCommonBankLoot",
            "PERIODIC_BANK_SETTINGS",
            "RANDOM_EVENT_CASKET_ID",
            "NEARBY_BANK_RADIUS",
            "resolveBankOpenRoute",
            "parseBankStrategy",
            "shouldBankNow",
        ],
        line: "export { Banking, COMMON_BANK_LOOT, depositAllExcept, depositMatcher, matchesCommonBankLoot, PERIODIC_BANK_SETTINGS, RANDOM_EVENT_CASKET_ID, NEARBY_BANK_RADIUS, resolveBankOpenRoute, parseBankStrategy, shouldBankNow } from '../../api/bank/Banking.js';",
    },
    Reexport {
        names: &["bankDistance", "nearestUsableBank"],
        line: "export { bankDistance, nearestUsableBank } from '../../api/bank/BankLocations.js';",
    },
    Reexport {
        names: &["reader"],
        line: "export { reader } from '../../adapter/ClientAdapter.js';",
    },
    Reexport {
        names: &[
            "DEFAULT_BOOTH_NAME",
            "DEFAULT_BOOTH_OP",
            "MAP_SQUARE",
            "sameMapSquare",
            "locationOptions",
            "boothFields",
            "resolveGatheringLocation",
        ],
        line: "export { DEFAULT_BOOTH_NAME, DEFAULT_BOOTH_OP, MAP_SQUARE, sameMapSquare, locationOptions, boothFields, resolveGatheringLocation } from '../../shim/gathering_locations.js';",
    },
    Reexport {
        names: &["AXES", "PICKAXES", "TINDERBOX", "HAMMER", "KNIFE", "CHISEL", "NEEDLE", "exactTool", "tinderboxReq", "axeReq", "pickaxeReq", "toolKeepNames", "hasToolReq", "hasAllTools", "bestAxe", "bestPickaxe", "bestFromTiers", "canWieldTool", "toolAttackLevel", "toolsNeedingEquip", "toolRestockPlan", "missingToolLabels", "toolKitLabel", "bankHasBetterGatherTool", "bestHeldToolNames", "surplusHeldToolNames"],
        line: "export { AXES, PICKAXES, TINDERBOX, HAMMER, KNIFE, CHISEL, NEEDLE, exactTool, tinderboxReq, axeReq, pickaxeReq, toolKeepNames, hasToolReq, hasAllTools, bestAxe, bestPickaxe, bestFromTiers, canWieldTool, toolAttackLevel, toolsNeedingEquip, toolRestockPlan, missingToolLabels, toolKitLabel, bankHasBetterGatherTool, bestHeldToolNames, surplusHeldToolNames } from '../../api/acquisition/Tools.js';",
    },
    Reexport {
        names: &["EventSignal"],
        line: "export { EventSignal } from '../../api/execution/EventSignal.js';",
    },
    Reexport {
        names: &["Execution"],
        line: "export { Execution } from '../../api/execution/Execution.js';",
    },
    Reexport {
        names: &["LoopingBot", "TaskBot", "TreeBot", "AbstractBot", "BranchTask", "LeafTask"],
        line: "export { LoopingBot, TaskBot, TreeBot, AbstractBot, BranchTask, LeafTask } from '../../api/bot/Bot.js';",
    },
    Reexport {
        names: &["Paint"],
        line: "export { Paint } from '../../paint/Paint.js';",
    },
    Reexport {
        names: &["ScriptRunner"],
        line: "export { ScriptRunner } from '../../runtime/ScriptRunner.js';",
    },
    Reexport {
        names: &["Special"],
        line: "export { Special } from '../../api/combat/Special.js';",
    },
    Reexport {
        names: &["Prayer"],
        line: "export { Prayer } from '../../api/prayer/Prayer.js';",
    },
    Reexport {
        names: &["SettingsStore"],
        line: "export { SettingsStore } from '../../runtime/Settings.js';",
    },
    Reexport {
        names: &["ChatDialog"],
        line: "export { ChatDialog } from '../../api/ui/dialogue/ChatDialog.js';",
    },
    Reexport {
        names: &["Quests"],
        line: "export { Quests } from '../../api/ui/questlog/Quests.js';",
    },
    Reexport {
        names: &["Traversal"],
        line: "export { Traversal } from '../../api/walking/Traversal.js';",
    },
    Reexport {
        names: &["DirectNavigator"],
        line: "export { DirectNavigator } from '../../api/walking/DirectNavigator.js';",
    },
    Reexport {
        names: &["Reachability"],
        line: "export { Reachability } from '../../event/webwalk/geometry/Reachability.js';",
    },
    Reexport {
        names: &["Tile"],
        line: "export { default as Tile } from '../../geometry/Tile.js';",
    },
    Reexport {
        names: &["Area"],
        line: "export { Area } from '../../geometry/Area.js';",
    },
    Reexport {
        names: &["Npc", "Npcs"],
        line: "export { Npc, Npcs } from '../../api/npcs/Npcs.js';",
    },
    Reexport {
        names: &["Player", "Players"],
        line: "export { Player, Players } from '../../api/players/Players.js';",
    },
    Reexport {
        names: &["Loc", "Locs"],
        line: "export { Loc, Locs } from '../../api/locs/Locs.js';",
    },
    Reexport {
        names: &["GroundItem", "GroundItems"],
        line: "export { GroundItem, GroundItems } from '../../api/grounditems/GroundItems.js';",
    },
    Reexport {
        names: &["Equipment"],
        line: "export { Equipment } from '../../api/equipment/Equipment.js';",
    },
    Reexport {
        names: &["Trade"],
        line: "export { Trade } from '../../api/trade/Trade.js';",
    },
    Reexport {
        names: &["Shop"],
        line: "export { Shop } from '../../api/shop/Shop.js';",
    },
    Reexport {
        names: &["EntityQuery"],
        line: "export { default as EntityQuery } from '../../api/query/Query.js';",
    },
    Reexport {
        names: &["BANK_LOCATIONS", "bankUnlocked", "nearestBank"],
        line: "export { BANK_LOCATIONS, bankUnlocked, nearestBank } from '../../api/bank/BankLocations.js';",
    },
    Reexport {
        names: &["NAV_PURE_WALK", "NAV_WITH_TELES"],
        line: "export { NAV_PURE_WALK, NAV_WITH_TELES } from '../../api/walking/Traversal.js';",
    },

    Reexport {
        names: &[
            "PICKPOCKET_TARGETS",
            "PICKPOCKET_TARGET_NAMES",
            "ARDOUGNE_PICKPOCKET_TARGETS",
        ],
        line: "export { PICKPOCKET_TARGETS, PICKPOCKET_TARGET_NAMES, ARDOUGNE_PICKPOCKET_TARGETS } from '../../data/pickpocketTargets.js';",
    },
    Reexport {
        names: &[
            "ENT_NPC_IDS",
            "ENT_LIFE_TICKS",
            "isEntNpcId",
            "entNpcOnTile",
            "WOODCUTTING_LOCATIONS",
            "WOODCUTTING_LOCATION_OPTIONS",
            "resolveWoodcuttingLocation",
        ],
        line: "export { ENT_NPC_IDS, ENT_LIFE_TICKS, isEntNpcId, entNpcOnTile, WOODCUTTING_LOCATIONS, WOODCUTTING_LOCATION_OPTIONS, resolveWoodcuttingLocation } from '../../data/woodcuttingLocations.js';",
    },
    Reexport {
        names: &[
            "MINING_LOCATIONS",
            "MINING_LOCATION_OPTIONS",
            "MINING_LOCATION_OPTION_LABELS",
            "miningLocationLabel",
            "resolveMiningLocation",
        ],
        line: "export { MINING_LOCATIONS, MINING_LOCATION_OPTIONS, MINING_LOCATION_OPTION_LABELS, miningLocationLabel, resolveMiningLocation } from '../../data/miningLocations.js';",
    },
    Reexport {
        names: &[
            "FISHING_LOCATIONS",
            "FISHING_LOCATION_OPTIONS",
            "resolveFishingLocation",
        ],
        line: "export { FISHING_LOCATIONS, FISHING_LOCATION_OPTIONS, resolveFishingLocation } from '../../data/fishingLocations.js';",
    },
    Reexport {
        names: &[
            "WHIRLPOOL_IDS",
            "FISHING_METHODS",
            "FISHING_METHOD_OPTIONS",
            "ALL_FISHING_GEAR_NAMES",
            "resolveFishMethod",
            "gearKeepNames",
            "hasFishingGear",
            "missingFishingGear",
            "gearLabel",
            "fishingRestockPlan",
            "spotMatchesMethod",
        ],
        line: "export { WHIRLPOOL_IDS, FISHING_METHODS, FISHING_METHOD_OPTIONS, ALL_FISHING_GEAR_NAMES, resolveFishMethod, gearKeepNames, hasFishingGear, missingFishingGear, gearLabel, fishingRestockPlan, spotMatchesMethod } from '../../data/fishingMethods.js';",
    },
    Reexport {
        names: &[
            "FISHING_SHOP_COSTS",
            "GERRANT_ONLY_FISHING",
            "fishingVendorFor",
            "fishingShopCost",
            "isFishingBaitPiece",
            "withBaitTarget",
            "planFishingGearBuys",
            "planFishingGearAcquire",
            "buyPlansCost",
            "fishingGearShopCart",
            "shopableMissingFishingGear",
        ],
        line: "export { FISHING_SHOP_COSTS, GERRANT_ONLY_FISHING, fishingVendorFor, fishingShopCost, isFishingBaitPiece, withBaitTarget, planFishingGearBuys, planFishingGearAcquire, buyPlansCost, fishingGearShopCart, shopableMissingFishingGear } from '../../shim/fishing_gear.js';",
    },
    Reexport {
        names: &["ROCK_OPTIONS", "ROCK_TYPES", "GAS_ROCK_IDS", "GAS_ROCK_TICKS", "BROKEN_PICKAXE", "resolveRockIds"],
        line: "export { ROCK_OPTIONS, ROCK_TYPES, GAS_ROCK_IDS, GAS_ROCK_TICKS, BROKEN_PICKAXE, resolveRockIds } from '../../data/miningRocks.js';",
    },
    Reexport {
        names: &[
            "COW_LOCATIONS",
            "COW_LOCATION_OPTIONS",
            "AL_KHARID_BANK",
            "TOLL_COIN_TARGET",
            "isCowFieldLootTile",
            "resolveCowLocation",
            "nearestCowLocation",
            "needsTollCoins",
            "shouldBootstrapTollCoins",
        ],
        line: "export { COW_LOCATIONS, COW_LOCATION_OPTIONS, AL_KHARID_BANK, TOLL_COIN_TARGET, isCowFieldLootTile, resolveCowLocation, nearestCowLocation, needsTollCoins, shouldBootstrapTollCoins } from '../../data/cowKillerLocations.js';",
    },
    Reexport {
        names: &["RUNES", "RUNE_OPTIONS", "DEFAULT_RUNE"],
        line: "export { RUNES, RUNE_OPTIONS, DEFAULT_RUNE } from '../../data/runeCraftLocations.js';",
    },
    Reexport {
        names: &["WALK_DESTINATIONS", "WALK_OPTIONS", "resolveDestination"],
        line: "export { WALK_DESTINATIONS, WALK_OPTIONS, resolveDestination } from '../../api/map/WalkDestinations.js';",
    },
];

/// Generate the `@rs2b0t/api` surface: re-export the names a shim module
/// owns, throw `not impl` for the rest. Never a fake value.
pub fn render_declared_surface(exports: &[DeclaredExport]) -> String {
    let wanted: HashSet<&str> = exports.iter().map(|e| e.name.as_str()).collect();
    let mut out = String::from(
        "// Generated from tests/fixtures/js_declared_abi.json — do not edit by hand.\n\
         // Regen: cargo run -p script-js --example regen_checked_in -- declared-surface\n\
         import { notImpl, notImplValue, proxy } from '../../shim/_kernel.js';\n\n",
    );
    let covered = render_reexports(&mut out, &wanted);
    out.push('\n');
    for exp in exports {
        if !covered.contains(exp.name.as_str()) {
            render_export(&mut out, exp);
        }
    }
    out
}

/// The names this surface re-exports from the shim and their source lines;
/// returns every name the re-exports and `defineBot` cover.
fn render_reexports(out: &mut String, wanted: &HashSet<&str>) -> HashSet<&'static str> {
    out.push_str("export const defineBot = globalThis.defineBot;\n\n");
    let mut covered: HashSet<&'static str> = HashSet::from(["defineBot"]);
    if wanted.contains("registerScript") {
        out.push_str("export { registerScript } from '../../runtime/ScriptRegistry.js';\n\n");
        covered.insert("registerScript");
    }
    for re in REEXPORTS {
        if re.names.iter().any(|n| wanted.contains(n)) {
            out.push_str(re.line);
            out.push('\n');
            covered.extend(re.names.iter().copied());
        }
    }
    covered
}

/// One declared export that no re-export covers: a stub that throws `not impl`.
fn render_export(out: &mut String, exp: &DeclaredExport) {
    match exp.kind {
        DeclaredKind::Value => render_value(out, exp),
        DeclaredKind::Function => out.push_str(&format!(
            "export function {}() {{ throw notImpl('{}'); }}\n",
            exp.name, exp.name
        )),
        DeclaredKind::Object if exp.name == "events" => render_events(out, exp),
        DeclaredKind::Object => render_object(out, exp),
        DeclaredKind::Class => render_class(out, exp),
    }
}

fn render_value(out: &mut String, exp: &DeclaredExport) {
    // No fake value: a declared name no shim module owns throws
    // `not impl` on any read, the same as an unimplemented member.
    if exp.name == "apiVersion" {
        out.push_str("export const apiVersion = 1;\n");
    } else {
        out.push_str(&format!(
            "export const {} = notImplValue('{}');\n",
            exp.name, exp.name
        ));
    }
}

fn render_events(out: &mut String, exp: &DeclaredExport) {
    out.push_str("export const events = proxy('events', {\n");
    for member in &exp.members {
        match member.as_str() {
            "off" => out.push_str(
                "    off(event, cb) { globalThis.__rs2b0t_native_event_off(event, cb); },\n",
            ),
            "on" => out.push_str(
                "    on(event, cb) { const id = globalThis.__rs2b0t_native_event_on(event, cb); return () => globalThis.__rs2b0t_native_event_off(id); },\n",
            ),
            _ => out.push_str(&format!(
                "    {}() {{ throw notImpl('events.{}'); }},\n",
                member, member
            )),
        }
    }
    out.push_str("});\n");
}

fn render_object(out: &mut String, exp: &DeclaredExport) {
    out.push_str(&format!(
        "export const {} = proxy('{}', {{\n",
        exp.name, exp.name
    ));
    for m in &exp.members {
        out.push_str(&format!(
            "    {}() {{ throw notImpl('{}.{}'); }},\n",
            m, exp.name, m
        ));
    }
    out.push_str("});\n");
}

/// A class stub: every member throws `not impl`, except the members the
/// shim implements itself.
fn render_class(out: &mut String, exp: &DeclaredExport) {
    out.push_str(&format!("export class {} {{\n", exp.name));
    let mut has_ctor = false;
    for m in &exp.members {
        if m == "constructor" {
            has_ctor = true;
            out.push_str("    constructor() {}\n");
        } else if is_static_stub(&exp.name, m) {
            out.push_str(&format!(
                "    static {}() {{ throw notImpl('{}.{}'); }}\n",
                m, exp.name, m
            ));
        } else if !is_shim_owned(&exp.name, m) {
            out.push_str(&format!(
                "    {}() {{ throw notImpl('{}.{}'); }}\n",
                m, exp.name, m
            ));
        }
    }
    if !has_ctor {
        out.push_str("    constructor() {}\n");
    }
    out.push_str("}\n");
}

/// Area's shape constructors are static stubs.
fn is_static_stub(class: &str, member: &str) -> bool {
    class == "Area" && matches!(member, "rectangular" | "circular")
}

/// Task-body members the native bot implements, so the class omits them.
fn is_shim_owned(class: &str, member: &str) -> bool {
    matches!(
        (class, member),
        ("BranchTask", "validate" | "success" | "failure") | ("LeafTask", "execute")
    )
}

pub fn write_declared_surface(exports: &[DeclaredExport]) -> Result<(), String> {
    let path = declared_surface_path();
    let src = render_declared_surface(exports);
    std::fs::write(&path, src).map_err(|e| format!("write {}: {e}", path.display()))
}
