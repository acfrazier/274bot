export const POTION_SECONDARIES = globalThis.__rs2b0t_item_catalog('potionSecondaries');

export function potionSecondaryByName(name) {
    return globalThis.__rs2b0t_item_catalog('potionSecondaryByName', name, POTION_SECONDARIES);
}
