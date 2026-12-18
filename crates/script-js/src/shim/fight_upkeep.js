import { runMachine } from '../../shim/_kernel.js';

export function swingStartedThisTick() {
    return globalThis.__rs2b0t_swing_started();
}

export async function buryOneInFight(boneName) {
    const out = await runMachine('fight-bury', { boneName: String(boneName) });
    return out.kind === 'done' && out.value === true;
}
