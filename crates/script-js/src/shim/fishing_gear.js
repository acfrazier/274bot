// Fishing-owned binding for the fishing members of `api/acquisition/ToolAcquire.ts`. The acquisition family owns
// that module; it re-exports these. The price table, vendors and plans are Rust (`api::fishing_gear`,
// `script::fishing_gear`); the caller's count functions stay the caller's and are called from there.
import Tile from '../geometry/Tile.js';
import { notImplValue } from '../shim/_kernel.js';

const facts = globalThis.__rs2b0t_fishing_facts;

export const FISHING_SHOP_COSTS = facts('shopCosts');
export const GERRANT_ONLY_FISHING = facts('gerrantOnly');
export const WHIRLPOOL_IDS = facts('whirlpoolIds') ?? notImplValue('WHIRLPOOL_IDS');
export const GERRANT_VENDOR = facts('gerrantVendor', Tile) ?? notImplValue('GERRANT_VENDOR');
export const HARRY_VENDOR = facts('harryVendor', Tile) ?? notImplValue('HARRY_VENDOR');

export function fishingShopCost(name) {
    return facts('shopCost', name);
}

export function isFishingBaitPiece(g) {
    return facts('isBait', g);
}

export function fishingVendorFor(name, near) {
    return facts('vendorFor', name, near, Tile);
}

export function withBaitTarget(method, baitQty) {
    return facts('withBait', method, baitQty);
}

export function planFishingGearBuys(method, w, opts = {}) {
    return facts('planBuys', method, w, opts, Tile);
}

export function planFishingGearAcquire(method, w, opts = {}) {
    return facts('planAcquire', method, w, opts, Tile);
}

export function buyPlansCost(plans) {
    return facts('buyPlansCost', plans);
}

export function fishingGearShopCart(method, w, opts = {}) {
    return facts('shopCart', method, w, opts, Tile);
}

export function shopableMissingFishingGear(gear, count) {
    return facts('shopableMissing', gear, count);
}