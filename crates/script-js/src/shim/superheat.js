const smelting = globalThis.__rs2b0t_smelting;

export const { MAGIC_REQUIRED, SUPERHEAT_FIRES, SUPERHEAT_SLOTS } = smelting(7);

export function barsPerTrip(recipe, useFireRunes = false) {
    return smelting(5, recipe, useFireRunes);
}

export function superheatBatchSize(recipe, fundedCasts, useFireRunes, oreCount) {
    return smelting(6, recipe, fundedCasts, useFireRunes, oreCount);
}
