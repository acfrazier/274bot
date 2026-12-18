export const URGENT_HP_FRACTION = 0.35;

export function shouldHoldEat(input) {
    const hp = input && typeof input.hpFraction === 'number' ? input.hpFraction : 1;
    const urgent = input && typeof input.urgentAt === 'number' ? input.urgentAt : URGENT_HP_FRACTION;
    if (hp <= urgent) {
        return false;
    }
    return input && input.attackedThisTick === true;
}

export class AttackClock {
    #slot = globalThis.__rs2b0t_attack_clock_new();

    observe(anim, tick) {
        globalThis.__rs2b0t_attack_clock_observe(this.#slot, anim, tick);
    }

    attackedThisTick(tick) {
        return globalThis.__rs2b0t_attack_clock_attacked(this.#slot, tick);
    }

    reset() {
        globalThis.__rs2b0t_attack_clock_reset(this.#slot);
    }
}
