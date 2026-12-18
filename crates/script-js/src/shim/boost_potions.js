function native(op, ...args) {
    return globalThis.__rs2b0t_boost_potions(op, ...args);
}

const TABLE = native('table');

export const BOOST_POTIONS = TABLE.potions;
export const SUPER_ATTACK = BOOST_POTIONS[0];
export const SUPER_STRENGTH = BOOST_POTIONS[1];
export const SUPER_DEFENCE = TABLE.super_defence;
export const SUPER_SET = TABLE.super_set;
export const RANGING_POTION = TABLE.ranging_potion;
export const EMPTY_VIAL = TABLE.empty_vial;
export const BOOST_FLOOR = TABLE.floor;

export function boostFaded(base, effective, floor) {
    return native('boostFaded', base, effective, floor);
}

export function plannedPotions(carry, potions = BOOST_POTIONS) {
    return native('plannedPotions', carry, potions);
}

export function potionToSip(s) {
    return native('potionToSip', s);
}

export function rangingPlan(carry) {
    return native('rangingPlan', RANGING_POTION, carry);
}
