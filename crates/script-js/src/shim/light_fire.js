import { notImpl, runMachine } from '../../shim/_kernel.js';

export async function lightFire(logName) {
    const out = await runMachine('light-fire', { logName: String(logName ?? '') });
    if (out.kind === 'refused') throw notImpl('lightFire', out.reason);
    return out.kind === 'done' ? out.value : 'stalled';
}

export async function waitForFireSpace(plot, maxTicks) {
    const out = await runMachine('wait-for-fire-space', { plot, maxTicks });
    if (out.kind === 'refused') throw notImpl('waitForFireSpace', out.reason);
}
