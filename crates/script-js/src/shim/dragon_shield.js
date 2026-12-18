import { notImpl } from '../../shim/_kernel.js';
import { DS_ID } from '../ai/quests/defs/dragonslayer/areas.js';
import { Bank } from '../bank/Bank.js';
import { Equipment } from '../equipment/Equipment.js';
import { Inventory } from '../inventory/Inventory.js';
export const dragonShieldWorn = () => Equipment.items().some(i => i.slot === 5 && i.id === DS_ID.SHIELD);
export async function replaceMissingDragonShield() {
    if (dragonShieldWorn() || Inventory.countById(DS_ID.SHIELD) > 0) return true;
    if (await Bank.waitReady() && Bank.countById(DS_ID.SHIELD) > 0) return true;
    throw notImpl('replaceMissingDragonShield');
}
