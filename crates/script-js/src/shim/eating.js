import { runMachine } from '../../shim/_kernel.js';
import { Skills } from '../skills/Skills.js';
import { shouldEatFood } from './food.js';

export function shouldEatNow(food, count) {
    return shouldEatFood(food, {
        hp: Skills.effective('hitpoints'),
        maxHp: Skills.level('hitpoints'),
        foodCount: count,
    });
}

export async function eatSelectedFood(bot, food, confirm) {
    if (!food) return false;
    const out = await runMachine(
        'eating',
        { id: food.id, slot: food.slot, name: String(food.name), confirm },
        { status: status => bot.setStatus(status) },
    );
    return out.kind === 'done' && out.value === true;
}
