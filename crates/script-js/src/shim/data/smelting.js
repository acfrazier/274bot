const smelting = globalThis.__rs2b0t_smelting;

export const RECIPES = smelting(0);

export function oresPerBar(recipe) {
    return smelting(1, recipe);
}

export function oreQuantities(recipe, bars) {
    return smelting(2, recipe, bars);
}

export function primaryOre(recipe) {
    return smelting(3, recipe);
}

export function barsSmeltable(recipe, count) {
    return smelting(4, recipe, count);
}
