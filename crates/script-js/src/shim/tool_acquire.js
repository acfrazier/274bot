// Catalog ToolAcquire URL. The tables, vendors and planners are Rust (`__rs2b0t_tool_acquire`); the caller's
// `AcquireWorld` callbacks stay the caller's and are called from there in the frozen order. The fishing members are
// `fishing_gear.js` (content-derived facts plus the Rust plan family), re-exported here, and `walkToToolVendor`
// is the `tool-vendor-walk` machine. This module copies no JS game-data table.
import Tile from '../../geometry/Tile.js';
import { notImpl, runMachine } from '../../shim/_kernel.js';
import { Sustain } from '../sustain/Sustain.js';
import { BROKEN_PICKAXE } from '../../data/miningRocks.js';
import { HAMMER } from './Tools.js';

export { BROKEN_PICKAXE, HAMMER };
export {
    FISHING_SHOP_COSTS,
    GERRANT_ONLY_FISHING,
    GERRANT_VENDOR,
    HARRY_VENDOR,
    buyPlansCost,
    fishingGearShopCart,
    fishingShopCost,
    fishingVendorFor,
    isFishingBaitPiece,
    planFishingGearAcquire,
    planFishingGearBuys,
    shopableMissingFishingGear,
    withBaitTarget,
} from '../../shim/fishing_gear.js';

function native(op, ...args) {
    return globalThis.__rs2b0t_tool_acquire(op, ...args);
}

const data = native('tables', Tile);

export const COINS = data.COINS;
export const BROKEN_AXE = data.BROKEN_AXE;
export const TOOL_ACQUIRE_OPTIONS = data.TOOL_ACQUIRE_OPTIONS;
export const TOOL_ACQUIRE_SETTING = data.TOOL_ACQUIRE_SETTING;
export const FORGETFUL_BANK_ODDS = data.FORGETFUL_BANK_ODDS;
export const FORGETFUL_BANK_SETTING = data.FORGETFUL_BANK_SETTING;
export const BOB_VENDOR = data.BOB_VENDOR;
export const NURMOF_VENDOR = data.NURMOF_VENDOR;
export const VARROCK_ANVIL_STAND = data.VARROCK_ANVIL_STAND;
export const VARROCK_ANVIL_BANK = data.VARROCK_ANVIL_BANK;
export const PICKAXE_SHOP_COSTS = data.PICKAXE_SHOP_COSTS;
export const AXE_SHOP_COSTS = data.AXE_SHOP_COSTS;
export const AXE_SMITH_LEVEL = data.AXE_SMITH_LEVEL;
export const AXE_BAR_FOR = data.AXE_BAR_FOR;

export function parseToolAcquireMode(raw) {
    return native('parseToolAcquireMode', raw);
}

export function bestOwnedTier(level, tiers, count) {
    return native('bestOwnedTier', level, tiers, count);
}

export function pickaxeShopOffers() {
    return native('pickaxeShopOffers');
}

export function axeShopOffers() {
    return native('axeShopOffers');
}

export function bestAffordableShopTier(level, tiers, offers, coins, owned) {
    return native('bestAffordableShopTier', level, tiers, offers, coins, owned);
}

export function bestSmithableAxe(woodcuttingLevel, smithingLevel, owned, barCount, hasHammer) {
    return native('bestSmithableAxe', woodcuttingLevel, smithingLevel, owned, barCount, hasHammer);
}

export function planBrokenToolRepair(heldOrWorn) {
    return native('planBrokenToolRepair', heldOrWorn);
}

export function planPickaxeAcquire(w, opts) {
    return native('planPickaxeAcquire', w, opts);
}

export function planAxeAcquire(w, opts) {
    return native('planAxeAcquire', w, opts);
}

export function planGatherToolAcquire(reqs, w, opts) {
    return native('planGatherToolAcquire', reqs, w, opts);
}

export function coinsToWithdraw(need, invCoins) {
    return native('coinsToWithdraw', need, invCoins);
}

export function canFundPlan(plan, invCoins, bankCoins) {
    return native('canFundPlan', plan, invCoins, bankCoins);
}

export function acquireKeepNames(plan, extra = []) {
    return native('acquireKeepNames', plan, extra);
}

export async function walkToToolVendor(vendor, log) {
    const out = await runMachine(
        'tool-vendor-walk',
        { vendor },
        { log: typeof log === 'function' ? log : undefined, sustain: () => Sustain.run() },
    );
    if (out.kind === 'refused') throw notImpl('walkToToolVendor', out.reason);
    return out.kind === 'done' && out.value === true;
}
