export function bestMeleeWeapon(available, pick) {
    const unusable = pick.unusable ? [...pick.unusable] : [];
    return globalThis.__rs2b0t_melee_weapon('best', available, pick.attack, pick.preferStab, unusable);
}

export function knownMeleeWeapon(names) {
    return globalThis.__rs2b0t_melee_weapon('known', names);
}
