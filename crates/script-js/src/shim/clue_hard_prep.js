// Hard clue kit snapshot helper over host Inventory/Equipment/Bank/Skills/Quests.
import { Bank } from '../../bank/Bank.js';
import { Equipment } from '../../equipment/Equipment.js';
import { Inventory } from '../../inventory/Inventory.js';
import { Skills } from '../../skills/Skills.js';
import { Quests } from '../../ui/questlog/Quests.js';

export function hardKitSnapshot(includeBank = false, ranged) {
    return {
        attack: Skills.level('attack'),
        lostCity: Quests.status('Lost City') === 'complete',
        ranged,
        items: [
            ...Inventory.items(),
            ...Equipment.items(),
            ...(includeBank && Bank.ready() ? Bank.items() : []),
        ].filter(i => !i.noted),
    };
}
