// Generated from tests/fixtures/js_declared_abi.json — do not edit by hand.
// Regen: cargo run -p script-js --example regen_checked_in -- declared-surface
import { notImpl, notImplValue, proxy } from '../../shim/_kernel.js';

export const defineBot = globalThis.defineBot;

export { registerScript } from '../../runtime/ScriptRegistry.js';

export { Game } from '../../api/game/Game.js';
export { Inventory, InvItem } from '../../api/inventory/Inventory.js';
export { Skills } from '../../api/skills/Skills.js';
export { Bank, withdrawOp } from '../../api/bank/Bank.js';
export { Banking, COMMON_BANK_LOOT, depositAllExcept, depositMatcher, matchesCommonBankLoot, PERIODIC_BANK_SETTINGS, RANDOM_EVENT_CASKET_ID, NEARBY_BANK_RADIUS, resolveBankOpenRoute, parseBankStrategy, shouldBankNow } from '../../api/bank/Banking.js';
export { bankDistance, nearestUsableBank } from '../../api/bank/BankLocations.js';
export { reader } from '../../adapter/ClientAdapter.js';
export { DEFAULT_BOOTH_NAME, DEFAULT_BOOTH_OP, MAP_SQUARE, sameMapSquare, locationOptions, boothFields, resolveGatheringLocation } from '../../shim/gathering_locations.js';
export { AXES, PICKAXES, TINDERBOX, HAMMER, KNIFE, CHISEL, NEEDLE, exactTool, tinderboxReq, axeReq, pickaxeReq, toolKeepNames, hasToolReq, hasAllTools, bestAxe, bestPickaxe, bestFromTiers, canWieldTool, toolAttackLevel, toolsNeedingEquip, toolRestockPlan, missingToolLabels, toolKitLabel, bankHasBetterGatherTool, bestHeldToolNames, surplusHeldToolNames } from '../../api/acquisition/Tools.js';
export { Execution } from '../../api/execution/Execution.js';
export { LoopingBot, TaskBot, TreeBot, AbstractBot, BranchTask, LeafTask } from '../../api/bot/Bot.js';
export { Special } from '../../api/combat/Special.js';
export { Prayer } from '../../api/prayer/Prayer.js';
export { SettingsStore } from '../../runtime/Settings.js';
export { ChatDialog } from '../../api/ui/dialogue/ChatDialog.js';
export { Quests } from '../../api/ui/questlog/Quests.js';
export { Traversal } from '../../api/walking/Traversal.js';
export { DirectNavigator } from '../../api/walking/DirectNavigator.js';
export { Reachability } from '../../event/webwalk/geometry/Reachability.js';
export { default as Tile } from '../../geometry/Tile.js';
export { Area } from '../../geometry/Area.js';
export { Npc, Npcs } from '../../api/npcs/Npcs.js';
export { Player, Players } from '../../api/players/Players.js';
export { Loc, Locs } from '../../api/locs/Locs.js';
export { GroundItem, GroundItems } from '../../api/grounditems/GroundItems.js';
export { Equipment } from '../../api/equipment/Equipment.js';
export { Trade } from '../../api/trade/Trade.js';
export { Shop } from '../../api/shop/Shop.js';
export { default as EntityQuery } from '../../api/query/Query.js';
export { BANK_LOCATIONS, bankUnlocked, nearestBank } from '../../api/bank/BankLocations.js';
export { NAV_PURE_WALK, NAV_WITH_TELES } from '../../api/walking/Traversal.js';
export { PICKPOCKET_TARGETS, PICKPOCKET_TARGET_NAMES, ARDOUGNE_PICKPOCKET_TARGETS } from '../../data/pickpocketTargets.js';
export { FISHING_SHOP_COSTS, GERRANT_ONLY_FISHING, GERRANT_VENDOR, HARRY_VENDOR, WHIRLPOOL_IDS, buyPlansCost, fishingGearShopCart, fishingShopCost, fishingVendorFor, isFishingBaitPiece, planFishingGearAcquire, planFishingGearBuys, shopableMissingFishingGear, withBaitTarget } from '../../shim/fishing_gear.js';
export { ROCK_OPTIONS, ROCK_TYPES, GAS_ROCK_IDS, GAS_ROCK_TICKS, BROKEN_PICKAXE, resolveRockIds } from '../../data/miningRocks.js';
export { COW_LOCATIONS, COW_LOCATION_OPTIONS, AL_KHARID_BANK, TOLL_COIN_TARGET, isCowFieldLootTile, resolveCowLocation, nearestCowLocation, needsTollCoins, shouldBootstrapTollCoins } from '../../data/cowKillerLocations.js';
export { RUNES, RUNE_OPTIONS, DEFAULT_RUNE } from '../../data/runeCraftLocations.js';
export { WALK_DESTINATIONS, WALK_OPTIONS, resolveDestination } from '../../api/map/WalkDestinations.js';

export const ALL_FISHING_GEAR_NAMES = notImplValue('ALL_FISHING_GEAR_NAMES');
export const AXE_BAR_FOR = notImplValue('AXE_BAR_FOR');
export const AXE_SHOP_COSTS = notImplValue('AXE_SHOP_COSTS');
export const AXE_SMITH_LEVEL = notImplValue('AXE_SMITH_LEVEL');
export class AcquireTask {
    constructor() {}
    execute() { throw notImpl('AcquireTask.execute'); }
    validate() { throw notImpl('AcquireTask.validate'); }
}
export const BOB_VENDOR = notImplValue('BOB_VENDOR');
export const BROKEN_AXE = notImplValue('BROKEN_AXE');
export const COINS = notImplValue('COINS');
export const ENT_LIFE_TICKS = notImplValue('ENT_LIFE_TICKS');
export const ENT_NPC_IDS = notImplValue('ENT_NPC_IDS');
export const FISHING_LOCATIONS = notImplValue('FISHING_LOCATIONS');
export const FISHING_LOCATION_OPTIONS = notImplValue('FISHING_LOCATION_OPTIONS');
export const FISHING_METHODS = notImplValue('FISHING_METHODS');
export const FISHING_METHOD_OPTIONS = notImplValue('FISHING_METHOD_OPTIONS');
export const FORGETFUL_BANK_ODDS = notImplValue('FORGETFUL_BANK_ODDS');
export const FORGETFUL_BANK_SETTING = notImplValue('FORGETFUL_BANK_SETTING');
export const MINING_LOCATIONS = notImplValue('MINING_LOCATIONS');
export const MINING_LOCATION_OPTIONS = notImplValue('MINING_LOCATION_OPTIONS');
export const MINING_LOCATION_OPTION_LABELS = notImplValue('MINING_LOCATION_OPTION_LABELS');
export const NURMOF_VENDOR = notImplValue('NURMOF_VENDOR');
export const PICKAXE_SHOP_COSTS = notImplValue('PICKAXE_SHOP_COSTS');
export const TOOL_ACQUIRE_OPTIONS = notImplValue('TOOL_ACQUIRE_OPTIONS');
export const TOOL_ACQUIRE_SETTING = notImplValue('TOOL_ACQUIRE_SETTING');
export const VARROCK_ANVIL_BANK = notImplValue('VARROCK_ANVIL_BANK');
export const VARROCK_ANVIL_STAND = notImplValue('VARROCK_ANVIL_STAND');
export const WOODCUTTING_LOCATIONS = notImplValue('WOODCUTTING_LOCATIONS');
export const WOODCUTTING_LOCATION_OPTIONS = notImplValue('WOODCUTTING_LOCATION_OPTIONS');
export function acquireKeepNames() { throw notImpl('acquireKeepNames'); }
export const apiVersion = 1;
export function axeShopOffers() { throw notImpl('axeShopOffers'); }
export function bestAffordableShopTier() { throw notImpl('bestAffordableShopTier'); }
export function bestOwnedTier() { throw notImpl('bestOwnedTier'); }
export function bestSmithableAxe() { throw notImpl('bestSmithableAxe'); }
export function canFundPlan() { throw notImpl('canFundPlan'); }
export function coinsToWithdraw() { throw notImpl('coinsToWithdraw'); }
export function entNpcOnTile() { throw notImpl('entNpcOnTile'); }
export const events = proxy('events', {
    off(event, cb) { globalThis.__rs2b0t_native_event_off(event, cb); },
    on(event, cb) { const id = globalThis.__rs2b0t_native_event_on(event, cb); return () => globalThis.__rs2b0t_native_event_off(id); },
});
export function fishingRestockPlan() { throw notImpl('fishingRestockPlan'); }
export function gearKeepNames() { throw notImpl('gearKeepNames'); }
export function gearLabel() { throw notImpl('gearLabel'); }
export function hasAll() { throw notImpl('hasAll'); }
export function hasFishingGear() { throw notImpl('hasFishingGear'); }
export function held() { throw notImpl('held'); }
export function isEntNpcId() { throw notImpl('isEntNpcId'); }
export function miningLocationLabel() { throw notImpl('miningLocationLabel'); }
export function missingFishingGear() { throw notImpl('missingFishingGear'); }
export function parseToolAcquireMode() { throw notImpl('parseToolAcquireMode'); }
export function pickaxeShopOffers() { throw notImpl('pickaxeShopOffers'); }
export function planAxeAcquire() { throw notImpl('planAxeAcquire'); }
export function planBrokenToolRepair() { throw notImpl('planBrokenToolRepair'); }
export function planGatherToolAcquire() { throw notImpl('planGatherToolAcquire'); }
export function planPickaxeAcquire() { throw notImpl('planPickaxeAcquire'); }
export function resolveFishMethod() { throw notImpl('resolveFishMethod'); }
export function resolveFishingLocation() { throw notImpl('resolveFishingLocation'); }
export function resolveMiningLocation() { throw notImpl('resolveMiningLocation'); }
export function resolveWoodcuttingLocation() { throw notImpl('resolveWoodcuttingLocation'); }
export function spotMatchesMethod() { throw notImpl('spotMatchesMethod'); }
