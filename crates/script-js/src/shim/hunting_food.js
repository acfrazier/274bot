// Hunting food selection and bank withdrawal helpers.
import { Bank } from '../../bank/Bank.js';
import { Execution } from '../../execution/Execution.js';
import { Inventory } from '../../inventory/Inventory.js';
import { scriptFood } from '../../loadout/loadoutPlan.js';
import { FOOD_OPTIONS, foodCount, foodForms, foodHealAmount, isFoodItem } from '../food.js';

export const BEST_FOOD = 'Best available food';

export const HUNT_FOOD_SETTING = {
    type: 'string',
    default: BEST_FOOD,
    options: [BEST_FOOD, '', ...FOOD_OPTIONS],
    optionLabels: { '': 'Loadout or site default' },
    allowCustomOption: true,
    label: 'Food',
    group: 'Food & healing',
    help: 'Best available food chooses the strongest bite that can fill the trip. With less stock it chooses the food with the most healing left.',
};

export function huntFood(settings, fallback, target) {
    const choice = settings.str('food', BEST_FOOD).trim();
    if (choice !== BEST_FOOD) return choice || scriptFood(settings, fallback);

    const stock = new Map();
    for (const item of [...Inventory.items(), ...Bank.items()]) {
        const name = item.name?.toLowerCase();
        if (!name || item.noted) continue;
        stock.set(name, (stock.get(name) ?? 0) + item.count);
    }
    let best = fallback;
    let bestScore = 0;
    let fullTrip = false;
    for (const name of FOOD_OPTIONS) {
        const forms = foodForms(name);
        let items = 0;
        let bites = 0;
        for (const [i, form] of forms.entries()) {
            const count = stock.get(form) ?? 0;
            items += count;
            bites += count * (forms.length - i);
        }
        if (!items) continue;
        const full = items >= target;
        const score = foodHealAmount(name) * (full ? 1 : bites);
        if ((full && !fullTrip) || (full === fullTrip && score > bestScore)) {
            best = name;
            bestScore = score;
            fullTrip = full;
        }
    }
    return best;
}

function bankFoodForm(food) {
    const forms = foodForms(food);
    const bank = Bank.items();
    for (const form of forms) {
        const item = bank.find(i => i.name?.toLowerCase() === form && i.count > 0);
        if (item?.name) return item.name;
    }
    return food;
}

export async function pickBankFood(host) {
    if (!host.pickFood) return;
    const previous = host.foodName();
    host.pickFood();
    if (previous !== host.foodName()) {
        await Bank.depositAllMatching(name => isFoodItem(name, previous));
    }
}

export async function withdrawHuntFood(food, target) {
    const held = () => foodCount(Inventory.items(), food);
    for (let attempt = 0; attempt < 28 && held() < target && !Inventory.isFull(); attempt++) {
        const before = held();
        const need = target - before;
        await Bank.withdraw(bankFoodForm(food), need >= 10 ? 'Withdraw-10' : need >= 5 ? 'Withdraw-5' : 'Withdraw-1');
        if (!await Execution.delayUntil(() => held() > before, 2500)) break;
    }
    return held();
}
