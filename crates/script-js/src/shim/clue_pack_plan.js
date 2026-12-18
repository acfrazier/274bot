import { notImpl } from '../../../shim/_kernel.js';
export const TRAIL_FOOD_CAP = 10, COORD_TOOL_SLOTS = 3, TELEPORT_CASTS = 20;
export const teleportRuneTarget = n => n * TELEPORT_CASTS;
export const trailFoodTarget = () => { throw notImpl('packPlan.trailFoodTarget'); };
export const hardTrailFoodTarget = () => { throw notImpl('packPlan.hardTrailFoodTarget'); };
export const weaponNeeded = () => { throw notImpl('packPlan.weaponNeeded'); };
export const casketRewardSlots = () => { throw notImpl('packPlan.casketRewardSlots'); };
