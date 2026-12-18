import { Bank } from '../../bank/Bank.js';
import { Execution } from '../../execution/Execution.js';
import { Inventory } from '../../inventory/Inventory.js';
import { scriptFood } from '../../loadout/loadoutPlan.js';
import { FOOD_OPTIONS, foodCount, foodForms, foodHealAmount, isFoodItem } from '../food.js';
export const BEST_FOOD = 'Best available food';
export const HUNT_FOOD_SETTING = { type: 'string', default: BEST_FOOD, options: [BEST_FOOD, '', ...FOOD_OPTIONS], optionLabels: { '': 'Loadout or site default' }, allowCustomOption: true, label: 'Food', group: 'Food & healing' };
export function huntFood(settings, fallback, target) {
    const c = settings.str('food', BEST_FOOD).trim();
    if (c !== BEST_FOOD) return c || scriptFood(settings, fallback);
    const stock = new Map();
    for (const i of [...Inventory.items(), ...Bank.items()]) { const n = i.name?.toLowerCase(); if (n && !i.noted) stock.set(n, (stock.get(n) ?? 0) + i.count); }
    let best = fallback, bestScore = 0, fullTrip = false;
    for (const name of FOOD_OPTIONS) {
        const forms = foodForms(name); let items = 0, bites = 0;
        forms.forEach((f, i) => { const k = stock.get(f) ?? 0; items += k; bites += k * (forms.length - i); });
        if (!items) continue;
        const full = items >= target, score = foodHealAmount(name) * (full ? 1 : bites);
        if ((full && !fullTrip) || (full === fullTrip && score > bestScore)) { best = name; bestScore = score; fullTrip = full; }
    }
    return best;
}
export async function pickBankFood(host) {
    if (!host.pickFood) return;
    const prev = host.foodName(); host.pickFood();
    if (prev !== host.foodName()) await Bank.depositAllMatching(n => isFoodItem(n, prev));
}
export async function withdrawHuntFood(food, target) {
    const held = () => foodCount(Inventory.items(), food);
    for (let a = 0; a < 28 && held() < target && !Inventory.isFull(); a++) {
        const b = held(), n = target - b, form = foodForms(food).map(f => Bank.items().find(i => i.name?.toLowerCase() === f && i.count > 0)?.name).find(Boolean) ?? food;
        await Bank.withdraw(form, n >= 10 ? 'Withdraw-10' : n >= 5 ? 'Withdraw-5' : 'Withdraw-1');
        if (!await Execution.delayUntil(() => held() > b, 2500)) break;
    }
    return held();
}
