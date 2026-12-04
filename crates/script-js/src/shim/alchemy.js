const alchemy = globalThis.__rs2b0t_alchemy;

export const {
    HIGH_ALCH_RATE, LOW_ALCH_RATE, HIGH_ALCH_LEVEL, LOW_ALCH_LEVEL,
    HIGH_ALCH_FIRES, LOW_ALCH_FIRES, HIGH_ALCH_SPELL, LOW_ALCH_SPELL,
    SPELL_HIGH, SPELL_LOW, ALCH_FODDER_OBJS, CUSTOM_ALCH_KEY, DEFAULT_ALCH_ITEMS,
    ALCH_ITEMS,
} = alchemy(0);

export function resolveAlchSpell(raw) {
    return alchemy(1, raw);
}

export function alchValueOf(cost, rate = HIGH_ALCH_RATE) {
    return alchemy(2, cost, rate);
}

export function customAlchItem(text, rate = HIGH_ALCH_RATE) {
    return alchemy(3, text, rate);
}

export function alchItem(key) {
    return alchemy(4, key);
}

export function selectedAlchItems(keys, customText = '', rate = HIGH_ALCH_RATE) {
    return alchemy(5, keys, customText, rate);
}

export function nextAlchTarget(selected, empty) {
    return alchemy(6, selected, empty);
}
