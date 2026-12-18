// Kharazi Jungle clue inventory/questlog helpers; jungle cutting nav is not reimplemented in JS.
import { notImpl } from '../../../shim/_kernel.js';
import { AXES, bestAxe } from '../../acquisition/Tools.js';
import { Bank } from '../../bank/Bank.js';
import { Equipment } from '../../equipment/Equipment.js';
import { Inventory } from '../../inventory/Inventory.js';
import { Skills } from '../../skills/Skills.js';
import { Quests } from '../../ui/questlog/Quests.js';
import { LEGENDS_QUEST, LQ_ITEM } from '../quests/defs/legends/areas.js';

export const KHARAZI_CLUES = new Set([3532, 3534, 3536]);
export const MACHETE = LQ_ITEM.MACHETE;
export const RADIMUS_NOTES = LQ_ITEM.MAP;
export const AXE_NAMES = AXES.map(a => a.name);

const held = name => Inventory.first(name) !== null || Equipment.contains(name);

export function jungleAxe() {
    return bestAxe(Skills.level('woodcutting'), n => held(n) || Bank.count(n) > 0);
}

export function heldAxe() {
    return bestAxe(Skills.level('woodcutting'), held);
}

export function hasJungleMap() {
    return held(RADIMUS_NOTES) || Quests.status(LEGENDS_QUEST) === 'complete';
}

export function jungleKitMissing() {
    const missing = [];
    if (!held(MACHETE)) missing.push(MACHETE);
    if (!heldAxe()) missing.push('an axe');
    if (!hasJungleMap()) missing.push(`${RADIMUS_NOTES} (${LEGENDS_QUEST} reads ${Quests.status(LEGENDS_QUEST)})`);
    return missing;
}

export function jungleKeepNames() {
    return [MACHETE, RADIMUS_NOTES, ...AXE_NAMES];
}

export async function walkAcrossKharazi() {
    throw notImpl('walkAcrossKharazi');
}
