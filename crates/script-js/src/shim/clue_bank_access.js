import { runMachine } from '../../../shim/_kernel.js';

export async function openClueBank(_log) {
    const out = await runMachine('bank_open', { mode: 'open-nearest-world', stand: null });
    return out.kind === 'done' && out.value === true;
}
