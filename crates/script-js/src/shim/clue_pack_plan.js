// Pure clue trail pack-budget constants and helpers.
import { MIN_SHARKS } from './hardClueKit.js';

export const TRAIL_FOOD_CAP = 10;
export const COORD_TOOL_SLOTS = 3;
export const TELEPORT_CASTS = 20;

export function teleportRuneTarget(perCast) {
    return perCast * TELEPORT_CASTS;
}

export function trailFoodTarget(b) {
    const capped = Math.min(b.hostWant, TRAIL_FOOD_CAP);
    const room = b.heldFood + Math.max(0, b.freeSlots - b.reserveSlots);
    return Math.max(0, Math.min(capped, room));
}

export function hardTrailFoodTarget(b, minimumSharks = MIN_SHARKS) {
    const target = Math.min(minimumSharks, b.heldFood + Math.max(0, b.freeSlots - b.reserveSlots));
    return target >= minimumSharks ? target : null;
}

export function weaponNeeded(weaponName, inBackpack, equipped) {
    return weaponName !== '' && !inBackpack && !equipped;
}

export function casketRewardSlots(casketObj) {
    if (casketObj.includes('_hard_')) return 6;
    if (casketObj.includes('_medium_')) return 5;
    return 4;
}
